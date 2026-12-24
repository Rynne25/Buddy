use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_ESCAPE, VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT, VK_SPACE,
};

use crate::win::keys::EVENT_TAG;

use super::*;


fn key_down(time_s: f64, tag: usize, vk: u32) -> HookEvent {
    HookEvent {
        time_s,
        tag,
        kind: HookEventKind::KeyDown {
            vk,
            scan: 0,
            injected: tag != 0,
        },
    }
}

fn key_up(time_s: f64, tag: usize, vk: u32) -> HookEvent {
    HookEvent {
        time_s,
        tag,
        kind: HookEventKind::KeyUp {
            vk,
            scan: 0,
            injected: tag != 0,
        },
    }
}

#[test]
fn kill_switch_escape_windows_and_synthetic_filter() {
    let mut ks = KillSwitch::default();
    let esc = VK_ESCAPE.0 as u32;

    // Synthetic Buddy events are ignored completely.
    assert_eq!(ks.on_event(&key_down(0.1, EVENT_TAG, esc)), Decision::Ignore);
    assert_eq!(ks.on_event(&key_down(0.2, EVENT_TAG, esc)), Decision::Ignore);

    // Single Escape interrupts and arms kill window.
    assert_eq!(ks.on_event(&key_down(1.0, 0, esc)), Decision::Interrupt);
    // KeyUp / MouseUp / MouseMove are ignored.
    assert_eq!(ks.on_event(&key_up(1.1, 0, esc)), Decision::Ignore);
    assert_eq!(
        ks.on_event(&HookEvent {
            time_s: 1.2,
            tag: 0,
            kind: HookEventKind::MouseMove { x: 10, y: 20 },
        }),
        Decision::Ignore
    );

    // Second Escape > 1.0 s later does NOT trigger KillAll, only Interrupt + re-arm.
    assert_eq!(ks.on_event(&key_down(2.5, 0, esc)), Decision::Interrupt);

    // Second Escape <= 1.0 s later triggers KillAll.
    assert_eq!(ks.on_event(&key_down(3.4, 0, esc)), Decision::KillAll);
    assert_eq!(ks.reason.as_deref(), Some("escape_x2"));

    // Non-Esc real press/scroll triggers Interrupt.
    assert_eq!(
        ks.on_event(&key_down(4.0, 0, b'A' as u32)),
        Decision::Interrupt
    );
    assert_eq!(
        ks.on_event(&HookEvent {
            time_s: 4.1,
            tag: 0,
            kind: HookEventKind::Scroll { dx: 0, dy: 120 },
        }),
        Decision::Interrupt
    );
}

#[test]
fn kill_switch_hooks_lost_forces_kill_all() {
    let mut ks = KillSwitch::default();
    assert_eq!(ks.hooks_lost(10.0), Decision::KillAll);
    assert_eq!(ks.reason.as_deref(), Some("hooks_lost"));
}

#[test]
fn hotkey_tracker_detects_ptt_and_live_toggle() {
    let mut tr = HotkeyTracker::default();
    // Ctrl+Space down/up -> PttDown, PttUp (synthetic ignored).
    assert_eq!(tr.on_event(&key_down(0.0, EVENT_TAG, VK_LCONTROL.0 as u32)), None);
    assert_eq!(tr.on_event(&key_down(0.1, 0, VK_LCONTROL.0 as u32)), None);
    assert_eq!(
        tr.on_event(&key_down(0.2, 0, VK_SPACE.0 as u32)),
        Some(HotkeyEvent::PttDown)
    );
    // Repeat Space down while held does not re-emit.
    assert_eq!(tr.on_event(&key_down(0.3, 0, VK_SPACE.0 as u32)), None);
    assert_eq!(
        tr.on_event(&key_up(0.4, 0, VK_SPACE.0 as u32)),
        Some(HotkeyEvent::PttUp)
    );
    // Ctrl+Shift+Space -> LiveToggle.
    assert_eq!(tr.on_event(&key_down(0.5, 0, VK_LSHIFT.0 as u32)), None);
    assert_eq!(
        tr.on_event(&key_down(0.6, 0, VK_SPACE.0 as u32)),
        Some(HotkeyEvent::LiveToggle)
    );
    assert_eq!(tr.on_event(&key_up(0.7, 0, VK_SPACE.0 as u32)), None);
    assert_eq!(tr.on_event(&key_up(0.8, 0, VK_LSHIFT.0 as u32)), None);
    assert_eq!(tr.on_event(&key_up(0.9, 0, VK_LCONTROL.0 as u32)), None);
}

#[test]
fn hotkey_tracker_holds_ptt_when_one_ctrl_released() {
    let mut tr = HotkeyTracker::default();
    assert_eq!(tr.on_event(&key_down(0.0, 0, VK_LCONTROL.0 as u32)), None);
    assert_eq!(tr.on_event(&key_down(0.1, 0, VK_RCONTROL.0 as u32)), None);
    assert_eq!(
        tr.on_event(&key_down(0.2, 0, VK_SPACE.0 as u32)),
        Some(HotkeyEvent::PttDown)
    );
    // Releasing right Ctrl while left Ctrl stays held must not end PTT.
    assert_eq!(tr.on_event(&key_up(0.3, 0, VK_RCONTROL.0 as u32)), None);
    // Releasing left Ctrl ends PTT.
    assert_eq!(
        tr.on_event(&key_up(0.4, 0, VK_LCONTROL.0 as u32)),
        Some(HotkeyEvent::PttUp)
    );
}

#[test]
fn hotkey_tracker_tracks_left_and_right_shift_independently() {
    let mut tr = HotkeyTracker::default();
    assert_eq!(tr.on_event(&key_down(0.0, 0, VK_RCONTROL.0 as u32)), None);
    assert_eq!(tr.on_event(&key_down(0.1, 0, VK_LSHIFT.0 as u32)), None);
    assert_eq!(tr.on_event(&key_down(0.2, 0, VK_RSHIFT.0 as u32)), None);
    assert_eq!(tr.on_event(&key_up(0.3, 0, VK_LSHIFT.0 as u32)), None);
    assert_eq!(
        tr.on_event(&key_down(0.4, 0, VK_SPACE.0 as u32)),
        Some(HotkeyEvent::LiveToggle)
    );
}
