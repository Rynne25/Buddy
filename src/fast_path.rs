use crate::safety::keywords::{normalize_vi_en_pair, strip_invisible};
use crate::types::{ControlMode, DesktopAction, MouseButton, PsCmdlet};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Follow-up bare scroll commands (`"lên"`, `"xuống"`, `"tiếp"`, `"more"`, `"again"`)
/// remain valid only within this window after the previous scroll.
pub const FOLLOW_UP_WINDOW: Duration = Duration::from_secs(15);

/// Sentinel coordinate emitted for bare click commands (`x`/`y` unresolved until executor
/// substitutes the current physical or virtual cursor position).
pub const CURSOR_COORD_SENTINEL: i32 = i32::MIN;

const SCROLL_DEFAULT_STEP: i32 = 600;
const SCROLL_FOLLOWUP_STEP: i32 = 200;
const SCROLL_WHEEL_DELTA: i32 = 120;
const SCROLL_MAX_MAGNITUDE: i32 = 3000;
const MAX_FAST_TYPE_CHARS: usize = 1000;
const MAX_CHORD_KEYS: usize = 5;

const POLITE_PREFIXES: &[&str] = &[
    "hey buddy",
    "oi buddy",
    "buddy oi",
    "buddy",
    "lam on",
    "vui long",
    "giup toi",
    "giup minh",
    "please",
    "could you",
    "can you",
    "would you",
];

const POLITE_SUFFIXES: &[&str] = &[
    "please",
    "giup toi",
    "giup minh",
    "cho toi",
    "cho minh",
    "nhe ban",
    "gium",
    "giup",
    "nhe",
    "nha",
    "di",
];

const CLAUSE_JOINERS_1: &[&str] = &["roi", "then", "and", "va"];
const CLAUSE_JOINERS_2: &[(&str, &str)] = &[
    ("sau", "do"),
    ("sau", "khi"),
    ("xong", "roi"),
    ("after", "that"),
    ("followed", "by"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Default)]
pub struct FastPathContext {
    pub last_scroll_dir: Option<ScrollDir>,
    pub last_scroll_at: Option<Instant>,
}

impl FastPathContext {
    pub fn record_scroll(&mut self, dir: ScrollDir, now: Instant) {
        self.last_scroll_dir = Some(dir);
        self.last_scroll_at = Some(now);
    }

    pub fn active_scroll_dir(&self, now: Instant) -> Option<ScrollDir> {
        let dir = self.last_scroll_dir?;
        let at = self.last_scroll_at?;
        (now.saturating_duration_since(at) <= FOLLOW_UP_WINDOW).then_some(dir)
    }

    pub fn clear_scroll(&mut self) {
        self.last_scroll_dir = None;
        self.last_scroll_at = None;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FastCommand {
    Action(DesktopAction),
    SwitchMode(ControlMode),
    ToggleLive,
    Pause,
    Resume,
    ConsentAllow,
    ConsentDeny,
    ShowHelp,
    Reply(String),
}

/// Parses a whole-utterance bilingual (VI accented/folded + EN) fast-path command.
/// Returns `None` for unmatched or multi-clause input so the AI planner handles it.
pub fn parse(input: &str, ctx: &mut FastPathContext) -> Option<FastCommand> {
    parse_at(input, ctx, Instant::now())
}

/// Matches a fast-path command respecting the active control mode.
pub fn match_fast_command(raw: &str, mode: ControlMode) -> Option<FastCommand> {
    let mut ctx = FastPathContext::default();
    let cmd = parse(raw, &mut ctx)?;
    match mode {
        ControlMode::Guide => match &cmd {
            FastCommand::Action(act) => match act {
                DesktopAction::Screenshot | DesktopAction::Wait { .. } | DesktopAction::Stop => {
                    Some(cmd)
                }
                _ => None,
            },
            FastCommand::SwitchMode(_)
            | FastCommand::ToggleLive
            | FastCommand::Pause
            | FastCommand::Resume
            | FastCommand::ConsentAllow
            | FastCommand::ConsentDeny
            | FastCommand::ShowHelp
            | FastCommand::Reply(_) => Some(cmd),
        },
        ControlMode::Smart | ControlMode::Drive => Some(cmd),
    }
}

/// Deterministic variant of `parse` accepting an explicit timestamp for testing expiry.
pub fn parse_at(input: &str, ctx: &mut FastPathContext, now: Instant) -> Option<FastCommand> {
    let raw = strip_invisible(input);
    let raw_trimmed = raw.trim();
    if raw_trimmed.is_empty() {
        return None;
    }

    // Preserve explicit `type ...` payloads with trailing punctuation, while tolerating a single
    // trailing `,` injected by speech transcription on standalone commands like `"dừng,"`.
    let candidate = extract_type_payload(raw_trimmed)
        .map(|_| raw_trimmed)
        .unwrap_or_else(|| raw_trimmed.strip_suffix(',').map(str::trim_end).unwrap_or(raw_trimmed));
    if candidate.is_empty() || has_clause_separator(candidate) {
        return None;
    }

    let (nfc_raw, folded_raw) = normalize_vi_en_pair(candidate);
    let nfc = trim_trailing_punct(&nfc_raw);
    let folded = trim_trailing_punct(&folded_raw);
    if folded.is_empty() || has_clause_joiner(&folded) {
        return None;
    }

    let body = strip_polite_affixes(&folded);
    if body.is_empty() {
        return None;
    }

    // Never fold Vietnamese "đúng" (correct/right) into "dừng" (stop).
    if nfc != "đúng" && is_stop_command(&body) {
        ctx.clear_scroll();
        return Some(FastCommand::Action(DesktopAction::Stop));
    }

    if let Some(cmd) = parse_system_command(&body) {
        return Some(cmd);
    }

    if let Some(cmd) = parse_shortcut_command(&body) {
        return Some(cmd);
    }

    if let Some(cmd) = parse_scroll_command(&body, ctx, now) {
        return Some(cmd);
    }

    if let Some(cmd) = parse_click_command(&body) {
        return Some(cmd);
    }

    // Match navigation before `type` so unaccented `"go back"` is never parsed as `"gõ back"`.
    if let Some(text) = extract_type_payload(candidate) {
        return Some(FastCommand::Action(DesktopAction::Type { text }));
    }

    if let Some(app) = parse_open_app(&body) {
        ctx.clear_scroll();
        return Some(FastCommand::Action(DesktopAction::OpenApp {
            name: app.to_string(),
        }));
    }

    None
}

fn has_clause_separator(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            ',' | ';' | '\r' | '\n' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
    })
}

fn has_clause_joiner(folded: &str) -> bool {
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    // `roi` here means "then" (multi-step joiner), EXCEPT in `"may gio roi"` ("what time is it now").
    if folded == "may gio roi" || folded == "bay gio may gio roi" {
        return false;
    }
    if tokens.iter().any(|t| CLAUSE_JOINERS_1.contains(t)) {
        return true;
    }
    tokens
        .windows(2)
        .any(|w| CLAUSE_JOINERS_2.contains(&(w[0], w[1])))
}

fn trim_trailing_punct(s: &str) -> String {
    s.trim_end_matches(['.', '!', '?', '\u{2026}'])
        .trim()
        .to_string()
}

fn strip_polite_affixes(folded: &str) -> String {
    let mut cur = folded.trim();
    for _ in 0..2 {
        let mut changed = false;
        for prefix in POLITE_PREFIXES {
            if let Some(rest) = cur.strip_prefix(prefix)
                && let Some(stripped) = rest.strip_prefix(' ')
                && !stripped.trim().is_empty()
            {
                cur = stripped.trim();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    for _ in 0..2 {
        let mut changed = false;
        for suffix in POLITE_SUFFIXES {
            if let Some(rest) = cur.strip_suffix(suffix)
                && let Some(stripped) = rest.strip_suffix(' ')
                && !stripped.trim().is_empty()
            {
                cur = stripped.trim();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    cur.to_string()
}

fn is_stop_command(body: &str) -> bool {
    matches!(
        body,
        "dung"
            | "dung lai"
            | "thoi"
            | "huy"
            | "ngung"
            | "ngung lai"
            | "stop"
            | "stop listening"
            | "cancel"
            | "abort"
            | "halt"
    )
}

fn parse_system_command(body: &str) -> Option<FastCommand> {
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

fn key_cmd(keys: &[&str]) -> FastCommand {
    FastCommand::Action(DesktopAction::KeyPress {
        keys: keys.iter().map(|k| (*k).to_string()).collect(),
    })
}

fn parse_shortcut_command(body: &str) -> Option<FastCommand> {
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

fn parse_explicit_chord(body: &str) -> Option<FastCommand> {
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

fn parse_scroll_command(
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

fn parse_click_command(body: &str) -> Option<FastCommand> {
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

fn extract_type_payload(raw_trimmed: &str) -> Option<String> {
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

fn parse_open_app(body: &str) -> Option<&'static str> {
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

#[cfg(test)]
mod tests {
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
}
