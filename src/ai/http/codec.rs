use std::collections::BTreeMap;

use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::types::{BuddyError, Result};

use super::types::{
    DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse, DecisionUsage, PlanPart,
    PlanRequest, PlanResponse, PlanUsage, ToolCallRequest,
};

pub(super) fn build_transcribe_chain(model_override: Option<&str>) -> Vec<String> {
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


pub(crate) fn normalize_base_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(BuddyError::Config(format!(
            "aistudio_url must start with http:// or https:// (got '{raw}')"
        )));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn build_model_chain(primary: &str, fallbacks: &[String]) -> Vec<String> {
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

pub(super) fn build_plan_body(req: &PlanRequest) -> Value {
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

pub(super) fn parse_plan_response(requested_model: &str, payload: &Value) -> Result<PlanResponse> {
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

pub(super) fn validate_decision_request(req: &DecisionRequest) -> Result<()> {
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

pub(super) fn parse_decision_response(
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

pub(super) fn is_transient_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

pub(super) fn is_transient_reqwest_error(err: &reqwest::Error) -> bool {
    err.is_timeout() || err.is_connect() || err.is_request()
}

pub(super) async fn read_error_snippet(resp: reqwest::Response) -> String {
    let text = resp.text().await.unwrap_or_default();
    format_api_error(&text)
}

pub(super) fn format_api_error(raw: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(raw)
        && let Some(err) = val.get("error")
    {
        let code = err.get("code").and_then(Value::as_str).unwrap_or("error");
        let msg = err.get("message").and_then(Value::as_str).unwrap_or("");
        return truncate_str(&format!("{code}: {msg}"), 300);
    }
    truncate_str(raw.trim(), 300)
}

pub(super) fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

