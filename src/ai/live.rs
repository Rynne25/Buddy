use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tracing::warn;

use crate::ai::http::{ToolCallRequest, decode_pcm16_le, normalize_base_url, parse_rate_param};
use crate::types::{BuddyConfig, BuddyError, Result, sha256_hex};

/// Verified AIStudio2API v0.4.2 WebSocket client frame cap (`8 MiB`; close code `1009`).
pub const MAX_CLIENT_FRAME_BYTES: usize = 8 * 1024 * 1024;
/// Enforced maximum streaming frame rate (`<= 1 fps`).
pub const MIN_FRAME_INTERVAL: Duration = Duration::from_secs(1);
/// Generous timeouts covering cold WAA setup spikes (`gemini-3.8-live` measured ~18.2s).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_SETUP_TIMEOUT: Duration = Duration::from_secs(30);

const BIDI_WS_PATH: &str =
    "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const DEFAULT_LIVE_AUDIO_RATE: u32 = 24_000;
const MIN_INPUT_AUDIO_RATE: u32 = 8_000;
const MAX_INPUT_AUDIO_RATE: u32 = 192_000;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
type WsSink = SplitSink<WsStream, Message>;
type WsReader = SplitStream<WsStream>;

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

struct FrameLimiter {
    last_sent_at: Option<Instant>,
    last_sha256: Option<String>,
}

/// Client factory for AIStudio2API `BidiGenerateContent` WebSocket sessions.
#[derive(Clone)]
pub struct LiveClient {
    ws_url: String,
    api_key: Option<String>,
}

impl LiveClient {
    pub fn from_config(config: &BuddyConfig) -> Result<Self> {
        let base = normalize_base_url(&config.aistudio_url)?;
        let ws_base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            return Err(BuddyError::Config(format!(
                "invalid aistudio_url scheme: '{base}'"
            )));
        };

        let api_key = config
            .api_key_env
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .and_then(|name| std::env::var(name).ok())
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());

        Ok(Self {
            ws_url: format!("{ws_base}{BIDI_WS_PATH}"),
            api_key,
        })
    }

    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// Connects, sends the `setup` frame, and waits for `setupComplete`.
    /// Retries once on transient connect/1011 errors (cold WAA account spikes).
    pub async fn connect(&self, live_cfg: LiveConfig) -> Result<LiveSession> {
        match self.connect_once(&live_cfg).await {
            Ok(session) => Ok(session),
            Err(err) if is_retryable_live_error(&err) => {
                warn!(error = %err, "live connect transient error; retrying once");
                self.connect_once(&live_cfg).await
            }
            Err(err) => Err(err),
        }
    }

    /// Opens a fresh session reusing `previous`'s latest `sessionResumptionUpdate` handle.
    pub async fn reconnect(&self, previous: &LiveSession) -> Result<LiveSession> {
        let mut cfg = previous.config.clone();
        cfg.resumption_handle = previous.last_resumption_handle().await;
        self.connect(cfg).await
    }

    async fn connect_once(&self, live_cfg: &LiveConfig) -> Result<LiveSession> {
        let mut req = self
            .ws_url
            .clone()
            .into_client_request()
            .map_err(|e| BuddyError::Config(format!("invalid WebSocket URL: {e}")))?;

        // Never attach X-AIStudio-Account so AIStudio2API rotates accounts automatically.
        if let Some(key) = &self.api_key {
            let value = HeaderValue::from_str(key).map_err(|_| {
                BuddyError::Config("API key contains invalid HTTP header characters".into())
            })?;
            req.headers_mut().insert("x-goog-api-key", value);
        }

        let (ws, _) = tokio::time::timeout(live_cfg.connect_timeout, connect_async(req))
            .await
            .map_err(|_| BuddyError::Ai("live WebSocket connect timed out".into()))?
            .map_err(|e| BuddyError::Ai(format!("live WebSocket connect failed: {e}")))?;

        let (sink, reader) = ws.split();
        let session = LiveSession {
            config: live_cfg.clone(),
            sink: Arc::new(Mutex::new(sink)),
            reader: Mutex::new(reader),
            pending_events: Mutex::new(VecDeque::new()),
            frame_limiter: Mutex::new(FrameLimiter {
                last_sent_at: None,
                last_sha256: None,
            }),
            last_resumption_handle: Arc::new(Mutex::new(live_cfg.resumption_handle.clone())),
        };

        let setup = build_setup_json(live_cfg);
        session.send_json_checked(&setup).await?;

        // Wait until the server confirms setupComplete (accepting Binary or Text JSON).
        let deadline = Instant::now() + live_cfg.setup_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = session.close().await;
                return Err(BuddyError::Ai("timed out waiting for setupComplete".into()));
            }
            let event = tokio::time::timeout(remaining, session.next_event())
                .await
                .map_err(|_| BuddyError::Ai("timed out waiting for setupComplete".into()))??;
            match event {
                Some(LiveEvent::SetupComplete) => return Ok(session),
                Some(LiveEvent::Error(msg)) => {
                    let _ = session.close().await;
                    return Err(BuddyError::Ai(format!("live setup error: {msg}")));
                }
                Some(LiveEvent::SessionResumption { handle: Some(h), .. }) => {
                    *session.last_resumption_handle.lock().await = Some(h);
                }
                Some(_) => continue,
                None => {
                    return Err(BuddyError::Ai(
                        "live WebSocket closed before setupComplete".into(),
                    ));
                }
            }
        }
    }
}

/// Active `BidiGenerateContent` session supporting concurrent send and receive.
pub struct LiveSession {
    config: LiveConfig,
    sink: Arc<Mutex<WsSink>>,
    reader: Mutex<WsReader>,
    pending_events: Mutex<VecDeque<LiveEvent>>,
    frame_limiter: Mutex<FrameLimiter>,
    last_resumption_handle: Arc<Mutex<Option<String>>>,
}

impl LiveSession {
    pub fn model(&self) -> &str {
        &self.config.model
    }

    pub fn mode(&self) -> LiveMode {
        self.config.mode
    }

    pub async fn last_resumption_handle(&self) -> Option<String> {
        self.last_resumption_handle.lock().await.clone()
    }

    /// Reads the next normalized `LiveEvent`, decoding both `Message::Binary` and `Message::Text`.
    pub async fn next_event(&self) -> Result<Option<LiveEvent>> {
        if let Some(ev) = self.pending_events.lock().await.pop_front() {
            return Ok(Some(ev));
        }

        let mut reader = self.reader.lock().await;
        loop {
            let msg = match reader.next().await {
                Some(Ok(m)) => m,
                Some(Err(e)) => {
                    return Err(BuddyError::Ai(format!("live WebSocket read error: {e}")));
                }
                None => return Ok(None),
            };

            let text = match msg {
                // AIStudio2API v0.4.2 sends UTF-8 JSON inside Binary frames on BidiGenerateContent.
                Message::Binary(bytes) => std::str::from_utf8(&bytes)
                    .map_err(|e| {
                        BuddyError::Ai(format!("invalid UTF-8 in binary live frame: {e}"))
                    })?
                    .to_owned(),
                Message::Text(text) => text.to_string(),
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(frame) => {
                    if let Some(cf) = frame {
                        let code = u16::from(cf.code);
                        if cf.code == CloseCode::Normal || cf.code == CloseCode::Away {
                            return Ok(None);
                        }
                        return Err(BuddyError::Ai(format!(
                            "live WebSocket closed ({code}): {}",
                            cf.reason
                        )));
                    }
                    return Ok(None);
                }
                _ => continue,
            };

            let events = parse_server_payload(&text)?;
            if events.is_empty() {
                continue;
            }

            let mut latest_handle = None;
            for ev in &events {
                if let LiveEvent::SessionResumption {
                    handle: Some(h), ..
                } = ev
                {
                    latest_handle = Some(h.clone());
                }
            }
            if let Some(h) = latest_handle {
                *self.last_resumption_handle.lock().await = Some(h);
            }

            let mut queue = self.pending_events.lock().await;
            queue.extend(events);
            return Ok(queue.pop_front());
        }
    }

    /// Streams a JPEG frame over `realtimeInput.video`, enforcing `<= 1 fps`, SHA-256 dedup,
    /// and the `8 MiB` frame guard. Returns `Ok(false)` when throttled or duplicate.
    pub async fn send_frame(&self, jpeg_bytes: &[u8]) -> Result<bool> {
        if jpeg_bytes.is_empty() {
            return Err(BuddyError::Ai("cannot send empty JPEG frame".into()));
        }
        let digest = sha256_hex(jpeg_bytes);
        {
            let limiter = self.frame_limiter.lock().await;
            if let Some(last_at) = limiter.last_sent_at
                && last_at.elapsed() < MIN_FRAME_INTERVAL
            {
                return Ok(false);
            }
            if limiter.last_sha256.as_deref() == Some(digest.as_str()) {
                return Ok(false);
            }
        }

        let frame_json = build_video_frame_json(jpeg_bytes);
        let serialized = serialize_checked(&frame_json)?;
        self.send_serialized(serialized).await?;

        let mut limiter = self.frame_limiter.lock().await;
        limiter.last_sent_at = Some(Instant::now());
        limiter.last_sha256 = Some(digest);
        Ok(true)
    }

    /// Sends a `toolResponse` without `parts` or `scheduling` (dropped by `live_gemini.go`).
    pub async fn send_tool_response(&self, id: &str, name: &str, response: Value) -> Result<()> {
        let payload = build_tool_response_json(id, name, response);
        self.send_json_checked(&payload).await
    }

    /// Sends a minimal `toolResponse` followed immediately by the fresh JPEG screenshot on
    /// `realtimeInput.video` (required workaround for AIStudio2API v0.4.2).
    pub async fn send_tool_response_with_frame(
        &self,
        id: &str,
        name: &str,
        response: Value,
        jpeg_bytes: &[u8],
    ) -> Result<()> {
        if jpeg_bytes.is_empty() {
            return Err(BuddyError::Ai("cannot attach empty JPEG frame".into()));
        }
        let tool_json = build_tool_response_json(id, name, response);
        let video_json = build_video_frame_json(jpeg_bytes);
        // Validate both frame sizes before sending so we never emit a half-pair.
        let tool_text = serialize_checked(&tool_json)?;
        let video_text = serialize_checked(&video_json)?;
        let digest = sha256_hex(jpeg_bytes);

        {
            let mut sink = self.sink.lock().await;
            sink.send(Message::Text(tool_text.into()))
                .await
                .map_err(|e| BuddyError::Ai(format!("live send toolResponse failed: {e}")))?;
            sink.send(Message::Text(video_text.into()))
                .await
                .map_err(|e| BuddyError::Ai(format!("live send video frame failed: {e}")))?;
        }

        let mut limiter = self.frame_limiter.lock().await;
        limiter.last_sent_at = Some(Instant::now());
        limiter.last_sha256 = Some(digest);
        Ok(())
    }

    /// Sends a discrete `clientContent` user text turn.
    /// Explicitly refused on `gemini-live-duplex-1` (server closes with `1007`).
    pub async fn send_text_turn(&self, text: &str) -> Result<()> {
        if self.config.mode == LiveMode::Duplex || is_duplex_model(&self.config.model) {
            return Err(BuddyError::Ai(format!(
                "send_text_turn is not supported on duplex model '{}' (server closes with 1007)",
                self.config.model
            )));
        }
        let payload = json!({
            "clientContent": {
                "turns": [{
                    "role": "user",
                    "parts": [{ "text": text }]
                }],
                "turnComplete": true
            }
        });
        self.send_json_checked(&payload).await
    }

    /// Streams mono PCM16 audio (`8000 <= rate <= 192000`; recommended `16000 Hz`).
    pub async fn send_audio_pcm16(&self, pcm16: &[i16], rate: u32) -> Result<()> {
        if !(MIN_INPUT_AUDIO_RATE..=MAX_INPUT_AUDIO_RATE).contains(&rate) {
            return Err(BuddyError::Ai(format!(
                "unsupported input audio rate {rate} Hz (expected {MIN_INPUT_AUDIO_RATE}..={MAX_INPUT_AUDIO_RATE})"
            )));
        }
        if pcm16.is_empty() {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(pcm16.len() * 2);
        for &sample in pcm16 {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        let payload = json!({
            "realtimeInput": {
                "audio": {
                    "mimeType": format!("audio/pcm;rate={rate}"),
                    "data": BASE64.encode(&raw),
                }
            }
        });
        self.send_json_checked(&payload).await
    }

    /// Signals end of the current audio utterance stream.
    pub async fn send_audio_stream_end(&self) -> Result<()> {
        let payload = json!({
            "realtimeInput": {
                "audioStreamEnd": true
            }
        });
        self.send_json_checked(&payload).await
    }

    /// Sends a graceful WebSocket close frame.
    pub async fn close(&self) -> Result<()> {
        let mut sink = self.sink.lock().await;
        let _ = sink.send(Message::Close(None)).await;
        Ok(())
    }

    async fn send_json_checked(&self, value: &Value) -> Result<()> {
        let text = serialize_checked(value)?;
        self.send_serialized(text).await
    }

    async fn send_serialized(&self, text: String) -> Result<()> {
        let mut sink = self.sink.lock().await;
        sink.send(Message::Text(text.into()))
            .await
            .map_err(|e| BuddyError::Ai(format!("live WebSocket send failed: {e}")))
    }
}

/// Returns true if the model ID targets a duplex-only live model that rejects `clientContent`.
pub fn is_duplex_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("duplex")
}

/// Builds a verified AIStudio2API v0.4.2 `setup` JSON envelope.
/// Always includes `sessionResumption` and omits unsupported fields (`turnCoverage`,
/// `enableAffectiveDialog`, `proactivity`, `replicatedVoiceConfig`).
pub fn build_setup_json(cfg: &LiveConfig) -> Value {
    let model_name = format!("models/{}", cfg.model.trim_start_matches("models/"));
    let mut setup = serde_json::Map::new();
    setup.insert("model".into(), Value::String(model_name));

    match cfg.mode {
        LiveMode::Transcribe => {
            setup.insert(
                "generationConfig".into(),
                json!({ "responseModalities": ["TEXT"] }),
            );
            let input_tx = if cfg.language_codes.is_empty() {
                json!({})
            } else {
                json!({ "languageCodes": cfg.language_codes })
            };
            setup.insert("inputAudioTranscription".into(), input_tx);
        }
        LiveMode::Live | LiveMode::Duplex => {
            let mut gen_cfg = serde_json::Map::new();
            gen_cfg.insert("responseModalities".into(), json!(["AUDIO"]));
            if let Some(voice) = cfg.voice.as_deref()
                && !voice.trim().is_empty()
            {
                gen_cfg.insert(
                    "speechConfig".into(),
                    json!({
                        "voiceConfig": {
                            "prebuiltVoiceConfig": { "voiceName": voice.trim() }
                        }
                    }),
                );
            }
            setup.insert("generationConfig".into(), Value::Object(gen_cfg));
            setup.insert("inputAudioTranscription".into(), json!({}));
            setup.insert("outputAudioTranscription".into(), json!({}));
        }
    }

    if let Some(sys) = cfg.system_instruction.as_deref()
        && !sys.trim().is_empty()
    {
        setup.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": sys }] }),
        );
    }

    if cfg.mode != LiveMode::Transcribe
        && let Some(decls) = &cfg.tools
        && decls.as_array().is_some_and(|a| !a.is_empty())
    {
        setup.insert(
            "tools".into(),
            json!([{ "functionDeclarations": decls }]),
        );
    }

    // Required even as `{}` so `live_gemini.go` forwards `sessionResumptionUpdate`.
    let resumption = match cfg.resumption_handle.as_deref() {
        Some(handle) if !handle.is_empty() => json!({ "handle": handle }),
        _ => json!({}),
    };
    setup.insert("sessionResumption".into(), resumption);

    if let Some(comp) = cfg.context_window_compression
        && comp.trigger_tokens > 0
        && comp.target_tokens > 0
    {
        setup.insert(
            "contextWindowCompression".into(),
            json!({
                "triggerTokens": comp.trigger_tokens,
                "slidingWindow": { "targetTokens": comp.target_tokens }
            }),
        );
    }

    if let Some(silence_ms) = cfg.silence_duration_ms {
        setup.insert(
            "realtimeInputConfig".into(),
            json!({
                "automaticActivityDetection": { "silenceDurationMs": silence_ms }
            }),
        );
    }

    json!({ "setup": setup })
}

/// Parses one UTF-8 JSON server payload from `BidiGenerateContent` into ordered `LiveEvent`s.
pub fn parse_server_payload(raw_json: &str) -> Result<Vec<LiveEvent>> {
    let val: Value = serde_json::from_str(raw_json)
        .map_err(|e| BuddyError::Ai(format!("invalid live server JSON: {e}")))?;
    let mut events = Vec::new();

    if val.get("setupComplete").is_some() {
        events.push(LiveEvent::SetupComplete);
    }

    if let Some(sc) = val.get("serverContent") {
        if sc.get("interrupted").and_then(Value::as_bool) == Some(true) {
            events.push(LiveEvent::Interrupted);
        }

        if let Some(parts) = sc
            .get("modelTurn")
            .and_then(|mt| mt.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(inline) = part.get("inlineData") {
                    let mime = inline.get("mimeType").and_then(Value::as_str).unwrap_or("");
                    if mime.to_ascii_lowercase().starts_with("audio/pcm")
                        && let Some(data_b64) = inline.get("data").and_then(Value::as_str)
                    {
                        let bytes = BASE64.decode(data_b64).map_err(|e| {
                            BuddyError::Ai(format!("invalid base64 live audio chunk: {e}"))
                        })?;
                        let pcm16 = decode_pcm16_le(&bytes)?;
                        let sample_rate = parse_rate_param(mime).unwrap_or(DEFAULT_LIVE_AUDIO_RATE);
                        events.push(LiveEvent::AudioChunk { pcm16, sample_rate });
                    }
                }
            }
        }

        if let Some(text) = sc
            .get("interimInputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
        {
            events.push(LiveEvent::InterimInputTranscript(text.to_owned()));
        }

        // Note: `transcribe-live` omits `finished` and `turnComplete` — emit immediately.
        if let Some(text) = sc
            .get("inputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
        {
            events.push(LiveEvent::InputTranscript(text.to_owned()));
        }

        if let Some(text) = sc
            .get("outputTranscription")
            .and_then(|t| t.get("text"))
            .and_then(Value::as_str)
        {
            events.push(LiveEvent::OutputTranscript(text.to_owned()));
        }

        if sc.get("generationComplete").and_then(Value::as_bool) == Some(true) {
            events.push(LiveEvent::GenerationComplete);
        }

        if sc.get("turnComplete").and_then(Value::as_bool) == Some(true) {
            events.push(LiveEvent::TurnComplete);
        }
    }

    if let Some(calls) = val
        .get("toolCall")
        .and_then(|tc| tc.get("functionCalls"))
        .and_then(Value::as_array)
    {
        let mut parsed = Vec::with_capacity(calls.len());
        for fc in calls {
            if let Some(name) = fc.get("name").and_then(Value::as_str) {
                let id = fc.get("id").and_then(Value::as_str).map(str::to_owned);
                let args = fc
                    .get("args")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                let thought_signature = fc
                    .get("thoughtSignature")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                parsed.push(ToolCallRequest {
                    id,
                    name: name.to_owned(),
                    args,
                    thought_signature,
                });
            }
        }
        if !parsed.is_empty() {
            events.push(LiveEvent::ToolCall(parsed));
        }
    }

    if let Some(ids) = val
        .get("toolCallCancellation")
        .and_then(|tc| tc.get("ids"))
        .and_then(Value::as_array)
    {
        let list: Vec<String> = ids
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if !list.is_empty() {
            events.push(LiveEvent::ToolCallCancellation(list));
        }
    }

    if let Some(res) = val.get("sessionResumptionUpdate") {
        let handle = res
            .get("newHandle")
            .and_then(Value::as_str)
            .filter(|h| !h.is_empty())
            .map(str::to_owned);
        let resumable = res
            .get("resumable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        events.push(LiveEvent::SessionResumption { handle, resumable });
    }

    if val.get("goAway").is_some() {
        events.push(LiveEvent::GoAway);
    }

    if let Some(err) = val.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| err.to_string());
        events.push(LiveEvent::Error(msg));
    }

    Ok(events)
}

fn build_video_frame_json(jpeg_bytes: &[u8]) -> Value {
    json!({
        "realtimeInput": {
            "video": {
                "mimeType": "image/jpeg",
                "data": BASE64.encode(jpeg_bytes)
            }
        }
    })
}

fn build_tool_response_json(id: &str, name: &str, response: Value) -> Value {
    // Deliberately omit `parts` and `scheduling` because AIStudio2API live_gemini.go drops them.
    json!({
        "toolResponse": {
            "functionResponses": [{
                "id": id,
                "name": name,
                "response": response
            }]
        }
    })
}

fn serialize_checked(value: &Value) -> Result<String> {
    let text = serde_json::to_string(value)
        .map_err(|e| BuddyError::Ai(format!("failed to serialize live payload: {e}")))?;
    if text.len() > MAX_CLIENT_FRAME_BYTES {
        return Err(BuddyError::Ai(format!(
            "live client frame exceeds 8 MiB limit ({} bytes); downscale JPEG before sending",
            text.len()
        )));
    }
    Ok(text)
}

fn is_retryable_live_error(err: &BuddyError) -> bool {
    let msg = err.to_string();
    msg.contains("timed out")
        || msg.contains("closed (1011)")
        || msg.contains("502")
        || msg.contains("503")
        || msg.contains("504")
        || msg.contains("connect failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    fn test_config(port: u16) -> BuddyConfig {
        BuddyConfig {
            aistudio_url: format!("http://127.0.0.1:{port}"),
            api_key_env: None,
            ..BuddyConfig::default()
        }
    }

    #[test]
    fn build_setup_json_enforces_required_and_forbidden_fields() {
        let mut cfg = LiveConfig::live("gemini-3.8-live");
        cfg.tools = Some(crate::ai::desktop_tool_declarations());
        let raw = build_setup_json(&cfg);
        let serialized = raw.to_string();

        assert_eq!(raw["setup"]["model"], "models/gemini-3.8-live");
        assert_eq!(raw["setup"]["generationConfig"]["responseModalities"], json!(["AUDIO"]));
        assert_eq!(raw["setup"]["sessionResumption"], json!({}));
        assert!(raw["setup"].get("inputAudioTranscription").is_some());
        assert!(raw["setup"].get("outputAudioTranscription").is_some());
        assert!(raw["setup"].get("contextWindowCompression").is_some());
        assert!(!serialized.contains("turnCoverage"));
        assert!(!serialized.contains("enableAffectiveDialog"));
        assert!(!serialized.contains("proactivity"));
        assert!(!serialized.contains("replicatedVoiceConfig"));

        let mut tx = LiveConfig::transcribe("gemini-transcribe-live-1");
        tx.resumption_handle = Some("h_prev".into());
        let tx_json = build_setup_json(&tx);
        assert_eq!(tx_json["setup"]["generationConfig"]["responseModalities"], json!(["TEXT"]));
        assert_eq!(tx_json["setup"]["inputAudioTranscription"]["languageCodes"], json!(["vi", "en"]));
        assert_eq!(tx_json["setup"]["sessionResumption"], json!({ "handle": "h_prev" }));
        assert!(tx_json["setup"].get("outputAudioTranscription").is_none());
        assert!(tx_json["setup"].get("tools").is_none());
    }

    #[test]
    fn parse_server_payload_handles_transcribe_live_without_turn_complete() {
        let interim = parse_server_payload(
            r#"{"serverContent":{"interimInputTranscription":{"text":"Xin chào buddy"}}}"#,
        )
        .unwrap();
        assert_eq!(
            interim,
            vec![LiveEvent::InterimInputTranscript("Xin chào buddy".into())]
        );

        let final_tx = parse_server_payload(
            r#"{"serverContent":{"inputTranscription":{"text":"Xin chào buddy, open Notepad."},"generationComplete":true}}"#,
        )
        .unwrap();
        assert_eq!(
            final_tx,
            vec![
                LiveEvent::InputTranscript("Xin chào buddy, open Notepad.".into()),
                LiveEvent::GenerationComplete,
            ]
        );
    }

    #[test]
    fn frame_size_guard_rejects_over_8mib() {
        let huge = vec![0u8; MAX_CLIENT_FRAME_BYTES];
        let payload = build_video_frame_json(&huge);
        assert!(serialize_checked(&payload).is_err());
    }

    #[tokio::test]
    async fn live_session_handles_binary_frames_tool_response_ordering_and_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            // Connection 1: verify setup, binary replies, toolResponse+video ordering, dedup.
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(tcp).await.unwrap();

            let setup_msg = ws.next().await.unwrap().unwrap();
            let setup_val: Value = serde_json::from_str(setup_msg.to_text().unwrap()).unwrap();
            assert_eq!(setup_val["setup"]["sessionResumption"], json!({}));
            assert!(!setup_msg.to_text().unwrap().contains("turnCoverage"));

            // Send Binary UTF-8 JSON frames just like AIStudio2API v0.4.2.
            ws.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()))
                .await
                .unwrap();
            ws.send(Message::Binary(
                br#"{"sessionResumptionUpdate":{"newHandle":"handle_42","resumable":true}}"#
                    .to_vec()
                    .into(),
            ))
            .await
            .unwrap();
            let pcm_b64 = BASE64.encode(1000i16.to_le_bytes());
            let audio_frame = json!({
                "serverContent": {
                    "modelTurn": {
                        "parts": [{
                            "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": pcm_b64 }
                        }]
                    },
                    "outputTranscription": { "text": "Ok" }
                }
            });
            ws.send(Message::Binary(audio_frame.to_string().into_bytes().into()))
                .await
                .unwrap();

            // Expect toolResponse (no parts/scheduling) immediately followed by realtimeInput.video.
            let tr_msg = ws.next().await.unwrap().unwrap();
            let tr_val: Value = serde_json::from_str(tr_msg.to_text().unwrap()).unwrap();
            let fr = &tr_val["toolResponse"]["functionResponses"][0];
            assert_eq!(fr["id"], "call_9");
            assert_eq!(fr["name"], "screenshot");
            assert!(fr.get("parts").is_none());
            assert!(fr.get("scheduling").is_none());

            let vid_msg = ws.next().await.unwrap().unwrap();
            let vid_val: Value = serde_json::from_str(vid_msg.to_text().unwrap()).unwrap();
            assert_eq!(vid_val["realtimeInput"]["video"]["mimeType"], "image/jpeg");

            // Connection 2 (reconnect): verify handle_42 echoed.
            let (tcp2, _) = listener.accept().await.unwrap();
            let mut ws2 = accept_async(tcp2).await.unwrap();
            let setup2 = ws2.next().await.unwrap().unwrap();
            let setup2_val: Value = serde_json::from_str(setup2.to_text().unwrap()).unwrap();
            assert_eq!(
                setup2_val["setup"]["sessionResumption"]["handle"],
                "handle_42"
            );
            ws2.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()))
                .await
                .unwrap();
        });

        let client = LiveClient::from_config(&test_config(port)).unwrap();
        let session = client.connect(LiveConfig::live("gemini-3.8-live")).await.unwrap();

        assert_eq!(
            session.next_event().await.unwrap(),
            Some(LiveEvent::SessionResumption {
                handle: Some("handle_42".into()),
                resumable: true
            })
        );
        assert_eq!(
            session.next_event().await.unwrap(),
            Some(LiveEvent::AudioChunk {
                pcm16: vec![1000],
                sample_rate: 24_000
            })
        );
        assert_eq!(
            session.next_event().await.unwrap(),
            Some(LiveEvent::OutputTranscript("Ok".into()))
        );

        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        session
            .send_tool_response_with_frame("call_9", "screenshot", json!({"status": "ok"}), &jpeg)
            .await
            .unwrap();
        // Immediate duplicate/throttled send_frame must be skipped.
        assert!(!session.send_frame(&jpeg).await.unwrap());

        let resumed = client.reconnect(&session).await.unwrap();
        assert_eq!(resumed.last_resumption_handle().await.as_deref(), Some("handle_42"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn duplex_model_refuses_send_text_turn() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(tcp).await.unwrap();
            let _ = ws.next().await;
            ws.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()))
                .await
                .unwrap();
            // Keep socket open briefly so client sees our local refusal error, not EOF.
            let _ = ws.next().await;
        });

        let client = LiveClient::from_config(&test_config(port)).unwrap();
        let mut cfg = LiveConfig::live("gemini-live-duplex-1");
        cfg.mode = LiveMode::Duplex;
        let session = client.connect(cfg).await.unwrap();

        let err = session.send_text_turn("hello").await.unwrap_err();
        assert!(err.to_string().contains("1007"));
        session.close().await.unwrap();
        server.await.unwrap();
    }
}
