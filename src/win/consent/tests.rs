use std::time::{Duration, Instant};

use crate::types::{ReviewDecision, ReviewRequest, RiskCategory};

use super::*;

#[test]
fn consent_gate_blocks_during_400ms_click_guard() {
    let start = Instant::now();
    let gate = ConsentGate::new(start, false, Duration::from_millis(DEFAULT_TIMEOUT_MS));
    assert!(!gate.can_allow(start));
    assert!(!gate.try_allow(start + Duration::from_millis(399)));
    assert!(gate.try_allow(start + Duration::from_millis(400)));
}

#[test]
fn consent_gate_requires_scroll_to_end_when_flagged() {
    let start = Instant::now();
    let mut gate = ConsentGate::new(start, true, Duration::from_millis(DEFAULT_TIMEOUT_MS));
    let after_guard = start + Duration::from_millis(500);
    assert!(!gate.try_allow(after_guard));
    gate.mark_scrolled_to_end();
    assert!(gate.try_allow(after_guard));
}

#[test]
fn consent_gate_expires_at_24s_timeout() {
    let start = Instant::now();
    let gate = ConsentGate::new(start, false, Duration::from_millis(DEFAULT_TIMEOUT_MS));
    assert!(!gate.is_expired(start + Duration::from_millis(23_999)));
    assert!(gate.is_expired(start + Duration::from_millis(24_000)));
    assert!(!gate.try_allow(start + Duration::from_millis(24_000)));
    assert_eq!(gate.remaining_ms(start + Duration::from_secs(25)), 0);
}

#[test]
fn payload_scroll_threshold_matches_char_and_line_limits() {
    assert!(!payload_requires_scroll("short text", false));
    assert!(payload_requires_scroll("short text", true));
    assert!(payload_requires_scroll(&"a".repeat(281), false));
    assert!(!payload_requires_scroll(&"a".repeat(280), false));
    assert!(payload_requires_scroll("1\n2\n3\n4\n5\n6\n7\n8\n9", false));
    assert!(!payload_requires_scroll("1\n2\n3\n4\n5\n6\n7\n8", false));
}

#[test]
fn format_review_copy_uses_natural_questions_and_escapes_os_facts() {
    let req = ReviewRequest {
        approval_id: "id".into(),
        action_verb: "click".into(),
        target_name: "Place\u{200B} Order".into(),
        front_app: "chrome.exe".into(),
        payload_text: "click Place Order".into(),
        category: RiskCategory::Money,
        reason: "money rule".into(),
        spoken_allowed: false,
        preview_crop: None,
        marker_in_preview: None,
        timeout_ms: DEFAULT_TIMEOUT_MS,
    };
    let copy = format_review_copy(&req);
    assert_eq!(copy.title, "Xác nhận thanh toán hoặc mua hàng?");
    assert_eq!(copy.no_label, "Giữ lại");
    assert_eq!(copy.yes_label, "Cho phép");
    assert!(copy.subtitle.contains("Place⟨U+200B⟩ Order"));
    assert!(copy.hint.contains("Không duyệt bằng giọng nói"));

    let send_req = ReviewRequest {
        category: RiskCategory::SendMessage,
        spoken_allowed: true,
        ..req
    };
    let send_copy = format_review_copy(&send_req);
    assert_eq!(send_copy.title, "Xác nhận gửi hoặc đăng nội dung này?");
    assert_eq!(send_copy.no_label, "Không gửi");
    assert!(send_copy.hint.contains("Nói \"Cho phép\""));
}

#[test]
fn consecutive_modals_on_same_thread_do_not_leak_wm_quit() {
    use std::sync::{Arc, Mutex};
    let req1 = ReviewRequest {
        approval_id: "id-1".into(),
        action_verb: "click".into(),
        target_name: "Send".into(),
        front_app: "outlook.exe".into(),
        payload_text: "click Send".into(),
        category: RiskCategory::SendMessage,
        reason: "test".into(),
        spoken_allowed: true,
        preview_crop: None,
        marker_in_preview: None,
        timeout_ms: 2_000,
    };
    let req2 = ReviewRequest {
        approval_id: "id-2".into(),
        ..req1.clone()
    };

    let slot1 = Arc::new(Mutex::new(None));
    let s1 = Arc::clone(&slot1);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(120));
        if let Ok(mut g) = s1.lock() {
            *g = Some(ReviewDecision::Deny("first_cancelled".into()));
        }
    });
    let first = show_consent_modal_with_external(&req1, Some(slot1));
    assert_eq!(first, ReviewDecision::Deny("first_cancelled".into()));

    // Second modal on the exact same OS thread must actually run for >450ms and accept spoken Allow
    // instead of immediately popping a stale WM_QUIT and returning Deny("timeout").
    let slot2 = Arc::new(Mutex::new(None));
    let s2 = Arc::clone(&slot2);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(550));
        if let Ok(mut g) = s2.lock() {
            *g = Some(ReviewDecision::Allow);
        }
    });
    let started = Instant::now();
    let second = show_consent_modal_with_external(&req2, Some(slot2));
    assert_eq!(second, ReviewDecision::Allow);
    assert!(started.elapsed() >= Duration::from_millis(450));
}
