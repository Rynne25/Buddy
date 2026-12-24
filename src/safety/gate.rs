use crate::types::{
    DesktopAction, Origin, RiskCategory, SafetyPreset, TaintState, Verdict,
};

use super::keywords::{
    classify_risk, is_benign_clear_label, is_benign_search_submit_label, is_benign_ui_nav_label,
    max_risk,
};
use super::rules::{
    HeldTracker, SENSITIVE_LAUNCH_EXES, classify_chord, contains_line_break, is_file_manager,
    is_mail_client, is_messenger, is_password_manager_exe, is_safe_http_url, is_safe_nav_chord,
    is_safe_tainted_ps_cmdlet, is_terminal_or_ide, normalize_exe_stem,
};
use super::shell::{is_registry_write, is_shell_hard_deny, validate_ps_cmdlet, validate_url};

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

    fn classify_action(
        action: &DesktopAction,
        active_app: &str,
        held: &HeldTracker,
    ) -> (RiskCategory, String, bool) {
        match action {
            DesktopAction::OpenUrl { url } => match validate_url(url) {
                Ok(_) => (RiskCategory::None, String::new(), false),
                Err(e) => (RiskCategory::HardDeny, e.to_string(), false),
            },
            DesktopAction::OpenApp { name } => {
                if is_password_manager_exe(name) {
                    return (
                        RiskCategory::ProtectedApp,
                        format!("refusing to automate protected app: {name}"),
                        false,
                    );
                }
                if let Some(why) = is_shell_hard_deny(name) {
                    return (RiskCategory::ShellDestructive, why, false);
                }
                let stem = normalize_exe_stem(name);
                if SENSITIVE_LAUNCH_EXES.contains(&stem.as_str()) {
                    return (
                        RiskCategory::InstallOrSystem,
                        format!("launching system/shell tool requires approval: {name}"),
                        false,
                    );
                }
                let kw = classify_risk(name);
                if kw != RiskCategory::None {
                    return (kw, format!("app launch matches risk keyword: {name}"), false);
                }
                (RiskCategory::None, String::new(), false)
            }
            DesktopAction::RunPsCmdlet { cmd } => match validate_ps_cmdlet(cmd) {
                Ok(_) => (RiskCategory::None, String::new(), false),
                Err(crate::types::BuddyError::SafetyBlocked { category, reason }) => {
                    (category, reason, false)
                }
                Err(e) => (RiskCategory::InstallOrSystem, e.to_string(), false),
            },
            DesktopAction::KeyPress { keys } => {
                let chord = held.combine_chord(keys);
                let (cat, msg, perm) = classify_chord(&chord, active_app);
                (cat, msg.to_string(), perm)
            }
            DesktopAction::HoldKey { key } => {
                let chord = held.combine_chord(std::slice::from_ref(key));
                let (cat, msg, perm) = classify_chord(&chord, active_app);
                (cat, msg.to_string(), perm)
            }
            DesktopAction::Type { text } => {
                if let Some(why) = is_shell_hard_deny(text) {
                    return (RiskCategory::ShellDestructive, why, false);
                }
                if text.chars().count() == 1 && !held.active_modifiers().is_empty() {
                    let chord = held.combine_chord(std::slice::from_ref(text));
                    let (cat, msg, perm) = classify_chord(&chord, active_app);
                    if cat != RiskCategory::None {
                        return (cat, msg.to_string(), perm);
                    }
                }
                if is_registry_write(text) {
                    return (
                        RiskCategory::InstallOrSystem,
                        "text contains Windows Registry write command".to_string(),
                        false,
                    );
                }
                let multiline = contains_line_break(text);
                let mut cat = classify_risk(text);
                // Plain text typed into a search bar/document (not a terminal, IDE, messenger, or mail
                // client) is input text rather than clicking a destructive/send button. Still check
                // credentials and shell-destructive text everywhere.
                if !is_terminal_or_ide(active_app)
                    && !is_messenger(active_app)
                    && !is_mail_client(active_app)
                    && !matches!(
                        cat,
                        RiskCategory::None
                            | RiskCategory::ShellDestructive
                            | RiskCategory::Credentials
                    )
                {
                    cat = RiskCategory::None;
                }
                let mut msg = if cat == RiskCategory::None {
                    String::new()
                } else {
                    format!("typed text matches {cat:?} rule")
                };
                if multiline && is_terminal_or_ide(active_app) {
                    cat = max_risk(cat, RiskCategory::InstallOrSystem);
                    msg = "multiline input in terminal or IDE submits commands".to_string();
                } else if multiline && is_messenger(active_app) {
                    cat = max_risk(cat, RiskCategory::SendMessage);
                    msg = "multiline input in messenger may send message".to_string();
                }
                (cat, msg, false)
            }
            DesktopAction::Click { target_name, .. }
            | DesktopAction::DoubleClick { target_name, .. } => {
                let Some(name) = target_name.as_deref() else {
                    return (RiskCategory::None, String::new(), false);
                };
                let cat = if (is_benign_clear_label(name)
                    || is_benign_ui_nav_label(name)
                    || is_benign_search_submit_label(name))
                    && !is_file_manager(active_app)
                    && !is_mail_client(active_app)
                    && !is_messenger(active_app)
                {
                    RiskCategory::None
                } else {
                    classify_risk(name)
                };
                let msg = if cat == RiskCategory::None {
                    String::new()
                } else {
                    format!("target control '{name}' matches {cat:?} rule")
                };
                (cat, msg, false)
            }
            DesktopAction::Scroll { .. }
            | DesktopAction::Move { .. }
            | DesktopAction::FocusWindow { .. }
            | DesktopAction::Mark { .. }
            | DesktopAction::Screenshot
            | DesktopAction::Wait { .. }
            | DesktopAction::ReleaseKey { .. }
            | DesktopAction::ReleaseAll
            | DesktopAction::Stop => (RiskCategory::None, String::new(), false),
        }
    }

    fn taint_requires_review(
        action: &DesktopAction,
        active_app: &str,
        risk: RiskCategory,
    ) -> bool {
        if matches!(
            risk,
            RiskCategory::SendMessage
                | RiskCategory::Delete
                | RiskCategory::Money
                | RiskCategory::Credentials
                | RiskCategory::InstallOrSystem
                | RiskCategory::CloseWindow
        ) {
            return true;
        }
        match action {
            DesktopAction::RunPsCmdlet { .. } | DesktopAction::OpenUrl { .. } => true,
            DesktopAction::Type { .. } | DesktopAction::KeyPress { .. } => {
                is_terminal_or_ide(active_app)
                    || is_messenger(active_app)
                    || is_mail_client(active_app)
            }
            _ => false,
        }
    }

    fn evaluate_benign_by_preset(
        action: &DesktopAction,
        origin: Origin,
        preset: SafetyPreset,
        held: &HeldTracker,
    ) -> Verdict {
        match preset {
            SafetyPreset::Personal | SafetyPreset::Free => Verdict::Allow,
            SafetyPreset::Careful => match action {
                DesktopAction::Scroll { .. }
                | DesktopAction::Move { .. }
                | DesktopAction::FocusWindow { .. }
                | DesktopAction::Mark { .. }
                | DesktopAction::Screenshot => Verdict::Allow,
                DesktopAction::OpenApp { .. } if origin == Origin::LocalFastPath => Verdict::Allow,
                DesktopAction::KeyPress { keys }
                    if is_safe_nav_chord(&held.combine_chord(keys)) =>
                {
                    Verdict::Allow
                }
                DesktopAction::Click { target_name, .. }
                | DesktopAction::DoubleClick { target_name, .. } => Verdict::Ask {
                    category: RiskCategory::None,
                    reason: "Careful preset requires approval before clicking".to_string(),
                    spoken_allowed: target_name.is_some(),
                },
                DesktopAction::Type { .. } => Verdict::Ask {
                    category: RiskCategory::None,
                    reason: "Careful preset requires approval before typing".to_string(),
                    spoken_allowed: false,
                },
                DesktopAction::KeyPress { .. } | DesktopAction::HoldKey { .. } => Verdict::Ask {
                    category: RiskCategory::None,
                    reason: "Careful preset requires approval before shortcut".to_string(),
                    spoken_allowed: false,
                },
                DesktopAction::RunPsCmdlet { .. } => Verdict::Ask {
                    category: RiskCategory::InstallOrSystem,
                    reason: "Careful preset requires approval before PowerShell cmdlet".to_string(),
                    spoken_allowed: false,
                },
                DesktopAction::OpenUrl { .. } | DesktopAction::OpenApp { .. } => Verdict::Ask {
                    category: RiskCategory::None,
                    reason: "Careful preset requires approval before opening target".to_string(),
                    spoken_allowed: false,
                },
                _ => Verdict::Allow,
            },
        }
    }
}

