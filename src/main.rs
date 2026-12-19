#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod credentials;
mod discord;
mod prompt;
mod storage;
mod ui;

use std::collections::HashSet;

use anyhow::Result;
use tokio::sync::mpsc::unbounded_channel;
use tracing::{info, warn};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::app::ConnectionState;
use crate::discord::WorkerBridge;
use crate::prompt::{PromptItem, PromptStatus};
use crate::storage::Storage;
use crate::ui::renderer::GlassRenderer;
use crate::ui::tray::TrayIcon;
use crate::ui::window::{create_popup_window, run_event_loop, AppState};

fn demo_prompts() -> Vec<PromptItem> {
    let now = chrono::Utc::now().timestamp();
    vec![
        PromptItem {
            message_id: 1003,
            sender: "Alex".into(),
            content: "Refactor the authentication middleware so that token refresh happens atomically without dropping concurrent requests.\n\nKeep the public trait unchanged and add an integration test covering expiry during flight.".into(),
            timestamp_unix: now - 45,
            copied: false,
            dismissed: false,
            status: PromptStatus::Ready,
        },
        PromptItem {
            message_id: 1002,
            sender: "Sam".into(),
            content: "Add a quick smoke test for the HLSL glass shader fallback when capture is unavailable.".into(),
            timestamp_unix: now - 180,
            copied: true,
            dismissed: false,
            status: PromptStatus::Ready,
        },
        PromptItem {
            message_id: 1001,
            sender: "Jordan".into(),
            content: "Prompt rejected — exceeds the 20,000-character limit.".into(),
            timestamp_unix: now - 420,
            copied: false,
            dismissed: false,
            status: PromptStatus::Error,
        },
    ]
}

fn init_logging() {
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_target(false)
        .try_init();
}

fn replace_existing_instance() {
    use windows::core::w;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindow, PostMessageW};
    use crate::ui::window::WM_APP_QUIT;

    unsafe {
        if let Ok(old) = FindWindowW(w!("PromptsBotPopupClass"), None) {
            if !old.0.is_null() {
                info!("Found existing PromptsBot instance; closing it cleanly");
                let _ = PostMessageW(old, WM_APP_QUIT, WPARAM(0), LPARAM(0));
                for _ in 0..30 {
                    if !IsWindow(old).as_bool() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }
}

fn main() -> Result<()> {
    init_logging();

    // Per-monitor DPI awareness (V2)
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Ensure only one copy runs; launching the exe cleanly replaces any old instance.
    replace_existing_instance();

    let is_demo = std::env::args().any(|a| a == "--demo");

    let storage = Storage::open_default()?;
    let settings = storage.load_settings()?;
    let mut all_prompts = storage.load_all_prompts()?;
    if is_demo && all_prompts.is_empty() {
        all_prompts = demo_prompts();
        info!("Loaded demo mock prompts (--demo)");
    }

    let bot_token = credentials::load_bot_token()
        .unwrap_or_else(|e| {
            warn!("Failed to read credential manager: {e:#}");
            None
        })
        .unwrap_or_default();

    let hwnd = create_popup_window()?;
    let renderer = GlassRenderer::new(hwnd, 380, 180)?;
    let initial_conn = if !bot_token.is_empty() && settings.channel_id.is_some() {
        ConnectionState::Connecting
    } else if is_demo {
        ConnectionState::Connected
    } else {
        ConnectionState::Disconnected
    };
    let tray = TrayIcon::add(hwnd, &initial_conn);

    let (event_tx, event_rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = unbounded_channel();

    let bridge = WorkerBridge {
        hwnd: hwnd.0 as isize,
        event_tx,
    };

    discord::spawn_worker(
        storage,
        if bot_token.is_empty() {
            None
        } else {
            Some(bot_token.clone())
        },
        settings.channel_id,
        settings.muted,
        bridge,
        cmd_rx,
    );

    let has_pending = all_prompts.iter().any(|p| !p.copied && !p.dismissed);

    let state = AppState {
        hwnd,
        renderer,
        tray,
        all_prompts,
        layouts: Vec::new(),
        expanded: HashSet::new(),
        show_history: false,
        undo_stack: Vec::new(),
        scroll_y: 0.0,
        max_scroll_y: 0.0,
        hovered_target: crate::ui::cards::HitTarget::None,
        popup_visible: has_pending,
        pinned_open: false,
        muted: settings.muted,
        conn_state: initial_conn,
        channel_id: settings.channel_id,
        bot_token,
        cmd_tx,
        event_rx,
        dpi_scale: 1.0,
        width_px: 380,
        height_px: 180,
        needs_recapture: true,
    };

    run_event_loop(state)
}
