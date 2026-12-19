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

## Run on Windows Startup (opt-in)
- Run `enable-startup.bat` to add `PromptsBot.exe` to your Windows Startup folder (starts hidden in the system tray until a prompt arrives).
- Run `disable-startup.bat` to remove it from Startup.

## Updating (opt-in)
Run `update.bat`:
- From a **prebuilt release folder**: downloads the latest `PromptsBot.exe` from GitHub Releases and replaces the existing exe.
- From a **source checkout** (with `git` and `cargo`): runs `git pull --ff-only && cargo build --release`.

No silent background auto-updater.

## Discord Bot Setup
Launch `PromptsBot.exe` — the **Quick Setup** window opens automatically (or click **Setup** / the status indicator in the header):
1. Click **Dev Portal ↗** → **New Application** → **Bot** → turn ON **Message Content Intent** → **Save Changes** → **Reset Token** → **Copy**, then click **Paste** in PromptsBot.
2. Click **Invite Bot to Server ↗** (permissions are pre-checked). PromptsBot automatically detects your server and loads your text channels.
3. Pick your `#prompts` channel from the dropdown (auto-selected if named `#prompts`) and click **Save & Connect**.
