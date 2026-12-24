use std::path::PathBuf;
use std::process::Command;

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

use crate::types::{BuddyError, Result};

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        operation: PCWSTR,
        file: PCWSTR,
        parameters: PCWSTR,
        directory: PCWSTR,
        show_cmd: i32,
    ) -> isize;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn shell_execute_open(target: &str) -> Result<()> {
    let op = to_wide_null("open");
    let wide = to_wide_null(target);
    let rc = unsafe {
        ShellExecuteW(
            HWND(std::ptr::null_mut()),
            PCWSTR(op.as_ptr()),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL.0,
        )
    };
    if rc <= 32 {
        return Err(BuddyError::Input(format!(
            "ShellExecuteW failed with code {rc} for target"
        )));
    }
    Ok(())
}


fn system_root() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()))
}

fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

fn browser_candidates(kind: &str) -> Vec<PathBuf> {
    let pf = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()));
    let pf86 = PathBuf::from(
        std::env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:\\Program Files (x86)".into()),
    );
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let mut paths = Vec::new();
    if kind == "chrome" || kind == "browser" {
        paths.push(pf.join("Google\\Chrome\\Application\\chrome.exe"));
        paths.push(pf86.join("Google\\Chrome\\Application\\chrome.exe"));
        if let Some(ref la) = local {
            paths.push(la.join("Google\\Chrome\\Application\\chrome.exe"));
        }
    }
    if kind == "edge" || kind == "browser" {
        paths.push(pf86.join("Microsoft\\Edge\\Application\\msedge.exe"));
        paths.push(pf.join("Microsoft\\Edge\\Application\\msedge.exe"));
    }
    paths
}

fn spawn_absolute(path: &PathBuf) -> Result<()> {
    Command::new(path)
        .spawn()
        .map_err(|e| BuddyError::Input(format!("failed to launch {}: {e}", path.display())))?;
    Ok(())
}

/// Launches an allowlisted Windows application using absolute paths or `ms-settings:` URI.
/// Rejects arbitrary names to prevent `PATH` hijacking or shell evaluation.
pub fn open_known_app(name: &str) -> Result<()> {
    let key = name.trim().to_ascii_lowercase();
    let root = system_root();
    match key.as_str() {
        "calculator" | "calc" => spawn_absolute(&root.join("System32\\calc.exe")),
        "notepad" => spawn_absolute(&root.join("System32\\notepad.exe")),
        "explorer" | "files" | "file explorer" => spawn_absolute(&root.join("explorer.exe")),
        "paint" | "mspaint" => spawn_absolute(&root.join("System32\\mspaint.exe")),
        "taskmgr" | "task manager" => spawn_absolute(&root.join("System32\\Taskmgr.exe")),
        "powershell" => {
            spawn_absolute(&root.join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
        }
        "terminal" | "wt" => {
            let mut cands = Vec::new();
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                cands.push(PathBuf::from(local).join("Microsoft\\WindowsApps\\wt.exe"));
            }
            let path = first_existing(&cands)
                .ok_or_else(|| BuddyError::Input("Windows Terminal not installed".into()))?;
            spawn_absolute(&path)
        }
        "settings" => shell_execute_open("ms-settings:"),
        "browser" | "chrome" | "edge" => {
            let path = first_existing(&browser_candidates(&key))
                .ok_or_else(|| BuddyError::Input(format!("{key} executable not found")))?;
            spawn_absolute(&path)
        }
        _ => Err(BuddyError::Input(format!(
            "application '{name}' is not in the allowlist"
        ))),
    }
}

/// Validates that `url` uses strictly `http`, `https`, or `mailto` with no control characters.
pub fn validate_safe_url(url: &str) -> Result<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(BuddyError::Input("empty url".into()));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(BuddyError::Input("url contains whitespace or control chars".into()));
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if host.is_empty() {
            return Err(BuddyError::Input("url missing host".into()));
        }
        return Ok(trimmed);
    }
    if let Some(rest) = lower.strip_prefix("mailto:")
        && !rest.is_empty()
    {
        return Ok(trimmed);
    }
    Err(BuddyError::Input(format!(
        "disallowed url scheme (only http, https, mailto permitted): {trimmed}"
    )))
}

/// Opens a validated `http`, `https`, or `mailto` URL directly via `ShellExecuteW`.
pub fn open_safe_url(url: &str) -> Result<()> {
    let safe = validate_safe_url(url)?;
    shell_execute_open(safe)
}

