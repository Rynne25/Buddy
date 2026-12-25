use windows::Win32::UI::Accessibility::{
    UIA_ButtonControlTypeId, UIA_ComboBoxControlTypeId, UIA_EditControlTypeId,
};

use crate::types::{AxNode, RectPx};

use super::*;


fn sample_node(id: usize, name: &str, ct: i32, enabled: bool, password: bool) -> AxNode {
    AxNode {
        id,
        role: role_name(ct).to_string(),
        control_type: ct,
        name: name.to_string(),
        automation_id: String::new(),
        help_text: String::new(),
        value: Some("secret".to_string()),
        is_enabled: enabled,
        is_password: password,
        has_keyboard_focus: false,
        toggled: None,
        selected: None,
        expanded: None,
        is_dialog: true,
        is_modal: false,
        hwnd: 1,
        pid: 100,
        rect: RectPx {
            x: 10,
            y: 10,
            w: 80,
            h: 30,
        },
        frame_rect: RectPx {
            x: 0,
            y: 0,
            w: 1920,
            h: 1200,
        },
        supports_invoke: ct == UIA_ButtonControlTypeId.0,
        supports_toggle: false,
        supports_select: false,
        supports_expand: false,
        supports_value: ct == UIA_EditControlTypeId.0,
        children: Vec::new(),
    }
}

#[test]
fn clamp_rect_handles_125pct_dpi_rounding_overflow() {
    let frame = RectPx {
        x: 0,
        y: 0,
        w: 1920,
        h: 1200,
    };
    // Control extending 2 px outside frame edges due to 1.25x rounding.
    let edge = RectPx {
        x: -2,
        y: 1180,
        w: 1925,
        h: 24,
    };
    assert_eq!(
        clamp_rect(edge, frame),
        Some(RectPx {
            x: 0,
            y: 1180,
            w: 1920,
            h: 20,
        })
    );
    // Fully outside returns None.
    let outside = RectPx {
        x: 1921,
        y: 100,
        w: 40,
        h: 20,
    };
    assert_eq!(clamp_rect(outside, frame), None);
}

#[test]
fn password_helpers_fail_closed() {
    assert!(resolve_is_password(Err(())));
    assert!(resolve_is_password(Ok(true)));
    assert!(!resolve_is_password(Ok(false)));

    assert!(should_read_value(UIA_EditControlTypeId.0, false, false));
    assert!(should_read_value(UIA_ComboBoxControlTypeId.0, false, false));
    assert!(!should_read_value(UIA_EditControlTypeId.0, true, false));
    assert!(!should_read_value(UIA_EditControlTypeId.0, false, true));
    assert!(!should_read_value(UIA_ButtonControlTypeId.0, false, false));

    let mut node = sample_node(1, "Password", UIA_EditControlTypeId.0, true, true);
    node.children
        .push(sample_node(2, "Reveal", UIA_ButtonControlTypeId.0, true, false));
    sanitize_password_node(&mut node);
    assert_eq!(node.value, None);
    assert!(!node.is_dialog);
    assert!(node.children.is_empty());

    let err = perform_uia_act(1234, &node, UiaAct::Focus).unwrap_err();
    assert!(err.to_string().contains(SECURE_BACKGROUND_FOCUS));
}

#[test]
fn clip_value_respects_utf8_boundaries() {
    let viet = "ệ".repeat(250);
    let clipped = clip_value(&viet);
    assert_eq!(clipped.chars().count(), MAX_VALUE_CHARS);
}

#[test]
fn resolve_target_prefers_exact_then_enabled_interactive() {
    let disabled_btn = sample_node(1, "Save", UIA_ButtonControlTypeId.0, false, false);
    let enabled_btn = sample_node(2, "Save", UIA_ButtonControlTypeId.0, true, false);
    let partial_btn = sample_node(3, "Save As...", UIA_ButtonControlTypeId.0, true, false);
    let tree = vec![disabled_btn, partial_btn, enabled_btn];
    assert_eq!(resolve_target(&tree, "save").map(|n| n.id), Some(2));
    assert_eq!(resolve_target(&tree, "save as").map(|n| n.id), Some(3));
    assert!(is_dialog_node("#32770", false));
    assert!(!is_dialog_node("Notepad", false));
    assert!(rects_match_1px(
        RectPx { x: 10, y: 20, w: 30, h: 40 },
        RectPx { x: 11, y: 19, w: 31, h: 39 }
    ));
    assert!(!rects_match_1px(
        RectPx { x: 10, y: 20, w: 30, h: 40 },
        RectPx { x: 12, y: 20, w: 30, h: 40 }
    ));
}
