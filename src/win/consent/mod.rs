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

// Deep-navy palette aligned 1:1 with Opensky tokens (Win32 COLORREF is 0x00BBGGRR).
pub(super) const BG_COLOR: u32 = 0x003A_1C10; // #101c3a surface-bottom
pub(super) const SURFACE_TOP_COLOR: u32 = 0x005F_3622; // #22365f surface-top / secondary pill
pub(super) const PANEL_COLOR: u32 = 0x002C_1004; // #04102c well
pub(super) const BORDER_COLOR: u32 = 0x006A_432B; // #2b436a subtle card line
pub(super) const SKY_COLOR: u32 = 0x00FF_8B26; // #268bff sky accent
pub(super) const TEXT_LIGHT: u32 = 0x00FF_FFFF; // #ffffff primary
pub(super) const TEXT_SOFT: u32 = 0x00FA_E3D3; // #d3e3fa secondary
pub(super) const TEXT_MUTED: u32 = 0x009F_8C7B; // muted caption/disabled ink
pub(super) const ACCENT_AMBER: u32 = 0x0061_C8FF; // #ffc861 warn
pub(super) const STOP_BG: u32 = 0x0031_254A; // muted stop fill
pub(super) const STOP_FG: u32 = 0x0085_8DFF; // #ff8d85 stop

#[derive(Clone, Copy)]
pub(super) struct CtrlRect {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
}

