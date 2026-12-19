use std::sync::{Arc, Mutex};
use std::time::Duration;

use serenity::async_trait;
use serenity::builder::GetMessages;
use serenity::client::{Client, Context, EventHandler};
use serenity::http::Http;
use serenity::model::application::ApplicationFlags;
use serenity::model::channel::{ChannelType, Message, ReactionType};
use serenity::model::gateway::Ready;
use serenity::model::id::{ChannelId, MessageId};
use serenity::prelude::GatewayIntents;
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::app::{
    play_arrival_sound, BotProbeResult, ConnectionState, DiscoveredChannel, UiCommand, WorkerEvent,
    WM_APP_EVENT,
};
use crate::prompt::{combine_parts, sanitize_prompt, PromptItem, PromptStatus, SanitizeResult, MAX_ATTACHMENT_BYTES};
use crate::storage::Storage;

pub struct WorkerBridge {
    pub hwnd: isize,
    pub event_tx: std::sync::mpsc::Sender<WorkerEvent>,
}

impl WorkerBridge {
    pub fn send(&self, ev: WorkerEvent) {
        let _ = self.event_tx.send(ev);
        if self.hwnd != 0 {
            unsafe {
                let _ = PostMessageW(HWND(self.hwnd as *mut _), WM_APP_EVENT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

struct SharedState {
    storage: Mutex<Storage>,
    muted: Mutex<bool>,
    channel_id: Mutex<Option<u64>>,
    http: Mutex<Option<Arc<Http>>>,
    http_client: reqwest::Client,
    bridge: WorkerBridge,
}

struct RelayHandler {
    shared: Arc<SharedState>,
    configured_channel: u64,
}

#[async_trait]
impl EventHandler for RelayHandler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        info!("Discord gateway connected as {}", ready.user.name);
        {
            let mut h = self.shared.http.lock().unwrap();
            *h = Some(ctx.http.clone());
        }
        self.shared.bridge.send(WorkerEvent::Status(ConnectionState::Connected));

        // Reconcile messages missed while offline / disconnected.
        if let Err(e) = reconcile_channel(&self.shared, &ctx.http, self.configured_channel).await {
            warn!("Channel reconciliation error: {e:#}");
        }
        // Flush any queued reactions.
        flush_pending_reactions(&self.shared, &ctx.http, self.configured_channel).await;
    }

    async fn message(&self, _ctx: Context, msg: Message) {
        if msg.channel_id.get() != self.configured_channel {
            return;
        }
        if msg.author.bot || msg.webhook_id.is_some() {
            return;
        }
        process_incoming_message(&self.shared, &msg, true).await;
    }
}

async fn download_txt_attachment(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..3 {
        let resp = match client.get(url).timeout(Duration::from_secs(10)).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("download failed: {e}");
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(400 * (attempt as u64 + 1))).await;
                }
                continue;
            }
        };

        if let Some(len) = resp.content_length() {
            if len as usize > MAX_ATTACHMENT_BYTES {
                return Err("Attachment exceeds the 256 KB safety limit.".into());
            }
        }

        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                last_err = format!("failed reading attachment body: {e}");
                if attempt < 2 {
                    tokio::time::sleep(Duration::from_millis(400 * (attempt as u64 + 1))).await;
                }
                continue;
            }
        };

        if bytes.len() > MAX_ATTACHMENT_BYTES {
            return Err("Attachment exceeds the 256 KB safety limit.".into());
        }

        return std::str::from_utf8(&bytes)
            .map(|s| s.to_string())
            .map_err(|_| "Attachment is not valid UTF-8 text.".into());
    }
    Err(last_err)
}

async fn process_incoming_message(shared: &Arc<SharedState>, msg: &Message, play_sound: bool) {
    let sender = msg
        .member
        .as_ref()
        .and_then(|m| m.nick.clone())
        .or_else(|| msg.author.global_name.clone())
        .unwrap_or_else(|| msg.author.name.clone());

    let mut attachment_texts = Vec::new();
    let mut attachment_error: Option<String> = None;

    for att in &msg.attachments {
        let lower = att.filename.to_lowercase();
        if !lower.ends_with(".txt") {
            continue;
        }
        match download_txt_attachment(&shared.http_client, &att.url).await {
            Ok(text) => attachment_texts.push(text),
            Err(err) => {
                attachment_error = Some(format!("Attachment rejected ({}) — {}", att.filename, err));
                break;
            }
        }
    }

    let (content, status) = if let Some(err_msg) = attachment_error {
        (err_msg, PromptStatus::Error)
    } else {
        let combined = combine_parts(&msg.content, &attachment_texts);
        match sanitize_prompt(&combined) {
            SanitizeResult::Ok(clean) => (clean, PromptStatus::Ready),
            SanitizeResult::TooLong => (
                "Prompt rejected — exceeds the 20,000-character limit.".into(),
                PromptStatus::Error,
            ),
            SanitizeResult::Empty => return,
        }
    };

    let item = PromptItem {
        message_id: msg.id.get(),
        sender,
        content,
        timestamp_unix: msg.timestamp.unix_timestamp(),
        copied: false,
        dismissed: false,
        status,
    };

    let inserted = {
        let db = shared.storage.lock().unwrap();
        match db.insert_prompt(&item) {
            Ok(v) => v,
            Err(e) => {
                error!("SQLite insert failed: {e:#}");
                false
            }
        }
    };

    if inserted {
        shared.bridge.send(WorkerEvent::NewPrompt(item));
        if play_sound {
            let muted = *shared.muted.lock().unwrap();
            if !muted {
                play_arrival_sound();
            }
        }
    }
}

async fn reconcile_channel(
    shared: &Arc<SharedState>,
    http: &Arc<Http>,
    channel_id: u64,
) -> anyhow::Result<()> {
    let channel = ChannelId::new(channel_id);
    let checkpoint = {
        let db = shared.storage.lock().unwrap();
        db.load_settings()?.checkpoint_message_id
    };

    // First launch (no checkpoint): record latest message ID without importing history.
    let Some(mut after_id) = checkpoint else {
        let latest = channel
            .messages(http, GetMessages::new().limit(1))
            .await
            .unwrap_or_default();
        let now = chrono::Utc::now().timestamp();
        let id = latest.first().map(|m| m.id.get());
        let db = shared.storage.lock().unwrap();
        db.set_checkpoint(id, now)?;
        info!("Established initial sync checkpoint: {:?}", id);
        return Ok(());
    };

    // Subsequent launches / reconnects: fetch newer messages in ascending order.
    loop {
        let batch = channel
            .messages(http, GetMessages::new().after(MessageId::new(after_id)).limit(50))
            .await?;
        if batch.is_empty() {
            break;
        }
        let mut sorted = batch;
        sorted.sort_by_key(|m| m.id.get());
        let count = sorted.len();
        let mut last_id = after_id;
        let mut last_ts = chrono::Utc::now().timestamp();

        for msg in &sorted {
            if !msg.author.bot && msg.webhook_id.is_none() {
                process_incoming_message(shared, msg, false).await;
            }
            last_id = msg.id.get();
            last_ts = msg.timestamp.unix_timestamp();
        }

        after_id = last_id;
        {
            let db = shared.storage.lock().unwrap();
            db.set_checkpoint(Some(after_id), last_ts)?;
        }
        if count < 50 {
            break;
        }
    }

    Ok(())
}

async fn flush_pending_reactions(shared: &Arc<SharedState>, http: &Arc<Http>, channel_id: u64) {
    let pending = {
        let db = shared.storage.lock().unwrap();
        db.list_pending_reactions().unwrap_or_default()
    };
    if pending.is_empty() {
        return;
    }
    let channel = ChannelId::new(channel_id);
    for r in pending {
        let emoji = ReactionType::Unicode(r.emoji.clone());
        match channel.create_reaction(http, MessageId::new(r.message_id), emoji).await {
            Ok(()) => {
                let db = shared.storage.lock().unwrap();
                let _ = db.remove_pending_reaction(r.message_id, &r.emoji);
            }
            Err(e) => {
                warn!("Reaction retry failed for {}: {e}", r.message_id);
                let db = shared.storage.lock().unwrap();
                let _ = db.bump_reaction_attempt(r.message_id, &r.emoji);
            }
        }
    }
}

async fn check_message_content_intent(http: &Http) -> Option<bool> {
    let app = http.get_current_application_info().await.ok()?;
    let flags = app.flags?;
    let enabled = flags.contains(ApplicationFlags::GATEWAY_MESSAGE_CONTENT)
        || flags.contains(ApplicationFlags::GATEWAY_MESSAGE_CONTENT_LIMITED);
    Some(enabled)
}

async fn probe_bot(token: &str) -> Result<BotProbeResult, String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("Paste your bot token first.".into());
    }
    let http = Http::new(trimmed);
    let me = http
        .get_current_user()
        .await
        .map_err(|_| "Invalid bot token (check that you copied the full token from Bot → Reset Token).".to_string())?;

    let app_id = me.id.get();
    // Exact permissions bitmask:
    //   View Channels (1024) + Read Message History (65536) + Add Reactions (64) = 66624
    let invite_url = format!(
        "https://discord.com/oauth2/authorize?client_id={app_id}&scope=bot&permissions=66624"
    );
    let bot_settings_url = format!("https://discord.com/developers/applications/{app_id}/bot");

    let message_content_intent = check_message_content_intent(&http).await;

    let guilds = http.get_guilds(None, Some(100)).await.unwrap_or_default();
    let guild_count = guilds.len();
    let mut channels = Vec::new();

    for guild in &guilds {
        if let Ok(guild_channels) = http.get_channels(guild.id).await {
            let mut text_chs: Vec<_> = guild_channels
                .into_iter()
                .filter(|c| matches!(c.kind, ChannelType::Text | ChannelType::News))
                .collect();
            text_chs.sort_by_key(|c| c.position);
            for ch in text_chs {
                channels.push(DiscoveredChannel {
                    id: ch.id.get(),
                    guild_name: guild.name.clone(),
                    channel_name: ch.name,
                });
            }
        }
    }

    Ok(BotProbeResult {
        bot_name: me.name.clone(),
        invite_url,
        bot_settings_url,
        message_content_intent,
        guild_count,
        channels,
    })
}

async fn test_connection(token: &str, channel_id: u64) -> Result<String, String> {
    let http = Http::new(token.trim());
    let me = http
        .get_current_user()
        .await
        .map_err(|e| format!("Invalid bot token or network error: {e}"))?;
    if check_message_content_intent(&http).await == Some(false) {
        return Err(
            "Message Content Intent is OFF — enable it in Discord Dev Portal → Bot → Save Changes."
                .into(),
        );
    }
    let ch = ChannelId::new(channel_id)
        .to_channel(&http)
        .await
        .map_err(|_| format!("Bot can't see channel {channel_id} — invite it to the server or check channel permissions."))?;
    let ch_name = ch
        .guild()
        .map(|g| format!("#{}", g.name))
        .unwrap_or_else(|| channel_id.to_string());
    // Verify Read Message History permission
    ChannelId::new(channel_id)
        .messages(&http, GetMessages::new().limit(1))
        .await
        .map_err(|_| format!("Bot can't read message history in {ch_name} — check channel permissions."))?;
    Ok(format!("Ready! Connected as {} → {}", me.name, ch_name))
}

pub fn spawn_worker(
    storage: Storage,
    initial_token: Option<String>,
    initial_channel_id: Option<u64>,
    initial_muted: bool,
    bridge: WorkerBridge,
    mut cmd_rx: mpsc::UnboundedReceiver<UiCommand>,
) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("failed to start tokio runtime");

        rt.block_on(async move {
            let shared = Arc::new(SharedState {
                storage: Mutex::new(storage),
                muted: Mutex::new(initial_muted),
                channel_id: Mutex::new(initial_channel_id),
                http: Mutex::new(None),
                http_client: reqwest::Client::new(),
                bridge,
            });

            let mut active_task: Option<tokio::task::JoinHandle<()>> = None;

            let start_gateway = |shared: Arc<SharedState>, token: String, channel_id: u64| {
                shared.bridge.send(WorkerEvent::Status(ConnectionState::Connecting));
                tokio::spawn(async move {
                    let intents = GatewayIntents::GUILDS
                        | GatewayIntents::GUILD_MESSAGES
                        | GatewayIntents::MESSAGE_CONTENT;
                    let mut backoff_secs = 2u64;
                    loop {
                        let handler = RelayHandler {
                            shared: shared.clone(),
                            configured_channel: channel_id,
                        };
                        let client_res = Client::builder(&token, intents)
                            .event_handler(handler)
                            .await;
                        let mut client = match client_res {
                            Ok(c) => c,
                            Err(e) => {
                                shared.bridge.send(WorkerEvent::Status(ConnectionState::Error(
                                    format!("Config error: {e}"),
                                )));
                                return;
                            }
                        };
                        if let Err(e) = client.start().await {
                            let err_str = e.to_string();
                            warn!("Discord gateway exited: {err_str}");
                            if err_str.contains("Disallowed") || err_str.contains("4014") {
                                shared.bridge.send(WorkerEvent::Status(ConnectionState::Error(
                                    "Enable Message Content Intent in Discord Developer Portal → Bot → Save Changes.".into(),
                                )));
                                return;
                            }
                            shared.bridge.send(WorkerEvent::Status(ConnectionState::Error(
                                format!("Gateway error: {err_str}"),
                            )));
                        }
                        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                        shared.bridge.send(WorkerEvent::Status(ConnectionState::Connecting));
                        backoff_secs = (backoff_secs * 2).min(60);
                    }
                })
            };

            if let (Some(tok), Some(ch)) = (initial_token, initial_channel_id) {
                active_task = Some(start_gateway(shared.clone(), tok, ch));
            } else {
                shared.bridge.send(WorkerEvent::Status(ConnectionState::Disconnected));
            }

            let mut retry_tick = tokio::time::interval(Duration::from_secs(20));

            loop {
                tokio::select! {
                    _ = retry_tick.tick() => {
                        let maybe_http = shared.http.lock().unwrap().clone();
                        let maybe_ch = *shared.channel_id.lock().unwrap();
                        if let (Some(http), Some(ch)) = (maybe_http, maybe_ch) {
                            flush_pending_reactions(&shared, &http, ch).await;
                        }
                    }
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            UiCommand::Reconfigure { token, channel_id } => {
                                if let Some(handle) = active_task.take() {
                                    handle.abort();
                                }
                                {
                                    *shared.channel_id.lock().unwrap() = Some(channel_id);
                                    *shared.http.lock().unwrap() = None;
                                    let db = shared.storage.lock().unwrap();
                                    let _ = db.set_channel_id(Some(channel_id));
                                }
                                active_task = Some(start_gateway(shared.clone(), token, channel_id));
                            }
                            UiCommand::TestConnection { token, channel_id } => {
                                let shared_clone = shared.clone();
                                tokio::spawn(async move {
                                    let res = test_connection(&token, channel_id).await;
                                    shared_clone.bridge.send(WorkerEvent::TestResult(res));
                                });
                            }
                            UiCommand::GenerateInviteUrl { token } => {
                                let shared_clone = shared.clone();
                                tokio::spawn(async move {
                                    let http = Http::new(token.trim());
                                    let res = http
                                        .get_current_user()
                                        .await
                                        .map(|me| {
                                            // Exact permissions bitmask:
                                            //   View Channels (1024) + Read Message History (65536) + Add Reactions (64) = 66624
                                            format!(
                                                "https://discord.com/oauth2/authorize?client_id={}&scope=bot&permissions=66624",
                                                me.id.get()
                                            )
                                        })
                                        .map_err(|e| format!("Invalid bot token: {e}"));
                                    shared_clone.bridge.send(WorkerEvent::InviteUrl(res));
                                });
                            }
                            UiCommand::ProbeBot { token } => {
                                let shared_clone = shared.clone();
                                tokio::spawn(async move {
                                    let res = probe_bot(&token).await;
                                    shared_clone.bridge.send(WorkerEvent::BotProbe(res));
                                });
                            }
                            UiCommand::MarkCopied { message_id, react } => {
                                {
                                    let db = shared.storage.lock().unwrap();
                                    let _ = db.mark_copied(message_id);
                                    if react {
                                        let _ = db.enqueue_reaction(message_id, "✅");
                                    }
                                }
                                if react {
                                    let maybe_http = shared.http.lock().unwrap().clone();
                                    let maybe_ch = *shared.channel_id.lock().unwrap();
                                    if let (Some(http), Some(ch)) = (maybe_http, maybe_ch) {
                                        flush_pending_reactions(&shared, &http, ch).await;
                                    }
                                }
                            }
                            UiCommand::Dismiss { message_id, react_cross } => {
                                {
                                    let db = shared.storage.lock().unwrap();
                                    let _ = db.dismiss_prompt(message_id);
                                    if react_cross {
                                        let _ = db.enqueue_reaction(message_id, "❌");
                                    }
                                }
                                if react_cross {
                                    let maybe_http = shared.http.lock().unwrap().clone();
                                    let maybe_ch = *shared.channel_id.lock().unwrap();
                                    if let (Some(http), Some(ch)) = (maybe_http, maybe_ch) {
                                        flush_pending_reactions(&shared, &http, ch).await;
                                    }
                                }
                            }
                            UiCommand::RestorePrompt { message_id, copied, dismissed } => {
                                let db = shared.storage.lock().unwrap();
                                let _ = db.restore_prompt(message_id, copied, dismissed);
                            }
                            UiCommand::SetMuted(m) => {
                                *shared.muted.lock().unwrap() = m;
                                let db = shared.storage.lock().unwrap();
                                let _ = db.set_muted(m);
                            }
                            UiCommand::SetPopupVisible(v) => {
                                let db = shared.storage.lock().unwrap();
                                let _ = db.set_popup_visible(v);
                            }
                            UiCommand::Shutdown => {
                                if let Some(handle) = active_task.take() {
                                    handle.abort();
                                }
                                break;
                            }
                        }
                    }
                    else => break,
                }
            }
        });
    });
}
