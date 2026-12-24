use serde_json::json;

use crate::types::{Origin, RiskCategory, SafetyPreset, TaintState, Verdict};

use super::*;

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
