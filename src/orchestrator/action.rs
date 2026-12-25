use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::ai::http::ToolCallRequest;
use crate::fast_path::FastCommand;
use crate::safety::{
    DEFAULT_REVIEW_TIMEOUT_MS, SafetyGate, classify_risk, escape_visible, is_file_manager,
    is_mail_client, is_messenger,
};
use crate::types::{
    BuddyError, DesktopAction, OrchestratorState, Origin, Result, ReviewDecision, ReviewRequest,
    RiskCategory, TaintState, Verdict, VoiceMode,
};
use crate::win::consent::show_consent_modal_with_external;
use crate::win::frame::patch_matches;
use crate::win::hooks::HotkeyEvent;
use crate::win::overlay::UiCommand;
use crate::win::privacy::is_protected_app;
use crate::win::winlist::foreground_window;

use super::helpers::{
    action_target_label, action_target_rect_in_frame, action_text_summary, build_preview_crop,
    focus_hwnd_checked,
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
                let review_status = format!("Duyệt: {}", review_category_vi(category));
                self.set_state(OrchestratorState::Reviewing, review_status.clone());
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
                                            review_status.clone(),
                                        );
                                    }
                                    Ok(_) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                                        self.set_state(
                                            OrchestratorState::Reviewing,
                                            review_status.clone(),
                                        );
                                    }
                                    Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                                        if Instant::now() >= pending.deadline {
                                            pending.forward_task.abort();
                                            self.set_state(
                                                OrchestratorState::Reviewing,
                                                review_status.clone(),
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
}

fn review_category_vi(category: RiskCategory) -> &'static str {
    match category {
        RiskCategory::Money => "Thanh toán",
        RiskCategory::Delete => "Xóa dữ liệu",
        RiskCategory::SendMessage => "Gửi nội dung",
        RiskCategory::InstallOrSystem => "Hệ thống",
        RiskCategory::Credentials => "Mật khẩu",
        RiskCategory::CloseWindow => "Đóng cửa sổ",
        RiskCategory::ShellDestructive => "Lệnh bị chặn",
        RiskCategory::ExternalTainted => "Nội dung ngoài",
        RiskCategory::ProtectedApp => "App bảo vệ",
        RiskCategory::HardDeny => "Không an toàn",
        RiskCategory::None => "Xác nhận",
    }
}
