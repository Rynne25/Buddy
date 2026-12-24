use tracing::warn;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext,
    ID2D1Factory1, ID2D1SolidColorBrush,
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
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::core::{Interface, w};

use crate::types::{BuddyError, OrchestratorState, Result};

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Vec2 {
    pub(super) x: f32,
    pub(super) y: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Mat3x2 {
    m11: f32,
    m12: f32,
    m21: f32,
    m22: f32,
    m31: f32,
    m32: f32,
}

impl Mat3x2 {
    pub(super) fn translation(dx: f32, dy: f32) -> Self {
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
pub(super) struct RawEllipse {
    pub(super) point: Vec2,
    pub(super) radius_x: f32,
    pub(super) radius_y: f32,
}

pub(super) unsafe fn d2d_set_transform(ctx: &ID2D1DeviceContext, mat: &Mat3x2) {
    let f = unsafe {
        std::mem::transmute::<
            unsafe extern "system" fn(*mut core::ffi::c_void, *const _),
            unsafe extern "system" fn(*mut core::ffi::c_void, *const Mat3x2),
        >(windows::core::Interface::vtable(&**ctx).SetTransform)
    };
    unsafe { f(ctx.as_raw(), mat) };
}

pub(super) unsafe fn d2d_fill_ellipse(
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

pub(super) unsafe fn d2d_draw_ellipse(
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

pub(super) unsafe fn d2d_draw_line(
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

pub(super) struct GpuStack {
    pub(super) _d3d: ID3D11Device,
    pub(super) _d2d_factory: ID2D1Factory1,
    pub(super) _d2d_device: ID2D1Device,
    pub(super) d2d_ctx: ID2D1DeviceContext,
    pub(super) dcomp: IDCompositionDevice,
    pub(super) _dwrite: IDWriteFactory,
    pub(super) fmt_bar: IDWriteTextFormat,
    pub(super) fmt_chip: IDWriteTextFormat,
    pub(super) fmt_badge: IDWriteTextFormat,
    pub(super) fmt_label: IDWriteTextFormat,
}

impl GpuStack {
    pub(super) fn new(scale: f32) -> Result<Self> {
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

    pub(super) fn brush(&self, r: f32, g: f32, b: f32, a: f32) -> Result<ID2D1SolidColorBrush> {
        let color = D2D1_COLOR_F { r, g, b, a };
        unsafe { self.d2d_ctx.CreateSolidColorBrush(&color, None) }
            .map_err(|e| BuddyError::Overlay(format!("CreateSolidColorBrush failed: {e}")))
    }
}

pub(super) struct CompLayer {
    pub(super) _target: IDCompositionTarget,
    pub(super) _visual: IDCompositionVisual,
    pub(super) surface: IDCompositionSurface,
    pub(super) width: u32,
    pub(super) height: u32,
}

impl CompLayer {
    pub(super) fn new(dcomp: &IDCompositionDevice, hwnd: HWND, width: u32, height: u32) -> Result<Self> {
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

    pub(super) fn begin_draw(&self, d2d_ctx: &ID2D1DeviceContext) -> Result<POINT> {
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

    pub(super) fn end_draw(&self, gpu: &GpuStack) {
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

pub(super) fn opensky_ridge(x: f32, seed: f32) -> f32 {
    let a = ((x * 1.35 + seed).sin() * 0.5 + 0.5).powf(1.4);
    let b = ((x * 2.75 - seed * 0.7).sin() * 0.5 + 0.5).powf(1.8);
    let c = ((x * 4.40 + seed * 1.3).cos() * 0.5 + 0.5).powf(2.0);
    (0.50 * a + 0.32 * b + 0.18 * c).clamp(0.0, 1.0)
}

pub(super) fn should_auto_show_reply_sheet(state: OrchestratorState, text: &str) -> bool {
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

pub(super) fn status_rgb(state: OrchestratorState) -> (f32, f32, f32) {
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

pub(super) fn create_d3d11_device() -> Result<ID3D11Device> {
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

pub(super) fn make_text_format(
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
