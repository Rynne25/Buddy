use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HBRUSH, HDC, HGDIOBJ,
    PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, SetFocus, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GetForegroundWindow, GetMessageW, GetScrollInfo,
    IsDialogMessageW, IsWindow, KillTimer, LoadCursorW, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassExW, SB_VERT, SCROLLINFO, SIF_ALL, SPI_GETWORKAREA, SW_SHOW, SetForegroundWindow,
    SetTimer, SetWindowDisplayAffinity, SetWindowTextW, ShowWindow, SystemParametersInfoW,
    TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_KEYDOWN, WM_PAINT, WM_QUIT, WM_TIMER, WNDCLASSEXW, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::types::{Bgra, ReviewDecision, ReviewRequest};

use super::gate::{ConsentGate, format_review_copy, payload_requires_scroll};
use super::paint::{
    add_button, add_static, cleanup_gdi, draw_marker_copy, draw_opensky_header_badge,
    draw_well_frame, make_font, paint_bgra_preview, paint_owner_button, set_font, to_wide,
};
use super::{
    ACCENT_AMBER, BG_COLOR, BORDER_COLOR, CtrlRect, DEFAULT_TIMEOUT_MS, ID_ALLOW, ID_COUNTDOWN,
    ID_DENY, ID_HINT, ID_PAYLOAD, ID_STOP, MODAL_WIDTH_DIP, PANEL_COLOR, TEXT_LIGHT, TEXT_SOFT,
    TIMER_ID, TIMER_INTERVAL_MS,
};

/// Shows the exact-payload consent modal on the calling thread and blocks until resolved.
pub fn show_consent_modal(req: &ReviewRequest) -> ReviewDecision {
    show_consent_modal_with_external(req, None)
}

/// Same as `show_consent_modal`, also polling an external decision slot (spoken Allow/Deny or
/// `Esc×2` / UI Stop cancellation) every timer tick so the modal cannot outlive a kill switch.
pub fn show_consent_modal_with_external(
    req: &ReviewRequest,
    external: Option<std::sync::Arc<std::sync::Mutex<Option<ReviewDecision>>>>,
) -> ReviewDecision {
    let escaped_payload = crate::safety::escape_visible(&req.payload_text);
    let timeout_ms = if req.timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        req.timeout_ms
    };
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    let scale = dpi / 96.0;
    let px = |dip: f32| -> i32 { (dip * scale).round() as i32 };

    let win_w = px(MODAL_WIDTH_DIP);

    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            Default::default(),
        )
    };
    let work_w = (work.right - work.left).max(win_w);
    let pos_x = work.left + (work_w - win_w) / 2;

    let preview_buf = req
        .preview_crop
        .as_ref()
        .map(|img| draw_marker_copy(img, req.marker_in_preview));

    let class_name = w!("BuddyConsentModal");
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(modal_wndproc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default() },
        lpszClassName: class_name,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassExW(&wc);
    }

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(PANEL_COLOR)) };
    let ui_font = make_font("Segoe UI", px(13.0), false);
    let bold_font = make_font("Segoe UI", px(13.5), true);
    let mono_font = make_font("Consolas", px(12.0), false);

    let mut state = Box::new(ModalState {
        gate: ConsentGate::new(
            Instant::now(),
            payload_requires_scroll(&escaped_payload, false),
            Duration::from_millis(timeout_ms),
        ),
        decision: None,
        prev_fg: unsafe { GetForegroundWindow() },
        allow_hwnd: HWND::default(),
        deny_hwnd: HWND::default(),
        stop_hwnd: HWND::default(),
        payload_hwnd: HWND::default(),
        countdown_hwnd: HWND::default(),
        subtitle_hwnd: HWND::default(),
        waiting_hwnd: HWND::default(),
        scroll_hint_hwnd: HWND::default(),
        default_hint: String::new(),
        no_label: String::new(),
        bg_brush,
        panel_brush,
        preview: preview_buf,
        preview_rect: RECT::default(),
        payload_well_rect: RECT::default(),
        header_y: px(44.0),
        scale,
        last_allow_enabled: false,
        last_secs: u64::MAX,
    });

    let copy = format_review_copy(req);
    state.default_hint = copy.hint.clone();
    state.no_label = copy.no_label.clone();

    let pad = px(16.0);
    let inner_w = win_w - pad * 2;
    let preview_top = px(116.0);
    let preview_box_h = if req.preview_crop.is_some() {
        px(114.0)
    } else {
        0
    };
    state.preview_rect = RECT {
        left: pad,
        top: preview_top,
        right: win_w - pad,
        bottom: preview_top + preview_box_h,
    };
    let payload_y = if preview_box_h > 0 {
        preview_top + preview_box_h + px(12.0)
    } else {
        px(118.0)
    };
    let payload_h = px(102.0);
    state.payload_well_rect = RECT {
        left: pad - px(4.0),
        top: payload_y - px(4.0),
        right: win_w - pad + px(4.0),
        bottom: payload_y + payload_h + px(4.0),
    };
    let btn_y = payload_y + payload_h + px(14.0);
    let btn_h = px(34.0);
    let hint_y = btn_y + btn_h + px(8.0);
    let final_win_h = hint_y + px(26.0);
    let pos_y = (work.top + px(68.0))
        .min(work.top + (work.bottom - work.top).max(final_win_h) - final_win_h)
        .max(work.top);

    let hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Buddy Review"),
            WS_POPUP | WS_CLIPCHILDREN,
            pos_x,
            pos_y,
            win_w,
            final_win_h,
            None,
            None,
            Some(hinstance.into()),
            Some((&mut *state as *mut ModalState).cast()),
        )
    } {
        Ok(h) => h,
        Err(_) => {
            cleanup_gdi(&state, ui_font, bold_font, mono_font);
            return ReviewDecision::Deny("consent_window_failed".into());
        }
    };

    // Never allow Buddy screenshots or vision frames to capture the consent dialog.
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    let dark: i32 = 1;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };
    let border_color: u32 = BORDER_COLOR;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };

    // Opensky header: Buddy badge (painted) + "Waiting for you" + countdown + Stop icon.
    state.waiting_hwnd = add_static(
        hwnd,
        "Waiting for you",
        px(48.0),
        px(13.0),
        inner_w - px(120.0),
        px(20.0),
        ui_font,
        0,
    );
    state.countdown_hwnd = add_static(
        hwnd,
        &format!("{}s", timeout_ms.div_ceil(1000)),
        win_w - px(88.0),
        px(13.0),
        px(38.0),
        px(20.0),
        bold_font,
        ID_COUNTDOWN,
    );
    state.stop_hwnd = add_button(
        hwnd,
        "Stop",
        CtrlRect {
            x: win_w - px(42.0),
            y: px(8.0),
            w: px(28.0),
            h: px(28.0),
        },
        ui_font,
        ID_STOP,
    );

    let title_font = make_font("Segoe UI", px(16.5), true);
    add_static(
        hwnd,
        &copy.title,
        pad,
        px(54.0),
        inner_w,
        px(24.0),
        title_font,
        0,
    );
    state.subtitle_hwnd = add_static(
        hwnd,
        &copy.subtitle,
        pad,
        px(80.0),
        inner_w,
        px(32.0),
        ui_font,
        0,
    );

    state.payload_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(to_wide(&escaped_payload.replace('\n', "\r\n")).as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                ),
            pad,
            payload_y,
            inner_w,
            payload_h,
            Some(hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(ID_PAYLOAD as *mut _)),
            Some(hinstance.into()),
            None,
        )
        .unwrap_or_default()
    };
    set_font(state.payload_hwnd, mono_font);

    let gap = px(10.0);
    let half_w = (inner_w - gap) / 2;
    state.deny_hwnd = add_button(
        hwnd,
        &copy.no_label,
        CtrlRect {
            x: pad,
            y: btn_y,
            w: half_w,
            h: btn_h,
        },
        bold_font,
        ID_DENY,
    );
    state.allow_hwnd = add_button(
        hwnd,
        &copy.yes_label,
        CtrlRect {
            x: pad + half_w + gap,
            y: btn_y,
            w: inner_w - half_w - gap,
            h: btn_h,
        },
        bold_font,
        ID_ALLOW,
    );
    let _ = unsafe { EnableWindow(state.allow_hwnd, false) };

    let initial_hint = if state.gate.requires_scroll {
        "Scroll payload to the bottom first"
    } else {
        copy.hint.as_str()
    };
    state.scroll_hint_hwnd = add_static(
        hwnd,
        initial_hint,
        pad,
        hint_y,
        inner_w,
        px(18.0),
        ui_font,
        ID_HINT,
    );

    let mut stale = MSG::default();
    while unsafe { PeekMessageW(&mut stale, None, WM_QUIT, WM_QUIT, PM_REMOVE) }.as_bool() {}

    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    let _ = unsafe { SetForegroundWindow(hwnd) };
    // Start focus on the safe way-out button (or scrollable payload when required) so an
    // accidental Enter keypress never triggers Allow unintentionally.
    let initial_focus = if state.gate.requires_scroll {
        state.payload_hwnd
    } else {
        state.deny_hwnd
    };
    let _ = unsafe { SetFocus(Some(initial_focus)) };
    // Start the 400 ms click guard and 24 s deadline only after the modal is shown.
    let now = Instant::now();
    state.gate.shown_at = now;
    sync_scroll_state(&mut state);
    let _ = unsafe { SetTimer(Some(hwnd), TIMER_ID, TIMER_INTERVAL_MS, None) };

    let mut msg = MSG::default();
    loop {
        if let Some(ext) = &external
            && let Some(dec) = ext.lock().ok().and_then(|mut g| g.take())
        {
            match dec {
                ReviewDecision::Allow if req.spoken_allowed => {
                    if state.gate.try_allow(Instant::now()) {
                        state.decision = Some(ReviewDecision::Allow);
                        restore_prev_foreground(hwnd, state.prev_fg);
                        let _ = unsafe { DestroyWindow(hwnd) };
                        break;
                    }
                }
                ReviewDecision::Deny(why) => {
                    state.decision = Some(ReviewDecision::Deny(why));
                    restore_prev_foreground(hwnd, state.prev_fg);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                }
                ReviewDecision::Stop => {
                    state.decision = Some(ReviewDecision::Stop);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                }
                ReviewDecision::Allow => {}
            }
        }
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret <= 0 {
            break;
        }
        if msg.message == WM_KEYDOWN {
            let vk = msg.wParam.0 as u16;
            if vk == VK_ESCAPE.0 {
                state.decision = Some(ReviewDecision::Stop);
                let _ = unsafe { DestroyWindow(hwnd) };
                break;
            }
            if vk == VK_RETURN.0 {
                let focused = unsafe { GetFocus() };
                if focused == state.deny_hwnd {
                    state.decision = Some(ReviewDecision::Deny("user_denied".into()));
                    restore_prev_foreground(hwnd, state.prev_fg);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                }
                if focused == state.stop_hwnd {
                    state.decision = Some(ReviewDecision::Stop);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                }
                if focused == state.allow_hwnd
                    && state.gate.try_allow(Instant::now())
                {
                    state.decision = Some(ReviewDecision::Allow);
                    restore_prev_foreground(hwnd, state.prev_fg);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                }
                continue;
            }
        }
        if unsafe { IsDialogMessageW(hwnd, &msg) }.as_bool() {
            if state.decision.is_some() {
                break;
            }
            continue;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if state.decision.is_some() {
            break;
        }
    }

    let _ = unsafe { KillTimer(Some(hwnd), TIMER_ID) };
    while unsafe { PeekMessageW(&mut stale, None, WM_QUIT, WM_QUIT, PM_REMOVE) }.as_bool() {}
    let decision = state
        .decision
        .take()
        .unwrap_or_else(|| ReviewDecision::Deny("timeout".into()));
    cleanup_gdi(&state, ui_font, bold_font, mono_font);
    let _ = unsafe { DeleteObject(HGDIOBJ(title_font.0)) };
    decision
}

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

unsafe extern "system" fn modal_wndproc(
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

fn sync_scroll_state(state: &mut ModalState) {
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

fn restore_prev_foreground(modal_hwnd: HWND, prev_fg: HWND) {
    if !prev_fg.0.is_null() && prev_fg != modal_hwnd && unsafe { IsWindow(Some(prev_fg)) }.as_bool() {
        let _ = unsafe { SetForegroundWindow(prev_fg) };
    }
}
