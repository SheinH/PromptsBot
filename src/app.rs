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

/// A text channel discovered via the Discord API for the configured bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredChannel {
    pub id: u64,
    pub guild_name: String,
    pub channel_name: String,
}

impl DiscoveredChannel {
    pub fn display_label(&self) -> String {
        format!("#{}  ({})", self.channel_name, self.guild_name)
    }
}

/// Result of inspecting a bot token (identity, intent status, invite URL, and accessible channels).
#[derive(Debug, Clone)]
pub struct BotProbeResult {
    pub bot_name: String,
    pub invite_url: String,
    pub bot_settings_url: String,
    /// `Some(true)` = enabled, `Some(false)` = disabled, `None` = unknown.
    pub message_content_intent: Option<bool>,
    pub guild_count: usize,
    pub channels: Vec<DiscoveredChannel>,
}

/// Messages sent from the background Tokio worker to the Win32 UI thread.
#[derive(Debug, Clone)]
pub enum WorkerEvent {
    NewPrompt(PromptItem),
    Status(ConnectionState),
    TestResult(Result<String, String>),
    InviteUrl(Result<String, String>),
    BotProbe(Result<BotProbeResult, String>),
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
    ProbeBot {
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
/// - Channel mention: `<#1583574322860003348>`
/// - `server_id/channel_id`
/// - Full channel link: `https://discord.com/channels/<guild_id>/<channel_id>[/<msg_id>]`
pub fn parse_channel_id(input: &str) -> Option<u64> {
    let trimmed = input.trim().trim_end_matches('/');
    if let Ok(id) = trimmed.parse::<u64>() {
        return Some(id);
    }
    if let Some(inner) = trimmed.strip_prefix("<#").and_then(|s| s.strip_suffix('>')) {
        if let Ok(id) = inner.parse::<u64>() {
            return Some(id);
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("https://discord.com/channels/")
        .or_else(|| trimmed.strip_prefix("https://ptb.discord.com/channels/"))
        .or_else(|| trimmed.strip_prefix("https://canary.discord.com/channels/"))
        .or_else(|| trimmed.strip_prefix("https://discordapp.com/channels/"))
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

/// Choose the best default channel index from a discovered list:
/// 1. Matches `current_id` if already configured
/// 2. Exact name `prompts` (case-insensitive)
/// 3. Name containing `prompt` (case-insensitive)
/// 4. First channel in the list
pub fn pick_best_channel(channels: &[DiscoveredChannel], current_id: Option<u64>) -> Option<usize> {
    if channels.is_empty() {
        return None;
    }
    if let Some(cur) = current_id {
        if let Some(idx) = channels.iter().position(|c| c.id == cur) {
            return Some(idx);
        }
    }
    if let Some(idx) = channels
        .iter()
        .position(|c| c.channel_name.eq_ignore_ascii_case("prompts"))
    {
        return Some(idx);
    }
    if let Some(idx) = channels
        .iter()
        .position(|c| c.channel_name.to_ascii_lowercase().contains("prompt"))
    {
        return Some(idx);
    }
    Some(0)
}

#[cfg(test)]
mod tests {
    use super::{parse_channel_id, pick_best_channel, DiscoveredChannel};

    #[test]
    fn parses_plain_pair_and_full_discord_links() {
        assert_eq!(parse_channel_id("1583574322860003348"), Some(1583574322860003348));
        assert_eq!(parse_channel_id("<#1583574322860003348>"), Some(1583574322860003348));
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

    #[test]
    fn picks_prompts_channel_automatically() {
        let channels = vec![
            DiscoveredChannel { id: 1, guild_name: "Home".into(), channel_name: "general".into() },
            DiscoveredChannel { id: 2, guild_name: "Home".into(), channel_name: "prompts".into() },
            DiscoveredChannel { id: 3, guild_name: "Home".into(), channel_name: "random".into() },
        ];
        assert_eq!(pick_best_channel(&channels, None), Some(1));
        assert_eq!(pick_best_channel(&channels, Some(3)), Some(2));
        assert_eq!(pick_best_channel(&[], None), None);
    }
}
