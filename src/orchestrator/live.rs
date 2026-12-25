use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::json;
use tracing::{info, warn};

use crate::ai::live::{LiveConfig, LiveEvent};
use crate::ai::{desktop_tool_declarations, parse_desktop_action, system_prompt_bilingual};
use crate::fast_path::FastCommand;
use crate::types::{DesktopAction, OrchestratorState, Origin, Result, ReviewDecision, TaintState};
use crate::win::audio::AudioCapture;

use super::{LiveHandle, LiveOutCmd, Orchestrator};

impl Orchestrator {
    pub(super) fn pump_live_during_modal(&mut self, spoken_allowed: bool) {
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


    pub(super) async fn toggle_live(&mut self) {
        if self.live_session.is_some() {
            self.stop_live().await;
            self.set_state(OrchestratorState::Idle, "Đã tắt Live");
            return;
        }
        if let Err(err) = self.start_live().await {
            warn!(%err, "failed to start Live mode");
            self.set_state(OrchestratorState::Idle, format!("Lỗi Live: {err}"));
        }
    }

    pub(super) async fn start_live(&mut self) -> Result<()> {
        self.abort_ptt();
        self.set_state(OrchestratorState::LiveActive, "Đang kết nối Live...");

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
        self.set_state(OrchestratorState::LiveActive, "Đang Live (VI/EN)");
        self.push_live_frame().await;
        Ok(())
    }

    pub(super) async fn stop_live(&mut self) {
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

    pub(super) async fn push_live_frame(&mut self) {
        let Ok(frame) = self.capture_screen() else {
            return;
        };
        if let Some(live) = &self.live_session {
            let _ = live.cmd_tx.try_send(LiveOutCmd::Frame(frame.jpeg));
        }
    }

    pub(super) async fn poll_live_events(&mut self) {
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
                    self.set_state(OrchestratorState::Idle, format!("Lỗi Live: {msg}"));
                    return;
                }
                _ => {}
            }
        }
    }

}
