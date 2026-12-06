![Windows](https://img.shields.io/badge/platform-Windows-blue)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

# Codex Usage

<img src=".github/codex-usage-icon.png" alt="Codex Usage icon" width="96" height="96">

![Screenshot](.github/animation.gif)

A lightweight native Windows taskbar widget suite for monitoring **Codex**, **Claude Code**, and **Google Antigravity** quota limits directly in the Windows taskbar.

Each provider runs as its own independent taskbar widget — with its own color, icon, position, and refresh schedule — all powered by a single portable executable.

## Features

- **Three independent taskbar widgets** controlled from right-click → **Show widget**:
  - **Codex** (pastel blue + OpenAI mark) — primary widget
  - **Claude** (pastel orange + Claude mark) — companion widget (`--widget=claude`)
  - **Antigravity** (pastel mint + Antigravity mark) — companion widget (`--widget=antigravity`)
- **Remaining 5-hour (`5h`) and weekly (`7d`) quota bars** with live reset countdowns (hover anywhere on a widget for a detailed countdown and status tooltip)
- **Official CLI quota readers for Claude & Antigravity**:
  - **Claude Code** runs the unmodified official `claude` CLI in a hidden Windows ConPTY and invokes `/usage` (`$0.00` cost, `0` tokens used, zero OAuth token scraping, works even when you never open a terminal)
  - **Antigravity** invokes the official `agy usage --json` CLI subcommand (zero OAuth token extraction, returns both `5h` and `7d` Gemini quota windows)
  - **Codex** reads the local Codex CLI / app session (`~/.codex/auth.json` or `$CODEX_HOME/auth.json`)
- **Unified appearance across all widgets** — Standard or Compact layout, continuous or segmented bars, standard or slim bar thickness, system / high-contrast dark / high-contrast light palettes, and standard or larger text
- **Multi-monitor & stable manual placement** — drag the left divider to place each widget anywhere on any taskbar; saved positions stay fixed even when tray icons move
- **Transparent click-through padding** — invisible background pixels do not intercept taskbar clicks
- **Start with Windows** — the primary widget manages startup, automatically relaunches enabled companion widgets, and closes all of them together on Exit
- **Optional low-quota alerts** at 10%, 20%, or 30% remaining, deduplicated per reset window
- **11 languages** (English, Russian, Simplified Chinese, Traditional Chinese, German, French, Spanish, Dutch, Japanese, Korean, Portuguese Brazil)
- **Automatic recovery** after wake from sleep, network reconnection, or `explorer.exe` restarts

## Requirements

- Windows 10 (version 1809+ for ConPTY; 2004+ for network-recovery events) or Windows 11
- **For Codex widget:** Codex CLI or Codex app installed and signed in
- **For Claude widget (optional):** Official [Claude Code CLI](https://docs.anthropic.com/en/docs/claude-code) (`claude`) installed and signed in once
- **For Antigravity widget (optional):** Official [Antigravity CLI](https://antigravity.google) (`agy`, installed via `irm https://antigravity.google/cli/install.ps1 | iex`) and signed in once

## Install

### Option 1: Per-user installer (recommended)

Download `install.ps1` from the [latest release](https://github.com/Kanoel7/codex-usage-monitor/releases/latest) and run:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\install.ps1
```

The installer verifies the SHA-256 checksum, installs to `%LOCALAPPDATA%\Programs\CodexUsage` (no admin privileges required), and adds Start Menu / Desktop shortcuts plus an entry in Windows Installed Apps.

### Option 2: Portable executable

Download `codex-usage.exe` from the [latest release](https://github.com/Kanoel7/codex-usage-monitor/releases/latest) and run it from any user-writable folder.

### Option 3: Build from source

Requires the Rust toolchain with the Windows MSVC target:

```powershell
cargo test --locked
cargo build --release --locked
```

The compiled executable is written to `target\release\codex-usage.exe`. You can install your local build with:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\install.ps1 -SourcePath .\target\release\codex-usage.exe
```

## Usage

- **Show / hide widgets:** Right-click any widget (or its tray icon) → **Show widget** → toggle **Codex**, **Claude**, or **Antigravity**.
- **Move a widget:** Drag the vertical divider on the left edge of the widget anywhere along the taskbar (or onto another monitor's taskbar).
- **Appearance:** Right-click → **Appearance** to switch between **Standard** and **Compact** layouts, color palettes, bar styles, bar thickness, and text size. Changes sync automatically across all open widgets.
- **Update frequency:** Right-click → **Update Frequency** (1 min, 5 min, 15 min, 1 hour, plus optional adaptive 1-minute refresh when remaining ≤20%). Companion CLI widgets default to at least 5 minutes.
- **Start with Windows:** Right-click the primary (Codex) widget → **Settings** → **Start with Windows**.

## Privacy & Security

- **100% open source, zero telemetry, zero third-party backends.**
- **Claude widget** never reads `~/.claude/.credentials.json` and never makes direct HTTP calls to Anthropic — it only launches your installed official `claude` CLI in a hidden ConPTY to run `/usage`.
- **Antigravity widget** never reads Windows Credential Manager tokens and never calls internal Google endpoints directly — it only invokes the official `agy usage --json` CLI.
- **Codex widget** reads local Codex credentials from `$CODEX_HOME/auth.json` or `~/.codex/auth.json` (or an optional custom folder path in `%APPDATA%\CodexUsage\codex-home.txt`) to query Codex usage.
- Settings are stored locally in `%APPDATA%\CodexUsage\` (`settings.json`, `claude-widget\settings.json`, `antigravity-widget\settings.json`).
- Outbound GitHub API requests occur only when checking for or applying app updates.

## Uninstall

Uninstall **Codex Usage** from Windows **Settings → Apps → Installed apps**, or run:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\Programs\CodexUsage\uninstall.ps1"
```

Pass `-RemoveSettings` to also delete `%APPDATA%\CodexUsage`.

## Diagnostics

Run with `--diagnose` to write a diagnostic log (no tokens or secrets are logged) to `%TEMP%\codex-usage.log`:

```powershell
codex-usage.exe --diagnose
```

## License & Attribution

Licensed under the **MIT License** — see [LICENSE](LICENSE).

- Originally derived from [CodeZeno/Claude-Code-Usage-Monitor](https://github.com/CodeZeno/Claude-Code-Usage-Monitor) (Copyright © 2025 Craig Constable) and [upstream-ray/codex-usage-monitor](https://github.com/upstream-ray/codex-usage-monitor) (Copyright © 2026 Ray), both under the MIT License.
- Claude and OpenAI SVG marks are from [Lobe Icons](https://github.com/lobehub/lobe-icons) under the MIT License (see [src/icons/providers/LICENSE](src/icons/providers/LICENSE)). Brand names and marks belong to their respective owners.
- This project is an independent open-source tool and is not affiliated with or endorsed by OpenAI, Anthropic, or Google.
