use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateFontW, CreatePen, CreateSolidBrush,
    DIB_RGB_COLORS, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, HBRUSH, HDC, HFONT,
    HGDIOBJ, HPEN, LineTo, MoveToEx, PAINTSTRUCT, PS_SOLID, RoundRect, SRCCOPY, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, StretchDIBits, TRANSPARENT,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, SetFocus, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
    DispatchMessageW, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GetForegroundWindow,
    GetMessageW, GetScrollInfo, IsDialogMessageW, IsWindow, KillTimer, LoadCursorW, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassExW, SB_VERT, SCROLLINFO, SIF_ALL, SPI_GETWORKAREA, SW_SHOW,
    SetForegroundWindow, SetTimer, SetWindowDisplayAffinity, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_KEYDOWN, WM_PAINT, WM_QUIT, WM_TIMER,
    WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP,
    WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::types::{Bgra, RectPx, ReviewDecision, ReviewRequest, RiskCategory};

pub const CLICK_GUARD_MS: u64 = 400;
pub const DEFAULT_TIMEOUT_MS: u64 = 24_000;
pub const SCROLL_CHAR_THRESHOLD: usize = 280;
pub const SCROLL_LINE_THRESHOLD: usize = 8;

const MODAL_WIDTH_DIP: f32 = 376.0;
const TIMER_ID: usize = 1;
const TIMER_INTERVAL_MS: u32 = 50;

const ID_ALLOW: usize = 1001;
const ID_DENY: usize = 1002;
const ID_STOP: usize = 1003;
const ID_PAYLOAD: usize = 1004;
const ID_COUNTDOWN: usize = 1005;
const ID_HINT: usize = 1006;

// Deep-navy palette aligned 1:1 with Opensky tokens (Win32 COLORREF is 0x00BBGGRR).
const BG_COLOR: u32 = 0x003A_1C10; // #101c3a surface-bottom
const SURFACE_TOP_COLOR: u32 = 0x005F_3622; // #22365f surface-top / secondary pill
const PANEL_COLOR: u32 = 0x002C_1004; // #04102c well
const BORDER_COLOR: u32 = 0x006A_432B; // #2b436a subtle card line
const SKY_COLOR: u32 = 0x00FF_8B26; // #268bff sky accent
const TEXT_LIGHT: u32 = 0x00FF_FFFF; // #ffffff primary
const TEXT_SOFT: u32 = 0x00FA_E3D3; // #d3e3fa secondary
const TEXT_MUTED: u32 = 0x009F_8C7B; // muted caption/disabled ink
const ACCENT_AMBER: u32 = 0x0061_C8FF; // #ffc861 warn
const STOP_BG: u32 = 0x0031_254A; // muted stop fill
const STOP_FG: u32 = 0x0085_8DFF; // #ff8d85 stop

#[derive(Clone, Copy)]
struct CtrlRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// Opensky-style natural language question copy derived strictly from OS-verified fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewCopy {
    pub title: String,
    pub subtitle: String,
    pub yes_label: String,
    pub no_label: String,
    pub hint: String,
}

/// Formats natural Opensky-style approval text from OS facts without inventing unverified claims.
pub fn format_review_copy(req: &ReviewRequest) -> ReviewCopy {
    let verb = crate::safety::escape_visible(&req.action_verb);
    let app = crate::safety::escape_visible(&req.front_app);
    let target = crate::safety::escape_visible(&req.target_name);
    let reason = crate::safety::escape_visible(&req.reason);

    let (title, no_label) = match req.category {
        RiskCategory::Money => ("Approve this payment or purchase?", "Keep it"),
        RiskCategory::Delete => ("Delete this item or content?", "Keep it"),
        RiskCategory::SendMessage => ("Send or publish this?", "Don't send"),
        RiskCategory::InstallOrSystem => ("Run or apply this system change?", "Don't run"),
        RiskCategory::Credentials => ("Allow credential or login step?", "Cancel"),
        RiskCategory::CloseWindow => ("Close this window or tab?", "Keep open"),
        RiskCategory::ShellDestructive => ("Blocked shell action", "Cancel"),
        RiskCategory::ExternalTainted => ("Allow action from external content?", "Deny"),
        RiskCategory::ProtectedApp => ("Protected app action blocked", "Cancel"),
        RiskCategory::HardDeny => ("Blocked unsafe action", "Cancel"),
        RiskCategory::None => ("Confirm this action?", "Cancel"),
    };

    let target_part = if target.is_empty() || target == app {
        String::new()
    } else {
        format!(" · {target}")
    };
    let app_part = if app.is_empty() {
        verb.clone()
    } else {
        format!("{verb} in {app}")
    };
    let subtitle = if reason.is_empty() {
        format!("{app_part}{target_part}")
    } else {
        format!("{app_part}{target_part} — {reason}")
    };

    let hint = if req.spoken_allowed {
        format!("Say \"Allow\" or \"{no_label}\" · Tab cycles · Esc stops")
    } else {
        "Click Allow · Voice can't approve this · Tab cycles · Esc stops".to_string()
    };

    ReviewCopy {
        title: title.to_string(),
        subtitle,
        yes_label: "Allow".to_string(),
        no_label: no_label.to_string(),
        hint,
    }
}

/// Returns whether the escaped payload requires scroll-to-end acknowledgement before Allow.
pub fn payload_requires_scroll(escaped_text: &str, overflows_viewport: bool) -> bool {
    overflows_viewport
        || escaped_text.chars().count() > SCROLL_CHAR_THRESHOLD
        || escaped_text.lines().count() > SCROLL_LINE_THRESHOLD
}

/// Pure, unit-testable consent gate enforcing the 400 ms click guard, scroll-to-end, and timeout.
#[derive(Debug, Clone)]
pub struct ConsentGate {
    pub shown_at: Instant,
    pub click_guard: Duration,
    pub timeout: Duration,
    pub requires_scroll: bool,
    pub scroll_complete: bool,
}

impl ConsentGate {
    pub fn new(shown_at: Instant, requires_scroll: bool, timeout: Duration) -> Self {
        Self {
            shown_at,
            click_guard: Duration::from_millis(CLICK_GUARD_MS),
            timeout,
            requires_scroll,
            scroll_complete: !requires_scroll,
        }
    }

    pub fn mark_scrolled_to_end(&mut self) {
        self.scroll_complete = true;
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.shown_at) >= self.timeout
    }

    pub fn can_allow(&self, now: Instant) -> bool {
        !self.is_expired(now)
            && now.saturating_duration_since(self.shown_at) >= self.click_guard
            && (!self.requires_scroll || self.scroll_complete)
    }

    pub fn try_allow(&self, now: Instant) -> bool {
        self.can_allow(now)
    }

    pub fn remaining_ms(&self, now: Instant) -> u64 {
        self.timeout
            .saturating_sub(now.saturating_duration_since(self.shown_at))
            .as_millis() as u64
    }
}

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

struct ModalState {
    gate: ConsentGate,
    decision: Option<ReviewDecision>,
    prev_fg: HWND,
    allow_hwnd: HWND,
    deny_hwnd: HWND,
    stop_hwnd: HWND,
    payload_hwnd: HWND,
    countdown_hwnd: HWND,
    subtitle_hwnd: HWND,
    waiting_hwnd: HWND,
    scroll_hint_hwnd: HWND,
    default_hint: String,
    no_label: String,
    bg_brush: HBRUSH,
    panel_brush: HBRUSH,
    preview: Option<Bgra>,
    preview_rect: RECT,
    payload_well_rect: RECT,
    header_y: i32,
    scale: f32,
    last_allow_enabled: bool,
    last_secs: u64,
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

fn draw_opensky_header_badge(hdc: HDC, scale: f32, win_w: i32, header_y: i32) {
    let s = |d: f32| -> i32 { (d * scale).round() as i32 };
    unsafe {
        let sky_brush = CreateSolidBrush(COLORREF(SKY_COLOR));
        let sky_pen = CreatePen(PS_SOLID, 1, COLORREF(SKY_COLOR));
        let prev_b = SelectObject(hdc, HGDIOBJ(sky_brush.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(sky_pen.0));
        let _ = RoundRect(hdc, s(14.0), s(9.0), s(40.0), s(35.0), s(8.0), s(8.0));

        // Buddy geometric compass horizon mark (neutral sky motif).
        let white_pen = CreatePen(PS_SOLID, s(1.5).max(1), COLORREF(TEXT_LIGHT));
        SelectObject(hdc, HGDIOBJ(white_pen.0));
        let _ = Ellipse(hdc, s(19.0), s(14.0), s(35.0), s(30.0));
        let _ = MoveToEx(hdc, s(21.0), s(22.0), None);
        let _ = LineTo(hdc, s(33.0), s(22.0));

        let div_pen: HPEN = CreatePen(PS_SOLID, 1, COLORREF(BORDER_COLOR));
        SelectObject(hdc, HGDIOBJ(div_pen.0));
        let _ = MoveToEx(hdc, 0, header_y, None);
        let _ = LineTo(hdc, win_w, header_y);

        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(div_pen.0));
        let _ = DeleteObject(HGDIOBJ(white_pen.0));
        let _ = DeleteObject(HGDIOBJ(sky_pen.0));
        let _ = DeleteObject(HGDIOBJ(sky_brush.0));
    }
}

fn draw_well_frame(hdc: HDC, rect: RECT, scale: f32) {
    let rad = (10.0 * scale).round() as i32;
    unsafe {
        let brush = CreateSolidBrush(COLORREF(PANEL_COLOR));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(BORDER_COLOR));
        let prev_b = SelectObject(hdc, HGDIOBJ(brush.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, rad, rad);
        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn paint_owner_button(dis: &DRAWITEMSTRUCT, state: &ModalState) {
    let id = dis.CtlID as usize;
    let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
    let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let focused = (dis.itemState.0 & ODS_FOCUS.0) != 0;
    let r = dis.rcItem;
    let s = state.scale;

    let (fill_c, border_c, text_c, text_str): (u32, u32, u32, &str) = match id {
        ID_ALLOW => {
            if disabled {
                (0x0047_271A, BORDER_COLOR, TEXT_MUTED, "Allow")
            } else if pressed {
                (0x00FA_E3D3, TEXT_LIGHT, BG_COLOR, "Allow")
            } else {
                (TEXT_LIGHT, TEXT_LIGHT, BG_COLOR, "Allow")
            }
        }
        ID_DENY => {
            if pressed {
                (BORDER_COLOR, SKY_COLOR, TEXT_LIGHT, &state.no_label)
            } else {
                (SURFACE_TOP_COLOR, BORDER_COLOR, TEXT_LIGHT, &state.no_label)
            }
        }
        ID_STOP => {
            if pressed {
                (STOP_FG, STOP_FG, BG_COLOR, "")
            } else {
                (STOP_BG, BORDER_COLOR, STOP_FG, "")
            }
        }
        _ => (SURFACE_TOP_COLOR, BORDER_COLOR, TEXT_LIGHT, ""),
    };

    unsafe {
        let bg = CreateSolidBrush(COLORREF(BG_COLOR));
        let _ = FillRect(dis.hDC, &r, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let fill = CreateSolidBrush(COLORREF(fill_c));
        let pen_c = if focused && !disabled { SKY_COLOR } else { border_c };
        let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, COLORREF(pen_c));
        let prev_b = SelectObject(dis.hDC, HGDIOBJ(fill.0));
        let prev_p = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let rad = if id == ID_STOP {
            (14.0 * s).round() as i32
        } else {
            (16.0 * s).round() as i32
        };
        let _ = RoundRect(dis.hDC, r.left, r.top, r.right, r.bottom, rad, rad);

        if id == ID_STOP {
            let sq = CreateSolidBrush(COLORREF(text_c));
            let cx = (r.left + r.right) / 2;
            let cy = (r.top + r.bottom) / 2;
            let half = (5.0 * s).round().max(4.0) as i32;
            let icon_r = RECT {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            };
            let _ = FillRect(dis.hDC, &icon_r, sq);
            let _ = DeleteObject(HGDIOBJ(sq.0));
        } else {
            SetBkMode(dis.hDC, TRANSPARENT);
            SetTextColor(dis.hDC, COLORREF(text_c));
            let mut label_w = to_wide(text_str);
            let len = label_w.len().saturating_sub(1);
            let mut tr = r;
            let _ = DrawTextW(
                dis.hDC,
                &mut label_w[..len],
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        SelectObject(dis.hDC, prev_b);
        SelectObject(dis.hDC, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(fill.0));
    }
}

fn paint_bgra_preview(hdc: HDC, img: &Bgra, dst: RECT) {
    if img.width == 0 || img.height == 0 || dst.right <= dst.left || dst.bottom <= dst.top {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: img.width as i32,
            biHeight: -(img.height as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let _ = StretchDIBits(
            hdc,
            dst.left,
            dst.top,
            dst.right - dst.left,
            dst.bottom - dst.top,
            0,
            0,
            img.width as i32,
            img.height as i32,
            Some(img.data.as_ptr().cast()),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

fn draw_marker_copy(src: &Bgra, marker: Option<RectPx>) -> Bgra {
    let mut copy = src.clone();
    let Some(r) = marker else {
        return copy;
    };
    let w = copy.width as i32;
    let h = copy.height as i32;
    let x0 = (r.x - 4).clamp(0, w - 1);
    let y0 = (r.y - 4).clamp(0, h - 1);
    let x1 = (r.right() + 4).clamp(0, w - 1);
    let y1 = (r.bottom() + 4).clamp(0, h - 1);
    // Outer white contrast halo matching Opensky highlight rings (`0 0 0 2px #ffffff`).
    let outer_x0 = (x0 - 2).max(0);
    let outer_y0 = (y0 - 2).max(0);
    let outer_x1 = (x1 + 2).min(w - 1);
    let outer_y1 = (y1 + 2).min(h - 1);
    for t in 0..2 {
        for x in outer_x0..=outer_x1 {
            set_px_bgra(&mut copy, x, (outer_y0 + t).min(h - 1), [0xFF, 0xFF, 0xFF, 0xFF]);
            set_px_bgra(&mut copy, x, (outer_y1 - t).max(0), [0xFF, 0xFF, 0xFF, 0xFF]);
        }
        for y in outer_y0..=outer_y1 {
            set_px_bgra(&mut copy, (outer_x0 + t).min(w - 1), y, [0xFF, 0xFF, 0xFF, 0xFF]);
            set_px_bgra(&mut copy, (outer_x1 - t).max(0), y, [0xFF, 0xFF, 0xFF, 0xFF]);
        }
    }
    // Primary 3 px Opensky `sky` ring (#268bff -> BGRA 0xFF, 0x8B, 0x26).
    for t in 0..3 {
        for x in x0..=x1 {
            set_px_bgra(&mut copy, x, (y0 + t).min(h - 1), [0xFF, 0x8B, 0x26, 0xFF]);
            set_px_bgra(&mut copy, x, (y1 - t).max(0), [0xFF, 0x8B, 0x26, 0xFF]);
        }
        for y in y0..=y1 {
            set_px_bgra(&mut copy, (x0 + t).min(w - 1), y, [0xFF, 0x8B, 0x26, 0xFF]);
            set_px_bgra(&mut copy, (x1 - t).max(0), y, [0xFF, 0x8B, 0x26, 0xFF]);
        }
    }
    copy
}

fn set_px_bgra(img: &mut Bgra, x: i32, y: i32, bgra: [u8; 4]) {
    let idx = (y as usize * img.width as usize + x as usize) * 4;
    if idx + 4 <= img.data.len() {
        img.data[idx..idx + 4].copy_from_slice(&bgra);
    }
}

#[allow(clippy::too_many_arguments)]
fn add_static(
    parent: HWND,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
    id: usize,
) -> HWND {
    let wide = to_wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(wide.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            Some(parent),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_font(hwnd, font);
    hwnd
}

fn add_button(parent: HWND, text: &str, r: CtrlRect, font: HFONT, id: usize) -> HWND {
    let wide = to_wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(wide.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_font(hwnd, font);
    hwnd
}

fn make_font(name: &str, height_px: i32, bold: bool) -> HFONT {
    let wide = to_wide(name);
    let weight = if bold { 600 } else { 400 };
    unsafe {
        CreateFontW(
            -height_px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            PCWSTR(wide.as_ptr()),
        )
    }
}

fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

fn cleanup_gdi(state: &ModalState, f1: HFONT, f2: HFONT, f3: HFONT) {
    unsafe {
        let _ = DeleteObject(HGDIOBJ(state.bg_brush.0));
        let _ = DeleteObject(HGDIOBJ(state.panel_brush.0));
        let _ = DeleteObject(HGDIOBJ(f1.0));
        let _ = DeleteObject(HGDIOBJ(f2.0));
        let _ = DeleteObject(HGDIOBJ(f3.0));
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_gate_blocks_during_400ms_click_guard() {
        let start = Instant::now();
        let gate = ConsentGate::new(start, false, Duration::from_millis(DEFAULT_TIMEOUT_MS));
        assert!(!gate.can_allow(start));
        assert!(!gate.try_allow(start + Duration::from_millis(399)));
        assert!(gate.try_allow(start + Duration::from_millis(400)));
    }

    #[test]
    fn consent_gate_requires_scroll_to_end_when_flagged() {
        let start = Instant::now();
        let mut gate = ConsentGate::new(start, true, Duration::from_millis(DEFAULT_TIMEOUT_MS));
        let after_guard = start + Duration::from_millis(500);
        assert!(!gate.try_allow(after_guard));
        gate.mark_scrolled_to_end();
        assert!(gate.try_allow(after_guard));
    }

    #[test]
    fn consent_gate_expires_at_24s_timeout() {
        let start = Instant::now();
        let gate = ConsentGate::new(start, false, Duration::from_millis(DEFAULT_TIMEOUT_MS));
        assert!(!gate.is_expired(start + Duration::from_millis(23_999)));
        assert!(gate.is_expired(start + Duration::from_millis(24_000)));
        assert!(!gate.try_allow(start + Duration::from_millis(24_000)));
        assert_eq!(gate.remaining_ms(start + Duration::from_secs(25)), 0);
    }

    #[test]
    fn payload_scroll_threshold_matches_char_and_line_limits() {
        assert!(!payload_requires_scroll("short text", false));
        assert!(payload_requires_scroll("short text", true));
        assert!(payload_requires_scroll(&"a".repeat(281), false));
        assert!(!payload_requires_scroll(&"a".repeat(280), false));
        assert!(payload_requires_scroll("1\n2\n3\n4\n5\n6\n7\n8\n9", false));
        assert!(!payload_requires_scroll("1\n2\n3\n4\n5\n6\n7\n8", false));
    }

    #[test]
    fn format_review_copy_uses_natural_questions_and_escapes_os_facts() {
        let req = ReviewRequest {
            approval_id: "id".into(),
            action_verb: "click".into(),
            target_name: "Place\u{200B} Order".into(),
            front_app: "chrome.exe".into(),
            payload_text: "click Place Order".into(),
            category: RiskCategory::Money,
            reason: "money rule".into(),
            spoken_allowed: false,
            preview_crop: None,
            marker_in_preview: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        };
        let copy = format_review_copy(&req);
        assert_eq!(copy.title, "Approve this payment or purchase?");
        assert_eq!(copy.no_label, "Keep it");
        assert!(copy.subtitle.contains("Place⟨U+200B⟩ Order"));
        assert!(copy.hint.contains("Voice can't approve this"));

        let send_req = ReviewRequest {
            category: RiskCategory::SendMessage,
            spoken_allowed: true,
            ..req
        };
        let send_copy = format_review_copy(&send_req);
        assert_eq!(send_copy.title, "Send or publish this?");
        assert_eq!(send_copy.no_label, "Don't send");
        assert!(send_copy.hint.contains("Say \"Allow\""));
    }

    #[test]
    fn consecutive_modals_on_same_thread_do_not_leak_wm_quit() {
        use std::sync::{Arc, Mutex};
        let req1 = ReviewRequest {
            approval_id: "id-1".into(),
            action_verb: "click".into(),
            target_name: "Send".into(),
            front_app: "outlook.exe".into(),
            payload_text: "click Send".into(),
            category: RiskCategory::SendMessage,
            reason: "test".into(),
            spoken_allowed: true,
            preview_crop: None,
            marker_in_preview: None,
            timeout_ms: 2_000,
        };
        let req2 = ReviewRequest {
            approval_id: "id-2".into(),
            ..req1.clone()
        };

        let slot1 = Arc::new(Mutex::new(None));
        let s1 = Arc::clone(&slot1);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            if let Ok(mut g) = s1.lock() {
                *g = Some(ReviewDecision::Deny("first_cancelled".into()));
            }
        });
        let first = show_consent_modal_with_external(&req1, Some(slot1));
        assert_eq!(first, ReviewDecision::Deny("first_cancelled".into()));

        // Second modal on the exact same OS thread must actually run for >450ms and accept spoken Allow
        // instead of immediately popping a stale WM_QUIT and returning Deny("timeout").
        let slot2 = Arc::new(Mutex::new(None));
        let s2 = Arc::clone(&slot2);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(550));
            if let Ok(mut g) = s2.lock() {
                *g = Some(ReviewDecision::Allow);
            }
        });
        let started = Instant::now();
        let second = show_consent_modal_with_external(&req2, Some(slot2));
        assert_eq!(second, ReviewDecision::Allow);
        assert!(started.elapsed() >= Duration::from_millis(450));
    }
}
