use serde_json::Value;

use crate::types::{BuddyError, DesktopAction, MouseButton, PsCmdlet, Result};

/// Strictly parses a Gemini `functionCall` `(name, args)` into `DesktopAction`.
pub fn parse_desktop_action(name: &str, args: &Value) -> Result<DesktopAction> {
    let empty = serde_json::Map::new();
    let map = match args {
        Value::Object(m) => m,
        Value::Null => &empty,
        _ => {
            return Err(BuddyError::Ai(format!(
                "tool '{name}' arguments must be a JSON object"
            )));
        }
    };

    let action = match name {
        "click" => {
            let button = match opt_str(map, "button")? {
                None | Some("left") => MouseButton::Left,
                Some("right") => MouseButton::Right,
                Some("middle") => MouseButton::Middle,
                Some(other) => {
                    return Err(BuddyError::Ai(format!(
                        "invalid mouse button '{other}' for click"
                    )));
                }
            };
            DesktopAction::Click {
                x: req_i32(map, "x", name)?,
                y: req_i32(map, "y", name)?,
                button,
                target_name: opt_str(map, "target_name")?.map(str::to_owned),
            }
        }
        "double_click" => DesktopAction::DoubleClick {
            x: req_i32(map, "x", name)?,
            y: req_i32(map, "y", name)?,
            target_name: opt_str(map, "target_name")?.map(str::to_owned),
        },
        "scroll" => DesktopAction::Scroll {
            x: opt_i32(map, "x", name)?,
            y: opt_i32(map, "y", name)?,
            dx: req_i32(map, "dx", name)?,
            dy: req_i32(map, "dy", name)?,
        },
        "move" => DesktopAction::Move {
            x: req_i32(map, "x", name)?,
            y: req_i32(map, "y", name)?,
        },
        "type" => DesktopAction::Type {
            text: req_str(map, "text", name)?.to_owned(),
        },
        "key_press" => {
            let raw = map
                .get("keys")
                .and_then(Value::as_array)
                .ok_or_else(|| BuddyError::Ai("tool 'key_press' requires string array 'keys'".into()))?;
            if raw.is_empty() {
                return Err(BuddyError::Ai(
                    "tool 'key_press' requires at least one key".into(),
                ));
            }
            let mut keys = Vec::with_capacity(raw.len());
            for item in raw {
                let s = item
                    .as_str()
                    .ok_or_else(|| BuddyError::Ai("tool 'key_press' keys must be strings".into()))?;
                if s.is_empty() {
                    return Err(BuddyError::Ai(
                        "tool 'key_press' key entry cannot be empty".into(),
                    ));
                }
                keys.push(s.to_owned());
            }
            DesktopAction::KeyPress { keys }
        }
        "hold_key" => DesktopAction::HoldKey {
            key: req_non_empty_str(map, "key", name)?,
        },
        "release_key" => DesktopAction::ReleaseKey {
            key: req_non_empty_str(map, "key", name)?,
        },
        "release_all" => DesktopAction::ReleaseAll,
        "open_app" => DesktopAction::OpenApp {
            name: req_non_empty_str(map, "name", name)?,
        },
        "open_url" => DesktopAction::OpenUrl {
            url: req_non_empty_str(map, "url", name)?,
        },
        "focus_window" => DesktopAction::FocusWindow {
            title_or_app: req_non_empty_str(map, "title_or_app", name)?,
        },
        "wait" => {
            let ms = req_u64(map, "ms", name)?;
            let ms = u32::try_from(ms)
                .map_err(|_| BuddyError::Ai(format!("tool 'wait' ms out of range: {ms}")))?;
            DesktopAction::Wait { ms }
        }
        "screenshot" => DesktopAction::Screenshot,
        "mark" => {
            let w = req_i32(map, "w", name)?;
            let h = req_i32(map, "h", name)?;
            if w <= 0 || h <= 0 {
                return Err(BuddyError::Ai(format!(
                    "tool 'mark' requires positive w and h (got {w}x{h})"
                )));
            }
            DesktopAction::Mark {
                x: req_i32(map, "x", name)?,
                y: req_i32(map, "y", name)?,
                w,
                h,
                label: req_str(map, "label", name)?.to_owned(),
            }
        }
        "run_ps_cmdlet" => DesktopAction::RunPsCmdlet {
            cmd: parse_ps_cmdlet(map)?,
        },
        "stop" => DesktopAction::Stop,
        other => {
            return Err(BuddyError::Ai(format!("unknown desktop tool '{other}'")));
        }
    };

    Ok(action)
}

fn parse_ps_cmdlet(map: &serde_json::Map<String, Value>) -> Result<PsCmdlet> {
    let tool = "run_ps_cmdlet";
    let cmdlet = req_str(map, "cmdlet", tool)?;
    let cmd = match cmdlet {
        "get_child_item" => PsCmdlet::GetChildItem {
            path: req_non_empty_str(map, "path", tool)?,
        },
        "get_content" => {
            let tail = match opt_u64(map, "tail", tool)? {
                Some(v) => Some(u32::try_from(v).map_err(|_| {
                    BuddyError::Ai(format!("run_ps_cmdlet tail out of range: {v}"))
                })?),
                None => None,
            };
            PsCmdlet::GetContent {
                path: req_non_empty_str(map, "path", tool)?,
                tail,
            }
        }
        "get_item" => PsCmdlet::GetItem {
            path: req_non_empty_str(map, "path", tool)?,
        },
        "test_path" => PsCmdlet::TestPath {
            path: req_non_empty_str(map, "path", tool)?,
        },
        "get_process" => PsCmdlet::GetProcess {
            name: opt_str(map, "name")?.map(str::to_owned),
        },
        "get_service" => PsCmdlet::GetService {
            name: opt_str(map, "name")?.map(str::to_owned),
        },
        "get_net_ip_address" => PsCmdlet::GetNetIpAddress,
        "test_net_connection" => {
            let port = match opt_u64(map, "port", tool)? {
                Some(v) => Some(u16::try_from(v).map_err(|_| {
                    BuddyError::Ai(format!("run_ps_cmdlet port out of range: {v}"))
                })?),
                None => None,
            };
            PsCmdlet::TestNetConnection {
                host: req_non_empty_str(map, "host", tool)?,
                port,
            }
        }
        "get_computer_info" => PsCmdlet::GetComputerInfo,
        "get_date" => PsCmdlet::GetDate,
        "get_clipboard" => PsCmdlet::GetClipboard,
        "set_clipboard" => PsCmdlet::SetClipboard {
            text: req_str(map, "text", tool)?.to_owned(),
        },
        "get_volume" => PsCmdlet::GetVolume,
        "set_volume" => {
            let level = req_u64(map, "level_pct", tool)?;
            if level > 100 {
                return Err(BuddyError::Ai(format!(
                    "run_ps_cmdlet level_pct must be 0..=100 (got {level})"
                )));
            }
            PsCmdlet::SetVolume {
                level_pct: level as u8,
            }
        }
        "select_string" => PsCmdlet::SelectString {
            path: req_non_empty_str(map, "path", tool)?,
            pattern: req_non_empty_str(map, "pattern", tool)?,
        },
        other => {
            return Err(BuddyError::Ai(format!("unsupported cmdlet '{other}'")));
        }
    };
    Ok(cmd)
}

fn opt_str<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Result<Option<&'a str>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(BuddyError::Ai(format!("field '{key}' must be a string"))),
    }
}

fn req_str<'a>(
    map: &'a serde_json::Map<String, Value>,
    key: &str,
    tool: &str,
) -> Result<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| BuddyError::Ai(format!("tool '{tool}' requires string field '{key}'")))
}

fn req_non_empty_str(
    map: &serde_json::Map<String, Value>,
    key: &str,
    tool: &str,
) -> Result<String> {
    let s = req_str(map, key, tool)?;
    if s.trim().is_empty() {
        return Err(BuddyError::Ai(format!(
            "tool '{tool}' field '{key}' cannot be empty"
        )));
    }
    Ok(s.to_owned())
}

fn as_exact_i64(val: &Value, key: &str, tool: &str) -> Result<i64> {
    if let Some(i) = val.as_i64() {
        return Ok(i);
    }
    // Gemini occasionally emits exact coordinates like `32.0`.
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= i64::MIN as f64
        && f < i64::MAX as f64
    {
        return Ok(f as i64);
    }
    Err(BuddyError::Ai(format!(
        "tool '{tool}' field '{key}' must be an integer"
    )))
}

fn req_i32(map: &serde_json::Map<String, Value>, key: &str, tool: &str) -> Result<i32> {
    let val = map
        .get(key)
        .ok_or_else(|| BuddyError::Ai(format!("tool '{tool}' requires integer field '{key}'")))?;
    let i = as_exact_i64(val, key, tool)?;
    i32::try_from(i)
        .map_err(|_| BuddyError::Ai(format!("tool '{tool}' field '{key}' out of i32 range: {i}")))
}

fn opt_i32(map: &serde_json::Map<String, Value>, key: &str, tool: &str) -> Result<Option<i32>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => {
            let i = as_exact_i64(val, key, tool)?;
            let v = i32::try_from(i).map_err(|_| {
                BuddyError::Ai(format!("tool '{tool}' field '{key}' out of i32 range: {i}"))
            })?;
            Ok(Some(v))
        }
    }
}

fn req_u64(map: &serde_json::Map<String, Value>, key: &str, tool: &str) -> Result<u64> {
    let val = map
        .get(key)
        .ok_or_else(|| BuddyError::Ai(format!("tool '{tool}' requires integer field '{key}'")))?;
    let i = as_exact_i64(val, key, tool)?;
    u64::try_from(i).map_err(|_| {
        BuddyError::Ai(format!(
            "tool '{tool}' field '{key}' must be non-negative (got {i})"
        ))
    })
}

fn opt_u64(map: &serde_json::Map<String, Value>, key: &str, tool: &str) -> Result<Option<u64>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => {
            let i = as_exact_i64(val, key, tool)?;
            let v = u64::try_from(i).map_err(|_| {
                BuddyError::Ai(format!(
                    "tool '{tool}' field '{key}' must be non-negative (got {i})"
                ))
            })?;
            Ok(Some(v))
        }
    }
}
