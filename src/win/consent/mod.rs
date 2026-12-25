mod dialog;
mod gate;
mod paint;
mod wndproc;

#[cfg(test)]
mod tests;

pub use dialog::{show_consent_modal, show_consent_modal_with_external};
pub use gate::{ConsentGate, ReviewCopy, format_review_copy, payload_requires_scroll};

pub const CLICK_GUARD_MS: u64 = 400;
pub const DEFAULT_TIMEOUT_MS: u64 = 24_000;
pub const SCROLL_CHAR_THRESHOLD: usize = 280;
pub const SCROLL_LINE_THRESHOLD: usize = 8;

pub(super) const MODAL_WIDTH_DIP: f32 = 376.0;
pub(super) const TIMER_ID: usize = 1;
pub(super) const TIMER_INTERVAL_MS: u32 = 50;

pub(super) const ID_ALLOW: usize = 1001;
pub(super) const ID_DENY: usize = 1002;
pub(super) const ID_STOP: usize = 1003;
pub(super) const ID_PAYLOAD: usize = 1004;
pub(super) const ID_COUNTDOWN: usize = 1005;
pub(super) const ID_HINT: usize = 1006;

// Graphite obsidian palette aligned with ITACHI (Win32 COLORREF is 0x00BBGGRR).
pub(super) const BG_COLOR: u32 = 0x000F_0D0B; // #0b0d0f graphite surface
pub(super) const SURFACE_TOP_COLOR: u32 = 0x001E_1915; // #15191e elevated pill
pub(super) const PANEL_COLOR: u32 = 0x000B_0907; // #07090b recessed well
pub(super) const BORDER_COLOR: u32 = 0x003A_312A; // #2a313a hairline border
pub(super) const SKY_COLOR: u32 = 0x00ED_DB80; // #80dbed optical signal cyan
pub(super) const TEXT_LIGHT: u32 = 0x00F9_F6F1; // #f1f6f9 ice primary ink
pub(super) const TEXT_SOFT: u32 = 0x00BE_B4A7; // #a7b4be mist secondary ink
pub(super) const TEXT_MUTED: u32 = 0x007C_7268; // muted caption/disabled ink
pub(super) const ACCENT_AMBER: u32 = 0x005C_B8F5; // #f5b85c warm amber
pub(super) const STOP_BG: u32 = 0x001E_1B2E; // calm dark stop fill
pub(super) const STOP_FG: u32 = 0x0085_8DFF; // #ff8d85 stop

#[derive(Clone, Copy)]
pub(super) struct CtrlRect {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
}

