# Buddy

Native Windows AI desktop assistant written in Rust (`windows-rs 0.62.2`, Direct2D/DirectComposition overlay, UI Automation, WASAPI voice I/O, and AIStudio2API HTTP/WebSocket integration).

## Features

- **Control Modes:**
  - `Smart` (default): prefers zero-cursor UI Automation actions and falls back to save/restore clicks only when needed.
  - `Drive`: smoothly moves the visible cursor and interacts directly with the desktop.
  - `Guide`: highlights the target position on the transparent overlay without injecting input.
- **Voice & Text Interaction:**
  - Push-to-Talk (PTT) transcription (`Ctrl + Space` hold) with live streaming and HTTP WAV fallback.
  - Duplex Live session (`Ctrl + Shift + Space`) with audio playback, barge-in cut, and screen-frame throttling (`<= 1 fps`).
  - Ask/Reply floating sheet (`Ask` button or tray menu) with clipboard copy support.
- **Fast Path:** Sub-millisecond local parser for common Vietnamese & English commands (apps, shortcuts, scroll, clicks, typing, mode switching) without round-tripping to the LLM.
- **Safety & Privacy:**
  - Three presets: `Personal` (default), `Careful`, and `Free` (session-only, resets to `Personal` on load/save).
  - Exact-payload consent modal (`WDA_EXCLUDEFROMCAPTURE`, 400 ms click guard, 24 s timeout) for genuinely risky actions while keeping routine navigation/search actions friction-free.
  - Password-manager blackout before screen resize/JPEG encoding, fail-closed UIA password scrubbing, and SHA-256 hash-chained redacted audit logs (`%LOCALAPPDATA%\Buddy\audit\`).
  - Hardware kill-switch: `Esc` interrupts current step; double `Esc` kills all actions and releases held keys.

## Quick Start

### Prerequisites

- Windows 10/11 (x64)
- Rust toolchain (Edition 2024)
- Running AIStudio2API endpoint (default `http://127.0.0.1:2048`)

### Build & Verify

```powershell
# Run lint & unit tests (99 tests)
cargo clippy --all-targets -- -D warnings
cargo test --lib

# Build optimized release binary
cargo build --release

# Probe display, audio endpoints, and AIStudio2API readiness
.\target\release\buddy.exe --probe

# Launch Buddy
.\target\release\buddy.exe
```

Configuration is stored at `%LOCALAPPDATA%\Buddy\config.json` (can also be edited via the in-app Settings window or system tray menu).

## Shortcuts & Controls

| Trigger | Action |
| --- | --- |
| Hold `Ctrl + Space` | Push-to-Talk (release to transcribe & run) |
| `Ctrl + Shift + Space` | Toggle Live duplex voice/vision session |
| `Esc` | Interrupt active step / cancel current action |
| Double `Esc` | Emergency stop all tasks & release held keys |
| Floating Bar (`Ask` / `Smart` / `Drive` / `Guide` / `PTT` / `Live` / `Stop` / `⚙`) | Switch modes, open Ask sheet, control voice, or open Settings |
| System Tray Icon | Open Ask sheet, start PTT/Live, reset bar position, open Settings, or Quit |

## Project Structure

```text
src/
├── main.rs                  # Entrypoint, DPI-V2 init, --probe CLI
├── lib.rs                   # Crate module exports
├── config/                  # Config persistence, URL validation, env API key resolution
├── types/                   # Core enums, desktop actions, config & window/AX models
├── audit/                   # Redaction & SHA-256 hash-chained JSONL audit log
├── fast_path/               # Local bilingual command router (shortcuts, scroll, clicks, apps)
├── ai/                      # Prompts, tool declarations, action parser
│   ├── http/                # AIStudio2API HTTP client (plan, decisions, TTS/STT, WAV codec)
│   └── live/                # BidiGenerateContent WebSocket client & session management
├── safety/                  # SafetyGate, risk classification, chords, approval store
│   ├── keywords/            # Bilingual risk/benign keyword matching & normalization
│   └── shell/               # Safe PowerShell cmdlet allowlist & evasion/URL validators
├── orchestrator/            # Main event loop, planner, live session, PTT, action execution
└── win/                     # Native Windows subsystems
    ├── audio/               # WASAPI 16 kHz capture, 24 kHz playback, echo guard, FxSound handling
    ├── capture/             # Windows.Graphics.Capture (D3D11) + GDI fallback
    ├── consent/             # Exact-payload consent modal, click guard, owner-draw UI
    ├── frame/               # BGRA resize, crop, dedup hash, pre-action patch match
    ├── hooks/               # Low-level keyboard/mouse hooks, hotkey & kill-switch tracker
    ├── input/               # Smart/Drive/Guide action dispatcher & app/URL launcher
    ├── keys/                # Virtual-key mapping, Unicode typing, LIFO held-key tracker
    ├── overlay/             # Direct2D/DirectComposition floating bar, Ask/Reply sheet, settings, tray
    ├── privacy/             # Protected app detection & visible-rect blackout masking
    ├── uia/                 # UI Automation tree walker, target resolver, pattern actions
    ├── com.rs               # COM guards, DPI-V2, monitor rects, process identity
    ├── jpeg.rs              # WIC JPEG encoder
    └── winlist.rs           # DWM/Win32 top-level window enumeration
```

## Notes

- End-to-end live desktop test (`cargo test --test live_e2e`) interacts with live desktop/API endpoints and should only be run when the keyboard/mouse are idle.
