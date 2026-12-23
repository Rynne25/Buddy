use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetParent, IsIconic, IsWindow,
    SW_RESTORE, SW_SHOWNORMAL, SetCursorPos, SetForegroundWindow, ShowWindow, WindowFromPoint,
};
use windows::core::PCWSTR;

use crate::types::{AxNode, BuddyError, ControlMode, DesktopAction, MouseButton, Result};
use crate::win::keys::{
    HeldLayout, hwnd_matches_expected, is_blocked_shortcut, key_input, map_key_name,
    mouse_button_input, mouse_move_input, mouse_wheel_input, send_inputs, type_unicode_text,
    unexpected_modifiers_held, virtual_desktop_bounds,
};
use crate::win::uia::{SECURE_BACKGROUND_FOCUS, UiaAct, perform_uia_act};

const FOREGROUND_POLL_DEADLINE: Duration = Duration::from_millis(400);
const CURSOR_RESTORE_DELAY: Duration = Duration::from_millis(50);
const DRIVE_MOVE_STEPS: usize = 12;
const DRIVE_STEP_DELAY: Duration = Duration::from_millis(8);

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

/// Verifies `expected_hwnd` is foreground, polling up to `400 ms` across transient focus gaps (`0`).
pub fn verify_foreground(expected_hwnd: isize) -> Result<()> {
    if expected_hwnd == 0 {
        return Err(BuddyError::Input("missing expected window handle".into()));
    }
    let deadline = Instant::now() + FOREGROUND_POLL_DEADLINE;
    loop {
        let front = unsafe { GetForegroundWindow() };
        if hwnd_matches_expected(front, expected_hwnd) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(BuddyError::Input(format!(
                "foreground mismatch (got {:#x}, expected {expected_hwnd:#x})",
                front.0 as isize
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Checks `WindowFromPoint` -> `GA_ROOT == hwnd`, walking up to 4 parents past caption nodes.
pub fn verify_hit_target(hwnd: isize, px: i32, py: i32) -> bool {
    if hwnd == 0 {
        return false;
    }
    let mut cur = unsafe { WindowFromPoint(POINT { x: px, y: py }) };
    if cur.0.is_null() {
        return false;
    }
    for _ in 0..=4 {
        if cur.0 as isize == hwnd {
            return true;
        }
        let root = unsafe { GetAncestor(cur, GA_ROOT) };
        if !root.0.is_null() && root.0 as isize == hwnd {
            return true;
        }
        match unsafe { GetParent(cur) } {
            Ok(parent) if !parent.0.is_null() && parent != cur => cur = parent,
            _ => break,
        }
    }
    false
}

fn find_hit_point(hwnd: isize, x: i32, y: i32, target_ax: Option<&AxNode>) -> Option<(i32, i32)> {
    if verify_hit_target(hwnd, x, y) {
        return Some((x, y));
    }
    let rect = target_ax?.rect;
    if rect.is_empty() {
        return None;
    }
    for &(fx, fy) in &[
        (0.5, 0.5),
        (0.25, 0.5),
        (0.75, 0.5),
        (0.12, 0.5),
        (0.5, 0.25),
        (0.5, 0.75),
    ] {
        let px = rect.x + (rect.w as f64 * fx) as i32;
        let py = rect.y + (rect.h as f64 * fy) as i32;
        if verify_hit_target(hwnd, px, py) {
            return Some((px, py));
        }
    }
    None
}

fn ensure_can_inject(expected_hwnd: isize, cancel: &AtomicBool, held: &HeldLayout) -> Result<()> {
    if cancel.load(Ordering::SeqCst) {
        return Err(BuddyError::Input("action cancelled".into()));
    }
    verify_foreground(expected_hwnd)?;
    if unexpected_modifiers_held(held) {
        return Err(BuddyError::Input(
            "physical modifier key is held; refusing synthetic input".into(),
        ));
    }
    Ok(())
}

fn drive_move_smooth(x: i32, y: i32, cancel: &AtomicBool, cursor_cb: &dyn Fn(i32, i32)) -> Result<()> {
    let mut start = POINT::default();
    let _ = unsafe { GetCursorPos(&mut start) };
    let (vx, vy, vw, vh) = virtual_desktop_bounds();
    for step in 1..=DRIVE_MOVE_STEPS {
        if cancel.load(Ordering::SeqCst) {
            return Err(BuddyError::Input("pointer move cancelled".into()));
        }
        let t = step as f64 / DRIVE_MOVE_STEPS as f64;
        let px = (start.x as f64 + (x - start.x) as f64 * t).round() as i32;
        let py = (start.y as f64 + (y - start.y) as f64 * t).round() as i32;
        send_inputs(&[mouse_move_input(px, py, vx, vy, vw, vh)])?;
        cursor_cb(px, py);
        if step < DRIVE_MOVE_STEPS {
            std::thread::sleep(DRIVE_STEP_DELAY);
        }
    }
    Ok(())
}

/// Returns the current physical cursor position in virtual-screen coordinates.
pub fn current_cursor_pos() -> Option<(i32, i32)> {
    let mut pt = POINT::default();
    unsafe { GetCursorPos(&mut pt) }.ok().map(|_| (pt.x, pt.y))
}

fn restore_cursor_if_saved(home: Option<POINT>) {
    if let Some(pt) = home {
        std::thread::sleep(CURSOR_RESTORE_DELAY);
        let _ = unsafe { SetCursorPos(pt.x, pt.y) };
    }
}

struct SendClickArgs<'a> {
    button: MouseButton,
    double: bool,
    px: i32,
    py: i32,
    save_restore: bool,
    drive_smooth: bool,
    cancel: &'a AtomicBool,
    cursor_cb: &'a dyn Fn(i32, i32),
}

fn send_click(args: SendClickArgs<'_>) -> Result<()> {
    let SendClickArgs {
        button,
        double,
        px,
        py,
        save_restore,
        drive_smooth,
        cancel,
        cursor_cb,
    } = args;
    let home = if save_restore {
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) }.ok().map(|_| pt)
    } else {
        None
    };

    if drive_smooth {
        drive_move_smooth(px, py, cancel, cursor_cb)?;
    } else {
        let (vx, vy, vw, vh) = virtual_desktop_bounds();
        send_inputs(&[mouse_move_input(px, py, vx, vy, vw, vh)])?;
        cursor_cb(px, py);
    }

    let mut clicks = vec![
        mouse_button_input(button, true),
        mouse_button_input(button, false),
    ];
    if double {
        clicks.push(mouse_button_input(button, true));
        clicks.push(mouse_button_input(button, false));
    }
    let res = send_inputs(&clicks).map(|_| ());
    restore_cursor_if_saved(home);
    res
}

fn try_smart_uia_click(hwnd: isize, node: &AxNode) -> Result<bool> {
    if node.is_password {
        return Err(BuddyError::Uia(SECURE_BACKGROUND_FOCUS.to_string()));
    }
    let act = if node.supports_invoke {
        UiaAct::Invoke
    } else if node.supports_toggle {
        UiaAct::Toggle
    } else if node.supports_select {
        UiaAct::Select
    } else if node.supports_expand {
        UiaAct::Expand
    } else {
        return Ok(false);
    };
    perform_uia_act(hwnd, node, act)
}

fn should_abort_fallback(err: &BuddyError) -> bool {
    let msg = err.to_string();
    msg.contains(SECURE_BACKGROUND_FOCUS) || msg.contains("stale_target")
}

/// Executes a `DesktopAction` under `Guide`, `Smart`, or `Drive` control mode.
pub fn execute_action(
    mode: ControlMode,
    action: &DesktopAction,
    expected_hwnd: isize,
    target_ax: Option<&AxNode>,
    cancel: &AtomicBool,
    held: &mut HeldLayout,
    cursor_cb: &dyn Fn(i32, i32),
) -> Result<String> {
    if mode == ControlMode::Guide {
        return match action {
            DesktopAction::Click { x, y, .. }
            | DesktopAction::DoubleClick { x, y, .. }
            | DesktopAction::Move { x, y } => {
                cursor_cb(*x, *y);
                Ok(format!("guide: pointed at ({x}, {y})"))
            }
            DesktopAction::Scroll { x, y, .. } => {
                if let (Some(px), Some(py)) = (x, y) {
                    cursor_cb(*px, *py);
                }
                Ok("guide: scroll target highlighted".into())
            }
            DesktopAction::Mark { x, y, w, h, label } => {
                cursor_cb(x + w / 2, y + h / 2);
                Ok(format!("guide: marked {label}"))
            }
            DesktopAction::Wait { ms } => {
                sleep_cancellable(*ms, cancel)?;
                Ok(format!("guide: waited {ms} ms"))
            }
            DesktopAction::Screenshot => Ok("guide: screenshot requested".into()),
            DesktopAction::Stop => Ok("guide: stopped".into()),
            _ => Ok("guide: visual-only mode, zero input posted".into()),
        };
    }

    match action {
        DesktopAction::Click {
            x,
            y,
            button,
            target_name,
        } => {
            if mode == ControlMode::Smart
                && *button == MouseButton::Left
                && let Some(node) = target_ax
            {
                match try_smart_uia_click(expected_hwnd, node) {
                    Ok(true) => {
                        let (cx, cy) = node.rect.center();
                        cursor_cb(cx, cy);
                        return Ok(format!(
                            "smart: uia acted on {}",
                            target_name.as_deref().unwrap_or(&node.name)
                        ));
                    }
                    Ok(false) => {}
                    Err(e) if should_abort_fallback(&e) => return Err(e),
                    Err(_) => {}
                }
            }
            ensure_can_inject(expected_hwnd, cancel, held)?;
            let (px, py) = find_hit_point(expected_hwnd, *x, *y, target_ax).ok_or_else(|| {
                BuddyError::Input(format!("hit target at ({x}, {y}) is not owned by {expected_hwnd:#x}"))
            })?;
            send_click(SendClickArgs {
                button: *button,
                double: false,
                px,
                py,
                save_restore: mode == ControlMode::Smart,
                drive_smooth: mode == ControlMode::Drive,
                cancel,
                cursor_cb,
            })?;
            Ok(format!("{mode:?}: clicked ({px}, {py})"))
        }
        DesktopAction::DoubleClick { x, y, .. } => {
            ensure_can_inject(expected_hwnd, cancel, held)?;
            let (px, py) = find_hit_point(expected_hwnd, *x, *y, target_ax).ok_or_else(|| {
                BuddyError::Input(format!("hit target at ({x}, {y}) is not owned by {expected_hwnd:#x}"))
            })?;
            send_click(SendClickArgs {
                button: MouseButton::Left,
                double: true,
                px,
                py,
                save_restore: mode == ControlMode::Smart,
                drive_smooth: mode == ControlMode::Drive,
                cancel,
                cursor_cb,
            })?;
            Ok(format!("{mode:?}: double-clicked ({px}, {py})"))
        }
        DesktopAction::Scroll { x, y, dx, dy } => {
            ensure_can_inject(expected_hwnd, cancel, held)?;
            let home = if mode == ControlMode::Smart && (x.is_some() || y.is_some()) {
                let mut pt = POINT::default();
                unsafe { GetCursorPos(&mut pt) }.ok().map(|_| pt)
            } else {
                None
            };
            if let (Some(px), Some(py)) = (x, y) {
                if !verify_hit_target(expected_hwnd, *px, *py) {
                    return Err(BuddyError::Input(format!(
                        "scroll target ({px}, {py}) is not owned by {expected_hwnd:#x}"
                    )));
                }
                if mode == ControlMode::Drive {
                    drive_move_smooth(*px, *py, cancel, cursor_cb)?;
                } else {
                    let (vx, vy, vw, vh) = virtual_desktop_bounds();
                    send_inputs(&[mouse_move_input(*px, *py, vx, vy, vw, vh)])?;
                    cursor_cb(*px, *py);
                }
            }
            let res = send_inputs(&mouse_wheel_input(*dx, *dy)).map(|_| ());
            restore_cursor_if_saved(home);
            res?;
            Ok(format!("{mode:?}: scrolled ({dx}, {dy})"))
        }
        DesktopAction::Move { x, y } => {
            ensure_can_inject(expected_hwnd, cancel, held)?;
            if mode == ControlMode::Drive {
                drive_move_smooth(*x, *y, cancel, cursor_cb)?;
            } else {
                let (vx, vy, vw, vh) = virtual_desktop_bounds();
                send_inputs(&[mouse_move_input(*x, *y, vx, vy, vw, vh)])?;
                cursor_cb(*x, *y);
            }
            Ok(format!("{mode:?}: moved to ({x}, {y})"))
        }
        DesktopAction::Type { text } => {
            if let Some(node) = target_ax
                && node.is_password
            {
                return Err(BuddyError::Input(SECURE_BACKGROUND_FOCUS.to_string()));
            }
            if mode == ControlMode::Smart
                && let Some(node) = target_ax
                && node.supports_value
            {
                match perform_uia_act(expected_hwnd, node, UiaAct::SetValue(text.clone())) {
                    Ok(true) => return Ok(format!("smart: set value ({} chars)", text.chars().count())),
                    Ok(false) => {}
                    Err(e) if should_abort_fallback(&e) => return Err(e),
                    Err(_) => {}
                }
            }
            ensure_can_inject(expected_hwnd, cancel, held)?;
            let typed = type_unicode_text(text, expected_hwnd, cancel)?;
            Ok(format!("{mode:?}: typed {typed} chars"))
        }
        DesktopAction::KeyPress { keys } => {
            if keys.is_empty() {
                return Err(BuddyError::Input("empty key list".into()));
            }
            let mut vks = Vec::with_capacity(keys.len());
            for name in keys {
                let vk = map_key_name(name)
                    .ok_or_else(|| BuddyError::Input(format!("unknown key: {name}")))?;
                vks.push(vk);
            }
            if is_blocked_shortcut(&vks) {
                return Err(BuddyError::Input(format!("blocked shortcut: {keys:?}")));
            }
            ensure_can_inject(expected_hwnd, cancel, held)?;
            let mut pressed = Vec::with_capacity(vks.len());
            for &vk in &vks {
                if let Err(err) = send_inputs(&[key_input(vk, false)]) {
                    // Roll back already-pressed chord keys in reverse order.
                    for &down_vk in pressed.iter().rev() {
                        let _ = send_inputs(&[key_input(down_vk, true)]);
                        held.release_key(down_vk);
                    }
                    return Err(err);
                }
                held.hold_key(vk);
                pressed.push(vk);
            }
            let mut first_err = None;
            for &vk in vks.iter().rev() {
                let res = send_inputs(&[key_input(vk, true)]);
                held.release_key(vk);
                if first_err.is_none()
                    && let Err(err) = res
                {
                    first_err = Some(err);
                }
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            Ok(format!("{mode:?}: pressed {keys:?}"))
        }
        DesktopAction::HoldKey { key } => {
            let vk = map_key_name(key)
                .ok_or_else(|| BuddyError::Input(format!("unknown key: {key}")))?;
            ensure_can_inject(expected_hwnd, cancel, held)?;
            send_inputs(&[key_input(vk, false)])?;
            held.hold_key(vk);
            Ok(format!("{mode:?}: held {key}"))
        }
        DesktopAction::ReleaseKey { key } => {
            let vk = map_key_name(key)
                .ok_or_else(|| BuddyError::Input(format!("unknown key: {key}")))?;
            let res = send_inputs(&[key_input(vk, true)]);
            held.release_key(vk);
            res?;
            Ok(format!("{mode:?}: released {key}"))
        }
        DesktopAction::ReleaseAll => {
            held.release_all()?;
            Ok(format!("{mode:?}: released all held keys/buttons"))
        }
        DesktopAction::OpenApp { name } => {
            open_known_app(name)?;
            Ok(format!("opened app: {name}"))
        }
        DesktopAction::OpenUrl { url } => {
            open_safe_url(url)?;
            Ok("opened safe url".into())
        }
        DesktopAction::FocusWindow { title_or_app } => {
            if expected_hwnd == 0 {
                return Err(BuddyError::Input(format!(
                    "no resolved hwnd to focus for '{title_or_app}'"
                )));
            }
            let hwnd = HWND(expected_hwnd as *mut _);
            if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return Err(BuddyError::Input("target window no longer exists".into()));
            }
            unsafe {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            verify_foreground(expected_hwnd)?;
            Ok(format!("focused {title_or_app}"))
        }
        DesktopAction::Wait { ms } => {
            sleep_cancellable(*ms, cancel)?;
            Ok(format!("waited {ms} ms"))
        }
        DesktopAction::Screenshot => Ok("screenshot requested".into()),
        DesktopAction::Mark { x, y, w, h, label } => {
            cursor_cb(x + w / 2, y + h / 2);
            Ok(format!("marked {label}"))
        }
        DesktopAction::RunPsCmdlet { .. } => Err(BuddyError::Input(
            "powershell cmdlets are executed by the orchestrator".into(),
        )),
        DesktopAction::Stop => {
            held.release_all()?;
            Ok("stopped".into())
        }
    }
}

fn sleep_cancellable(ms: u32, cancel: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(ms as u64);
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return Err(BuddyError::Input("wait cancelled".into()));
        }
        std::thread::sleep(Duration::from_millis(20).min(deadline - Instant::now()));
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn open_safe_url_allows_only_http_https_mailto() {
        assert!(validate_safe_url("https://example.com/path?a=1").is_ok());
        assert!(validate_safe_url("http://127.0.0.1:2048/health").is_ok());
        assert!(validate_safe_url("mailto:buddy@example.com").is_ok());

        for bad in [
            "",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/cmd.exe",
            "cmd.exe /c dir",
            "powershell://run",
            "vbscript:msgbox(1)",
            "data:text/html,<script>",
            "ms-settings:privacy",
            "https://",
            "http://example.com\nInjected",
        ] {
            assert!(
                validate_safe_url(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn open_known_app_rejects_unlisted_names() {
        assert!(open_known_app("cmd").is_err());
        assert!(open_known_app("cmd.exe /c calc").is_err());
        assert!(open_known_app("evil_binary").is_err());
    }

    #[test]
    fn guide_mode_only_invokes_cursor_callback() {
        let called = Cell::new((0, 0));
        let cancel = AtomicBool::new(false);
        let mut held = HeldLayout::new();
        let res = execute_action(
            ControlMode::Guide,
            &DesktopAction::Click {
                x: 320,
                y: 240,
                button: MouseButton::Left,
                target_name: Some("OK".into()),
            },
            0,
            None,
            &cancel,
            &mut held,
            &|x, y| called.set((x, y)),
        )
        .unwrap();
        assert!(res.starts_with("guide:"));
        assert_eq!(called.get(), (320, 240));
        assert!(held.is_empty());
    }
}
