use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tracing::{info, warn};

use crate::ai::http::AiHttpClient;
use crate::ai::live::LiveClient;
use crate::config::save_config;
use crate::types::{OrchestratorState, Origin, SafetyPreset, TaintState, Verdict};
use crate::win::audio::{AudioPlayer, list_audio_devices};
use crate::win::hooks::HotkeyEvent;
use crate::win::overlay::UiCommand;

use super::helpers::effective_speaker_is_fxsound;
use super::Orchestrator;

impl Orchestrator {
    pub(super) async fn process_tick(&mut self) {
        // 1. Check global Esc x2 / lost-hooks kill switch first.
        if self.monitor.escape_kill_triggered() {
            let reason = if self.monitor.is_lost() {
                "hooks_lost"
            } else {
                "esc_double_tap"
            };
            self.monitor.clear_kill();
            self.emergency_stop(reason).await;
            return;
        }

        // 2. Process global hotkeys (Ctrl+Space PTT, Ctrl+Shift+Space Live toggle).
        for hk in self.monitor.hotkey_events() {
            match hk {
                HotkeyEvent::PttDown => {
                    if self.live_session.is_none()
                        && self.pending_ptt.is_none()
                        && let Err(err) = self.start_ptt().await
                    {
                        warn!(%err, "failed to start PTT");
                        self.set_state(OrchestratorState::Idle, format!("Mic err: {err}"));
                    }
                }
                HotkeyEvent::PttUp => {
                    if self.ptt_session.is_some() {
                        self.begin_finish_ptt();
                    }
                }
                HotkeyEvent::LiveToggle => {
                    self.toggle_live().await;
                }
            }
        }

        // 3. Process floating bar & Settings UI commands (including any deferred while planning).
        let mut ui_cmds: Vec<UiCommand> = self.deferred_ui_cmds.drain(..).collect();
        ui_cmds.extend(self.ui_rx.try_iter());
        for cmd in ui_cmds {
            match cmd {
                UiCommand::ToggleMode(mode) => {
                    self.config.control_mode = mode;
                    self.overlay.set_mode(mode);
                    let _ = save_config(&self.config);
                    self.log_audit(
                        "mode_change",
                        Origin::Owner,
                        TaintState::Clean,
                        &Verdict::Allow,
                        &format!("control mode -> {mode:?}"),
                        &json!({ "mode": mode }),
                    );
                }
                UiCommand::ToggleLive => {
                    self.toggle_live().await;
                }
                UiCommand::StartPtt => {
                    if self.ptt_session.is_some() {
                        self.begin_finish_ptt();
                    } else if self.live_session.is_none()
                        && self.pending_ptt.is_none()
                        && let Err(err) = self.start_ptt().await
                    {
                        self.set_state(OrchestratorState::Idle, format!("Mic err: {err}"));
                    }
                }
                UiCommand::StopAll => {
                    self.emergency_stop("ui_stop_button").await;
                    // Drain any queued UI clicks behind Stop so stale StartPtt cannot re-arm mic.
                    while self.ui_rx.try_recv().is_ok() {}
                    return;
                }
                UiCommand::QuitApp => {
                    self.emergency_stop("tray_quit").await;
                    self.quit_requested = true;
                    return;
                }
                UiCommand::OpenSettings => {
                    self.overlay.open_settings();
                }
                UiCommand::SubmitText(text) => {
                    self.handle_user_utterance(text, Origin::Owner).await;
                }
                UiCommand::SaveConfig(new_cfg) => {
                    let new_cfg = *new_cfg;
                    let prev_url = self.config.aistudio_url.clone();
                    let prev_preset = self.config.safety_preset;
                    if new_cfg.safety_preset == SafetyPreset::Free
                        && prev_preset != SafetyPreset::Free
                    {
                        info!("Free preset enabled for current session only");
                    }
                    let prev_speaker = self.config.speaker_device_name.clone();
                    if new_cfg.aistudio_url != prev_url {
                        self.approvals.on_connection_change();
                    }
                    if new_cfg.safety_preset != prev_preset {
                        self.approvals.on_preset_change();
                    }
                    if let Ok(h) = AiHttpClient::from_config(&new_cfg) {
                        self.http = h;
                    }
                    if let Ok(l) = LiveClient::from_config(&new_cfg) {
                        self.live_client = l;
                    }
                    if new_cfg.speaker_device_name != prev_speaker {
                        self.audio_player =
                            Some(Arc::new(AudioPlayer::new(new_cfg.speaker_device_name.clone())));
                    }
                    let (_, spk_list) = list_audio_devices();
                    self.fxsound_active = effective_speaker_is_fxsound(
                        new_cfg.speaker_device_name.as_deref(),
                        &spk_list,
                    );
                    self.config = new_cfg.clone();
                    self.overlay.set_mode(self.config.control_mode);
                    self.overlay.set_config(new_cfg);
                    let _ = save_config(&self.config);
                    self.log_audit(
                        "config_saved",
                        Origin::Owner,
                        TaintState::Clean,
                        &Verdict::Allow,
                        "settings updated",
                        &json!({
                            "preset": self.config.safety_preset,
                            "control_mode": self.config.control_mode,
                            "voice_mode": self.config.voice_mode,
                            "aistudio_url": self.config.aistudio_url,
                        }),
                    );
                }
            }
        }

        // 4. Check active/pending PTT completion without blocking the event loop.
        let ptt_done = self
            .ptt_session
            .as_ref()
            .map(|p| p.forward_task.is_finished())
            .unwrap_or(false);
        if ptt_done {
            self.begin_finish_ptt();
        }
        self.poll_pending_ptt().await;

        // 5. Drain active Live session events + idle timeout (and revert Free preset on idle).
        if self.live_session.is_some() {
            if let Some(player) = &self.audio_player
                && !player.is_playing()
                && let Some(live) = &self.live_session
            {
                live.capture.on_ai_done();
            }
            if self.last_live_speech_at.elapsed()
                > Duration::from_secs(self.config.live_idle_timeout_secs)
            {
                info!("Live session idle timeout reached; closing");
                self.stop_live().await;
                self.revert_free_preset("live_idle_timeout");
                self.set_state(OrchestratorState::Idle, "Live idle timeout");
            } else {
                self.poll_live_events().await;
            }
        }
    }

}
