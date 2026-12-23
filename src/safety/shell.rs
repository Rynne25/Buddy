use crate::safety::keywords::strip_invisible;
use crate::types::{BuddyError, PsCmdlet, Result, RiskCategory};
use regex::Regex;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const PS_TIMEOUT: Duration = Duration::from_secs(10);
const PS_OUTPUT_CAP_BYTES: usize = 64 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
static HOST_RE: LazyLock<Regex> =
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

fn reject_injection_chars(value: &str, field: &str) -> Result<()> {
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

fn is_secret_path_str(raw: &str) -> bool {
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

fn validate_safe_path(raw: &str) -> Result<String> {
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

fn validate_optional_name(name: Option<&str>, field: &str) -> Result<Option<String>> {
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

fn ps_quote(s: &str) -> String {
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

/// Validates a typed `PsCmdlet` and builds safe `powershell.exe` arguments.
/// Returns `["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Restricted", "-Command", script]`.
pub fn validate_ps_cmdlet(cmd: &PsCmdlet) -> Result<Vec<String>> {
    let script = match cmd {
        PsCmdlet::GetChildItem { path } => {
            let safe = validate_safe_path(path)?;
            format!("Get-ChildItem -LiteralPath {} -Depth 2", ps_quote(&safe))
        }
        PsCmdlet::GetContent { path, tail } => {
            let safe = validate_safe_path(path)?;
            let count = tail.unwrap_or(200).clamp(1, 200);
            format!(
                "Get-Content -LiteralPath {} -Tail {count}",
                ps_quote(&safe)
            )
        }
        PsCmdlet::GetItem { path } => {
            let safe = validate_safe_path(path)?;
            format!("Get-Item -LiteralPath {}", ps_quote(&safe))
        }
        PsCmdlet::TestPath { path } => {
            let safe = validate_safe_path(path)?;
            format!("Test-Path -LiteralPath {}", ps_quote(&safe))
        }
        PsCmdlet::GetProcess { name } => match validate_optional_name(name.as_deref(), "name")? {
            Some(n) => format!("Get-Process -Name {}", ps_quote(&n)),
            None => "Get-Process".to_string(),
        },
        PsCmdlet::GetService { name } => match validate_optional_name(name.as_deref(), "name")? {
            Some(n) => format!("Get-Service -Name {}", ps_quote(&n)),
            None => "Get-Service".to_string(),
        },
        PsCmdlet::GetNetIpAddress => "Get-NetIPAddress".to_string(),
        PsCmdlet::TestNetConnection { host, port } => {
            let h = host.trim();
            if h.is_empty() {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::ShellDestructive,
                    reason: "empty host".to_string(),
                });
            }
            reject_injection_chars(h, "host")?;
            if !HOST_RE.is_match(h) {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::ShellDestructive,
                    reason: "host contains invalid characters".to_string(),
                });
            }
            match port {
                Some(p) if *p > 0 => {
                    format!("Test-NetConnection -ComputerName {} -Port {p}", ps_quote(h))
                }
                _ => format!("Test-NetConnection -ComputerName {}", ps_quote(h)),
            }
        }
        PsCmdlet::GetComputerInfo => "Get-ComputerInfo".to_string(),
        PsCmdlet::GetDate => "Get-Date -Format o".to_string(),
        PsCmdlet::GetClipboard => "Get-Clipboard".to_string(),
        PsCmdlet::SetClipboard { text } => {
            if text.len() > 4000 {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::HardDeny,
                    reason: "clipboard text exceeds 4000 bytes".to_string(),
                });
            }
            reject_injection_chars(text, "text")?;
            format!("Set-Clipboard -Value {}", ps_quote(text))
        }
        // Audio volume is handled by native WASAPI (`win::audio`), not PowerShell's disk `Get-Volume`.
        PsCmdlet::GetVolume => {
            return Err(BuddyError::Input(
                "audio volume must be read via native WASAPI controller".to_string(),
            ));
        }
        PsCmdlet::SetVolume { level_pct } => {
            if *level_pct > 100 {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::HardDeny,
                    reason: "volume level_pct must be 0..=100".to_string(),
                });
            }
            return Err(BuddyError::Input(
                "audio volume must be set via native WASAPI controller".to_string(),
            ));
        }
        PsCmdlet::SelectString { path, pattern } => {
            let safe = validate_safe_path(path)?;
            if pattern.is_empty() || pattern.len() > 256 {
                return Err(BuddyError::SafetyBlocked {
                    category: RiskCategory::ShellDestructive,
                    reason: "pattern must be 1..=256 bytes".to_string(),
                });
            }
            reject_injection_chars(pattern, "pattern")?;
            format!(
                "Select-String -LiteralPath {} -Pattern {} -SimpleMatch",
                ps_quote(&safe),
                ps_quote(pattern)
            )
        }
    };

    Ok(vec![
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-ExecutionPolicy".to_string(),
        "Restricted".to_string(),
        "-Command".to_string(),
        script,
    ])
}

async fn read_capped<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut truncated = false;
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let remaining = cap.saturating_sub(buf.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        let take = n.min(remaining);
        buf.extend_from_slice(&chunk[..take]);
        if take < n {
            truncated = true;
            break;
        }
    }
    Ok((buf, truncated))
}

/// Safely executes a validated `PsCmdlet` with a 10s timeout and 64 KB output cap.
pub async fn run_ps_cmdlet(cmd: &PsCmdlet) -> Result<String> {
    let args = validate_ps_cmdlet(cmd)?;
    let mut command = Command::new("powershell.exe");
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| BuddyError::Input("failed to capture PowerShell stdout".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| BuddyError::Input("failed to capture PowerShell stderr".to_string()))?;

    let result = tokio::time::timeout(PS_TIMEOUT, async move {
        let (out_res, err_res, status_res) = tokio::join!(
            read_capped(stdout, PS_OUTPUT_CAP_BYTES),
            read_capped(stderr, 8 * 1024),
            child.wait()
        );
        Ok::<_, std::io::Error>((out_res?, err_res?, status_res?))
    })
    .await;

    let ((out_bytes, out_trunc), (err_bytes, _), status) = match result {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(e)) => return Err(BuddyError::Io(e)),
        Err(_) => {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::ShellDestructive,
                reason: "PowerShell cmdlet timed out after 10s".to_string(),
            });
        }
    };

    if !status.success() {
        let err_text = String::from_utf8_lossy(&err_bytes).trim().to_string();
        return Err(BuddyError::Input(format!(
            "PowerShell exited with {status}: {err_text}"
        )));
    }

    let mut out = String::from_utf8_lossy(&out_bytes).into_owned();
    if out_trunc {
        out.push_str("\n[truncated at 64 KB]");
    }
    Ok(out)
}
