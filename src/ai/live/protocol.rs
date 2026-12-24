use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};

use crate::ai::http::{ToolCallRequest, decode_pcm16_le, parse_rate_param};
use crate::types::{BuddyError, Result};

use super::{DEFAULT_LIVE_AUDIO_RATE, LiveConfig, LiveEvent, LiveMode, MAX_CLIENT_FRAME_BYTES};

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

pub(super) fn build_video_frame_json(jpeg_bytes: &[u8]) -> Value {
    json!({
        "realtimeInput": {
            "video": {
                "mimeType": "image/jpeg",
                "data": BASE64.encode(jpeg_bytes)
            }
        }
    })
}

pub(super) fn build_tool_response_json(id: &str, name: &str, response: Value) -> Value {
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

pub(super) fn serialize_checked(value: &Value) -> Result<String> {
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

pub(super) fn is_retryable_live_error(err: &BuddyError) -> bool {
    let msg = err.to_string();
    msg.contains("timed out")
        || msg.contains("closed (1011)")
        || msg.contains("502")
        || msg.contains("503")
        || msg.contains("504")
        || msg.contains("connect failed")
}

