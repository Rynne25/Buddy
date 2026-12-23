# Buddy

Native Rust desktop AI agent for Windows 11/10 inspired by OpenAI Skydive, powered by a local AIStudio2API instance (`http://127.0.0.1:2048`) with automatic account rotation (no `X-AIStudio-Account` pinning).

## Features

- **Pure Rust native UI**: Direct2D/DirectComposition transparent click-through overlay, floating Win32 pill bar, Settings dialog, and `WDA_EXCLUDEFROMCAPTURE` consent modal (no Electron/WebView).
- **Screen capture & privacy**: Windows Graphics Capture (WGC) with GDI fallback, fail-closed `EnumWindows` password-manager blackout, and fail-closed UIA `IsPassword` skipping.
- **Hybrid AIStudio2API routing**:
  - Push-to-Talk (`Ctrl+Space`): `gemini-transcribe-live-1` (no `whisper-rs`).
  - Continuous Live (`Ctrl+Shift+Space`, 2 min idle timeout): `gemini-3.8-live` over `BidiGenerateContent` WebSocket with `EchoGuard` (`200 ms` FxSound hang time).
  - Planner: `gemini-3.8-flash` (fallback `gemini-helium`, `gemini-4-hydrogen`).
  - Risk gate: `gemini-decision-2` (`POST /v1beta/decisions`).
  - TTS: `gemini-3.8-flash-tts` (`24 kHz` mono PCM16).
- **Control modes**: `Smart` (default, UIA-first with `SendInput` fallback + cursor restore), `Drive` (smooth pointer with takeover detection), `Guide` (visual-only).
- **Safety presets**: `Careful`, `Personal` (default), `Free` (session-scoped, auto-reverts to `Personal` on stop/restart/idle). Emergency stop: `Esc` twice.
- **Bilingual**: Vietnamese (accented and unaccented) and English.
- **Hash-chained audit log**: JSONL with secret redaction and crash-truncated tail recovery.

## Build & Verify

Requires Rust (Edition 2024), MSVC Build Tools 2022, and Windows 11 SDK.

```powershell
cargo test --all-targets
cargo build --release
.\target\release\buddy.exe --probe
.\target\release\buddy.exe
```

## Layout

- `src/orchestrator.rs`: main event loop, fast-path dispatch, plan loop, PTT, Live, consent, kill switch
- `src/safety/`: keywords, typed PowerShell whitelist, approval tokens, presets
- `src/ai/`: HTTP client (`generateContent`, `decisions`, TTS) and Bidi Live WebSocket client
- `src/win/`: COM/DPI, window list, WGC capture, frame/JPEG, privacy blackout, UIA, keys, input, hooks, overlay, consent modal, WASAPI audio
- `src/fast_path.rs`, `src/config.rs`, `src/audit.rs`, `src/types.rs`
