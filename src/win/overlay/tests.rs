use super::d2d::{opensky_ridge, should_auto_show_reply_sheet};
use super::*;

#[test]
fn overlay_state_defaults_match_buddy_policy() {
    let s = OverlayState::default();
    assert_eq!(s.orch_state, OrchestratorState::Idle);
    assert_eq!(s.control_mode, ControlMode::Smart);
    assert_eq!(s.voice_mode, VoiceMode::PushToTalk);
    assert_eq!(s.safety_preset, SafetyPreset::Personal);
    assert_eq!(s.status_text, "Sẵn sàng");
    assert!(!s.cursor_visible);
    assert!(s.target_mark.is_none());
    assert!(s.target_mark_started.is_none());
    assert!(s.pulse_origin.is_none());
    assert!(!s.live_active);
    assert!(!s.fxsound_warning);
}

#[test]
fn opensky_ridge_is_bounded_and_varies() {
    let mut min_v = f32::MAX;
    let mut max_v = f32::MIN;
    for i in 0..50 {
        let v = opensky_ridge(i as f32 * 0.23, 7.5);
        assert!((0.0..=1.0).contains(&v), "out of range: {v}");
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    assert!(max_v - min_v > 0.25, "ridge too flat: {min_v}..{max_v}");
}

#[test]
fn reply_sheet_auto_opens_for_long_replies_and_errors_only() {
    assert!(!should_auto_show_reply_sheet(OrchestratorState::Idle, "Sẵn sàng"));
    assert!(!should_auto_show_reply_sheet(OrchestratorState::Idle, "Xong"));
    assert!(!should_auto_show_reply_sheet(
        OrchestratorState::Idle,
        "Chế độ: Thông minh"
    ));
    assert!(!should_auto_show_reply_sheet(
        OrchestratorState::Idle,
        "Đã dừng (ui_stop_button)"
    ));
    assert!(!should_auto_show_reply_sheet(
        OrchestratorState::Stopped,
        "Stopped (ui_stop_button)"
    ));
    assert!(!should_auto_show_reply_sheet(
        OrchestratorState::Planning,
        "Searching..."
    ));
    assert!(should_auto_show_reply_sheet(
        OrchestratorState::Idle,
        "AI err: timed out"
    ));
    assert!(should_auto_show_reply_sheet(
        OrchestratorState::Idle,
        "10:30:00 CH - Thứ Năm"
    ));
    assert!(should_auto_show_reply_sheet(
        OrchestratorState::Idle,
        "I checked your browser tab and cleared the search box as requested."
    ));
}

#[test]
fn ui_command_quit_app_and_tray_constants_defined() {
    let cmd = UiCommand::QuitApp;
    assert!(matches!(cmd, UiCommand::QuitApp));
    assert_eq!(TRAY_ICON_ID, 1001);
    assert_eq!(SHEET_COPY, 3006);
}
