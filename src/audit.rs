use crate::types::{
    sha256_hex, BuddyError, Origin, Result, RiskCategory, SafetyPreset, TaintState, Verdict,
};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const GENESIS_HASH: &str = "genesis";
const MAX_SUMMARY_CHARS: usize = 500;
const MAX_PAYLOAD_STRING_CHARS: usize = 2000;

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

fn truncate_chars(s: &str, max_chars: usize) -> String {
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

fn redact_json(val: &Value) -> Value {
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

fn redact_verdict(verdict: &Verdict) -> Verdict {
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

/// Append-only audit log entry linked into a SHA-256 hash chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: u64,
    pub ts: String,
    pub prev_sha256: String,
    pub entry_sha256: String,
    pub event: String,
    pub origin: Origin,
    pub taint: TaintState,
    pub preset: SafetyPreset,
    pub verdict: Verdict,
    pub summary: String,
    pub redacted_payload: Value,
}

#[derive(Serialize)]
struct CanonicalPayload<'a> {
    seq: u64,
    ts: &'a str,
    prev_sha256: &'a str,
    event: &'a str,
    origin: Origin,
    taint: TaintState,
    preset: SafetyPreset,
    verdict: &'a Verdict,
    summary: &'a str,
    redacted_payload: &'a Value,
}

fn compute_entry_hash(entry: &AuditEntry) -> Result<String> {
    let canonical = CanonicalPayload {
        seq: entry.seq,
        ts: &entry.ts,
        prev_sha256: &entry.prev_sha256,
        event: &entry.event,
        origin: entry.origin,
        taint: entry.taint,
        preset: entry.preset,
        verdict: &entry.verdict,
        summary: &entry.summary,
        redacted_payload: &entry.redacted_payload,
    };
    let json = serde_json::to_string(&canonical)
        .map_err(|e| BuddyError::Input(format!("failed to serialize audit entry: {e}")))?;
    let mut material = String::with_capacity(entry.prev_sha256.len() + 1 + json.len());
    material.push_str(&entry.prev_sha256);
    material.push('\n');
    material.push_str(&json);
    Ok(sha256_hex(material.as_bytes()))
}

struct AuditInner {
    file: File,
    next_seq: u64,
    prev_sha256: String,
}

/// Thread-safe append-only JSONL audit writer with mandatory secret redaction before hashing.
pub struct AuditLog {
    path: PathBuf,
    inner: Mutex<AuditInner>,
}

impl AuditLog {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let (next_seq, prev_sha256) = if path.exists() {
            read_chain_tail(&path)?
        } else {
            (1, GENESIS_HASH.to_string())
        };

        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            inner: Mutex::new(AuditInner {
                file,
                next_seq,
                prev_sha256,
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[allow(clippy::too_many_arguments)]
    pub fn append(
        &self,
        event: &str,
        origin: Origin,
        taint: TaintState,
        preset: SafetyPreset,
        verdict: &Verdict,
        summary: &str,
        payload: &Value,
    ) -> Result<AuditEntry> {
        let redacted_summary = truncate_chars(&redact_secrets(summary), MAX_SUMMARY_CHARS);
        let redacted_payload = redact_json(payload);
        let redacted_verdict = redact_verdict(verdict);
        let should_sync = !matches!(redacted_verdict, Verdict::Allow)
            || matches!(event, "stop" | "emergency_stop" | "preset_change" | "blackout");

        let mut guard = self
            .inner
            .lock()
            .map_err(|_| BuddyError::Input("audit mutex poisoned".to_string()))?;

        let mut entry = AuditEntry {
            seq: guard.next_seq,
            ts: Utc::now().to_rfc3339(),
            prev_sha256: guard.prev_sha256.clone(),
            entry_sha256: String::new(),
            event: event.to_string(),
            origin,
            taint,
            preset,
            verdict: redacted_verdict,
            summary: redacted_summary,
            redacted_payload,
        };
        entry.entry_sha256 = compute_entry_hash(&entry)?;

        let mut line = serde_json::to_string(&entry)
            .map_err(|e| BuddyError::Input(format!("failed to encode audit line: {e}")))?;
        line.push('\n');
        guard.file.write_all(line.as_bytes())?;
        guard.file.flush()?;
        if should_sync {
            guard.file.sync_data()?;
        }

        guard.next_seq += 1;
        guard.prev_sha256 = entry.entry_sha256.clone();
        Ok(entry)
    }
}

fn read_chain_tail(path: &Path) -> Result<(u64, String)> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut last_valid: Option<(u64, String)> = None;
    let mut lines: Vec<String> = Vec::new();
    for line in reader.lines() {
        let l = line?;
        if !l.trim().is_empty() {
            lines.push(l);
        }
    }
    if lines.is_empty() {
        return Ok((1, GENESIS_HASH.to_string()));
    }
    for (idx, l) in lines.iter().enumerate() {
        match serde_json::from_str::<AuditEntry>(l) {
            Ok(entry) => last_valid = Some((entry.seq + 1, entry.entry_sha256)),
            Err(e) if idx + 1 == lines.len() => {
                // Recover past a single crash-truncated trailing line while flagging it in stderr/tracing.
                tracing::warn!(error = %e, "recovering audit log past truncated final line");
                if let Some(prev) = last_valid {
                    return Ok(prev);
                }
                return Ok((1, GENESIS_HASH.to_string()));
            }
            Err(e) => {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::HardDeny,
                    reason: format!("audit log corrupted before tail: {e}"),
                });
            }
        }
    }
    Ok(last_valid.unwrap_or((1, GENESIS_HASH.to_string())))
}

/// Verifies the full SHA-256 hash chain in an append-only JSONL audit file.
/// Returns the verified entry count or an error naming the exact corrupted `seq`.
pub fn verify_chain(path: &Path) -> Result<usize> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut expected_seq = 1u64;
    let mut expected_prev = GENESIS_HASH.to_string();
    let mut count = 0usize;

    for line_res in reader.lines() {
        let line = line_res?;
        if line.trim().is_empty() {
            continue;
        }
        let entry: AuditEntry =
            serde_json::from_str(&line).map_err(|e| BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: format!("audit chain corrupted at seq {expected_seq}: invalid JSON ({e})"),
            })?;
        if entry.seq != expected_seq {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: format!(
                    "audit chain corrupted at seq {expected_seq}: found seq {}",
                    entry.seq
                ),
            });
        }
        if entry.prev_sha256 != expected_prev {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: format!(
                    "audit chain corrupted at seq {}: prev_sha256 mismatch",
                    entry.seq
                ),
            });
        }
        let recomputed = compute_entry_hash(&entry)?;
        if entry.entry_sha256 != recomputed {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: format!(
                    "audit chain corrupted at seq {}: entry_sha256 mismatch",
                    entry.seq
                ),
            });
        }
        expected_prev = entry.entry_sha256;
        expected_seq += 1;
        count += 1;
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redact_secrets_handles_keys_tokens_vi_en_and_luhn_cards() {
        let raw = concat!(
            "google=AIzaSyDummyKey123456789012345678901234 ",
            "openai=sk-1234567890abcdefghijklmnop ",
            "auth=Bearer tok_abc.def_123 ",
            "jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U ",
            "mat khau=MySuperSecret! ",
            "mật khẩu: TopSecret2 ",
            "password=hunter2 api_key=abc12345 token=tok999 ",
            "card=4111 1111 1111 1111 ",
            "not_card=4111 1111 1111 1112"
        );
        let redacted = redact_secrets(raw);
        assert!(!redacted.contains("AIzaSyDummyKey"));
        assert!(!redacted.contains("sk-1234567890"));
        assert!(!redacted.contains("tok_abc.def_123"));
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!redacted.contains("MySuperSecret!"));
        assert!(!redacted.contains("TopSecret2"));
        assert!(!redacted.contains("hunter2"));
        assert!(!redacted.contains("abc12345"));
        assert!(!redacted.contains("tok999"));
        assert!(!redacted.contains("4111 1111 1111 1111"));
        assert!(redacted.contains("[REDACTED:card]"));
        assert!(redacted.contains("4111 1111 1111 1112"));
    }

    #[test]
    fn audit_log_chain_redacts_before_hashing_and_detects_tamper() {
        let dir = std::env::temp_dir().join(format!("buddy_audit_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("audit.jsonl");
        let log = AuditLog::open(&path).unwrap();

        log.append(
            "decision",
            Origin::Model,
            TaintState::Clean,
            SafetyPreset::Personal,
            &Verdict::Allow,
            "typed sk-1234567890abcdefghijklmnop",
            &json!({ "note": "mat khau=secret123", "password": "plain" }),
        )
        .unwrap();
        log.append(
            "decision",
            Origin::Owner,
            TaintState::Tainted,
            SafetyPreset::Careful,
            &Verdict::Deny {
                reason: "blocked AIzaSyDummyKey123456789012345678901234".to_string(),
                category: RiskCategory::Credentials,
            },
            "denied",
            &json!({ "card": "4111-1111-1111-1111" }),
        )
        .unwrap();
        drop(log);

        let contents = fs::read_to_string(&path).unwrap();
        assert!(!contents.contains("sk-1234567890"));
        assert!(!contents.contains("secret123"));
        assert!(!contents.contains("plain"));
        assert!(!contents.contains("AIzaSyDummyKey"));
        assert!(!contents.contains("4111-1111-1111-1111"));
        assert_eq!(verify_chain(&path).unwrap(), 2);

        // Tamper line 2 summary and confirm exact seq=2 is reported
        let mut lines: Vec<String> = contents.lines().map(|l| l.to_string()).collect();
        lines[1] = lines[1].replace("\"denied\"", "\"allowed\"");
        fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

        let err = verify_chain(&path).unwrap_err().to_string();
        assert!(err.contains("seq 2"), "unexpected error: {err}");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_log_resumes_chain_across_reopen() {
        let dir = std::env::temp_dir().join(format!("buddy_audit_reopen_{}", uuid::Uuid::new_v4()));
        let path = dir.join("audit.jsonl");
        {
            let log = AuditLog::open(&path).unwrap();
            log.append(
                "start",
                Origin::Owner,
                TaintState::Clean,
                SafetyPreset::Personal,
                &Verdict::Allow,
                "boot",
                &json!({ "ok": true }),
            )
            .unwrap();
        }
        {
            let log = AuditLog::open(&path).unwrap();
            let entry = log
                .append(
                    "stop",
                    Origin::Owner,
                    TaintState::Clean,
                    SafetyPreset::Personal,
                    &Verdict::Allow,
                    "shutdown",
                    &json!({ "ok": true }),
                )
                .unwrap();
            assert_eq!(entry.seq, 2);
        }
        assert_eq!(verify_chain(&path).unwrap(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
