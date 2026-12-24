use crate::safety::{
    is_benign_clear_label, is_benign_search_submit_label, is_benign_ui_nav_label, is_file_manager,
    is_mail_client, is_messenger, is_terminal_or_ide,
};
use crate::types::{DesktopAction, RiskCategory};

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

pub(super) fn should_skip_decider(action: &DesktopAction, active_app: &str) -> bool {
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

