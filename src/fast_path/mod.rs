mod commands;
mod normalize;
mod pointer;

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use crate::safety::{normalize_vi_en_pair, strip_invisible};
use crate::types::{ControlMode, DesktopAction};

use commands::{parse_shortcut_command, parse_system_command};
use pointer::{
    extract_type_payload, parse_click_command, parse_open_app, parse_scroll_command,
};
use normalize::{
    has_clause_joiner, has_clause_separator, is_stop_command, strip_polite_affixes,
    trim_trailing_punct,
};

/// remain valid only within this window after the previous scroll.
pub const FOLLOW_UP_WINDOW: Duration = Duration::from_secs(15);

/// Sentinel coordinate emitted for bare click commands (`x`/`y` unresolved until executor
/// substitutes the current physical or virtual cursor position).
pub const CURSOR_COORD_SENTINEL: i32 = i32::MIN;

pub(super) const SCROLL_DEFAULT_STEP: i32 = 600;
pub(super) const SCROLL_FOLLOWUP_STEP: i32 = 200;
pub(super) const SCROLL_WHEEL_DELTA: i32 = 120;
pub(super) const SCROLL_MAX_MAGNITUDE: i32 = 3000;
pub(super) const MAX_FAST_TYPE_CHARS: usize = 1000;
pub(super) const MAX_CHORD_KEYS: usize = 5;

pub(super) const POLITE_PREFIXES: &[&str] = &[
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

pub(super) const POLITE_SUFFIXES: &[&str] = &[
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

pub(super) const CLAUSE_JOINERS_1: &[&str] = &["roi", "then", "and", "va"];
pub(super) const CLAUSE_JOINERS_2: &[(&str, &str)] = &[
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
