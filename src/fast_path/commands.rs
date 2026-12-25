use std::collections::BTreeSet;

use crate::types::{ControlMode, DesktopAction, PsCmdlet};

use super::{FastCommand, MAX_CHORD_KEYS};

pub(super) fn parse_system_command(body: &str) -> Option<FastCommand> {
    let cmd = match body {
        "chup man hinh" | "screenshot" | "take a screenshot" | "take screenshot" => {
            FastCommand::Action(DesktopAction::Screenshot)
        }
        "tam dung" | "pause" => FastCommand::Pause,
        "tiep tuc" | "resume" => FastCommand::Resume,
        "tang am luong" | "to len" | "volume up" | "louder" => key_cmd(&["volumeup"]),
        "giam am luong" | "nho lai" | "nho xuong" | "volume down" | "quieter" => {
            key_cmd(&["volumedown"])
        }
        "tat tieng" | "bat tieng" | "mute" | "unmute" => key_cmd(&["volumemute"]),
        "che do thong minh" | "chuyen sang che do thong minh" | "smart mode" | "smart" => {
            FastCommand::SwitchMode(ControlMode::Smart)
        }
        "che do lai" | "chuyen sang che do lai" | "drive mode" | "drive" => {
            FastCommand::SwitchMode(ControlMode::Drive)
        }
        "che do huong dan" | "chuyen sang che do huong dan" | "guide mode" | "guide" => {
            FastCommand::SwitchMode(ControlMode::Guide)
        }
        "bat live" | "tat live" | "che do live" | "live mode" | "toggle live" | "live" => {
            FastCommand::ToggleLive
        }
        "cho phep" | "dong y" | "allow" | "approve" => FastCommand::ConsentAllow,
        "tu choi" | "khong" | "deny" | "reject" | "refuse" => FastCommand::ConsentDeny,
        "tro giup" | "huong dan lenh" | "help" | "show help" => FastCommand::ShowHelp,
        "xin chao" | "chao ban" | "chao buddy" | "chao" | "hello" | "hello buddy" | "hi"
        | "hi buddy" | "hi there" | "hey" | "alo" | "alo buddy" | "hey buddy" | "buddy oi" => {
            FastCommand::Reply(
                "Chào bạn! Tôi là Buddy, sẵn sàng hỗ trợ bạn trên máy tính.".to_string(),
            )
        }
        "cam on" | "cam on ban" | "cam on buddy" | "thank you" | "thanks" | "thanks buddy" => {
            FastCommand::Reply("Không có chi! Cần gì bạn cứ gọi tôi nhé.".to_string())
        }
        "may gio" | "may gio roi" | "bay gio may gio" | "bay gio la may gio" | "what time"
        | "what time is it" => FastCommand::Action(DesktopAction::RunPsCmdlet {
            cmd: PsCmdlet::GetDate,
        }),
        "ban la ai" | "who are you" => FastCommand::Reply(
            "Tôi là Buddy, trợ lý AI trên Windows điều khiển chuột, phím và ứng dụng theo lệnh của bạn.".to_string(),
        ),
        "ban lam duoc gi" | "what can you do" => FastCommand::Reply(
            "Tôi có thể mở ứng dụng, tìm kiếm web, gõ văn bản, chụp màn hình và tự động hóa thao tác Windows theo giọng nói.".to_string(),
        ),
        _ => return None,
    };
    Some(cmd)
}

pub(super) fn key_cmd(keys: &[&str]) -> FastCommand {
    FastCommand::Action(DesktopAction::KeyPress {
        keys: keys.iter().map(|k| (*k).to_string()).collect(),
    })
}

pub(super) fn parse_shortcut_command(body: &str) -> Option<FastCommand> {
    let cmd = match body {
        "chon tat ca" | "select all" => key_cmd(&["ctrl", "a"]),
        "sao chep" | "copy" | "copy selection" => key_cmd(&["ctrl", "c"]),
        "dan" | "paste" => key_cmd(&["ctrl", "v"]),
        "cat" | "cut" => key_cmd(&["ctrl", "x"]),
        "hoan tac" | "undo" => key_cmd(&["ctrl", "z"]),
        "lam lai" | "redo" => key_cmd(&["ctrl", "y"]),
        "luu" | "save" => key_cmd(&["ctrl", "s"]),
        "enter" | "return" | "nhan enter" | "bam enter" => key_cmd(&["enter"]),
        "escape" | "esc" | "nhan esc" | "bam esc" | "nhan escape" => key_cmd(&["escape"]),
        "tab" | "nhan tab" | "bam tab" => key_cmd(&["tab"]),
        "backspace" | "xoa ky tu" | "nhan backspace" | "bam backspace" => key_cmd(&["backspace"]),
        "delete" | "nut delete" | "nhan delete" | "bam delete" => key_cmd(&["delete"]),
        "xoa mot tu" | "xoa tu" | "delete word" => key_cmd(&["ctrl", "backspace"]),
        "chuyen cua so" | "doi cua so" | "chuyen ung dung" | "switch window" | "switch apps" => {
            key_cmd(&["alt", "tab"])
        }
        "new tab" | "tab moi" | "mo tab moi" => key_cmd(&["ctrl", "t"]),
        "next tab" | "tab tiep" | "tab sau" | "tab ke" => key_cmd(&["ctrl", "tab"]),
        "previous tab" | "prev tab" | "tab truoc" => key_cmd(&["ctrl", "shift", "tab"]),
        "reopen closed tab" | "mo lai tab" => key_cmd(&["ctrl", "shift", "t"]),
        "address bar" | "thanh dia chi" => key_cmd(&["ctrl", "l"]),
        "find on page" | "tim tren trang" => key_cmd(&["ctrl", "f"]),
        "go back" | "quay lai" => key_cmd(&["alt", "left"]),
        "go forward" | "tien len" => key_cmd(&["alt", "right"]),
        "refresh" | "tai lai" => key_cmd(&["ctrl", "r"]),
        "zoom in" | "phong to" => key_cmd(&["ctrl", "="]),
        "zoom out" | "thu nho" => key_cmd(&["ctrl", "-"]),
        "zoom reset" | "dat lai phong to" => key_cmd(&["ctrl", "0"]),
        "page up" | "trang truoc" => key_cmd(&["pageup"]),
        "page down" | "trang sau" => key_cmd(&["pagedown"]),
        "top" | "len dau" => key_cmd(&["ctrl", "home"]),
        "bottom" | "xuong cuoi" => key_cmd(&["ctrl", "end"]),
        "arrow left" | "left arrow" | "press left" | "mui ten trai" | "nhan trai" => {
            key_cmd(&["left"])
        }
        "arrow right" | "right arrow" | "press right" | "mui ten phai" | "nhan phai" => {
            key_cmd(&["right"])
        }
        "arrow up" | "up arrow" | "press up" | "mui ten len" | "nhan len" => key_cmd(&["up"]),
        "arrow down" | "down arrow" | "press down" | "mui ten xuong" | "nhan xuong" => {
            key_cmd(&["down"])
        }
        _ => {
            if let Some(num) = body.strip_prefix("tab ")
                && num.len() == 1
                && matches!(num.as_bytes()[0], b'1'..=b'9')
            {
                return Some(FastCommand::Action(DesktopAction::KeyPress {
                    keys: vec!["ctrl".to_string(), num.to_string()],
                }));
            }
            return parse_explicit_chord(body);
        }
    };
    Some(cmd)
}

pub(super) fn parse_explicit_chord(body: &str) -> Option<FastCommand> {
    let chord_raw = body
        .strip_prefix("press ")
        .or_else(|| body.strip_prefix("nhan "))
        .or_else(|| body.strip_prefix("bam phim "))
        .or_else(|| body.contains('+').then_some(body))?;

    let mut mods = BTreeSet::new();
    let mut keys = Vec::new();
    for part in chord_raw.split('+') {
        let token = canonical_key_token(part.trim())?;
        if matches!(token.as_str(), "ctrl" | "alt" | "shift" | "win") {
            mods.insert(token);
        } else if !keys.contains(&token) {
            keys.push(token);
        }
    }

    let mut ordered = Vec::with_capacity(mods.len() + keys.len());
    for m in ["ctrl", "alt", "shift", "win"] {
        if mods.contains(m) {
            ordered.push(m.to_string());
        }
    }
    ordered.extend(keys);
    if ordered.is_empty() || ordered.len() > MAX_CHORD_KEYS {
        return None;
    }
    Some(FastCommand::Action(DesktopAction::KeyPress {
        keys: ordered,
    }))
}

fn canonical_key_token(token: &str) -> Option<String> {
    let mapped = match token {
        "ctrl" | "control" | "lctrl" | "rctrl" => "ctrl",
        "alt" | "option" | "lalt" | "ralt" => "alt",
        "shift" | "lshift" | "rshift" => "shift",
        "win" | "windows" | "meta" | "super" | "cmd" => "win",
        "enter" | "return" => "enter",
        "esc" | "escape" => "escape",
        "tab" => "tab",
        "space" | "spacebar" => "space",
        "backspace" | "bs" => "backspace",
        "delete" | "del" => "delete",
        "insert" | "ins" => "insert",
        "home" => "home",
        "end" => "end",
        "pageup" | "pgup" => "pageup",
        "pagedown" | "pgdn" => "pagedown",
        "left" => "left",
        "right" => "right",
        "up" => "up",
        "down" => "down",
        "volumeup" => "volumeup",
        "volumedown" => "volumedown",
        "volumemute" => "volumemute",
        other => {
            if let Some(num) = other.strip_prefix('f')
                && let Ok(n) = num.parse::<u8>()
                && (1..=12).contains(&n)
            {
                return Some(format!("f{n}"));
            }
            if other.len() == 1 {
                let b = other.as_bytes()[0];
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'=' | b'/' | b'[' | b']' | b'.')
                {
                    return Some(other.to_string());
                }
            }
            return None;
        }
    };
    Some(mapped.to_string())
}

