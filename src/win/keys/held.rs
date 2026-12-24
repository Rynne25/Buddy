use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::types::{MouseButton, Result};

use super::{MODIFIER_VKS, is_modifier_vk, key_input, mouse_button_input, send_inputs};

/// Returns the keyboard layout handle (`HKL`) of the current foreground window thread.
pub fn current_foreground_hkl() -> isize {
    unsafe {
        let fg = GetForegroundWindow();
        let tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        GetKeyboardLayout(tid).0 as isize
    }
}

/// Tracks synthetically held keys (paired with their press-time `HKL`) and mouse buttons.
/// Releases everything unconditionally on `Esc x2`, takeover, error, or `Drop`.
#[derive(Debug, Default)]
pub struct HeldLayout {
    keys: Vec<(VIRTUAL_KEY, isize)>,
    buttons: Vec<MouseButton>,
}

impl HeldLayout {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn hold_key(&mut self, vk: VIRTUAL_KEY) {
        self.hold_key_with_layout(vk, current_foreground_hkl());
    }

    pub fn hold_key_with_layout(&mut self, vk: VIRTUAL_KEY, hkl: isize) {
        if let Some((_, existing_hkl)) = self.keys.iter_mut().find(|(k, _)| *k == vk) {
            *existing_hkl = hkl;
        } else {
            self.keys.push((vk, hkl));
        }
    }

    pub fn release_key(&mut self, vk: VIRTUAL_KEY) -> bool {
        if let Some(pos) = self.keys.iter().position(|(k, _)| *k == vk) {
            self.keys.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn hold_button(&mut self, button: MouseButton) {
        if !self.buttons.contains(&button) {
            self.buttons.push(button);
        }
    }

    pub fn release_button(&mut self, button: MouseButton) -> bool {
        if let Some(pos) = self.buttons.iter().position(|b| *b == button) {
            self.buttons.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn held_keys(&self) -> Vec<(VIRTUAL_KEY, isize)> {
        self.keys.clone()
    }

    pub fn held_modifiers(&self) -> Vec<u16> {
        self.keys
            .iter()
            .filter_map(|(vk, _)| is_modifier_vk(vk.0).then_some(vk.0))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }

    /// Clears internal state unconditionally and returns LIFO key-up and mouse-up inputs.
    pub fn clear_and_build_release_inputs(&mut self) -> Vec<INPUT> {
        let keys = std::mem::take(&mut self.keys);
        let buttons = std::mem::take(&mut self.buttons);
        let mut out = Vec::with_capacity(keys.len() + buttons.len());
        for (vk, _hkl) in keys.into_iter().rev() {
            out.push(key_input(vk, true));
        }
        for button in buttons.into_iter().rev() {
            out.push(mouse_button_input(button, false));
        }
        out
    }

    /// Clears tracked state unconditionally even if `SendInput` partially fails.
    pub fn release_all(&mut self) -> Result<()> {
        let inputs = self.clear_and_build_release_inputs();
        if inputs.is_empty() {
            return Ok(());
        }
        send_inputs(&inputs).map(|_| ())
    }
}

impl Drop for HeldLayout {
    fn drop(&mut self) {
        if !self.is_empty() {
            let _ = self.release_all();
        }
    }
}

/// Returns true if any physical modifier key (Shift/Ctrl/Alt/Win) is currently down.
pub fn modifiers_held() -> bool {
    MODIFIER_VKS
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk as i32) < 0 })
}

/// Returns true if any modifier key is down that Buddy is not intentionally holding.
pub fn unexpected_modifiers_held(held: &HeldLayout) -> bool {
    let expected = held.held_modifiers();
    MODIFIER_VKS.iter().any(|&vk| {
        if expected.contains(&vk) {
            return false;
        }
        // Treat generic VK_SHIFT/CONTROL/MENU as covering their left/right twins.
        if (vk == 0xA0 || vk == 0xA1) && expected.contains(&VK_SHIFT.0) {
            return false;
        }
        if (vk == 0xA2 || vk == 0xA3) && expected.contains(&VK_CONTROL.0) {
            return false;
        }
        if (vk == 0xA4 || vk == 0xA5) && expected.contains(&VK_MENU.0) {
            return false;
        }
        unsafe { GetAsyncKeyState(vk as i32) < 0 }
    })
}

/// Identifies idle/IME/media/lock virtual keys that should not trigger false takeovers.
pub fn is_ime_or_idle_latch_vk(vk: u16) -> bool {
    if (0xC3..=0xDA).contains(&vk) {
        return false; // Skip gamepad range.
    }
    matches!(
        vk,
        0x13..=0x1F | 0x29..=0x2C | 0x2F | 0x5E..=0x5F | 0x7C..=0x9F | 0xA6..=0xB9
    )
}

/// Snapshots currently latched idle/IME/media keys before executing an action.
pub fn snapshot_latched_keys() -> Vec<u16> {
    let mut latched = Vec::new();
    for vk in 0x13u16..=0xB9u16 {
        if is_ime_or_idle_latch_vk(vk) && unsafe { GetAsyncKeyState(vk as i32) < 0 } {
            latched.push(vk);
        }
    }
    latched
}
