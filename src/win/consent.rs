use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateFontW, CreateSolidBrush, DIB_RGB_COLORS,
    DeleteObject, EndPaint, FillRect, HBRUSH, HDC, HFONT, HGDIOBJ, PAINTSTRUCT,
    SRCCOPY, SetBkColor, SetTextColor, StretchDIBits,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GetMessageW, GetScrollInfo, KillTimer,
    LoadCursorW, MSG, PostQuitMessage, RegisterClassExW, SB_VERT, SCROLLINFO, SIF_ALL,
    SPI_GETWORKAREA, SW_SHOW, SetForegroundWindow, SetTimer, SetWindowDisplayAffinity,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage, WDA_EXCLUDEFROMCAPTURE,
    WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_KEYDOWN,
    WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::types::{Bgra, RectPx, ReviewDecision, ReviewRequest, RiskCategory};

pub const CLICK_GUARD_MS: u64 = 400;
pub const DEFAULT_TIMEOUT_MS: u64 = 24_000;
pub const SCROLL_CHAR_THRESHOLD: usize = 280;
pub const SCROLL_LINE_THRESHOLD: usize = 8;

const MODAL_WIDTH_DIP: f32 = 352.0;
const TIMER_ID: usize = 1;
const TIMER_INTERVAL_MS: u32 = 50;

const ID_ALLOW: usize = 1001;
const ID_DENY: usize = 1002;
const ID_STOP: usize = 1003;
const ID_PAYLOAD: usize = 1004;
const ID_COUNTDOWN: usize = 1005;
const ID_SCROLL_HINT: usize = 1006;

// Deep-navy palette aligned with Opensky tokens (Win32 COLORREF is 0x00BBGGRR).
const BG_COLOR: u32 = 0x003A_1C10; // #101c3a
const PANEL_COLOR: u32 = 0x002C_1004; // #04102c
const BORDER_COLOR: u32 = 0x005F_3622; // #22365f
const TEXT_LIGHT: u32 = 0x00FF_FFFF; // #ffffff
const ACCENT_AMBER: u32 = 0x0061_C8FF; // #ffc861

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
    let preview_h = if req.preview_crop.is_some() {
        px(136.0)
    } else {
        0
    };
    let payload_h = px(110.0);
    let win_h = px(262.0) + preview_h + payload_h;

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
    let work_h = (work.bottom - work.top).max(win_h);
    let pos_x = work.left + (work_w - win_w) / 2;
    let pos_y = (work.top + px(68.0)).min(work.top + work_h - win_h).max(work.top);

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
        allow_hwnd: HWND::default(),
        payload_hwnd: HWND::default(),
        countdown_hwnd: HWND::default(),
        scroll_hint_hwnd: HWND::default(),
        bg_brush,
        panel_brush,
        preview: preview_buf,
        preview_rect: RECT {
            left: px(16.0),
            top: px(152.0),
            right: win_w - px(16.0),
            bottom: px(152.0) + (preview_h - px(10.0)).max(0),
        },
        last_allow_enabled: false,
        last_secs: u64::MAX,
    });

    let hwnd = match unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class_name,
            w!("Buddy Review"),
            WS_POPUP | WS_CLIPCHILDREN,
            pos_x,
            pos_y,
            win_w,
            win_h,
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

    let pad = px(16.0);
    let inner_w = win_w - pad * 2;
    let badge = format!("{}  |  {}", category_label(req.category), req.front_app);
    add_static(hwnd, &badge, pad, px(14.0), inner_w - px(52.0), px(22.0), bold_font, 0);
    state.countdown_hwnd = add_static(
        hwnd,
        &format!("{}s", timeout_ms.div_ceil(1000)),
        win_w - pad - px(44.0),
        px(14.0),
        px(44.0),
        px(22.0),
        bold_font,
        ID_COUNTDOWN,
    );

    add_static(
        hwnd,
        &format!("Action: {}", req.action_verb),
        pad,
        px(42.0),
        inner_w,
        px(20.0),
        ui_font,
        0,
    );
    add_static(
        hwnd,
        &format!("Target: {}", req.target_name),
        pad,
        px(66.0),
        inner_w,
        px(22.0),
        ui_font,
        0,
    );
    add_static(
        hwnd,
        &format!("Reason: {}", req.reason),
        pad,
        px(92.0),
        inner_w,
        px(36.0),
        ui_font,
        0,
    );
    let voice_note = if req.spoken_allowed {
        "Exact payload (voice allowed after scroll)"
    } else {
        "Exact payload (manual click required)"
    };
    add_static(hwnd, voice_note, pad, px(132.0), inner_w, px(18.0), ui_font, 0);

    let payload_y = px(154.0) + preview_h;
    state.payload_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            PCWSTR(to_wide(&escaped_payload.replace('\n', "\r\n")).as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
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

    let hint_text = if state.gate.requires_scroll {
        "Scroll to the end first"
    } else {
        ""
    };
    state.scroll_hint_hwnd = add_static(
        hwnd,
        hint_text,
        pad,
        payload_y + payload_h + px(6.0),
        inner_w,
        px(18.0),
        ui_font,
        ID_SCROLL_HINT,
    );

    let btn_y = win_h - px(48.0);
    let btn_h = px(32.0);
    let gap = px(8.0);
    let btn_w = (inner_w - gap * 2) / 3;
    state.allow_hwnd = add_button(hwnd, "Allow", pad, btn_y, btn_w, btn_h, bold_font, ID_ALLOW);
    let _ = unsafe { EnableWindow(state.allow_hwnd, false) };
    add_button(
        hwnd,
        "Deny",
        pad + btn_w + gap,
        btn_y,
        btn_w,
        btn_h,
        ui_font,
        ID_DENY,
    );
    add_button(
        hwnd,
        "Stop",
        pad + (btn_w + gap) * 2,
        btn_y,
        inner_w - (btn_w + gap) * 2,
        btn_h,
        ui_font,
        ID_STOP,
    );

    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
    let _ = unsafe { SetForegroundWindow(hwnd) };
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
                        let _ = unsafe { DestroyWindow(hwnd) };
                        break;
                    }
                }
                ReviewDecision::Deny(why) => {
                    state.decision = Some(ReviewDecision::Deny(why));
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
        if msg.message == WM_KEYDOWN || msg.message == WM_CHAR {
            let vk = msg.wParam.0 as u16;
            if vk == VK_ESCAPE.0 {
                state.decision = Some(ReviewDecision::Stop);
                let _ = unsafe { DestroyWindow(hwnd) };
                break;
            }
            if vk == VK_RETURN.0 && msg.message == WM_KEYDOWN {
                if state.gate.try_allow(Instant::now()) {
                    state.decision = Some(ReviewDecision::Allow);
                    let _ = unsafe { DestroyWindow(hwnd) };
                    break;
                }
                continue;
            }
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
    let decision = state
        .decision
        .take()
        .unwrap_or_else(|| ReviewDecision::Deny("timeout".into()));
    cleanup_gdi(&state, ui_font, bold_font, mono_font);
    decision
}

struct ModalState {
    gate: ConsentGate,
    decision: Option<ReviewDecision>,
    allow_hwnd: HWND,
    payload_hwnd: HWND,
    countdown_hwnd: HWND,
    scroll_hint_hwnd: HWND,
    bg_brush: HBRUSH,
    panel_brush: HBRUSH,
    preview: Option<Bgra>,
    preview_rect: RECT,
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
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                    LRESULT(0)
                }
                ID_DENY => {
                    state.decision = Some(ReviewDecision::Deny("user_denied".into()));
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
                let _ = unsafe { DestroyWindow(hwnd) };
                return LRESULT(0);
            }
            sync_scroll_state(state);
            let allow_now = state.gate.can_allow(now);
            if allow_now != state.last_allow_enabled {
                state.last_allow_enabled = allow_now;
                let _ = unsafe { EnableWindow(state.allow_hwnd, allow_now) };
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
                let color = if ctrl == state.scroll_hint_hwnd || ctrl == state.countdown_hwnd {
                    ACCENT_AMBER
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
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            unsafe {
                let _ = FillRect(hdc, &ps.rcPaint, state.bg_brush);
            }
            if let Some(img) = &state.preview {
                paint_bgra_preview(hdc, img, state.preview_rect);
            }
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            state.decision = Some(ReviewDecision::Deny("closed".into()));
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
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
        let _ = unsafe { SetWindowTextW(state.scroll_hint_hwnd, w!("")) };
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
    let x0 = r.x.clamp(0, w - 1);
    let y0 = r.y.clamp(0, h - 1);
    let x1 = r.right().clamp(0, w - 1);
    let y1 = r.bottom().clamp(0, h - 1);
    for t in 0..2 {
        for x in x0..=x1 {
            set_px(&mut copy, x, (y0 + t).min(h - 1));
            set_px(&mut copy, x, (y1 - t).max(0));
        }
        for y in y0..=y1 {
            set_px(&mut copy, (x0 + t).min(w - 1), y);
            set_px(&mut copy, (x1 - t).max(0), y);
        }
    }
    copy
}

fn set_px(img: &mut Bgra, x: i32, y: i32) {
    let idx = (y as usize * img.width as usize + x as usize) * 4;
    if idx + 4 <= img.data.len() {
        // Amber highlight box (BGRA order).
        img.data[idx] = 0x0B;
        img.data[idx + 1] = 0x9E;
        img.data[idx + 2] = 0xF5;
        img.data[idx + 3] = 0xFF;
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

fn add_button(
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
            w!("BUTTON"),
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

fn category_label(category: RiskCategory) -> &'static str {
    match category {
        RiskCategory::None => "REVIEW",
        RiskCategory::SendMessage => "SEND",
        RiskCategory::Delete => "DELETE",
        RiskCategory::Money => "MONEY",
        RiskCategory::Credentials => "CREDENTIAL",
        RiskCategory::InstallOrSystem => "SYSTEM",
        RiskCategory::CloseWindow => "CLOSE",
        RiskCategory::ShellDestructive => "SHELL",
        RiskCategory::ExternalTainted => "TAINTED",
        RiskCategory::ProtectedApp => "PROTECTED",
        RiskCategory::HardDeny => "BLOCKED",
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
}
