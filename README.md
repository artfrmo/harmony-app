# Harmony

A fast Windows companion app written in Rust, styled after [Harmony](https://harmony.aseel.page).

| Module | What it does |
|---|---|
| **Audio** | Receive your phone's audio over Bluetooth (A2DP sink). Auto-connect starred devices, auto-reconnect, live level meter, PC volume. |
| **Display** | Resolution and refresh-rate profiles for every monitor, global hotkeys, a 15-second "keep these settings?" safety revert, and per-game switching that applies a profile while a program runs and restores your setup when it closes. |
| **Storage** | WizTree-style disk usage: parallel scan, nested treemap, biggest folders and files, breakdown by file type. |

Shell features: home dashboard, system tray (closing the window keeps it running), single instance, start with Windows, activity log, pop-up notifications.

## Build

```powershell
cargo build --release
.\target\release\harmony.exe
```

Command-line options: `--page <home|audio|display|storage|activity|settings>`, `--analyze <folder>`, `--autostart`.

Settings are stored in `%APPDATA%\Harmony\settings.json`.

## Adding a module

1. Create `src/modules/<name>/mod.rs` and implement the `Module` trait from `src/modules/mod.rs`. Only `id`, `title`, `subtitle`, `icon`, `page` and `home_card` are required. Everything else (saved settings, background `tick`, sidebar status, hotkeys, tray actions, overlays, command-line options) is optional.
2. Add it to `modules::all()`.

Shared building blocks are in `src/kit/`: Harmony theme and icons (`theme`), widgets (`widgets`), notifications (`notify`), global hotkeys (`hotkeys`), settings storage (`store`) and Win32 helpers (`win`).
