use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, GetParent, SetCursorPos,
    WindowFromPoint,
};

use crate::types::{AxNode, BuddyError, MouseButton, Result};
use crate::win::keys::{
    HeldLayout, hwnd_matches_expected, mouse_button_input, mouse_move_input, send_inputs,
    unexpected_modifiers_held, virtual_desktop_bounds,
};
use crate::win::uia::{SECURE_BACKGROUND_FOCUS, UiaAct, perform_uia_act};

use super::{
    CURSOR_RESTORE_DELAY, DRIVE_MOVE_STEPS, DRIVE_STEP_DELAY, FOREGROUND_POLL_DEADLINE,
};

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

pub(super) fn find_hit_point(hwnd: isize, x: i32, y: i32, target_ax: Option<&AxNode>) -> Option<(i32, i32)> {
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

pub(super) fn ensure_can_inject(expected_hwnd: isize, cancel: &AtomicBool, held: &HeldLayout) -> Result<()> {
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

pub(super) fn drive_move_smooth(x: i32, y: i32, cancel: &AtomicBool, cursor_cb: &dyn Fn(i32, i32)) -> Result<()> {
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

pub(super) fn restore_cursor_if_saved(home: Option<POINT>) {
    if let Some(pt) = home {
        std::thread::sleep(CURSOR_RESTORE_DELAY);
        let _ = unsafe { SetCursorPos(pt.x, pt.y) };
    }
}

pub(super) struct SendClickArgs<'a> {
    pub(super) button: MouseButton,
    pub(super) double: bool,
    pub(super) px: i32,
    pub(super) py: i32,
    pub(super) save_restore: bool,
    pub(super) drive_smooth: bool,
    pub(super) cancel: &'a AtomicBool,
    pub(super) cursor_cb: &'a dyn Fn(i32, i32),
}

pub(super) fn send_click(args: SendClickArgs<'_>) -> Result<()> {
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

pub(super) fn try_smart_uia_click(hwnd: isize, node: &AxNode) -> Result<bool> {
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

pub(super) fn should_abort_fallback(err: &BuddyError) -> bool {
    let msg = err.to_string();
    msg.contains(SECURE_BACKGROUND_FOCUS) || msg.contains("stale_target")
}

