use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, SetForegroundWindow,
    TrackPopupMenu, IDI_APPLICATION, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
};

use crate::app::{ConnectionState, WM_APP_TRAY};

pub const ID_TRAY_TOGGLE_POPUP: usize = 1001;
pub const ID_TRAY_TOGGLE_MUTE: usize = 1002;
pub const ID_TRAY_SETTINGS: usize = 1003;
pub const ID_TRAY_QUIT: usize = 1004;

pub struct TrayIcon {
    hwnd: HWND,
    added: bool,
}

fn to_wide_fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    for (i, u) in s.encode_utf16().take(N - 1).enumerate() {
        buf[i] = u;
    }
    buf
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn status_label(state: &ConnectionState) -> &'static str {
    match state {
        ConnectionState::Connected => "PromptsBot — Connected",
        ConnectionState::Connecting => "PromptsBot — Connecting…",
        ConnectionState::Disconnected => "PromptsBot — Not configured",
        ConnectionState::Error(_) => "PromptsBot — Error",
    }
}

impl TrayIcon {
    pub fn add(hwnd: HWND, state: &ConnectionState) -> Self {
        let tip = to_wide_fixed::<128>(status_label(state));
        let icon = unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() };
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: icon,
            szTip: tip,
            ..Default::default()
        };
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data).as_bool() };
        Self { hwnd, added }
    }

    pub fn update_status(&self, state: &ConnectionState) {
        if !self.added {
            return;
        }
        let tip = to_wide_fixed::<128>(status_label(state));
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_TIP,
            szTip: tip,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    pub fn show_menu(&self, state: &ConnectionState, popup_visible: bool, muted: bool) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let title = to_wide(status_label(state));
            let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, 0, PCWSTR(title.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let toggle_text = to_wide(if popup_visible { "Hide popup" } else { "Show popup" });
            let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_TOGGLE_POPUP, PCWSTR(toggle_text.as_ptr()));

            let mute_text = to_wide("Mute sounds");
            let mute_flags = if muted { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, mute_flags, ID_TRAY_TOGGLE_MUTE, PCWSTR(mute_text.as_ptr()));

            let settings_text = to_wide("Settings…");
            let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_SETTINGS, PCWSTR(settings_text.as_ptr()));

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            let quit_text = to_wide("Quit");
            let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_QUIT, PCWSTR(quit_text.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
        }
    }
}
