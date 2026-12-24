mod tracker;

#[cfg(test)]
mod tests;

pub use tracker::{
    Decision, HookEvent, HookEventKind, HotkeyEvent, HotkeyTracker, KillSwitch,
    counts_as_user_input,
};

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG,
    MSLLHOOKSTRUCT, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::types::{BuddyError, MouseButton, Result};

pub const ESCAPE_KILL_WINDOW_S: f64 = 1.0;

const LLKHF_INJECTED_FLAG: u32 = 0x10;
const HOOK_READY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct HookState {
    events: Vec<HookEvent>,
    hotkeys: Vec<HotkeyEvent>,
    kill_switch: KillSwitch,
    tracker: HotkeyTracker,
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

