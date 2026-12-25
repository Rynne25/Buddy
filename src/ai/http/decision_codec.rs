use std::collections::BTreeMap;

use serde_json::Value;

use crate::types::{BuddyError, Result};

use super::decision_types::{
    DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse, DecisionUsage,
};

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

