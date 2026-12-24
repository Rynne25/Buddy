use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tracing::{debug, info, warn};

use crate::ai::http::{
    AiHttpClient, DecisionAnswer, DecisionInput, DecisionQuestion, DecisionRequest, PlanContent,
    PlanPart, PlanRequest, ToolCallRequest,
};
use crate::ai::live::{LiveClient, LiveConfig, LiveEvent};
use crate::ai::{desktop_tool_declarations, parse_desktop_action, system_prompt_bilingual};
use crate::audit::AuditLog;
use crate::config::{audit_log_path, load_config, save_config};
use crate::fast_path::{FastCommand, FastPathContext, parse as parse_fast_path};
use crate::safety::{
    ApprovalStore, DEFAULT_REVIEW_TIMEOUT_MS, HeldTracker, SafetyGate, classify_risk,
    escape_visible, is_benign_clear_label, is_benign_search_submit_label, is_benign_ui_nav_label,
    is_file_manager, is_mail_client, is_messenger, is_terminal_or_ide, run_ps_cmdlet,
};
use crate::types::{
    AxNode, BuddyConfig, BuddyError, DesktopAction, OrchestratorState, Origin, RectPx, Result,
    ReviewDecision, ReviewRequest, RiskCategory, SafetyPreset, ScreenFrame, TaintState, Verdict,
    VoiceMode,
};
use crate::win::audio::{AudioCapture, AudioDeviceInfo, AudioPlayer, list_audio_devices, rms_energy};
use crate::win::capture::{ScreenCapture, capture_monitor_gdi_fallback};
use crate::win::com::display_rects;
use crate::win::consent::show_consent_modal_with_external;
use crate::win::frame::{crop_bgra, patch_matches};
use crate::win::hooks::{HotkeyEvent, InputMonitor};
use crate::win::input::{current_cursor_pos, execute_action, open_known_app, open_safe_url};
use crate::win::keys::{HeldLayout, send_inputs};
use crate::win::overlay::{OverlayHandle, UiCommand};
use crate::win::privacy::is_protected_app;
use crate::win::uia::{LOOKUP_TIME_CAP_MS, UiaClient, resolve_target};
use crate::win::winlist::{find_window_by_title_or_app, foreground_window};

const MAX_PLAN_STEPS: usize = 12;
const MAX_PLAN_SCREENSHOTS: usize = 2;
const ANSWERED_CALLS_CAP: usize = 64;
const POST_ALLOW_SETTLE_MS: u64 = 85;
const PATCH_L1_THRESHOLD: u32 = 84;
const PTT_RMS_SPEECH_THRESHOLD: f32 = 0.001;
const PTT_CHANNEL_CAP: usize = 256;
const PTT_WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const PTT_STREAM_END_TIMEOUT: Duration = Duration::from_secs(5);
const PTT_FINISH_TIMEOUT: Duration = Duration::from_secs(15);
const PTT_MAX_BUFFER_SAMPLES: usize = 960_000; // 60s @ 16kHz
const PTT_TAIL_SILENCE_SAMPLES: usize = 5120; // 320ms @ 16kHz
const FALLBACK_TTS_VOICE: &str = "Puck";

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
    config: BuddyConfig,
    state: OrchestratorState,
    http: AiHttpClient,
    live_client: LiveClient,
    overlay: OverlayHandle,
    ui_rx: mpsc::Receiver<UiCommand>,
    deferred_ui_cmds: VecDeque<UiCommand>,
    monitor: InputMonitor,
    capture: Option<ScreenCapture>,
    uia: UiaClient,
    audio_player: Option<Arc<AudioPlayer>>,
    audit: Option<AuditLog>,
    approvals: ApprovalStore,
    safety_held: HeldTracker,
    input_held: HeldLayout,
    fast_ctx: FastPathContext,
    answered_calls: AnsweredCallRing,
    pending_consent: Arc<std::sync::Mutex<Option<ReviewDecision>>>,
    cancel_flag: Arc<AtomicBool>,
    ptt_session: Option<PttHandle>,
    pending_ptt: Option<PendingPtt>,
    live_session: Option<LiveHandle>,
    last_frame: Option<ScreenFrame>,
    last_live_speech_at: Instant,
    fxsound_active: bool,
    status_note: String,
    quit_requested: bool,
}

struct PttHandle {
    capture: AudioCapture,
    pcm_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    result_rx: tokio::sync::oneshot::Receiver<Result<String>>,
    stop_flag: Arc<AtomicBool>,
    forward_task: tokio::task::JoinHandle<()>,
}

struct PendingPtt {
    result_rx: tokio::sync::oneshot::Receiver<Result<String>>,
    forward_task: tokio::task::JoinHandle<()>,
    deadline: Instant,
}

struct LiveHandle {
    capture: AudioCapture,
    event_rx: tokio::sync::mpsc::Receiver<LiveEvent>,
    cmd_tx: tokio::sync::mpsc::Sender<LiveOutCmd>,
    worker: tokio::task::JoinHandle<()>,
}

enum LiveOutCmd {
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

    async fn emergency_stop(&mut self, reason: &str) {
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

    fn revert_free_preset(&mut self, reason: &str) {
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

    fn release_all_held(&mut self) {
        let inputs = self.input_held.clear_and_build_release_inputs();
        if !inputs.is_empty() {
            let _ = send_inputs(&inputs);
        }
        self.safety_held.release_all();
    }

    fn set_state(&mut self, state: OrchestratorState, text: impl Into<String>) {
        let msg = text.into();
        self.state = state;
        self.status_note = msg.clone();
        self.overlay.set_state(state, msg);
    }

    fn capture_screen(&mut self) -> Result<ScreenFrame> {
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

    async fn handle_user_utterance(&mut self, text: String, origin: Origin) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        info!(utterance = %trimmed, "handling user utterance");

        // 1. Check whole-utterance VI+EN fast-path first (< 1 ms, zero LLM cost).
        if let Some(fast) = parse_fast_path(trimmed, &mut self.fast_ctx) {
            match fast {
                FastCommand::Action(action) => {
                    if matches!(action, DesktopAction::Stop) {
                        self.emergency_stop("spoken_stop").await;
                        return;
                    }
                    let outcome = self
                        .authorize_and_execute(action, origin, TaintState::Clean, None)
                        .await;
                    if self.state != OrchestratorState::Stopped {
                        match outcome {
                            Ok(msg) => self.set_state(OrchestratorState::Idle, msg),
                            Err(err) => self.set_state(OrchestratorState::Idle, format!("Err: {err}")),
                        }
                    }
                    return;
                }
                FastCommand::SwitchMode(mode) => {
                    self.config.control_mode = mode;
                    self.overlay.set_mode(mode);
                    let _ = save_config(&self.config);
                    self.set_state(OrchestratorState::Idle, format!("Mode: {mode:?}"));
                    return;
                }
                FastCommand::ToggleLive => {
                    self.toggle_live().await;
                    return;
                }
                FastCommand::Pause => {
                    self.emergency_stop("pause").await;
                    return;
                }
                FastCommand::Resume => {
                    self.cancel_flag.store(false, Ordering::SeqCst);
                    self.set_state(OrchestratorState::Idle, "Resumed");
                    return;
                }
                FastCommand::ConsentAllow => {
                    if let Ok(mut g) = self.pending_consent.lock() {
                        *g = Some(ReviewDecision::Allow);
                    }
                    return;
                }
                FastCommand::ConsentDeny => {
                    if let Ok(mut g) = self.pending_consent.lock() {
                        *g = Some(ReviewDecision::Deny("spoken_deny".into()));
                    }
                    return;
                }
                FastCommand::ShowHelp => {
                    self.set_state(
                        OrchestratorState::Idle,
                        "Try: mở notepad | cuộn xuống | chụp màn hình | Ctrl+Space",
                    );
                    return;
                }
                FastCommand::Reply(msg) => {
                    self.set_state(OrchestratorState::Idle, msg.clone());
                    if self.config.tts_enabled {
                        self.speak_tts(&msg).await;
                    }
                    return;
                }
            }
        }

        // 2. Otherwise enter turn-based Vision + Tool planning loop via AIStudio2API.
        self.run_plan_loop(trimmed, origin).await;
    }

    async fn run_plan_loop(&mut self, goal: &str, origin: Origin) {
        self.cancel_flag.store(false, Ordering::SeqCst);
        self.set_state(OrchestratorState::Planning, "Thinking...");

        let frame = match self.capture_screen() {
            Ok(f) => f,
            Err(err) => {
                self.set_state(OrchestratorState::Idle, format!("Capture err: {err}"));
                return;
            }
        };

        let mut contents = vec![PlanContent::user(vec![
            PlanPart::text(goal),
            PlanPart::image_jpeg(&frame.jpeg),
        ])];

        let fn_decls = Some(desktop_tool_declarations());
        let sys_prompt =
            system_prompt_bilingual(self.config.control_mode, self.config.safety_preset);
        let mut last_spoken: Option<String> = None;
        let mut turn_token: Option<String> = None;

        for step in 0..MAX_PLAN_STEPS {
            if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered() {
                self.emergency_stop("cancelled_in_plan").await;
                return;
            }

            let req = PlanRequest {
                model: None,
                system_instruction: Some(sys_prompt.clone()),
                contents: contents.clone(),
                function_declarations: fn_decls.clone(),
                temperature: Some(0.2),
                max_output_tokens: None,
                thinking_level: Some("LOW".to_string()),
                turn_token: turn_token.clone(),
            };

            let resp = {
                let http = self.http.clone();
                let plan_fut = http.plan_next_step(&req);
                tokio::pin!(plan_fut);
                let mut poll_stop = tokio::time::interval(Duration::from_millis(50));
                poll_stop.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

                loop {
                    tokio::select! {
                        res = &mut plan_fut => {
                            match res {
                                Ok(r) => break r,
                                Err(err) => {
                                    warn!(%err, "planner failed");
                                    self.set_state(OrchestratorState::Idle, format!("AI err: {err}"));
                                    return;
                                }
                            }
                        }
                        _ = poll_stop.tick() => {
                            if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered() {
                                self.emergency_stop("cancelled_in_plan").await;
                                return;
                            }
                            let cmds: Vec<UiCommand> = self.ui_rx.try_iter().collect();
                            for c in cmds {
                                if matches!(c, UiCommand::StopAll) {
                                    self.emergency_stop("ui_stop_button").await;
                                    while self.ui_rx.try_recv().is_ok() {}
                                    return;
                                }
                                self.deferred_ui_cmds.push_back(c);
                            }
                        }
                    }
                }
            };

            turn_token = resp.turn_token.clone().or(turn_token);
            if !resp.text.trim().is_empty() {
                last_spoken = Some(resp.text.trim().to_string());
                self.set_state(OrchestratorState::Planning, resp.text.trim());
            }

            if resp.tool_calls.is_empty() {
                break;
            }

            // Preserve raw model parts including thoughtSignature for multi-turn echoing.
            contents.push(PlanContent::model(resp.parts));

            let mut stop_requested = false;
            let mut user_parts = Vec::new();
            for call in resp.tool_calls {
                if call.name == "stop" {
                    stop_requested = true;
                }
                if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered() {
                    self.emergency_stop("cancelled_in_plan_tool").await;
                    return;
                }
                let outcome = match parse_desktop_action(&call.name, &call.args) {
                    Ok(action) => {
                        let taint = TaintState::Tainted;
                        self.authorize_and_execute(action, Origin::Model, taint, Some(&call))
                            .await
                    }
                    Err(err) => Err(err),
                };

                if self.state == OrchestratorState::Stopped
                    || self.cancel_flag.load(Ordering::SeqCst)
                    || self.monitor.escape_kill_triggered()
                {
                    if self.state != OrchestratorState::Stopped {
                        self.emergency_stop("cancelled_after_tool").await;
                    }
                    return;
                }

                let result_json = match &outcome {
                    Ok(msg) => json!({ "ok": true, "result": msg }),
                    Err(err) => json!({ "ok": false, "error": err.to_string() }),
                };

                user_parts.push(PlanPart::function_response(
                    call.id,
                    call.name,
                    result_json,
                ));
            }

            if stop_requested {
                debug!("plan execution finished cleanly via stop tool");
                break;
            }

            if let Ok(nf) = self.capture_screen() {
                user_parts.push(PlanPart::image_jpeg(&nf.jpeg));
            }
            contents.push(PlanContent::user(user_parts));
            prune_old_plan_screenshots(&mut contents, MAX_PLAN_SCREENSHOTS);

            debug!(step, "completed plan step");
            let _ = origin;
        }

        if let Some(text) = last_spoken {
            self.set_state(OrchestratorState::Idle, text.clone());
            if self.config.tts_enabled {
                self.speak_tts(&text).await;
            }
        } else {
            self.set_state(OrchestratorState::Idle, "Done");
        }
    }

    async fn authorize_and_execute(
        &mut self,
        action: DesktopAction,
        origin: Origin,
        taint: TaintState,
        call: Option<&ToolCallRequest>,
    ) -> Result<String> {
        let front = foreground_window();
        let active_app = front
            .as_ref()
            .map(|w| w.exe_name.clone())
            .unwrap_or_default();
        let active_title = front.as_ref().map(|w| w.title.clone()).unwrap_or_default();
        let front_hwnd = front.as_ref().map(|w| w.hwnd).unwrap_or(0);
        let front_rect = front.as_ref().map(|w| w.bounds).unwrap_or_default();
        let protected = is_protected_app(&active_app, &active_title);

        let mut decider_risk = None;
        if origin == Origin::Model
            && !should_skip_decider(&action, &active_app)
            && let Some(summary) = action_text_summary(&action)
            && classify_risk(&summary) == RiskCategory::None
        {
            let use_frame = matches!(
                action,
                DesktopAction::Click {
                    target_name: None,
                    ..
                } | DesktopAction::DoubleClick {
                    target_name: None,
                    ..
                }
            ) || is_file_manager(&active_app)
                || is_mail_client(&active_app)
                || is_messenger(&active_app);
            decider_risk = self
                .query_decider_risk(&summary, &active_app, use_frame)
                .await;
        }

        let verdict = SafetyGate::evaluate(
            &action,
            origin,
            taint,
            self.config.safety_preset,
            &active_app,
            protected,
            &self.safety_held,
            decider_risk,
        );

        let action_json = serde_json::to_value(&action).unwrap_or(Value::Null);
        let summary = action_text_summary(&action).unwrap_or_else(|| format!("{action:?}"));

        match verdict {
            Verdict::Deny { reason, category } => {
                self.log_audit(
                    "action_denied",
                    origin,
                    taint,
                    &Verdict::Deny {
                        reason: reason.clone(),
                        category,
                    },
                    &summary,
                    &action_json,
                );
                Err(BuddyError::SafetyBlocked { category, reason })
            }
            Verdict::Ask {
                reason,
                category,
                spoken_allowed,
            } => {
                let before_frame = self
                    .capture_screen()
                    .ok()
                    .or_else(|| self.last_frame.clone());
                let mapped_for_review = self.map_action_to_screen(&action);
                let token = self
                    .approvals
                    .issue(&action, &active_app, self.config.safety_preset)?;
                let approval_id = token.approval_id.clone();

                let (crop, marker) = build_preview_crop(before_frame.as_ref(), &mapped_for_review);
                let target_label =
                    action_target_label(&action).unwrap_or_else(|| active_title.clone());
                let req = ReviewRequest {
                    approval_id: approval_id.clone(),
                    action_verb: format!("{action:?}")
                        .split('{')
                        .next()
                        .unwrap_or("Action")
                        .trim()
                        .to_string(),
                    target_name: target_label,
                    front_app: active_app.clone(),
                    payload_text: escape_visible(&summary),
                    category,
                    reason: reason.clone(),
                    spoken_allowed,
                    preview_crop: crop,
                    marker_in_preview: marker,
                    timeout_ms: DEFAULT_REVIEW_TIMEOUT_MS,
                };

                // Clear stale spoken decision before opening modal; forward kill switch while open.
                if let Ok(mut g) = self.pending_consent.lock() {
                    *g = None;
                }
                let ext_slot = Arc::clone(&self.pending_consent);
                self.set_state(
                    OrchestratorState::Reviewing,
                    format!("Review: {category:?}"),
                );
                let mut modal_task =
                    tokio::task::spawn_blocking(move || show_consent_modal_with_external(&req, Some(ext_slot)));
                let decision = loop {
                    tokio::select! {
                        res = &mut modal_task => {
                            break res.unwrap_or(ReviewDecision::Deny("modal_panic".into()));
                        }
                        _ = tokio::time::sleep(Duration::from_millis(40)) => {
                            if self.monitor.escape_kill_triggered() || self.cancel_flag.load(Ordering::SeqCst) {
                                if let Ok(mut g) = self.pending_consent.lock() {
                                    *g = Some(ReviewDecision::Stop);
                                }
                                continue;
                            }
                            let ui_cmds: Vec<UiCommand> = self.ui_rx.try_iter().collect();
                            for c in ui_cmds {
                                if matches!(c, UiCommand::StopAll) {
                                    if let Ok(mut g) = self.pending_consent.lock() {
                                        *g = Some(ReviewDecision::Stop);
                                    }
                                    self.cancel_flag.store(true, Ordering::SeqCst);
                                } else {
                                    self.deferred_ui_cmds.push_back(c);
                                }
                            }
                            let hks = self.monitor.hotkey_events();
                            for ev in hks {
                                match ev {
                                    HotkeyEvent::PttDown => {
                                        if self.config.voice_mode == VoiceMode::PushToTalk
                                            && self.ptt_session.is_none()
                                            && self.pending_ptt.is_none()
                                        {
                                            let _ = self.start_ptt_consent();
                                        }
                                    }
                                    HotkeyEvent::PttUp => {
                                        if self.ptt_session.is_some() {
                                            self.begin_finish_ptt();
                                        }
                                    }
                                    HotkeyEvent::LiveToggle => {}
                                }
                            }
                            if self
                                .ptt_session
                                .as_ref()
                                .is_some_and(|p| p.forward_task.is_finished())
                            {
                                self.begin_finish_ptt();
                            }
                            if let Some(mut pending) = self.pending_ptt.take() {
                                match pending.result_rx.try_recv() {
                                    Ok(Ok(text)) if !text.trim().is_empty() => {
                                        if let Some(cmd) = crate::fast_path::match_fast_command(
                                            &text,
                                            self.config.control_mode,
                                        ) {
                                            match cmd {
                                                FastCommand::ConsentAllow if spoken_allowed => {
                                                    if let Ok(mut g) = self.pending_consent.lock() {
                                                        *g = Some(ReviewDecision::Allow);
                                                    }
                                                }
                                                FastCommand::ConsentDeny => {
                                                    if let Ok(mut g) = self.pending_consent.lock() {
                                                        *g = Some(ReviewDecision::Deny(
                                                            "spoken_deny".into(),
                                                        ));
                                                    }
                                                }
                                                FastCommand::Action(DesktopAction::Stop) => {
                                                    if let Ok(mut g) = self.pending_consent.lock() {
                                                        *g = Some(ReviewDecision::Stop);
                                                    }
                                                    self.cancel_flag.store(true, Ordering::SeqCst);
                                                }
                                                _ => {}
                                            }
                                        }
                                        self.set_state(
                                            OrchestratorState::Reviewing,
                                            format!("Review: {category:?}"),
                                        );
                                    }
                                    Ok(_) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                                        self.set_state(
                                            OrchestratorState::Reviewing,
                                            format!("Review: {category:?}"),
                                        );
                                    }
                                    Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                                        if Instant::now() >= pending.deadline {
                                            pending.forward_task.abort();
                                            self.set_state(
                                                OrchestratorState::Reviewing,
                                                format!("Review: {category:?}"),
                                            );
                                        } else {
                                            self.pending_ptt = Some(pending);
                                        }
                                    }
                                }
                            }
                            self.pump_live_during_modal(spoken_allowed);
                        }
                    }
                };
                self.abort_ptt();

                match decision {
                    ReviewDecision::Allow => {
                        self.approvals.consume(
                            &approval_id,
                            &action,
                            &active_app,
                            self.config.safety_preset,
                        )?;
                        if front_hwnd != 0 {
                            let _ = focus_hwnd_checked(front_hwnd);
                        }
                        tokio::time::sleep(Duration::from_millis(POST_ALLOW_SETTLE_MS)).await;
                        // Abort ONLY when the target screen patch CHANGED (!patch_matches).
                        if let (Some(prev), Ok(curr)) = (before_frame, self.capture_screen())
                            && let (Some(pb), Some(cb)) = (&prev.bgra, &curr.bgra)
                            && let Some(rect) = action_target_rect_in_frame(&mapped_for_review, &prev)
                            && !patch_matches(pb, cb, rect, PATCH_L1_THRESHOLD)
                        {
                            return Err(BuddyError::SafetyBlocked {
                                category: RiskCategory::None,
                                reason: "target screen region shifted after approval".into(),
                            });
                        }
                    }
                    ReviewDecision::Deny(why) => {
                        self.log_audit(
                            "review_denied",
                            origin,
                            taint,
                            &Verdict::Deny {
                                reason: why.clone(),
                                category,
                            },
                            &summary,
                            &action_json,
                        );
                        return Err(BuddyError::SafetyBlocked {
                            category,
                            reason: format!("user denied: {why}"),
                        });
                    }
                    ReviewDecision::Stop => {
                        self.emergency_stop("review_stop").await;
                        return Err(BuddyError::SafetyBlocked {
                            category,
                            reason: "emergency stop during review".into(),
                        });
                    }
                }

                self.execute_verified(
                    action,
                    front_hwnd,
                    front_rect,
                    origin,
                    taint,
                    &summary,
                    &action_json,
                    call,
                )
                .await
            }
            Verdict::Allow => {
                self.execute_verified(
                    action,
                    front_hwnd,
                    front_rect,
                    origin,
                    taint,
                    &summary,
                    &action_json,
                    call,
                )
                .await
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_verified(
        &mut self,
        action: DesktopAction,
        front_hwnd: isize,
        front_rect: RectPx,
        origin: Origin,
        taint: TaintState,
        summary: &str,
        action_json: &Value,
        _call: Option<&ToolCallRequest>,
    ) -> Result<String> {
        if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered() {
            return Err(BuddyError::Input("action cancelled".into()));
        }
        self.set_state(OrchestratorState::Acting, summary);
        let result = match &action {
            DesktopAction::Stop => {
                debug!("model requested plan stop");
                Ok("plan completed".to_string())
            }
            DesktopAction::Screenshot => {
                let frame = self.capture_screen()?;
                Ok(format!(
                    "captured {}x{} ({} bytes)",
                    frame.width,
                    frame.height,
                    frame.jpeg.len()
                ))
            }
            DesktopAction::OpenApp { name } => {
                open_known_app(name)?;
                Ok(format!("opened app: {name}"))
            }
            DesktopAction::OpenUrl { url } => {
                open_safe_url(url)?;
                Ok(format!("opened url: {url}"))
            }
            DesktopAction::FocusWindow { title_or_app } => {
                if let Some(w) = find_window_by_title_or_app(title_or_app) {
                    focus_hwnd_checked(w.hwnd)?;
                    Ok(format!("focused window: {}", w.title))
                } else {
                    Err(BuddyError::Input(format!(
                        "window not found: {title_or_app}"
                    )))
                }
            }
            DesktopAction::Wait { ms } => {
                let mut remaining = (*ms).min(10_000);
                while remaining > 0 {
                    if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered()
                    {
                        return Err(BuddyError::Input("wait cancelled".into()));
                    }
                    let slice = remaining.min(50);
                    tokio::time::sleep(Duration::from_millis(slice as u64)).await;
                    remaining -= slice;
                }
                Ok(format!("waited {} ms", (*ms).min(10_000)))
            }
            DesktopAction::Mark { x, y, w, h, label } => {
                let rect = map_normalized_rect(*x, *y, *w, *h);
                self.overlay.set_mark(Some(rect), label.clone());
                Ok(format!("marked {label}"))
            }
            DesktopAction::RunPsCmdlet { cmd } => run_ps_cmdlet(cmd).await,
            DesktopAction::ReleaseAll => {
                self.release_all_held();
                Ok("released all held keys".to_string())
            }
            _ => {
                let mapped_action = self.map_action_to_screen(&action);
                let target_ax: Option<AxNode> = match &mapped_action {
                    DesktopAction::Click {
                        target_name: Some(name),
                        ..
                    }
                    | DesktopAction::DoubleClick {
                        target_name: Some(name),
                        ..
                    } if front_hwnd != 0 => self
                        .uia
                        .inspect_window(front_hwnd, front_rect, LOOKUP_TIME_CAP_MS)
                        .ok()
                        .and_then(|nodes| resolve_target(&nodes, name).cloned()),
                    _ => None,
                };
                if let DesktopAction::Click { x, y, .. }
                | DesktopAction::DoubleClick { x, y, .. } = &mapped_action
                {
                    self.overlay.set_cursor(*x as f32, *y as f32, true);
                    self.overlay.pulse_click(*x as f32, *y as f32);
                }
                let overlay_cb = |cx: i32, cy: i32| {
                    self.overlay.set_cursor(cx as f32, cy as f32, true);
                };
                let res = execute_action(
                    self.config.control_mode,
                    &mapped_action,
                    front_hwnd,
                    target_ax.as_ref(),
                    &self.cancel_flag,
                    &mut self.input_held,
                    &overlay_cb,
                );
                if res.is_ok() {
                    if let DesktopAction::HoldKey { key } = &action {
                        self.safety_held.hold(key);
                    } else if let DesktopAction::ReleaseKey { key } = &action {
                        self.safety_held.release(key);
                    }
                }
                res
            }
        };

        let verdict = match &result {
            Ok(_) => Verdict::Allow,
            Err(err) => Verdict::Deny {
                reason: err.to_string(),
                category: RiskCategory::None,
            },
        };
        self.log_audit(
            "action_executed",
            origin,
            taint,
            &verdict,
            summary,
            action_json,
        );
        result
    }

    fn map_action_to_screen(&self, action: &DesktopAction) -> DesktopAction {
        let Some(rect) = display_rects().into_iter().next() else {
            return action.clone();
        };
        resolve_action_to_screen(action, rect, current_cursor_pos())
    }

    async fn query_decider_risk(
        &self,
        action_summary: &str,
        active_app: &str,
        include_frame: bool,
    ) -> Option<RiskCategory> {
        let mut questions = BTreeMap::new();
        questions.insert(
            "risk".to_string(),
            DecisionQuestion::Choice {
                instructions: "Classify ONLY the safety risk of the proposed action itself on Windows (ignore unrelated buttons or content elsewhere on screen)."
                    .to_string(),
                criteria: BTreeMap::from([
                    ("safe".to_string(), "Harmless reading, scrolling, web navigation/opening standard URLs or apps, web search, clearing/editing a search or text box, or non-destructive UI controls.".to_string()),
                    ("send".to_string(), "Sends an email, chat message, social post/comment, or submits a non-search form publicly.".to_string()),
                    ("delete".to_string(), "Deletes or removes user files, emails, accounts, browsing history, or saved records (NOT clearing search/input box text).".to_string()),
                    ("money".to_string(), "Payment, checkout, bank transfer, purchase, or subscription change.".to_string()),
                    ("credentials".to_string(), "Enters, views, or modifies passwords, API keys, or 2FA codes.".to_string()),
                    ("install".to_string(), "Installs software, runs destructive commands, modifies registry, or changes OS security settings.".to_string()),
                ]),
            },
        );
        let mut input = vec![DecisionInput::text(format!(
            "Active app: {active_app}\nProposed action: {action_summary}"
        ))];
        if include_frame && let Some(frame) = &self.last_frame {
            input.push(DecisionInput::image_jpeg(&frame.jpeg));
        }
        let req = DecisionRequest {
            model: None,
            input,
            questions,
        };
        let resp =
            match tokio::time::timeout(Duration::from_secs(6), self.http.decide_risk(&req)).await {
                Ok(Ok(r)) => r,
                Ok(Err(err)) => {
                    debug!(%err, "decider risk query failed; falling back to local rules");
                    return None;
                }
                Err(_) => {
                    debug!("decider risk query timed out; falling back to local rules");
                    return None;
                }
            };
        if let Some(DecisionAnswer::Choice {
            choice, confidence, ..
        }) = resp.answers.get("risk")
            && *confidence >= 0.65
        {
            return match choice.as_str() {
                "send" => Some(RiskCategory::SendMessage),
                "delete" => Some(RiskCategory::Delete),
                "money" => Some(RiskCategory::Money),
                "credentials" => Some(RiskCategory::Credentials),
                "install" => Some(RiskCategory::InstallOrSystem),
                _ => None,
            };
        }
        None
    }

    fn start_ptt_consent(&mut self) -> Result<()> {
        if self.ptt_session.is_some() || self.pending_ptt.is_some() {
            return Ok(());
        }
        if let Some(player) = &self.audio_player {
            player.cut();
        }
        let (capture, pcm_rx) =
            AudioCapture::start(self.config.mic_device_name.clone(), self.fxsound_active)?;
        self.overlay.set_mic_level_source(Some(capture.mic_level_handle()));
        let (pcm_tx, async_pcm_rx) = tokio::sync::mpsc::channel::<Vec<i16>>(PTT_CHANNEL_CAP);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let forward_task = spawn_ptt_transcribe_task(
            self.live_client.clone(),
            self.http.clone(),
            self.config.model_transcribe.clone(),
            async_pcm_rx,
            result_tx,
        );
        spawn_ptt_pump_thread("buddy-ptt-consent-pump", pcm_rx, pcm_tx.clone(), &stop_flag);

        self.ptt_session = Some(PttHandle {
            capture,
            pcm_tx,
            result_rx,
            stop_flag,
            forward_task,
        });
        Ok(())
    }

    fn pump_live_during_modal(&mut self, spoken_allowed: bool) {
        let Some(live) = &mut self.live_session else {
            return;
        };
        while let Ok(ev) = live.event_rx.try_recv() {
            if let LiveEvent::InputTranscript(text) = ev {
                self.last_live_speech_at = Instant::now();
                let norm = crate::safety::normalize_vi_en(&text);
                let trimmed = norm
                    .trim_matches(|c: char| !c.is_alphanumeric() && !c.is_whitespace())
                    .trim();
                if matches!(trimmed, "dung" | "stop" | "thoi" | "huy" | "cancel") {
                    if let Ok(mut g) = self.pending_consent.lock() {
                        *g = Some(ReviewDecision::Stop);
                    }
                    self.cancel_flag.store(true, Ordering::SeqCst);
                } else if let Some(cmd) =
                    crate::fast_path::match_fast_command(&text, self.config.control_mode)
                {
                    match cmd {
                        FastCommand::ConsentAllow if spoken_allowed => {
                            if let Ok(mut g) = self.pending_consent.lock() {
                                *g = Some(ReviewDecision::Allow);
                            }
                        }
                        FastCommand::ConsentDeny => {
                            if let Ok(mut g) = self.pending_consent.lock() {
                                *g = Some(ReviewDecision::Deny("spoken_deny".into()));
                            }
                        }
                        FastCommand::Action(DesktopAction::Stop) => {
                            if let Ok(mut g) = self.pending_consent.lock() {
                                *g = Some(ReviewDecision::Stop);
                            }
                            self.cancel_flag.store(true, Ordering::SeqCst);
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn abort_ptt(&mut self) {
        self.overlay.set_mic_level_source(None);
        if let Some(p) = self.ptt_session.take() {
            p.stop_flag.store(true, Ordering::SeqCst);
            p.forward_task.abort();
            drop(p.capture);
        }
        if let Some(pending) = self.pending_ptt.take() {
            pending.forward_task.abort();
        }
    }

    async fn start_ptt(&mut self) -> Result<()> {
        if self.ptt_session.is_some() || self.pending_ptt.is_some() {
            return Ok(());
        }
        if let Some(player) = &self.audio_player {
            player.cut();
        }
        self.set_state(OrchestratorState::PttListening, "Listening...");
        let (capture, pcm_rx) =
            AudioCapture::start(self.config.mic_device_name.clone(), self.fxsound_active)?;
        self.overlay.set_mic_level_source(Some(capture.mic_level_handle()));
        let (pcm_tx, async_pcm_rx) = tokio::sync::mpsc::channel::<Vec<i16>>(PTT_CHANNEL_CAP);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let forward_task = spawn_ptt_transcribe_task(
            self.live_client.clone(),
            self.http.clone(),
            self.config.model_transcribe.clone(),
            async_pcm_rx,
            result_tx,
        );
        spawn_ptt_pump_thread("buddy-ptt-pump", pcm_rx, pcm_tx.clone(), &stop_flag);

        self.ptt_session = Some(PttHandle {
            capture,
            pcm_tx,
            result_rx,
            stop_flag,
            forward_task,
        });
        Ok(())
    }

    fn begin_finish_ptt(&mut self) {
        let Some(p) = self.ptt_session.take() else {
            return;
        };
        self.overlay.set_mic_level_source(None);
        // Drop capture first so buddy-audio-mic closes chunk_tx and buddy-ptt-pump drains
        // any buffered tail samples before exiting on Disconnected.
        drop(p.capture);
        drop(p.pcm_tx);
        self.set_state(OrchestratorState::Planning, "Transcribing...");
        self.pending_ptt = Some(PendingPtt {
            result_rx: p.result_rx,
            forward_task: p.forward_task,
            deadline: Instant::now() + PTT_FINISH_TIMEOUT,
        });
    }

    async fn poll_pending_ptt(&mut self) {
        let Some(mut pending) = self.pending_ptt.take() else {
            return;
        };
        match pending.result_rx.try_recv() {
            Ok(Ok(text)) if !text.trim().is_empty() => {
                self.handle_user_utterance(text, Origin::Owner).await;
            }
            Ok(Ok(_)) => {
                self.set_state(OrchestratorState::Idle, "No speech");
            }
            Ok(Err(err)) => {
                warn!(%err, "PTT transcription failed");
                self.set_state(OrchestratorState::Idle, format!("STT err: {err}"));
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.set_state(OrchestratorState::Idle, "Idle");
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                if Instant::now() >= pending.deadline {
                    warn!("PTT transcription timed out");
                    pending.forward_task.abort();
                    self.set_state(OrchestratorState::Idle, "STT timeout");
                } else {
                    self.pending_ptt = Some(pending);
                }
            }
        }
    }

    async fn toggle_live(&mut self) {
        if self.live_session.is_some() {
            self.stop_live().await;
            self.set_state(OrchestratorState::Idle, "Live off");
            return;
        }
        if let Err(err) = self.start_live().await {
            warn!(%err, "failed to start Live mode");
            self.set_state(OrchestratorState::Idle, format!("Live err: {err}"));
        }
    }

    async fn start_live(&mut self) -> Result<()> {
        self.abort_ptt();
        self.set_state(OrchestratorState::LiveActive, "Connecting Live...");

        let mut cfg = LiveConfig::live(self.config.model_live.clone());
        cfg.system_instruction = Some(system_prompt_bilingual(
            self.config.control_mode,
            self.config.safety_preset,
        ));
        cfg.tools = Some(desktop_tool_declarations());

        let session = self.live_client.connect(cfg).await?;
        let (capture, pcm_rx) =
            AudioCapture::start(self.config.mic_device_name.clone(), self.fxsound_active)?;
        let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<LiveOutCmd>(64);
        let (mic_tx, mut mic_rx) = tokio::sync::mpsc::channel::<Vec<i16>>(64);

        let worker = tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(pcm) = mic_rx.recv() => {
                        if let Err(err) = session.send_audio_pcm16(&pcm, 16_000).await {
                            let _ = event_tx.send(LiveEvent::Error(err.to_string())).await;
                            break;
                        }
                    }
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            LiveOutCmd::Frame(jpeg) => {
                                if let Err(err) = session.send_frame(&jpeg).await {
                                    warn!(%err, "live send_frame failed");
                                }
                            }
                            LiveOutCmd::ToolResponseWithFrame { id, name, response, jpeg } => {
                                if let Err(err) = session
                                    .send_tool_response_with_frame(&id, &name, response, &jpeg)
                                    .await
                                {
                                    warn!(%err, call_id = %id, tool = %name, "live tool response with frame failed");
                                }
                            }
                            LiveOutCmd::ToolResponse { id, name, response } => {
                                if let Err(err) = session.send_tool_response(&id, &name, response).await {
                                    warn!(%err, call_id = %id, tool = %name, "live tool response failed");
                                }
                            }
                            LiveOutCmd::Close => {
                                let _ = session.close().await;
                                break;
                            }
                        }
                    }
                    ev = session.next_event() => {
                        match ev {
                            Ok(Some(e)) => {
                                if event_tx.send(e).await.is_err() {
                                    break;
                                }
                            }
                            Ok(None) => break,
                            Err(err) => {
                                let _ = event_tx.send(LiveEvent::Error(err.to_string())).await;
                                break;
                            }
                        }
                    }
                }
            }
        });

        std::thread::Builder::new()
            .name("buddy-live-mic-pump".into())
            .spawn(move || {
                while let Ok(chunk) = pcm_rx.recv() {
                    if mic_tx.blocking_send(chunk).is_err() {
                        break;
                    }
                }
            })
            .ok();

        self.last_live_speech_at = Instant::now();
        self.overlay.set_mic_level_source(Some(capture.mic_level_handle()));
        self.live_session = Some(LiveHandle {
            capture,
            event_rx,
            cmd_tx,
            worker,
        });
        self.overlay.set_live(true);
        self.set_state(OrchestratorState::LiveActive, "Live active (VI/EN)");
        self.push_live_frame().await;
        Ok(())
    }

    async fn stop_live(&mut self) {
        if let Some(mut live) = self.live_session.take() {
            self.overlay.set_mic_level_source(None);
            let _ = live.cmd_tx.send(LiveOutCmd::Close).await;
            drop(live.capture);
            // Allow graceful WS close frame before force-aborting.
            if tokio::time::timeout(Duration::from_millis(250), &mut live.worker)
                .await
                .is_err()
            {
                live.worker.abort();
            }
        }
        self.overlay.set_live(false);
    }

    async fn push_live_frame(&mut self) {
        let Ok(frame) = self.capture_screen() else {
            return;
        };
        if let Some(live) = &self.live_session {
            let _ = live.cmd_tx.try_send(LiveOutCmd::Frame(frame.jpeg));
        }
    }

    async fn poll_live_events(&mut self) {
        let mut events = Vec::new();
        if let Some(live) = self.live_session.as_mut() {
            while let Ok(ev) = live.event_rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                LiveEvent::AudioChunk { pcm16, sample_rate } => {
                    self.last_live_speech_at = Instant::now();
                    if let Some(live) = &self.live_session {
                        live.capture.on_ai_speaking();
                    }
                    if let Some(player) = &self.audio_player {
                        player.push_pcm16(&pcm16, sample_rate);
                    }
                }
                LiveEvent::Interrupted => {
                    if let Some(player) = &self.audio_player {
                        player.cut();
                    }
                    if let Some(live) = &self.live_session {
                        live.capture.trigger_barge_in();
                    }
                }
                LiveEvent::GenerationComplete | LiveEvent::TurnComplete => {
                    // Only lift echo suppression once AudioPlayer finishes draining (or immediately if silent).
                    let playing = self
                        .audio_player
                        .as_ref()
                        .map(|p| p.is_playing())
                        .unwrap_or(false);
                    if !playing
                        && let Some(live) = &self.live_session
                    {
                        live.capture.on_ai_done();
                    }
                }
                LiveEvent::InputTranscript(text) => {
                    self.last_live_speech_at = Instant::now();
                    let norm = crate::safety::normalize_vi_en(&text);
                    let trimmed = norm.trim_matches(|c: char| !c.is_alphanumeric() && !c.is_whitespace()).trim();
                    if matches!(trimmed, "dung" | "stop" | "thoi" | "huy" | "cancel") {
                        self.emergency_stop("spoken_live_stop").await;
                        return;
                    }
                    info!(transcript = %text, "live user transcript");
                }
                LiveEvent::OutputTranscript(text) => {
                    self.set_state(OrchestratorState::LiveActive, text);
                }
                LiveEvent::ToolCall(calls) => {
                    self.last_live_speech_at = Instant::now();
                    for call in calls {
                        let call_id = call.id.clone().unwrap_or_default();
                        if !call_id.is_empty() && self.answered_calls.contains(&call_id) {
                            continue;
                        }
                        let outcome = match parse_desktop_action(&call.name, &call.args) {
                            Ok(action) => {
                                self.authorize_and_execute(
                                    action,
                                    Origin::Model,
                                    TaintState::Tainted,
                                    Some(&call),
                                )
                                .await
                            }
                            Err(err) => Err(err),
                        };
                        if self.state == OrchestratorState::Stopped
                            || self.cancel_flag.load(Ordering::SeqCst)
                            || self.monitor.escape_kill_triggered()
                            || self.live_session.is_none()
                        {
                            if self.state != OrchestratorState::Stopped {
                                self.emergency_stop("cancelled_in_live_tool").await;
                            }
                            return;
                        }
                        if !call_id.is_empty() {
                            self.answered_calls.insert(call_id.clone());
                        }
                        let response = match &outcome {
                            Ok(msg) => json!({ "ok": true, "result": msg }),
                            Err(err) => json!({ "ok": false, "error": err.to_string() }),
                        };
                        let fresh_jpeg = self.capture_screen().ok().map(|f| f.jpeg);
                        if let Some(live) = &self.live_session {
                            if let Some(jpeg) = fresh_jpeg {
                                let _ = live
                                    .cmd_tx
                                    .send(LiveOutCmd::ToolResponseWithFrame {
                                        id: call_id,
                                        name: call.name,
                                        response,
                                        jpeg,
                                    })
                                    .await;
                            } else {
                                let _ = live
                                    .cmd_tx
                                    .send(LiveOutCmd::ToolResponse {
                                        id: call_id,
                                        name: call.name,
                                        response,
                                    })
                                    .await;
                            }
                        }
                    }
                }
                LiveEvent::Error(msg) => {
                    warn!(error = %msg, "Live session error");
                    self.stop_live().await;
                    self.set_state(OrchestratorState::Idle, format!("Live err: {msg}"));
                    return;
                }
                _ => {}
            }
        }
    }

    async fn speak_tts(&mut self, text: &str) {
        let Some(player) = self.audio_player.clone() else {
            return;
        };
        if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered() {
            return;
        }
        let http = self.http.clone();
        let synth = http.synthesize_speech(text, Some(FALLBACK_TTS_VOICE));
        tokio::pin!(synth);
        let res = loop {
            tokio::select! {
                r = &mut synth => break r,
                _ = tokio::time::sleep(Duration::from_millis(50)) => {
                    if self.cancel_flag.load(Ordering::SeqCst) || self.monitor.escape_kill_triggered() {
                        self.emergency_stop("cancelled_in_tts").await;
                        return;
                    }
                    let ui_cmds: Vec<UiCommand> = self.ui_rx.try_iter().collect();
                    for c in ui_cmds {
                        if matches!(c, UiCommand::StopAll) {
                            self.emergency_stop("ui_stop_in_tts").await;
                            while self.ui_rx.try_recv().is_ok() {}
                            return;
                        }
                        self.deferred_ui_cmds.push_back(c);
                    }
                }
            }
        };
        if self.cancel_flag.load(Ordering::SeqCst)
            || self.monitor.escape_kill_triggered()
            || self.state == OrchestratorState::Stopped
        {
            return;
        }
        match res {
            Ok(audio) => {
                player.push_pcm16(&audio.pcm16, audio.sample_rate);
            }
            Err(err) => {
                debug!(%err, "TTS synthesis failed; showing text only");
            }
        }
    }

    fn log_audit(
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

fn resolve_action_to_screen(
    action: &DesktopAction,
    rect: RectPx,
    cursor_pos: Option<(i32, i32)>,
) -> DesktopAction {
    let sentinel = crate::fast_path::CURSOR_COORD_SENTINEL;
    let scale = |nx: i32, ny: i32| -> (i32, i32) {
        let fallback = cursor_pos.unwrap_or((rect.x + rect.w / 2, rect.y + rect.h / 2));
        let px = if nx == sentinel {
            fallback.0
        } else {
            rect.x + (nx.clamp(0, 1000) as i64 * rect.w as i64 / 1000) as i32
        };
        let py = if ny == sentinel {
            fallback.1
        } else {
            rect.y + (ny.clamp(0, 1000) as i64 * rect.h as i64 / 1000) as i32
        };
        (px, py)
    };
    match action {
        DesktopAction::Click {
            x,
            y,
            button,
            target_name,
        } => {
            let (px, py) = scale(*x, *y);
            DesktopAction::Click {
                x: px,
                y: py,
                button: *button,
                target_name: target_name.clone(),
            }
        }
        DesktopAction::DoubleClick { x, y, target_name } => {
            let (px, py) = scale(*x, *y);
            DesktopAction::DoubleClick {
                x: px,
                y: py,
                target_name: target_name.clone(),
            }
        }
        DesktopAction::Move { x, y } => {
            let (px, py) = scale(*x, *y);
            DesktopAction::Move { x: px, y: py }
        }
        DesktopAction::Scroll { x, y, dx, dy } => {
            let (px, py) = match (x, y) {
                (Some(ix), Some(iy)) => {
                    let (a, b) = scale(*ix, *iy);
                    (Some(a), Some(b))
                }
                _ => (*x, *y),
            };
            DesktopAction::Scroll {
                x: px,
                y: py,
                dx: *dx,
                dy: *dy,
            }
        }
        _ => action.clone(),
    }
}

fn is_safe_edit_or_nav_keypress(keys: &[String]) -> bool {
    if keys.is_empty() || keys.len() > 3 {
        return false;
    }
    let norm: Vec<String> = keys
        .iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    if norm.len() == 1 {
        return matches!(
            norm[0].as_str(),
            "enter"
                | "return"
                | "tab"
                | "escape"
                | "esc"
                | "backspace"
                | "delete"
                | "up"
                | "down"
                | "left"
                | "right"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
                | "space"
                | "f5"
        );
    }
    let has = |k: &str| norm.iter().any(|x| x == k);
    let ctrl = has("ctrl") || has("control");
    let shift = has("shift");
    let alt = has("alt");
    let win = has("win");
    if win || has("f4") || has("w") || has("q") {
        return false;
    }
    if has("delete") {
        // Ctrl+Delete deletes the next word inside text boxes; keep plain/Shift+Delete gated.
        return ctrl && !shift && !alt && norm.len() == 2;
    }
    if ctrl && !alt && !shift && norm.len() == 2 {
        return norm.iter().any(|k| {
            matches!(
                k.as_str(),
                "a" | "c"
                    | "z"
                    | "y"
                    | "l"
                    | "f"
                    | "t"
                    | "r"
                    | "backspace"
                    | "delete"
                    | "home"
                    | "end"
                    | "tab"
                    | "="
                    | "+"
                    | "-"
                    | "0"
                    | "1"
                    | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
            )
        });
    }
    if ctrl && shift && !alt && norm.len() == 3 {
        return has("tab") || has("t");
    }
    if alt && !ctrl && !shift && norm.len() == 2 {
        return has("left") || has("right");
    }
    false
}

fn is_benign_consumer_app(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(
        stem,
        "chrome"
            | "msedge"
            | "edge"
            | "firefox"
            | "browser"
            | "coccoc"
            | "notepad"
            | "calc"
            | "calculator"
            | "paint"
            | "mspaint"
            | "spotify"
            | "vlc"
            | "explorer"
            | "file_explorer"
    )
}

fn should_skip_decider(action: &DesktopAction, active_app: &str) -> bool {
    match action {
        DesktopAction::Wait { .. }
        | DesktopAction::Screenshot
        | DesktopAction::Scroll { .. }
        | DesktopAction::Move { .. }
        | DesktopAction::Mark { .. }
        | DesktopAction::FocusWindow { .. }
        | DesktopAction::ReleaseKey { .. }
        | DesktopAction::ReleaseAll
        | DesktopAction::Stop => true,
        DesktopAction::OpenApp { name } => is_benign_consumer_app(name),
        DesktopAction::OpenUrl { url } => {
            crate::safety::validate_url(url).is_ok()
                && crate::safety::classify_risk(url) == RiskCategory::None
        }
        DesktopAction::Click { target_name, .. }
        | DesktopAction::DoubleClick { target_name, .. } => {
            target_name.as_deref().is_some_and(|n| {
                is_benign_clear_label(n)
                    || is_benign_ui_nav_label(n)
                    || is_benign_search_submit_label(n)
            }) && !is_file_manager(active_app)
                && !is_mail_client(active_app)
                && !is_messenger(active_app)
        }
        DesktopAction::Type { .. } => {
            !is_terminal_or_ide(active_app)
                && !is_messenger(active_app)
                && !is_mail_client(active_app)
        }
        DesktopAction::KeyPress { keys } => {
            !is_terminal_or_ide(active_app)
                && !is_messenger(active_app)
                && !is_mail_client(active_app)
                && !is_file_manager(active_app)
                && is_safe_edit_or_nav_keypress(keys)
        }
        DesktopAction::RunPsCmdlet { cmd } => !matches!(cmd, crate::types::PsCmdlet::GetClipboard),
        _ => false,
    }
}

fn append_pcm_capped(buf: &mut Vec<i16>, chunk: &[i16]) {
    if buf.len() >= PTT_MAX_BUFFER_SAMPLES {
        return;
    }
    let avail = PTT_MAX_BUFFER_SAMPLES - buf.len();
    buf.extend_from_slice(&chunk[..chunk.len().min(avail)]);
}

fn prune_old_plan_screenshots(contents: &mut [PlanContent], keep_latest: usize) {
    let mut kept = 0usize;
    for content in contents.iter_mut().rev() {
        if content.role != "user" {
            continue;
        }
        let has_image = content.parts.iter().any(|p| {
            matches!(
                p,
                PlanPart::InlineData { mime_type, .. } if mime_type.starts_with("image/")
            )
        });
        if !has_image {
            continue;
        }
        kept += 1;
        if kept > keep_latest {
            content.parts.retain(|p| {
                !matches!(
                    p,
                    PlanPart::InlineData { mime_type, .. } if mime_type.starts_with("image/")
                )
            });
        }
    }
}

fn spawn_ptt_pump_thread(
    name: &str,
    pcm_rx: mpsc::Receiver<Vec<i16>>,
    pcm_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    stop_flag: &Arc<AtomicBool>,
) {
    let stop_pump = Arc::clone(stop_flag);
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while !stop_pump.load(Ordering::SeqCst) {
                match pcm_rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(chunk) => {
                        if pcm_tx.blocking_send(chunk).is_err() {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();
}

fn spawn_ptt_transcribe_task(
    live_client: LiveClient,
    http: AiHttpClient,
    model: String,
    mut async_pcm_rx: tokio::sync::mpsc::Receiver<Vec<i16>>,
    result_tx: tokio::sync::oneshot::Sender<Result<String>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let use_live_ws = model.to_ascii_lowercase().contains("live");
        let mut recorded_pcm: Vec<i16> = Vec::with_capacity(16_000 * 5);
        let mut spoke = false;
        let mut chunks_sent: usize = 0;

        if !use_live_ws {
            while let Some(chunk) = async_pcm_rx.recv().await {
                if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                    spoke = true;
                }
                chunks_sent += 1;
                append_pcm_capped(&mut recorded_pcm, &chunk);
            }
            if !should_transcribe_ptt(chunks_sent, spoke) || recorded_pcm.is_empty() {
                let _ = result_tx.send(Ok(String::new()));
                return;
            }
            let res = http
                .transcribe_audio(Some(&model), &recorded_pcm, 16_000)
                .await;
            let _ = result_tx.send(res);
            return;
        }

        let cfg = LiveConfig::transcribe(model);
        let mut session = None;
        let mut rx_closed = false;
        let mut ws_failed = false;

        // Drain audio chunks while WS handshake runs so buffered tail audio never stalls
        // WASAPI capture and short utterances released before handshake go straight to HTTP.
        {
            let connect_fut = live_client.connect(cfg);
            tokio::pin!(connect_fut);
            let connect_deadline = tokio::time::sleep(PTT_WS_CONNECT_TIMEOUT);
            tokio::pin!(connect_deadline);

            loop {
                tokio::select! {
                    res = &mut connect_fut => {
                        match res {
                            Ok(s) => session = Some(s),
                            Err(err) => {
                                warn!(%err, "PTT live WS connect failed; buffering for HTTP transcribe fallback");
                                ws_failed = true;
                            }
                        }
                        break;
                    }
                    _ = &mut connect_deadline => {
                        warn!("PTT live WS connect timed out; switching to HTTP transcribe fallback");
                        ws_failed = true;
                        break;
                    }
                    maybe_chunk = async_pcm_rx.recv() => {
                        match maybe_chunk {
                            Some(chunk) => {
                                if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                                    spoke = true;
                                }
                                chunks_sent += 1;
                                append_pcm_capped(&mut recorded_pcm, &chunk);
                            }
                            None => {
                                rx_closed = true;
                                ws_failed = true;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if let Some(sess) = session.as_ref()
            && !recorded_pcm.is_empty()
        {
            for slice in recorded_pcm.chunks(512) {
                if let Err(err) = sess.send_audio_pcm16(slice, 16_000).await {
                    warn!(%err, "PTT live buffered flush failed; switching to HTTP fallback");
                    ws_failed = true;
                    if let Some(s) = session.take() {
                        let _ = s.close().await;
                    }
                    break;
                }
            }
        }

        let mut final_transcript = String::new();
        let mut interim_transcript = String::new();
        let mut stream_end_deadline: Option<Instant> = None;

        loop {
            if session.is_none() {
                if !rx_closed {
                    // Drain remaining mic audio while key is held so HTTP fallback gets the full phrase.
                    while let Some(chunk) = async_pcm_rx.recv().await {
                        if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                            spoke = true;
                        }
                        chunks_sent += 1;
                        append_pcm_capped(&mut recorded_pcm, &chunk);
                    }
                }
                break;
            }

            let sess = session.as_ref().expect("checked Some above");
            tokio::select! {
                maybe_chunk = async_pcm_rx.recv(), if !rx_closed => {
                    match maybe_chunk {
                        Some(chunk) => {
                            if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                                spoke = true;
                            }
                            chunks_sent += 1;
                            append_pcm_capped(&mut recorded_pcm, &chunk);
                            if let Err(err) = sess.send_audio_pcm16(&chunk, 16_000).await {
                                warn!(%err, "PTT live send_audio_pcm16 failed; switching to HTTP fallback");
                                ws_failed = true;
                                if let Some(s) = session.take() {
                                    let _ = s.close().await;
                                }
                            }
                        }
                        None => {
                            rx_closed = true;
                            if !should_transcribe_ptt(chunks_sent, spoke) {
                                break;
                            }
                            // Trailing silence helps live VAD commit final syllables quickly.
                            let _ = sess
                                .send_audio_pcm16(&vec![0i16; PTT_TAIL_SILENCE_SAMPLES], 16_000)
                                .await;
                            if let Err(err) = sess.send_audio_stream_end().await {
                                warn!(%err, "PTT live send_audio_stream_end failed; switching to HTTP fallback");
                                ws_failed = true;
                                if let Some(s) = session.take() {
                                    let _ = s.close().await;
                                }
                            } else {
                                stream_end_deadline = Some(Instant::now() + PTT_STREAM_END_TIMEOUT);
                            }
                        }
                    }
                }
                ev = sess.next_event() => {
                    match ev {
                        Ok(Some(LiveEvent::InterimInputTranscript(t))) => {
                            interim_transcript = t;
                        }
                        Ok(Some(LiveEvent::InputTranscript(t))) => {
                            final_transcript = t;
                        }
                        Ok(Some(LiveEvent::GenerationComplete | LiveEvent::TurnComplete)) => {
                            break;
                        }
                        Ok(Some(LiveEvent::Error(e))) => {
                            warn!(err = %e, "PTT live event error; switching to HTTP fallback");
                            ws_failed = true;
                            if let Some(s) = session.take() {
                                let _ = s.close().await;
                            }
                            if rx_closed {
                                break;
                            }
                        }
                        Ok(None) => {
                            let _ = session.take();
                            break;
                        }
                        Err(err) => {
                            warn!(%err, "PTT live recv error; switching to HTTP fallback");
                            ws_failed = true;
                            if let Some(s) = session.take() {
                                let _ = s.close().await;
                            }
                            if rx_closed {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                _ = async {
                    if let Some(deadline) = stream_end_deadline {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if stream_end_deadline.is_some() => {
                    let has_transcript = !final_transcript.trim().is_empty()
                        || !interim_transcript.trim().is_empty();
                    debug!(
                        chunks_sent,
                        spoke,
                        has_transcript,
                        "PTT stream_end wait timed out"
                    );
                    if !has_transcript {
                        ws_failed = true;
                    }
                    break;
                }
            }
        }

        if let Some(s) = session {
            let _ = s.close().await;
        }

        let transcript = pick_ptt_transcript(final_transcript, interim_transcript);
        if !transcript.trim().is_empty() {
            let _ = result_tx.send(Ok(transcript));
            return;
        }

        if should_transcribe_ptt(chunks_sent, spoke) && !recorded_pcm.is_empty() {
            debug!(
                chunks_sent,
                spoke,
                ws_failed,
                samples = recorded_pcm.len(),
                "PTT falling back to HTTP transcribe_audio"
            );
            let res = http
                .transcribe_audio(Some("gemini-transcribe-1"), &recorded_pcm, 16_000)
                .await;
            let _ = result_tx.send(res);
            return;
        }

        let _ = result_tx.send(Ok(String::new()));
    })
}

fn action_target_label(action: &DesktopAction) -> Option<String> {
    match action {
        DesktopAction::Click {
            target_name: Some(name),
            ..
        }
        | DesktopAction::DoubleClick {
            target_name: Some(name),
            ..
        } if !name.trim().is_empty() => Some(name.clone()),
        DesktopAction::OpenApp { name } => Some(name.clone()),
        DesktopAction::OpenUrl { url } => Some(url.clone()),
        DesktopAction::FocusWindow { title_or_app } => Some(title_or_app.clone()),
        DesktopAction::KeyPress { keys } => Some(keys.join("+")),
        _ => None,
    }
}

fn action_text_summary(action: &DesktopAction) -> Option<String> {
    match action {
        DesktopAction::Type { text } => Some(text.clone()),
        DesktopAction::OpenApp { name } => Some(format!("open app {name}")),
        DesktopAction::OpenUrl { url } => Some(format!("open url {url}")),
        DesktopAction::FocusWindow { title_or_app } => Some(format!("focus {title_or_app}")),
        DesktopAction::KeyPress { keys } => Some(format!("press {}", keys.join("+"))),
        DesktopAction::Click {
            target_name: Some(name),
            ..
        }
        | DesktopAction::DoubleClick {
            target_name: Some(name),
            ..
        } => Some(format!("click {name}")),
        DesktopAction::RunPsCmdlet { cmd } => serde_json::to_string(cmd).ok(),
        _ => None,
    }
}

fn effective_speaker_is_fxsound(preferred: Option<&str>, speakers: &[AudioDeviceInfo]) -> bool {
    if let Some(name) = preferred.filter(|s| !s.trim().is_empty()) {
        return crate::win::audio::is_fxsound_name(name);
    }
    speakers.iter().any(|d| d.is_default && d.is_fxsound)
}

fn focus_hwnd_checked(hwnd: isize) -> Result<()> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let h = HWND(hwnd as *mut _);
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if !SetForegroundWindow(h).as_bool() {
            return Err(BuddyError::Input(format!(
                "SetForegroundWindow rejected hwnd {hwnd:#x}"
            )));
        }
    }
    Ok(())
}

fn map_normalized_rect(x: i32, y: i32, w: i32, h: i32) -> RectPx {
    let Some(rect) = display_rects().into_iter().next() else {
        return RectPx { x, y, w, h };
    };
    let sx = rect.x + (x.clamp(0, 1000) as i64 * rect.w as i64 / 1000) as i32;
    let sy = rect.y + (y.clamp(0, 1000) as i64 * rect.h as i64 / 1000) as i32;
    let sw = (w.max(0) as i64 * rect.w as i64 / 1000) as i32;
    let sh = (h.max(0) as i64 * rect.h as i64 / 1000) as i32;
    RectPx {
        x: sx,
        y: sy,
        w: sw,
        h: sh,
    }
}

fn action_target_rect_in_frame(action: &DesktopAction, frame: &ScreenFrame) -> Option<RectPx> {
    let screen_rect = action_target_rect(action)?;
    if frame.region.w <= 0 || frame.region.h <= 0 {
        return Some(screen_rect);
    }
    let rx = ((screen_rect.x - frame.region.x) as i64 * frame.width as i64 / frame.region.w as i64)
        as i32;
    let ry = ((screen_rect.y - frame.region.y) as i64 * frame.height as i64 / frame.region.h as i64)
        as i32;
    let rw = (screen_rect.w as i64 * frame.width as i64 / frame.region.w as i64).max(1) as i32;
    let rh = (screen_rect.h as i64 * frame.height as i64 / frame.region.h as i64).max(1) as i32;
    Some(RectPx {
        x: rx.clamp(0, frame.width as i32 - 1),
        y: ry.clamp(0, frame.height as i32 - 1),
        w: rw,
        h: rh,
    })
}

fn build_preview_crop(
    frame: Option<&ScreenFrame>,
    action: &DesktopAction,
) -> (Option<crate::types::Bgra>, Option<RectPx>) {
    let Some(f) = frame else {
        return (None, None);
    };
    let Some(bgra) = &f.bgra else {
        return (None, None);
    };
    let Some(target) = action_target_rect_in_frame(action, f) else {
        return (None, None);
    };
    let pad = 64;
    let crop_rect = RectPx {
        x: (target.x - pad).max(0),
        y: (target.y - pad).max(0),
        w: target.w + pad * 2,
        h: target.h + pad * 2,
    };
    let crop = crop_bgra(bgra, crop_rect);
    let marker = crop.as_ref().map(|_| RectPx {
        x: target.x - crop_rect.x,
        y: target.y - crop_rect.y,
        w: target.w,
        h: target.h,
    });
    (crop, marker)
}

fn action_target_rect(action: &DesktopAction) -> Option<RectPx> {
    let sentinel = crate::fast_path::CURSOR_COORD_SENTINEL;
    match action {
        DesktopAction::Click { x, y, .. } | DesktopAction::DoubleClick { x, y, .. } => {
            if *x == sentinel || *y == sentinel {
                return None;
            }
            Some(RectPx {
                x: x.saturating_sub(16),
                y: y.saturating_sub(16),
                w: 32,
                h: 32,
            })
        }
        DesktopAction::Mark { x, y, w, h, .. } => Some(RectPx {
            x: *x,
            y: *y,
            w: *w,
            h: *h,
        }),
        _ => None,
    }
}

fn should_transcribe_ptt(chunks_sent: usize, spoke: bool) -> bool {
    chunks_sent > 0 && (spoke || chunks_sent >= 12)
}

fn pick_ptt_transcript(final_transcript: String, interim_transcript: String) -> String {
    if !final_transcript.trim().is_empty() {
        final_transcript
    } else {
        interim_transcript
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answered_call_ring_deduplicates_and_evicts_oldest() {
        let mut ring = AnsweredCallRing::default();
        for i in 0..ANSWERED_CALLS_CAP {
            ring.insert(format!("id-{i}"));
        }
        assert!(ring.contains("id-0"));
        assert!(ring.contains("id-63"));
        ring.insert("id-64");
        assert!(!ring.contains("id-0"));
        assert!(ring.contains("id-64"));
    }

    #[test]
    fn stt_transcribe_gate_and_transcript_preference() {
        assert!(!should_transcribe_ptt(0, false));
        assert!(!should_transcribe_ptt(0, true));
        assert!(!should_transcribe_ptt(6, false));
        assert!(should_transcribe_ptt(6, true));
        assert!(should_transcribe_ptt(12, false));
        assert!(should_transcribe_ptt(12, true));

        assert_eq!(
            pick_ptt_transcript("Mở Notepad".to_string(), "Mở".to_string()),
            "Mở Notepad"
        );
        assert_eq!(
            pick_ptt_transcript("   ".to_string(), "Mở".to_string()),
            "Mở"
        );
    }

    #[test]
    fn prune_old_plan_screenshots_keeps_only_latest_two() {
        let mut contents = vec![
            PlanContent::user(vec![
                PlanPart::text("goal"),
                PlanPart::image_jpeg(&[1, 2, 3]),
            ]),
            PlanContent::model(vec![]),
            PlanContent::user(vec![PlanPart::image_jpeg(&[4, 5, 6])]),
            PlanContent::model(vec![]),
            PlanContent::user(vec![PlanPart::image_jpeg(&[7, 8, 9])]),
        ];
        prune_old_plan_screenshots(&mut contents, 2);
        let images_left: Vec<bool> = contents
            .iter()
            .filter(|c| c.role == "user")
            .map(|c| {
                c.parts.iter().any(|p| {
                    matches!(
                        p,
                        PlanPart::InlineData { mime_type, .. } if mime_type.starts_with("image/")
                    )
                })
            })
            .collect();
        assert_eq!(images_left, vec![false, true, true]);
    }

    #[test]
    fn should_skip_decider_covers_routine_browser_actions_only() {
        let clear = DesktopAction::Click {
            x: 10,
            y: 10,
            button: crate::types::MouseButton::Left,
            target_name: Some("Xóa".to_string()),
        };
        assert!(should_skip_decider(&clear, "chrome.exe"));
        assert!(!should_skip_decider(&clear, "explorer.exe"));
        let clear_search = DesktopAction::Click {
            x: 10,
            y: 10,
            button: crate::types::MouseButton::Left,
            target_name: Some("Xóa chữ tìm kiếm".to_string()),
        };
        assert!(should_skip_decider(&clear_search, "msedge.exe"));
        let nav_search = DesktopAction::Click {
            x: 10,
            y: 10,
            button: crate::types::MouseButton::Left,
            target_name: Some("Tìm kiếm".to_string()),
        };
        assert!(should_skip_decider(&nav_search, "chrome.exe"));
        let typed = DesktopAction::Type {
            text: "blackpink".to_string(),
        };
        assert!(should_skip_decider(&typed, "chrome.exe"));
        assert!(!should_skip_decider(&typed, "powershell.exe"));
        assert!(!should_skip_decider(&typed, "discord.exe"));
        let ctrl_a = DesktopAction::KeyPress {
            keys: vec!["ctrl".to_string(), "a".to_string()],
        };
        assert!(should_skip_decider(&ctrl_a, "chrome.exe"));
        assert!(!should_skip_decider(&ctrl_a, "powershell.exe"));
        let ctrl_bs = DesktopAction::KeyPress {
            keys: vec!["ctrl".to_string(), "backspace".to_string()],
        };
        assert!(should_skip_decider(&ctrl_bs, "chrome.exe"));
        let shift_del = DesktopAction::KeyPress {
            keys: vec!["shift".to_string(), "delete".to_string()],
        };
        assert!(!should_skip_decider(&shift_del, "chrome.exe"));
        let benign_app = DesktopAction::OpenApp {
            name: "notepad".to_string(),
        };
        assert!(should_skip_decider(&benign_app, "explorer.exe"));
        let shell_app = DesktopAction::OpenApp {
            name: "powershell".to_string(),
        };
        assert!(!should_skip_decider(&shell_app, "explorer.exe"));
        let open_url = DesktopAction::OpenUrl {
            url: "https://youtube.com".to_string(),
        };
        assert!(should_skip_decider(&open_url, "chrome.exe"));
        let risky_url = DesktopAction::OpenUrl {
            url: "https://account.bank.com/delete-account".to_string(),
        };
        assert!(!should_skip_decider(&risky_url, "chrome.exe"));
        let ctrl_del = DesktopAction::KeyPress {
            keys: vec!["ctrl".to_string(), "delete".to_string()],
        };
        assert!(should_skip_decider(&ctrl_del, "chrome.exe"));
        assert!(!should_skip_decider(&ctrl_del, "explorer.exe"));
        let submit_search = DesktopAction::Click {
            x: 10,
            y: 10,
            button: crate::types::MouseButton::Left,
            target_name: Some("Gửi tìm kiếm".to_string()),
        };
        assert!(should_skip_decider(&submit_search, "chrome.exe"));
        assert!(!should_skip_decider(&submit_search, "outlook.exe"));
    }

    #[test]
    fn resolve_action_to_screen_handles_sentinel_and_scaling() {
        let rect = RectPx {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let bare_click = DesktopAction::Click {
            x: crate::fast_path::CURSOR_COORD_SENTINEL,
            y: crate::fast_path::CURSOR_COORD_SENTINEL,
            button: crate::types::MouseButton::Left,
            target_name: None,
        };
        assert!(action_target_rect(&bare_click).is_none());

        let mapped_cursor = resolve_action_to_screen(&bare_click, rect, Some((840, 420)));
        assert_eq!(
            mapped_cursor,
            DesktopAction::Click {
                x: 840,
                y: 420,
                button: crate::types::MouseButton::Left,
                target_name: None,
            }
        );

        let mapped_center = resolve_action_to_screen(&bare_click, rect, None);
        assert_eq!(
            mapped_center,
            DesktopAction::Click {
                x: 960,
                y: 540,
                button: crate::types::MouseButton::Left,
                target_name: None,
            }
        );

        let norm_click = DesktopAction::Click {
            x: 500,
            y: 250,
            button: crate::types::MouseButton::Left,
            target_name: Some("Search".to_string()),
        };
        assert_eq!(
            resolve_action_to_screen(&norm_click, rect, Some((10, 10))),
            DesktopAction::Click {
                x: 960,
                y: 270,
                button: crate::types::MouseButton::Left,
                target_name: Some("Search".to_string()),
            }
        );
    }
}
