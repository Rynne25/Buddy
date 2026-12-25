pub mod approval;
mod classify;
mod gate;
pub mod keywords;
mod chords;
mod rules;
pub mod shell;

#[cfg(test)]
mod tests;

pub use approval::{ApprovalStore, ApprovalToken, DEFAULT_APPROVAL_TTL, DEFAULT_REVIEW_TIMEOUT_MS};
pub use gate::SafetyGate;
pub use keywords::{
    classify_risk, escape_visible, is_benign_clear_label, is_benign_search_submit_label,
    is_benign_ui_nav_label, max_risk, normalize_vi_en, normalize_vi_en_pair, risk_rank,
    strip_invisible,
};
pub use chords::HeldTracker;
pub use rules::{
    is_file_manager, is_mail_client, is_messenger, is_password_manager_exe,
    is_terminal_or_ide,
};
pub use shell::{
    is_registry_write, is_shell_hard_deny, normalize_shell_evasion, run_ps_cmdlet,
    validate_ps_cmdlet, validate_url,
};
