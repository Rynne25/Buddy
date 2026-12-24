use crate::ai::http::{PlanContent, PlanPart};
use crate::types::{DesktopAction, RectPx};

use super::helpers::{action_target_rect, prune_old_plan_screenshots, resolve_action_to_screen};
use super::ptt::{pick_ptt_transcript, should_transcribe_ptt};
use super::risk_filter::should_skip_decider;
use super::*;

#[test]
fn answered_call_ring_deduplicates_and_evicts_oldest() {
    let mut ring = AnsweredCallRing::default();
    for i in 0..ANSWERED_CALLS_CAP {
        ring.insert(format!("id-{i}"));
    }
    assert!(ring.contains("id-0"));
    assert!(ring.contains("id-63"));
    ring.insert("id-64");
    assert!(!ring.contains("id-0"));
    assert!(ring.contains("id-64"));
}

#[test]
fn stt_transcribe_gate_and_transcript_preference() {
    assert!(!should_transcribe_ptt(0, false));
    assert!(!should_transcribe_ptt(0, true));
    assert!(!should_transcribe_ptt(6, false));
    assert!(should_transcribe_ptt(6, true));
    assert!(should_transcribe_ptt(12, false));
    assert!(should_transcribe_ptt(12, true));

    assert_eq!(
        pick_ptt_transcript("Mở Notepad".to_string(), "Mở".to_string()),
        "Mở Notepad"
    );
    assert_eq!(
        pick_ptt_transcript("   ".to_string(), "Mở".to_string()),
        "Mở"
    );
}

#[test]
fn prune_old_plan_screenshots_keeps_only_latest_two() {
    let mut contents = vec![
        PlanContent::user(vec![
            PlanPart::text("goal"),
            PlanPart::image_jpeg(&[1, 2, 3]),
        ]),
        PlanContent::model(vec![]),
        PlanContent::user(vec![PlanPart::image_jpeg(&[4, 5, 6])]),
        PlanContent::model(vec![]),
        PlanContent::user(vec![PlanPart::image_jpeg(&[7, 8, 9])]),
    ];
    prune_old_plan_screenshots(&mut contents, 2);
    let images_left: Vec<bool> = contents
        .iter()
        .filter(|c| c.role == "user")
        .map(|c| {
            c.parts.iter().any(|p| {
                matches!(
                    p,
                    PlanPart::InlineData { mime_type, .. } if mime_type.starts_with("image/")
                )
            })
        })
        .collect();
    assert_eq!(images_left, vec![false, true, true]);
}

#[test]
fn should_skip_decider_covers_routine_browser_actions_only() {
    let clear = DesktopAction::Click {
        x: 10,
        y: 10,
        button: crate::types::MouseButton::Left,
        target_name: Some("Xóa".to_string()),
    };
    assert!(should_skip_decider(&clear, "chrome.exe"));
    assert!(!should_skip_decider(&clear, "explorer.exe"));
    let clear_search = DesktopAction::Click {
        x: 10,
        y: 10,
        button: crate::types::MouseButton::Left,
        target_name: Some("Xóa chữ tìm kiếm".to_string()),
    };
    assert!(should_skip_decider(&clear_search, "msedge.exe"));
    let nav_search = DesktopAction::Click {
        x: 10,
        y: 10,
        button: crate::types::MouseButton::Left,
        target_name: Some("Tìm kiếm".to_string()),
    };
    assert!(should_skip_decider(&nav_search, "chrome.exe"));
    let typed = DesktopAction::Type {
        text: "blackpink".to_string(),
    };
    assert!(should_skip_decider(&typed, "chrome.exe"));
    assert!(!should_skip_decider(&typed, "powershell.exe"));
    assert!(!should_skip_decider(&typed, "discord.exe"));
    let ctrl_a = DesktopAction::KeyPress {
        keys: vec!["ctrl".to_string(), "a".to_string()],
    };
    assert!(should_skip_decider(&ctrl_a, "chrome.exe"));
    assert!(!should_skip_decider(&ctrl_a, "powershell.exe"));
    let ctrl_bs = DesktopAction::KeyPress {
        keys: vec!["ctrl".to_string(), "backspace".to_string()],
    };
    assert!(should_skip_decider(&ctrl_bs, "chrome.exe"));
    let shift_del = DesktopAction::KeyPress {
        keys: vec!["shift".to_string(), "delete".to_string()],
    };
    assert!(!should_skip_decider(&shift_del, "chrome.exe"));
    let benign_app = DesktopAction::OpenApp {
        name: "notepad".to_string(),
    };
    assert!(should_skip_decider(&benign_app, "explorer.exe"));
    let shell_app = DesktopAction::OpenApp {
        name: "powershell".to_string(),
    };
    assert!(!should_skip_decider(&shell_app, "explorer.exe"));
    let open_url = DesktopAction::OpenUrl {
        url: "https://youtube.com".to_string(),
    };
    assert!(should_skip_decider(&open_url, "chrome.exe"));
    let risky_url = DesktopAction::OpenUrl {
        url: "https://account.bank.com/delete-account".to_string(),
    };
    assert!(!should_skip_decider(&risky_url, "chrome.exe"));
    let ctrl_del = DesktopAction::KeyPress {
        keys: vec!["ctrl".to_string(), "delete".to_string()],
    };
    assert!(should_skip_decider(&ctrl_del, "chrome.exe"));
    assert!(!should_skip_decider(&ctrl_del, "explorer.exe"));
    let submit_search = DesktopAction::Click {
        x: 10,
        y: 10,
        button: crate::types::MouseButton::Left,
        target_name: Some("Gửi tìm kiếm".to_string()),
    };
    assert!(should_skip_decider(&submit_search, "chrome.exe"));
    assert!(!should_skip_decider(&submit_search, "outlook.exe"));
}

#[test]
fn resolve_action_to_screen_handles_sentinel_and_scaling() {
    let rect = RectPx {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };
    let bare_click = DesktopAction::Click {
        x: crate::fast_path::CURSOR_COORD_SENTINEL,
        y: crate::fast_path::CURSOR_COORD_SENTINEL,
        button: crate::types::MouseButton::Left,
        target_name: None,
    };
    assert!(action_target_rect(&bare_click).is_none());

    let mapped_cursor = resolve_action_to_screen(&bare_click, rect, Some((840, 420)));
    assert_eq!(
        mapped_cursor,
        DesktopAction::Click {
            x: 840,
            y: 420,
            button: crate::types::MouseButton::Left,
            target_name: None,
        }
    );

    let mapped_center = resolve_action_to_screen(&bare_click, rect, None);
    assert_eq!(
        mapped_center,
        DesktopAction::Click {
            x: 960,
            y: 540,
            button: crate::types::MouseButton::Left,
            target_name: None,
        }
    );

    let norm_click = DesktopAction::Click {
        x: 500,
        y: 250,
        button: crate::types::MouseButton::Left,
        target_name: Some("Search".to_string()),
    };
    assert_eq!(
        resolve_action_to_screen(&norm_click, rect, Some((10, 10))),
        DesktopAction::Click {
            x: 960,
            y: 270,
            button: crate::types::MouseButton::Left,
            target_name: Some("Search".to_string()),
        }
    );
}
