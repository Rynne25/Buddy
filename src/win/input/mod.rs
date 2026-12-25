mod dispatch;
mod launcher;

pub use dispatch::{current_cursor_pos, verify_foreground, verify_hit_target};

#[cfg(test)]
mod tests;

pub use launcher::{open_known_app, open_safe_url, validate_safe_url};

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, IsIconic, IsWindow, SW_RESTORE, SetForegroundWindow, ShowWindow,
};

use crate::types::{AxNode, BuddyError, ControlMode, DesktopAction, MouseButton, Result};
use crate::win::keys::{
    HeldLayout, is_blocked_shortcut, key_input, map_key_name, mouse_move_input, mouse_wheel_input,
    send_inputs, type_unicode_text, virtual_desktop_bounds,
};
use crate::win::uia::{SECURE_BACKGROUND_FOCUS, UiaAct, perform_uia_act};

use dispatch::{
    SendClickArgs, drive_move_smooth, ensure_can_inject, find_hit_point, restore_cursor_if_saved,
    send_click, should_abort_fallback, try_smart_uia_click,
};

pub(super) const FOREGROUND_POLL_DEADLINE: Duration = Duration::from_millis(400);
pub(super) const CURSOR_RESTORE_DELAY: Duration = Duration::from_millis(50);
pub(super) const DRIVE_MOVE_STEPS: usize = 12;
pub(super) const DRIVE_STEP_DELAY: Duration = Duration::from_millis(8);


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

pub(super) fn sleep_cancellable(ms: u32, cancel: &AtomicBool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(ms as u64);
    while Instant::now() < deadline {
        if cancel.load(Ordering::SeqCst) {
            return Err(BuddyError::Input("wait cancelled".into()));
        }
        std::thread::sleep(Duration::from_millis(20).min(deadline - Instant::now()));
    }
    Ok(())
}

