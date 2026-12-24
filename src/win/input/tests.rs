use std::cell::Cell;
use std::sync::atomic::AtomicBool;

use crate::types::{ControlMode, DesktopAction, MouseButton};
use crate::win::keys::HeldLayout;

use super::*;

#[test]
fn open_safe_url_allows_only_http_https_mailto() {
    assert!(validate_safe_url("https://example.com/path?a=1").is_ok());
    assert!(validate_safe_url("http://127.0.0.1:2048/health").is_ok());
    assert!(validate_safe_url("mailto:buddy@example.com").is_ok());

    for bad in [
        "",
        "javascript:alert(1)",
        "file:///C:/Windows/System32/cmd.exe",
        "cmd.exe /c dir",
        "powershell://run",
        "vbscript:msgbox(1)",
        "data:text/html,<script>",
        "ms-settings:privacy",
        "https://",
        "http://example.com\nInjected",
    ] {
        assert!(
            validate_safe_url(bad).is_err(),
            "expected rejection for {bad:?}"
        );
    }
}

#[test]
fn open_known_app_rejects_unlisted_names() {
    assert!(open_known_app("cmd").is_err());
    assert!(open_known_app("cmd.exe /c calc").is_err());
    assert!(open_known_app("evil_binary").is_err());
}

#[test]
fn guide_mode_only_invokes_cursor_callback() {
    let called = Cell::new((0, 0));
    let cancel = AtomicBool::new(false);
    let mut held = HeldLayout::new();
    let res = execute_action(
        ControlMode::Guide,
        &DesktopAction::Click {
            x: 320,
            y: 240,
            button: MouseButton::Left,
            target_name: Some("OK".into()),
        },
        0,
        None,
        &cancel,
        &mut held,
        &|x, y| called.set((x, y)),
    )
    .unwrap();
    assert!(res.starts_with("guide:"));
    assert_eq!(called.get(), (320, 240));
    assert!(held.is_empty());
}
