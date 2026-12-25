use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use crate::types::{ControlMode, OrchestratorState, SafetyPreset};

use super::d2d::{RawEllipse, Vec2, d2d_draw_line, d2d_fill_ellipse, opensky_ridge, status_rgb};
use super::{BarAction, HitButton, OverlayApp, SheetMode};

impl OverlayApp {
    pub(super) fn render_bar(&mut self) {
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

}
