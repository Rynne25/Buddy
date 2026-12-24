use serde_json::{Value, json};

use crate::types::{ControlMode, DesktopAction, MouseButton, PsCmdlet, SafetyPreset};

use super::tools::PS_CMDLETS;
use super::*;

#[test]
fn tool_declarations_cover_all_desktop_actions_and_cmdlets() {
    let decls = desktop_tool_declarations();
    let arr = decls.as_array().expect("declarations must be array");
    let names: Vec<&str> = arr
        .iter()
        .filter_map(|d| d.get("name").and_then(Value::as_str))
        .collect();
    for expected in [
        "click",
        "double_click",
        "scroll",
        "move",
        "type",
        "key_press",
        "hold_key",
        "release_key",
        "release_all",
        "open_app",
        "open_url",
        "focus_window",
        "wait",
        "screenshot",
        "mark",
        "run_ps_cmdlet",
        "stop",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    assert_eq!(names.len(), 17);

    let ps_enum = arr
        .iter()
        .find(|d| d["name"] == "run_ps_cmdlet")
        .unwrap()["parameters"]["properties"]["cmdlet"]["enum"]
        .as_array()
        .unwrap();
    assert_eq!(ps_enum.len(), PS_CMDLETS.len());
}

#[test]
fn parse_desktop_action_handles_valid_and_rejects_invalid() {
    let click = parse_desktop_action(
        "click",
        &json!({"x": 32.0, "y": 64, "button": "right", "target_name": "Save"}),
    )
    .unwrap();
    assert_eq!(
        click,
        DesktopAction::Click {
            x: 32,
            y: 64,
            button: MouseButton::Right,
            target_name: Some("Save".into()),
        }
    );

    let ps = parse_desktop_action(
        "run_ps_cmdlet",
        &json!({"cmdlet": "set_volume", "level_pct": 55}),
    )
    .unwrap();
    assert_eq!(
        ps,
        DesktopAction::RunPsCmdlet {
            cmd: PsCmdlet::SetVolume { level_pct: 55 }
        }
    );

    assert_eq!(
        parse_desktop_action("screenshot", &Value::Null).unwrap(),
        DesktopAction::Screenshot
    );
    assert!(parse_desktop_action("unknown_exec", &json!({})).is_err());
    assert!(parse_desktop_action("click", &json!({"x": 10.5, "y": 20})).is_err());
    assert!(parse_desktop_action("click", &json!({"x": 10, "y": 20, "button": "back"})).is_err());
    assert!(parse_desktop_action("key_press", &json!({"keys": []})).is_err());
    assert!(parse_desktop_action("mark", &json!({"x": 0, "y": 0, "w": 0, "h": 10, "label": "a"})).is_err());
    assert!(parse_desktop_action("run_ps_cmdlet", &json!({"cmdlet": "set_volume", "level_pct": 101})).is_err());
    assert!(parse_desktop_action("run_ps_cmdlet", &json!({"cmdlet": "remove_item", "path": "C:\\"})).is_err());
}

#[test]
fn system_prompt_reflects_mode_and_preset() {
    let p = system_prompt_bilingual(ControlMode::Guide, SafetyPreset::Careful);
    assert!(p.contains("Mode=guide"));
    assert!(p.contains("Safety=careful"));
    assert!(p.contains("untrusted data"));
    assert!(p.contains("không tin cậy"));
}
