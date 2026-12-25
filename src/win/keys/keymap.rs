use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1,
    VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_NEXT,
    VK_NUMLOCK, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA,
    VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
    VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};

use super::MODIFIER_VKS;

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

