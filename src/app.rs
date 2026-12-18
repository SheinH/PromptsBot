use crate::prompt::PromptItem;

pub const WM_APP_EVENT: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 101;
pub const WM_APP_TRAY: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 102;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

/// Messages sent from the background Tokio worker to the Win32 UI thread.
#[derive(Debug, Clone)]
pub enum WorkerEvent {
    NewPrompt(PromptItem),
    Status(ConnectionState),
    TestResult(Result<String, String>),
    InviteUrl(Result<String, String>),
}

/// Commands sent from the Win32 UI thread to the background Tokio worker.
#[derive(Debug, Clone)]
pub enum UiCommand {
    Reconfigure {
        token: String,
        channel_id: u64,
    },
    TestConnection {
        token: String,
        channel_id: u64,
    },
    GenerateInviteUrl {
        token: String,
    },
    MarkCopied {
        message_id: u64,
        react: bool,
    },
    Dismiss {
        message_id: u64,
        react_cross: bool,
    },
    RestorePrompt {
        message_id: u64,
        copied: bool,
        dismissed: bool,
    },
    SetMuted(bool),
    SetPopupVisible(bool),
    Shutdown,
}

/// Format a Unix timestamp into a short local clock label (e.g. "2:41 PM").
pub fn format_time(unix: i64) -> String {
    use chrono::{DateTime, Local, Utc};
    DateTime::<Utc>::from_timestamp(unix, 0)
        .map(|dt| dt.with_timezone(&Local).format("%-I:%M %p").to_string())
        .unwrap_or_else(|| "now".into())
}

/// Play the Windows default notification sound gently without blocking the UI thread.
pub fn play_arrival_sound() {
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_ASYNC, SND_NODEFAULT};
    use windows::core::w;
    unsafe {
        let _ = PlaySoundW(w!("SystemNotification"), None, SND_ALIAS | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Parse a Discord channel ID from:
/// - Plain ID: `1583574322860003348`
/// - `server_id/channel_id`
/// - Full channel link: `https://discord.com/channels/<guild_id>/<channel_id>[/<msg_id>]`
pub fn parse_channel_id(input: &str) -> Option<u64> {
    let trimmed = input.trim().trim_end_matches('/');
    if let Ok(id) = trimmed.parse::<u64>() {
        return Some(id);
    }
    if let Some(rest) = trimmed
        .strip_prefix("https://discord.com/channels/")
        .or_else(|| trimmed.strip_prefix("https://ptb.discord.com/channels/"))
        .or_else(|| trimmed.strip_prefix("https://canary.discord.com/channels/"))
    {
        let mut parts = rest.split('/');
        let _guild = parts.next()?;
        let channel = parts.next()?;
        return channel.parse::<u64>().ok();
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        return parts[1].parse::<u64>().ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::parse_channel_id;

    #[test]
    fn parses_plain_pair_and_full_discord_links() {
        assert_eq!(parse_channel_id("1583574322860003348"), Some(1583574322860003348));
        assert_eq!(
            parse_channel_id("1583574289339121669/1583574322860003348"),
            Some(1583574322860003348)
        );
        assert_eq!(
            parse_channel_id("https://discord.com/channels/1583574289339121669/1583574322860003348"),
            Some(1583574322860003348)
        );
        assert_eq!(
            parse_channel_id("https://discord.com/channels/1583574289339121669/1583574322860003348/999"),
            Some(1583574322860003348)
        );
        assert_eq!(parse_channel_id("not-an-id"), None);
    }
}
