use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::Value;
use tracing::debug;

use crate::ai::http::{
    DecisionAnswer, DecisionInput, DecisionQuestion, DecisionRequest, ToolCallRequest,
};
use crate::fast_path::FastCommand;
use crate::safety::{
    DEFAULT_REVIEW_TIMEOUT_MS, SafetyGate, classify_risk, escape_visible, is_file_manager,
    is_mail_client, is_messenger, run_ps_cmdlet,
};
use crate::types::{
    AxNode, BuddyError, DesktopAction, OrchestratorState, Origin, RectPx, Result, ReviewDecision,
    ReviewRequest, RiskCategory, TaintState, Verdict, VoiceMode,
};
use crate::win::com::display_rects;
use crate::win::consent::show_consent_modal_with_external;
use crate::win::frame::patch_matches;
use crate::win::hooks::HotkeyEvent;
use crate::win::input::{current_cursor_pos, execute_action, open_known_app, open_safe_url};
use crate::win::overlay::UiCommand;
use crate::win::privacy::is_protected_app;
use crate::win::uia::{LOOKUP_TIME_CAP_MS, resolve_target};
use crate::win::winlist::{find_window_by_title_or_app, foreground_window};

use super::helpers::{
    action_target_label, action_target_rect_in_frame, action_text_summary, build_preview_crop,
    focus_hwnd_checked, map_normalized_rect, resolve_action_to_screen,
};
use super::risk_filter::should_skip_decider;
use super::{Orchestrator, PATCH_L1_THRESHOLD, POST_ALLOW_SETTLE_MS};

impl Orchestrator {
    pub(super) async fn authorize_and_execute(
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
    pub(super) async fn execute_verified(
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

    pub(super) fn map_action_to_screen(&self, action: &DesktopAction) -> DesktopAction {
        let Some(rect) = display_rects().into_iter().next() else {
            return action.clone();
        };
        resolve_action_to_screen(action, rect, current_cursor_pos())
    }

    pub(super) async fn query_decider_risk(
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

}
