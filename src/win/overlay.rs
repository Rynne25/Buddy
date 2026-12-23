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
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HBRUSH, HDC,
    HFONT, HGDIOBJ, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT,
    CB_SETCURSEL, CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, GWLP_USERDATA, HTCAPTION, IDC_ARROW,
    KillTimer, LWA_ALPHA, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SendMessageW,
    SetLayeredWindowAttributes, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, TranslateMessage,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE,
    WM_NCLBUTTONDOWN, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE, WS_VSCROLL, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE,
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
const ANIM_TIMER_ID: usize = 1;
const ANIM_INTERVAL_MS: u32 = 16;
const PULSE_DURATION: Duration = Duration::from_millis(320);

const BAR_W_DIP: f32 = 592.0;
const BAR_H_DIP: f32 = 44.0;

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

// Deep-navy palette aligned with Opensky tokens (Win32 COLORREF is 0x00BBGGRR).
const SET_BG_COLOR: u32 = 0x003A_1C10; // #101c3a
const SET_PANEL_COLOR: u32 = 0x002C_1004; // #04102c
const SET_BORDER_COLOR: u32 = 0x005F_3622; // #22365f
const SET_TEXT_COLOR: u32 = 0x00FF_FFFF; // #ffffff
const SET_AMBER_COLOR: u32 = 0x0061_C8FF; // #ffc861

/// User actions emitted from the floating command bar and Settings window.
#[derive(Debug, Clone)]
pub enum UiCommand {
    ToggleMode(ControlMode),
    ToggleLive,
    StartPtt,
    StopAll,
    OpenSettings,
    SubmitText(String),
    SaveConfig(BuddyConfig),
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
    SetConfig(BuddyConfig),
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
        self.send(OverlayMsg::SetConfig(cfg));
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
        let fmt_label = make_text_format(
            &dwrite,
            11.5 * scale,
            DWRITE_FONT_WEIGHT_NORMAL,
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
    Ptt,
    Live,
    Stop,
    Settings,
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

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    app.stop_anim_timer();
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
                    self.state.status_text = text;
                    need_bar = true;
                    if matches!(
                        orch,
                        OrchestratorState::PttListening
                            | OrchestratorState::LiveActive
                            | OrchestratorState::Planning
                    ) {
                        self.ensure_anim_timer();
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
                    need_overlay = true;
                }
                OverlayMsg::PulseClick(x, y) => {
                    self.state.pulse_origin = Some((x, y, Instant::now()));
                    need_overlay = true;
                    self.ensure_anim_timer();
                }
                OverlayMsg::SetConfig(cfg) => {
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
        let bar_anim = matches!(
            self.state.orch_state,
            OrchestratorState::PttListening
                | OrchestratorState::LiveActive
                | OrchestratorState::Planning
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
        let ctx = &self.gpu.d2d_ctx;

        if let Some((rect, ref label)) = self.state.target_mark {
            if let (Ok(stroke), Ok(bg), Ok(fg)) = (
                self.gpu.brush(0.22, 0.74, 0.97, 0.92), // neutral cyan ring/box
                self.gpu.brush(0.08, 0.11, 0.16, 0.88),
                self.gpu.brush(0.95, 0.97, 1.0, 1.0),
            ) {
                let r = D2D_RECT_F {
                    left: rect.x as f32 - ox,
                    top: rect.y as f32 - oy,
                    right: rect.right() as f32 - ox,
                    bottom: rect.bottom() as f32 - oy,
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: 6.0 * self.scale,
                    radiusY: 6.0 * self.scale,
                };
                unsafe {
                    ctx.DrawRoundedRectangle(&rr, &stroke, 2.5 * self.scale, None);
                }
                if !label.is_empty() {
                    let pill_w = ((label.chars().count() as f32 * 7.2) + 18.0)
                        .clamp(56.0, 260.0)
                        * self.scale;
                    let pill_h = 22.0 * self.scale;
                    let pill_top = (r.top - pill_h - 4.0 * self.scale).max(4.0);
                    let pill_rect = D2D_RECT_F {
                        left: r.left,
                        top: pill_top,
                        right: r.left + pill_w,
                        bottom: pill_top + pill_h,
                    };
                    let pill_rr = D2D1_ROUNDED_RECT {
                        rect: pill_rect,
                        radiusX: 6.0 * self.scale,
                        radiusY: 6.0 * self.scale,
                    };
                    let text_rect = D2D_RECT_F {
                        left: pill_rect.left + 8.0 * self.scale,
                        top: pill_rect.top,
                        right: pill_rect.right - 6.0 * self.scale,
                        bottom: pill_rect.bottom,
                    };
                    let wide: Vec<u16> = label.encode_utf16().collect();
                    unsafe {
                        ctx.FillRoundedRectangle(&pill_rr, &bg);
                        ctx.DrawRoundedRectangle(&pill_rr, &stroke, 1.0, None);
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
            let radius = (8.0 + 26.0 * t) * self.scale;
            let alpha = (1.0 - t) * 0.85;
            if let Ok(ring) = self.gpu.brush(0.96, 0.62, 0.04, alpha) {
                let ell = RawEllipse {
                    point: Vec2 {
                        x: px - ox,
                        y: py - oy,
                    },
                    radius_x: radius,
                    radius_y: radius,
                };
                unsafe {
                    d2d_draw_ellipse(ctx, &ell, &ring, 2.5 * self.scale);
                }
            }
        }

        if self.state.cursor_visible {
            if let Some((cx, cy)) = self.cursor_current.or(self.state.cursor_pos) {
                let x = cx - ox;
                let y = cy - oy;
                let s = self.scale;
                if let (Ok(halo), Ok(fill), Ok(border)) = (
                    self.gpu.brush(0.22, 0.74, 0.97, 0.28),
                    self.gpu.brush(0.23, 0.51, 0.96, 0.98),
                    self.gpu.brush(1.0, 1.0, 1.0, 0.95),
                ) {
                    let outer = RawEllipse {
                        point: Vec2 { x, y },
                        radius_x: 11.0 * s,
                        radius_y: 11.0 * s,
                    };
                    let inner = RawEllipse {
                        point: Vec2 { x, y },
                        radius_x: 5.0 * s,
                        radius_y: 5.0 * s,
                    };
                    unsafe {
                        d2d_fill_ellipse(ctx, &outer, &halo);
                        d2d_fill_ellipse(ctx, &inner, &fill);
                        d2d_draw_ellipse(ctx, &inner, &border, 1.6 * s);
                        // Clean neutral pointer chevron tail.
                        d2d_draw_line(
                            ctx,
                            Vec2 { x, y },
                            Vec2 {
                                x: x + 10.0 * s,
                                y: y + 10.0 * s,
                            },
                            &border,
                            2.0 * s,
                        );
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
            Ok(border),
            Ok(fg),
            Ok(fg_dim),
            Ok(muted),
            Ok(hover_bg),
            Ok(active_bg),
            Ok(stop_bg),
            Ok(stop_hover),
            Ok(ice),
        ) = (
            self.gpu.brush(1.0, 1.0, 1.0, 2.0 / 255.0),
            self.gpu.brush(0.063, 0.110, 0.227, 0.96), // #101c3a surface-bottom
            self.gpu.brush(0.133, 0.212, 0.373, 0.42), // #22365f surface-top sheen
            self.gpu.brush(1.0, 1.0, 1.0, 0.16),       // translucent glass border
            self.gpu.brush(1.0, 1.0, 1.0, 0.98),       // #ffffff
            self.gpu.brush(0.827, 0.890, 0.980, 0.82), // #d3e3fa text-2
            self.gpu.brush(1.0, 1.0, 1.0, 0.10),       // #ffffff1a fill
            self.gpu.brush(1.0, 1.0, 1.0, 0.20),       // #ffffff33 fill-hover
            self.gpu.brush(0.090, 0.388, 0.902, 0.95), // #1763e6 accent
            self.gpu.brush(0.82, 0.22, 0.24, 0.88),    // #ff8d85 muted stop pill
            self.gpu.brush(0.95, 0.30, 0.30, 0.98),
            self.gpu.brush(0.400, 0.843, 1.0, 0.90),   // #66d7ff ice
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
                bottom: h * 0.56,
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

        // Status indicator dot with soft outer halo.
        let (dr, dg, db) = status_rgb(self.state.orch_state);
        if let (Ok(dot_halo), Ok(dot_brush)) = (
            self.gpu.brush(dr, dg, db, 0.28),
            self.gpu.brush(dr, dg, db, 1.0),
        ) {
            let halo = RawEllipse {
                point: Vec2 {
                    x: 20.0 * s,
                    y: h / 2.0,
                },
                radius_x: 8.5 * s,
                radius_y: 8.5 * s,
            };
            let dot = RawEllipse {
                point: Vec2 {
                    x: 20.0 * s,
                    y: h / 2.0,
                },
                radius_x: 4.5 * s,
                radius_y: 4.5 * s,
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
        let status_right = if show_wave { 148.0 * s } else { 196.0 * s };
        let short_status: String = self.state.status_text.chars().take(if show_wave { 15 } else { 22 }).collect();
        let status_rect = D2D_RECT_F {
            left: 34.0 * s,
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

        // Live 7-bar audio meter driven by actual mic RMS energy (or gentle pulse while planning).
        if show_wave {
            let raw_level = self
                .state
                .mic_level_src
                .as_ref()
                .map(|a| f32::from_bits(a.load(Ordering::Acquire)))
                .unwrap_or(0.0);
            let amp = if self.state.orch_state == OrchestratorState::Planning {
                0.28
            } else {
                (raw_level * 9.0).clamp(0.08, 1.0)
            };
            let meter_x = 154.0 * s;
            for i in 0..7usize {
                let phase = self.state.wave_phase + i as f32 * 0.85;
                let ridge = (0.35 + 0.65 * (phase.sin() * 0.5 + 0.5)) * amp;
                let bh = (4.0 + ridge * 16.0) * s;
                let bx = meter_x + (i as f32 * 5.2) * s;
                let by = (h - bh) / 2.0;
                let bar_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: bx,
                        top: by,
                        right: bx + 2.8 * s,
                        bottom: by + bh,
                    },
                    radiusX: 1.4 * s,
                    radiusY: 1.4 * s,
                };
                let b = if i % 2 == 0 { &ice } else { &fg };
                unsafe { ctx.FillRoundedRectangle(&bar_rr, b) };
            }
        }

        self.bar_buttons.clear();
        let mut x = 204.0 * s;
        let btn_h = 26.0 * s;
        let btn_y = (h - btn_h) / 2.0;
        let specs: [(&str, f32, BarAction, bool, bool); 7] = [
            ("Smart", 50.0, BarAction::Smart, self.state.control_mode == ControlMode::Smart, false),
            ("Drive", 48.0, BarAction::Drive, self.state.control_mode == ControlMode::Drive, false),
            ("Guide", 48.0, BarAction::Guide, self.state.control_mode == ControlMode::Guide, false),
            (
                if self.state.orch_state == OrchestratorState::PttListening {
                    "Rec"
                } else {
                    "PTT"
                },
                44.0,
                BarAction::Ptt,
                self.state.orch_state == OrchestratorState::PttListening,
                false,
            ),
            ("Live", 44.0, BarAction::Live, self.state.live_active, false),
            ("Stop", 46.0, BarAction::Stop, false, true),
            ("Cfg", 40.0, BarAction::Settings, false, false),
        ];
        for (idx, (label, width_dip, action, active, is_stop)) in specs.into_iter().enumerate() {
            let hovered = self.state.hovered_bar_btn == Some(idx);
            let rect = D2D_RECT_F {
                left: x,
                top: btn_y,
                right: x + width_dip * s,
                bottom: btn_y + btn_h,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 11.0 * s,
                radiusY: 11.0 * s,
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
            right: x + 21.0 * s,
            bottom: btn_y + btn_h - 2.0 * s,
        };
        let badge_rr = D2D1_ROUNDED_RECT {
            rect: badge_rect,
            radiusX: 8.0 * s,
            radiusY: 8.0 * s,
        };
        let badge_w: Vec<u16> = preset_badge.encode_utf16().collect();
        unsafe {
            ctx.FillRoundedRectangle(&badge_rr, &muted);
            ctx.DrawRoundedRectangle(&badge_rr, &border, 1.0 * s, None);
            ctx.DrawText(
                &badge_w,
                &self.gpu.fmt_chip,
                &badge_rect,
                &fg_dim,
                Default::default(),
                Default::default(),
            );
        }

        self.bar_layer.end_draw(&self.gpu);
    }

    fn handle_bar_click(&self, x: f32, y: f32) -> bool {
        for btn in &self.bar_buttons {
            if x >= btn.rect.left
                && x <= btn.rect.right
                && y >= btn.rect.top
                && y <= btn.rect.bottom
            {
                let cmd = match btn.action {
                    BarAction::Smart => UiCommand::ToggleMode(ControlMode::Smart),
                    BarAction::Drive => UiCommand::ToggleMode(ControlMode::Drive),
                    BarAction::Guide => UiCommand::ToggleMode(ControlMode::Guide),
                    BarAction::Ptt => UiCommand::StartPtt,
                    BarAction::Live => UiCommand::ToggleLive,
                    BarAction::Stop => UiCommand::StopAll,
                    BarAction::Settings => UiCommand::OpenSettings,
                };
                if matches!(btn.action, BarAction::Settings) {
                    // OpenSettings is forwarded so the orchestrator can refresh audio devices.
                }
                let _ = self.cmd_tx.send(cmd);
                return true;
            }
        }
        false
    }

    fn open_or_show_settings(&mut self) {
        if self.settings.is_none() {
            if let Ok(ctrls) = create_settings_window(self.scale, self as *mut OverlayApp as isize) {
                self.settings = Some(ctrls);
            }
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
        let _ = self.cmd_tx.send(UiCommand::SaveConfig(cfg));
        self.render_bar();
    }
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
        if res.is_ok() {
            if let Some(d) = device {
                return Ok(d);
            }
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
            WM_LBUTTONUP => return LRESULT(0),
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_settings_window(scale: f32, app_ptr: isize) -> Result<SettingsCtrls> {
    let px = |d: f32| -> i32 { (d * scale).round() as i32 };
    let win_w = px(390.0);
    let win_h = px(368.0);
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

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(SET_BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(SET_PANEL_COLOR)) };
    let font = unsafe {
        CreateFontW(
            -px(13.0),
            0,
            0,
            0,
            400,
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
    };

    let pad = px(16.0);
    let lbl_w = px(124.0);
    let fld_x = pad + lbl_w + px(8.0);
    let fld_w = win_w - fld_x - pad;
    let row_h = px(24.0);
    let mut y = px(16.0);

    add_set_label(hwnd, "Safety preset", pad, y, lbl_w, row_h, font, 0);
    let preset = add_combo(hwnd, fld_x, y, fld_w, px(120.0), font, SET_PRESET, &["Careful", "Personal", "Free"]);
    y += px(34.0);

    add_set_label(hwnd, "Control mode", pad, y, lbl_w, row_h, font, 0);
    let control = add_combo(hwnd, fld_x, y, fld_w, px(120.0), font, SET_CONTROL, &["Smart", "Drive", "Guide"]);
    y += px(34.0);

    add_set_label(hwnd, "Voice mode", pad, y, lbl_w, row_h, font, 0);
    let voice = add_combo(hwnd, fld_x, y, fld_w, px(100.0), font, SET_VOICE, &["PushToTalk", "Live"]);
    y += px(34.0);

    add_set_label(hwnd, "AIStudio2API URL", pad, y, lbl_w, row_h, font, 0);
    let url = add_edit(hwnd, fld_x, y, fld_w, row_h, font, SET_URL);
    y += px(34.0);

    add_set_label(hwnd, "API key env var", pad, y, lbl_w, row_h, font, 0);
    let key_env = add_edit(hwnd, fld_x, y, fld_w, row_h, font, SET_KEY_ENV);
    y += px(34.0);

    let tts = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Enable TTS voice replies"),
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            pad,
            y,
            win_w - pad * 2,
            row_h,
            Some(hwnd),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(SET_TTS as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(tts, font);
    y += px(34.0);

    add_set_label(hwnd, "Microphone", pad, y, lbl_w, row_h, font, 0);
    let mic = add_combo(hwnd, fld_x, y, fld_w, px(140.0), font, SET_MIC, &["System default"]);
    y += px(34.0);

    add_set_label(hwnd, "Speaker", pad, y, lbl_w, row_h, font, 0);
    let speaker = add_combo(hwnd, fld_x, y, fld_w, px(140.0), font, SET_SPEAKER, &["System default"]);
    y += px(30.0);

    let fx_warn = add_set_label(hwnd, "", pad, y, win_w - pad * 2, px(30.0), font, SET_FX_WARN);
    y += px(38.0);

    let btn_w = (win_w - pad * 2 - px(10.0)) / 2;
    add_set_button(hwnd, "Save", pad, y, btn_w, px(30.0), font, SET_SAVE);
    add_set_button(hwnd, "Close", pad + btn_w + px(10.0), y, btn_w, px(30.0), font, SET_CLOSE);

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
        WM_PAINT => {
            if let Some(s) = &app.settings {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                unsafe {
                    let _ = FillRect(hdc, &ps.rcPaint, s.bg_brush);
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

fn add_set_label(
    parent: HWND,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
    id: usize,
) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(to_wide(text).as_ptr()),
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
    set_ctrl_font(hwnd, font);
    hwnd
}

fn add_set_button(
    parent: HWND,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
    id: usize,
) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(to_wide(text).as_ptr()),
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
    set_ctrl_font(hwnd, font);
    hwnd
}

fn add_edit(parent: HWND, x: i32, y: i32, w: i32, h: i32, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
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
    set_ctrl_font(hwnd, font);
    hwnd
}

fn add_combo(
    parent: HWND,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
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
                | WS_VSCROLL
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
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
        assert!(s.pulse_origin.is_none());
        assert!(!s.live_active);
        assert!(!s.fxsound_warning);
    }
}
