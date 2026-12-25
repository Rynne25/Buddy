use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::Value;
use tracing::debug;

use crate::ai::http::{
    DecisionAnswer, DecisionInput, DecisionQuestion, DecisionRequest, ToolCallRequest,
};
use crate::safety::run_ps_cmdlet;
use crate::types::{
    AxNode, BuddyError, DesktopAction, OrchestratorState, Origin, RectPx, Result, RiskCategory,
    TaintState, Verdict,
};
use crate::win::com::display_rects;
use crate::win::input::{current_cursor_pos, execute_action, open_known_app, open_safe_url};
use crate::win::uia::{LOOKUP_TIME_CAP_MS, resolve_target};
use crate::win::winlist::find_window_by_title_or_app;

use super::helpers::{focus_hwnd_checked, map_normalized_rect, resolve_action_to_screen};
use super::Orchestrator;

impl Orchestrator {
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
