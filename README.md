# Peek

**Windows 10/11 Dynamic Island-style top-edge desktop utility notch built with Tauri 2 and React.**

![Version](https://img.shields.io/badge/version-v0.4.3-080808?style=flat-square)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20(x64)-0078D4?style=flat-square)
![Tauri](https://img.shields.io/badge/Tauri-2.12-24C8D8?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-Win32%20%2F%20WinRT-DEA584?style=flat-square)
![React](https://img.shields.io/badge/React-19-61DAFB?style=flat-square)
![TypeScript](https://img.shields.io/badge/TypeScript-5.9-3178C6?style=flat-square)
![Tailwind CSS](https://img.shields.io/badge/Tailwind%20CSS-v4-06B6D4?style=flat-square)

---

<p align="center">
  <img src="docs/media/peek-all-tabs-walkthrough.gif" alt="Peek v0.4.3 full walkthrough across all 11 Dynamic Island panels" width="680" />
</p>

<p align="center">
  <em>Top-center Dynamic Island expansion, spring morph transitions, and all 11 utility panels in action.</em>
</p>

---

## Overview

**Peek** (`v0.4.3`) is a Windows 10/11 Dynamic Island-style desktop utility notch powered by **Tauri 2 (Rust / Win32 / WinRT)** and **React / TypeScript**. It docks at the top center of a chosen monitor inside a fixed `620x520` transparent stage masked with native Win32 `SetWindowRgn` concave ears and a paint-gated `SetWindowRgn` animator, expanding on hover, click, or hotkey (`Ctrl+Alt+Space`) without stealing active window focus. Across **11 lazy-loaded panels** (**Music**, **AI**, **Files**, **Capture**, **Cam**, **Controls**, **Clipboard**, **Timer**, **Notes**, **Alerts**, and **Settings**), frameless floating pop-out windows (`#float-camera`, `#float-note`, `#float-update`), and an opt-in loopback Bearer-authenticated Local Event API, Peek keeps everyday system controls, media playback, file staging, screen capture, and productivity utilities one glance away.

---

## Key Features

### Dynamic Island Shell & Windowing
- **Native Win32 Stage Masking**: Fixed `620x520` transparent host window clipped with Win32 `SetWindowRgn` (`HRGN`) concave top ears and a paint-gated Rust `SetWindowRgn` animator across `hidden`, `idle`, `lyrics`, `compactBadge`, `preview`, `activity`, `dragTarget`, and `expanded` states.
- **Focus-Safe Behavior**: Preserves foreground application focus while supporting `Always` or `On hover` top-edge visibility watching, `Hide in fullscreen`, configurable auto-close (`Off` / `Click` / `Leave`), multi-monitor selection, `Compact` / `Standard` / `Large` size presets, and 5 accent color swatches.
- **Configurable Idle Pill Pins**: Pin live metrics and badges directly to the collapsed pill—choose from **Date**, **CPU %**, **GPU %**, **RAM %**, **Battery**, **Volume**, **Mic**, **Alerts**, **DND**, **Files**, plus pinned **AI quota rings**.
- **Keyboard-First Navigation**: Open with `Ctrl+Alt+Space`, cycle all 11 expanded panels (`music`, `ai`, `files`, `capture`, `camera`, `controls`, `clipboard`, `timer`, `notes`, `notifications`, `settings`) with `Left` / `Right` Arrow keys, and collapse with `Escape`.

### Music & Synced Karaoke Lyrics
- **Multi-Session Windows GSMTC Control**: Play/pause, skip, timeline scrubbing, and active media session switching across Windows media players.
- **Album Artwork Palette & Caching**: Extracts cover art for dynamic blurred backdrop sway and ear tinting, backed by an iTunes online artwork fallback with a 50 MB LRU disk cache.
- **Built-in Synced Karaoke Engine**: Fetches and renders synced lyrics via **LRCLIB**, **AMLL TTML DB**, **NetEase Cloud Music**, or an optional local **Lyrical** server (`127.0.0.1:5000`), complete with word/letter sweep, clickable seek lines, canvas spark particles, and a dynamic-width `IdleLyricsBar` pill.

### Files Shelf & LAN QR Transfer
- **Focus-Safe Explorer Drop Catcher**: Dedicated pure-Win32 `IDropTarget` window (`PeekDropCatcherWindow`) accepts `CF_HDROP` drags from Windows Explorer over either the closed notch or open shelf without stealing focus.
- **3-Column Thumbnail Grid**: Full-bleed Explorer thumbnails and image previews with native `IFileOpenDialog` Add, copy/move to folder, inline rename, PNG/JPEG/WebP conversion, ZIP extraction, and Win32 OLE `DoDragDrop` Move/Copy drag-out (`Drag` / `Drag all`).
- **Two-Way Wi-Fi LAN QR Transfer**: Send staged files or zipped folders and receive phone uploads up to 2 GB into `Downloads\Peek` over cryptographically random routes with 5-minute TTLs, read timeouts, filename sanitization, Windows Defender Firewall block detection, and 1-click UAC allow.

### Screen Capture, OCR & Recording
- **Frozen Virtual-Desktop Overlay (`#capture-overlay`)**: Trigger via `Ctrl+Alt+S` for **Region**, **Window**, **Display**, **OCR Text** (WinRT `OcrEngine`), pixel **HEX/RGB Color** picker, multi-shot **Stack** mode, and **Record** region capture.
- **Bento Capture Panel**: Target display selector, **Save to Files** toggle, automatic copy to clipboard + `Pictures\Peek` output, 8-item Recent Captures strip, and Explorer file reveal.
- **Screen Recording**: Uses external `ffmpeg.exe` (`gdigrab` + optional `dshow` microphone) to record `Videos\Peek` segments with Pause/Resume/Stop controls and a compact red pill indicator.

### AI Usage & Limit Monitor
- **Read-Only Local & Opt-In Live Telemetry**: Tracks **Claude**, **Gemini / Antigravity**, and **Codex** with zero credential or cookie scraping.
- **Quota Progress Rings**: Displays **Weekly Limit Remaining** and **Five Hour Limit Remaining** circular rings backed by live plan percentages (`aiLiveQuotaEnabled`) or configurable 5h/7d token budgets.
- **Notch & CLI Integration**: Opt-in Claude Code `statusLine` bridge (install/remove) and pinnable minimized AI rings on the Idle pill.

### System Controls & Telemetry
- **Rotary Audio & Per-App Mixer**: Polar-angle monochrome rotary `AmpKnob` master volume dial, mute/mic-mute toggles, output device switcher (`IPolicyConfig`), and per-application Core Audio volume sliders.
- **Quick Toggles & Brightness**: WinRT `Devices_Radios` split Wi-Fi and Bluetooth tiles, Energy Saver, Airplane Mode, Sound & Display Windows Settings shortcuts, and WMI + DDC/CI display brightness sliders.
- **Live Hardware Sparklines & Window Snapping**: Real-time **CPU** and **DXGI/PDH GPU** sparklines with **RAM**, **VRAM**, and **Battery** readouts, paired with 4-way active window snapping (**Left**, **Right**, **Center**, **Maximize**).

### Productivity Tools, Floating Windows & Hub
- **Clipboard History (Opt-In)**: `WM_CLIPBOARDUPDATE` listener capturing text and images (`PNG`, `CF_DIBV5`, `CF_DIB`—including `Win+Shift+S`, `PrintScreen`, browser **Copy image**, and Peek captures) in a searchable 2-column card grid with pinning and one-click copy.
- **Focus Timer & Reminders**: Bento countdown timer with a circular SVG dial, 4 presets (`Focus`, `Break`, `Long`, `Sprint`), custom duration/label input, and a Reminders list.
- **Notes & Snippets**: Text and checklist composer synced in real time with a draggable, resizable frameless `#float-note` pop-out window.
- **Webcam Toy Cam (Opt-In)**: `CameraPanel` with camera device selector, Mirror toggle, `Off` / `Natural` / `Studio` enhance filters, snapshot to `Pictures\Peek` + clipboard, and resizable `S` / `M` / `L` `#float-camera` floating window.
- **Priority Notification Hub**: Do Not Disturb, Hide Sensitive, Save History, opt-in Windows Toast ingestion via `UserNotificationListener`, and per-source filtering/muting.
- **Shortcuts, Local API & Auto-Updater**: 26 customizable global shortcuts (click-to-record in **Settings → Shortcuts**), an opt-in `127.0.0.1` Bearer-authenticated Local Event API (`/v1/health`, `/v1/events`) with constant-time token validation and rate limiting, and an Ed25519-signed GitHub Releases updater with `#float-update` patch notes.

### Privacy & Security Design
- **Strict Opt-In Tracking**: Clipboard history, Windows `UserNotificationListener` access, `ffmpeg.exe` recording, AI Live sync, the Claude `statusLine` hook, and the Local API server remain disabled until explicitly enabled.
- **Zero Credential Scraping**: Peek never reads authentication tokens, session cookies, or keychains from external AI tools or browsers.
- **Hardened Runtime**: Tauri CSP restricts webview sources to `'self'`, `data:`, and `ipc:`; updates from GitHub Releases are Ed25519 signature-verified before install.

---

## Visual Showcase

### Collapsed Idle Pill

| Idle Pill |
| :---: |
| <img src="docs/media/peek-00-idle-pill.webp" alt="Peek Idle Pill" width="360" /> |
| Top-center `Idle` notch pill displaying clock, pinned telemetry, and subtle concave Win32 ears |

### All 11 Feature Panels

| Music | AI | Files |
| :---: | :---: | :---: |
| <img src="docs/media/peek-01-music.webp" alt="Peek Music Panel" width="280" /> | <img src="docs/media/peek-02-ai.webp" alt="Peek AI Usage Panel" width="280" /> | <img src="docs/media/peek-03-files.webp" alt="Peek Files Shelf" width="280" /> |
| GSMTC media transport, album palette sway, and synced karaoke lyrics | Weekly & 5-hour quota rings for Claude, Gemini / Antigravity, and Codex | Explorer drag-in/out shelf, thumbnail previews, conversions, and LAN QR transfer |

| Capture | Cam | Controls |
| :---: | :---: | :---: |
| <img src="docs/media/peek-04-capture.webp" alt="Peek Capture Panel" width="280" /> | <img src="docs/media/peek-05-camera.webp" alt="Peek Camera Panel" width="280" /> | <img src="docs/media/peek-06-controls.webp" alt="Peek Controls Panel" width="280" /> |
| Region/window/OCR/color capture, FFmpeg recording, and recent strip | Live webcam preview with Mirror, enhance filters, snapshots, and `#float-camera` | Rotary `AmpKnob`, radio toggles, brightness, CPU/GPU sparklines, and mixer |

| Clipboard | Timer | Notes |
| :---: | :---: | :---: |
| <img src="docs/media/peek-07-clipboard.webp" alt="Peek Clipboard Panel" width="280" /> | <img src="docs/media/peek-08-timer.webp" alt="Peek Timer Panel" width="280" /> | <img src="docs/media/peek-09-notes.webp" alt="Peek Notes Panel" width="280" /> |
| 2-column searchable text & image clipboard history with pinning | Circular SVG countdown presets, custom durations, and reminders | Text/checklist notes synced with a frameless `#float-note` pop-out |

| Alerts | Settings | |
| :---: | :---: | :---: |
| <img src="docs/media/peek-10-alerts.webp" alt="Peek Alerts Panel" width="280" /> | <img src="docs/media/peek-11-settings.webp" alt="Peek Settings Panel" width="280" /> | |
| Priority notification hub with DND, privacy mode, and source muting | Bento preferences for notch behavior, Idle Pill Pins, shortcuts, and updates | |

---

## Tech Stack

| Layer | Technologies |
| :--- | :--- |
| **Desktop Host & Native Core** | Tauri 2 (`2.12`), Rust (`windows` / `windows-sys` Win32, WinRT, COM, DWM, Core Audio, GDI, DXGI, PDH), `tauri-plugin-updater` |
| **Async, Networking & Media** | `tokio`, `reqwest`, `image`, `zip`, `qrcode`, optional external `ffmpeg.exe` (`gdigrab` / `dshow`) |
| **Frontend UI** | React 19, TypeScript 5.9, Vite 8, Tailwind CSS v4 |
| **Animation, State & Icons** | Motion 14, Zustand 5, Lucide React |
| **Target Platform** | Windows 10 / 11 (`x64`), Microsoft Edge WebView2 Runtime |

---

## Getting Started

### Download & Install (End Users)

1. Open the [Latest Release](https://github.com/MellowLaw/Peek/releases/latest) and expand **Assets** at the bottom.
2. Download **`Peek_<version>_x64-setup.exe`** (*ignore `latest.json`, `.sig`, and `Source code` unless building from source*).
3. Run the installer. If Windows Defender SmartScreen displays *"Windows protected your PC"*, click **More info → Run anyway**.
4. **Automatic Updates**: Peek checks for Ed25519-signed GitHub Releases on launch and lets you apply updates from the notch or **Settings → Notch → Updates**.

> **Optional Recording Dependency**: Screen recording uses external `ffmpeg.exe` in `PATH` (`winget install Gyan.FFmpeg`).

---

### Local Development

#### Prerequisites
- **Windows 10 / 11 (x64)**
- **Microsoft Edge WebView2 Runtime** (pre-installed on Windows 11)
- **Node.js**, **Rust**, and **Windows C++ Build Tools (MSVC)** — see [Tauri Windows prerequisites](https://v2.tauri.app/start/prerequisites/)
- *(Optional)* `ffmpeg.exe` in `PATH` for screen recording, and a local **Lyrical** server on `127.0.0.1:5000`

#### Environment & State
- **Runtime**: No database or `.env` file is required. Application state persists as atomic JSON files (`preferences.json`, `shelf.json`, `notifications.json`, notes) inside the Tauri `app_config_dir`.
- **CI Release Signing** (`.github/workflows/release.yml`): Uses GitHub Actions secrets `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, and `GITHUB_TOKEN`.

#### Run Locally

```powershell
# Clone the repository
git clone https://github.com/MellowLaw/Peek.git
cd Peek

# Install frontend dependencies
npm install

# Launch the Tauri desktop app (Vite dev server on port 1420 + Rust backend)
npm run tauri dev
```

> **Important Note on `npm run dev` vs `npm run tauri dev`:**
> Do **not** preview Peek by opening Vite (`http://127.0.0.1:1420`) in a regular web browser. `src/App.tsx` and all secondary windows (`#capture-overlay`, `#float-camera`, `#float-note`, `#float-update`) depend on Tauri IPC commands such as `get_preferences`, `prepare_island_transition`, and `get_overlay_state`; without the Tauri runtime, those IPC calls reject and the expanded panels cannot render. Always run `npm run tauri dev` or the compiled `peek.exe`.

#### Build & Verification Checks

```powershell
# Build frontend bundle
npm run build

# Verify Rust formatting, targets, and tests
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo check --manifest-path src-tauri/Cargo.toml --all-targets
cargo test --manifest-path src-tauri/Cargo.toml
```

#### Publishing a New Release

1. Bump `"version"` in `package.json`, `src-tauri/Cargo.toml`, and `src-tauri/tauri.conf.json`.
2. Ensure `TAURI_SIGNING_PRIVATE_KEY` (and optional `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`) are configured in GitHub Actions repository secrets.
3. Commit and push a matching version tag:
   ```powershell
   git tag v0.4.3
   git push origin v0.4.3
   ```
   `.github/workflows/release.yml` automatically builds, tests, signs, and publishes `Peek_<version>_x64-setup.exe` alongside `latest.json` for in-app auto-updates.

---

## Project Structure & Author

```text
Peek/
├── .github/workflows/release.yml   # Automated Windows build, test, signing & release pipeline
├── docs/media/                     # Verified walkthrough GIF and panel WebP screenshots
├── src/                            # React 19 + TypeScript UI (src/App.tsx, Bento panels, floating views)
├── src-tauri/                      # Rust / Tauri 2 backend (Cargo.toml, tauri.conf.json, Win32/WinRT modules)
└── package.json                    # Frontend scripts & dependencies
```

---

<p align="center">
  Built by <strong>Lawrence Dayo</strong> · <a href="https://mrlaw.pages.dev">Portfolio</a> · <a href="https://github.com/MellowLaw">GitHub</a>
</p>
