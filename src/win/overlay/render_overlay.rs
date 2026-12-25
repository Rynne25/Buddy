use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowLongPtrW, GWLP_USERDATA, MA_NOACTIVATE, WM_MOUSEACTIVATE, WM_TIMER,
};

use super::d2d::{RawEllipse, Vec2, d2d_draw_ellipse, d2d_fill_ellipse};
use super::{ANIM_TIMER_ID, MARK_ARRIVE_DURATION, OverlayApp, PULSE_DURATION};

impl OverlayApp {
    pub(super) fn render_overlay(&self) {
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
                self.gpu.brush(0.945, 0.965, 0.975, 0.88 * alpha),   // #f1f6f9 ice halo
                self.gpu.brush(0.502, 0.859, 0.929, 0.98 * alpha),   // #80dbed optical signal cyan
                self.gpu.brush(0.502, 0.859, 0.929, 0.08 * alpha),
                self.gpu.brush(0.043, 0.051, 0.059, 0.93 * alpha),   // #0b0d0f graphite subtitle tag
                self.gpu.brush(0.945, 0.965, 0.975, alpha),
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
                self.gpu.brush(0.945, 0.965, 0.975, alpha * 0.55),
                self.gpu.brush(0.502, 0.859, 0.929, alpha), // #80dbed optical cyan ripple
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
            if let (Ok(glow), Ok(rim), Ok(core)) = (
                self.gpu.brush(0.502, 0.859, 0.929, 0.24), // #80dbed soft optical aura
                self.gpu.brush(0.945, 0.965, 0.975, 0.94), // #f1f6f9 thin ice ring
                self.gpu.brush(0.502, 0.859, 0.929, 0.98), // #80dbed glowing cyan center
            ) {
                let halo = RawEllipse {
                    point: Vec2 { x, y },
                    radius_x: 11.5 * s,
                    radius_y: 11.5 * s,
                };
                let outer = RawEllipse {
                    point: Vec2 { x, y },
                    radius_x: 5.6 * s,
                    radius_y: 5.6 * s,
                };
                let dot = RawEllipse {
                    point: Vec2 { x, y },
                    radius_x: 3.8 * s,
                    radius_y: 3.8 * s,
                };
                unsafe {
                    d2d_fill_ellipse(ctx, &halo, &glow);
                    d2d_draw_ellipse(ctx, &outer, &rim, 1.4 * s);
                    d2d_fill_ellipse(ctx, &dot, &core);
                }
            }
        }

        self.overlay_layer.end_draw(&self.gpu);
    }
}

pub(super) unsafe extern "system" fn overlay_wndproc(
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

