mod action;
mod execute;
mod helpers;
mod live;
mod planner;
mod ptt;
mod ptt_transcribe;
mod risk_filter;
mod tick;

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
use crate::config::{audit_log_path, load_config};
use crate::fast_path::FastPathContext;
use crate::safety::{ApprovalStore, HeldTracker};
use crate::types::{
    BuddyConfig, BuddyError, OrchestratorState, Origin, Result, ReviewDecision, SafetyPreset,
    ScreenFrame, TaintState, Verdict,
};
use crate::win::audio::{AudioCapture, AudioPlayer, list_audio_devices};
use crate::win::capture::{ScreenCapture, capture_monitor_gdi_fallback};
use crate::win::com::display_rects;
use crate::win::hooks::InputMonitor;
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
                format!("Sẵn sàng ({}/{} TK)", st.accounts_ready, st.accounts_total)
            }
            Err(err) => {
                warn!(%err, "AIStudio2API health check failed at startup");
                "Ngoại tuyến (chỉ lệnh nhanh)".to_string()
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
        let reason_vi = match reason {
            "shutdown" => "tắt",
            "hooks_lost" => "mất hook",
            "esc_double_tap" => "Esc x2",
            "ui_stop_button" => "nút Dừng",
            "tray_quit" => "thoát khay",
            "cancelled_in_plan"
            | "cancelled_in_plan_tool"
            | "cancelled_after_tool"
            | "cancelled_in_live_tool"
            | "cancelled_in_tts"
            | "ui_stop_in_tts" => "đã hủy",
            "spoken_stop" | "spoken_live_stop" => "lệnh dừng",
            "pause" => "tạm dừng",
            "review_stop" => "hủy duyệt",
            other => other,
        };
        self.set_state(OrchestratorState::Stopped, format!("Đã dừng ({reason_vi})"));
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
