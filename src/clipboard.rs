use anyhow::{anyhow, Result};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

const CF_UNICODETEXT: u32 = 13;

/// Copy text to the Windows clipboard using native `CF_UNICODETEXT`.
/// Retries briefly if another process temporarily holds the clipboard lock.
pub fn copy_text(hwnd: HWND, text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    let mut opened = false;
    for attempt in 0..6 {
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            opened = true;
            break;
        }
        if attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
    if !opened {
        return Err(anyhow!("Clipboard is locked by another application"));
    }

    let result = (|| -> Result<()> {
        unsafe {
            EmptyClipboard().map_err(|e| anyhow!("EmptyClipboard failed: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| anyhow!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                return Err(anyhow!("GlobalLock returned null"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0))
                .map_err(|e| anyhow!("SetClipboardData failed: {e}"))?;
        }
        Ok(())
    })();

    unsafe {
        let _ = CloseClipboard();
    }
    result
}
