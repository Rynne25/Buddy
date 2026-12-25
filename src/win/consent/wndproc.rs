use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, HBRUSH, HDC, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, DestroyWindow, GetScrollInfo, IsWindow, SB_VERT, SCROLLINFO, SIF_ALL,
    SetForegroundWindow, SetWindowTextW, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC,
    WM_DRAWITEM, WM_PAINT, WM_TIMER,
};
use windows::core::PCWSTR;

use crate::types::{Bgra, ReviewDecision};

use super::gate::ConsentGate;
use super::paint::{
    draw_opensky_header_badge, draw_well_frame, paint_bgra_preview, paint_owner_button, to_wide,
};
use super::{
    ACCENT_AMBER, BG_COLOR, ID_ALLOW, ID_DENY, ID_STOP, PANEL_COLOR, TEXT_LIGHT, TEXT_SOFT,
};

pub(super) struct ModalState {
    pub(super) gate: ConsentGate,
    pub(super) decision: Option<ReviewDecision>,
    pub(super) prev_fg: HWND,
    pub(super) allow_hwnd: HWND,
    pub(super) deny_hwnd: HWND,
    pub(super) stop_hwnd: HWND,
    pub(super) payload_hwnd: HWND,
    pub(super) countdown_hwnd: HWND,
    pub(super) subtitle_hwnd: HWND,
    pub(super) waiting_hwnd: HWND,
    pub(super) scroll_hint_hwnd: HWND,
    pub(super) default_hint: String,
    pub(super) no_label: String,
    pub(super) bg_brush: HBRUSH,
    pub(super) panel_brush: HBRUSH,
    pub(super) preview: Option<Bgra>,
    pub(super) preview_rect: RECT,
    pub(super) payload_well_rect: RECT,
    pub(super) header_y: i32,
    pub(super) scale: f32,
    pub(super) last_allow_enabled: bool,
    pub(super) last_secs: u64,
}

pub(super) unsafe extern "system" fn modal_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == windows::Win32::UI::WindowsAndMessaging::WM_NCCREATE {
        let cs = unsafe {
            &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW)
        };
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                cs.lpCreateParams as isize,
            );
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        ) as *mut ModalState
    };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };

    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            match id {
                ID_ALLOW => {
                    if state.gate.try_allow(Instant::now()) {
                        state.decision = Some(ReviewDecision::Allow);
                        restore_prev_foreground(hwnd, state.prev_fg);
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                    LRESULT(0)
                }
                ID_DENY => {
                    state.decision = Some(ReviewDecision::Deny("user_denied".into()));
                    restore_prev_foreground(hwnd, state.prev_fg);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    LRESULT(0)
                }
                ID_STOP => {
                    state.decision = Some(ReviewDecision::Stop);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    LRESULT(0)
                }
                _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        WM_TIMER => {
            let now = Instant::now();
            if state.gate.is_expired(now) {
                state.decision = Some(ReviewDecision::Deny("timeout".into()));
                restore_prev_foreground(hwnd, state.prev_fg);
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            sync_scroll_state(state);
            let allow_now = state.gate.can_allow(now);
            if allow_now != state.last_allow_enabled {
                state.last_allow_enabled = allow_now;
                let _ = unsafe { EnableWindow(state.allow_hwnd, allow_now) };
                let _ = unsafe {
                    windows::Win32::Graphics::Gdi::InvalidateRect(Some(state.allow_hwnd), None, false)
                };
            }
            let secs = state.gate.remaining_ms(now).div_ceil(1000);
            if secs != state.last_secs {
                state.last_secs = secs;
                let label = to_wide(&format!("{secs}s"));
                let _ = unsafe { SetWindowTextW(state.countdown_hwnd, PCWSTR(label.as_ptr())) };
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut _);
            let ctrl = HWND(lparam.0 as *mut _);
            unsafe {
                let color = if ctrl == state.countdown_hwnd
                    || (ctrl == state.scroll_hint_hwnd && state.gate.requires_scroll && !state.gate.scroll_complete)
                {
                    ACCENT_AMBER
                } else if ctrl == state.subtitle_hwnd
                    || ctrl == state.waiting_hwnd
                    || ctrl == state.scroll_hint_hwnd
                {
                    TEXT_SOFT
                } else {
                    TEXT_LIGHT
                };
                SetTextColor(hdc, COLORREF(color));
                SetBkColor(hdc, COLORREF(BG_COLOR));
            }
            LRESULT(state.bg_brush.0 as isize)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            unsafe {
                SetTextColor(hdc, COLORREF(TEXT_LIGHT));
                SetBkColor(hdc, COLORREF(PANEL_COLOR));
            }
            LRESULT(state.panel_brush.0 as isize)
        }
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            paint_owner_button(dis, state);
            LRESULT(1)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut client = RECT::default();
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client)
            };
            unsafe {
                let _ = FillRect(hdc, &ps.rcPaint, state.bg_brush);
            }
            draw_opensky_header_badge(hdc, state.scale, client.right, state.header_y);
            draw_well_frame(hdc, state.payload_well_rect, state.scale);
            if let Some(img) = &state.preview {
                draw_well_frame(hdc, state.preview_rect, state.scale);
                let inset = RECT {
                    left: state.preview_rect.left + 2,
                    top: state.preview_rect.top + 2,
                    right: state.preview_rect.right - 2,
                    bottom: state.preview_rect.bottom - 2,
                };
                paint_bgra_preview(hdc, img, inset);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            state.decision = Some(ReviewDecision::Deny("closed".into()));
            restore_prev_foreground(hwnd, state.prev_fg);
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub(super) fn sync_scroll_state(state: &mut ModalState) {
    if state.payload_hwnd.is_invalid() || state.gate.scroll_complete {
        return;
    }
    let mut si = SCROLLINFO {
        cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
        fMask: SIF_ALL,
        ..Default::default()
    };
    if unsafe { GetScrollInfo(state.payload_hwnd, SB_VERT, &mut si) }.is_err() {
        return;
    }
    // Unlock once the vertical scrollbar reaches the bottom (or no scroll range exists).
    let at_end = si.nMax <= 0
        || (si.nPage > 0 && si.nPos.saturating_add(si.nPage as i32) >= si.nMax.saturating_sub(1));
    if at_end {
        state.gate.mark_scrolled_to_end();
        let wide = to_wide(&state.default_hint);
        let _ = unsafe { SetWindowTextW(state.scroll_hint_hwnd, PCWSTR(wide.as_ptr())) };
        let _ = unsafe {
            windows::Win32::Graphics::Gdi::InvalidateRect(Some(state.scroll_hint_hwnd), None, false)
        };
    }
}

pub(super) fn restore_prev_foreground(modal_hwnd: HWND, prev_fg: HWND) {
    if !prev_fg.0.is_null() && prev_fg != modal_hwnd && unsafe { IsWindow(Some(prev_fg)) }.as_bool() {
        let _ = unsafe { SetForegroundWindow(prev_fg) };
    }
}
