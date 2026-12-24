mod redact;

#[cfg(test)]
mod tests;

pub use redact::redact_secrets;

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{
    BuddyError, Origin, Result, RiskCategory, SafetyPreset, TaintState, Verdict, sha256_hex,
};

use redact::{redact_json, redact_verdict, truncate_chars};

const GENESIS_HASH: &str = "genesis";
pub(super) const MAX_SUMMARY_CHARS: usize = 500;
pub(super) const MAX_PAYLOAD_STRING_CHARS: usize = 2000;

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
