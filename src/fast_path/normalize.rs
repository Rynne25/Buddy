use super::{CLAUSE_JOINERS_1, CLAUSE_JOINERS_2, POLITE_PREFIXES, POLITE_SUFFIXES};

pub(super) fn has_clause_separator(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            ',' | ';' | '\r' | '\n' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
    })
}

pub(super) fn has_clause_joiner(folded: &str) -> bool {
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    // `roi` here means "then" (multi-step joiner), EXCEPT in `"may gio roi"` ("what time is it now").
    if folded == "may gio roi" || folded == "bay gio may gio roi" {
        return false;
    }
    if tokens.iter().any(|t| CLAUSE_JOINERS_1.contains(t)) {
        return true;
    }
    tokens
        .windows(2)
        .any(|w| CLAUSE_JOINERS_2.contains(&(w[0], w[1])))
}

pub(super) fn trim_trailing_punct(s: &str) -> String {
    s.trim_end_matches(['.', '!', '?', '\u{2026}'])
        .trim()
        .to_string()
}

pub(super) fn strip_polite_affixes(folded: &str) -> String {
    let mut cur = folded.trim();
    for _ in 0..2 {
        let mut changed = false;
        for prefix in POLITE_PREFIXES {
            if let Some(rest) = cur.strip_prefix(prefix)
                && let Some(stripped) = rest.strip_prefix(' ')
                && !stripped.trim().is_empty()
            {
                cur = stripped.trim();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    for _ in 0..2 {
        let mut changed = false;
        for suffix in POLITE_SUFFIXES {
            if let Some(rest) = cur.strip_suffix(suffix)
                && let Some(stripped) = rest.strip_suffix(' ')
                && !stripped.trim().is_empty()
            {
                cur = stripped.trim();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    cur.to_string()
}

pub(super) fn is_stop_command(body: &str) -> bool {
    matches!(
        body,
        "dung"
            | "dung lai"
            | "thoi"
            | "huy"
            | "ngung"
            | "ngung lai"
            | "stop"
            | "stop listening"
            | "cancel"
            | "abort"
            | "halt"
    )
}

