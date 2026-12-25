use std::time::Instant;

use crate::safety::normalize_vi_en_pair;
use crate::types::{DesktopAction, MouseButton};

use super::{
    CURSOR_COORD_SENTINEL, FastCommand, FastPathContext, MAX_FAST_TYPE_CHARS,
    SCROLL_DEFAULT_STEP, SCROLL_FOLLOWUP_STEP, SCROLL_MAX_MAGNITUDE, SCROLL_WHEEL_DELTA, ScrollDir,
};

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

