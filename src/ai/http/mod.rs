mod codec;
mod decision_codec;
mod decision_types;
mod media;
mod types;
mod wav;

#[cfg(test)]
mod tests;

pub use decision_types::{
    DecisionAnswer, DecisionInput, DecisionQuestion, DecisionRequest, DecisionResponse,
    DecisionUsage,
};
pub use types::{
    PlanContent, PlanPart, PlanRequest, PlanResponse, PlanUsage, ServerStatus, SpeechAudio,
    ToolCallRequest,
};
pub use wav::{encode_wav_pcm16_mono, parse_wav_pcm16};

pub(crate) use codec::normalize_base_url;
pub(crate) use wav::{decode_pcm16_le, parse_rate_param};

use std::time::Duration;

use reqwest::Client;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tracing::warn;

use crate::types::{BuddyConfig, BuddyError, Result};

use codec::{
    build_model_chain, build_plan_body, format_api_error, is_transient_reqwest_error,
    is_transient_status, parse_plan_response, read_error_snippet,
};
use decision_codec::{parse_decision_response, validate_decision_request};


/// Generous default timeout covering cold WAA account rotation spikes (15-45s).
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(60);

const FALLBACK_DECISION_MODEL: &str = "gemini-decision-1";
pub(super) const DEFAULT_TTS_VOICE: &str = "Arlo";
pub(super) const DEFAULT_TTS_SAMPLE_RATE: u32 = 24_000;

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

}
