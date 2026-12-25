use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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

