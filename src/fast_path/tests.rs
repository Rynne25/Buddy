use std::time::{Duration, Instant};

use crate::types::{ControlMode, DesktopAction, MouseButton, PsCmdlet};

use super::commands::key_cmd;
use super::*;

fn p(input: &str) -> Option<FastCommand> {
    let mut ctx = FastPathContext::default();
    parse(input, &mut ctx)
}

#[test]
fn opens_apps_bilingual_accented_and_folded() {
    for (utterance, expected) in [
        ("mở máy tính", "calculator"),
        ("mo may tinh", "calculator"),
        ("open calculator", "calculator"),
        ("Buddy ơi làm ơn mở trình duyệt nhé!", "chrome"),
        ("open browser", "chrome"),
        ("mở edge", "edge"),
        ("open notepad", "notepad"),
        ("mở thư mục", "explorer"),
        ("open files", "explorer"),
        ("mở cài đặt", "settings"),
        ("mo cai dat", "settings"),
        ("open settings", "settings"),
        ("mở terminal", "terminal"),
        ("open powershell", "powershell"),
        ("mở quản lý tác vụ", "task_manager"),
        ("open task manager", "task_manager"),
        ("mở paint", "paint"),
    ] {
        assert_eq!(
            p(utterance),
            Some(FastCommand::Action(DesktopAction::OpenApp {
                name: expected.to_string()
            })),
            "utterance: {utterance}"
        );
    }
    assert_eq!(p("mở ứng dụng lạ hoắc"), None);
}

#[test]
fn scroll_commands_and_15s_followup_expiry() {
    let mut ctx = FastPathContext::default();
    let t0 = Instant::now();

    // Bare follow-ups do nothing without prior scroll context.
    assert_eq!(parse_at("more", &mut ctx, t0), None);
    assert_eq!(parse_at("lên", &mut ctx, t0), None);
    assert_eq!(parse_at("xuống", &mut ctx, t0), None);

    assert_eq!(
        parse_at("cuộn xuống", &mut ctx, t0),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: 0,
            dy: -600,
        }))
    );
    // Within 15s window, bare follow-ups work.
    assert_eq!(
        parse_at("tiếp", &mut ctx, t0 + Duration::from_secs(10)),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: 0,
            dy: -200,
        }))
    );
    assert_eq!(
        parse_at("lên", &mut ctx, t0 + Duration::from_secs(20)),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: 0,
            dy: 200,
        }))
    );
    // After > 15s from last scroll, follow-ups expire.
    let expired = t0 + Duration::from_secs(36);
    assert_eq!(parse_at("again", &mut ctx, expired), None);
    assert_eq!(parse_at("xuống", &mut ctx, expired), None);
    assert_eq!(parse_at("more", &mut ctx, expired), None);

    // Explicit notch count and pixel count + horizontal scroll.
    assert_eq!(
        parse_at("scroll down 3", &mut ctx, expired),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: 0,
            dy: -360,
        }))
    );
    assert_eq!(
        parse_at("scroll up 450", &mut ctx, expired),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: 0,
            dy: 450,
        }))
    );
    assert_eq!(
        parse_at("scroll right", &mut ctx, expired),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: 600,
            dy: 0,
        }))
    );
    assert_eq!(
        parse_at("scroll left", &mut ctx, expired),
        Some(FastCommand::Action(DesktopAction::Scroll {
            x: None,
            y: None,
            dx: -600,
            dy: 0,
        }))
    );
}

#[test]
fn clicks_type_shortcuts_and_navigation_work() {
    assert_eq!(
        p("bấm"),
        Some(FastCommand::Action(DesktopAction::Click {
            x: CURSOR_COORD_SENTINEL,
            y: CURSOR_COORD_SENTINEL,
            button: MouseButton::Left,
            target_name: None,
        }))
    );
    assert_eq!(
        p("double click"),
        Some(FastCommand::Action(DesktopAction::DoubleClick {
            x: CURSOR_COORD_SENTINEL,
            y: CURSOR_COORD_SENTINEL,
            target_name: None,
        }))
    );
    assert_eq!(
        p("bấm đúp"),
        Some(FastCommand::Action(DesktopAction::DoubleClick {
            x: CURSOR_COORD_SENTINEL,
            y: CURSOR_COORD_SENTINEL,
            target_name: None,
        }))
    );
    assert_eq!(
        p("chuột phải"),
        Some(FastCommand::Action(DesktopAction::Click {
            x: CURSOR_COORD_SENTINEL,
            y: CURSOR_COORD_SENTINEL,
            button: MouseButton::Right,
            target_name: None,
        }))
    );
    assert_eq!(
        p("gõ Xin Chào Buddy"),
        Some(FastCommand::Action(DesktopAction::Type {
            text: "Xin Chào Buddy".to_string()
        }))
    );
    assert_eq!(
        p("nhập hello"),
        Some(FastCommand::Action(DesktopAction::Type {
            text: "hello".to_string()
        }))
    );
    assert_eq!(
        p("type please"),
        Some(FastCommand::Action(DesktopAction::Type {
            text: "please".to_string()
        }))
    );
    assert_eq!(p("go back"), Some(key_cmd(&["alt", "left"])));
    assert_eq!(p("chọn tất cả"), Some(key_cmd(&["ctrl", "a"])));
    assert_eq!(p("ctrl+a"), Some(key_cmd(&["ctrl", "a"])));
    assert_eq!(p("sao chép"), Some(key_cmd(&["ctrl", "c"])));
    assert_eq!(p("dán"), Some(key_cmd(&["ctrl", "v"])));
    assert_eq!(p("cắt"), Some(key_cmd(&["ctrl", "x"])));
    assert_eq!(p("hoàn tác"), Some(key_cmd(&["ctrl", "z"])));
    assert_eq!(p("làm lại"), Some(key_cmd(&["ctrl", "y"])));
    assert_eq!(p("lưu"), Some(key_cmd(&["ctrl", "s"])));
    assert_eq!(p("chuyển cửa sổ"), Some(key_cmd(&["alt", "tab"])));
    assert_eq!(p("đổi cửa sổ"), Some(key_cmd(&["alt", "tab"])));
    assert_eq!(p("esc"), Some(key_cmd(&["escape"])));
    assert_eq!(p("press ctrl+shift+t"), Some(key_cmd(&["ctrl", "shift", "t"])));
    assert_eq!(p("tab 3"), Some(key_cmd(&["ctrl", "3"])));
}

#[test]
fn system_overlay_and_vietnamese_folding_safety() {
    assert_eq!(p("dừng"), Some(FastCommand::Action(DesktopAction::Stop)));
    assert_eq!(p("dung"), Some(FastCommand::Action(DesktopAction::Stop)));
    assert_eq!(p("hủy"), Some(FastCommand::Action(DesktopAction::Stop)));
    assert_eq!(p("stop"), Some(FastCommand::Action(DesktopAction::Stop)));
    // "đúng" means "correct", NOT "dừng" (stop).
    assert_eq!(p("đúng"), None);
    assert_eq!(
        p("chụp màn hình"),
        Some(FastCommand::Action(DesktopAction::Screenshot))
    );
    assert_eq!(p("tạm dừng"), Some(FastCommand::Pause));
    assert_eq!(p("tiếp tục"), Some(FastCommand::Resume));
    assert_eq!(
        p("xin chào"),
        Some(FastCommand::Reply(
            "Chào bạn! Tôi là Buddy, sẵn sàng hỗ trợ bạn trên máy tính.".to_string()
        ))
    );
    assert_eq!(
        p("hey"),
        Some(FastCommand::Reply(
            "Chào bạn! Tôi là Buddy, sẵn sàng hỗ trợ bạn trên máy tính.".to_string()
        ))
    );
    assert_eq!(
        p("cảm ơn buddy"),
        Some(FastCommand::Reply(
            "Không có chi! Cần gì bạn cứ gọi tôi nhé.".to_string()
        ))
    );
    assert_eq!(
        p("mấy giờ rồi?"),
        Some(FastCommand::Action(DesktopAction::RunPsCmdlet {
            cmd: PsCmdlet::GetDate,
        }))
    );
    assert_eq!(
        p("what time is it"),
        Some(FastCommand::Action(DesktopAction::RunPsCmdlet {
            cmd: PsCmdlet::GetDate,
        }))
    );
    assert_eq!(
        p("bạn là ai"),
        Some(FastCommand::Reply(
            "Tôi là Buddy, trợ lý AI trên Windows điều khiển chuột, phím và ứng dụng theo lệnh của bạn.".to_string()
        ))
    );
    assert_eq!(p("tăng âm lượng"), Some(key_cmd(&["volumeup"])));
    assert_eq!(p("giảm âm lượng"), Some(key_cmd(&["volumedown"])));
    assert_eq!(p("tắt tiếng"), Some(key_cmd(&["volumemute"])));
    assert_eq!(p("chế độ thông minh"), Some(FastCommand::SwitchMode(ControlMode::Smart)));
    assert_eq!(p("che do lai"), Some(FastCommand::SwitchMode(ControlMode::Drive)));
    assert_eq!(p("chế độ hướng dẫn"), Some(FastCommand::SwitchMode(ControlMode::Guide)));
    assert_eq!(p("bật live"), Some(FastCommand::ToggleLive));
    assert_eq!(p("đồng ý"), Some(FastCommand::ConsentAllow));
    assert_eq!(p("cho phép"), Some(FastCommand::ConsentAllow));
    assert_eq!(p("cho phép,"), Some(FastCommand::ConsentAllow));
    assert_eq!(p("dừng,"), Some(FastCommand::Action(DesktopAction::Stop)));
    assert_eq!(p("dừng, rồi mở chrome"), None);
    assert_eq!(p("từ chối"), Some(FastCommand::ConsentDeny));
    assert_eq!(p("không"), Some(FastCommand::ConsentDeny));
}

#[test]
fn rejects_multi_clause_requests() {
    for compound in [
        "mở chrome rồi gửi email",
        "open notepad and type hi",
        "mở notepad sau đó gõ hello",
        "open chrome then scroll down",
        "cuộn xuống, bấm vào đây",
        "mở chrome; đóng tab",
        "type hello and press enter",
        "chọn tất cả và sao chép",
    ] {
        assert_eq!(p(compound), None, "must reject compound: {compound}");
    }
}

#[test]
fn parses_well_under_one_millisecond() {
    let mut ctx = FastPathContext::default();
    let samples = [
        "mở trình duyệt",
        "scroll down 3",
        "press ctrl+shift+t",
        "gõ xin chào thế giới",
        "mở chrome rồi gửi email",
        "chế độ hướng dẫn",
    ];
    let start = Instant::now();
    for _ in 0..1000 {
        for s in samples {
            let _ = parse(s, &mut ctx);
        }
    }
    let per_call = start.elapsed() / (1000 * samples.len() as u32);
    assert!(
        per_call < Duration::from_millis(1),
        "fast_path took {per_call:?} per call"
    );
}
