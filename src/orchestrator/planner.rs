use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use tracing::{debug, info, warn};

use crate::ai::http::{PlanContent, PlanPart, PlanRequest};
use crate::ai::{desktop_tool_declarations, parse_desktop_action, system_prompt_bilingual};
use crate::config::save_config;
use crate::fast_path::{FastCommand, parse as parse_fast_path};
use crate::types::{
    ControlMode, DesktopAction, OrchestratorState, Origin, ReviewDecision, TaintState,
};
use crate::win::overlay::UiCommand;

use super::helpers::prune_old_plan_screenshots;
use super::{FALLBACK_TTS_VOICE, MAX_PLAN_SCREENSHOTS, MAX_PLAN_STEPS, Orchestrator};

impl Orchestrator {
    pub(super) async fn handle_user_utterance(&mut self, text: String, origin: Origin) {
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
                            Err(err) => {
                                self.set_state(OrchestratorState::Idle, format!("Lỗi: {err}"))
                            }
                        }
                    }
                    return;
                }
                FastCommand::SwitchMode(mode) => {
                    self.config.control_mode = mode;
                    self.overlay.set_mode(mode);
                    let _ = save_config(&self.config);
                    let mode_vi = match mode {
                        ControlMode::Smart => "Thông minh",
                        ControlMode::Drive => "Tự lái",
                        ControlMode::Guide => "Hướng dẫn",
                    };
                    self.set_state(OrchestratorState::Idle, format!("Chế độ: {mode_vi}"));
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
                    self.set_state(OrchestratorState::Idle, "Tiếp tục");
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
                        "Thử: mở notepad | cuộn xuống | chụp màn hình | Ctrl+Space",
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

    pub(super) async fn run_plan_loop(&mut self, goal: &str, origin: Origin) {
        self.cancel_flag.store(false, Ordering::SeqCst);
        self.set_state(OrchestratorState::Planning, "Đang suy nghĩ...");

        let frame = match self.capture_screen() {
            Ok(f) => f,
            Err(err) => {
                self.set_state(
                    OrchestratorState::Idle,
                    format!("Lỗi chụp màn hình: {err}"),
                );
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
                                    self.set_state(
                                        OrchestratorState::Idle,
                                        format!("Lỗi AI: {err}"),
                                    );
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
            self.set_state(OrchestratorState::Idle, "Xong");
        }
    }


    pub(super) async fn speak_tts(&mut self, text: &str) {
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

}
