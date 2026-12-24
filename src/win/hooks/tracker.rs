use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT, VK_SHIFT, VK_SPACE,
};

use crate::types::MouseButton;
use crate::win::keys::EVENT_TAG;

use super::ESCAPE_KILL_WINDOW_S;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookEventKind {
    KeyDown { vk: u32, scan: u32, injected: bool },
    KeyUp { vk: u32, scan: u32, injected: bool },
    MouseDown { button: MouseButton },
    MouseUp { button: MouseButton },
    MouseMove { x: i32, y: i32 },
    Scroll { dx: i32, dy: i32 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookEvent {
    pub time_s: f64,
    pub tag: usize,
    pub kind: HookEventKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    PttDown,
    PttUp,
    LiveToggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    Interrupt,
    KillAll,
}

/// Returns true for real (non-`EVENT_TAG`) presses and scrolls that interrupt automation.
pub fn counts_as_user_input(event: &HookEvent) -> bool {
    event.tag != EVENT_TAG
        && matches!(
            event.kind,
            HookEventKind::KeyDown { .. }
                | HookEventKind::MouseDown { .. }
                | HookEventKind::Scroll { .. }
        )
}

/// Two-tap Escape kill switch and real-user takeover arbiter.
#[derive(Debug, Clone)]
pub struct KillSwitch {
    pub window_s: f64,
    pub last_escape: Option<f64>,
    pub reason: Option<String>,
}

impl Default for KillSwitch {
    fn default() -> Self {
        Self::new(ESCAPE_KILL_WINDOW_S)
    }
}

impl KillSwitch {
    pub fn new(window_s: f64) -> Self {
        Self {
            window_s,
            last_escape: None,
            reason: None,
        }
    }

    pub fn reset(&mut self) {
        self.last_escape = None;
        self.reason = None;
    }

    /// Evaluates one hook event against synthetic-tag filtering and the `Esc x2` window.
    pub fn on_event(&mut self, event: &HookEvent) -> Decision {
        if event.tag == EVENT_TAG {
            return Decision::Ignore;
        }
        match event.kind {
            HookEventKind::KeyDown { vk, .. } if vk == VK_ESCAPE.0 as u32 => {
                if let Some(prev) = self.last_escape
                    && event.time_s >= prev
                    && (event.time_s - prev) <= self.window_s
                {
                    self.last_escape = None;
                    self.reason = Some("escape_x2".into());
                    Decision::KillAll
                } else {
                    self.last_escape = Some(event.time_s);
                    self.reason = Some("escape".into());
                    Decision::Interrupt
                }
            }
            HookEventKind::KeyDown { .. }
            | HookEventKind::MouseDown { .. }
            | HookEventKind::Scroll { .. } => Decision::Interrupt,
            HookEventKind::KeyUp { .. }
            | HookEventKind::MouseUp { .. }
            | HookEventKind::MouseMove { .. } => Decision::Ignore,
        }
    }

    /// Fail-safe transition when the low-level hook loop fails or drops out.
    pub fn hooks_lost(&mut self, t: f64) -> Decision {
        let _ = self.on_event(&HookEvent {
            time_s: t,
            tag: 0,
            kind: HookEventKind::KeyDown {
                vk: VK_ESCAPE.0 as u32,
                scan: 0,
                injected: false,
            },
        });
        let decision = self.on_event(&HookEvent {
            time_s: t + 0.01,
            tag: 0,
            kind: HookEventKind::KeyDown {
                vk: VK_ESCAPE.0 as u32,
                scan: 0,
                injected: false,
            },
        });
        self.reason = Some("hooks_lost".into());
        decision
    }
}

/// Detects `Ctrl+Space` PTT hold/release and `Ctrl+Shift+Space` Live toggle from real keys.
#[derive(Debug, Default)]
pub struct HotkeyTracker {
    ctrl_down: bool,
    lctrl_down: bool,
    rctrl_down: bool,
    shift_down: bool,
    lshift_down: bool,
    rshift_down: bool,
    space_down: bool,
    ptt_active: bool,
}

impl HotkeyTracker {
    fn ctrl_held(&self) -> bool {
        self.ctrl_down || self.lctrl_down || self.rctrl_down
    }

    fn shift_held(&self) -> bool {
        self.shift_down || self.lshift_down || self.rshift_down
    }

    pub fn on_event(&mut self, event: &HookEvent) -> Option<HotkeyEvent> {
        if event.tag == EVENT_TAG {
            return None;
        }
        match event.kind {
            HookEventKind::KeyDown { vk, .. } => {
                if vk == VK_CONTROL.0 as u32 {
                    self.ctrl_down = true;
                    return None;
                }
                if vk == VK_LCONTROL.0 as u32 {
                    self.lctrl_down = true;
                    return None;
                }
                if vk == VK_RCONTROL.0 as u32 {
                    self.rctrl_down = true;
                    return None;
                }
                if vk == VK_SHIFT.0 as u32 {
                    self.shift_down = true;
                    return None;
                }
                if vk == VK_LSHIFT.0 as u32 {
                    self.lshift_down = true;
                    return None;
                }
                if vk == VK_RSHIFT.0 as u32 {
                    self.rshift_down = true;
                    return None;
                }
                if vk == VK_SPACE.0 as u32 && !self.space_down {
                    self.space_down = true;
                    if self.ctrl_held() && self.shift_held() {
                        return Some(HotkeyEvent::LiveToggle);
                    }
                    if self.ctrl_held() {
                        self.ptt_active = true;
                        return Some(HotkeyEvent::PttDown);
                    }
                }
            }
            HookEventKind::KeyUp { vk, .. } => {
                let mut ctrl_changed = false;
                if vk == VK_CONTROL.0 as u32 {
                    self.ctrl_down = false;
                    ctrl_changed = true;
                } else if vk == VK_LCONTROL.0 as u32 {
                    self.lctrl_down = false;
                    ctrl_changed = true;
                } else if vk == VK_RCONTROL.0 as u32 {
                    self.rctrl_down = false;
                    ctrl_changed = true;
                } else if vk == VK_SHIFT.0 as u32 {
                    self.shift_down = false;
                } else if vk == VK_LSHIFT.0 as u32 {
                    self.lshift_down = false;
                } else if vk == VK_RSHIFT.0 as u32 {
                    self.rshift_down = false;
                } else if vk == VK_SPACE.0 as u32 {
                    self.space_down = false;
                    if self.ptt_active {
                        self.ptt_active = false;
                        return Some(HotkeyEvent::PttUp);
                    }
                }
                if ctrl_changed && self.ptt_active && !self.ctrl_held() {
                    self.ptt_active = false;
                    return Some(HotkeyEvent::PttUp);
                }
            }
            _ => {}
        }
        None
    }
}
