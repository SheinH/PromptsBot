use std::cell::RefCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowTextLengthW, GetWindowTextW,
    LoadCursorW, PostMessageW, RegisterClassW, SendMessageW, SetWindowTextW, ShowWindow,
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW,
    ES_AUTOHSCROLL, ES_PASSWORD, HMENU, IDC_ARROW, SW_SHOW, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const ID_TOKEN_EDIT: isize = 201;
const ID_CHANNEL_EDIT: isize = 202;
const ID_MUTE_CHECK: isize = 203;
const ID_SAVE_BTN: isize = 204;
const ID_TEST_BTN: isize = 205;
const ID_STATUS_LABEL: isize = 206;
const ID_DEV_PORTAL_BTN: isize = 207;
const ID_INVITE_BTN: isize = 208;

const BST_CHECKED: usize = 1;
const BST_UNCHECKED: usize = 0;

pub const WM_SETTINGS_SAVED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 201;
pub const WM_SETTINGS_TEST: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 202;
pub const WM_SETTINGS_INVITE: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 203;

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

struct SettingsControls {
    parent_hwnd: HWND,
    token_edit: HWND,
    channel_edit: HWND,
    mute_check: HWND,
    status_label: HWND,
}

thread_local! {
    static SETTINGS_HWND: RefCell<Option<HWND>> = const { RefCell::new(None) };
    static CONTROLS: RefCell<Option<SettingsControls>> = const { RefCell::new(None) };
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

pub fn take_last_form() -> Option<(String, String, bool)> {
    LAST_FORM.with(|f| f.borrow_mut().take())
}

pub fn set_status_text(msg: &str) {
    CONTROLS.with(|c| {
        if let Some(ctrl) = c.borrow().as_ref() {
            let wide = to_wide(msg);
            unsafe {
                let _ = SetWindowTextW(ctrl.status_label, PCWSTR(wide.as_ptr()));
            }
        }
    });
}

pub fn open_settings(parent_hwnd: HWND, current_token: &str, current_channel: Option<u64>, muted: bool) {
    let existing = SETTINGS_HWND.with(|s| *s.borrow());
    if let Some(h) = existing {
        unsafe {
            let _ = ShowWindow(h, SW_SHOW);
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

        let hwnd = CreateWindowExW(
            Default::default(),
            cls_name,
            w!("PromptsBot — Settings"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            260,
            220,
            460,
            306,
            parent_hwnd,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            return;
        }

        let _ = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Discord Bot Token:"),
            WS_CHILD | WS_VISIBLE,
            20,
            18,
            400,
            20,
            hwnd,
            None,
            hinst,
            None,
        );

        let tok_w = to_wide(current_token);
        let token_edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(tok_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE((ES_AUTOHSCROLL | ES_PASSWORD) as u32),
            20,
            40,
            404,
            24,
            hwnd,
            HMENU(ID_TOKEN_EDIT as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();

        let _ = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Channel ID or link (#prompts):"),
            WS_CHILD | WS_VISIBLE,
            20,
            76,
            400,
            20,
            hwnd,
            None,
            hinst,
            None,
        );

        let ch_str = current_channel.map(|id| id.to_string()).unwrap_or_default();
        let ch_w = to_wide(&ch_str);
        let channel_edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(ch_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            20,
            98,
            404,
            24,
            hwnd,
            HMENU(ID_CHANNEL_EDIT as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();

        let mute_check = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Mute arrival sound"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            20,
            134,
            220,
            22,
            hwnd,
            HMENU(ID_MUTE_CHECK as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        let _ = SendMessageW(
            mute_check,
            BM_SETCHECK,
            WPARAM(if muted { BST_CHECKED } else { BST_UNCHECKED }),
            LPARAM(0),
        );

        let _ = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Open Dev Portal"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            20,
            168,
            124,
            28,
            hwnd,
            HMENU(ID_DEV_PORTAL_BTN as *mut _),
            hinst,
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Invite Bot…"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            152,
            168,
            100,
            28,
            hwnd,
            HMENU(ID_INVITE_BTN as *mut _),
            hinst,
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Test"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            260,
            168,
            76,
            28,
            hwnd,
            HMENU(ID_TEST_BTN as *mut _),
            hinst,
            None,
        );

        let _ = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Save"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
            344,
            168,
            80,
            28,
            hwnd,
            HMENU(ID_SAVE_BTN as *mut _),
            hinst,
            None,
        );

        let status_label = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Paste token (from Dev Portal) → click Invite Bot… → paste channel link → Save."),
            WS_CHILD | WS_VISIBLE,
            20,
            206,
            404,
            44,
            hwnd,
            HMENU(ID_STATUS_LABEL as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();

        SETTINGS_HWND.with(|s| *s.borrow_mut() = Some(hwnd));
        CONTROLS.with(|c| {
            *c.borrow_mut() = Some(SettingsControls {
                parent_hwnd,
                token_edit,
                channel_edit,
                mute_check,
                status_label,
            });
        });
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
            if id == ID_DEV_PORTAL_BTN {
                open_url_in_browser("https://discord.com/developers/applications");
                set_status_text("Opened Developer Portal. Create app → Bot → Reset Token & enable Message Content Intent.");
            } else if id == ID_SAVE_BTN || id == ID_TEST_BTN || id == ID_INVITE_BTN {
                let captured = CONTROLS.with(|c| {
                    c.borrow().as_ref().map(|ctrl| {
                        let tok = get_text(ctrl.token_edit);
                        let ch = get_text(ctrl.channel_edit);
                        let checked = SendMessageW(ctrl.mute_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize == BST_CHECKED;
                        (ctrl.parent_hwnd, tok, ch, checked)
                    })
                });
                if let Some((parent, tok, ch, muted)) = captured {
                    LAST_FORM.with(|f| *f.borrow_mut() = Some((tok, ch, muted)));
                    let notify = if id == ID_SAVE_BTN {
                        set_status_text("Saved. Connecting…");
                        WM_SETTINGS_SAVED
                    } else if id == ID_INVITE_BTN {
                        set_status_text("Opening pre-filled bot invite link…");
                        WM_SETTINGS_INVITE
                    } else {
                        set_status_text("Testing connection…");
                        WM_SETTINGS_TEST
                    };
                    let _ = PostMessageW(parent, notify, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            SETTINGS_HWND.with(|s| *s.borrow_mut() = None);
            CONTROLS.with(|c| *c.borrow_mut() = None);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
