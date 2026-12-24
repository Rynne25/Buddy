use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

use crate::types::{BuddyConfig, BuddyError, Result};

/// Generous default timeout covering cold WAA account rotation spikes (15-45s).
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(60);

const FALLBACK_DECISION_MODEL: &str = "gemini-decision-1";
const DEFAULT_TTS_VOICE: &str = "Arlo";
const DEFAULT_TTS_SAMPLE_RATE: u32 = 24_000;

/// Parsed status from `GET /health` and `GET /api/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    pub healthy: bool,
    pub version: String,
    pub running: bool,
    pub ready: bool,
    pub accounts_total: u64,
    pub accounts_ready: u64,
}

/// Tool call emitted by Gemini planner or Live API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: Option<String>,
    pub name: String,
    pub args: Value,
    /// Echo back verbatim on multi-turn Gemini HTTP `generateContent` requests.
    pub thought_signature: Option<String>,
}

/// Part inside a `generateContent` message.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanPart {
    Text {
        text: String,
        thought_signature: Option<String>,
    },
    InlineData {
        mime_type: String,
        data_b64: String,
    },
    FunctionCall {
        id: Option<String>,
        name: String,
        args: Value,
        thought_signature: Option<String>,
    },
    FunctionResponse {
        id: Option<String>,
        name: String,
        response: Value,
    },
}

impl PlanPart {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            thought_signature: None,
        }
    }

    pub fn image_jpeg(bytes: &[u8]) -> Self {
        Self::InlineData {
            mime_type: "image/jpeg".to_string(),
            data_b64: BASE64.encode(bytes),
        }
    }

    pub fn image_png(bytes: &[u8]) -> Self {
        Self::InlineData {
            mime_type: "image/png".to_string(),
            data_b64: BASE64.encode(bytes),
        }
    }

    pub fn function_response(
        id: Option<String>,
        name: impl Into<String>,
        response: Value,
    ) -> Self {
        Self::FunctionResponse {
            id,
            name: name.into(),
            response,
        }
    }

    fn to_gemini_json(&self) -> Value {
        match self {
            Self::Text {
                text,
                thought_signature,
            } => {
                let mut obj = serde_json::Map::new();
                obj.insert("text".into(), Value::String(text.clone()));
                if let Some(sig) = thought_signature {
                    obj.insert("thoughtSignature".into(), Value::String(sig.clone()));
                }
                Value::Object(obj)
            }
            Self::InlineData {
                mime_type,
                data_b64,
            } => json!({
                "inlineData": {
                    "mimeType": mime_type,
                    "data": data_b64,
                }
            }),
            Self::FunctionCall {
                id,
                name,
                args,
                thought_signature,
            } => {
                let mut fc = serde_json::Map::new();
                fc.insert("name".into(), Value::String(name.clone()));
                fc.insert("args".into(), args.clone());
                if let Some(id) = id {
                    fc.insert("id".into(), Value::String(id.clone()));
                }
                let mut obj = serde_json::Map::new();
                obj.insert("functionCall".into(), Value::Object(fc));
                if let Some(sig) = thought_signature {
                    obj.insert("thoughtSignature".into(), Value::String(sig.clone()));
                }
                Value::Object(obj)
            }
            Self::FunctionResponse { id, name, response } => {
                let mut fr = serde_json::Map::new();
                fr.insert("name".into(), Value::String(name.clone()));
                fr.insert("response".into(), response.clone());
                if let Some(id) = id {
                    fr.insert("id".into(), Value::String(id.clone()));
                }
                json!({ "functionResponse": fr })
            }
        }
    }

    fn from_gemini_json(part: &Value) -> Option<Self> {
        let sig = part
            .get("thoughtSignature")
            .or_else(|| part.get("thought_signature"))
            .and_then(Value::as_str)
            .map(str::to_owned);

        if let Some(fc) = part.get("functionCall") {
            let name = fc.get("name").and_then(Value::as_str)?.to_owned();
            let args = fc
                .get("args")
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
            let id = fc.get("id").and_then(Value::as_str).map(str::to_owned);
            return Some(Self::FunctionCall {
                id,
                name,
                args,
                thought_signature: sig,
            });
        }
        if let Some(text) = part.get("text").and_then(Value::as_str) {
            return Some(Self::Text {
                text: text.to_owned(),
                thought_signature: sig,
            });
        }
        if let Some(inline) = part.get("inlineData") {
            let mime_type = inline.get("mimeType").and_then(Value::as_str)?.to_owned();
            let data_b64 = inline.get("data").and_then(Value::as_str)?.to_owned();
            return Some(Self::InlineData {
                mime_type,
                data_b64,
            });
        }
        None
    }
}

/// Conversation turn sent to `generateContent`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanContent {
    pub role: String,
    pub parts: Vec<PlanPart>,
}

impl PlanContent {
    pub fn user(parts: Vec<PlanPart>) -> Self {
        Self {
            role: "user".to_string(),
            parts,
        }
    }

    pub fn model(parts: Vec<PlanPart>) -> Self {
        Self {
            role: "model".to_string(),
            parts,
        }
    }
}

/// Request for `POST /v1beta/models/{model}:generateContent`.
#[derive(Debug, Clone)]
pub struct PlanRequest {
    pub model: Option<String>,
    pub system_instruction: Option<String>,
    pub contents: Vec<PlanContent>,
    /// Array of Gemini `functionDeclaration` objects (wrapped in `tools[0].functionDeclarations`).
    pub function_declarations: Option<Value>,
    pub temperature: Option<f32>,
    pub max_output_tokens: Option<u32>,
    pub thinking_level: Option<String>,
    pub turn_token: Option<String>,
}

impl Default for PlanRequest {
    fn default() -> Self {
        Self {
            model: None,
            system_instruction: None,
            contents: Vec::new(),
            function_declarations: None,
            temperature: Some(0.0),
            max_output_tokens: None,
            thinking_level: None,
            turn_token: None,
        }
    }
}

/// Token usage returned by `generateContent`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanUsage {
    pub prompt_tokens: u64,
    pub candidates_tokens: u64,
    pub thoughts_tokens: u64,
    pub total_tokens: u64,
}

/// Parsed response from `generateContent`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlanResponse {
    pub model: String,
    pub text: String,
    pub tool_calls: Vec<ToolCallRequest>,
    /// Raw model parts preserving `thoughtSignature` for multi-turn echoing.
    pub parts: Vec<PlanPart>,
    pub finish_reason: Option<String>,
    pub response_id: Option<String>,
    pub turn_token: Option<String>,
    pub usage: Option<PlanUsage>,
}

/// Input block for `POST /v1beta/decisions`. Serialized strictly in **snake_case**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionInput {
    Text(String),
    Image { mime_type: String, data_b64: String },
    Audio { mime_type: String, data_b64: String },
    Video { mime_type: String, data_b64: String },
    Document { mime_type: String, data_b64: String },
}

impl DecisionInput {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn image_jpeg(bytes: &[u8]) -> Self {
        Self::Image {
            mime_type: "image/jpeg".to_string(),
            data_b64: BASE64.encode(bytes),
        }
    }

    pub fn image_png(bytes: &[u8]) -> Self {
        Self::Image {
            mime_type: "image/png".to_string(),
            data_b64: BASE64.encode(bytes),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Text(text) => json!({ "type": "text", "text": text }),
            Self::Image {
                mime_type,
                data_b64,
            } => json!({ "type": "image", "mime_type": mime_type, "data": data_b64 }),
            Self::Audio {
                mime_type,
                data_b64,
            } => json!({ "type": "audio", "mime_type": mime_type, "data": data_b64 }),
            Self::Video {
                mime_type,
                data_b64,
            } => json!({ "type": "video", "mime_type": mime_type, "data": data_b64 }),
            Self::Document {
                mime_type,
                data_b64,
            } => json!({ "type": "document", "mime_type": mime_type, "data": data_b64 }),
        }
    }
}

/// Question definition for `POST /v1beta/decisions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionQuestion {
    Noul {
        instructions: String,
        true_description: Option<String>,
        false_description: Option<String>,
    },
    Choice {
        instructions: String,
        criteria: BTreeMap<String, String>,
    },
    Score {
        instructions: String,
        /// Ordered low -> high.
        criteria: Vec<String>,
    },
}

impl DecisionQuestion {
    fn kind(&self) -> &'static str {
        match self {
            Self::Noul { .. } => "noul",
            Self::Choice { .. } => "choice",
            Self::Score { .. } => "score",
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Noul {
                instructions,
                true_description,
                false_description,
            } => {
                let mut obj = serde_json::Map::new();
                obj.insert("type".into(), Value::String("noul".into()));
                obj.insert("instructions".into(), Value::String(instructions.clone()));
                if true_description.is_some() || false_description.is_some() {
                    let mut criteria = serde_json::Map::new();
                    if let Some(t) = true_description {
                        criteria.insert("true_description".into(), Value::String(t.clone()));
                    }
                    if let Some(f) = false_description {
                        criteria.insert("false_description".into(), Value::String(f.clone()));
                    }
                    obj.insert("criteria".into(), Value::Object(criteria));
                }
                Value::Object(obj)
            }
            Self::Choice {
                instructions,
                criteria,
            } => json!({
                "type": "choice",
                "instructions": instructions,
                "criteria": criteria,
            }),
            Self::Score {
                instructions,
                criteria,
            } => json!({
                "type": "score",
                "instructions": instructions,
                "criteria": criteria,
            }),
        }
    }
}

/// Request for `POST /v1beta/decisions`.
#[derive(Debug, Clone)]
pub struct DecisionRequest {
    pub model: Option<String>,
    pub input: Vec<DecisionInput>,
    pub questions: BTreeMap<String, DecisionQuestion>,
}

/// Calibrated decision answer returned by `/v1beta/decisions`.
#[derive(Debug, Clone, PartialEq)]
pub enum DecisionAnswer {
    Noul {
        noul: f64,
        confidence: f64,
    },
    Choice {
        choice: String,
        probabilities: BTreeMap<String, f64>,
        confidence: f64,
    },
    Score {
        score: f64,
        legend: BTreeMap<String, String>,
        probabilities: BTreeMap<String, f64>,
        confidence: f64,
    },
}

/// Token usage returned by `/v1beta/decisions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionUsage {
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_tokens: u64,
}

/// Parsed response from `/v1beta/decisions`.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionResponse {
    pub model: String,
    pub answers: BTreeMap<String, DecisionAnswer>,
    pub usage: Option<DecisionUsage>,
}

/// Decoded mono PCM16 speech audio returned by `POST /v1/audio/speech`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechAudio {
    pub pcm16: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u16,
}

/// HTTP client for AIStudio2API v0.4.2 (`generateContent`, `decisions`, `audio/speech`).
/// Never sets `X-AIStudio-Account` so upstream automatic account rotation stays active.
#[derive(Clone)]
pub struct AiHttpClient {
    http: Client,
    base_url: String,
    model_planner: String,
    model_planner_fallbacks: Vec<String>,
    model_decision: String,
    model_tts: String,
}

impl AiHttpClient {
    pub fn from_config(config: &BuddyConfig) -> Result<Self> {
        Self::with_timeout(config, DEFAULT_HTTP_TIMEOUT)
    }

    pub fn with_timeout(config: &BuddyConfig, timeout: Duration) -> Result<Self> {
        let base_url = normalize_base_url(&config.aistudio_url)?;
        let mut headers = HeaderMap::new();
        if let Some(env_name) = config.api_key_env.as_deref()
            && !env_name.trim().is_empty()
            && let Ok(key) = std::env::var(env_name)
        {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                let value = HeaderValue::from_str(trimmed).map_err(|_| {
                    BuddyError::Config(format!(
                        "env var '{env_name}' contains invalid HTTP header characters"
                    ))
                })?;
                headers.insert("x-goog-api-key", value);
            }
        }

        let http = Client::builder()
            .timeout(timeout)
            .default_headers(headers)
            .build()
            .map_err(|e| BuddyError::Ai(format!("failed to build HTTP client: {e}")))?;

        Ok(Self {
            http,
            base_url,
            model_planner: config.model_planner.clone(),
            model_planner_fallbacks: config.model_planner_fallbacks.clone(),
            model_decision: config.model_decision.clone(),
            model_tts: config.model_tts.clone(),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Checks `GET /health` and `GET /api/status`.
    pub async fn health_check(&self) -> Result<ServerStatus> {
        let health_resp = self
            .http
            .get(format!("{}/health", self.base_url))
            .send()
            .await
            .map_err(|e| BuddyError::Ai(format!("GET /health failed: {e}")))?;
        let healthy = health_resp.status().is_success();
        if !healthy {
            let status = health_resp.status();
            let body = read_error_snippet(health_resp).await;
            return Err(BuddyError::Ai(format!(
                "GET /health returned {status}: {body}"
            )));
        }

        let status_resp = self
            .http
            .get(format!("{}/api/status", self.base_url))
            .send()
            .await
            .map_err(|e| BuddyError::Ai(format!("GET /api/status failed: {e}")))?;
        if !status_resp.status().is_success() {
            let status = status_resp.status();
            let body = read_error_snippet(status_resp).await;
            return Err(BuddyError::Ai(format!(
                "GET /api/status returned {status}: {body}"
            )));
        }

        let payload: Value = status_resp
            .json()
            .await
            .map_err(|e| BuddyError::Ai(format!("invalid /api/status JSON: {e}")))?;
        let version = payload
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let running = payload
            .get("running")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ready = payload
            .get("ready")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let accounts = payload.get("accounts");
        let accounts_total = accounts
            .and_then(|a| a.get("total"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let accounts_ready = accounts
            .and_then(|a| a.get("ready"))
            .and_then(Value::as_u64)
            .unwrap_or(0);

        Ok(ServerStatus {
            healthy,
            version,
            running,
            ready,
            accounts_total,
            accounts_ready,
        })
    }

    /// Calls `POST /v1beta/models/{model}:generateContent` with automatic fallback on transient errors.
    pub async fn plan_next_step(&self, req: &PlanRequest) -> Result<PlanResponse> {
        if req.contents.is_empty() {
            return Err(BuddyError::Ai(
                "plan_next_step requires at least one content turn".into(),
            ));
        }

        let primary = req.model.as_deref().unwrap_or(&self.model_planner);
        let models = build_model_chain(primary, &self.model_planner_fallbacks);
        let body = build_plan_body(req);

        let mut last_err = None;
        for (idx, model) in models.iter().enumerate() {
            let model_path = model.trim_start_matches("models/");
            let url = format!("{}/v1beta/models/{model_path}:generateContent", self.base_url);

            let resp = match self.http.post(&url).json(&body).send().await {
                Ok(r) => r,
                Err(e) if is_transient_reqwest_error(&e) => {
                    warn!(model = %model, error = %e, "planner transport error; trying fallback");
                    last_err = Some(BuddyError::Ai(format!("planner '{model}' failed: {e}")));
                    continue;
                }
                Err(e) => return Err(BuddyError::Ai(format!("planner '{model}' failed: {e}"))),
            };

            let status = resp.status();
            if !status.is_success() {
                let snippet = read_error_snippet(resp).await;
                let err = BuddyError::Ai(format!("planner '{model}' HTTP {status}: {snippet}"));
                if is_transient_status(status) && idx + 1 < models.len() {
                    warn!(model = %model, %status, "planner transient HTTP error; trying fallback");
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }

            let payload: Value = resp
                .json()
                .await
                .map_err(|e| BuddyError::Ai(format!("invalid generateContent JSON: {e}")))?;
            return parse_plan_response(model_path, &payload);
        }

        Err(last_err.unwrap_or_else(|| BuddyError::Ai("no planner models configured".into())))
    }

    /// Calls `POST /v1beta/decisions` using snake_case `input` blocks and validates returned answers.
    pub async fn decide_risk(&self, req: &DecisionRequest) -> Result<DecisionResponse> {
        validate_decision_request(req)?;

        let primary = req.model.as_deref().unwrap_or(&self.model_decision);
        let fallback = [FALLBACK_DECISION_MODEL.to_string()];
        let models = build_model_chain(primary, &fallback);
        let url = format!("{}/v1beta/decisions", self.base_url);

        let input_json: Vec<Value> = req.input.iter().map(DecisionInput::to_json).collect();
        let mut questions_json = serde_json::Map::new();
        for (key, q) in &req.questions {
            questions_json.insert(key.clone(), q.to_json());
        }

        let mut last_err = None;
        for (idx, model) in models.iter().enumerate() {
            let body = json!({
                "model": model,
                "input": input_json,
                "questions": questions_json,
            });

            let resp = match self.http.post(&url).json(&body).send().await {
                Ok(r) => r,
                Err(e) if is_transient_reqwest_error(&e) => {
                    warn!(model = %model, error = %e, "decision transport error; trying fallback");
                    last_err = Some(BuddyError::Ai(format!("decision '{model}' failed: {e}")));
                    continue;
                }
                Err(e) => return Err(BuddyError::Ai(format!("decision '{model}' failed: {e}"))),
            };

            let status = resp.status();
            if !status.is_success() {
                let raw_err = resp.text().await.unwrap_or_default();
                let formatted = format_api_error(&raw_err);
                let err = BuddyError::Ai(format!("decision '{model}' HTTP {status}: {formatted}"));
                if is_transient_status(status) && idx + 1 < models.len() {
                    warn!(model = %model, %status, "decision transient HTTP error; trying fallback");
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }

            let payload: Value = resp
                .json()
                .await
                .map_err(|e| BuddyError::Ai(format!("invalid decisions JSON: {e}")))?;
            return parse_decision_response(model, &req.questions, &payload);
        }

        Err(last_err.unwrap_or_else(|| BuddyError::Ai("no decision models configured".into())))
    }

    /// Calls `POST /v1/audio/speech` (`response_format: "pcm"`) and returns mono PCM16 samples.
    pub async fn synthesize_speech(&self, text: &str, voice: Option<&str>) -> Result<SpeechAudio> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(BuddyError::Ai("TTS text cannot be empty".into()));
        }

        let body = json!({
            "model": self.model_tts,
            "input": trimmed,
            "voice": voice.unwrap_or(DEFAULT_TTS_VOICE),
            "response_format": "pcm",
        });

        let resp = self
            .http
            .post(format!("{}/v1/audio/speech", self.base_url))
            .json(&body)
            .send()
            .await
            .map_err(|e| BuddyError::Ai(format!("POST /v1/audio/speech failed: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            let body = read_error_snippet(resp).await;
            return Err(BuddyError::Ai(format!(
                "POST /v1/audio/speech HTTP {status}: {body}"
            )));
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| BuddyError::Ai(format!("failed reading TTS body: {e}")))?;

        if bytes.starts_with(b"RIFF") {
            return parse_wav_pcm16(&bytes);
        }
        if content_type.starts_with("audio/l16") || content_type.starts_with("audio/pcm") {
            let rate = parse_rate_param(&content_type).unwrap_or(DEFAULT_TTS_SAMPLE_RATE);
            let pcm16 = decode_pcm16_le(&bytes)?;
            return Ok(SpeechAudio {
                pcm16,
                sample_rate: rate,
                channels: 1,
            });
        }

        Err(BuddyError::Ai(format!(
            "unexpected TTS audio format (content-type='{content_type}', len={})",
            bytes.len()
        )))
    }

    /// Transcribes mono PCM16 audio via `POST /v1beta/models/{model}:generateContent`
    /// using an inline WAV payload (~1.5s on `gemini-transcribe-1`).
    pub async fn transcribe_audio(
        &self,
        model_override: Option<&str>,
        pcm16: &[i16],
        sample_rate: u32,
    ) -> Result<String> {
        if pcm16.is_empty() || sample_rate == 0 {
            return Ok(String::new());
        }
        let wav = encode_wav_pcm16_mono(pcm16, sample_rate)?;
        let wav_b64 = BASE64.encode(&wav);
        let models = build_transcribe_chain(model_override);
        let body = json!({
            "contents": [{
                "role": "user",
                "parts": [
                    {
                        "text": "Transcribe the spoken speech verbatim in its spoken language (Vietnamese or English). Output ONLY the transcript text; output nothing if there is no speech."
                    },
                    {
                        "inlineData": {
                            "mimeType": "audio/wav",
                            "data": wav_b64
                        }
                    }
                ]
            }],
            "generationConfig": {
                "temperature": 0.0
            }
        });

        let mut last_err = None;
        for (idx, model) in models.iter().enumerate() {
            let url = format!("{}/v1beta/models/{model}:generateContent", self.base_url);
            let resp = match self.http.post(&url).json(&body).send().await {
                Ok(r) => r,
                Err(e) if is_transient_reqwest_error(&e) && idx + 1 < models.len() => {
                    warn!(model = %model, error = %e, "transcribe transport error; trying fallback");
                    last_err = Some(BuddyError::Ai(format!("transcribe '{model}' failed: {e}")));
                    continue;
                }
                Err(e) => return Err(BuddyError::Ai(format!("transcribe '{model}' failed: {e}"))),
            };

            let status = resp.status();
            if !status.is_success() {
                let snippet = read_error_snippet(resp).await;
                let err = BuddyError::Ai(format!("transcribe '{model}' HTTP {status}: {snippet}"));
                if (is_transient_status(status) || status == StatusCode::NOT_FOUND)
                    && idx + 1 < models.len()
                {
                    warn!(model = %model, %status, "transcribe HTTP error; trying fallback");
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }

            let payload: Value = resp
                .json()
                .await
                .map_err(|e| BuddyError::Ai(format!("invalid transcribe JSON: {e}")))?;
            let parsed = parse_plan_response(model, &payload)?;
            return Ok(parsed.text.trim().to_string());
        }

        Err(last_err.unwrap_or_else(|| BuddyError::Ai("no transcribe model configured".into())))
    }
}

/// Encodes mono 16-bit PCM samples into a canonical 44-byte RIFF/WAVE PCM16 buffer.
pub fn encode_wav_pcm16_mono(pcm16: &[i16], sample_rate: u32) -> Result<Vec<u8>> {
    if sample_rate == 0 {
        return Err(BuddyError::Ai("WAV sample rate must be > 0".into()));
    }
    let data_bytes = pcm16
        .len()
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| BuddyError::Ai("WAV audio payload exceeds 4 GiB limit".into()))?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| BuddyError::Ai("WAV RIFF size overflow".into()))?;
    let byte_rate = sample_rate
        .checked_mul(2)
        .ok_or_else(|| BuddyError::Ai("WAV byte rate overflow".into()))?;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in pcm16 {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(out)
}

fn build_transcribe_chain(model_override: Option<&str>) -> Vec<String> {
    let mut models = Vec::with_capacity(3);
    let mut push_unique = |m: &str| {
        let trimmed = m.trim();
        if !trimmed.is_empty() && !models.iter().any(|existing: &String| existing == trimmed) {
            models.push(trimmed.to_owned());
        }
    };
    if let Some(m) = model_override
        && !m.trim().is_empty()
        && !m.to_ascii_lowercase().contains("live")
    {
        push_unique(m);
    }
    push_unique("gemini-transcribe-1");
    push_unique("gemini-3.5-transcribe");
    models
}

/// Parses a RIFF/WAVE PCM16 buffer (skipping metadata chunks) into mono `Vec<i16>`.
pub fn parse_wav_pcm16(bytes: &[u8]) -> Result<SpeechAudio> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(BuddyError::Ai("invalid WAV header (expected RIFF/WAVE)".into()));
    }

    let mut pos = 12usize;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let end = pos
            .checked_add(chunk_len)
            .ok_or_else(|| BuddyError::Ai("WAV chunk length overflow".into()))?;
        if end > bytes.len() {
            return Err(BuddyError::Ai("truncated WAV chunk".into()));
        }

        match id {
            b"fmt " => {
                if chunk_len < 16 {
                    return Err(BuddyError::Ai("WAV fmt chunk too short".into()));
                }
                let fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
                if fmt != 1 {
                    return Err(BuddyError::Ai(format!(
                        "unsupported WAV audio format {fmt} (expected PCM=1)"
                    )));
                }
                channels = Some(u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]));
                sample_rate = Some(u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()));
                bits_per_sample = Some(u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]));
            }
            b"data" => {
                data_slice = Some(&bytes[pos..end]);
            }
            _ => {}
        }

        // RIFF chunks are word-aligned (even offset).
        pos = end + (chunk_len & 1);
    }

    let ch = channels.ok_or_else(|| BuddyError::Ai("WAV missing fmt chunk".into()))?;
    let rate = sample_rate.ok_or_else(|| BuddyError::Ai("WAV missing sample rate".into()))?;
    let bps = bits_per_sample.ok_or_else(|| BuddyError::Ai("WAV missing bits per sample".into()))?;
    let raw = data_slice.ok_or_else(|| BuddyError::Ai("WAV missing data chunk".into()))?;

    if ch == 0 {
        return Err(BuddyError::Ai("WAV channel count is 0".into()));
    }
    if rate == 0 {
        return Err(BuddyError::Ai("WAV sample rate is 0".into()));
    }
    if bps != 16 {
        return Err(BuddyError::Ai(format!(
            "unsupported WAV bit depth {bps} (expected 16)"
        )));
    }

    let interleaved = decode_pcm16_le(raw)?;
    let pcm16 = if ch == 1 {
        interleaved
    } else {
        if interleaved.len() % ch as usize != 0 {
            return Err(BuddyError::Ai("WAV frame alignment mismatch".into()));
        }
        interleaved
            .chunks_exact(ch as usize)
            .map(|frame| {
                let sum: i32 = frame.iter().map(|&s| s as i32).sum();
                (sum / ch as i32) as i16
            })
            .collect()
    };

    Ok(SpeechAudio {
        pcm16,
        sample_rate: rate,
        channels: 1,
    })
}

pub(crate) fn decode_pcm16_le(bytes: &[u8]) -> Result<Vec<i16>> {
    if !bytes.len().is_multiple_of(2) {
        return Err(BuddyError::Ai(format!(
            "PCM16 byte length must be even (got {})",
            bytes.len()
        )));
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

pub(crate) fn parse_rate_param(mime: &str) -> Option<u32> {
    mime.split(';').find_map(|part| {
        let (k, v) = part.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("rate") {
            v.trim().parse::<u32>().ok().filter(|&r| r > 0)
        } else {
            None
        }
    })
}

pub(crate) fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(BuddyError::Config(format!(
            "aistudio_url must start with http:// or https:// (got '{raw}')"
        )));
    }
    Ok(trimmed.to_owned())
}

fn build_model_chain(primary: &str, fallbacks: &[String]) -> Vec<String> {
    let mut models = Vec::with_capacity(1 + fallbacks.len());
    let mut push_unique = |m: &str| {
        let trimmed = m.trim();
        if !trimmed.is_empty() && !models.iter().any(|existing: &String| existing == trimmed) {
            models.push(trimmed.to_owned());
        }
    };
    push_unique(primary);
    for fb in fallbacks {
        push_unique(fb);
    }
    models
}

fn build_plan_body(req: &PlanRequest) -> Value {
    let contents: Vec<Value> = req
        .contents
        .iter()
        .map(|turn| {
            let parts: Vec<Value> = turn.parts.iter().map(PlanPart::to_gemini_json).collect();
            json!({
                "role": turn.role,
                "parts": parts,
            })
        })
        .collect();

    let mut body = serde_json::Map::new();
    body.insert("contents".into(), Value::Array(contents));

    if let Some(sys) = req.system_instruction.as_deref()
        && !sys.trim().is_empty()
    {
        body.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": sys }] }),
        );
    }

    if let Some(decls) = &req.function_declarations {
        body.insert(
            "tools".into(),
            json!([{ "functionDeclarations": decls }]),
        );
    }

    let mut gen_cfg = serde_json::Map::new();
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".into(), json!(temp));
    }
    if let Some(max_tok) = req.max_output_tokens {
        gen_cfg.insert("maxOutputTokens".into(), json!(max_tok));
    }
    if let Some(level) = req.thinking_level.as_deref()
        && !level.trim().is_empty()
    {
        gen_cfg.insert(
            "thinkingConfig".into(),
            json!({ "thinkingLevel": level.trim() }),
        );
    }
    if !gen_cfg.is_empty() {
        body.insert("generationConfig".into(), Value::Object(gen_cfg));
    }

    if let Some(turn_token) = req.turn_token.as_deref()
        && !turn_token.is_empty()
    {
        body.insert("turnToken".into(), Value::String(turn_token.to_owned()));
    }

    Value::Object(body)
}

fn parse_plan_response(requested_model: &str, payload: &Value) -> Result<PlanResponse> {
    if let Some(reason) = payload
        .get("promptFeedback")
        .and_then(|pf| pf.get("blockReason"))
        .and_then(Value::as_str)
    {
        return Err(BuddyError::Ai(format!("planner prompt blocked: {reason}")));
    }

    let candidate = payload
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| BuddyError::Ai("generateContent returned no candidates".into()))?;

    let mut parts = Vec::new();
    let mut text_chunks = Vec::new();
    let mut tool_calls = Vec::new();

    if let Some(raw_parts) = candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
    {
        for raw in raw_parts {
            if let Some(part) = PlanPart::from_gemini_json(raw) {
                match &part {
                    PlanPart::Text { text, .. } => text_chunks.push(text.clone()),
                    PlanPart::FunctionCall {
                        id,
                        name,
                        args,
                        thought_signature,
                    } => {
                        tool_calls.push(ToolCallRequest {
                            id: id.clone(),
                            name: name.clone(),
                            args: args.clone(),
                            thought_signature: thought_signature.clone(),
                        });
                    }
                    _ => {}
                }
                parts.push(part);
            }
        }
    }

    let usage = payload.get("usageMetadata").map(|u| PlanUsage {
        prompt_tokens: u.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0),
        candidates_tokens: u
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        thoughts_tokens: u
            .get("thoughtsTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_tokens: u.get("totalTokenCount").and_then(Value::as_u64).unwrap_or(0),
    });

    Ok(PlanResponse {
        model: payload
            .get("modelVersion")
            .and_then(Value::as_str)
            .unwrap_or(requested_model)
            .to_owned(),
        text: text_chunks.join(""),
        tool_calls,
        parts,
        finish_reason: candidate
            .get("finishReason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        response_id: payload
            .get("responseId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        turn_token: payload
            .get("turnToken")
            .and_then(Value::as_str)
            .map(str::to_owned),
        usage,
    })
}

fn validate_decision_request(req: &DecisionRequest) -> Result<()> {
    if req.input.is_empty() {
        return Err(BuddyError::Ai("decisions request requires input blocks".into()));
    }
    if req.questions.is_empty() {
        return Err(BuddyError::Ai(
            "decisions request requires at least one question".into(),
        ));
    }
    for (key, q) in &req.questions {
        match q {
            DecisionQuestion::Noul { instructions, .. } => {
                if instructions.trim().is_empty() {
                    return Err(BuddyError::Ai(format!(
                        "decision question '{key}' instructions cannot be empty"
                    )));
                }
            }
            DecisionQuestion::Choice {
                instructions,
                criteria,
            } => {
                if instructions.trim().is_empty() || criteria.is_empty() {
                    return Err(BuddyError::Ai(format!(
                        "choice question '{key}' requires instructions and non-empty criteria"
                    )));
                }
            }
            DecisionQuestion::Score {
                instructions,
                criteria,
            } => {
                if instructions.trim().is_empty() || criteria.len() < 2 {
                    return Err(BuddyError::Ai(format!(
                        "score question '{key}' requires instructions and >= 2 criteria levels"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn parse_decision_response(
    model: &str,
    questions: &BTreeMap<String, DecisionQuestion>,
    payload: &Value,
) -> Result<DecisionResponse> {
    let raw_answers = payload
        .get("answers")
        .and_then(Value::as_object)
        .ok_or_else(|| BuddyError::Ai("decisions response missing 'answers' object".into()))?;

    let mut answers = BTreeMap::new();
    for (key, question) in questions {
        let raw = raw_answers.get(key).ok_or_else(|| {
            BuddyError::Ai(format!("decisions response missing answer for '{key}'"))
        })?;
        let got_type = raw.get("type").and_then(Value::as_str).unwrap_or("");
        if got_type != question.kind() {
            return Err(BuddyError::Ai(format!(
                "decision answer '{key}' type mismatch: expected '{}', got '{got_type}'",
                question.kind()
            )));
        }

        let confidence = req_unit_prob(raw, "confidence", key)?;
        let parsed = match question {
            DecisionQuestion::Noul { .. } => {
                let noul = req_unit_prob(raw, "noul", key)?;
                DecisionAnswer::Noul { noul, confidence }
            }
            DecisionQuestion::Choice { criteria, .. } => {
                let choice = raw
                    .get("choice")
                    .and_then(Value::as_str)
                    .ok_or_else(|| BuddyError::Ai(format!("choice answer '{key}' missing string")))?
                    .to_owned();
                if !criteria.contains_key(&choice) {
                    return Err(BuddyError::Ai(format!(
                        "choice answer '{key}' returned unknown option '{choice}'"
                    )));
                }
                let probabilities = parse_prob_map(raw.get("probabilities"), key)?;
                DecisionAnswer::Choice {
                    choice,
                    probabilities,
                    confidence,
                }
            }
            DecisionQuestion::Score { .. } => {
                let score = raw
                    .get("score")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| {
                        BuddyError::Ai(format!("score answer '{key}' missing finite numeric score"))
                    })?;
                let legend = raw
                    .get("legend")
                    .and_then(Value::as_object)
                    .map(|m| {
                        m.iter()
                            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                            .collect()
                    })
                    .unwrap_or_default();
                let probabilities = parse_prob_map(raw.get("probabilities"), key)?;
                DecisionAnswer::Score {
                    score,
                    legend,
                    probabilities,
                    confidence,
                }
            }
        };
        answers.insert(key.clone(), parsed);
    }

    let usage = payload.get("usage").map(|u| DecisionUsage {
        total_input_tokens: u
            .get("total_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_output_tokens: u
            .get("total_output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_tokens: u.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
    });

    Ok(DecisionResponse {
        model: model.to_owned(),
        answers,
        usage,
    })
}

fn req_unit_prob(obj: &Value, field: &str, key: &str) -> Result<f64> {
    let val = obj
        .get(field)
        .and_then(Value::as_f64)
        .ok_or_else(|| BuddyError::Ai(format!("decision answer '{key}' missing '{field}'")))?;
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(BuddyError::Ai(format!(
            "decision answer '{key}' field '{field}' out of [0,1]: {val}"
        )));
    }
    Ok(val)
}

fn parse_prob_map(raw: Option<&Value>, key: &str) -> Result<BTreeMap<String, f64>> {
    let obj = raw
        .and_then(Value::as_object)
        .ok_or_else(|| BuddyError::Ai(format!("decision answer '{key}' missing 'probabilities'")))?;
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let p = v
            .as_f64()
            .filter(|p| p.is_finite() && (0.0..=1.0).contains(p))
            .ok_or_else(|| {
                BuddyError::Ai(format!(
                    "decision answer '{key}' probability '{k}' invalid"
                ))
            })?;
        out.insert(k.clone(), p);
    }
    Ok(out)
}

fn is_transient_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

fn is_transient_reqwest_error(err: &reqwest::Error) -> bool {
    err.is_timeout() || err.is_connect() || err.is_request()
}

async fn read_error_snippet(resp: reqwest::Response) -> String {
    let text = resp.text().await.unwrap_or_default();
    format_api_error(&text)
}

fn format_api_error(raw: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(raw)
        && let Some(err) = val.get("error")
    {
        let code = err.get("code").and_then(Value::as_str).unwrap_or("error");
        let msg = err.get("message").and_then(Value::as_str).unwrap_or("");
        return truncate_str(&format!("{code}: {msg}"), 300);
    }
    truncate_str(raw.trim(), 300)
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_config(base_url: String) -> BuddyConfig {
        BuddyConfig {
            aistudio_url: base_url,
            api_key_env: None,
            ..BuddyConfig::default()
        }
    }

    fn make_wav_pcm16(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let riff_len = 4 + (8 + 16) + (8 + 5) + 1 + (8 + data_len); // includes odd JUNK chunk!
        let mut buf = Vec::with_capacity((riff_len + 8) as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_len.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * channels as u32 * 2;
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&(channels * 2).to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"JUNK");
        buf.extend_from_slice(&5u32.to_le_bytes());
        buf.extend_from_slice(b"12345\0");
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        buf
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "unexpected EOF reading HTTP request");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(idx) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break idx + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let first_line = header_text.lines().next().unwrap_or("").to_owned();
        let content_len = header_text
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "unexpected EOF reading HTTP body");
            buf.extend_from_slice(&chunk[..n]);
        }
        let body = String::from_utf8_lossy(&buf[header_end..header_end + content_len]).into_owned();
        (first_line, header_text, body)
    }

    async fn write_http_response(
        stream: &mut tokio::net::TcpStream,
        status: &str,
        content_type: &str,
        body: &[u8],
    ) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(resp.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        stream.flush().await.unwrap();
    }

    #[test]
    fn parse_wav_pcm16_handles_junk_chunk_and_stereo() {
        let wav = make_wav_pcm16(24_000, 1, &[0, 1200, -1200, 32000]);
        let audio = parse_wav_pcm16(&wav).unwrap();
        assert_eq!(audio.sample_rate, 24_000);
        assert_eq!(audio.channels, 1);
        assert_eq!(audio.pcm16, vec![0, 1200, -1200, 32000]);

        let stereo = make_wav_pcm16(24_000, 2, &[100, 300, -200, 0]);
        let downmixed = parse_wav_pcm16(&stereo).unwrap();
        assert_eq!(downmixed.channels, 1);
        assert_eq!(downmixed.pcm16, vec![200, -100]);

        assert!(parse_wav_pcm16(b"not a wav").is_err());
    }

    #[tokio::test]
    async fn health_check_parses_status() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (line, headers, _) = read_http_request(&mut stream).await;
                assert!(!headers.to_ascii_lowercase().contains("x-aistudio-account"));
                if line.starts_with("GET /health ") {
                    write_http_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#).await;
                } else if line.starts_with("GET /api/status ") {
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        br#"{"version":"0.4.2","running":true,"ready":true,"accounts":{"total":3,"ready":2}}"#,
                    )
                    .await;
                } else {
                    panic!("unexpected route: {line}");
                }
            }
        });

        let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
        let st = client.health_check().await.unwrap();
        assert!(st.healthy && st.running && st.ready);
        assert_eq!(st.version, "0.4.2");
        assert_eq!((st.accounts_total, st.accounts_ready), (3, 2));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn plan_next_step_falls_back_and_preserves_thought_signature() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = hits.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (line, headers, body) = read_http_request(&mut stream).await;
                assert!(!headers.to_ascii_lowercase().contains("x-aistudio-account"));
                let parsed: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(
                    parsed["contents"][0]["parts"][1]["inlineData"]["mimeType"],
                    "image/jpeg"
                );
                let n = hits_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    assert!(line.contains("gemini-3.8-flash:generateContent"));
                    write_http_response(
                        &mut stream,
                        "503 Service Unavailable",
                        "application/json",
                        br#"{"error":{"code":"unavailable","message":"cold account"}}"#,
                    )
                    .await;
                } else {
                    assert!(line.contains("gemini-helium:generateContent"));
                    let ok = json!({
                        "candidates": [{
                            "content": {
                                "role": "model",
                                "parts": [{
                                    "functionCall": {
                                        "id": "call_1",
                                        "name": "click",
                                        "args": {"x": 32, "y": 32}
                                    },
                                    "thoughtSignature": "sig_abc"
                                }]
                            },
                            "finishReason": "STOP"
                        }],
                        "usageMetadata": {
                            "promptTokenCount": 1200,
                            "candidatesTokenCount": 20,
                            "thoughtsTokenCount": 10,
                            "totalTokenCount": 1230
                        },
                        "modelVersion": "gemini-helium",
                        "responseId": "resp_1",
                        "turnToken": "tt_1"
                    });
                    write_http_response(
                        &mut stream,
                        "200 OK",
                        "application/json",
                        ok.to_string().as_bytes(),
                    )
                    .await;
                }
            }
        });

        let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
        let resp = client
            .plan_next_step(&PlanRequest {
                system_instruction: Some("sys".into()),
                contents: vec![PlanContent::user(vec![
                    PlanPart::text("click square"),
                    PlanPart::image_jpeg(&[0xFF, 0xD8, 0xFF]),
                ])],
                function_declarations: Some(crate::ai::desktop_tool_declarations()),
                ..PlanRequest::default()
            })
            .await
            .unwrap();

        assert_eq!(resp.model, "gemini-helium");
        assert_eq!(resp.turn_token.as_deref(), Some("tt_1"));
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].thought_signature.as_deref(), Some("sig_abc"));
        // Re-serializing model part must echo thoughtSignature verbatim.
        let echoed = resp.parts[0].to_gemini_json();
        assert_eq!(echoed["thoughtSignature"], "sig_abc");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn decide_risk_uses_snake_case_and_validates_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (line, headers, body) = read_http_request(&mut stream).await;
            assert!(line.starts_with("POST /v1beta/decisions "));
            assert!(!headers.to_ascii_lowercase().contains("x-aistudio-account"));
            let req: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(req["model"], "gemini-decision-2");
            assert_eq!(req["input"][1]["type"], "image");
            assert_eq!(req["input"][1]["mime_type"], "image/jpeg");
            assert!(req["input"][1].get("mimeType").is_none());

            let resp = json!({
                "answers": {
                    "is_destructive": { "type": "noul", "noul": 0.94, "confidence": 0.94 },
                    "next_step": {
                        "type": "choice",
                        "choice": "confirm",
                        "probabilities": { "confirm": 0.85, "proceed": 0.15 },
                        "confidence": 0.85
                    },
                    "risk_level": {
                        "type": "score",
                        "score": 2.1,
                        "legend": { "0": "none", "1": "low", "2": "high" },
                        "probabilities": { "0": 0.05, "1": 0.25, "2": 0.70 },
                        "confidence": 0.70
                    }
                },
                "usage": { "total_input_tokens": 200, "total_output_tokens": 0, "total_tokens": 200 }
            });
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                resp.to_string().as_bytes(),
            )
            .await;
        });

        let mut questions = BTreeMap::new();
        questions.insert(
            "is_destructive".into(),
            DecisionQuestion::Noul {
                instructions: "Destructive?".into(),
                true_description: Some("Data loss".into()),
                false_description: Some("Safe".into()),
            },
        );
        let mut choice_map = BTreeMap::new();
        choice_map.insert("confirm".into(), "Ask".into());
        choice_map.insert("proceed".into(), "Run".into());
        questions.insert(
            "next_step".into(),
            DecisionQuestion::Choice {
                instructions: "Next step?".into(),
                criteria: choice_map,
            },
        );
        questions.insert(
            "risk_level".into(),
            DecisionQuestion::Score {
                instructions: "Risk?".into(),
                criteria: vec!["none".into(), "low".into(), "high".into()],
            },
        );

        let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
        let res = client
            .decide_risk(&DecisionRequest {
                model: None,
                input: vec![
                    DecisionInput::text("Delete DB?"),
                    DecisionInput::image_jpeg(&[1, 2, 3]),
                ],
                questions,
            })
            .await
            .unwrap();
        assert_eq!(res.answers.len(), 3);
        assert!(matches!(
            res.answers["is_destructive"],
            DecisionAnswer::Noul { noul, .. } if (noul - 0.94).abs() < 1e-6
        ));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn synthesize_speech_requests_pcm_and_decodes_l16_response() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut pcm_bytes = Vec::new();
        for sample in [10i16, -20, 300] {
            pcm_bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (line, _, body) = read_http_request(&mut stream).await;
            assert!(line.starts_with("POST /v1/audio/speech "));
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["model"], "gemini-3.8-flash-tts");
            assert_eq!(parsed["response_format"], "pcm");
            write_http_response(&mut stream, "200 OK", "audio/l16", &pcm_bytes).await;
        });

        let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
        let audio = client.synthesize_speech("Xin chào Buddy", None).await.unwrap();
        assert_eq!(audio.sample_rate, 24_000);
        assert_eq!(audio.pcm16, vec![10, -20, 300]);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn synthesize_speech_falls_back_to_wav_riff_payload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let wav = make_wav_pcm16(24_000, 1, &[10, -20, 300]);
        let wav_srv = wav.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (line, _, body) = read_http_request(&mut stream).await;
            assert!(line.starts_with("POST /v1/audio/speech "));
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(parsed["response_format"], "pcm");
            write_http_response(&mut stream, "200 OK", "audio/wav", &wav_srv).await;
        });

        let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
        let audio = client.synthesize_speech("Xin chào Buddy", None).await.unwrap();
        assert_eq!(audio.sample_rate, 24_000);
        assert_eq!(audio.pcm16, vec![10, -20, 300]);
        server.await.unwrap();
    }

    #[test]
    fn build_plan_body_includes_thinking_level_when_set() {
        let req = PlanRequest {
            contents: vec![PlanContent::user(vec![PlanPart::text("hi")])],
            thinking_level: Some("LOW".to_string()),
            ..Default::default()
        };
        let body = build_plan_body(&req);
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
    }

    #[test]
    fn encode_wav_pcm16_mono_round_trips_through_parser() {
        let samples = vec![0i16, 1500, -1500, i16::MAX, i16::MIN];
        let wav = encode_wav_pcm16_mono(&samples, 16_000).unwrap();
        let decoded = parse_wav_pcm16(&wav).unwrap();
        assert_eq!(decoded.sample_rate, 16_000);
        assert_eq!(decoded.channels, 1);
        assert_eq!(decoded.pcm16, samples);
    }

    #[tokio::test]
    async fn transcribe_audio_posts_wav_and_handles_empty_silence_candidate() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (line, _, body) = read_http_request(&mut stream).await;
                assert!(line.starts_with("POST /v1beta/models/gemini-transcribe-1:generateContent "));
                let parsed: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(
                    parsed["contents"][0]["parts"][1]["inlineData"]["mimeType"],
                    "audio/wav"
                );
                let resp = if idx == 0 {
                    json!({
                        "candidates": [{
                            "content": { "role": "model", "parts": [{ "text": "Mở Notepad giúp tôi." }] },
                            "finishReason": "STOP"
                        }]
                    })
                } else {
                    json!({
                        "candidates": [{ "finishReason": "STOP", "index": 0 }]
                    })
                };
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    resp.to_string().as_bytes(),
                )
                .await;
            }
        });

        let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
        let text = client
            .transcribe_audio(Some("gemini-transcribe-live-1"), &[100, -100, 200], 16_000)
            .await
            .unwrap();
        assert_eq!(text, "Mở Notepad giúp tôi.");

        let silence = client
            .transcribe_audio(None, &[0, 0, 0], 16_000)
            .await
            .unwrap();
        assert_eq!(silence, "");
        server.await.unwrap();
    }
}
