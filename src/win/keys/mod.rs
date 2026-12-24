mod held;

#[cfg(test)]
mod tests;

pub use held::{
    HeldLayout, current_foreground_hkl, is_ime_or_idle_latch_vk, modifiers_held,
    snapshot_latched_keys, unexpected_modifiers_held,
};

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK,
    VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT,
    VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT, VK_NUMLOCK, VK_OEM_1,
    VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS,
    VK_OEM_PERIOD, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU,
    VK_RSHIFT, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP, VK_VOLUME_DOWN,
    VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetForegroundWindow, GetSystemMetrics, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::types::{BuddyError, MouseButton, Result};

/// Tag stamped in `dwExtraInfo` on every synthetic input event sent by Buddy.
pub const EVENT_TAG: usize = 0x05C7_D1FE;

/// L/R Shift, Ctrl, Alt, and Win virtual-key codes.
pub const MODIFIER_VKS: [u16; 8] = [0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C];

/// Maximum characters accepted by a single `type_unicode_text` call (~15 s at 15 ms/char).
pub const MAX_TYPE_CHARS: usize = 1000;

/// Per-character pause preventing Windows 11 Notepad dropped/repeated characters.
const TYPE_CHAR_PAUSE: Duration = Duration::from_millis(15);

/// Maps a physical pixel `(px, py)` inside virtual desktop `(vx, vy, vw, vh)` to
/// `SendInput` absolute coordinates `[0, 65535]` using pixel-center rounding.
pub fn to_abs_virtual(px: i32, py: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> (i32, i32) {
    (axis_to_abs(px, vx, vw), axis_to_abs(py, vy, vh))
}

fn axis_to_abs(pixel: i32, origin: i32, size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    let rel = (pixel.saturating_sub(origin)).clamp(0, size - 1);
    let scaled = (((rel as f64 + 0.5) * 65536.0 / size as f64) - 0.5).ceil() as i32;
    scaled.clamp(0, 65535)
}

/// Returns `(vx, vy, vw, vh)` for the current Win32 virtual desktop.
pub fn virtual_desktop_bounds() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// Returns true for virtual keys that require `KEYEVENTF_EXTENDEDKEY`.
pub fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0xA3 | 0xA5 | 0xAD..=0xAF
    )
}

/// Returns true for generic or L/R modifier virtual keys.
pub fn is_modifier_vk(vk: u16) -> bool {
    MODIFIER_VKS.contains(&vk) || vk == VK_SHIFT.0 || vk == VK_CONTROL.0 || vk == VK_MENU.0
}

/// Maps a human-friendly key name to a Windows `VIRTUAL_KEY`.
pub fn map_key_name(name: &str) -> Option<VIRTUAL_KEY> {
    let key = name.trim().to_ascii_lowercase();
    let vk = match key.as_str() {
        "ctrl" | "control" | "primary" | "lctrl" | "lcontrol" => VK_LCONTROL,
        "rctrl" | "rcontrol" => VK_RCONTROL,
        "alt" | "option" | "lalt" => VK_LMENU,
        "ralt" => VK_RMENU,
        "shift" | "lshift" => VK_LSHIFT,
        "rshift" => VK_RSHIFT,
        "win" | "meta" | "super" | "cmd" | "lwin" => VK_LWIN,
        "rwin" => VK_RWIN,
        "enter" | "return" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "tab" => VK_TAB,
        "space" | "spacebar" => VK_SPACE,
        "backspace" | "bs" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" | "ins" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pgup" | "pageup" | "page_up" => VK_PRIOR,
        "pgdn" | "pagedown" | "page_down" => VK_NEXT,
        "left" | "arrowleft" => VK_LEFT,
        "up" | "arrowup" => VK_UP,
        "right" | "arrowright" => VK_RIGHT,
        "down" | "arrowdown" => VK_DOWN,
        "capslock" | "caps" => VK_CAPITAL,
        "numlock" => VK_NUMLOCK,
        "scrolllock" => VK_SCROLL,
        "printscreen" | "prtsc" => VK_SNAPSHOT,
        "pause" => VK_PAUSE,
        "volumeup" | "volume_up" => VK_VOLUME_UP,
        "volumedown" | "volume_down" => VK_VOLUME_DOWN,
        "volumemute" | "volume_mute" | "mute" => VK_VOLUME_MUTE,
        other => {
            if let Some(num) = other.strip_prefix('f')
                && let Ok(n) = num.parse::<u16>()
                && (1..=12).contains(&n)
            {
                return Some(VIRTUAL_KEY(VK_F1.0 + n - 1));
            }
            let mut chars = other.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            match ch {
                'a'..='z' => VIRTUAL_KEY(ch.to_ascii_uppercase() as u16),
                '0'..='9' => VIRTUAL_KEY(ch as u16),
                '-' => VK_OEM_MINUS,
                '=' | '+' => VK_OEM_PLUS,
                ',' => VK_OEM_COMMA,
                '.' => VK_OEM_PERIOD,
                ';' => VK_OEM_1,
                '/' => VK_OEM_2,
                '`' => VK_OEM_3,
                '[' => VK_OEM_4,
                '\\' => VK_OEM_5,
                ']' => VK_OEM_6,
                '\'' => VK_OEM_7,
                _ => return None,
            }
        }
    };
    Some(vk)
}

/// Returns true for system/reserved shortcuts Buddy must never inject synthetically.
pub fn is_blocked_shortcut(vks: &[VIRTUAL_KEY]) -> bool {
    let has_ctrl = vks
        .iter()
        .any(|k| matches!(*k, VK_CONTROL | VK_LCONTROL | VK_RCONTROL));
    let has_alt = vks
        .iter()
        .any(|k| matches!(*k, VK_MENU | VK_LMENU | VK_RMENU));
    let has_win = vks.iter().any(|k| matches!(*k, VK_LWIN | VK_RWIN));
    let has_space = vks.contains(&VK_SPACE);
    has_win || (has_ctrl && has_alt) || (has_ctrl && has_space)
}

/// Builds a tagged keyboard `INPUT` event for a virtual key.
pub fn key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if is_extended_vk(vk.0) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    }
}

/// Builds a tagged absolute virtual-desktop mouse move `INPUT`.
pub fn mouse_move_input(px: i32, py: i32, vx: i32, vy: i32, vw: i32, vh: i32) -> INPUT {
    let (ax, ay) = to_abs_virtual(px, py, vx, vy, vw, vh);
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: ax,
                dy: ay,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_ABSOLUTE,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    }
}

/// Builds a tagged mouse button down or up `INPUT`.
pub fn mouse_button_input(button: MouseButton, down: bool) -> INPUT {
    let flags = match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: EVENT_TAG,
            },
        },
    }
}

/// Builds tagged wheel scroll `INPUT` records (`dy` vertical, `dx` horizontal).
pub fn mouse_wheel_input(dx: i32, dy: i32) -> Vec<INPUT> {
    let mut out = Vec::with_capacity(2);
    if dy != 0 {
        out.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: dy as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        });
    }
    if dx != 0 {
        out.push(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: dx as u32,
                    dwFlags: MOUSEEVENTF_HWHEEL,
                    time: 0,
                    dwExtraInfo: EVENT_TAG,
                },
            },
        });
    }
    out
}

/// Dispatches `inputs` via Win32 `SendInput`, failing if fewer records were injected.
pub fn send_inputs(inputs: &[INPUT]) -> Result<u32> {
    if inputs.is_empty() {
        return Ok(0);
    }
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(BuddyError::Input(format!(
            "SendInput sent {sent}/{} events (blocked by UIPI or desktop state)",
            inputs.len()
        )));
    }
    Ok(sent)
}


/// Encodes UTF-16 code units individually so surrogate pairs (emoji) work cleanly.
pub fn build_unicode_char_inputs(ch: char) -> Vec<INPUT> {
    match ch {
        '\r' => Vec::new(),
        '\n' => vec![key_input(VK_RETURN, false), key_input(VK_RETURN, true)],
        '\t' => vec![key_input(VK_TAB, false), key_input(VK_TAB, true)],
        c => {
            let mut buf = [0u16; 2];
            let units = c.encode_utf16(&mut buf);
            let mut out = Vec::with_capacity(units.len() * 2);
            for &unit in units.iter() {
                out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: EVENT_TAG,
                        },
                    },
                });
                out.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: EVENT_TAG,
                        },
                    },
                });
            }
            out
        }
    }
}

/// Checks whether `front` equals `expected_hwnd` or shares the same top-level root.
pub(crate) fn hwnd_matches_expected(front: HWND, expected_hwnd: isize) -> bool {
    if front.0.is_null() || expected_hwnd == 0 {
        return false;
    }
    if front.0 as isize == expected_hwnd {
        return true;
    }
    let root = unsafe { GetAncestor(front, GA_ROOT) };
    !root.0.is_null() && root.0 as isize == expected_hwnd
}

/// Types `text` one character at a time (`15 ms` pause, `1000`-char cap).
/// Re-checks `cancel_flag` and `GetForegroundWindow()` before every character.
pub fn type_unicode_text(
    text: &str,
    expected_hwnd: isize,
    cancel_flag: &AtomicBool,
) -> Result<usize> {
    if expected_hwnd == 0 {
        return Err(BuddyError::Input("missing expected foreground hwnd".into()));
    }
    let total_chars = text.chars().count();
    if total_chars > MAX_TYPE_CHARS {
        return Err(BuddyError::Input(format!(
            "text exceeds {MAX_TYPE_CHARS}-char typing limit ({total_chars} chars)"
        )));
    }

    let mut typed = 0usize;
    let chars: Vec<char> = text.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err(BuddyError::Input(format!(
                "typing cancelled after {typed} chars"
            )));
        }
        let front = unsafe { GetForegroundWindow() };
        if !hwnd_matches_expected(front, expected_hwnd) {
            return Err(BuddyError::Input(format!(
                "foreground window changed after {typed} chars (got {:?}, expected {expected_hwnd:#x})",
                front.0 as isize
            )));
        }
        let inputs = build_unicode_char_inputs(ch);
        if !inputs.is_empty() {
            send_inputs(&inputs)?;
            typed += 1;
            if idx + 1 < chars.len() {
                let deadline = Instant::now() + TYPE_CHAR_PAUSE;
                while Instant::now() < deadline {
                    if cancel_flag.load(Ordering::SeqCst) {
                        return Err(BuddyError::Input(format!(
                            "typing cancelled after {typed} chars"
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(3));
                }
            }
        }
    }
    Ok(typed)
}
