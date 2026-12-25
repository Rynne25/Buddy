use crate::types::PsCmdlet;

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
