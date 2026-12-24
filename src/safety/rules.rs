use std::collections::BTreeSet;

use crate::types::{DesktopAction, PsCmdlet, RiskCategory};

use super::shell::validate_url;

pub(super) const TERMINAL_OR_IDE_EXES: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "conhost",
    "windowsterminal",
    "wt",
    "wsl",
    "bash",
    "sh",
    "putty",
    "mintty",
    "openconsole",
    "alacritty",
    "wezterm",
    "kitty",
    "warp",
    "hyper",
    "tabby",
    "code",
    "code - insiders",
    "vscodium",
    "cursor",
    "windsurf",
    "zed",
    "idea64",
    "pycharm64",
    "webstorm64",
];

pub(super) const MESSENGER_EXES: &[&str] = &[
    "whatsapp",
    "telegram",
    "signal",
    "slack",
    "discord",
    "teams",
    "ms-teams",
    "messenger",
    "zalo",
    "wechat",
    "viber",
    "skype",
    "zoom",
    "lark",
    "feishu",
    "line",
];

pub(super) const MAIL_EXES: &[&str] = &["outlook", "olk", "thunderbird", "hxoutlook", "spark", "airmail"];

pub(super) const SENSITIVE_LAUNCH_EXES: &[&str] = &[
    "cmd",
    "powershell",
    "pwsh",
    "regedit",
    "reg",
    "diskpart",
    "bcdedit",
    "wmic",
    "mshta",
    "rundll32",
    "vssadmin",
    "sc",
];

pub(super) fn normalize_exe_stem(exe_name: &str) -> String {
    let base = exe_name
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

/// Returns true if `exe_name` is a known password manager, UAC prompt, or Windows Security UI.
/// Delegates to `win::privacy` so stem-prefix matching stays unified across capture and safety.
pub fn is_password_manager_exe(exe_name: &str) -> bool {
    crate::win::privacy::is_protected_app(exe_name, "")
}

pub fn is_terminal_or_ide(exe_name: &str) -> bool {
    let stem = normalize_exe_stem(exe_name);
    TERMINAL_OR_IDE_EXES.contains(&stem.as_str())
}

pub fn is_messenger(exe_name: &str) -> bool {
    let stem = normalize_exe_stem(exe_name);
    MESSENGER_EXES.contains(&stem.as_str())
}

pub fn is_mail_client(exe_name: &str) -> bool {
    let stem = normalize_exe_stem(exe_name);
    MAIL_EXES.contains(&stem.as_str())
}

pub fn is_file_manager(exe_name: &str) -> bool {
    normalize_exe_stem(exe_name) == "explorer"
}

pub(super) fn is_safe_http_url(url: &str) -> bool {
    if validate_url(url).is_err() {
        return false;
    }
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub(super) fn normalize_key_name(key: &str) -> String {
    match key.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "lctrl" | "rctrl" | "leftctrl" | "rightctrl" | "leftcontrol"
        | "rightcontrol" => "ctrl".to_string(),
        "alt" | "option" | "menu" | "lalt" | "ralt" | "leftalt" | "rightalt" | "altgr" => {
            "alt".to_string()
        }
        "shift" | "lshift" | "rshift" | "leftshift" | "rightshift" => "shift".to_string(),
        "win" | "windows" | "lwin" | "rwin" | "leftwin" | "rightwin" | "meta" | "super" | "cmd" => {
            "win".to_string()
        }
        "del" | "delete" => "delete".to_string(),
        "esc" | "escape" => "escape".to_string(),
        "return" | "enter" => "enter".to_string(),
        "pgup" | "pageup" => "pageup".to_string(),
        "pgdn" | "pagedown" => "pagedown".to_string(),
        "spacebar" | "space" => "space".to_string(),
        other => other.to_string(),
    }
}

pub(super) fn is_modifier(norm_key: &str) -> bool {
    matches!(norm_key, "ctrl" | "alt" | "shift" | "win")
}

/// Tracks held modifier keys so separate `HoldKey` + `KeyPress`/`Type` evaluate as a full combo.
#[derive(Debug, Clone, Default)]
pub struct HeldTracker {
    held: BTreeSet<String>,
}

impl HeldTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn hold(&mut self, key: &str) {
        let norm = normalize_key_name(key);
        if !norm.is_empty() {
            self.held.insert(norm);
        }
    }

    pub fn release(&mut self, key: &str) {
        let norm = normalize_key_name(key);
        self.held.remove(&norm);
    }

    pub fn release_all(&mut self) {
        self.held.clear();
    }

    pub fn has_modifier(&self, m: &str) -> bool {
        self.held.contains(m)
    }

    pub fn active_modifiers(&self) -> Vec<String> {
        ["ctrl", "alt", "shift", "win"]
            .iter()
            .filter(|m| self.held.contains(**m))
            .map(|m| (*m).to_string())
            .collect()
    }

    pub fn observe_action(&mut self, action: &DesktopAction) {
        match action {
            DesktopAction::HoldKey { key } => self.hold(key),
            DesktopAction::ReleaseKey { key } => self.release(key),
            DesktopAction::ReleaseAll | DesktopAction::Stop => self.release_all(),
            _ => {}
        }
    }

    /// Combines currently held modifiers with explicit `keys` in canonical order (`ctrl, alt, shift, win, ...`).
    pub fn combine_chord(&self, keys: &[String]) -> Vec<String> {
        let mut mods = BTreeSet::new();
        let mut regulars = Vec::new();
        for m in &self.held {
            if is_modifier(m) {
                mods.insert(m.clone());
            }
        }
        for k in keys {
            let norm = normalize_key_name(k);
            if norm.is_empty() {
                continue;
            }
            if is_modifier(&norm) {
                mods.insert(norm);
            } else if !regulars.contains(&norm) {
                regulars.push(norm);
            }
        }
        let mut out = Vec::with_capacity(mods.len() + regulars.len());
        for m in ["ctrl", "alt", "shift", "win"] {
            if mods.contains(m) {
                out.push(m.to_string());
            }
        }
        out.extend(regulars);
        out
    }
}

pub(super) fn contains_line_break(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\n' | '\r' | '\x03' | '\x0b' | '\x0c' | '\x1c'..='\x1e' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
    })
}

pub(super) fn classify_chord(chord: &[String], active_app: &str) -> (RiskCategory, &'static str, bool) {
    let has = |k: &str| chord.iter().any(|c| c == k);
    let ctrl = has("ctrl");
    let alt = has("alt");
    let shift = has("shift");
    let win = has("win");
    let non_mod_count = chord.iter().filter(|k| !is_modifier(k)).count();

    if (alt && has("f4")) || (ctrl && (has("w") || has("q") || has("f4"))) || (win && has("q")) {
        return (
            RiskCategory::CloseWindow,
            "closing window or tab may lose unsaved work",
            false,
        );
    }
    if shift && has("delete") {
        return (
            RiskCategory::Delete,
            "Shift+Delete permanently deletes items",
            true,
        );
    }
    if has("delete") && !ctrl && !alt && is_file_manager(active_app) {
        return (
            RiskCategory::Delete,
            "Delete removes files in Explorer",
            false,
        );
    }
    if (ctrl && has("enter"))
        || (alt && has("s"))
        || (ctrl && shift && has("d") && is_mail_client(active_app))
    {
        return (
            RiskCategory::SendMessage,
            "shortcut sends email, message, or form",
            false,
        );
    }
    if win && (has("r") || has("l") || has("x")) {
        return (
            RiskCategory::InstallOrSystem,
            "Windows system shortcut (Run/Lock/Power menu)",
            true,
        );
    }
    if has("enter") && is_terminal_or_ide(active_app) {
        return (
            RiskCategory::InstallOrSystem,
            "Enter executes a command in terminal or IDE",
            true,
        );
    }
    if has("enter") && !ctrl && !alt && is_messenger(active_app) {
        return (
            RiskCategory::SendMessage,
            "Enter sends a chat message",
            false,
        );
    }
    if ctrl && has("v") && is_terminal_or_ide(active_app) {
        return (
            RiskCategory::InstallOrSystem,
            "pasting into terminal or IDE may execute commands",
            true,
        );
    }
    if non_mod_count == 0 && !chord.is_empty() {
        return (RiskCategory::None, "", false);
    }
    (RiskCategory::None, "", false)
}

pub(super) fn is_safe_nav_chord(chord: &[String]) -> bool {
    let has = |k: &str| chord.iter().any(|c| c == k);
    let ctrl = has("ctrl");
    let alt = has("alt");
    let shift = has("shift");
    let win = has("win");
    if win {
        return false;
    }
    let single_nav = !ctrl
        && !alt
        && chord.iter().all(|k| {
            matches!(
                k.as_str(),
                "shift"
                    | "tab"
                    | "escape"
                    | "left"
                    | "right"
                    | "up"
                    | "down"
                    | "home"
                    | "end"
                    | "pageup"
                    | "pagedown"
                    | "volumeup"
                    | "volumedown"
                    | "volumemute"
                    | "mediaplaypause"
            )
        });
    if single_nav && !chord.is_empty() {
        return true;
    }
    if ctrl && !alt && !shift {
        return chord.iter().any(|k| {
            matches!(
                k.as_str(),
                "l" | "t" | "f" | "c" | "a" | "z" | "y" | "r" | "+" | "-" | "=" | "tab"
                    | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"
            )
        });
    }
    if ctrl && shift && !alt {
        return has("tab") || has("t");
    }
    if alt && !ctrl && !shift {
        return has("tab") || has("left") || has("right");
    }
    false
}

pub(super) fn is_safe_tainted_ps_cmdlet(cmd: &PsCmdlet) -> bool {
    matches!(
        cmd,
        PsCmdlet::GetDate
            | PsCmdlet::GetVolume
            | PsCmdlet::GetProcess { .. }
            | PsCmdlet::GetService { .. }
            | PsCmdlet::GetNetIpAddress
            | PsCmdlet::GetComputerInfo
    )
}
