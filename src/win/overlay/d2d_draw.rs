use windows::Win32::Graphics::Direct2D::{ID2D1DeviceContext, ID2D1SolidColorBrush};
use windows::core::Interface;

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

#[allow(dead_code)]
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

