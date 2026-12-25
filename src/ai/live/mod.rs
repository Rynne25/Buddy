mod client;
mod protocol;
mod session;

#[cfg(test)]
mod tests;

pub use protocol::{build_setup_json, is_duplex_model, parse_server_payload};
pub use client::LiveClient;
pub use session::LiveSession;

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::ai::http::ToolCallRequest;

/// Verified AIStudio2API v0.4.2 WebSocket client frame cap (`8 MiB`; close code `1009`).
pub const MAX_CLIENT_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Enforced maximum streaming frame rate (`<= 1 fps`).
pub const MIN_FRAME_INTERVAL: Duration = Duration::from_secs(1);
/// Generous timeouts covering cold WAA setup spikes (`gemini-3.8-live` measured ~18.2s).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_SETUP_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) const BIDI_WS_PATH: &str =
    "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub(super) const DEFAULT_LIVE_AUDIO_RATE: u32 = 24_000;
pub(super) const MIN_INPUT_AUDIO_RATE: u32 = 8_000;
pub(super) const MAX_INPUT_AUDIO_RATE: u32 = 192_000;


/// Live WebSocket session mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveMode {
    /// `gemini-3.8-live`: audio output + vision + tools + text turns.
    Live,
    /// `gemini-transcribe-live-1` / `gemini-3.5-transcribe-live`: streaming STT.
    Transcribe,
    /// `gemini-live-duplex-1`: audio-only duplex (rejects discrete `clientContent`).
    Duplex,
}

/// Optional sliding-window context compression for long live sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextWindowCompression {
    pub trigger_tokens: u64,
    pub target_tokens: u64,
}

/// Configuration for a single `BidiGenerateContent` WebSocket session.
#[derive(Debug, Clone)]
pub struct LiveConfig {
    pub model: String,
    pub mode: LiveMode,
    pub voice: Option<String>,
    pub system_instruction: Option<String>,
    /// Array of Gemini `functionDeclaration` objects (ignored in `Transcribe` mode).
    pub tools: Option<Value>,
    pub language_codes: Vec<String>,
    pub resumption_handle: Option<String>,
    pub context_window_compression: Option<ContextWindowCompression>,
    pub silence_duration_ms: Option<u32>,
    pub connect_timeout: Duration,
    pub setup_timeout: Duration,
}

impl LiveConfig {
    pub fn live(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            mode: LiveMode::Live,
            voice: Some("Puck".to_string()),
            system_instruction: None,
            tools: None,
            language_codes: Vec::new(),
            resumption_handle: None,
            context_window_compression: Some(ContextWindowCompression {
                trigger_tokens: 100_000,
                target_tokens: 50_000,
            }),
            silence_duration_ms: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            setup_timeout: DEFAULT_SETUP_TIMEOUT,
        }
    }

    pub fn transcribe(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            mode: LiveMode::Transcribe,
            voice: None,
            system_instruction: None,
            tools: None,
            language_codes: vec!["vi".to_string(), "en".to_string()],
            resumption_handle: None,
            context_window_compression: None,
            silence_duration_ms: None,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            setup_timeout: DEFAULT_SETUP_TIMEOUT,
        }
    }
}

/// Normalized event emitted by `LiveSession::next_event`.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    SetupComplete,
    AudioChunk { pcm16: Vec<i16>, sample_rate: u32 },
    /// Cumulative interim STT text (replace previous displayed text).
    InterimInputTranscript(String),
    /// Finalized input transcript (append/finalize without waiting for `turnComplete`).
    InputTranscript(String),
    OutputTranscript(String),
    ToolCall(Vec<ToolCallRequest>),
    ToolCallCancellation(Vec<String>),
    Interrupted,
    GenerationComplete,
    TurnComplete,
    SessionResumption {
        handle: Option<String>,
        resumable: bool,
    },
    GoAway,
    Error(String),
}

pub(super) struct FrameLimiter {
    pub(super) last_sent_at: Option<Instant>,
    pub(super) last_sha256: Option<String>,
}
