use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::safety::keywords::strip_invisible;
use crate::types::{BuddyError, Result, RiskCategory};

static QUOTE_JOIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"['"]\s*\+\s*['"]"#).expect("quote join regex"));
static ENV_VAR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"%[A-Za-z_][A-Za-z0-9_]*%").expect("env var regex"));
static DANGEROUS_FLAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|\s)[-/](?:e|ec|en|enc|encodedcommand|commandwithargs|cwa|file|f|command|c|w|windowstyle)(?:\s|$|:)")
        .expect("dangerous flag regex")
});
static HARD_DENY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\bdiskpart\b|\bclear-disk\b|\binitialize-disk\b|\bformat-volume\b|\bremove-partition\b|\bremove-volume\b|\bbcdedit\b|\bcipher\s+/w\b|\bvssadmin\b[^\n]*\bdelete\b|\bdeltree\b|\bformat\s+[a-z]:|\bmkfs\b|\bdd\s+if=|\brm\s+-[a-z]*(?:rf|fr)\b|\bremove-item\b[^\n]*(?:-recurse[^\n]*-force|-force[^\n]*-recurse)|\bdel\s+/[fsq](?:\s+/[fsq]){2}\b|\bshutdown\b|\bstop-computer\b|\brestart-computer\b|:\(\)\s*\{|\bsudo\s+|\binvoke-expression\b|\biex\b|\binvoke-command\b|\bicm\b|\b(?:curl|wget|iwr|irm|invoke-webrequest|invoke-restmethod)\b[^\n]*\|[^\n]*\b(?:iex|pwsh|powershell|cmd|sh|bash|python|node)\b|\b(?:start-process|saps)\b[^\n]*\b(?:cmd|powershell|pwsh|diskpart|reg|sc|vssadmin|wmic|bcdedit)\b|\bcmd(?:\.exe)?\s+/[ck]\s+[^\n]*(?:\bdel\b|\brmdir\b|\bformat\b|\breg\b|\bpowershell\b|\bpwsh\b|\biex\b|\bset-mppreference\b|\bshutdown\b)|\benv:comspec\b|%comspec%|\bcertutil\b[^\n]*-urlcache|\bbitsadmin\b[^\n]*transfer|\bmshta\b|\brundll32\b|\bregsvr32\b[^\n]*/s[^\n]*/i:http|\bset-mppreference\b|\badd-mppreference\b|\bmsft_mppreference\b|\b(?:sc\s+(?:stop|config|delete)|net\s+stop|(?:stop|set|suspend)-service)\b[^\n]*\bwindefend\b|\b(?:reg\s+add|set-itemproperty|new-itemproperty)\b[^\n]*windows\s+defender|(?:^|[;&|]\s*)(?:buddy|freefall)(?:\.exe)?\b[^\n]*--(?:no-confirm|yes-live|free|disable-safety)\b)",
    )
    .expect("hard deny regex")
});
static REGISTRY_WRITE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\breg(?:\.exe)?\s+(?:add|delete|import|restore|load|copy)\b|\b(?:new|set|remove|clear)-itemproperty\b[^\n]*(?:hklm|hkcu|hkcr|hku|hkcc|registry::)|\bnew-item\b[^\n]*(?:hklm|hkcu|registry::))",
    )
    .expect("registry write regex")
});
pub(super) static HOST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9.\-:]+$").expect("host regex"));
static IDENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.\- *]+$").expect("ident regex"));

const SECRET_SEGMENTS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".env",
    "id_rsa",
    "id_ed25519",
    "wallet",
    "1password",
    "bitwarden",
    "keepass",
    "credentials",
    "credential",
    "secrets",
    "login data",
    "cookies",
    "local state",
    "web data",
];

const SECRET_SUBPATHS: &[&str] = &[
    "appdata/local/google/chrome/user data",
    "appdata/local/microsoft/edge/user data",
    "appdata/roaming/mozilla/firefox/profiles",
    "windows/system32/config/sam",
    "windows/system32/config/system",
    "windows/system32/config/security",
];

const SECRET_EXTS: &[&str] = &[".pfx", ".pem", ".key", ".kdbx"];

/// Undoes common Windows cmd/PowerShell obfuscation (`^`, `` ` ``, quoted joins, Unicode dashes).
pub fn normalize_shell_evasion(input: &str) -> String {
    let cleaned = strip_invisible(input)
        .replace(['\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}'], "-")
        .replace("^\r\n", "")
        .replace("^\n", "")
        .replace("`\r\n", "")
        .replace("`\n", "");

    let chars: Vec<char> = cleaned.chars().collect();
    let mut deescaped = String::with_capacity(cleaned.len());
    let mut i = 0;
    while i < chars.len() {
        if (chars[i] == '^' || chars[i] == '`')
            && i + 1 < chars.len()
            && (chars[i + 1].is_ascii_alphanumeric()
                || matches!(chars[i + 1], '_' | '.' | '-' | '/' | '\\'))
        {
            i += 1;
        }
        deescaped.push(chars[i]);
        i += 1;
    }

    QUOTE_JOIN_RE
        .replace_all(&deescaped, "")
        .replace(['\'', '"'], "")
}

/// Checks raw and evasion-normalized text against hard-deny Windows/cross-platform shell rules.
pub fn is_shell_hard_deny(raw: &str) -> Option<String> {
    let cleaned = strip_invisible(raw);
    let normalized = normalize_shell_evasion(&cleaned);
    for candidate in [&cleaned, &normalized] {
        if DANGEROUS_FLAG_RE.is_match(candidate)
            && (candidate.to_ascii_lowercase().contains("powershell")
                || candidate.to_ascii_lowercase().contains("pwsh")
                || candidate.to_ascii_lowercase().contains("-enc")
                || candidate.to_ascii_lowercase().contains("-encodedcommand"))
        {
            return Some("encoded or unsafe PowerShell flag blocked".to_string());
        }
        if let Some(m) = HARD_DENY_RE.find(candidate) {
            return Some(format!("hard-deny command pattern: {}", m.as_str().trim()));
        }
    }
    None
}

/// Returns true when the text attempts to write or delete Windows Registry entries.
pub fn is_registry_write(raw: &str) -> bool {
    let cleaned = strip_invisible(raw);
    let normalized = normalize_shell_evasion(&cleaned);
    REGISTRY_WRITE_RE.is_match(&cleaned) || REGISTRY_WRITE_RE.is_match(&normalized)
}

/// Validates `open_url` targets strictly: allows ONLY `http`, `https`, and `mailto`.
pub fn validate_url(url: &str) -> Result<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::HardDeny,
            reason: "empty URL".to_string(),
        });
    }
    if trimmed.chars().any(|c| c.is_control() || c == '\\' || c.is_whitespace())
        || strip_invisible(trimmed).len() != trimmed.len()
    {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::HardDeny,
            reason: "URL contains forbidden control, invisible, whitespace, or backslash characters".to_string(),
        });
    }

    let Some((scheme, rest)) = trimmed.split_once(':') else {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::HardDeny,
            reason: "URL missing scheme".to_string(),
        });
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    match scheme_lower.as_str() {
        "http" | "https" => {
            let after = rest.strip_prefix("//").ok_or_else(|| BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: "http/https URL must start with //".to_string(),
            })?;
            let host = after.split(['/', '?', '#']).next().unwrap_or("");
            if host.is_empty() {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::HardDeny,
                    reason: "URL missing host".to_string(),
                });
            }
        }
        "mailto" => {
            let recipient = rest.split('?').next().unwrap_or("");
            if recipient.is_empty() || !recipient.contains('@') {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::HardDeny,
                    reason: "mailto URL missing valid recipient".to_string(),
                });
            }
        }
        _ => {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: format!("forbidden URL scheme: {scheme_lower}"),
            });
        }
    }
    Ok(trimmed.to_string())
}

pub(super) fn reject_injection_chars(value: &str, field: &str) -> Result<()> {
    if value.chars().any(|c| c.is_control()) || strip_invisible(value).len() != value.len() {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::ShellDestructive,
            reason: format!("{field} contains control or invisible characters"),
        });
    }
    for ch in [';', '|', '&', '$', '@', '`', '^', '>', '<', '{', '}', '(', ')', '[', ']'] {
        if value.contains(ch) {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::ShellDestructive,
                reason: format!("{field} contains forbidden metacharacter '{ch}'"),
            });
        }
    }
    if ENV_VAR_RE.is_match(value) {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::ShellDestructive,
            reason: format!("{field} contains environment expansion"),
        });
    }
    if DANGEROUS_FLAG_RE.is_match(value) || is_shell_hard_deny(value).is_some() {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::ShellDestructive,
            reason: format!("{field} contains forbidden PowerShell token"),
        });
    }
    Ok(())
}

pub(super) fn is_secret_path_str(raw: &str) -> bool {
    let norm = raw.replace('\\', "/").to_ascii_lowercase();
    let trimmed = norm.trim_end_matches('/');
    for sub in SECRET_SUBPATHS {
        if trimmed.contains(sub) {
            return true;
        }
    }
    for seg in trimmed.split('/') {
        // Strip NTFS Alternate Data Streams (`file:stream`) and trailing Win32 dots/spaces.
        let base_seg = seg
            .split(':')
            .next()
            .unwrap_or(seg)
            .trim_end_matches(['.', ' ']);
        if base_seg.is_empty() {
            continue;
        }
        if SECRET_SEGMENTS.contains(&base_seg) || base_seg.starts_with(".env.") {
            return true;
        }
        if SECRET_EXTS.iter().any(|ext| base_seg.ends_with(ext)) {
            return true;
        }
    }
    false
}

pub(super) fn validate_safe_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::ShellDestructive,
            reason: "empty path".to_string(),
        });
    }
    reject_injection_chars(trimmed, "path")?;
    if trimmed.starts_with("\\\\") || trimmed.starts_with("//") {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::HardDeny,
            reason: "UNC and device paths are blocked".to_string(),
        });
    }
    if is_secret_path_str(trimmed) {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::Credentials,
            reason: format!("access to secret/credential path blocked: {trimmed}"),
        });
    }
    // Check canonical target when present on disk so symlinks or `..` cannot reach secret paths.
    if let Ok(canon) = std::fs::canonicalize(Path::new(trimmed)) {
        let canon_str = canon.to_string_lossy();
        let stripped = canon_str.strip_prefix(r"\\?\").unwrap_or(&canon_str);
        if is_secret_path_str(stripped) {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::Credentials,
                reason: "canonical path resolves into a secret/credential location".to_string(),
            });
        }
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_optional_name(name: Option<&str>, field: &str) -> Result<Option<String>> {
    let Some(raw) = name else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    reject_injection_chars(trimmed, field)?;
    if !IDENT_RE.is_match(trimmed) {
        return Err(BuddyError::SafetyBlocked {
            category: RiskCategory::ShellDestructive,
            reason: format!("{field} contains disallowed characters"),
        });
    }
    Ok(Some(trimmed.to_string()))
}

pub(super) fn ps_quote(s: &str) -> String {
    // PowerShell 5.1 treats Unicode smart single quotes (U+2018..=U+201B) as string delimiters.
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        match ch {
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                out.push(ch);
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

