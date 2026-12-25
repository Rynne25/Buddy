use std::sync::atomic::Ordering;

use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::D2D1_ROUNDED_RECT;

use crate::types::{ControlMode, OrchestratorState, SafetyPreset};

use super::d2d::{RawEllipse, Vec2, d2d_fill_ellipse, opensky_ridge, status_rgb};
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
            Ok(active_border),
            Ok(stop_bg),
            Ok(stop_hover),
            Ok(signal),
            Ok(cloud_halo),
            Ok(cloud_fill),
            Ok(badge_bg),
        ) = (
            self.gpu.brush(1.0, 1.0, 1.0, 2.0 / 255.0),
            self.gpu.brush(0.043, 0.051, 0.059, 0.93), // #0b0d0f ITACHI graphite surface
            self.gpu.brush(0.090, 0.110, 0.129, 0.34), // subtle top glass highlight
            self.gpu.brush(0.027, 0.035, 0.043, 0.90), // #07090b recessed segmented well
            self.gpu.brush(0.945, 0.965, 0.975, 0.15), // hairline ice border
            self.gpu.brush(0.945, 0.965, 0.975, 0.96), // #f1f6f9 ice primary ink
            self.gpu.brush(0.945, 0.965, 0.975, 0.66), // mist secondary ink
            self.gpu.brush(0.945, 0.965, 0.975, 0.06), // calm unhovered pill
            self.gpu.brush(0.945, 0.965, 0.975, 0.13), // hovered pill
            self.gpu.brush(0.137, 0.173, 0.212, 0.95), // elevated active pill
            self.gpu.brush(0.502, 0.859, 0.929, 0.52), // #80dbed optical signal outline
            self.gpu.brush(0.180, 0.106, 0.118, 0.90), // calm dark stop fill
            self.gpu.brush(0.450, 0.150, 0.165, 0.96), // stop hover
            self.gpu.brush(0.502, 0.859, 0.929, 0.92), // #80dbed ITACHI cyan signal
            self.gpu.brush(0.502, 0.859, 0.929, 0.18), // subtle cloud glow
            self.gpu.brush(0.945, 0.965, 0.975, 0.92), // sculpted soft cloud body
            self.gpu.brush(0.082, 0.098, 0.118, 0.96), // cloud capsule bg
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
                left: 1.0 * s,
                top: 1.0 * s,
                right: w - 1.0 * s,
                bottom: h - 1.0 * s,
            },
            radiusX: (h - 2.0) / 2.0,
            radiusY: (h - 2.0) / 2.0,
        };
        let sheen = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 2.0 * s,
                top: 2.0 * s,
                right: w - 2.0 * s,
                bottom: h * 0.48,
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

        // Minimalist Cloud emblem (28x26) in Graphite capsule + animated status beacon.
        let emb_rr = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 10.0 * s,
                top: (h - 26.0 * s) / 2.0,
                right: 38.0 * s,
                bottom: (h + 26.0 * s) / 2.0,
            },
            radiusX: 11.0 * s,
            radiusY: 11.0 * s,
        };
        let cx = 24.0 * s;
        let cy = h / 2.0 + 1.0 * s;
        let puff_center = RawEllipse {
            point: Vec2 {
                x: cx - 0.5 * s,
                y: cy - 2.2 * s,
            },
            radius_x: 4.5 * s,
            radius_y: 4.3 * s,
        };
        let puff_left = RawEllipse {
            point: Vec2 {
                x: cx - 4.5 * s,
                y: cy + 0.4 * s,
            },
            radius_x: 3.1 * s,
            radius_y: 2.9 * s,
        };
        let puff_right = RawEllipse {
            point: Vec2 {
                x: cx + 3.9 * s,
                y: cy + 0.8 * s,
            },
            radius_x: 2.7 * s,
            radius_y: 2.5 * s,
        };
        let cloud_base = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: cx - 7.4 * s,
                top: cy - 0.3 * s,
                right: cx + 6.4 * s,
                bottom: cy + 3.5 * s,
            },
            radiusX: 1.9 * s,
            radiusY: 1.9 * s,
        };
        let cloud_glow = RawEllipse {
            point: Vec2 {
                x: cx,
                y: cy - 0.5 * s,
            },
            radius_x: 9.2 * s,
            radius_y: 6.2 * s,
        };
        unsafe {
            ctx.FillRoundedRectangle(&emb_rr, &badge_bg);
            ctx.DrawRoundedRectangle(&emb_rr, &border, 1.0 * s, None);
            d2d_fill_ellipse(ctx, &cloud_glow, &cloud_halo);
            d2d_fill_ellipse(ctx, &puff_left, &cloud_fill);
            d2d_fill_ellipse(ctx, &puff_right, &cloud_fill);
            d2d_fill_ellipse(ctx, &puff_center, &cloud_fill);
            ctx.FillRoundedRectangle(&cloud_base, &cloud_fill);
        }

        let (dr, dg, db) = status_rgb(self.state.orch_state);
        if let (Ok(dot_halo), Ok(dot_brush)) = (
            self.gpu.brush(dr, dg, db, 0.36),
            self.gpu.brush(dr, dg, db, 1.0),
        ) {
            let dot_x = 34.5 * s;
            let dot_y = h / 2.0 + 8.5 * s;
            let halo = RawEllipse {
                point: Vec2 { x: dot_x, y: dot_y },
                radius_x: 5.5 * s,
                radius_y: 5.5 * s,
            };
            let dot = RawEllipse {
                point: Vec2 { x: dot_x, y: dot_y },
                radius_x: 3.1 * s,
                radius_y: 3.1 * s,
            };
            unsafe {
                d2d_fill_ellipse(ctx, &halo, &dot_halo);
                d2d_fill_ellipse(ctx, &dot, &dot_brush);
            }
        }

        let wave_active = matches!(
            self.state.orch_state,
            OrchestratorState::PttListening
                | OrchestratorState::LiveActive
                | OrchestratorState::Planning
        );
        let short_status: String = self.state.status_text.chars().take(15).collect();
        let status_right = if wave_active { 126.0 * s } else { 172.0 * s };
        let status_rect = D2D_RECT_F {
            left: 46.0 * s,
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

        if wave_active {
            let mic_amp = self
                .state
                .mic_level_src
                .as_ref()
                .map(|src| f32::from_bits(src.load(Ordering::Relaxed)).clamp(0.0, 1.0))
                .unwrap_or(0.0);
            let fallback_amp = match self.state.orch_state {
                OrchestratorState::PttListening => 0.42,
                OrchestratorState::LiveActive => 0.34,
                OrchestratorState::Planning => 0.24,
                _ => 0.0,
            };
            let amp = mic_amp.max(fallback_amp);
            let wave_x0 = 128.0 * s;
            let wave_w = 42.0 * s;
            let mid_y = h * 0.50;
            let max_half = 11.5 * s;
            let time = self.state.wave_phase;
            let bars = 12usize;
            let bar_w = 2.0 * s;
            let gap = (wave_w - (bars as f32) * bar_w) / (bars.saturating_sub(1) as f32);

            for i in 0..bars {
                let u = i as f32 / (bars - 1) as f32;
                let edge = (std::f32::consts::PI * u).sin();
                let ridge = opensky_ridge(u * 4.2 + time * 1.15, 3.0 + (i as f32) * 0.45);
                let half_h = (1.6 + edge * (2.5 + ridge * (4.0 + amp * 13.0))).min(max_half);
                let x = wave_x0 + (i as f32) * (bar_w + gap);
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: x,
                        top: mid_y - half_h,
                        right: x + bar_w,
                        bottom: mid_y + half_h,
                    },
                    radiusX: bar_w * 0.5,
                    radiusY: bar_w * 0.5,
                };
                let brush = if i % 2 == 0 { &signal } else { &fg_dim };
                unsafe {
                    ctx.FillRoundedRectangle(&rr, brush);
                }
            }
        }

        self.bar_buttons.clear();
        let btn_h = 26.0 * s;
        let btn_y = (h - btn_h) / 2.0;

        // Segmented control mode capsule (Tiếng Việt).
        let seg_x = 176.0 * s;
        let seg_w = 186.0 * s;
        let seg_well = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: seg_x,
                top: btn_y,
                right: seg_x + seg_w,
                bottom: btn_y + btn_h,
            },
            radiusX: 13.0 * s,
            radiusY: 13.0 * s,
        };
        unsafe {
            ctx.FillRoundedRectangle(&seg_well, &well_bg);
            ctx.DrawRoundedRectangle(&seg_well, &border, 1.0 * s, None);
        }

        let mode_specs: [(&str, f32, BarAction, bool); 3] = [
            (
                "Thông minh",
                68.0,
                BarAction::Smart,
                self.state.control_mode == ControlMode::Smart,
            ),
            (
                "Tự lái",
                46.0,
                BarAction::Drive,
                self.state.control_mode == ControlMode::Drive,
            ),
            (
                "Hướng dẫn",
                66.0,
                BarAction::Guide,
                self.state.control_mode == ControlMode::Guide,
            ),
        ];
        let mut sx = seg_x + 3.0 * s;
        for (idx, (label, width_dip, action, active)) in mode_specs.into_iter().enumerate() {
            let hovered = self.state.hovered_bar_btn == Some(idx);
            let rect = D2D_RECT_F {
                left: sx,
                top: btn_y + 2.5 * s,
                right: sx + width_dip * s,
                bottom: btn_y + btn_h - 2.5 * s,
            };
            let rr = D2D1_ROUNDED_RECT {
                rect,
                radiusX: 10.5 * s,
                radiusY: 10.5 * s,
            };
            let fill = if active {
                Some(&active_bg)
            } else if hovered {
                Some(&hover_bg)
            } else {
                None
            };
            let text_brush = if active || hovered { &fg } else { &fg_dim };
            let wide: Vec<u16> = label.encode_utf16().collect();
            unsafe {
                if let Some(brush) = fill {
                    ctx.FillRoundedRectangle(&rr, brush);
                }
                if active {
                    ctx.DrawRoundedRectangle(&rr, &active_border, 1.0 * s, None);
                }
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
        let ask_open = self.sheet.as_ref().is_some_and(|sh| sh.mode == SheetMode::Ask);
        let specs: [(&str, f32, BarAction, bool, bool); 5] = [
            ("Hỏi", 38.0, BarAction::Ask, ask_open, false),
            (
                if self.state.orch_state == OrchestratorState::PttListening {
                    "Thu..."
                } else {
                    "Nói"
                },
                40.0,
                BarAction::Ptt,
                self.state.orch_state == OrchestratorState::PttListening,
                false,
            ),
            ("Live", 38.0, BarAction::Live, self.state.live_active, false),
            ("Dừng", 44.0, BarAction::Stop, false, true),
            ("Cài đặt", 56.0, BarAction::Settings, false, false),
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
                if active {
                    ctx.DrawRoundedRectangle(&rr, &active_border, 1.0 * s, None);
                }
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

        // Rightmost safety preset badge (C = Cẩn thận, CN = Cá nhân, TD = Tự do).
        let badge = match self.state.safety_preset {
            SafetyPreset::Careful => "C",
            SafetyPreset::Personal => "CN",
            SafetyPreset::Free => "TD",
        };
        let badge_rect = D2D_RECT_F {
            left: x,
            top: btn_y + 2.0 * s,
            right: x + 26.0 * s,
            bottom: btn_y + btn_h - 2.0 * s,
        };
        let badge_rr = D2D1_ROUNDED_RECT {
            rect: badge_rect,
            radiusX: 8.5 * s,
            radiusY: 8.5 * s,
        };
        let badge_w: Vec<u16> = badge.encode_utf16().collect();
        unsafe {
            ctx.FillRoundedRectangle(&badge_rr, &well_bg);
            ctx.DrawRoundedRectangle(&badge_rr, &border, 1.0 * s, None);
            ctx.DrawText(
                &badge_w,
                &self.gpu.fmt_badge,
                &badge_rect,
                &signal,
                Default::default(),
                Default::default(),
            );
        }

        self.bar_layer.end_draw(&self.gpu);
    }
}
