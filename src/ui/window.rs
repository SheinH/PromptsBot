use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::mpsc::Receiver;

use anyhow::Result;
use tokio::sync::mpsc::UnboundedSender;
use tracing::{error, info};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
    GetMonitorInfoW, MonitorFromWindow, ReleaseDC, SelectObject, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, VK_SNAPSHOT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, LoadCursorW,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MA_NOACTIVATE, MSG,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP,
    WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::app::{ConnectionState, UiCommand, WorkerEvent, WM_APP_EVENT, WM_APP_TRAY};
use crate::clipboard;
use crate::credentials;
use crate::prompt::{PromptItem, PromptStatus};
use crate::ui::cards::{compute_layouts, hit_test, CardLayout, HitTarget, HEADER_HEIGHT};
use crate::ui::renderer::GlassRenderer;
use crate::ui::settings::{
    apply_probe_result, on_gateway_connected, on_gateway_error, open_settings, open_url_in_browser,
    set_status_text, take_last_form, WM_SETTINGS_INVITE, WM_SETTINGS_PROBE, WM_SETTINGS_SAVED,
    WM_SETTINGS_TEST,
};
use crate::ui::tray::{
    TrayIcon, ID_TRAY_QUIT, ID_TRAY_SETTINGS, ID_TRAY_TOGGLE_MUTE, ID_TRAY_TOGGLE_POPUP,
};

// 344 DIP banner width (exact macOS Notification Center width from GLASS_RECIPES.md)
// + 32 DIP transparent shadow pad on each side so shadows never clip.
const POPUP_WIDTH_DIP: f32 = 408.0;
const TIMER_RECAPTURE: usize = 1;
const ID_HOTKEY_SCREENSHOT: i32 = 9001;
pub const WM_APP_QUIT: u32 = WM_APP + 199;
const CF_BITMAP: u32 = 2;

#[derive(Debug, Clone, Copy)]
pub struct UndoEntry {
    pub message_id: u64,
    pub prev_copied: bool,
    pub prev_dismissed: bool,
}

pub struct AppState {
    pub hwnd: HWND,
    pub renderer: GlassRenderer,
    pub tray: TrayIcon,
    pub all_prompts: Vec<PromptItem>,
    pub layouts: Vec<CardLayout>,
    pub expanded: HashSet<u64>,
    pub show_history: bool,
    pub undo_stack: Vec<UndoEntry>,
    pub scroll_y: f32,
    pub max_scroll_y: f32,
    pub hovered_target: HitTarget,
    pub popup_visible: bool,
    pub pinned_open: bool,
    pub muted: bool,
    pub conn_state: ConnectionState,
    pub channel_id: Option<u64>,
    pub bot_token: String,
    pub cmd_tx: UnboundedSender<UiCommand>,
    pub event_rx: Receiver<WorkerEvent>,
    pub dpi_scale: f32,
    pub width_px: u32,
    pub height_px: u32,
    pub needs_recapture: bool,
}

fn visible_prompts(state: &AppState) -> Vec<PromptItem> {
    if state.show_history {
        state.all_prompts.clone()
    } else {
        state
            .all_prompts
            .iter()
            .filter(|p| !p.copied && !p.dismissed)
            .cloned()
            .collect()
    }
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn work_area_for(hwnd: HWND) -> RECT {
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        }
    }
}

fn dpi_scale_for(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

fn relayout_and_position(state: &mut AppState, preserve_scroll_from_top: Option<f32>) {
    let wa = work_area_for(state.hwnd);
    let scale = dpi_scale_for(state.hwnd);
    state.dpi_scale = scale;

    let work_h_dip = ((wa.bottom - wa.top) as f32) / scale;
    let max_h_dip = (work_h_dip * 0.70).max(200.0);

    let visible = visible_prompts(state);
    let (mut layouts, total_h_dip) =
        compute_layouts(&visible, &state.expanded, POPUP_WIDTH_DIP, state.scroll_y);

    let desired_h_dip = if visible.is_empty() {
        HEADER_HEIGHT + 16.0
    } else {
        total_h_dip.min(max_h_dip).max(HEADER_HEIGHT + 100.0)
    };

    state.max_scroll_y = (total_h_dip - desired_h_dip).max(0.0);
    if let Some(prev_delta) = preserve_scroll_from_top {
        state.scroll_y = (state.scroll_y + prev_delta).clamp(0.0, state.max_scroll_y);
        let (l2, _) =
            compute_layouts(&visible, &state.expanded, POPUP_WIDTH_DIP, state.scroll_y);
        layouts = l2;
    } else {
        state.scroll_y = state.scroll_y.clamp(0.0, state.max_scroll_y);
    }
    state.layouts = layouts;

    let w_px = (POPUP_WIDTH_DIP * scale).round() as u32;
    let h_px = (desired_h_dip * scale).round() as u32;
    // Align 16 DIP from both the right edge and the top edge of the work area.
    // Right/top transparent shadow padding tucks past the screen border without clipping left/bottom.
    let right_offset = ((16.0 - 32.0) * scale).round() as i32; // card right edge at wa.right - 16
    let top_margin = ((16.0 - 6.0) * scale).round() as i32;    // header top edge at wa.top + 16
    let x = wa.right - w_px as i32 - right_offset;
    let y = wa.top + top_margin;

    if w_px != state.width_px || h_px != state.height_px {
        state.width_px = w_px;
        state.height_px = h_px;
        unsafe {
            let _ = SetWindowPos(
                state.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w_px as i32,
                h_px as i32,
                SWP_NOACTIVATE,
            );
        }
        let _ = state.renderer.resize(w_px, h_px, scale * 96.0);
        state.needs_recapture = true;
    }
}

fn toggle_popup(state: &mut AppState) {
    if state.popup_visible {
        state.popup_visible = false;
        state.pinned_open = false;
        state.show_history = false;
        unsafe {
            let _ = ShowWindow(state.hwnd, SW_HIDE);
        }
    } else {
        state.popup_visible = true;
        state.pinned_open = true;
        relayout_and_position(state, None);
        unsafe {
            let _ = ShowWindow(state.hwnd, SW_SHOWNOACTIVATE);
        }
        state.needs_recapture = true;
        draw_now(state);
    }
    let _ = state.cmd_tx.send(UiCommand::SetPopupVisible(state.popup_visible));
}

fn hide_if_idle(state: &mut AppState) -> bool {
    if !state.show_history && !state.pinned_open && visible_prompts(state).is_empty() {
        state.popup_visible = false;
        unsafe {
            let _ = ShowWindow(state.hwnd, SW_HIDE);
        }
        return true;
    }
    false
}

fn draw_now(state: &mut AppState) {
    if !state.popup_visible {
        return;
    }
    let visible = visible_prompts(state);
    let recap = state.needs_recapture;
    state.needs_recapture = false;
    if let Err(e) = state.renderer.render(
        state.hwnd,
        state.dpi_scale,
        &visible,
        &state.layouts,
        &state.conn_state,
        state.hovered_target,
        state.show_history,
        !state.undo_stack.is_empty(),
        recap,
    ) {
        error!("Render error: {e:#}");
    }
}

fn handle_worker_events(state: &mut AppState) {
    let mut dirty = false;
    while let Ok(ev) = state.event_rx.try_recv() {
        match ev {
            WorkerEvent::NewPrompt(item) => {
                // If user is scrolled down reading older prompts, preserve their position.
                let was_scrolled = state.scroll_y > 8.0;
                let old_vis = visible_prompts(state);
                let old_total = compute_layouts(&old_vis, &state.expanded, POPUP_WIDTH_DIP, 0.0).1;
                state.all_prompts.insert(0, item);
                let new_vis = visible_prompts(state);
                let new_total = compute_layouts(&new_vis, &state.expanded, POPUP_WIDTH_DIP, 0.0).1;
                let delta = if was_scrolled {
                    Some((new_total - old_total).max(0.0))
                } else {
                    None
                };
                relayout_and_position(state, delta);
                state.popup_visible = true;
                state.needs_recapture = true;
                dirty = true;
                unsafe {
                    let _ = ShowWindow(state.hwnd, SW_SHOWNOACTIVATE);
                }
            }
            WorkerEvent::Status(s) => {
                match &s {
                    ConnectionState::Connected => on_gateway_connected(),
                    ConnectionState::Connecting => set_status_text("Connecting to Discord Gateway…"),
                    ConnectionState::Error(msg) => on_gateway_error(msg),
                    ConnectionState::Disconnected => {}
                }
                state.conn_state = s;
                state.tray.update_status(&state.conn_state);
                dirty = true;
            }
            WorkerEvent::TestResult(res) => match res {
                Ok(msg) => set_status_text(&msg),
                Err(err) => set_status_text(&err),
            },
            WorkerEvent::InviteUrl(res) => match res {
                Ok(url) => {
                    open_url_in_browser(&url);
                    set_status_text(
                        "Opened invite link! Authorize the bot and channels will load automatically.",
                    );
                }
                Err(err) => set_status_text(&err),
            },
            WorkerEvent::BotProbe(res) => {
                apply_probe_result(res);
            }
        }
    }
    if dirty {
        draw_now(state);
    }
}

pub fn create_popup_window() -> Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let cls_name = w!("PromptsBotPopupClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let ex_style = WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW
            | WS_EX_TOPMOST
            | WS_EX_NOREDIRECTIONBITMAP;

        let hwnd = CreateWindowExW(
            ex_style,
            cls_name,
            w!("PromptsBot"),
            WS_POPUP,
            100,
            100,
            380,
            180,
            None,
            None,
            hinst,
            None,
        )?;

        // Exclude the popup from screen capture so the liquid glass never captures itself.
        let excl = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        if excl.is_err() {
            info!("WDA_EXCLUDEFROMCAPTURE unavailable; using fallback glass");
        }
        Ok(hwnd)
    }
}

pub fn run_event_loop(initial_state: AppState) -> Result<()> {
    let hwnd = initial_state.hwnd;
    let visible = initial_state.popup_visible;
    let needs_onboarding = initial_state.bot_token.is_empty() || initial_state.channel_id.is_none();
    let tok = initial_state.bot_token.clone();
    let ch = initial_state.channel_id;
    let muted = initial_state.muted;

    APP.with(|cell| {
        let mut guard = cell.borrow_mut();
        *guard = Some(initial_state);
        if let Some(state) = guard.as_mut() {
            relayout_and_position(state, None);
            if visible {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                draw_now(state);
            }
        }
    });

    // Periodic gentle background refresh (~10 Hz) while popup is visible and non-empty.
    unsafe {
        let _ = SetTimer(hwnd, TIMER_RECAPTURE, 110, None);
        if RegisterHotKey(hwnd, ID_HOTKEY_SCREENSHOT, MOD_ALT, VK_SNAPSHOT.0 as u32).is_err() {
            info!("Alt+PrintScreen hotkey already registered by another app");
        }
    }

    if needs_onboarding {
        open_settings(hwnd, &tok, ch, muted);
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnregisterHotKey(hwnd, ID_HOTKEY_SCREENSHOT);
    }

    APP.with(|cell| {
        if let Some(state) = cell.borrow_mut().take() {
            let _ = state.cmd_tx.send(UiCommand::Shutdown);
        }
    });
    Ok(())
}

unsafe extern "system" fn popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_APP_EVENT => {
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    handle_worker_events(state);
                }
            });
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONUP {
                APP.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        toggle_popup(state);
                    }
                });
            } else if event == WM_RBUTTONUP {
                // Copy state and release RefCell borrow BEFORE TrackPopupMenu runs a nested
                // message loop (otherwise WM_TIMER / WM_APP_EVENT re-entry panics).
                let snapshot = APP.with(|cell| {
                    cell.borrow()
                        .as_ref()
                        .map(|s| (s.conn_state.clone(), s.popup_visible, s.muted))
                });
                if let Some((conn_state, popup_visible, muted)) = snapshot {
                    TrayIcon::show_menu_for(hwnd, &conn_state, popup_visible, muted);
                }
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            match id {
                ID_TRAY_TOGGLE_POPUP => {
                    APP.with(|cell| {
                        if let Some(state) = cell.borrow_mut().as_mut() {
                            toggle_popup(state);
                        }
                    });
                }
                ID_TRAY_TOGGLE_MUTE => {
                    APP.with(|cell| {
                        if let Some(state) = cell.borrow_mut().as_mut() {
                            state.muted = !state.muted;
                            let _ = state.cmd_tx.send(UiCommand::SetMuted(state.muted));
                        }
                    });
                }
                ID_TRAY_SETTINGS => {
                    let info = APP.with(|cell| {
                        cell.borrow().as_ref().map(|s| (s.bot_token.clone(), s.channel_id, s.muted))
                    });
                    if let Some((tok, ch, muted)) = info {
                        open_settings(hwnd, &tok, ch, muted);
                    }
                }
                ID_TRAY_QUIT => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETTINGS_SAVED => {
            if let Some((tok, ch_str, muted)) = take_last_form() {
                match crate::app::parse_channel_id(&ch_str) {
                    Some(ch_id) if !tok.is_empty() => {
                        let _ = credentials::save_bot_token(&tok);
                        APP.with(|cell| {
                            if let Some(state) = cell.borrow_mut().as_mut() {
                                state.bot_token = tok.clone();
                                state.channel_id = Some(ch_id);
                                state.muted = muted;
                                let _ = state.cmd_tx.send(UiCommand::SetMuted(muted));
                                let _ = state.cmd_tx.send(UiCommand::Reconfigure {
                                    token: tok,
                                    channel_id: ch_id,
                                });
                            }
                        });
                    }
                    _ => set_status_text("Please enter a valid bot token and channel ID or link."),
                }
            }
            LRESULT(0)
        }
        WM_SETTINGS_TEST => {
            if let Some((tok, ch_str, _muted)) = take_last_form() {
                match crate::app::parse_channel_id(&ch_str) {
                    Some(ch_id) if !tok.is_empty() => {
                        APP.with(|cell| {
                            if let Some(state) = cell.borrow().as_ref() {
                                let _ = state.cmd_tx.send(UiCommand::TestConnection {
                                    token: tok,
                                    channel_id: ch_id,
                                });
                            }
                        });
                    }
                    _ => set_status_text("Enter a bot token and channel ID or link first."),
                }
            }
            LRESULT(0)
        }
        WM_SETTINGS_INVITE => {
            if let Some((tok, _ch, _muted)) = take_last_form() {
                if !tok.is_empty() {
                    APP.with(|cell| {
                        if let Some(state) = cell.borrow().as_ref() {
                            let _ = state.cmd_tx.send(UiCommand::GenerateInviteUrl { token: tok });
                        }
                    });
                } else {
                    set_status_text("Paste your bot token first so I can generate the invite link.");
                }
            }
            LRESULT(0)
        }
        WM_SETTINGS_PROBE => {
            if let Some((tok, _ch, _muted)) = take_last_form() {
                if !tok.is_empty() {
                    APP.with(|cell| {
                        if let Some(state) = cell.borrow().as_ref() {
                            let _ = state.cmd_tx.send(UiCommand::ProbeBot { token: tok });
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x_px = (lparam.0 & 0xFFFF) as i16 as f32;
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    let x = x_px / state.dpi_scale;
                    let y = y_px / state.dpi_scale;
                    let next = hit_test(&state.layouts, x, y, POPUP_WIDTH_DIP, HEADER_HEIGHT);
                    if next != state.hovered_target {
                        state.hovered_target = next;
                        draw_now(state);
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    if state.max_scroll_y > 0.0 {
                        let step = -delta * 0.45;
                        let next = (state.scroll_y + step).clamp(0.0, state.max_scroll_y);
                        if (next - state.scroll_y).abs() > 0.5 {
                            state.scroll_y = next;
                            relayout_and_position(state, None);
                            draw_now(state);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x_px = (lparam.0 & 0xFFFF) as i16 as f32;
            let y_px = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    let x = x_px / state.dpi_scale;
                    let y = y_px / state.dpi_scale;
                    match hit_test(&state.layouts, x, y, POPUP_WIDTH_DIP, HEADER_HEIGHT) {
                        HitTarget::ToggleHistory => {
                            state.show_history = !state.show_history;
                            state.scroll_y = 0.0;
                            if !hide_if_idle(state) {
                                relayout_and_position(state, None);
                                state.needs_recapture = true;
                                draw_now(state);
                            }
                        }
                        HitTarget::OpenSettings => {
                            let tok = state.bot_token.clone();
                            let ch = state.channel_id;
                            let muted = state.muted;
                            open_settings(hwnd, &tok, ch, muted);
                        }
                        HitTarget::Undo => {
                            if let Some(entry) = state.undo_stack.pop() {
                                if let Some(item) = state
                                    .all_prompts
                                    .iter_mut()
                                    .find(|p| p.message_id == entry.message_id)
                                {
                                    item.copied = entry.prev_copied;
                                    item.dismissed = entry.prev_dismissed;
                                }
                                state.pinned_open = false;
                                let _ = state.cmd_tx.send(UiCommand::RestorePrompt {
                                    message_id: entry.message_id,
                                    copied: entry.prev_copied,
                                    dismissed: entry.prev_dismissed,
                                });
                                relayout_and_position(state, None);
                                state.needs_recapture = true;
                                draw_now(state);
                            }
                        }
                        HitTarget::ToggleExpand(id) => {
                            if !state.expanded.remove(&id) {
                                state.expanded.insert(id);
                            }
                            relayout_and_position(state, None);
                            state.needs_recapture = true;
                            draw_now(state);
                        }
                        HitTarget::Dismiss(id) => {
                            let mut react_cross = false;
                            if let Some(item) =
                                state.all_prompts.iter_mut().find(|p| p.message_id == id)
                            {
                                state.undo_stack.push(UndoEntry {
                                    message_id: id,
                                    prev_copied: item.copied,
                                    prev_dismissed: item.dismissed,
                                });
                                react_cross = !item.copied
                                    && !item.dismissed
                                    && item.status == PromptStatus::Ready;
                                item.dismissed = true;
                            }
                            state.expanded.remove(&id);
                            let _ = state.cmd_tx.send(UiCommand::Dismiss {
                                message_id: id,
                                react_cross,
                            });
                            if !state.show_history {
                                state.pinned_open = false;
                            }
                            if !hide_if_idle(state) {
                                relayout_and_position(state, None);
                                state.needs_recapture = true;
                                draw_now(state);
                            }
                        }
                        HitTarget::Copy(id) => {
                            let mut copied_ok = false;
                            if let Some(item) =
                                state.all_prompts.iter_mut().find(|p| p.message_id == id)
                            {
                                match clipboard::copy_text(hwnd, &item.content) {
                                    Ok(()) => {
                                        let first_copy = !item.copied
                                            && item.status == PromptStatus::Ready;
                                        state.undo_stack.push(UndoEntry {
                                            message_id: id,
                                            prev_copied: item.copied,
                                            prev_dismissed: item.dismissed,
                                        });
                                        item.copied = true;
                                        let _ = state.cmd_tx.send(UiCommand::MarkCopied {
                                            message_id: id,
                                            react: first_copy,
                                        });
                                        copied_ok = true;
                                    }
                                    Err(e) => error!("Clipboard copy failed: {e:#}"),
                                }
                            }
                            if copied_ok {
                                if !state.show_history {
                                    state.pinned_open = false;
                                }
                                if !hide_if_idle(state) {
                                    relayout_and_position(state, None);
                                    state.needs_recapture = true;
                                    draw_now(state);
                                }
                            }
                        }
                        HitTarget::None => {}
                    }
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_RECAPTURE {
                APP.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        if state.popup_visible && !state.layouts.is_empty() {
                            state.needs_recapture = true;
                            draw_now(state);
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_PAINT => {
            APP.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    draw_now(state);
                }
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_QUIT => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == ID_HOTKEY_SCREENSHOT {
                capture_screenshot_with_overlay(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub const _UNUSED_WM_APP: u32 = WM_APP;

/// Temporarily allow the overlay to be captured, copy a full-monitor screenshot
/// (including the live glass overlay) to the clipboard as `CF_BITMAP`, then
/// immediately re-enable `WDA_EXCLUDEFROMCAPTURE` so the glass never feeds back.
fn capture_screenshot_with_overlay(hwnd: HWND) {
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return;
        }
        let r = mi.rcMonitor;
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 0 || h <= 0 {
            return;
        }

        // 1. Temporarily expose the popup to DWM capture and flush one frame.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        let _ = DwmFlush();
        std::thread::sleep(std::time::Duration::from_millis(35));
        let _ = DwmFlush();

        // 2. Capture the monitor including the overlay into a compatible bitmap.
        let screen_dc = GetDC(None);
        if !screen_dc.is_invalid() {
            let mem_dc = CreateCompatibleDC(screen_dc);
            if !mem_dc.is_invalid() {
                let hbm = CreateCompatibleBitmap(screen_dc, w, h);
                if !hbm.is_invalid() {
                    let old = SelectObject(mem_dc, hbm);
                    let ok = BitBlt(mem_dc, 0, 0, w, h, screen_dc, r.left, r.top, SRCCOPY).is_ok();
                    SelectObject(mem_dc, old);

                    if ok && OpenClipboard(hwnd).is_ok() {
                        let _ = EmptyClipboard();
                        let _ = SetClipboardData(
                            CF_BITMAP,
                            windows::Win32::Foundation::HANDLE(hbm.0),
                        );
                        let _ = CloseClipboard();
                        info!("Captured screenshot with overlay to clipboard ({w}x{h})");
                    } else {
                        let _ = DeleteObject(hbm);
                    }
                }
                let _ = DeleteDC(mem_dc);
            }
            ReleaseDC(None, screen_dc);
        }

        // 3. Restore capture exclusion so the glass never captures itself.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = DwmFlush();
    }
}
