use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT, VK_SHIFT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG,
    MSLLHOOKSTRUCT, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::types::{BuddyError, MouseButton, Result};
use crate::win::keys::EVENT_TAG;

/// Time window in seconds for two Esc key-down events to trigger `KillAll`.
pub const ESCAPE_KILL_WINDOW_S: f64 = 1.0;

const LLKHF_INJECTED_FLAG: u32 = 0x10;
const HOOK_READY_TIMEOUT: Duration = Duration::from_secs(5);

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
struct HotkeyTracker {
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

    fn on_event(&mut self, event: &HookEvent) -> Option<HotkeyEvent> {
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

struct HookState {
    events: Vec<HookEvent>,
    hotkeys: Vec<HotkeyEvent>,
    kill_switch: KillSwitch,
    tracker: HotkeyTracker,
}

impl Default for HookState {
    fn default() -> Self {
        Self {
            events: Vec::new(),
            hotkeys: Vec::new(),
            kill_switch: KillSwitch::default(),
            tracker: HotkeyTracker::default(),
        }
    }
}

static STATE: OnceLock<Mutex<HookState>> = OnceLock::new();
static EPOCH: OnceLock<Instant> = OnceLock::new();
static USER_INPUT_COUNT: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicBool = AtomicBool::new(false);
static KILL_TRIGGERED: AtomicBool = AtomicBool::new(false);
static ACTIVE_TID: AtomicU32 = AtomicU32::new(0);

fn hook_state() -> &'static Mutex<HookState> {
    STATE.get_or_init(|| Mutex::new(HookState::default()))
}

fn now_s() -> f64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn record_event(event: HookEvent) {
    if counts_as_user_input(&event) {
        USER_INPUT_COUNT.fetch_add(1, Ordering::SeqCst);
    }
    if let Ok(mut st) = hook_state().lock() {
        if st.kill_switch.on_event(&event) == Decision::KillAll {
            KILL_TRIGGERED.store(true, Ordering::SeqCst);
        }
        if let Some(hk) = st.tracker.on_event(&event) {
            st.hotkeys.push(hk);
        }
        // Keep a bounded tail because the orchestrator only consumes hotkeys/user_input_count
        // unless a caller drains poll_events().
        if st.events.len() >= 512 {
            st.events.drain(..256);
        }
        st.events.push(event);
    }
}

enum Pumped {
    Msg,
    Quit,
    Failed,
}

unsafe extern "system" fn kb_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = (kb.flags.0 & LLKHF_INJECTED_FLAG) != 0;
        let msg = wparam.0 as u32;
        let kind = if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            Some(HookEventKind::KeyDown {
                vk: kb.vkCode,
                scan: kb.scanCode,
                injected,
            })
        } else if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            Some(HookEventKind::KeyUp {
                vk: kb.vkCode,
                scan: kb.scanCode,
                injected,
            })
        } else {
            None
        };
        if let Some(kind) = kind {
            record_event(HookEvent {
                time_s: now_s(),
                tag: kb.dwExtraInfo,
                kind,
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;
        let kind = match msg {
            WM_LBUTTONDOWN => Some(HookEventKind::MouseDown {
                button: MouseButton::Left,
            }),
            WM_LBUTTONUP => Some(HookEventKind::MouseUp {
                button: MouseButton::Left,
            }),
            WM_RBUTTONDOWN => Some(HookEventKind::MouseDown {
                button: MouseButton::Right,
            }),
            WM_RBUTTONUP => Some(HookEventKind::MouseUp {
                button: MouseButton::Right,
            }),
            WM_MBUTTONDOWN | WM_XBUTTONDOWN => Some(HookEventKind::MouseDown {
                button: MouseButton::Middle,
            }),
            WM_MBUTTONUP | WM_XBUTTONUP => Some(HookEventKind::MouseUp {
                button: MouseButton::Middle,
            }),
            WM_MOUSEMOVE => Some(HookEventKind::MouseMove {
                x: ms.pt.x,
                y: ms.pt.y,
            }),
            WM_MOUSEWHEEL => Some(HookEventKind::Scroll {
                dx: 0,
                dy: ((ms.mouseData >> 16) as i16) as i32,
            }),
            WM_MOUSEHWHEEL => Some(HookEventKind::Scroll {
                dx: ((ms.mouseData >> 16) as i16) as i32,
                dy: 0,
            }),
            _ => None,
        };
        if let Some(kind) = kind {
            record_event(HookEvent {
                time_s: now_s(),
                tag: ms.dwExtraInfo,
                kind,
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn mark_hooks_lost() {
    LOST.store(true, Ordering::SeqCst);
    KILL_TRIGGERED.store(true, Ordering::SeqCst);
    if let Ok(mut st) = hook_state().lock() {
        let _ = st.kill_switch.hooks_lost(now_s());
    }
}

fn run_hook_thread(ready_tx: mpsc::Sender<std::result::Result<u32, String>>) {
    let tid = unsafe { GetCurrentThreadId() };
    let hmod = match unsafe { GetModuleHandleW(None) } {
        Ok(m) => Some(m.into()),
        Err(e) => {
            let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {e}")));
            return;
        }
    };

    let kb_hook: HHOOK = match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook_proc), hmod, 0) } {
        Ok(h) => h,
        Err(e) => {
            let _ = ready_tx.send(Err(format!("WH_KEYBOARD_LL install failed: {e}")));
            return;
        }
    };

    let mouse_hook: HHOOK =
        match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hmod, 0) } {
            Ok(h) => h,
            Err(e) => {
                // Roll back the keyboard hook so we never leave a dangling global hook.
                let _ = unsafe { UnhookWindowsHookEx(kb_hook) };
                let _ = ready_tx.send(Err(format!("WH_MOUSE_LL install failed: {e}")));
                return;
            }
        };

    ACTIVE_TID.store(tid, Ordering::SeqCst);
    let _ = ready_tx.send(Ok(tid));

    let mut msg = MSG::default();
    loop {
        let pumped = match unsafe { GetMessageW(&mut msg, Option::<HWND>::None, 0, 0).0 } {
            0 => Pumped::Quit,
            -1 => Pumped::Failed,
            _ => Pumped::Msg,
        };
        match pumped {
            Pumped::Msg => unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            },
            Pumped::Quit => break,
            Pumped::Failed => {
                mark_hooks_lost();
                break;
            }
        }
    }

    unsafe {
        let _ = UnhookWindowsHookEx(mouse_hook);
        let _ = UnhookWindowsHookEx(kb_hook);
    }
    ACTIVE_TID.store(0, Ordering::SeqCst);
}

/// Dedicated OS thread hosting Win32 `WH_KEYBOARD_LL` + `WH_MOUSE_LL` hooks.
/// Stops cleanly on drop via `PostThreadMessageW(WM_QUIT)`.
pub struct InputMonitor {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

impl InputMonitor {
    pub fn start() -> Result<Self> {
        let _ = EPOCH.get_or_init(Instant::now);
        LOST.store(false, Ordering::SeqCst);
        KILL_TRIGGERED.store(false, Ordering::SeqCst);
        USER_INPUT_COUNT.store(0, Ordering::SeqCst);
        if let Ok(mut st) = hook_state().lock() {
            *st = HookState::default();
        }

        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("buddy-input-monitor".to_string())
            .spawn(move || run_hook_thread(tx))
            .map_err(|e| BuddyError::Input(format!("failed to spawn hook thread: {e}")))?;

        let thread_id = match rx.recv_timeout(HOOK_READY_TIMEOUT) {
            Ok(Ok(tid)) => tid,
            Ok(Err(msg)) => {
                let _ = handle.join();
                return Err(BuddyError::Input(msg));
            }
            Err(_) => {
                let tid = ACTIVE_TID.load(Ordering::SeqCst);
                if tid != 0 {
                    let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
                }
                return Err(BuddyError::Input("input monitor thread timed out starting".into()));
            }
        };

        Ok(Self {
            thread_id,
            handle: Some(handle),
        })
    }

    pub fn poll_events(&self) -> Vec<HookEvent> {
        hook_state()
            .lock()
            .map(|mut st| std::mem::take(&mut st.events))
            .unwrap_or_default()
    }

    pub fn hotkey_events(&self) -> Vec<HotkeyEvent> {
        hook_state()
            .lock()
            .map(|mut st| std::mem::take(&mut st.hotkeys))
            .unwrap_or_default()
    }

    /// Returns `u64::MAX` when hooks are lost so takeover checks fail safe.
    pub fn user_input_count(&self) -> u64 {
        if self.is_lost() {
            u64::MAX
        } else {
            USER_INPUT_COUNT.load(Ordering::SeqCst)
        }
    }

    pub fn is_lost(&self) -> bool {
        LOST.load(Ordering::SeqCst)
    }

    pub fn takeover_triggered(&self, since_count: u64) -> bool {
        self.is_lost() || self.user_input_count() > since_count
    }

    pub fn escape_kill_triggered(&self) -> bool {
        self.is_lost() || KILL_TRIGGERED.load(Ordering::SeqCst)
    }

    pub fn clear_kill(&self) {
        KILL_TRIGGERED.store(false, Ordering::SeqCst);
        if let Ok(mut st) = hook_state().lock() {
            st.kill_switch.reset();
        }
    }
}

impl Drop for InputMonitor {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_down(time_s: f64, tag: usize, vk: u32) -> HookEvent {
        HookEvent {
            time_s,
            tag,
            kind: HookEventKind::KeyDown {
                vk,
                scan: 0,
                injected: tag != 0,
            },
        }
    }

    fn key_up(time_s: f64, tag: usize, vk: u32) -> HookEvent {
        HookEvent {
            time_s,
            tag,
            kind: HookEventKind::KeyUp {
                vk,
                scan: 0,
                injected: tag != 0,
            },
        }
    }

    #[test]
    fn kill_switch_escape_windows_and_synthetic_filter() {
        let mut ks = KillSwitch::default();
        let esc = VK_ESCAPE.0 as u32;

        // Synthetic Buddy events are ignored completely.
        assert_eq!(ks.on_event(&key_down(0.1, EVENT_TAG, esc)), Decision::Ignore);
        assert_eq!(ks.on_event(&key_down(0.2, EVENT_TAG, esc)), Decision::Ignore);

        // Single Escape interrupts and arms kill window.
        assert_eq!(ks.on_event(&key_down(1.0, 0, esc)), Decision::Interrupt);
        // KeyUp / MouseUp / MouseMove are ignored.
        assert_eq!(ks.on_event(&key_up(1.1, 0, esc)), Decision::Ignore);
        assert_eq!(
            ks.on_event(&HookEvent {
                time_s: 1.2,
                tag: 0,
                kind: HookEventKind::MouseMove { x: 10, y: 20 },
            }),
            Decision::Ignore
        );

        // Second Escape > 1.0 s later does NOT trigger KillAll, only Interrupt + re-arm.
        assert_eq!(ks.on_event(&key_down(2.5, 0, esc)), Decision::Interrupt);

        // Second Escape <= 1.0 s later triggers KillAll.
        assert_eq!(ks.on_event(&key_down(3.4, 0, esc)), Decision::KillAll);
        assert_eq!(ks.reason.as_deref(), Some("escape_x2"));

        // Non-Esc real press/scroll triggers Interrupt.
        assert_eq!(
            ks.on_event(&key_down(4.0, 0, b'A' as u32)),
            Decision::Interrupt
        );
        assert_eq!(
            ks.on_event(&HookEvent {
                time_s: 4.1,
                tag: 0,
                kind: HookEventKind::Scroll { dx: 0, dy: 120 },
            }),
            Decision::Interrupt
        );
    }

    #[test]
    fn kill_switch_hooks_lost_forces_kill_all() {
        let mut ks = KillSwitch::default();
        assert_eq!(ks.hooks_lost(10.0), Decision::KillAll);
        assert_eq!(ks.reason.as_deref(), Some("hooks_lost"));
    }

    #[test]
    fn hotkey_tracker_detects_ptt_and_live_toggle() {
        let mut tr = HotkeyTracker::default();
        // Ctrl+Space down/up -> PttDown, PttUp (synthetic ignored).
        assert_eq!(tr.on_event(&key_down(0.0, EVENT_TAG, VK_LCONTROL.0 as u32)), None);
        assert_eq!(tr.on_event(&key_down(0.1, 0, VK_LCONTROL.0 as u32)), None);
        assert_eq!(
            tr.on_event(&key_down(0.2, 0, VK_SPACE.0 as u32)),
            Some(HotkeyEvent::PttDown)
        );
        // Repeat Space down while held does not re-emit.
        assert_eq!(tr.on_event(&key_down(0.3, 0, VK_SPACE.0 as u32)), None);
        assert_eq!(
            tr.on_event(&key_up(0.4, 0, VK_SPACE.0 as u32)),
            Some(HotkeyEvent::PttUp)
        );
        // Ctrl+Shift+Space -> LiveToggle.
        assert_eq!(tr.on_event(&key_down(0.5, 0, VK_LSHIFT.0 as u32)), None);
        assert_eq!(
            tr.on_event(&key_down(0.6, 0, VK_SPACE.0 as u32)),
            Some(HotkeyEvent::LiveToggle)
        );
        assert_eq!(tr.on_event(&key_up(0.7, 0, VK_SPACE.0 as u32)), None);
        assert_eq!(tr.on_event(&key_up(0.8, 0, VK_LSHIFT.0 as u32)), None);
        assert_eq!(tr.on_event(&key_up(0.9, 0, VK_LCONTROL.0 as u32)), None);
    }

    #[test]
    fn hotkey_tracker_holds_ptt_when_one_ctrl_released() {
        let mut tr = HotkeyTracker::default();
        assert_eq!(tr.on_event(&key_down(0.0, 0, VK_LCONTROL.0 as u32)), None);
        assert_eq!(tr.on_event(&key_down(0.1, 0, VK_RCONTROL.0 as u32)), None);
        assert_eq!(
            tr.on_event(&key_down(0.2, 0, VK_SPACE.0 as u32)),
            Some(HotkeyEvent::PttDown)
        );
        // Releasing right Ctrl while left Ctrl stays held must not end PTT.
        assert_eq!(tr.on_event(&key_up(0.3, 0, VK_RCONTROL.0 as u32)), None);
        // Releasing left Ctrl ends PTT.
        assert_eq!(
            tr.on_event(&key_up(0.4, 0, VK_LCONTROL.0 as u32)),
            Some(HotkeyEvent::PttUp)
        );
    }

    #[test]
    fn hotkey_tracker_tracks_left_and_right_shift_independently() {
        let mut tr = HotkeyTracker::default();
        assert_eq!(tr.on_event(&key_down(0.0, 0, VK_RCONTROL.0 as u32)), None);
        assert_eq!(tr.on_event(&key_down(0.1, 0, VK_LSHIFT.0 as u32)), None);
        assert_eq!(tr.on_event(&key_down(0.2, 0, VK_RSHIFT.0 as u32)), None);
        assert_eq!(tr.on_event(&key_up(0.3, 0, VK_LSHIFT.0 as u32)), None);
        assert_eq!(
            tr.on_event(&key_down(0.4, 0, VK_SPACE.0 as u32)),
            Some(HotkeyEvent::LiveToggle)
        );
    }
}
