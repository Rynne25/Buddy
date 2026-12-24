use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tracing::warn;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Device,
    ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DT_CENTER, DT_SINGLELINE, DT_VCENTER,
    DeleteObject, DrawTextW, EndPaint, FillRect, HBRUSH, HDC, HFONT, HGDIOBJ, PAINTSTRUCT,
    PS_SOLID, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::Shell::{
    NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_OWNERDRAW, CB_ADDSTRING,
    CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL, CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW,
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextW, GWLP_USERDATA, HMENU, HTCAPTION, HWND_TOPMOST, IDC_ARROW, IsChild, IsWindow,
    KillTimer, LWA_ALPHA, LoadCursorW, MA_NOACTIVATE, MF_DISABLED, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetForegroundWindow,
    SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TPM_BOTTOMALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOVE, WM_NCCREATE,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{Interface, PCWSTR, w};

use crate::types::{
    BuddyConfig, BuddyError, ControlMode, OrchestratorState, RectPx, Result, SafetyPreset,
    VoiceMode,
};
use crate::win::audio::AudioDeviceInfo;

// Layout-identical mirrors of windows_numerics::{Vector2, Matrix3x2} since Cargo.toml omits windows-numerics.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vec2 {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Mat3x2 {
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    m31: f32,
    m32: f32,
}

impl Mat3x2 {
    fn translation(dx: f32, dy: f32) -> Self {
        Self {
            m11: 1.0,
            m12: 0.0,
            m21: 0.0,
            m22: 1.0,
            m31: dx,
            m32: dy,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawEllipse {
    point: Vec2,
    radius_x: f32,
    radius_y: f32,
}

unsafe fn d2d_set_transform(ctx: &ID2D1DeviceContext, mat: &Mat3x2) {
    let f = unsafe {
        std::mem::transmute::<
            unsafe extern "system" fn(*mut core::ffi::c_void, *const _),
            unsafe extern "system" fn(*mut core::ffi::c_void, *const Mat3x2),
        >(windows::core::Interface::vtable(&**ctx).SetTransform)
    };
    unsafe { f(ctx.as_raw(), mat) };
}

unsafe fn d2d_fill_ellipse(
    ctx: &ID2D1DeviceContext,
    ell: &RawEllipse,
    brush: &ID2D1SolidColorBrush,
) {
    let f = unsafe {
        std::mem::transmute::<
            unsafe extern "system" fn(*mut core::ffi::c_void, *const _, *mut core::ffi::c_void),
            unsafe extern "system" fn(*mut core::ffi::c_void, *const RawEllipse, *mut core::ffi::c_void),
        >(windows::core::Interface::vtable(&**ctx).FillEllipse)
    };
    unsafe { f(ctx.as_raw(), ell, brush.as_raw()) };
}

unsafe fn d2d_draw_ellipse(
    ctx: &ID2D1DeviceContext,
    ell: &RawEllipse,
    brush: &ID2D1SolidColorBrush,
    stroke_width: f32,
) {
    let f = unsafe {
        std::mem::transmute::<
            unsafe extern "system" fn(
                *mut core::ffi::c_void,
                *const _,
                *mut core::ffi::c_void,
                f32,
                *mut core::ffi::c_void,
            ),
            unsafe extern "system" fn(
                *mut core::ffi::c_void,
                *const RawEllipse,
                *mut core::ffi::c_void,
                f32,
                *mut core::ffi::c_void,
            ),
        >(windows::core::Interface::vtable(&**ctx).DrawEllipse)
    };
    unsafe { f(ctx.as_raw(), ell, brush.as_raw(), stroke_width, std::ptr::null_mut()) };
}

unsafe fn d2d_draw_line(
    ctx: &ID2D1DeviceContext,
    p0: Vec2,
    p1: Vec2,
    brush: &ID2D1SolidColorBrush,
    stroke_width: f32,
) {
    let f = unsafe {
        std::mem::transmute::<
            unsafe extern "system" fn(
                *mut core::ffi::c_void,
                _,
                _,
                *mut core::ffi::c_void,
                f32,
                *mut core::ffi::c_void,
            ),
            unsafe extern "system" fn(
                *mut core::ffi::c_void,
                Vec2,
                Vec2,
                *mut core::ffi::c_void,
                f32,
                *mut core::ffi::c_void,
            ),
        >(windows::core::Interface::vtable(&**ctx).DrawLine)
    };
    unsafe { f(ctx.as_raw(), p0, p1, brush.as_raw(), stroke_width, std::ptr::null_mut()) };
}

const WM_APP_WAKE: u32 = WM_APP + 1;
const WM_APP_QUIT: u32 = WM_APP + 2;
const WM_APP_SHEET_SUBMIT: u32 = WM_APP + 3;
const WM_APP_SHEET_CANCEL: u32 = WM_APP + 4;
const WM_APP_TRAY: u32 = WM_APP + 5;
const ANIM_TIMER_ID: usize = 1;
const ANIM_INTERVAL_MS: u32 = 16;
const PULSE_DURATION: Duration = Duration::from_millis(360);
const MARK_ARRIVE_DURATION: Duration = Duration::from_millis(500);

const TRAY_ICON_ID: u32 = 1001;

const IDM_TRAY_HEADER: usize = 4001;
const IDM_TRAY_ASK: usize = 4002;
const IDM_TRAY_PTT: usize = 4003;
const IDM_TRAY_LIVE: usize = 4004;
const IDM_TRAY_STOP: usize = 4005;
const IDM_TRAY_SETTINGS: usize = 4006;
const IDM_TRAY_RESET_BAR: usize = 4007;
const IDM_TRAY_QUIT: usize = 4008;

const BAR_W_DIP: f32 = 594.0;
const BAR_H_DIP: f32 = 46.0;
const SHEET_W_DIP: f32 = 472.0;
const SHEET_PROMPT_H_DIP: f32 = 96.0;
const SHEET_REPLY_H_DIP: f32 = 160.0;

// Settings dialog control IDs.
const SET_PRESET: usize = 2001;
const SET_CONTROL: usize = 2002;
const SET_VOICE: usize = 2003;
const SET_URL: usize = 2004;
const SET_KEY_ENV: usize = 2005;
const SET_TTS: usize = 2006;
const SET_MIC: usize = 2007;
const SET_SPEAKER: usize = 2008;
const SET_FX_WARN: usize = 2009;
const SET_SAVE: usize = 2010;
const SET_CLOSE: usize = 2011;

// Sheet drawer control IDs.
const SHEET_TITLE: usize = 3001;
const SHEET_EDIT: usize = 3002;
const SHEET_REPLY_BOX: usize = 3003;
const SHEET_SEND: usize = 3004;
const SHEET_CLOSE: usize = 3005;
const SHEET_COPY: usize = 3006;

// Deep-navy palette aligned with Opensky tokens (Win32 COLORREF is 0x00BBGGRR).
const SET_BG_COLOR: u32 = 0x003A_1C10; // #101c3a surface-bottom
const SET_TOP_COLOR: u32 = 0x005F_3622; // #22365f surface-top
const SET_PANEL_COLOR: u32 = 0x002C_1004; // #04102c well
const SET_BORDER_COLOR: u32 = 0x005F_3622; // #22365f border
const SET_TEXT_COLOR: u32 = 0x00FF_FFFF; // #ffffff text
const SET_TEXT2_COLOR: u32 = 0x00FA_E3D3; // #d3e3fa text-2
const SET_ON_LIGHT_COLOR: u32 = 0x0050_230A; // #0a2350 ink on white pill
const SET_SKY_COLOR: u32 = 0x00FF_8B26; // #268bff sky
const SET_ICE_COLOR: u32 = 0x00FF_D766; // #66d7ff ice
const SET_AMBER_COLOR: u32 = 0x0061_C8FF; // #ffc861 warn

/// User actions emitted from the floating command bar and Settings window.
#[derive(Debug, Clone)]
pub enum UiCommand {
    ToggleMode(ControlMode),
    ToggleLive,
    StartPtt,
    StopAll,
    QuitApp,
    OpenSettings,
    SubmitText(String),
    SaveConfig(Box<BuddyConfig>),
}

/// Visual state mirrored on the overlay UI thread.
#[derive(Debug, Clone)]
pub struct OverlayState {
    pub orch_state: OrchestratorState,
    pub control_mode: ControlMode,
    pub voice_mode: VoiceMode,
    pub safety_preset: SafetyPreset,
    pub status_text: String,
    pub cursor_pos: Option<(f32, f32)>,
    pub cursor_visible: bool,
    pub target_mark: Option<(RectPx, String)>,
    pub target_mark_started: Option<Instant>,
    pub pulse_origin: Option<(f32, f32, Instant)>,
    pub live_active: bool,
    pub fxsound_warning: bool,
    pub config: BuddyConfig,
    pub mic_devices: Vec<AudioDeviceInfo>,
    pub speaker_devices: Vec<AudioDeviceInfo>,
    pub hovered_bar_btn: Option<usize>,
    pub mic_level_src: Option<Arc<AtomicU32>>,
    pub wave_phase: f32,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            orch_state: OrchestratorState::Idle,
            control_mode: ControlMode::Smart,
            voice_mode: VoiceMode::PushToTalk,
            safety_preset: SafetyPreset::Personal,
            status_text: "Idle".to_string(),
            cursor_pos: None,
            cursor_visible: false,
            target_mark: None,
            target_mark_started: None,
            pulse_origin: None,
            live_active: false,
            fxsound_warning: false,
            config: BuddyConfig::default(),
            mic_devices: Vec::new(),
            speaker_devices: Vec::new(),
            hovered_bar_btn: None,
            mic_level_src: None,
            wave_phase: 0.0,
        }
    }
}

enum OverlayMsg {
    SetState(OrchestratorState, String),
    SetMode(ControlMode),
    SetLive(bool),
    SetCursor(f32, f32, bool),
    SetMark(Option<(RectPx, String)>),
    PulseClick(f32, f32),
    SetConfig(Box<BuddyConfig>),
    SetAudioDevices(Vec<AudioDeviceInfo>, Vec<AudioDeviceInfo>),
    SetMicLevelSource(Option<Arc<AtomicU32>>),
    OpenSettings,
    ClearVisuals,
}

/// Thread-safe handle driving the dedicated `"buddy-overlay"` STA UI thread.
pub struct OverlayHandle {
    tx: mpsc::Sender<OverlayMsg>,
    wake_hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl OverlayHandle {
    pub fn spawn(initial_config: BuddyConfig) -> Result<(Self, mpsc::Receiver<UiCommand>)> {
        let (msg_tx, msg_rx) = mpsc::channel::<OverlayMsg>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<UiCommand>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<isize>>();

        let thread = thread::Builder::new()
            .name("buddy-overlay".into())
            .spawn(move || run_overlay_thread(initial_config, msg_rx, cmd_tx, ready_tx))
            .map_err(|e| BuddyError::Overlay(format!("spawn overlay thread failed: {e}")))?;

        let wake_hwnd = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| BuddyError::Overlay("overlay thread timed out starting".into()))??;

        Ok((
            Self {
                tx: msg_tx,
                wake_hwnd,
                thread: Some(thread),
            },
            cmd_rx,
        ))
    }

    pub fn set_state(&self, orch: OrchestratorState, status: impl Into<String>) {
        self.send(OverlayMsg::SetState(orch, status.into()));
    }

    pub fn set_mode(&self, mode: ControlMode) {
        self.send(OverlayMsg::SetMode(mode));
    }

    pub fn set_live(&self, active: bool) {
        self.send(OverlayMsg::SetLive(active));
    }

    pub fn set_cursor(&self, x: f32, y: f32, visible: bool) {
        self.send(OverlayMsg::SetCursor(x, y, visible));
    }

    pub fn set_mark(&self, rect: Option<RectPx>, label: impl Into<String>) {
        self.send(OverlayMsg::SetMark(rect.map(|r| (r, label.into()))));
    }

    pub fn pulse_click(&self, x: f32, y: f32) {
        self.send(OverlayMsg::PulseClick(x, y));
    }

    pub fn set_config(&self, cfg: BuddyConfig) {
        self.send(OverlayMsg::SetConfig(Box::new(cfg)));
    }

    pub fn set_audio_devices(
        &self,
        mics: Vec<AudioDeviceInfo>,
        speakers: Vec<AudioDeviceInfo>,
    ) {
        self.send(OverlayMsg::SetAudioDevices(mics, speakers));
    }

    pub fn set_mic_level_source(&self, level: Option<Arc<AtomicU32>>) {
        self.send(OverlayMsg::SetMicLevelSource(level));
    }

    pub fn open_settings(&self) {
        self.send(OverlayMsg::OpenSettings);
    }

    pub fn clear_visuals(&self) {
        self.send(OverlayMsg::ClearVisuals);
    }

    pub fn close(mut self) {
        self.shutdown_inner();
    }

    fn send(&self, msg: OverlayMsg) {
        let _ = self.tx.send(msg);
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.wake_hwnd as *mut _)),
                WM_APP_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    fn shutdown_inner(&mut self) {
        if self.wake_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.wake_hwnd as *mut _)),
                    WM_APP_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.wake_hwnd = 0;
    }
}

impl Drop for OverlayHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

struct GpuStack {
    _d3d: ID3D11Device,
    _d2d_factory: ID2D1Factory1,
    _d2d_device: ID2D1Device,
    d2d_ctx: ID2D1DeviceContext,
    dcomp: IDCompositionDevice,
    _dwrite: IDWriteFactory,
    fmt_bar: IDWriteTextFormat,
    fmt_chip: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_label: IDWriteTextFormat,
}

impl GpuStack {
    fn new(scale: f32) -> Result<Self> {
        let d3d = create_d3d11_device()?;
        let dxgi: IDXGIDevice = d3d
            .cast()
            .map_err(|e| BuddyError::Overlay(format!("IDXGIDevice cast failed: {e}")))?;
        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None) }
                .map_err(|e| BuddyError::Overlay(format!("D2D1CreateFactory failed: {e}")))?;
        let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi) }
            .map_err(|e| BuddyError::Overlay(format!("D2D CreateDevice failed: {e}")))?;
        let d2d_ctx = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) }
            .map_err(|e| BuddyError::Overlay(format!("CreateDeviceContext failed: {e}")))?;
        unsafe {
            d2d_ctx.SetDpi(96.0, 96.0);
            d2d_ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        let dcomp: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi) }
            .map_err(|e| BuddyError::Overlay(format!("DCompositionCreateDevice failed: {e}")))?;
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map_err(|e| BuddyError::Overlay(format!("DWriteCreateFactory failed: {e}")))?;

        let fmt_bar = make_text_format(
            &dwrite,
            12.0 * scale,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;
        let fmt_chip = make_text_format(
            &dwrite,
            11.0 * scale,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        )?;
        let fmt_badge = make_text_format(
            &dwrite,
            10.5 * scale,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
        )?;
        let fmt_label = make_text_format(
            &dwrite,
            12.0 * scale,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
        )?;

        Ok(Self {
            _d3d: d3d,
            _d2d_factory: d2d_factory,
            _d2d_device: d2d_device,
            d2d_ctx,
            dcomp,
            _dwrite: dwrite,
            fmt_bar,
            fmt_chip,
            fmt_badge,
            fmt_label,
        })
    }

    fn brush(&self, r: f32, g: f32, b: f32, a: f32) -> Result<ID2D1SolidColorBrush> {
        let color = D2D1_COLOR_F { r, g, b, a };
        unsafe { self.d2d_ctx.CreateSolidColorBrush(&color, None) }
            .map_err(|e| BuddyError::Overlay(format!("CreateSolidColorBrush failed: {e}")))
    }
}

struct CompLayer {
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    surface: IDCompositionSurface,
    width: u32,
    height: u32,
}

impl CompLayer {
    fn new(dcomp: &IDCompositionDevice, hwnd: HWND, width: u32, height: u32) -> Result<Self> {
        let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, true) }
            .map_err(|e| BuddyError::Overlay(format!("CreateTargetForHwnd failed: {e}")))?;
        let visual = unsafe { dcomp.CreateVisual() }
            .map_err(|e| BuddyError::Overlay(format!("CreateVisual failed: {e}")))?;
        let surface = unsafe {
            dcomp.CreateSurface(
                width.max(1),
                height.max(1),
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            )
        }
        .map_err(|e| BuddyError::Overlay(format!("CreateSurface failed: {e}")))?;
        unsafe {
            visual
                .SetContent(&surface)
                .map_err(|e| BuddyError::Overlay(format!("SetContent failed: {e}")))?;
            target
                .SetRoot(&visual)
                .map_err(|e| BuddyError::Overlay(format!("SetRoot failed: {e}")))?;
        }
        Ok(Self {
            _target: target,
            _visual: visual,
            surface,
            width: width.max(1),
            height: height.max(1),
        })
    }

    fn begin_draw(&self, d2d_ctx: &ID2D1DeviceContext) -> Result<POINT> {
        let mut offset = POINT::default();
        let dxgi_surface: IDXGISurface = unsafe { self.surface.BeginDraw(None, &mut offset) }
            .map_err(|e| BuddyError::Overlay(format!("surface BeginDraw failed: {e}")))?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let bitmap = unsafe { d2d_ctx.CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props)) }
            .map_err(|e| BuddyError::Overlay(format!("CreateBitmapFromDxgiSurface failed: {e}")))?;
        unsafe {
            d2d_ctx.SetTarget(&bitmap);
            d2d_ctx.BeginDraw();
            let transform = Mat3x2::translation(offset.x as f32, offset.y as f32);
            d2d_set_transform(d2d_ctx, &transform);
            d2d_ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        Ok(offset)
    }

    fn end_draw(&self, gpu: &GpuStack) {
        unsafe {
            if let Err(err) = gpu.d2d_ctx.EndDraw(None, None) {
                warn!(%err, "D2D EndDraw failed");
            }
            gpu.d2d_ctx.SetTarget(None);
            if let Err(err) = self.surface.EndDraw() {
                warn!(%err, "DComp surface EndDraw failed");
            }
            if let Err(err) = gpu.dcomp.Commit() {
                warn!(%err, "DComp Commit failed");
            }
        }
    }
}

#[derive(Clone, Copy)]
struct HitButton {
    rect: D2D_RECT_F,
    action: BarAction,
}

#[derive(Clone, Copy)]
enum BarAction {
    Smart,
    Drive,
    Guide,
    Ask,
    Ptt,
    Live,
    Stop,
    Settings,
}

#[derive(Clone, Copy)]
struct UiRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SheetMode {
    Hidden,
    Ask,
    Reply,
}

struct SheetCtrls {
    hwnd: HWND,
    title: HWND,
    edit: HWND,
    reply_box: HWND,
    send_btn: HWND,
    close_btn: HWND,
    copy_btn: HWND,
    bg_brush: HBRUSH,
    panel_brush: HBRUSH,
    ui_font: HFONT,
    bold_font: HFONT,
    mode: SheetMode,
    prev_fg: HWND,
}

struct SettingsCtrls {
    hwnd: HWND,
    preset: HWND,
    control: HWND,
    voice: HWND,
    url: HWND,
    key_env: HWND,
    tts: HWND,
    mic: HWND,
    speaker: HWND,
    fx_warn: HWND,
    bg_brush: HBRUSH,
    panel_brush: HBRUSH,
    font: HFONT,
}

struct OverlayApp {
    state: OverlayState,
    scale: f32,
    virt_origin: (i32, i32),
    overlay_hwnd: HWND,
    bar_hwnd: HWND,
    gpu: GpuStack,
    overlay_layer: CompLayer,
    bar_layer: CompLayer,
    bar_buttons: Vec<HitButton>,
    cursor_current: Option<(f32, f32)>,
    anim_running: bool,
    msg_rx: mpsc::Receiver<OverlayMsg>,
    cmd_tx: mpsc::Sender<UiCommand>,
    settings: Option<SettingsCtrls>,
    sheet: Option<SheetCtrls>,
}

fn run_overlay_thread(
    initial_config: BuddyConfig,
    msg_rx: mpsc::Receiver<OverlayMsg>,
    cmd_tx: mpsc::Sender<UiCommand>,
    ready_tx: mpsc::Sender<Result<isize>>,
) {
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let uninit = com_hr.is_ok();
    let app_res = build_overlay_app(initial_config, msg_rx, cmd_tx);
    let mut app = match app_res {
        Ok(a) => {
            let _ = ready_tx.send(Ok(a.bar_hwnd.0 as isize));
            a
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            if uninit {
                unsafe { CoUninitialize() };
            }
            return;
        }
    };

    let app_ptr = (&mut *app) as *mut OverlayApp as isize;
    unsafe {
        SetWindowLongPtrW(app.overlay_hwnd, GWLP_USERDATA, app_ptr);
        SetWindowLongPtrW(app.bar_hwnd, GWLP_USERDATA, app_ptr);
    }

    app.render_bar();
    app.render_overlay();
    app.register_tray_icon();

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret <= 0 {
            break;
        }
        if msg.message == WM_KEYDOWN {
            let vk = (msg.wParam.0 & 0xFFFF) as u16;
            if let Some(sh) = &app.sheet
                && sh.mode != SheetMode::Hidden
                && (msg.hwnd == sh.hwnd || unsafe { IsChild(sh.hwnd, msg.hwnd).as_bool() })
            {
                if vk == VK_ESCAPE.0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(sh.hwnd),
                            WM_APP_SHEET_CANCEL,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    continue;
                }
                if vk == VK_RETURN.0 && sh.mode == SheetMode::Ask {
                    unsafe {
                        let _ = PostMessageW(
                            Some(sh.hwnd),
                            WM_APP_SHEET_SUBMIT,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    continue;
                }
            }
            if let Some(st) = &app.settings
                && (msg.hwnd == st.hwnd || unsafe { IsChild(st.hwnd, msg.hwnd).as_bool() })
                && vk == VK_ESCAPE.0
            {
                unsafe {
                    let _ = ShowWindow(st.hwnd, SW_HIDE);
                }
                continue;
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    app.remove_tray_icon();
    app.stop_anim_timer();
    if let Some(sh) = app.sheet.take() {
        unsafe {
            let _ = DestroyWindow(sh.hwnd);
            let _ = DeleteObject(HGDIOBJ(sh.bg_brush.0));
            let _ = DeleteObject(HGDIOBJ(sh.panel_brush.0));
            let _ = DeleteObject(HGDIOBJ(sh.ui_font.0));
            let _ = DeleteObject(HGDIOBJ(sh.bold_font.0));
        }
    }
    if let Some(s) = app.settings.take() {
        unsafe {
            let _ = DestroyWindow(s.hwnd);
            let _ = DeleteObject(HGDIOBJ(s.bg_brush.0));
            let _ = DeleteObject(HGDIOBJ(s.panel_brush.0));
            let _ = DeleteObject(HGDIOBJ(s.font.0));
        }
    }
    unsafe {
        SetWindowLongPtrW(app.overlay_hwnd, GWLP_USERDATA, 0);
        SetWindowLongPtrW(app.bar_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(app.overlay_hwnd);
        let _ = DestroyWindow(app.bar_hwnd);
    }
    drop(app);
    if uninit {
        unsafe { CoUninitialize() };
    }
}

fn build_overlay_app(
    initial_config: BuddyConfig,
    msg_rx: mpsc::Receiver<OverlayMsg>,
    cmd_tx: mpsc::Sender<UiCommand>,
) -> Result<Box<OverlayApp>> {
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    let scale = dpi / 96.0;
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let overlay_class = w!("BuddyOverlayClickThrough");
    let bar_class = w!("BuddyCommandBar");
    let settings_class = w!("BuddySettingsWindow");
    let sheet_class = w!("BuddySheetWindow");
    unsafe {
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: overlay_class,
            ..Default::default()
        });
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: bar_class,
            ..Default::default()
        });
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: settings_class,
            ..Default::default()
        });
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(sheet_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: sheet_class,
            ..Default::default()
        });
    }

    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);

    let overlay_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            overlay_class,
            w!("Buddy Overlay"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| BuddyError::Overlay(format!("overlay CreateWindowExW failed: {e}")))?
    };
    let _ = unsafe { SetLayeredWindowAttributes(overlay_hwnd, COLORREF(0), 255, LWA_ALPHA) };
    let _ = unsafe { SetWindowDisplayAffinity(overlay_hwnd, WDA_EXCLUDEFROMCAPTURE) };

    let bar_w = (BAR_W_DIP * scale).round() as i32;
    let bar_h = (BAR_H_DIP * scale).round() as i32;
    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            Default::default(),
        )
    };
    let bar_x = work.left + ((work.right - work.left) - bar_w) / 2;
    let bar_y = work.top + (12.0 * scale).round() as i32;

    let bar_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            bar_class,
            w!("Buddy Bar"),
            WS_POPUP,
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| BuddyError::Overlay(format!("bar CreateWindowExW failed: {e}")))?
    };
    let _ = unsafe { SetWindowDisplayAffinity(bar_hwnd, WDA_EXCLUDEFROMCAPTURE) };

    let gpu = GpuStack::new(scale)?;
    let overlay_layer = CompLayer::new(&gpu.dcomp, overlay_hwnd, vw as u32, vh as u32)?;
    let bar_layer = CompLayer::new(&gpu.dcomp, bar_hwnd, bar_w as u32, bar_h as u32)?;

    unsafe {
        let _ = ShowWindow(overlay_hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(bar_hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            overlay_hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let _ = SetWindowPos(
            bar_hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    let state = OverlayState {
        control_mode: initial_config.control_mode,
        voice_mode: initial_config.voice_mode,
        safety_preset: initial_config.safety_preset,
        config: initial_config,
        ..OverlayState::default()
    };

    Ok(Box::new(OverlayApp {
        state,
        scale,
        virt_origin: (vx, vy),
        overlay_hwnd,
        bar_hwnd,
        gpu,
        overlay_layer,
        bar_layer,
        bar_buttons: Vec::new(),
        cursor_current: None,
        anim_running: false,
        msg_rx,
        cmd_tx,
        settings: None,
        sheet: None,
    }))
}

impl OverlayApp {
    fn drain_messages(&mut self) {
        let mut need_overlay = false;
        let mut need_bar = false;
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                OverlayMsg::SetState(orch, text) => {
                    self.state.orch_state = orch;
                    self.state.status_text = text.clone();
                    need_bar = true;
                    if matches!(
                        orch,
                        OrchestratorState::PttListening
                            | OrchestratorState::LiveActive
                            | OrchestratorState::Planning
                            | OrchestratorState::Acting
                    ) {
                        self.ensure_anim_timer();
                        if self.sheet.as_ref().is_some_and(|sh| sh.mode == SheetMode::Reply) {
                            self.hide_sheet(false);
                        }
                    } else if should_auto_show_reply_sheet(orch, &text) {
                        self.show_reply_sheet(&text);
                    }
                }
                OverlayMsg::SetMode(mode) => {
                    self.state.control_mode = mode;
                    self.state.config.control_mode = mode;
                    need_bar = true;
                }
                OverlayMsg::SetLive(active) => {
                    self.state.live_active = active;
                    need_bar = true;
                }
                OverlayMsg::SetCursor(x, y, visible) => {
                    self.state.cursor_pos = Some((x, y));
                    self.state.cursor_visible = visible;
                    if self.cursor_current.is_none() {
                        self.cursor_current = Some((x, y));
                    }
                    need_overlay = true;
                    if visible {
                        self.ensure_anim_timer();
                    }
                }
                OverlayMsg::SetMark(mark) => {
                    self.state.target_mark = mark;
                    self.state.target_mark_started =
                        self.state.target_mark.as_ref().map(|_| Instant::now());
                    need_overlay = true;
                    if self.state.target_mark.is_some() {
                        self.ensure_anim_timer();
                    }
                }
                OverlayMsg::PulseClick(x, y) => {
                    self.state.pulse_origin = Some((x, y, Instant::now()));
                    need_overlay = true;
                    self.ensure_anim_timer();
                }
                OverlayMsg::SetConfig(cfg) => {
                    let cfg = *cfg;
                    self.state.control_mode = cfg.control_mode;
                    self.state.voice_mode = cfg.voice_mode;
                    self.state.safety_preset = cfg.safety_preset;
                    self.state.config = cfg;
                    self.sync_settings_controls();
                    need_bar = true;
                }
                OverlayMsg::SetAudioDevices(mics, speakers) => {
                    self.state.fxsound_warning =
                        speakers.iter().any(|d| d.is_fxsound) || mics.iter().any(|d| d.is_fxsound);
                    self.state.mic_devices = mics;
                    self.state.speaker_devices = speakers;
                    self.sync_settings_controls();
                }
                OverlayMsg::SetMicLevelSource(src) => {
                    self.state.mic_level_src = src;
                    if self.state.mic_level_src.is_some() {
                        self.ensure_anim_timer();
                    }
                    need_bar = true;
                }
                OverlayMsg::OpenSettings => {
                    self.open_or_show_settings();
                }
                OverlayMsg::ClearVisuals => {
                    self.state.cursor_visible = false;
                    self.state.target_mark = None;
                    self.state.target_mark_started = None;
                    self.state.pulse_origin = None;
                    need_overlay = true;
                }
            }
        }
        if need_overlay {
            self.render_overlay();
        }
        if need_bar {
            self.render_bar();
            self.update_tray_tooltip();
        }
    }

    fn ensure_anim_timer(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            let _ = unsafe { SetTimer(Some(self.overlay_hwnd), ANIM_TIMER_ID, ANIM_INTERVAL_MS, None) };
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_running {
            self.anim_running = false;
            let _ = unsafe { KillTimer(Some(self.overlay_hwnd), ANIM_TIMER_ID) };
        }
    }

    fn tick_animation(&mut self) {
        let mut keep_going = false;
        let mut redraw_overlay = false;
        if let (Some((tx, ty)), Some((cx, cy))) = (self.state.cursor_pos, self.cursor_current) {
            let dx = tx - cx;
            let dy = ty - cy;
            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                self.cursor_current = Some((cx + dx * 0.35, cy + dy * 0.35));
                keep_going = true;
                redraw_overlay = true;
            } else {
                self.cursor_current = Some((tx, ty));
            }
        }
        if let Some((_, _, started)) = self.state.pulse_origin {
            if started.elapsed() < PULSE_DURATION {
                keep_going = true;
                redraw_overlay = true;
            } else {
                self.state.pulse_origin = None;
                redraw_overlay = true;
            }
        }
        if let Some(started) = self.state.target_mark_started {
            if self.state.target_mark.is_some() && started.elapsed() < MARK_ARRIVE_DURATION {
                keep_going = true;
                redraw_overlay = true;
            } else {
                self.state.target_mark_started = None;
            }
        }
        let bar_anim = matches!(
            self.state.orch_state,
            OrchestratorState::PttListening
                | OrchestratorState::LiveActive
                | OrchestratorState::Planning
                | OrchestratorState::Acting
        ) || self.state.mic_level_src.is_some();
        if bar_anim {
            self.state.wave_phase += 0.14;
            self.render_bar();
            keep_going = true;
        }
        if redraw_overlay {
            self.render_overlay();
        }
        if !keep_going {
            self.stop_anim_timer();
        }
    }

    fn render_overlay(&self) {
        let Ok(_) = self.overlay_layer.begin_draw(&self.gpu.d2d_ctx) else {
            return;
        };
        let (ox, oy) = (self.virt_origin.0 as f32, self.virt_origin.1 as f32);
        let vw = self.overlay_layer.width as f32;
        let vh = self.overlay_layer.height as f32;
        let ctx = &self.gpu.d2d_ctx;

        if let Some((rect, ref label)) = self.state.target_mark {
            let arrive = self
                .state
                .target_mark_started
                .map(|s| (s.elapsed().as_secs_f32() / MARK_ARRIVE_DURATION.as_secs_f32()).clamp(0.0, 1.0))
                .unwrap_or(1.0);
            let ease = 1.0 - (1.0 - arrive).powi(3);
            let alpha = (arrive / 0.28).clamp(0.2, 1.0);
            let expand = (1.0 - ease) * 6.0 * self.scale;

            if let (Ok(halo), Ok(stroke), Ok(soft_fill), Ok(bg), Ok(fg)) = (
                self.gpu.brush(1.0, 1.0, 1.0, 0.94 * alpha),         // white outer halo
                self.gpu.brush(0.149, 0.545, 1.0, 0.98 * alpha),       // #268bff sky
                self.gpu.brush(0.149, 0.545, 1.0, 0.08 * alpha),
                self.gpu.brush(0.063, 0.110, 0.227, 0.95 * alpha),     // #101c3a caption card
                self.gpu.brush(1.0, 1.0, 1.0, alpha),
            ) {
                let r = D2D_RECT_F {
                    left: rect.x as f32 - ox - expand,
                    top: rect.y as f32 - oy - expand,
                    right: rect.right() as f32 - ox + expand,
                    bottom: rect.bottom() as f32 - oy + expand,
                };
                let rr_outer = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: r.left - 1.5 * self.scale,
                        top: r.top - 1.5 * self.scale,
                        right: r.right + 1.5 * self.scale,
                        bottom: r.bottom + 1.5 * self.scale,
                    },
                    radiusX: 8.0 * self.scale,
                    radiusY: 8.0 * self.scale,
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: 7.0 * self.scale,
                    radiusY: 7.0 * self.scale,
                };
                unsafe {
                    ctx.FillRoundedRectangle(&rr, &soft_fill);
                    ctx.DrawRoundedRectangle(&rr_outer, &halo, 2.0 * self.scale, None);
                    ctx.DrawRoundedRectangle(&rr, &stroke, 2.8 * self.scale, None);
                }
                if !label.is_empty() {
                    let pill_w = ((label.chars().count() as f32 * 7.4) + 20.0)
                        .clamp(60.0, 290.0)
                        * self.scale;
                    let pill_h = 24.0 * self.scale;
                    let pill_left = r.left.clamp(6.0, (vw - pill_w - 6.0).max(6.0));
                    let pill_top = if r.top >= pill_h + 10.0 * self.scale {
                        r.top - pill_h - 6.0 * self.scale
                    } else {
                        (r.bottom + 6.0 * self.scale).min((vh - pill_h - 6.0).max(6.0))
                    };
                    let pill_rect = D2D_RECT_F {
                        left: pill_left,
                        top: pill_top,
                        right: pill_left + pill_w,
                        bottom: pill_top + pill_h,
                    };
                    let pill_rr = D2D1_ROUNDED_RECT {
                        rect: pill_rect,
                        radiusX: 8.0 * self.scale,
                        radiusY: 8.0 * self.scale,
                    };
                    let text_rect = D2D_RECT_F {
                        left: pill_rect.left + 9.0 * self.scale,
                        top: pill_rect.top,
                        right: pill_rect.right - 7.0 * self.scale,
                        bottom: pill_rect.bottom,
                    };
                    let wide: Vec<u16> = label.encode_utf16().collect();
                    unsafe {
                        ctx.FillRoundedRectangle(&pill_rr, &bg);
                        ctx.DrawRoundedRectangle(&pill_rr, &halo, 1.5 * self.scale, None);
                        ctx.DrawRoundedRectangle(&pill_rr, &stroke, 1.2 * self.scale, None);
                        ctx.DrawText(
                            &wide,
                            &self.gpu.fmt_label,
                            &text_rect,
                            &fg,
                            Default::default(),
                            Default::default(),
                        );
                    }
                }
            }
        }

        if let Some((px, py, started)) = self.state.pulse_origin {
            let t = (started.elapsed().as_secs_f32() / PULSE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            let radius = (8.0 + 30.0 * ease) * self.scale;
            let alpha = (1.0 - t) * 0.90;
            if let (Ok(halo), Ok(ring)) = (
                self.gpu.brush(1.0, 1.0, 1.0, alpha * 0.65),
                self.gpu.brush(0.149, 0.545, 1.0, alpha), // #268bff sky ripple
            ) {
                let ell_outer = RawEllipse {
                    point: Vec2 {
                        x: px - ox,
                        y: py - oy,
                    },
                    radius_x: radius + 2.0 * self.scale,
                    radius_y: radius + 2.0 * self.scale,
                };
                let ell = RawEllipse {
                    point: Vec2 {
                        x: px - ox,
                        y: py - oy,
                    },
                    radius_x: radius,
                    radius_y: radius,
                };
                unsafe {
                    d2d_draw_ellipse(ctx, &ell_outer, &halo, 1.5 * self.scale);
                    d2d_draw_ellipse(ctx, &ell, &ring, 2.6 * self.scale);
                }
            }
        }

        if self.state.cursor_visible
            && let Some((cx, cy)) = self.cursor_current.or(self.state.cursor_pos)
        {
            let x = cx - ox;
            let y = cy - oy;
            let s = self.scale;
            if let (Ok(glow), Ok(fill), Ok(border)) = (
                self.gpu.brush(0.400, 0.843, 1.0, 0.24),
                self.gpu.brush(0.149, 0.545, 1.0, 0.98), // #268bff sky pointer
                self.gpu.brush(1.0, 1.0, 1.0, 0.98),
            ) {
                let halo = RawEllipse {
                    point: Vec2 { x, y },
                    radius_x: 10.0 * s,
                    radius_y: 10.0 * s,
                };
                // Crisp pointer chevron with white outer outline and tip exactly at (x, y).
                let tip = Vec2 { x, y };
                let left_wing = Vec2 {
                    x: x + 2.0 * s,
                    y: y + 17.0 * s,
                };
                let notch = Vec2 {
                    x: x + 6.5 * s,
                    y: y + 12.5 * s,
                };
                let right_wing = Vec2 {
                    x: x + 13.5 * s,
                    y: y + 12.5 * s,
                };
                let tail_end = Vec2 {
                    x: x + 11.5 * s,
                    y: y + 20.5 * s,
                };
                unsafe {
                    d2d_fill_ellipse(ctx, &halo, &glow);
                    for (a, b) in [
                        (tip, left_wing),
                        (tip, right_wing),
                        (left_wing, notch),
                        (notch, right_wing),
                        (notch, tail_end),
                    ] {
                        d2d_draw_line(ctx, a, b, &border, 4.2 * s);
                    }
                    for (a, b) in [
                        (tip, left_wing),
                        (tip, right_wing),
                        (left_wing, notch),
                        (notch, right_wing),
                        (notch, tail_end),
                    ] {
                        d2d_draw_line(ctx, a, b, &fill, 2.0 * s);
                    }
                }
            }
        }

        self.overlay_layer.end_draw(&self.gpu);
    }

    fn render_bar(&mut self) {
        let Ok(_) = self.bar_layer.begin_draw(&self.gpu.d2d_ctx) else {
            return;
        };
        let s = self.scale;
        let w = self.bar_layer.width as f32;
        let h = self.bar_layer.height as f32;
        let ctx = &self.gpu.d2d_ctx;

        // Alpha >= 2/255 hit surface across full bar bounds ensures reliable DWM click routing.
        let (
            Ok(hit_bg),
            Ok(pill_bg),
            Ok(pill_inner),
            Ok(well_bg),
            Ok(border),
            Ok(fg),
            Ok(fg_dim),
            Ok(muted),
            Ok(hover_bg),
            Ok(active_bg),
            Ok(stop_bg),
            Ok(stop_hover),
            Ok(ice),
            Ok(sky_deep),
            Ok(sky_bright),
        ) = (
            self.gpu.brush(1.0, 1.0, 1.0, 2.0 / 255.0),
            self.gpu.brush(0.063, 0.110, 0.227, 0.96), // #101c3a surface-bottom
            self.gpu.brush(0.133, 0.212, 0.373, 0.44), // #22365f surface-top sheen
            self.gpu.brush(0.016, 0.063, 0.173, 0.90), // #04102c segmented well
            self.gpu.brush(1.0, 1.0, 1.0, 0.16),       // translucent glass border
            self.gpu.brush(1.0, 1.0, 1.0, 0.98),       // #ffffff
            self.gpu.brush(0.827, 0.890, 0.980, 0.85), // #d3e3fa text-2
            self.gpu.brush(1.0, 1.0, 1.0, 0.10),       // #ffffff1a fill
            self.gpu.brush(1.0, 1.0, 1.0, 0.20),       // #ffffff33 fill-hover
            self.gpu.brush(0.090, 0.388, 0.902, 0.96), // #1763e6 accent
            self.gpu.brush(0.78, 0.22, 0.24, 0.88),    // muted stop pill
            self.gpu.brush(0.95, 0.30, 0.30, 0.98),
            self.gpu.brush(0.400, 0.843, 1.0, 0.95),   // #66d7ff ice
            self.gpu.brush(0.043, 0.169, 0.420, 1.0),  // deep emblem sky
            self.gpu.brush(0.149, 0.545, 1.0, 0.92),   // #268bff horizon glow
        ) else {
            self.bar_layer.end_draw(&self.gpu);
            return;
        };

        let full = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: h,
        };
        let pill = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 1.0,
                top: 1.0,
                right: w - 1.0,
                bottom: h - 1.0,
            },
            radiusX: (h - 2.0) / 2.0,
            radiusY: (h - 2.0) / 2.0,
        };
        let sheen = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 2.0,
                top: 2.0,
                right: w - 2.0,
                bottom: h * 0.54,
            },
            radiusX: (h - 4.0) / 2.2,
            radiusY: (h - 4.0) / 2.2,
        };
        unsafe {
            ctx.FillRectangle(&full, &hit_bg);
            ctx.FillRoundedRectangle(&pill, &pill_bg);
            ctx.FillRoundedRectangle(&sheen, &pill_inner);
            ctx.DrawRoundedRectangle(&pill, &border, 1.0 * s, None);
        }

        // Opensky-inspired Buddy horizon emblem (26x26) on the left + animated state beacon.
        let emb_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 10.0 * s,
                top: (h - 26.0 * s) / 2.0,
                right: 36.0 * s,
                bottom: (h + 26.0 * s) / 2.0,
            },
            radiusX: 9.0 * s,
            radiusY: 9.0 * s,
        };
        let emb_low = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 11.0 * s,
                top: h / 2.0,
                right: 35.0 * s,
                bottom: (h + 24.0 * s) / 2.0,
            },
            radiusX: 6.0 * s,
            radiusY: 6.0 * s,
        };
        unsafe {
            ctx.FillRoundedRectangle(&emb_rr, &sky_deep);
            ctx.FillRoundedRectangle(&emb_low, &sky_bright);
            ctx.DrawRoundedRectangle(&emb_rr, &border, 1.0 * s, None);
            d2d_draw_line(
                ctx,
                Vec2 { x: 14.5 * s, y: h / 2.0 + 3.0 * s },
                Vec2 { x: 20.5 * s, y: h / 2.0 - 4.5 * s },
                &ice,
                1.8 * s,
            );
            d2d_draw_line(
                ctx,
                Vec2 { x: 20.5 * s, y: h / 2.0 - 4.5 * s },
                Vec2 { x: 26.5 * s, y: h / 2.0 + 1.5 * s },
                &fg,
                1.8 * s,
            );
            d2d_draw_line(
                ctx,
                Vec2 { x: 24.5 * s, y: h / 2.0 - 0.5 * s },
                Vec2 { x: 31.5 * s, y: h / 2.0 + 3.0 * s },
                &ice,
                1.6 * s,
            );
        }

        let (dr, dg, db) = status_rgb(self.state.orch_state);
        if let (Ok(dot_halo), Ok(dot_brush)) = (
            self.gpu.brush(dr, dg, db, 0.34),
            self.gpu.brush(dr, dg, db, 1.0),
        ) {
            let dot_x = 34.0 * s;
            let dot_y = h / 2.0 + 9.0 * s;
            let halo = RawEllipse {
                point: Vec2 { x: dot_x, y: dot_y },
                radius_x: 5.8 * s,
                radius_y: 5.8 * s,
            };
            let dot = RawEllipse {
                point: Vec2 { x: dot_x, y: dot_y },
                radius_x: 3.2 * s,
                radius_y: 3.2 * s,
            };
            unsafe {
                d2d_fill_ellipse(ctx, &halo, &dot_halo);
                d2d_fill_ellipse(ctx, &dot, &dot_brush);
            }
        }

        let show_wave = matches!(
            self.state.orch_state,
            OrchestratorState::PttListening
                | OrchestratorState::LiveActive
                | OrchestratorState::Planning
        );
        let status_right = if show_wave { 122.0 * s } else { 170.0 * s };
        let short_status: String = self
            .state
            .status_text
            .chars()
            .take(if show_wave { 12 } else { 18 })
            .collect();
        let status_rect = D2D_RECT_F {
            left: 43.0 * s,
            top: 0.0,
            right: status_right,
            bottom: h,
        };
        let status_w: Vec<u16> = short_status.encode_utf16().collect();
        unsafe {
            ctx.DrawText(
                &status_w,
                &self.gpu.fmt_bar,
                &status_rect,
                &fg,
                Default::default(),
                Default::default(),
            );
        }

        // Opensky 2-layer mountain-ridge waveform driven by actual mic RMS energy.
        if show_wave {
            let raw_level = self
                .state
                .mic_level_src
                .as_ref()
                .map(|a| f32::from_bits(a.load(Ordering::Acquire)))
                .unwrap_or(0.0);
            let amp = if self.state.orch_state == OrchestratorState::Planning {
                0.30
            } else {
                (raw_level * 9.5).clamp(0.10, 1.0)
            };
            let wave_x0 = 117.0 * s;
            let wave_w = 52.0 * s;
            let base_y = h - 9.0 * s;
            let max_rise = 21.0 * s;
            let time = self.state.wave_phase;
            let Ok(ice_fill) = self.gpu.brush(0.400, 0.843, 1.0, 0.36) else {
                self.bar_layer.end_draw(&self.gpu);
                return;
            };
            let Ok(white_fill) = self.gpu.brush(1.0, 1.0, 1.0, 0.90) else {
                self.bar_layer.end_draw(&self.gpu);
                return;
            };

            let steps = 26usize;
            let step_w = wave_w / steps as f32;
            for (fill_brush, crest_brush, pace, stretch) in [
                (&ice_fill, &ice, 1.7_f32, 1.10_f32),
                (&white_fill, &fg, 1.0_f32, 0.84_f32),
            ] {
                let mut prev_pt: Option<Vec2> = None;
                for i in 0..=steps {
                    let u = i as f32 / steps as f32;
                    let edge = (std::f32::consts::PI * u).sin();
                    let peak = opensky_ridge(u * 4.5 + time / pace, 5.0 + pace * 9.0);
                    let rise = edge * (1.8 + peak * (3.8 + amp * 17.0)) * stretch * s;
                    let py = (base_y - rise.min(max_rise)).max(8.0 * s);
                    let px = wave_x0 + u * wave_w;
                    let slice = D2D_RECT_F {
                        left: px - step_w * 0.52,
                        top: py,
                        right: px + step_w * 0.52,
                        bottom: base_y,
                    };
                    unsafe {
                        ctx.FillRectangle(&slice, fill_brush);
                        if let Some(prev) = prev_pt {
                            d2d_draw_line(ctx, prev, Vec2 { x: px, y: py }, crest_brush, 1.25 * s);
                        }
                    }
                    prev_pt = Some(Vec2 { x: px, y: py });
                }
            }
        }

        self.bar_buttons.clear();
        let btn_h = 26.0 * s;
        let btn_y = (h - btn_h) / 2.0;

        // Segmented control capsule: Smart | Drive | Guide.
        let seg_x = 175.0 * s;
        let seg_w = 144.0 * s;
        let seg_well = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: seg_x,
                top: btn_y - 2.0 * s,
                right: seg_x + seg_w,
                bottom: btn_y + btn_h + 2.0 * s,
            },
            radiusX: 14.0 * s,
            radiusY: 14.0 * s,
        };
        unsafe {
            ctx.FillRoundedRectangle(&seg_well, &well_bg);
            ctx.DrawRoundedRectangle(&seg_well, &border, 1.0 * s, None);
        }

        let ask_open = self
            .sheet
            .as_ref()
            .is_some_and(|sh| sh.mode == SheetMode::Ask);
        let seg_specs: [(&str, f32, BarAction, bool); 3] = [
            ("Smart", 46.0, BarAction::Smart, self.state.control_mode == ControlMode::Smart),
            ("Drive", 46.0, BarAction::Drive, self.state.control_mode == ControlMode::Drive),
            ("Guide", 46.0, BarAction::Guide, self.state.control_mode == ControlMode::Guide),
        ];
        let mut sx = seg_x + 3.0 * s;
        for (idx, (label, width_dip, action, active)) in seg_specs.into_iter().enumerate() {
            let hovered = self.state.hovered_bar_btn == Some(idx);
            let rect = D2D_RECT_F {
                left: sx,
                top: btn_y,
                right: sx + width_dip * s,
                bottom: btn_y + btn_h,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 11.5 * s,
                radiusY: 11.5 * s,
            };
            if active || hovered {
                let fill = if active { &active_bg } else { &hover_bg };
                unsafe { ctx.FillRoundedRectangle(&rr, fill) };
            }
            let text_brush = if active || hovered { &fg } else { &fg_dim };
            let wide: Vec<u16> = label.encode_utf16().collect();
            unsafe {
                ctx.DrawText(
                    &wide,
                    &self.gpu.fmt_chip,
                    &rect,
                    text_brush,
                    Default::default(),
                    Default::default(),
                );
            }
            self.bar_buttons.push(HitButton { rect, action });
            sx += width_dip * s;
        }

        let mut x = seg_x + seg_w + 6.0 * s;
        let specs: [(&str, f32, BarAction, bool, bool); 5] = [
            ("Ask", 40.0, BarAction::Ask, ask_open, false),
            (
                if self.state.orch_state == OrchestratorState::PttListening {
                    "Rec"
                } else {
                    "PTT"
                },
                42.0,
                BarAction::Ptt,
                self.state.orch_state == OrchestratorState::PttListening,
                false,
            ),
            ("Live", 42.0, BarAction::Live, self.state.live_active, false),
            ("Stop", 46.0, BarAction::Stop, false, true),
            ("Cfg", 38.0, BarAction::Settings, false, false),
        ];
        for (offset, (label, width_dip, action, active, is_stop)) in specs.into_iter().enumerate() {
            let idx = offset + 3;
            let hovered = self.state.hovered_bar_btn == Some(idx);
            let rect = D2D_RECT_F {
                left: x,
                top: btn_y,
                right: x + width_dip * s,
                bottom: btn_y + btn_h,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 11.5 * s,
                radiusY: 11.5 * s,
            };
            let fill = if is_stop {
                if hovered { &stop_hover } else { &stop_bg }
            } else if active {
                &active_bg
            } else if hovered {
                &hover_bg
            } else {
                &muted
            };
            let text_brush = if active || is_stop || hovered { &fg } else { &fg_dim };
            let wide: Vec<u16> = label.encode_utf16().collect();
            unsafe {
                ctx.FillRoundedRectangle(&rr, fill);
                ctx.DrawText(
                    &wide,
                    &self.gpu.fmt_chip,
                    &rect,
                    text_brush,
                    Default::default(),
                    Default::default(),
                );
            }
            self.bar_buttons.push(HitButton { rect, action });
            x += (width_dip + 5.0) * s;
        }

        // Subtle safety preset badge on the far right so the user knows current autonomy at a glance.
        let preset_badge = match self.state.safety_preset {
            SafetyPreset::Careful => "C",
            SafetyPreset::Personal => "P",
            SafetyPreset::Free => "F",
        };
        let badge_rect = D2D_RECT_F {
            left: x + 1.0 * s,
            top: btn_y + 2.0 * s,
            right: x + 23.0 * s,
            bottom: btn_y + btn_h - 2.0 * s,
        };
        let badge_rr = D2D1_ROUNDED_RECT {
            rect: badge_rect,
            radiusX: 9.0 * s,
            radiusY: 9.0 * s,
        };
        let badge_w: Vec<u16> = preset_badge.encode_utf16().collect();
        unsafe {
            ctx.FillRoundedRectangle(&badge_rr, &well_bg);
            ctx.DrawRoundedRectangle(&badge_rr, &border, 1.0 * s, None);
            ctx.DrawText(
                &badge_w,
                &self.gpu.fmt_badge,
                &badge_rect,
                &fg_dim,
                Default::default(),
                Default::default(),
            );
        }

        self.bar_layer.end_draw(&self.gpu);
    }

    fn handle_bar_click(&mut self, x: f32, y: f32) -> bool {
        let hit = self.bar_buttons.iter().find(|btn| {
            x >= btn.rect.left && x <= btn.rect.right && y >= btn.rect.top && y <= btn.rect.bottom
        });
        let Some(action) = hit.map(|b| b.action) else {
            return false;
        };
        match action {
            BarAction::Ask => {
                self.toggle_ask_sheet();
            }
            BarAction::Smart => {
                let _ = self.cmd_tx.send(UiCommand::ToggleMode(ControlMode::Smart));
            }
            BarAction::Drive => {
                let _ = self.cmd_tx.send(UiCommand::ToggleMode(ControlMode::Drive));
            }
            BarAction::Guide => {
                let _ = self.cmd_tx.send(UiCommand::ToggleMode(ControlMode::Guide));
            }
            BarAction::Ptt => {
                let _ = self.cmd_tx.send(UiCommand::StartPtt);
            }
            BarAction::Live => {
                let _ = self.cmd_tx.send(UiCommand::ToggleLive);
            }
            BarAction::Stop => {
                let _ = self.cmd_tx.send(UiCommand::StopAll);
            }
            BarAction::Settings => {
                let _ = self.cmd_tx.send(UiCommand::OpenSettings);
            }
        }
        true
    }

    fn open_or_show_settings(&mut self) {
        if self.settings.is_none()
            && let Ok(ctrls) = create_settings_window(self.scale, self as *mut OverlayApp as isize)
        {
            self.settings = Some(ctrls);
        }
        self.sync_settings_controls();
        if let Some(s) = &self.settings {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    s.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn sync_settings_controls(&self) {
        let Some(s) = &self.settings else {
            return;
        };
        let preset_idx = match self.state.config.safety_preset {
            SafetyPreset::Careful => 0,
            SafetyPreset::Personal => 1,
            SafetyPreset::Free => 2,
        };
        let control_idx = match self.state.config.control_mode {
            ControlMode::Smart => 0,
            ControlMode::Drive => 1,
            ControlMode::Guide => 2,
        };
        let voice_idx = match self.state.config.voice_mode {
            VoiceMode::PushToTalk => 0,
            VoiceMode::Live => 1,
        };
        unsafe {
            SendMessageW(s.preset, CB_SETCURSEL, Some(WPARAM(preset_idx)), Some(LPARAM(0)));
            SendMessageW(s.control, CB_SETCURSEL, Some(WPARAM(control_idx)), Some(LPARAM(0)));
            SendMessageW(s.voice, CB_SETCURSEL, Some(WPARAM(voice_idx)), Some(LPARAM(0)));
            let _ = SetWindowTextW(s.url, PCWSTR(to_wide(&self.state.config.aistudio_url).as_ptr()));
            let key_env = self.state.config.api_key_env.as_deref().unwrap_or("");
            let _ = SetWindowTextW(s.key_env, PCWSTR(to_wide(key_env).as_ptr()));
            SendMessageW(
                s.tts,
                BM_SETCHECK,
                Some(WPARAM(usize::from(self.state.config.tts_enabled))),
                Some(LPARAM(0)),
            );
            populate_device_combo(
                s.mic,
                &self.state.mic_devices,
                self.state.config.mic_device_name.as_deref(),
            );
            populate_device_combo(
                s.speaker,
                &self.state.speaker_devices,
                self.state.config.speaker_device_name.as_deref(),
            );
            let warn = if self.state.fxsound_warning {
                "Warning: FxSound detected — loopback echo risk (soft-mute active)"
            } else {
                ""
            };
            let _ = SetWindowTextW(s.fx_warn, PCWSTR(to_wide(warn).as_ptr()));
        }
    }

    fn save_settings_and_hide(&mut self) {
        let Some(s) = &self.settings else {
            return;
        };
        let mut cfg = self.state.config.clone();
        cfg.safety_preset = match combo_sel(s.preset) {
            0 => SafetyPreset::Careful,
            2 => SafetyPreset::Free,
            _ => SafetyPreset::Personal,
        };
        cfg.control_mode = match combo_sel(s.control) {
            1 => ControlMode::Drive,
            2 => ControlMode::Guide,
            _ => ControlMode::Smart,
        };
        cfg.voice_mode = match combo_sel(s.voice) {
            1 => VoiceMode::Live,
            _ => VoiceMode::PushToTalk,
        };
        let url = read_window_text(s.url);
        if !url.trim().is_empty() {
            cfg.aistudio_url = url.trim().to_string();
        }
        let key_env = read_window_text(s.key_env);
        cfg.api_key_env = (!key_env.trim().is_empty()).then(|| key_env.trim().to_string());
        cfg.tts_enabled =
            unsafe { SendMessageW(s.tts, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 } != 0;
        cfg.mic_device_name = selected_device_name(s.mic, &self.state.mic_devices);
        cfg.speaker_device_name = selected_device_name(s.speaker, &self.state.speaker_devices);

        self.state.control_mode = cfg.control_mode;
        self.state.voice_mode = cfg.voice_mode;
        self.state.safety_preset = cfg.safety_preset;
        self.state.config = cfg.clone();
        unsafe {
            let _ = ShowWindow(s.hwnd, SW_HIDE);
        }
        let _ = self.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
        self.render_bar();
    }

    fn toggle_ask_sheet(&mut self) {
        if self
            .sheet
            .as_ref()
            .is_some_and(|sh| sh.mode == SheetMode::Ask)
        {
            self.hide_sheet(true);
        } else {
            self.show_ask_sheet();
        }
    }

    fn ensure_sheet(&mut self) -> bool {
        if self.sheet.is_none()
            && let Ok(sh) = create_sheet_window(self.scale, self as *mut OverlayApp as isize)
        {
            self.sheet = Some(sh);
        }
        self.sheet.is_some()
    }

    fn anchor_sheet_rect(&self, width_dip: f32, height_dip: f32) -> UiRect {
        let px = |d: f32| -> i32 { (d * self.scale).round() as i32 };
        let sw = px(width_dip);
        let sh = px(height_dip);
        let mut bar_r = RECT::default();
        let _ = unsafe { GetWindowRect(self.bar_hwnd, &mut bar_r) };
        let mut work = RECT::default();
        let _ = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            )
        };
        let cx = (bar_r.left + bar_r.right) / 2;
        let x = (cx - sw / 2).clamp(work.left + px(8.0), (work.right - sw - px(8.0)).max(work.left + px(8.0)));
        let gap = px(8.0);
        let below_y = bar_r.bottom + gap;
        let y = if below_y + sh <= work.bottom - px(8.0) {
            below_y
        } else {
            (bar_r.top - gap - sh).max(work.top + px(8.0))
        };
        UiRect { x, y, w: sw, h: sh }
    }

    fn layout_sheet_controls(sh: &SheetCtrls, mode: SheetMode, scale: f32, w: i32, h: i32) {
        let px = |d: f32| -> i32 { (d * scale).round() as i32 };
        let pad = px(14.0);
        let header_h = px(22.0);
        let close_w = px(62.0);
        let copy_w = px(62.0);
        let top_y = px(10.0);
        let inner_w = w - pad * 2;
        unsafe {
            let title_w = (inner_w - close_w - copy_w - px(16.0)).max(px(120.0));
            let _ = SetWindowPos(
                sh.title,
                None,
                pad,
                top_y,
                title_w,
                header_h,
                SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                sh.close_btn,
                None,
                w - pad - close_w,
                top_y - px(1.0),
                close_w,
                px(24.0),
                SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                sh.copy_btn,
                None,
                w - pad - close_w - px(8.0) - copy_w,
                top_y - px(1.0),
                copy_w,
                px(24.0),
                SWP_NOACTIVATE,
            );
            let body_y = top_y + header_h + px(8.0);
            match mode {
                SheetMode::Ask => {
                    let send_w = px(68.0);
                    let edit_h = px(32.0);
                    let _ = SetWindowPos(
                        sh.edit,
                        None,
                        pad + px(8.0),
                        body_y + px(5.0),
                        inner_w - send_w - px(24.0),
                        edit_h - px(10.0),
                        SWP_NOACTIVATE,
                    );
                    let _ = SetWindowPos(
                        sh.send_btn,
                        None,
                        w - pad - send_w,
                        body_y,
                        send_w,
                        edit_h,
                        SWP_NOACTIVATE,
                    );
                    let _ = ShowWindow(sh.reply_box, SW_HIDE);
                    let _ = ShowWindow(sh.copy_btn, SW_HIDE);
                    let _ = ShowWindow(sh.edit, SW_SHOW);
                    let _ = ShowWindow(sh.send_btn, SW_SHOW);
                }
                SheetMode::Reply => {
                    let box_h = (h - body_y - px(14.0)).max(px(48.0));
                    let _ = SetWindowPos(
                        sh.reply_box,
                        None,
                        pad + px(10.0),
                        body_y + px(8.0),
                        inner_w - px(20.0),
                        box_h - px(16.0),
                        SWP_NOACTIVATE,
                    );
                    let _ = ShowWindow(sh.edit, SW_HIDE);
                    let _ = ShowWindow(sh.send_btn, SW_HIDE);
                    let _ = ShowWindow(sh.reply_box, SW_SHOW);
                    let _ = ShowWindow(sh.copy_btn, SW_SHOW);
                }
                SheetMode::Hidden => {}
            }
        }
    }

    fn show_ask_sheet(&mut self) {
        if !self.ensure_sheet() {
            return;
        }
        let fg_now = unsafe { GetForegroundWindow() };
        let r = self.anchor_sheet_rect(SHEET_W_DIP, SHEET_PROMPT_H_DIP);
        let Some(sh) = self.sheet.as_mut() else {
            return;
        };
        if sh.mode == SheetMode::Hidden
            && !fg_now.0.is_null()
            && fg_now != sh.hwnd
            && fg_now != self.bar_hwnd
        {
            sh.prev_fg = fg_now;
        }
        sh.mode = SheetMode::Ask;
        unsafe {
            let _ = SetWindowTextW(sh.title, PCWSTR(to_wide("Ask Buddy").as_ptr()));
            let _ = SetWindowTextW(sh.edit, w!(""));
            let _ = SetWindowTextW(sh.close_btn, PCWSTR(to_wide("Cancel").as_ptr()));
            let _ = SetWindowPos(
                sh.hwnd,
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE,
            );
            Self::layout_sheet_controls(sh, SheetMode::Ask, self.scale, r.w, r.h);
            let _ = ShowWindow(sh.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(sh.hwnd);
            let _ = SetFocus(Some(sh.edit));
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(sh.hwnd), None, true);
        }
        self.render_bar();
    }

    fn show_reply_sheet(&mut self, text: &str) {
        if !self.ensure_sheet() {
            return;
        }
        let r = self.anchor_sheet_rect(SHEET_W_DIP, SHEET_REPLY_H_DIP);
        let body = text.trim().replace("\r\n", "\n").replace('\n', "\r\n");
        let Some(sh) = self.sheet.as_mut() else {
            return;
        };
        sh.mode = SheetMode::Reply;
        sh.prev_fg = HWND::default();
        unsafe {
            let _ = SetWindowTextW(sh.title, PCWSTR(to_wide("Buddy").as_ptr()));
            let _ = SetWindowTextW(sh.reply_box, PCWSTR(to_wide(&body).as_ptr()));
            let _ = SetWindowTextW(sh.close_btn, PCWSTR(to_wide("Close").as_ptr()));
            let _ = SetWindowPos(
                sh.hwnd,
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE,
            );
            Self::layout_sheet_controls(sh, SheetMode::Reply, self.scale, r.w, r.h);
            let _ = ShowWindow(sh.hwnd, SW_SHOWNOACTIVATE);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(sh.hwnd), None, true);
        }
        self.render_bar();
    }

    fn hide_sheet(&mut self, restore_focus: bool) {
        let Some(sh) = self.sheet.as_mut() else {
            return;
        };
        if sh.mode == SheetMode::Hidden {
            return;
        }
        sh.mode = SheetMode::Hidden;
        let prev = sh.prev_fg;
        sh.prev_fg = HWND::default();
        let sh_hwnd = sh.hwnd;
        unsafe {
            let _ = ShowWindow(sh_hwnd, SW_HIDE);
            if restore_focus
                && !prev.0.is_null()
                && prev != sh_hwnd
                && IsWindow(Some(prev)).as_bool()
            {
                let _ = SetForegroundWindow(prev);
            }
        }
        self.render_bar();
    }

    fn submit_ask_sheet(&mut self) {
        let text = self
            .sheet
            .as_ref()
            .map(|sh| read_window_text(sh.edit))
            .unwrap_or_default();
        self.hide_sheet(true);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let _ = self.cmd_tx.send(UiCommand::SubmitText(trimmed.to_string()));
        }
    }

    fn copy_reply_to_clipboard(&mut self) {
        let text = self
            .sheet
            .as_ref()
            .map(|sh| read_window_text(sh.reply_box))
            .unwrap_or_default();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }

        let wide = to_wide(trimmed);
        let byte_len = wide.len() * std::mem::size_of::<u16>();
        let copied_ok = unsafe {
            if OpenClipboard(None).is_ok() {
                let _ = EmptyClipboard();
                if let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
                    let ptr = GlobalLock(hglobal);
                    if !ptr.is_null() {
                        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast(), wide.len());
                        let _ = GlobalUnlock(hglobal);
                        let set_res = SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(hglobal.0)));
                        let _ = CloseClipboard();
                        set_res.is_ok()
                    } else {
                        let _ = CloseClipboard();
                        false
                    }
                } else {
                    let _ = CloseClipboard();
                    false
                }
            } else {
                false
            }
        };

        if copied_ok && let Some(sh) = &self.sheet {
            unsafe {
                let _ = SetWindowTextW(sh.copy_btn, PCWSTR(to_wide("Copied!").as_ptr()));
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(sh.hwnd), None, true);
            }
        }
    }

    fn reposition_sheet(&mut self) {
        let Some(mode) = self.sheet.as_ref().map(|sh| sh.mode) else {
            return;
        };
        if mode == SheetMode::Hidden {
            return;
        }
        let h_dip = match mode {
            SheetMode::Ask => SHEET_PROMPT_H_DIP,
            SheetMode::Reply => SHEET_REPLY_H_DIP,
            SheetMode::Hidden => return,
        };
        let r = self.anchor_sheet_rect(SHEET_W_DIP, h_dip);
        if let Some(sh) = &self.sheet {
            unsafe {
                let _ = SetWindowPos(
                    sh.hwnd,
                    Some(HWND_TOPMOST),
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    SWP_NOACTIVATE,
                );
            }
        }
    }

    fn reset_bar_position(&mut self) {
        let bar_w = (BAR_W_DIP * self.scale).round() as i32;
        let bar_h = (BAR_H_DIP * self.scale).round() as i32;
        let mut work = RECT::default();
        let _ = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            )
        };
        let bar_x = work.left + ((work.right - work.left) - bar_w) / 2;
        let bar_y = work.top + (12.0 * self.scale).round() as i32;
        unsafe {
            let _ = SetWindowPos(
                self.bar_hwnd,
                Some(HWND_TOPMOST),
                bar_x,
                bar_y,
                bar_w,
                bar_h,
                SWP_NOACTIVATE,
            );
        }
        self.reposition_sheet();
    }

    fn register_tray_icon(&self) {
        let tooltip = format!("Buddy (Mode={:?})", self.state.control_mode);
        let wide_tip = to_wide(&tooltip);
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.bar_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            ..Default::default()
        };
        let copy_len = wide_tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn update_tray_tooltip(&self) {
        let tooltip = format!(
            "Buddy (Mode={:?}, State={:?})",
            self.state.control_mode, self.state.orch_state
        );
        let wide_tip = to_wide(&tooltip);
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.bar_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        let copy_len = wide_tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(&self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.bar_hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn show_tray_popup_menu(&self) {
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let mut pt = POINT::default();
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };

        let header_text = format!("Buddy v{} - {:?}", env!("CARGO_PKG_VERSION"), self.state.control_mode);
        unsafe {
            let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, IDM_TRAY_HEADER, PCWSTR(to_wide(&header_text).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_ASK, PCWSTR(to_wide("Ask Buddy...").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_PTT, PCWSTR(to_wide("Push-to-Talk (Ctrl+Space)").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_LIVE, PCWSTR(to_wide("Toggle Live (Ctrl+Shift+Space)").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_STOP, PCWSTR(to_wide("Stop / Esc").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_SETTINGS, PCWSTR(to_wide("Settings...").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_RESET_BAR, PCWSTR(to_wide("Center Bar").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_QUIT, PCWSTR(to_wide("Quit Buddy").as_ptr()));

            let _ = SetForegroundWindow(self.bar_hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                Some(0),
                self.bar_hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

fn opensky_ridge(x: f32, seed: f32) -> f32 {
    let a = ((x * 1.35 + seed).sin() * 0.5 + 0.5).powf(1.4);
    let b = ((x * 2.75 - seed * 0.7).sin() * 0.5 + 0.5).powf(1.8);
    let c = ((x * 4.40 + seed * 1.3).cos() * 0.5 + 0.5).powf(2.0);
    (0.50 * a + 0.32 * b + 0.18 * c).clamp(0.0, 1.0)
}

fn should_auto_show_reply_sheet(state: OrchestratorState, text: &str) -> bool {
    if state != OrchestratorState::Idle {
        return false;
    }
    let t = text.trim();
    if t.is_empty()
        || matches!(
            t,
            "Idle"
                | "Idle (FxSound)"
                | "Done"
                | "Resumed"
                | "Live off"
                | "No speech"
                | "Cancelled"
                | "STT timeout"
        )
        || t.starts_with("Mode: ")
        || t.starts_with("Stopped (")
        || t.starts_with("Safety: ")
    {
        return false;
    }
    t.contains('\n')
        || t.chars().count() > 18
        || t.starts_with("AI err:")
        || t.starts_with("STT err:")
        || t.starts_with("Live err:")
        || t.starts_with("Mic err:")
        || t.starts_with("Capture err:")
        || t.starts_with("Err:")
        || t.starts_with("Try:")
}

fn status_rgb(state: OrchestratorState) -> (f32, f32, f32) {
    // Aligned with Opensky tokens: ok=#4fe0b0, ice=#66d7ff, sky=#268bff, warn=#ffc861, stop=#ff8d85.
    match state {
        OrchestratorState::Idle => (0.788, 0.863, 0.973),
        OrchestratorState::PttListening => (0.400, 0.843, 1.0),
        OrchestratorState::LiveActive => (0.310, 0.878, 0.690),
        OrchestratorState::Planning | OrchestratorState::Reviewing => (1.0, 0.784, 0.380),
        OrchestratorState::Acting => (0.149, 0.545, 1.0),
        OrchestratorState::Stopped => (1.0, 0.553, 0.522),
    }
}

fn create_d3d11_device() -> Result<ID3D11Device> {
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device = None;
        let res = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        };
        if res.is_ok() && let Some(d) = device {
            return Ok(d);
        }
    }
    Err(BuddyError::Overlay("D3D11CreateDevice failed on hardware and WARP".into()))
}

fn make_text_format(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let fmt = unsafe {
        dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-US"),
        )
    }
    .map_err(|e| BuddyError::Overlay(format!("CreateTextFormat failed: {e}")))?;
    unsafe {
        let _ = fmt.SetTextAlignment(align);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    }
    Ok(fmt)
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayApp };
    if !ptr.is_null() && msg == WM_TIMER && wparam.0 == ANIM_TIMER_ID {
        let app = unsafe { &mut *ptr };
        app.tick_animation();
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn bar_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayApp };
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if !ptr.is_null() {
        let app = unsafe { &mut *ptr };
        match msg {
            WM_APP_WAKE => {
                app.drain_messages();
                return LRESULT(0);
            }
            WM_APP_QUIT => {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if !app.handle_bar_click(x, y) {
                    // Allow dragging the floating pill by its non-button background.
                    unsafe {
                        let _ = SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            Some(WPARAM(HTCAPTION as usize)),
                            Some(LPARAM(0)),
                        );
                    }
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut tme) };

                let x = (lparam.0 & 0xFFFF) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let hit = app.bar_buttons.iter().position(|b| {
                    x >= b.rect.left && x <= b.rect.right && y >= b.rect.top && y <= b.rect.bottom
                });
                if hit != app.state.hovered_bar_btn {
                    app.state.hovered_bar_btn = hit;
                    app.render_bar();
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                if app.state.hovered_bar_btn.is_some() {
                    app.state.hovered_bar_btn = None;
                    app.render_bar();
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                app.show_tray_popup_menu();
                return LRESULT(0);
            }
            WM_APP_TRAY => {
                let evt = (lparam.0 & 0xFFFF) as u32;
                match evt {
                    WM_LBUTTONUP => {
                        app.toggle_ask_sheet();
                    }
                    WM_RBUTTONUP => {
                        app.show_tray_popup_menu();
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                match wparam.0 & 0xFFFF {
                    IDM_TRAY_ASK => app.toggle_ask_sheet(),
                    IDM_TRAY_PTT => {
                        let _ = app.cmd_tx.send(UiCommand::StartPtt);
                    }
                    IDM_TRAY_LIVE => {
                        let _ = app.cmd_tx.send(UiCommand::ToggleLive);
                    }
                    IDM_TRAY_STOP => {
                        let _ = app.cmd_tx.send(UiCommand::StopAll);
                    }
                    IDM_TRAY_SETTINGS => app.open_or_show_settings(),
                    IDM_TRAY_RESET_BAR => app.reset_bar_position(),
                    IDM_TRAY_QUIT => {
                        let _ = app.cmd_tx.send(UiCommand::QuitApp);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => return LRESULT(0),
            WM_MOVE => {
                app.reposition_sheet();
                return LRESULT(0);
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn apply_opensky_dwm_chrome(hwnd: HWND) {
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
    let border_color: u32 = SET_BORDER_COLOR;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
}

fn create_ui_font(px_h: i32, bold: bool) -> HFONT {
    unsafe {
        CreateFontW(
            -px_h,
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            w!("Segoe UI"),
        )
    }
}

fn create_sheet_window(scale: f32, app_ptr: isize) -> Result<SheetCtrls> {
    let px = |d: f32| -> i32 { (d * scale).round() as i32 };
    let win_w = px(SHEET_W_DIP);
    let win_h = px(SHEET_PROMPT_H_DIP);
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("BuddySheetWindow"),
            w!("Buddy"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            win_w,
            win_h,
            None,
            None,
            Some(hinstance.into()),
            Some(app_ptr as *mut _),
        )
        .map_err(|e| BuddyError::Overlay(format!("sheet CreateWindowExW failed: {e}")))?
    };
    apply_opensky_dwm_chrome(hwnd);

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(SET_BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(SET_PANEL_COLOR)) };
    let ui_font = create_ui_font(px(13.0), false);
    let bold_font = create_ui_font(px(13.5), true);

    let title = add_set_label(
        hwnd,
        "Ask Buddy",
        UiRect {
            x: px(14.0),
            y: px(10.0),
            w: px(320.0),
            h: px(22.0),
        },
        bold_font,
        SHEET_TITLE,
    );
    let edit = add_edit(
        hwnd,
        UiRect {
            x: px(22.0),
            y: px(45.0),
            w: px(340.0),
            h: px(22.0),
        },
        ui_font,
        SHEET_EDIT,
    );
    let reply_box = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VSCROLL
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                ),
            px(22.0),
            px(46.0),
            win_w - px(44.0),
            px(90.0),
            Some(hwnd),
            Some(HMENU(SHEET_REPLY_BOX as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(reply_box, ui_font);

    let send_btn = add_owner_button(
        hwnd,
        "Send",
        UiRect {
            x: win_w - px(82.0),
            y: px(40.0),
            w: px(68.0),
            h: px(32.0),
        },
        bold_font,
        SHEET_SEND,
    );
    let close_btn = add_owner_button(
        hwnd,
        "Close",
        UiRect {
            x: win_w - px(76.0),
            y: px(9.0),
            w: px(62.0),
            h: px(24.0),
        },
        ui_font,
        SHEET_CLOSE,
    );

    let copy_btn = add_owner_button(
        hwnd,
        "Copy",
        UiRect {
            x: win_w - px(146.0),
            y: px(9.0),
            w: px(62.0),
            h: px(24.0),
        },
        ui_font,
        SHEET_COPY,
    );

    Ok(SheetCtrls {
        hwnd,
        title,
        edit,
        reply_box,
        send_btn,
        close_btn,
        copy_btn,
        bg_brush,
        panel_brush,
        ui_font,
        bold_font,
        mode: SheetMode::Hidden,
        prev_fg: HWND::default(),
    })
}

unsafe extern "system" fn sheet_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe {
            &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW)
        };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayApp };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let app = unsafe { &mut *ptr };

    match msg {
        WM_APP_SHEET_SUBMIT => {
            app.submit_ask_sheet();
            LRESULT(0)
        }
        WM_APP_SHEET_CANCEL => {
            app.hide_sheet(true);
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                SHEET_SEND => app.submit_ask_sheet(),
                SHEET_CLOSE => app.hide_sheet(true),
                SHEET_COPY => app.copy_reply_to_clipboard(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            if let Some(sh) = &app.sheet {
                let hdc = HDC(wparam.0 as *mut _);
                let ctrl = HWND(lparam.0 as *mut _);
                if ctrl == sh.title {
                    unsafe {
                        SetTextColor(hdc, COLORREF(SET_ICE_COLOR));
                        SetBkColor(hdc, COLORREF(SET_BG_COLOR));
                    }
                    return LRESULT(sh.bg_brush.0 as isize);
                }
                unsafe {
                    SetTextColor(hdc, COLORREF(SET_TEXT_COLOR));
                    SetBkColor(hdc, COLORREF(SET_PANEL_COLOR));
                }
                return LRESULT(sh.panel_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            let primary = dis.CtlID as usize == SHEET_SEND;
            let text = if let Some(sh) = &app.sheet {
                if dis.CtlID as usize == SHEET_SEND {
                    "Send".to_string()
                } else if dis.CtlID as usize == SHEET_COPY {
                    read_window_text(sh.copy_btn)
                } else {
                    read_window_text(sh.close_btn)
                }
            } else {
                String::new()
            };
            paint_pill_button(dis, app.scale, primary, &text);
            LRESULT(1)
        }
        WM_PAINT => {
            if let Some(sh) = &app.sheet {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let mut client = RECT::default();
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client)
                };
                let px = |d: f32| -> i32 { (d * app.scale).round() as i32 };
                let pad = px(14.0);
                let body_y = px(40.0);
                let well_r = match sh.mode {
                    SheetMode::Ask => RECT {
                        left: pad,
                        top: body_y,
                        right: client.right - pad - px(76.0),
                        bottom: body_y + px(32.0),
                    },
                    SheetMode::Reply | SheetMode::Hidden => RECT {
                        left: pad,
                        top: body_y,
                        right: client.right - pad,
                        bottom: (client.bottom - px(14.0)).max(body_y + px(32.0)),
                    },
                };
                unsafe {
                    let _ = FillRect(hdc, &ps.rcPaint, sh.bg_brush);
                    draw_rounded_frame(hdc, well_r, SET_PANEL_COLOR, SET_BORDER_COLOR, px(10.0));
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            app.hide_sheet(true);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_settings_window(scale: f32, app_ptr: isize) -> Result<SettingsCtrls> {
    let px = |d: f32| -> i32 { (d * scale).round() as i32 };
    let win_w = px(404.0);
    let win_h = px(422.0);
    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            Default::default(),
        )
    };
    let pos_x = work.left + ((work.right - work.left) - win_w) / 2;
    let pos_y = work.top + px(68.0);
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("BuddySettingsWindow"),
            w!("Buddy Settings"),
            WS_POPUP | WS_CLIPCHILDREN,
            pos_x,
            pos_y,
            win_w,
            win_h,
            None,
            None,
            Some(hinstance.into()),
            Some(app_ptr as *mut _),
        )
        .map_err(|e| BuddyError::Overlay(format!("settings CreateWindowExW failed: {e}")))?
    };
    apply_opensky_dwm_chrome(hwnd);

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(SET_BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(SET_PANEL_COLOR)) };
    let font = create_ui_font(px(13.0), false);
    let bold_font = create_ui_font(px(14.0), true);

    let pad = px(18.0);
    let lbl_w = px(124.0);
    let fld_x = pad + lbl_w + px(8.0);
    let fld_w = win_w - fld_x - pad;
    let row_h = px(24.0);

    add_set_label(
        hwnd,
        "Buddy Settings",
        UiRect {
            x: px(22.0),
            y: px(12.0),
            w: px(200.0),
            h: px(24.0),
        },
        bold_font,
        0,
    );

    let mut y = px(56.0);
    add_set_label(hwnd, "Safety preset", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let preset = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(120.0) },
        font,
        SET_PRESET,
        &["Careful", "Personal", "Free"],
    );
    y += px(34.0);

    add_set_label(hwnd, "Control mode", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let control = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(120.0) },
        font,
        SET_CONTROL,
        &["Smart", "Drive", "Guide"],
    );
    y += px(34.0);

    add_set_label(hwnd, "Voice mode", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let voice = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(100.0) },
        font,
        SET_VOICE,
        &["PushToTalk", "Live"],
    );
    y += px(34.0);

    add_set_label(hwnd, "AIStudio2API URL", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let url = add_edit(hwnd, UiRect { x: fld_x, y, w: fld_w, h: row_h }, font, SET_URL);
    y += px(34.0);

    add_set_label(hwnd, "API key env var", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let key_env = add_edit(hwnd, UiRect { x: fld_x, y, w: fld_w, h: row_h }, font, SET_KEY_ENV);
    y += px(46.0);

    let tts = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Enable TTS voice replies"),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            pad,
            y,
            win_w - pad * 2,
            row_h,
            Some(hwnd),
            Some(HMENU(SET_TTS as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(tts, font);
    y += px(34.0);

    add_set_label(hwnd, "Microphone", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let mic = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(140.0) },
        font,
        SET_MIC,
        &["System default"],
    );
    y += px(34.0);

    add_set_label(hwnd, "Speaker", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let speaker = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(140.0) },
        font,
        SET_SPEAKER,
        &["System default"],
    );
    y += px(36.0);

    let fx_warn = add_set_label(
        hwnd,
        "",
        UiRect { x: pad, y, w: win_w - pad * 2, h: px(22.0) },
        font,
        SET_FX_WARN,
    );
    y += px(26.0);

    let btn_w = (win_w - pad * 2 - px(10.0)) / 2;
    add_owner_button(
        hwnd,
        "Close",
        UiRect { x: pad, y, w: btn_w, h: px(32.0) },
        font,
        SET_CLOSE,
    );
    add_owner_button(
        hwnd,
        "Save",
        UiRect { x: pad + btn_w + px(10.0), y, w: btn_w, h: px(32.0) },
        font,
        SET_SAVE,
    );
    let _ = unsafe { DeleteObject(HGDIOBJ(bold_font.0)) };

    Ok(SettingsCtrls {
        hwnd,
        preset,
        control,
        voice,
        url,
        key_env,
        tts,
        mic,
        speaker,
        fx_warn,
        bg_brush,
        panel_brush,
        font,
    })
}

unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe {
            &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW)
        };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayApp };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let app = unsafe { &mut *ptr };

    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                SET_SAVE => app.save_settings_and_hide(),
                SET_CLOSE => unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            if let Some(s) = &app.settings {
                let hdc = HDC(wparam.0 as *mut _);
                let ctrl = HWND(lparam.0 as *mut _);
                unsafe {
                    let fg = if ctrl == s.fx_warn {
                        SET_AMBER_COLOR
                    } else {
                        SET_TEXT_COLOR
                    };
                    SetTextColor(hdc, COLORREF(fg));
                    SetBkColor(hdc, COLORREF(SET_BG_COLOR));
                }
                return LRESULT(s.bg_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLOREDIT => {
            if let Some(s) = &app.settings {
                let hdc = HDC(wparam.0 as *mut _);
                unsafe {
                    SetTextColor(hdc, COLORREF(SET_TEXT_COLOR));
                    SetBkColor(hdc, COLORREF(SET_PANEL_COLOR));
                }
                return LRESULT(s.panel_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            let id = dis.CtlID as usize;
            let label = if id == SET_SAVE { "Save" } else { "Close" };
            paint_pill_button(dis, app.scale, id == SET_SAVE, label);
            LRESULT(1)
        }
        WM_PAINT => {
            if let Some(s) = &app.settings {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let mut client = RECT::default();
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client)
                };
                let px = |d: f32| -> i32 { (d * app.scale).round() as i32 };
                let card1 = RECT {
                    left: px(10.0),
                    top: px(46.0),
                    right: client.right - px(10.0),
                    bottom: px(228.0),
                };
                let card2 = RECT {
                    left: px(10.0),
                    top: px(236.0),
                    right: client.right - px(10.0),
                    bottom: px(348.0),
                };
                let accent = RECT {
                    left: px(14.0),
                    top: px(15.0),
                    right: px(17.5),
                    bottom: px(33.0),
                };
                unsafe {
                    let _ = FillRect(hdc, &ps.rcPaint, s.bg_brush);
                    draw_rounded_frame(hdc, accent, SET_SKY_COLOR, SET_SKY_COLOR, px(2.0));
                    draw_rounded_frame(hdc, card1, SET_BG_COLOR, SET_BORDER_COLOR, px(12.0));
                    draw_rounded_frame(hdc, card2, SET_BG_COLOR, SET_BORDER_COLOR, px(12.0));
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            // Hide instead of destroying or activating another window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn draw_rounded_frame(hdc: HDC, r: RECT, fill_c: u32, border_c: u32, radius: i32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(fill_c));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(border_c));
        let prev_b = SelectObject(hdc, HGDIOBJ(brush.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn paint_pill_button(dis: &DRAWITEMSTRUCT, scale: f32, primary: bool, text: &str) {
    let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
    let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let focused = (dis.itemState.0 & ODS_FOCUS.0) != 0;
    let r = dis.rcItem;
    let rad = (14.0 * scale).round() as i32;

    let (fill_c, border_c, text_c) = if primary {
        if disabled {
            (SET_TOP_COLOR, SET_BORDER_COLOR, SET_TEXT2_COLOR)
        } else if pressed {
            (SET_TEXT2_COLOR, SET_TEXT_COLOR, SET_ON_LIGHT_COLOR)
        } else {
            (SET_TEXT_COLOR, SET_TEXT_COLOR, SET_ON_LIGHT_COLOR)
        }
    } else if pressed {
        (SET_BORDER_COLOR, SET_SKY_COLOR, SET_TEXT_COLOR)
    } else {
        (SET_TOP_COLOR, SET_BORDER_COLOR, SET_TEXT_COLOR)
    };

    unsafe {
        let bg = CreateSolidBrush(COLORREF(SET_BG_COLOR));
        let _ = FillRect(dis.hDC, &r, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let fill = CreateSolidBrush(COLORREF(fill_c));
        let pen_c = if focused && !disabled {
            SET_SKY_COLOR
        } else if !primary && pressed {
            SET_TEXT2_COLOR
        } else {
            border_c
        };
        let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, COLORREF(pen_c));
        let prev_b = SelectObject(dis.hDC, HGDIOBJ(fill.0));
        let prev_p = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let _ = RoundRect(dis.hDC, r.left, r.top, r.right, r.bottom, rad, rad);

        SetBkMode(dis.hDC, TRANSPARENT);
        SetTextColor(dis.hDC, COLORREF(text_c));
        let mut label_w = to_wide(text);
        let len = label_w.len().saturating_sub(1);
        let mut tr = r;
        let _ = DrawTextW(
            dis.hDC,
            &mut label_w[..len],
            &mut tr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        SelectObject(dis.hDC, prev_b);
        SelectObject(dis.hDC, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(fill.0));
    }
}

fn add_set_label(parent: HWND, text: &str, r: UiRect, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(to_wide(text).as_ptr()),
            WS_CHILD | WS_VISIBLE,
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    hwnd
}

fn add_owner_button(parent: HWND, text: &str, r: UiRect, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(to_wide(text).as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    hwnd
}

fn add_edit(parent: HWND, r: UiRect, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    hwnd
}

fn add_combo(
    parent: HWND,
    r: UiRect,
    font: HFONT,
    id: usize,
    items: &[&str],
) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("COMBOBOX"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    for item in items {
        let wide = to_wide(item);
        unsafe {
            SendMessageW(
                hwnd,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(wide.as_ptr() as isize)),
            );
        }
    }
    hwnd
}

fn populate_device_combo(combo: HWND, devices: &[AudioDeviceInfo], selected: Option<&str>) {
    unsafe {
        SendMessageW(combo, CB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
        let def = to_wide("System default");
        SendMessageW(
            combo,
            CB_ADDSTRING,
            Some(WPARAM(0)),
            Some(LPARAM(def.as_ptr() as isize)),
        );
    }
    let mut sel_idx = 0usize;
    for (i, d) in devices.iter().enumerate() {
        let label = if d.is_fxsound {
            format!("{} (FxSound)", d.name)
        } else {
            d.name.clone()
        };
        let wide = to_wide(&label);
        unsafe {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(wide.as_ptr() as isize)),
            );
        }
        if selected.is_some_and(|s| s == d.name) {
            sel_idx = i + 1;
        }
    }
    unsafe {
        SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(sel_idx)), Some(LPARAM(0)));
    }
}

fn selected_device_name(combo: HWND, devices: &[AudioDeviceInfo]) -> Option<String> {
    let idx = combo_sel(combo);
    if idx == 0 {
        None
    } else {
        devices.get(idx - 1).map(|d| d.name.clone())
    }
}

fn combo_sel(combo: HWND) -> usize {
    let idx = unsafe { SendMessageW(combo, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 };
    if idx < 0 { 0 } else { idx as usize }
}

fn read_window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn set_ctrl_font(hwnd: HWND, font: HFONT) {
    unsafe {
        let _ = SendMessageW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

#[allow(dead_code)]
fn _window_rect_unused(_hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(_hwnd, &mut r) };
    r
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
    fn overlay_state_defaults_match_buddy_policy() {
        let s = OverlayState::default();
        assert_eq!(s.orch_state, OrchestratorState::Idle);
        assert_eq!(s.control_mode, ControlMode::Smart);
        assert_eq!(s.voice_mode, VoiceMode::PushToTalk);
        assert_eq!(s.safety_preset, SafetyPreset::Personal);
        assert_eq!(s.status_text, "Idle");
        assert!(!s.cursor_visible);
        assert!(s.target_mark.is_none());
        assert!(s.target_mark_started.is_none());
        assert!(s.pulse_origin.is_none());
        assert!(!s.live_active);
        assert!(!s.fxsound_warning);
    }

    #[test]
    fn opensky_ridge_is_bounded_and_varies() {
        let mut min_v = f32::MAX;
        let mut max_v = f32::MIN;
        for i in 0..50 {
            let v = opensky_ridge(i as f32 * 0.23, 7.5);
            assert!((0.0..=1.0).contains(&v), "out of range: {v}");
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
        assert!(max_v - min_v > 0.25, "ridge too flat: {min_v}..{max_v}");
    }

    #[test]
    fn reply_sheet_auto_opens_for_long_replies_and_errors_only() {
        assert!(!should_auto_show_reply_sheet(OrchestratorState::Idle, "Idle"));
        assert!(!should_auto_show_reply_sheet(OrchestratorState::Idle, "Done"));
        assert!(!should_auto_show_reply_sheet(
            OrchestratorState::Idle,
            "Mode: Guide (Smart)"
        ));
        assert!(!should_auto_show_reply_sheet(
            OrchestratorState::Idle,
            "Stopped (ui_stop_button)"
        ));
        assert!(!should_auto_show_reply_sheet(
            OrchestratorState::Stopped,
            "Stopped (ui_stop_button)"
        ));
        assert!(!should_auto_show_reply_sheet(
            OrchestratorState::Planning,
            "Searching..."
        ));
        assert!(should_auto_show_reply_sheet(
            OrchestratorState::Idle,
            "AI err: timed out"
        ));
        assert!(should_auto_show_reply_sheet(
            OrchestratorState::Idle,
            "10:30:00 CH - Thứ Năm"
        ));
        assert!(should_auto_show_reply_sheet(
            OrchestratorState::Idle,
            "I checked your browser tab and cleared the search box as requested."
        ));
    }

    #[test]
    fn ui_command_quit_app_and_tray_constants_defined() {
        let cmd = UiCommand::QuitApp;
        assert!(matches!(cmd, UiCommand::QuitApp));
        assert_eq!(TRAY_ICON_ID, 1001);
        assert_eq!(SHEET_COPY, 3006);
    }
}
