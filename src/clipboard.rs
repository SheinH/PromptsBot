use anyhow::{anyhow, Result};
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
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

/// Read Unicode text from the Windows clipboard (`CF_UNICODETEXT`).
pub fn read_text(hwnd: HWND) -> Result<String> {
    let mut opened = false;
    for attempt in 0..4 {
        if unsafe { OpenClipboard(hwnd) }.is_ok() {
            opened = true;
            break;
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    if !opened {
        return Err(anyhow!("Clipboard is locked by another application"));
    }

    let result = (|| -> Result<String> {
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT)
                .map_err(|_| anyhow!("Clipboard does not contain text"))?;
            let hglobal = HGLOBAL(handle.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return Err(anyhow!("Failed to read clipboard text"));
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 65_536 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            Ok(text)
        }
    })();

    unsafe {
        let _ = CloseClipboard();
    }
    result
}
