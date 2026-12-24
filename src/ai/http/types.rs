use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

    pub(super) fn to_gemini_json(&self) -> Value {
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

    pub(super) fn from_gemini_json(part: &Value) -> Option<Self> {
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

    pub(super) fn to_json(&self) -> Value {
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
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Noul { .. } => "noul",
            Self::Choice { .. } => "choice",
            Self::Score { .. } => "score",
        }
    }

    pub(super) fn to_json(&self) -> Value {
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

