use crate::types::{
    DesktopAction, Origin, RiskCategory, SafetyPreset, TaintState, Verdict,
};

use super::chords::HeldTracker;
use super::keywords::max_risk;
use super::rules::{is_password_manager_exe, is_safe_http_url, is_safe_tainted_ps_cmdlet};

/// Evaluates desktop actions against hard-denies, password blackout, taint propagation,
/// held-modifier chords, bilingual risk keywords, and the active `SafetyPreset`.
pub struct SafetyGate;

impl SafetyGate {
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate(
        action: &DesktopAction,
        origin: Origin,
        taint: TaintState,
        preset: SafetyPreset,
        active_app: &str,
        front_is_password_mgr: bool,
        held: &HeldTracker,
        decider_risk_opt: Option<RiskCategory>,
    ) -> Verdict {
        // Emergency stop and key release are always permitted so modifiers never stay stuck.
        if matches!(
            action,
            DesktopAction::Stop
                | DesktopAction::ReleaseAll
                | DesktopAction::ReleaseKey { .. }
                | DesktopAction::Wait { .. }
        ) {
            return Verdict::Allow;
        }

        let protected = front_is_password_mgr || is_password_manager_exe(active_app);
        if protected
            && !matches!(
                action,
                DesktopAction::OpenApp { .. }
                    | DesktopAction::OpenUrl { .. }
                    | DesktopAction::FocusWindow { .. }
            )
        {
            return Verdict::Deny {
                category: RiskCategory::ProtectedApp,
                reason: format!("protected app or password manager active: {active_app}"),
            };
        }

        if origin == Origin::ExternalTool {
            return Verdict::Deny {
                category: RiskCategory::ExternalTainted,
                reason: "external tool content has no execution authority".to_string(),
            };
        }

        let (local_risk, mut reason, permanent_delete) =
            Self::classify_action(action, active_app, held);

        // Hard blocks cannot be overridden by presets or decider.
        if matches!(
            local_risk,
            RiskCategory::HardDeny | RiskCategory::ProtectedApp | RiskCategory::ShellDestructive
        ) {
            return Verdict::Deny {
                category: local_risk,
                reason,
            };
        }

        // Decider may only escalate risk, never downgrade locally derived OS facts.
        let mut risk = local_risk;
        if let Some(decider_risk) = decider_risk_opt {
            let escalated = max_risk(local_risk, decider_risk);
            if escalated != local_risk {
                risk = escalated;
                if reason.is_empty() {
                    reason = format!("decision model escalated risk to {risk:?}");
                }
            }
        }

        if matches!(
            risk,
            RiskCategory::HardDeny | RiskCategory::ProtectedApp | RiskCategory::ShellDestructive
        ) {
            return Verdict::Deny { category: risk, reason };
        }

        // In Personal/Free presets, allow validated http(s) URLs and safe non-data-exfil
        // PowerShell cmdlets (e.g. GetDate, GetProcess, GetVolume) without prompting, while
        // still guarding Careful preset, file/clipboard/network PowerShell, terminals, and chats.
        let tainted = taint == TaintState::Tainted;
        if tainted && Self::taint_requires_review(action, active_app, risk) {
            let safe_tainted_nav = matches!(action, DesktopAction::OpenUrl { url } if risk == RiskCategory::None && preset != SafetyPreset::Careful && is_safe_http_url(url));
            let safe_tainted_ps = matches!(
                action,
                DesktopAction::RunPsCmdlet { cmd }
                    if risk == RiskCategory::None
                        && preset != SafetyPreset::Careful
                        && is_safe_tainted_ps_cmdlet(cmd)
            );
            if !safe_tainted_nav && !safe_tainted_ps {
                if preset == SafetyPreset::Free && risk == RiskCategory::Money {
                    return Verdict::Deny {
                        category: RiskCategory::Money,
                        reason: "money actions are blocked in Free preset".to_string(),
                    };
                }
                if preset == SafetyPreset::Free && permanent_delete {
                    return Verdict::Deny {
                        category: RiskCategory::Delete,
                        reason: "permanent deletion is blocked in Free preset".to_string(),
                    };
                }
                let cat = if risk == RiskCategory::None {
                    RiskCategory::ExternalTainted
                } else {
                    risk
                };
                let msg = if reason.is_empty() {
                    "tainted context cannot auto-run this action".to_string()
                } else {
                    format!("{reason} (tainted context)")
                };
                return Verdict::Ask {
                    category: cat,
                    reason: msg,
                    spoken_allowed: false,
                };
            }
        }

        match risk {
            RiskCategory::Money => {
                if preset == SafetyPreset::Free {
                    Verdict::Deny {
                        category: RiskCategory::Money,
                        reason: if reason.is_empty() {
                            "money/payment actions are blocked in Free preset".to_string()
                        } else {
                            reason
                        },
                    }
                } else {
                    Verdict::Ask {
                        category: RiskCategory::Money,
                        reason,
                        spoken_allowed: false,
                    }
                }
            }
            RiskCategory::Delete => {
                if preset == SafetyPreset::Free && permanent_delete {
                    Verdict::Deny {
                        category: RiskCategory::Delete,
                        reason,
                    }
                } else {
                    Verdict::Ask {
                        category: RiskCategory::Delete,
                        reason,
                        spoken_allowed: false,
                    }
                }
            }
            RiskCategory::Credentials | RiskCategory::InstallOrSystem => Verdict::Ask {
                category: risk,
                reason,
                spoken_allowed: false,
            },
            RiskCategory::SendMessage | RiskCategory::CloseWindow => Verdict::Ask {
                category: risk,
                reason,
                spoken_allowed: !tainted,
            },
            RiskCategory::ExternalTainted => Verdict::Ask {
                category: RiskCategory::ExternalTainted,
                reason,
                spoken_allowed: false,
            },
            RiskCategory::None => Self::evaluate_benign_by_preset(action, origin, preset, held),
            RiskCategory::HardDeny | RiskCategory::ProtectedApp | RiskCategory::ShellDestructive => {
                Verdict::Deny { category: risk, reason }
            }
        }
    }

}
