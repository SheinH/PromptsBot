use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetMonitorInfoW, MonitorFromWindow, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HBRUSH, HFONT,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY, OUT_DEFAULT_PRECIS, CLEARTYPE_QUALITY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowTextLengthW, GetWindowTextW,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetTimer, SetWindowTextW, ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX,
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CBS_AUTOHSCROLL, CBS_DROPDOWN, CB_ADDSTRING, CB_GETCURSEL,
    CB_RESETCONTENT, CB_SETCURSEL, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, ES_AUTOHSCROLL, ES_PASSWORD,
    HMENU, IDC_ARROW, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE,
    WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::app::{parse_channel_id, pick_best_channel, BotProbeResult, DiscoveredChannel};
use crate::clipboard;

const ID_TOKEN_EDIT: isize = 201;
const ID_CHANNEL_COMBO: isize = 202;
const ID_MUTE_CHECK: isize = 203;
const ID_SAVE_BTN: isize = 204;
const ID_TEST_BTN: isize = 205;
const ID_STATUS_LABEL: isize = 206;
const ID_DEV_PORTAL_BTN: isize = 207;
const ID_INVITE_BTN: isize = 208;
const ID_PASTE_BTN: isize = 209;
const ID_REFRESH_BTN: isize = 210;
const ID_TOKEN_INFO_LABEL: isize = 211;

const TIMER_DEBOUNCE_PROBE: usize = 301;
const TIMER_INVITE_POLL: usize = 302;

const BST_CHECKED: usize = 1;
const BST_UNCHECKED: usize = 0;

pub const WM_SETTINGS_SAVED: u32 = WM_APP + 201;
pub const WM_SETTINGS_TEST: u32 = WM_APP + 202;
pub const WM_SETTINGS_INVITE: u32 = WM_APP + 203;
pub const WM_SETTINGS_PROBE: u32 = WM_APP + 204;

pub fn open_url_in_browser(url: &str) {
    let wide = to_wide(url);
    unsafe {
        let _ = windows::Win32::UI::Shell::ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

struct SettingsState {
    hwnd: HWND,
    parent_hwnd: HWND,
    token_edit: HWND,
    token_info_label: HWND,
    dev_portal_btn: HWND,
    channel_combo: HWND,
    mute_check: HWND,
    status_label: HWND,
    font_regular: HFONT,
    font_bold: HFONT,
    channels: Vec<DiscoveredChannel>,
    current_channel_id: Option<u64>,
    last_probed_token: String,
    bot_settings_url: Option<String>,
    cached_invite_url: Option<String>,
    invite_poll_remaining: u32,
    close_on_connect: bool,
    suppress_token_change: bool,
}

thread_local! {
    static SETTINGS_HWND: RefCell<Option<HWND>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
    static LAST_FORM: RefCell<Option<(String, String, bool)>> = const { RefCell::new(None) };
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize]).trim().to_string()
    }
}

fn set_text(hwnd: HWND, text: &str) {
    let wide = to_wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
    }
}

fn apply_font(hwnd: HWND, font: HFONT) {
    unsafe {
        let _ = SendMessageW(hwnd, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    }
}

fn looks_like_bot_token(tok: &str) -> bool {
    let t = tok.trim();
    t.len() >= 50 && t.matches('.').count() >= 2 && !t.contains(char::is_whitespace)
}

pub fn take_last_form() -> Option<(String, String, bool)> {
    LAST_FORM.with(|f| f.borrow_mut().take())
}

pub fn set_status_text(msg: &str) {
    STATE.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            set_text(st.status_label, msg);
        }
    });
}

/// Called by the main window when Discord Gateway reaches `Connected`.
pub fn on_gateway_connected() {
    let close_hwnd = STATE.with(|s| {
        let mut guard = s.borrow_mut();
        if let Some(st) = guard.as_mut() {
            set_text(st.status_label, "Connected! Listening for new prompts.");
            if st.close_on_connect {
                st.close_on_connect = false;
                return Some(st.hwnd);
            }
        }
        None
    });
    if let Some(hwnd) = close_hwnd {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Called by the main window when Discord Gateway reports an error.
pub fn on_gateway_error(msg: &str) {
    STATE.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.close_on_connect = false;
            set_text(st.status_label, msg);
        }
    });
}

/// Apply the result of `UiCommand::ProbeBot` to the open Setup dialog.
pub fn apply_probe_result(res: Result<BotProbeResult, String>) {
    STATE.with(|s| {
        let mut guard = s.borrow_mut();
        let Some(st) = guard.as_mut() else {
            return;
        };

        match res {
            Ok(probe) => {
                st.bot_settings_url = Some(probe.bot_settings_url.clone());
                st.cached_invite_url = Some(probe.invite_url.clone());

                // Update token verification line & direct Bot Settings button if intent is off.
                match probe.message_content_intent {
                    Some(false) => {
                        set_text(
                            st.token_info_label,
                            &format!(
                                "Bot: {} — Message Content Intent is OFF! Click \"Bot Settings ↗\" to enable it.",
                                probe.bot_name
                            ),
                        );
                        set_text(st.dev_portal_btn, "Bot Settings ↗");
                    }
                    _ => {
                        let server_note = if probe.guild_count == 0 {
                            "not in a server yet → click Invite Bot below".to_string()
                        } else if probe.guild_count == 1 {
                            "1 server found".to_string()
                        } else {
                            format!("{} servers found", probe.guild_count)
                        };
                        set_text(
                            st.token_info_label,
                            &format!("✓ Bot: {} ({})", probe.bot_name, server_note),
                        );
                        set_text(st.dev_portal_btn, "Dev Portal ↗");
                    }
                }

                // Remember whatever channel ID is currently in the box (if user typed one).
                let existing_id = resolve_channel_id_from_state(st).or(st.current_channel_id);
                let prev_count = st.channels.len();
                st.channels = probe.channels;

                unsafe {
                    let _ = SendMessageW(st.channel_combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
                    for ch in &st.channels {
                        let label = to_wide(&ch.display_label());
                        let _ = SendMessageW(
                            st.channel_combo,
                            CB_ADDSTRING,
                            WPARAM(0),
                            LPARAM(label.as_ptr() as isize),
                        );
                    }
                }

                if let Some(best_idx) = pick_best_channel(&st.channels, existing_id) {
                    unsafe {
                        let _ = SendMessageW(
                            st.channel_combo,
                            CB_SETCURSEL,
                            WPARAM(best_idx),
                            LPARAM(0),
                        );
                    }
                    // Stop invite polling once we found channels!
                    if st.invite_poll_remaining > 0 {
                        st.invite_poll_remaining = 0;
                        unsafe {
                            let _ = KillTimer(st.hwnd, TIMER_INVITE_POLL);
                        }
                    }
                    if probe.message_content_intent == Some(false) {
                        set_text(
                            st.status_label,
                            "Enable Message Content Intent in Bot Settings ↗, then click Save & Connect.",
                        );
                    } else if prev_count == 0 {
                        let picked = &st.channels[best_idx];
                        set_text(
                            st.status_label,
                            &format!(
                                "Found #{} ({}). Click Save & Connect!",
                                picked.channel_name, picked.guild_name
                            ),
                        );
                    } else {
                        set_text(st.status_label, "Channels updated. Pick one and click Save & Connect.");
                    }
                } else if st.invite_poll_remaining > 0 {
                    set_text(
                        st.status_label,
                        "Waiting for bot to join your server… finish authorizing in your browser.",
                    );
                } else if probe.guild_count == 0 {
                    set_text(
                        st.status_label,
                        "Step 2: Click \"Invite Bot to Server ↗\" to add your bot, and channels will appear here.",
                    );
                } else {
                    set_text(
                        st.status_label,
                        "Bot is in your server, but can't see any text channels. Check channel permissions or paste a channel link.",
                    );
                }
            }
            Err(err) => {
                st.bot_settings_url = None;
                st.cached_invite_url = None;
                set_text(st.dev_portal_btn, "Dev Portal ↗");
                set_text(st.token_info_label, &err);
                set_text(st.status_label, &err);
            }
        }
    });
}

fn resolve_channel_id_from_state(st: &SettingsState) -> Option<u64> {
    let raw = get_text(st.channel_combo);
    // 1. Check if ComboBox selection matches current text.
    let sel = unsafe { SendMessageW(st.channel_combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 };
    if sel >= 0 {
        if let Some(ch) = st.channels.get(sel as usize) {
            if raw.is_empty() || raw == ch.display_label() {
                return Some(ch.id);
            }
        }
    }
    // 2. Check exact label match in discovered channels.
    if let Some(ch) = st.channels.iter().find(|c| c.display_label() == raw) {
        return Some(ch.id);
    }
    // 3. Fall back to parsing raw ID / link / mention.
    parse_channel_id(&raw)
}

fn capture_form_for_parent(st: &SettingsState) -> (HWND, String, String, bool) {
    let tok = get_text(st.token_edit);
    let ch_str = resolve_channel_id_from_state(st)
        .map(|id| id.to_string())
        .unwrap_or_else(|| get_text(st.channel_combo));
    let checked = unsafe {
        SendMessageW(st.mute_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize == BST_CHECKED
    };
    (st.parent_hwnd, tok, ch_str, checked)
}

fn trigger_probe_now(st: &mut SettingsState, force: bool) {
    let tok = get_text(st.token_edit);
    if tok.is_empty() {
        return;
    }
    if !force && tok == st.last_probed_token {
        return;
    }
    st.last_probed_token = tok.clone();
    set_text(st.token_info_label, "Checking bot token & loading channels…");
    LAST_FORM.with(|f| *f.borrow_mut() = Some((tok, String::new(), false)));
    unsafe {
        let _ = PostMessageW(st.parent_hwnd, WM_SETTINGS_PROBE, WPARAM(0), LPARAM(0));
    }
}

pub fn open_settings(
    parent_hwnd: HWND,
    current_token: &str,
    current_channel: Option<u64>,
    muted: bool,
) {
    let existing = SETTINGS_HWND.with(|s| *s.borrow());
    if let Some(h) = existing {
        unsafe {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
        return;
    }

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls_name = w!("PromptsBotSettingsClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(6 as *mut _), // COLOR_WINDOW + 1
            lpszClassName: cls_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let dpi = GetDpiForWindow(parent_hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let s = |v: i32| ((v as f32) * scale).round() as i32;

        let win_w = s(520);
        let win_h = s(404);

        // Center on the same monitor as the popup.
        let mon = MonitorFromWindow(parent_hwnd, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let wa = if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let x = wa.left + ((wa.right - wa.left) - win_w) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - win_h) / 2;

        let is_first_setup = current_token.is_empty() || current_channel.is_none();
        let title = if is_first_setup {
            w!("PromptsBot — Quick Setup")
        } else {
            w!("PromptsBot — Settings")
        };

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            cls_name,
            title,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            win_w,
            win_h,
            parent_hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            return;
        }

        let font_regular = CreateFontW(
            -s(14),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        );
        let font_bold = CreateFontW(
            -s(14),
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        );

        let pad = 20;
        let content_w = 464;

        // ── Step 1: Bot Token ────────────────────────────────────────────────
        let h1 = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("1. Create a Discord Bot & paste its token"),
            WS_CHILD | WS_VISIBLE,
            s(pad),
            s(16),
            s(content_w),
            s(20),
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(h1, font_bold);

        let hint1 = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("Dev Portal → New Application → Bot → turn ON \"Message Content Intent\" → Reset Token → Copy"),
            WS_CHILD | WS_VISIBLE,
            s(pad),
            s(36),
            s(content_w),
            s(32),
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(hint1, font_regular);

        let tok_w = to_wide(current_token);
        let token_edit = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            w!("EDIT"),
            PCWSTR(tok_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WINDOW_STYLE((ES_AUTOHSCROLL | ES_PASSWORD) as u32),
            s(pad),
            s(72),
            s(278),
            s(26),
            hwnd,
            HMENU(ID_TOKEN_EDIT as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(token_edit, font_regular);

        let paste_btn = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Paste"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            s(pad + 286),
            s(71),
            s(62),
            s(28),
            hwnd,
            HMENU(ID_PASTE_BTN as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(paste_btn, font_regular);

        let dev_portal_btn = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Dev Portal ↗"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            s(pad + 356),
            s(71),
            s(108),
            s(28),
            hwnd,
            HMENU(ID_DEV_PORTAL_BTN as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(dev_portal_btn, font_regular);

        let token_info_label = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            if current_token.is_empty() {
                w!("Click \"Dev Portal ↗\", then paste your token above.")
            } else {
                w!("Checking saved token…")
            },
            WS_CHILD | WS_VISIBLE,
            s(pad),
            s(104),
            s(content_w),
            s(20),
            hwnd,
            HMENU(ID_TOKEN_INFO_LABEL as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(token_info_label, font_regular);

        // ── Step 2: Invite Bot ───────────────────────────────────────────────
        let h2 = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("2. Add the bot to your Discord server"),
            WS_CHILD | WS_VISIBLE,
            s(pad),
            s(136),
            s(content_w),
            s(20),
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(h2, font_bold);

        let invite_btn = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Invite Bot to Server ↗"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            s(pad),
            s(160),
            s(170),
            s(28),
            hwnd,
            HMENU(ID_INVITE_BTN as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(invite_btn, font_regular);

        let hint2 = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("Permissions are pre-checked. Channels auto-load once added."),
            WS_CHILD | WS_VISIBLE,
            s(pad + 180),
            s(162),
            s(content_w - 180),
            s(32),
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(hint2, font_regular);

        // ── Step 3: Pick Channel ─────────────────────────────────────────────
        let h3 = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("3. Pick your prompts channel (or paste a channel link)"),
            WS_CHILD | WS_VISIBLE,
            s(pad),
            s(204),
            s(content_w),
            s(20),
            hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(h3, font_bold);

        let ch_str = current_channel.map(|id| id.to_string()).unwrap_or_default();
        let ch_w = to_wide(&ch_str);
        let channel_combo = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("COMBOBOX"),
            PCWSTR(ch_w.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | WS_BORDER
                | WINDOW_STYLE((CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32),
            s(pad),
            s(228),
            s(376),
            s(200),
            hwnd,
            HMENU(ID_CHANNEL_COMBO as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(channel_combo, font_regular);
        if !ch_str.is_empty() {
            set_text(channel_combo, &ch_str);
        }

        let refresh_btn = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Refresh"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            s(pad + 384),
            s(227),
            s(80),
            s(28),
            hwnd,
            HMENU(ID_REFRESH_BTN as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(refresh_btn, font_regular);

        let mute_check = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Mute arrival sound"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            s(pad),
            s(266),
            s(220),
            s(22),
            hwnd,
            HMENU(ID_MUTE_CHECK as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(mute_check, font_regular);
        let _ = SendMessageW(
            mute_check,
            BM_SETCHECK,
            WPARAM(if muted { BST_CHECKED } else { BST_UNCHECKED }),
            LPARAM(0),
        );

        // ── Footer: Status + Actions ─────────────────────────────────────────
        let status_label = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            if is_first_setup {
                w!("Paste your bot token to get started — PromptsBot will find your channels automatically.")
            } else {
                w!("Update settings or click Test to verify your connection.")
            },
            WS_CHILD | WS_VISIBLE,
            s(pad),
            s(302),
            s(250),
            s(46),
            hwnd,
            HMENU(ID_STATUS_LABEL as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(status_label, font_regular);

        let test_btn = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Test"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            s(pad + 262),
            s(308),
            s(74),
            s(30),
            hwnd,
            HMENU(ID_TEST_BTN as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(test_btn, font_regular);

        let save_btn = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("BUTTON"),
            w!("Save & Connect"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            s(pad + 344),
            s(308),
            s(120),
            s(30),
            hwnd,
            HMENU(ID_SAVE_BTN as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        apply_font(save_btn, font_bold);

        SETTINGS_HWND.with(|slot| *slot.borrow_mut() = Some(hwnd));
        STATE.with(|slot| {
            let mut st = SettingsState {
                hwnd,
                parent_hwnd,
                token_edit,
                token_info_label,
                dev_portal_btn,
                channel_combo,
                mute_check,
                status_label,
                font_regular,
                font_bold,
                channels: Vec::new(),
                current_channel_id: current_channel,
                last_probed_token: String::new(),
                bot_settings_url: None,
                cached_invite_url: None,
                invite_poll_remaining: 0,
                close_on_connect: false,
                suppress_token_change: false,
            };
            if !current_token.is_empty() {
                trigger_probe_now(&mut st, true);
            }
            *slot.borrow_mut() = Some(st);
        });

        let _ = SetForegroundWindow(hwnd);
    }
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as isize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;

            if id == ID_TOKEN_EDIT && code == EN_CHANGE {
                STATE.with(|s| {
                    if let Some(st) = s.borrow().as_ref() {
                        if !st.suppress_token_change {
                            let tok = get_text(st.token_edit);
                            if looks_like_bot_token(&tok) && tok != st.last_probed_token {
                                let _ = SetTimer(hwnd, TIMER_DEBOUNCE_PROBE, 450, None);
                            }
                        }
                    }
                });
                return LRESULT(0);
            }

            match id {
                ID_DEV_PORTAL_BTN => {
                    let url = STATE.with(|s| {
                        s.borrow()
                            .as_ref()
                            .and_then(|st| st.bot_settings_url.clone())
                            .unwrap_or_else(|| {
                                "https://discord.com/developers/applications".to_string()
                            })
                    });
                    open_url_in_browser(&url);
                    set_status_text(
                        "Opened Discord Developer Portal. Enable Message Content Intent → Save → Reset Token → Copy.",
                    );
                }
                ID_PASTE_BTN => match clipboard::read_text(hwnd) {
                    Ok(text) => {
                        let cleaned = text.trim().to_string();
                        if cleaned.is_empty() {
                            set_status_text("Clipboard is empty.");
                        } else {
                            STATE.with(|s| {
                                if let Some(st) = s.borrow_mut().as_mut() {
                                    st.suppress_token_change = true;
                                    set_text(st.token_edit, &cleaned);
                                    st.suppress_token_change = false;
                                    trigger_probe_now(st, true);
                                }
                            });
                        }
                    }
                    Err(e) => set_status_text(&format!("Couldn't read clipboard: {e}")),
                },
                ID_REFRESH_BTN => {
                    STATE.with(|s| {
                        if let Some(st) = s.borrow_mut().as_mut() {
                            if get_text(st.token_edit).is_empty() {
                                set_status_text("Paste your bot token in Step 1 first.");
                            } else {
                                set_status_text("Refreshing servers and channels…");
                                trigger_probe_now(st, true);
                            }
                        }
                    });
                }
                ID_INVITE_BTN => {
                    let action = STATE.with(|s| {
                        let mut guard = s.borrow_mut();
                        let st = guard.as_mut()?;
                        let tok = get_text(st.token_edit);
                        if tok.is_empty() {
                            set_text(
                                st.status_label,
                                "Paste your bot token in Step 1 first so I can build the invite link.",
                            );
                            return None;
                        }
                        // Start gentle polling so channels auto-appear right after user authorizes.
                        st.invite_poll_remaining = 45;
                        let _ = SetTimer(hwnd, TIMER_INVITE_POLL, 2500, None);

                        if let Some(url) = st.cached_invite_url.clone() {
                            set_text(
                                st.status_label,
                                "Opened invite link! Authorize the bot and channels will load automatically.",
                            );
                            return Some((Some(url), None));
                        }
                        let captured = capture_form_for_parent(st);
                        set_text(st.status_label, "Opening pre-filled bot invite link…");
                        Some((None, Some(captured)))
                    });

                    if let Some((cached_url, fallback_form)) = action {
                        if let Some(url) = cached_url {
                            open_url_in_browser(&url);
                        } else if let Some((parent, tok, ch, muted)) = fallback_form {
                            LAST_FORM.with(|f| *f.borrow_mut() = Some((tok, ch, muted)));
                            let _ = PostMessageW(parent, WM_SETTINGS_INVITE, WPARAM(0), LPARAM(0));
                        }
                    }
                }
                ID_SAVE_BTN | ID_TEST_BTN => {
                    let captured = STATE.with(|s| {
                        let mut guard = s.borrow_mut();
                        let st = guard.as_mut()?;
                        if id == ID_SAVE_BTN {
                            st.close_on_connect = true;
                        }
                        Some(capture_form_for_parent(st))
                    });
                    if let Some((parent, tok, ch, muted)) = captured {
                        LAST_FORM.with(|f| *f.borrow_mut() = Some((tok, ch, muted)));
                        let notify = if id == ID_SAVE_BTN {
                            set_status_text("Saving and connecting…");
                            WM_SETTINGS_SAVED
                        } else {
                            set_status_text("Testing connection…");
                            WM_SETTINGS_TEST
                        };
                        let _ = PostMessageW(parent, notify, WPARAM(0), LPARAM(0));
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_DEBOUNCE_PROBE {
                let _ = KillTimer(hwnd, TIMER_DEBOUNCE_PROBE);
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        trigger_probe_now(st, false);
                    }
                });
            } else if wparam.0 == TIMER_INVITE_POLL {
                STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        if st.invite_poll_remaining == 0 {
                            let _ = KillTimer(hwnd, TIMER_INVITE_POLL);
                            return;
                        }
                        st.invite_poll_remaining -= 1;
                        trigger_probe_now(st, true);
                    }
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_DEBOUNCE_PROBE);
            let _ = KillTimer(hwnd, TIMER_INVITE_POLL);
            SETTINGS_HWND.with(|s| *s.borrow_mut() = None);
            STATE.with(|s| {
                if let Some(st) = s.borrow_mut().take() {
                    if !st.font_regular.0.is_null() {
                        let _ = DeleteObject(st.font_regular);
                    }
                    if !st.font_bold.0.is_null() {
                        let _ = DeleteObject(st.font_bold);
                    }
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
