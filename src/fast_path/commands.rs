use std::collections::BTreeSet;
use std::time::Instant;

use crate::safety::normalize_vi_en_pair;
use crate::types::{ControlMode, DesktopAction, MouseButton, PsCmdlet};

use super::{
    CURSOR_COORD_SENTINEL, FastCommand, FastPathContext, MAX_CHORD_KEYS, MAX_FAST_TYPE_CHARS,
    SCROLL_DEFAULT_STEP, SCROLL_FOLLOWUP_STEP, SCROLL_MAX_MAGNITUDE, SCROLL_WHEEL_DELTA, ScrollDir,
};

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

pub(super) fn parse_scroll_command(
    body: &str,
    ctx: &mut FastPathContext,
    now: Instant,
) -> Option<FastCommand> {
    // Follow-up bare scroll words are accepted only within FOLLOW_UP_WINDOW (15s).
    let followup_dir = match body {
        "len" | "len nua" | "up" => Some(ScrollDir::Up),
        "xuong" | "xuong nua" | "down" => Some(ScrollDir::Down),
        "tiep" | "nua" | "chut nua" | "more" | "again" | "scroll more" | "scroll again" => {
            ctx.active_scroll_dir(now)
        }
        _ => None,
    };
    if let Some(dir) = followup_dir {
        ctx.active_scroll_dir(now)?;
        ctx.record_scroll(dir, now);
        return Some(scroll_cmd(dir, SCROLL_FOLLOWUP_STEP));
    }

    let rest = body
        .strip_prefix("cuon ")
        .or_else(|| body.strip_prefix("keo "))
        .or_else(|| body.strip_prefix("luot "))
        .or_else(|| body.strip_prefix("scroll "))?;

    let (dir, tail) = if let Some(t) = rest.strip_prefix("xuong") {
        (ScrollDir::Down, t.trim())
    } else if let Some(t) = rest.strip_prefix("down") {
        (ScrollDir::Down, t.trim())
    } else if let Some(t) = rest.strip_prefix("len") {
        (ScrollDir::Up, t.trim())
    } else if let Some(t) = rest.strip_prefix("up") {
        (ScrollDir::Up, t.trim())
    } else if let Some(t) = rest.strip_prefix("trai") {
        (ScrollDir::Left, t.trim())
    } else if let Some(t) = rest.strip_prefix("left") {
        (ScrollDir::Left, t.trim())
    } else if let Some(t) = rest.strip_prefix("phai") {
        (ScrollDir::Right, t.trim())
    } else if let Some(t) = rest.strip_prefix("right") {
        (ScrollDir::Right, t.trim())
    } else {
        return None;
    };

    let amount = if tail.is_empty() {
        SCROLL_DEFAULT_STEP
    } else if matches!(
        tail,
        "nua" | "tiep" | "them" | "chut" | "chut nua" | "more" | "again" | "a little" | "a bit"
            | "a little more"
    ) {
        SCROLL_FOLLOWUP_STEP
    } else if let Ok(n) = tail.parse::<i32>() {
        if n <= 0 {
            return None;
        }
        // Small integers represent wheel notches; larger integers represent raw deltas.
        let scaled = if n <= 20 {
            n.saturating_mul(SCROLL_WHEEL_DELTA)
        } else {
            n
        };
        scaled.min(SCROLL_MAX_MAGNITUDE)
    } else {
        return None;
    };

    ctx.record_scroll(dir, now);
    Some(scroll_cmd(dir, amount))
}

fn scroll_cmd(dir: ScrollDir, amount: i32) -> FastCommand {
    // Win32 MOUSEEVENTF_WHEEL: positive dy scrolls UP, negative dy scrolls DOWN.
    let (dx, dy) = match dir {
        ScrollDir::Up => (0, amount),
        ScrollDir::Down => (0, -amount),
        ScrollDir::Right => (amount, 0),
        ScrollDir::Left => (-amount, 0),
    };
    FastCommand::Action(DesktopAction::Scroll {
        x: None,
        y: None,
        dx,
        dy,
    })
}

pub(super) fn parse_click_command(body: &str) -> Option<FastCommand> {
    let action = match body {
        "bam" | "nhan" | "nhan chuot" | "click" | "left click" | "click chuot" => {
            DesktopAction::Click {
                x: CURSOR_COORD_SENTINEL,
                y: CURSOR_COORD_SENTINEL,
                button: MouseButton::Left,
                target_name: None,
            }
        }
        "bam dup" | "nhap dup" | "click dup" | "double click" => DesktopAction::DoubleClick {
            x: CURSOR_COORD_SENTINEL,
            y: CURSOR_COORD_SENTINEL,
            target_name: None,
        },
        "chuot phai" | "bam chuot phai" | "click phai" | "right click" => DesktopAction::Click {
            x: CURSOR_COORD_SENTINEL,
            y: CURSOR_COORD_SENTINEL,
            button: MouseButton::Right,
            target_name: None,
        },
        _ => return None,
    };
    Some(FastCommand::Action(action))
}

pub(super) fn extract_type_payload(raw_trimmed: &str) -> Option<String> {
    let mut chars = raw_trimmed.char_indices().peekable();
    let (word_start, _) = chars.peek().copied()?;
    let mut word_end = word_start;
    while let Some(&(idx, ch)) = chars.peek() {
        if ch.is_whitespace() {
            word_end = idx;
            break;
        }
        chars.next();
    }
    if word_end == word_start {
        return None;
    }
    let (verb_nfc, _) = normalize_vi_en_pair(&raw_trimmed[word_start..word_end]);
    if !matches!(verb_nfc.as_str(), "type" | "nhập" | "nhap" | "gõ" | "go") {
        return None;
    }
    let text = raw_trimmed[word_end..].trim();
    if text.is_empty() || text.chars().count() > MAX_FAST_TYPE_CHARS {
        return None;
    }
    Some(text.to_string())
}

pub(super) fn parse_open_app(body: &str) -> Option<&'static str> {
    let rest = body
        .strip_prefix("mo ")
        .or_else(|| body.strip_prefix("bat "))
        .or_else(|| body.strip_prefix("open "))
        .or_else(|| body.strip_prefix("launch "))?;

    let mut target = rest.trim();
    for prefix in ["the ", "my ", "ung dung ", "app ", "phan mem "] {
        if let Some(stripped) = target.strip_prefix(prefix) {
            target = stripped.trim();
        }
    }
    if let Some(stripped) = target.strip_suffix(" app") {
        target = stripped.trim();
    }

    let canonical = match target {
        "chrome" | "google chrome" | "trinh duyet" | "browser" => "chrome",
        "edge" | "microsoft edge" => "edge",
        "firefox" | "mozilla firefox" => "firefox",
        "notepad" | "ghi chu" | "notes" => "notepad",
        "calculator" | "calc" | "may tinh" => "calculator",
        "explorer" | "file explorer" | "files" | "thu muc" | "tep" | "file" | "quan ly tep" => {
            "explorer"
        }
        "settings" | "system settings" | "cai dat" => "settings",
        "terminal" | "windows terminal" | "wt" | "dong lenh" => "terminal",
        "powershell" | "pwsh" => "powershell",
        "cmd" | "command prompt" => "cmd",
        "task manager" | "taskmgr" | "quan ly tac vu" => "task_manager",
        "paint" | "mspaint" | "ve" => "paint",
        "vscode" | "vs code" | "visual studio code" | "code" => "vscode",
        "word" | "microsoft word" => "word",
        "excel" | "microsoft excel" => "excel",
        "powerpoint" | "microsoft powerpoint" => "powerpoint",
        "zalo" => "zalo",
        "discord" => "discord",
        "slack" => "slack",
        "teams" | "microsoft teams" => "teams",
        "telegram" => "telegram",
        "spotify" => "spotify",
        _ => return None,
    };
    Some(canonical)
}

