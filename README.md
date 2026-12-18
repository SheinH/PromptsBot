# PromptsBot

Lightweight Windows **Liquid Glass** Discord prompt relay (`Rust + Win32 + D3D11 + DirectComposition + Direct2D/DirectWrite + HLSL`).

## Features
- **Live Discord Gateway** (`serenity`) for `#prompts` with `.txt` attachment download, checkpoint recovery, and deduplication.
- **Dark Liquid Glass UI** using Apple's macOS 27.2 `Notif dark` shader recipe (13-tap diamond Gaussian frost, `gauss_cdf_approx` shadows & inline `ringShadow`), **DXGI Desktop Duplication** with exponential backoff recovery, and bundled **SF Pro Text** with real SF Symbols (`\u{100185}`, `\u{100184}`).
- **Queue + Full History + Undo**: default queue hides copied/rejected cards; toggle **History** to browse and re-copy any prompt (including copied and rejected/error cards); **Undo** restores the last copy/reject action.
- **Non-activating always-on-top tray** with `Alt + Print Screen` screenshot capture (temporarily includes overlay, then restores `WDA_EXCLUDEFROMCAPTURE`).
- **Single-instance replace**: launching `PromptsBot.exe` cleanly closes any previous copy.
- **Secure storage**: bot token in Windows Credential Manager; state & history in `%LOCALAPPDATA%\PromptsBot\relay.db`.

## Build from source
```powershell
cargo test
cargo build --release
```

Preview with mock cards (no Discord setup needed):
```powershell
.\target\release\PromptsBot.exe --demo
```

## Updating (opt-in)
Run `update.bat`:
- From a **prebuilt release folder**: downloads the latest `PromptsBot.exe` from GitHub Releases and replaces the existing exe.
- From a **source checkout** (with `git` and `cargo`): runs `git pull --ff-only && cargo build --release`.

No silent background auto-updater.

## Discord Bot Setup
1. Create an application at [Discord Developer Portal](https://discord.com/developers/applications) → **Bot** → copy the token.
2. Under **Privileged Gateway Intents**, enable **Message Content Intent** → **Save Changes**.
3. Under **OAuth2 → URL Generator**, select `bot` scope with permissions: **View Channels**, **Read Message History**, **Add Reactions**.
4. Invite the bot to your server and copy your `#prompts` Channel ID.
5. Open `PromptsBot.exe` → paste token and Channel ID in Settings → **Test connection** → **Save**.
