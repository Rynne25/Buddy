use super::*;
use crate::types::{ControlMode, VoiceMode};

fn temp_config_path(tag: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!("buddy_cfg_{tag}_{}", Uuid::new_v4()))
        .join("nested")
        .join("config.json")
}

#[test]
fn defaults_match_verified_contract_without_account_pinning() {
    let cfg = BuddyConfig::default();
    assert_eq!(cfg.aistudio_url, "http://127.0.0.1:2048");
    assert_eq!(cfg.model_live, "gemini-3.8-live");
    assert_eq!(cfg.model_transcribe, "gemini-transcribe-live-1");
    assert_eq!(cfg.model_planner, "gemini-3.8-flash");
    assert_eq!(
        cfg.model_planner_fallbacks,
        vec!["gemini-helium", "gemini-4-hydrogen"]
    );
    assert_eq!(cfg.model_decision, "gemini-decision-2");
    assert_eq!(cfg.model_tts, "gemini-3.8-flash-tts");
    assert_eq!(cfg.safety_preset, SafetyPreset::Personal);
    assert_eq!(cfg.control_mode, ControlMode::Smart);
    assert_eq!(cfg.voice_mode, VoiceMode::PushToTalk);

    let json = serde_json::to_string(&cfg).unwrap().to_ascii_lowercase();
    assert!(!json.contains("aistudio-account"));
    assert!(!json.contains("account_pin"));
}

#[test]
fn config_round_trip_and_missing_file_defaults() {
    let path = temp_config_path("roundtrip");
    let missing = load_config_from(&path).unwrap();
    assert_eq!(missing.safety_preset, SafetyPreset::Personal);

    let cfg = BuddyConfig {
        aistudio_url: "http://localhost:2048/".into(),
        api_key_env: Some("BUDDY_TEST_MISSING_ENV_VAR".into()),
        safety_preset: SafetyPreset::Careful,
        control_mode: ControlMode::Guide,
        tts_enabled: false,
        ..BuddyConfig::default()
    };

    save_config_to(&path, &cfg).unwrap();
    let loaded = load_config_from(&path).unwrap();
    assert_eq!(loaded.aistudio_url, "http://localhost:2048");
    assert_eq!(loaded.safety_preset, SafetyPreset::Careful);
    assert_eq!(loaded.control_mode, ControlMode::Guide);
    assert!(!loaded.tts_enabled);
    assert_eq!(loaded.api_key_env.as_deref(), Some("BUDDY_TEST_MISSING_ENV_VAR"));
    assert_eq!(resolve_api_key(&loaded), None);

    let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

#[test]
fn free_preset_resets_to_personal_on_load_and_save() {
    let path = temp_config_path("free_reset");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, r#"{"safety_preset":"free"}"#).unwrap();

    let loaded = load_config_from(&path).unwrap();
    assert_eq!(loaded.safety_preset, SafetyPreset::Personal);

    let active = BuddyConfig {
        safety_preset: SafetyPreset::Free,
        ..BuddyConfig::default()
    };
    save_config_to(&path, &active).unwrap();
    let disk_raw = fs::read_to_string(&path).unwrap();
    assert!(!disk_raw.contains(r#""free""#));
    assert!(disk_raw.contains(r#""personal""#));

    let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
}

#[test]
fn url_validation_allows_loopback_and_https_and_rejects_cleartext_remote() {
    assert_eq!(
        validate_aistudio_url("http://127.0.0.1:2048/").unwrap(),
        "http://127.0.0.1:2048"
    );
    assert_eq!(
        validate_aistudio_url("HTTP://localhost:2048").unwrap(),
        "http://localhost:2048"
    );
    assert_eq!(
        validate_aistudio_url("http://[::1]:2048/").unwrap(),
        "http://[::1]:2048"
    );
    assert_eq!(
        validate_aistudio_url("https://proxy.example.com/api/").unwrap(),
        "https://proxy.example.com/api"
    );

    for bad in [
        "",
        "http://192.168.1.10:2048",
        "http://example.com",
        "http://127.0.0.1.evil.com:2048",
        "http://localhost@evil.com:2048",
        "ftp://127.0.0.1:2048",
        "http://127.0.0.1:0",
        "http://127.0.0.1:99999",
        "http://127.0.0.1:2048?key=secret",
        "http://127.0.0.1:2048#frag",
        "http://127.0.0.1:2048/bad path",
    ] {
        assert!(validate_aistudio_url(bad).is_err(), "expected error for {bad}");
    }
}

#[test]
fn resolve_api_key_reads_env_and_ignores_empty() {
    let var = format!("BUDDY_KEY_{}", Uuid::new_v4().simple());
    let cfg = BuddyConfig {
        api_key_env: Some(var.clone()),
        ..BuddyConfig::default()
    };
    assert_eq!(resolve_api_key(&cfg), None);

    // SAFETY: unique UUID-suffixed env var scoped exclusively to this test.
    unsafe { std::env::set_var(&var, "  test-token-value  ") };
    assert_eq!(resolve_api_key(&cfg).as_deref(), Some("test-token-value"));
    unsafe { std::env::set_var(&var, "   ") };
    assert_eq!(resolve_api_key(&cfg), None);
    unsafe { std::env::remove_var(&var) };
}

#[test]
fn paths_end_with_expected_filenames() {
    let cfg = config_path();
    let audit = audit_log_path();
    assert!(cfg.to_string_lossy().ends_with("config.json"));
    let audit_name = audit.file_name().unwrap().to_string_lossy();
    assert!(audit_name.starts_with("audit-") && audit_name.ends_with(".jsonl"));
}
