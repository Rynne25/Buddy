mod action;
mod helpers;
mod live;
mod planner;
mod ptt;
mod risk_filter;

#[cfg(test)]
mod tests;

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tracing::{info, warn};

use crate::ai::http::AiHttpClient;
use crate::ai::live::{LiveClient, LiveEvent};
use crate::audit::AuditLog;
use crate::config::{audit_log_path, load_config, save_config};
use crate::fast_path::FastPathContext;
use crate::safety::{ApprovalStore, HeldTracker};
use crate::types::{
    BuddyConfig, BuddyError, OrchestratorState, Origin, Result, ReviewDecision, SafetyPreset,
    ScreenFrame, TaintState, Verdict,
};
use crate::win::audio::{AudioCapture, AudioPlayer, list_audio_devices};
use crate::win::capture::{ScreenCapture, capture_monitor_gdi_fallback};
use crate::win::com::display_rects;
use crate::win::hooks::{HotkeyEvent, InputMonitor};
use crate::win::keys::{HeldLayout, send_inputs};
use crate::win::overlay::{OverlayHandle, UiCommand};
use crate::win::uia::UiaClient;

use helpers::effective_speaker_is_fxsound;


pub(super) const MAX_PLAN_STEPS: usize = 12;
pub(super) const MAX_PLAN_SCREENSHOTS: usize = 2;
pub(super) const ANSWERED_CALLS_CAP: usize = 64;
pub(super) const POST_ALLOW_SETTLE_MS: u64 = 85;
pub(super) const PATCH_L1_THRESHOLD: u32 = 84;
pub(super) const PTT_RMS_SPEECH_THRESHOLD: f32 = 0.001;
pub(super) const PTT_CHANNEL_CAP: usize = 256;
pub(super) const PTT_WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
pub(super) const PTT_STREAM_END_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const PTT_FINISH_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const PTT_MAX_BUFFER_SAMPLES: usize = 960_000; // 60s @ 16kHz
pub(super) const PTT_TAIL_SILENCE_SAMPLES: usize = 5120; // 320ms @ 16kHz
pub(super) const FALLBACK_TTS_VOICE: &str = "Puck";

/// Bounded FIFO deduplication ring for Live `toolCall` IDs (prevents replay clicks).
#[derive(Debug, Default)]
pub struct AnsweredCallRing {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl AnsweredCallRing {
    pub fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }

    pub fn insert(&mut self, id: impl Into<String>) {
        let id = id.into();
        if self.set.contains(&id) {
            return;
        }
        if self.order.len() >= ANSWERED_CALLS_CAP
            && let Some(oldest) = self.order.pop_front()
        {
            self.set.remove(&oldest);
        }
        self.set.insert(id.clone());
        self.order.push_back(id);
    }
}

/// Core desktop orchestrator wiring Overlay, InputMonitor, Capture, UIA, Audio, Safety, Audit,
/// Fast-Path, and AIStudio2API HTTP + Bidi WebSocket sessions.
pub struct Orchestrator {
    pub(super) config: BuddyConfig,
    pub(super) state: OrchestratorState,
    pub(super) http: AiHttpClient,
    pub(super) live_client: LiveClient,
    pub(super) overlay: OverlayHandle,
    pub(super) ui_rx: mpsc::Receiver<UiCommand>,
    pub(super) deferred_ui_cmds: VecDeque<UiCommand>,
    pub(super) monitor: InputMonitor,
    pub(super) capture: Option<ScreenCapture>,
    pub(super) uia: UiaClient,
    pub(super) audio_player: Option<Arc<AudioPlayer>>,
    pub(super) audit: Option<AuditLog>,
    pub(super) approvals: ApprovalStore,
    pub(super) safety_held: HeldTracker,
    pub(super) input_held: HeldLayout,
    pub(super) fast_ctx: FastPathContext,
    pub(super) answered_calls: AnsweredCallRing,
    pub(super) pending_consent: Arc<std::sync::Mutex<Option<ReviewDecision>>>,
    pub(super) cancel_flag: Arc<AtomicBool>,
    pub(super) ptt_session: Option<PttHandle>,
    pub(super) pending_ptt: Option<PendingPtt>,
    pub(super) live_session: Option<LiveHandle>,
    pub(super) last_frame: Option<ScreenFrame>,
    pub(super) last_live_speech_at: Instant,
    pub(super) fxsound_active: bool,
    pub(super) status_note: String,
    pub(super) quit_requested: bool,
}

pub(super) struct PttHandle {
    pub(super) capture: AudioCapture,
    pub(super) pcm_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    pub(super) result_rx: tokio::sync::oneshot::Receiver<Result<String>>,
    pub(super) stop_flag: Arc<AtomicBool>,
    pub(super) forward_task: tokio::task::JoinHandle<()>,
}

pub(super) struct PendingPtt {
    pub(super) result_rx: tokio::sync::oneshot::Receiver<Result<String>>,
    pub(super) forward_task: tokio::task::JoinHandle<()>,
    pub(super) deadline: Instant,
}

pub(super) struct LiveHandle {
    pub(super) capture: AudioCapture,
    pub(super) event_rx: tokio::sync::mpsc::Receiver<LiveEvent>,
    pub(super) cmd_tx: tokio::sync::mpsc::Sender<LiveOutCmd>,
    pub(super) worker: tokio::task::JoinHandle<()>,
}

pub(super) enum LiveOutCmd {
    Frame(Vec<u8>),
    ToolResponseWithFrame {
        id: String,
        name: String,
        response: Value,
        jpeg: Vec<u8>,
    },
    ToolResponse {
        id: String,
        name: String,
        response: Value,
    },
    Close,
}

impl Orchestrator {
    pub async fn start(config_override: Option<BuddyConfig>) -> Result<Self> {
        let config = match config_override {
            Some(c) => c,
            None => load_config()?,
        };
        let http = AiHttpClient::from_config(&config)?;
        let live_client = LiveClient::from_config(&config)?;

        let (mics, speakers) = list_audio_devices();
        let fxsound_active = effective_speaker_is_fxsound(config.speaker_device_name.as_deref(), &speakers);

        let (overlay, ui_rx) = OverlayHandle::spawn(config.clone())?;
        overlay.set_audio_devices(mics, speakers);
        overlay.set_mode(config.control_mode);
        overlay.set_state(
            OrchestratorState::Idle,
            if fxsound_active {
                "Idle (FxSound)"
            } else {
                "Idle"
            },
        );

        let monitor = InputMonitor::start()?;
        // Initialize UIA first so COM MTA is active on this thread before WGC/WIC setup.
        let uia = UiaClient::new()?;
        let capture = match ScreenCapture::new() {
            Ok(cap) => Some(cap),
            Err(err) => {
                warn!(%err, "WGC screen capture init failed; using GDI fallback");
                None
            }
        };
        let audio_player = Some(Arc::new(AudioPlayer::new(config.speaker_device_name.clone())));

        let audit = if config.audit_log_enabled {
            match AuditLog::open(audit_log_path()) {
                Ok(log) => Some(log),
                Err(err) => {
                    warn!(%err, "failed to open audit log");
                    None
                }
            }
        } else {
            None
        };

        if fxsound_active {
            warn!("default render device is FxSound; EchoGuard 200 ms hang time enabled");
        }

        let status_note = match http.health_check().await {
            Ok(st) => {
                info!(
                    version = %st.version,
                    ready = st.ready,
                    accounts_ready = st.accounts_ready,
                    accounts_total = st.accounts_total,
                    "connected to AIStudio2API"
                );
                format!("Ready ({}/{} acct)", st.accounts_ready, st.accounts_total)
            }
            Err(err) => {
                warn!(%err, "AIStudio2API health check failed at startup");
                "Offline (fast-path only)".to_string()
            }
        };
        overlay.set_state(OrchestratorState::Idle, &status_note);

        Ok(Self {
            config,
            state: OrchestratorState::Idle,
            http,
            live_client,
            overlay,
            ui_rx,
            deferred_ui_cmds: VecDeque::new(),
            monitor,
            capture,
            uia,
            audio_player,
            audit,
            approvals: ApprovalStore::new(),
            safety_held: HeldTracker::default(),
            input_held: HeldLayout::default(),
            fast_ctx: FastPathContext::default(),
            answered_calls: AnsweredCallRing::default(),
            pending_consent: Arc::new(std::sync::Mutex::new(None)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            ptt_session: None,
            pending_ptt: None,
            live_session: None,
            last_frame: None,
            last_live_speech_at: Instant::now(),
            fxsound_active,
            status_note,
            quit_requested: false,
        })
    }

    /// Runs the main event loop until Ctrl+C, tray Quit, or fatal exit.
    pub async fn run(&mut self) -> Result<()> {
        let mut tick = tokio::time::interval(Duration::from_millis(25));
        let mut frame_timer = tokio::time::interval(Duration::from_secs(1));
        let mut shutdown = std::pin::pin!(tokio::signal::ctrl_c());

        while !self.quit_requested {
            tokio::select! {
                _ = &mut shutdown => {
                    info!("Ctrl+C received; shutting down Buddy");
                    self.emergency_stop("shutdown").await;
                    break;
                }
                _ = tick.tick() => {
                    self.process_tick().await;
                }
                _ = frame_timer.tick() => {
                    if self.live_session.is_some() {
                        self.push_live_frame().await;
                    }
                }
            }
        }
        Ok(())
    }

    async fn process_tick(&mut self) {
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

    pub(super) async fn emergency_stop(&mut self, reason: &str) {
        warn!(reason, "EMERGENCY STOP triggered");
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.release_all_held();
        self.approvals.invalidate_all();
        self.abort_ptt();
        self.stop_live().await;
        if let Some(player) = &self.audio_player {
            player.cut();
        }
        self.revert_free_preset(reason);
        self.overlay.clear_visuals();
        self.set_state(OrchestratorState::Stopped, format!("Stopped ({reason})"));
        self.log_audit(
            "emergency_stop",
            Origin::Owner,
            TaintState::Clean,
            &Verdict::Allow,
            &format!("emergency stop: {reason}"),
            &json!({ "reason": reason }),
        );
        self.cancel_flag.store(false, Ordering::SeqCst);
    }

    pub(super) fn revert_free_preset(&mut self, reason: &str) {
        if self.config.safety_preset == SafetyPreset::Free {
            self.config.safety_preset = SafetyPreset::Personal;
            self.approvals.on_preset_change();
            self.overlay.set_config(self.config.clone());
            self.log_audit(
                "preset_reverted",
                Origin::Owner,
                TaintState::Clean,
                &Verdict::Allow,
                &format!("Free preset reverted to Personal ({reason})"),
                &json!({ "reason": reason }),
            );
        }
    }

    pub(super) fn release_all_held(&mut self) {
        let inputs = self.input_held.clear_and_build_release_inputs();
        if !inputs.is_empty() {
            let _ = send_inputs(&inputs);
        }
        self.safety_held.release_all();
    }

    pub(super) fn set_state(&mut self, state: OrchestratorState, text: impl Into<String>) {
        let msg = text.into();
        self.state = state;
        self.status_note = msg.clone();
        self.overlay.set_state(state, msg);
    }

    pub(super) fn capture_screen(&mut self) -> Result<ScreenFrame> {
        let frame = if let Some(cap) = self.capture.as_mut() {
            match cap.capture_frame(0, self.config.max_frame_edge, self.config.jpeg_quality) {
                Ok(f) => f,
                Err(err) => {
                    warn!(%err, "WGC capture failed; retrying via GDI fallback");
                    self.capture_gdi_fallback()?
                }
            }
        } else {
            self.capture_gdi_fallback()?
        };
        self.last_frame = Some(frame.clone());
        Ok(frame)
    }

    fn capture_gdi_fallback(&self) -> Result<ScreenFrame> {
        let rect = display_rects()
            .into_iter()
            .next()
            .ok_or_else(|| BuddyError::Capture("no active display found".into()))?;
        // Fail closed: snapshot windows BEFORE and AFTER BitBlt, aborting if EnumWindows fails.
        let before_wins = crate::win::winlist::try_enumerate_windows()?;
        let mut hide = crate::win::privacy::compute_visible_blackout_rects(&before_wins, rect);
        let mut bgra = capture_monitor_gdi_fallback(rect)?;
        let after_wins = crate::win::winlist::try_enumerate_windows()?;
        hide.extend(crate::win::privacy::compute_visible_blackout_rects(&after_wins, rect));
        crate::win::privacy::blackout_rects(&mut bgra, rect, &hide);
        let (dw, dh) = crate::win::frame::fit_dimensions(
            bgra.width,
            bgra.height,
            self.config.max_frame_edge,
        );
        let resized = if (dw, dh) != (bgra.width, bgra.height) {
            crate::win::frame::resize_bgra_box(&bgra, dw, dh)
        } else {
            bgra
        };
        let jpeg = crate::win::jpeg::encode_jpeg_wic(&resized, self.config.jpeg_quality)?;
        let sha256 = crate::types::sha256_hex(&jpeg);
        Ok(ScreenFrame {
            jpeg,
            width: resized.width,
            height: resized.height,
            region: rect,
            sha256,
            display_index: 0,
            bgra: Some(resized),
        })
    }

    pub(super) fn log_audit(
        &self,
        event: &str,
        origin: Origin,
        taint: TaintState,
        verdict: &Verdict,
        summary: &str,
        payload: &Value,
    ) {
        if let Some(log) = &self.audit
            && let Err(err) = log.append(
                event,
                origin,
                taint,
                self.config.safety_preset,
                verdict,
                summary,
                payload,
            )
        {
            warn!(%err, "audit log write failed");
        }
    }
}
