use anyhow::{anyhow, Result};
use windows::core::PCWSTR;
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

const TARGET_NAME: &str = "PromptsBot/DiscordBotToken";

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Read the Discord bot token from Windows Credential Manager.
pub fn load_bot_token() -> Result<Option<String>> {
    let target = to_wide(TARGET_NAME);
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    unsafe {
        let res = CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut ptr);
        if res.is_err() {
            return Ok(None);
        }
        if ptr.is_null() {
            return Ok(None);
        }
        let cred = &*ptr;
        let len = cred.CredentialBlobSize as usize;
        let token = if len == 0 || cred.CredentialBlob.is_null() {
            None
        } else {
            let bytes = std::slice::from_raw_parts(cred.CredentialBlob, len);
            let s = String::from_utf8_lossy(bytes).trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        };
        CredFree(ptr as *const _);
        Ok(token)
    }
}

/// Store the Discord bot token securely in Windows Credential Manager.
pub fn save_bot_token(token: &str) -> Result<()> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return delete_bot_token();
    }
    let mut target = to_wide(TARGET_NAME);
    let mut user = to_wide("PromptsBot");
    let mut blob = trimmed.as_bytes().to_vec();

    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: windows::core::PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: windows::core::PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };

    unsafe {
        CredWriteW(&cred, 0).map_err(|e| anyhow!("CredWriteW failed: {e}"))?;
    }
    Ok(())
}

/// Delete the stored Discord bot token from Windows Credential Manager.
pub fn delete_bot_token() -> Result<()> {
    let target = to_wide(TARGET_NAME);
    unsafe {
        let _ = CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0);
    }
    Ok(())
}
