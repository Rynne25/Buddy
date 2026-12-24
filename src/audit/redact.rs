use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::types::Verdict;

use super::{MAX_PAYLOAD_STRING_CHARS, MAX_SUMMARY_CHARS};


static RE_GOOGLE_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"AIza[0-9A-Za-z\-_]{30,}").expect("google key regex"));
static RE_SK_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bsk-[0-9A-Za-z\-_]{20,}").expect("sk key regex"));
static RE_GH_TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:gh[pousr]_[0-9A-Za-z]{20,}|github_pat_[0-9A-Za-z_]{20,})")
        .expect("github token regex")
});
static RE_SLACK_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bxox[baprs]-[0-9A-Za-z\-]{10,}").expect("slack token regex"));
static RE_BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(bearer\s+)[A-Za-z0-9\-._~+/]+=*").expect("bearer regex"));
static RE_QUERY_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)([?&](?:key|api_key|token|access_token|secret|password|sig)=)[^&\s"'<>]+"#)
        .expect("query secret regex")
});
static RE_JWT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}")
        .expect("jwt regex")
});
static RE_KV_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)((?:password|passwd|pwd|secret|api[_-]?key|access[_-]?token|refresh[_-]?token|private[_-]?key|cookie|set-cookie|token|m[aậ]t[\s_]?kh[aẩ]u)["']?\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s"',;}]+)"#,
    )
    .expect("kv secret regex")
});
static RE_CARD_CANDIDATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^0-9])([0-9][0-9 \-]{11,22}[0-9])(?:$|[^0-9])").expect("card regex"));

fn is_luhn_valid(digits: &str) -> bool {
    if !(13..=19).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for b in digits.bytes().rev() {
        let mut d = u32::from(b - b'0');
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn redact_cards(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    for caps in RE_CARD_CANDIDATE.captures_iter(input) {
        let m = caps.get(1).expect("card capture group 1");
        let raw = m.as_str();
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if is_luhn_valid(&digits) {
            out.push_str(&input[last..m.start()]);
            out.push_str("[REDACTED:card]");
            last = m.end();
        }
    }
    if last == 0 {
        return input.to_string();
    }
    out.push_str(&input[last..]);
    out
}

/// Redacts API keys, Bearer headers, JWTs, VI/EN password/token/secret pairs, and Luhn-valid card PANs.
pub fn redact_secrets(input: &str) -> String {
    let s = RE_GOOGLE_KEY.replace_all(input, "[REDACTED:api_key]");
    let s = RE_SK_KEY.replace_all(&s, "[REDACTED:api_key]");
    let s = RE_GH_TOKEN.replace_all(&s, "[REDACTED:github_token]");
    let s = RE_SLACK_TOKEN.replace_all(&s, "[REDACTED:slack_token]");
    let s = RE_BEARER.replace_all(&s, "${1}[REDACTED:bearer]");
    let s = RE_QUERY_SECRET.replace_all(&s, "${1}[REDACTED]");
    let s = RE_JWT.replace_all(&s, "[REDACTED:jwt]");
    let s = RE_KV_SECRET.replace_all(&s, "${1}[REDACTED]");
    redact_cards(&s)
}

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("...");
    out
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password"
            | "passwd"
            | "pwd"
            | "secret"
            | "api_key"
            | "api-key"
            | "apikey"
            | "x-goog-api-key"
            | "private_key"
            | "private-key"
            | "cookie"
            | "set-cookie"
            | "token"
            | "access_token"
            | "refresh_token"
            | "authorization"
            | "mat_khau"
            | "matkhau"
    ) || lower.contains("password")
        || lower.contains("secret")
        || lower.contains("api-key")
        || lower.contains("api_key")
        || lower.contains("private_key")
        || lower.contains("mật khẩu")
}

fn looks_like_blob(s: &str) -> bool {
    s.len() > MAX_PAYLOAD_STRING_CHARS
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
}

pub(super) fn redact_json(val: &Value) -> Value {
    match val {
        Value::String(s) => {
            if looks_like_blob(s) {
                Value::String(format!("[OMITTED:blob len={}]", s.len()))
            } else {
                Value::String(truncate_chars(&redact_secrets(s), MAX_PAYLOAD_STRING_CHARS))
            }
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_json).collect()),
        Value::Object(map) => {
            let mut clean = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let next_v = if is_secret_key(k) {
                    Value::String("[REDACTED]".to_string())
                } else {
                    redact_json(v)
                };
                clean.insert(k.clone(), next_v);
            }
            Value::Object(clean)
        }
        other => other.clone(),
    }
}

pub(super) fn redact_verdict(verdict: &Verdict) -> Verdict {
    match verdict {
        Verdict::Allow => Verdict::Allow,
        Verdict::Ask {
            reason,
            category,
            spoken_allowed,
        } => Verdict::Ask {
            reason: truncate_chars(&redact_secrets(reason), MAX_SUMMARY_CHARS),
            category: *category,
            spoken_allowed: *spoken_allowed,
        },
        Verdict::Deny { reason, category } => Verdict::Deny {
            reason: truncate_chars(&redact_secrets(reason), MAX_SUMMARY_CHARS),
            category: *category,
        },
    }
}
