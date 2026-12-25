use std::time::Instant;

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_TOPMOST, KillTimer, SPI_GETWORKAREA, SWP_NOACTIVATE, SetTimer, SetWindowPos,
    SystemParametersInfoW,
};

use crate::types::OrchestratorState;

use super::d2d::should_auto_show_reply_sheet;
use super::{
    ANIM_INTERVAL_MS, ANIM_TIMER_ID, BAR_H_DIP, BAR_W_DIP, MARK_ARRIVE_DURATION, OverlayApp,
    OverlayMsg, PULSE_DURATION, SheetMode,
};

impl OverlayApp {
    pub(super) fn drain_messages(&mut self) {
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

    pub(super) fn ensure_anim_timer(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            let _ = unsafe { SetTimer(Some(self.overlay_hwnd), ANIM_TIMER_ID, ANIM_INTERVAL_MS, None) };
        }
    }

    pub(super) fn stop_anim_timer(&mut self) {
        if self.anim_running {
            self.anim_running = false;
            let _ = unsafe { KillTimer(Some(self.overlay_hwnd), ANIM_TIMER_ID) };
        }
    }

    pub(super) fn tick_animation(&mut self) {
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


    pub(super) fn reset_bar_position(&mut self) {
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
}
