mod validators;

pub use validators::{is_registry_write, is_shell_hard_deny, normalize_shell_evasion, validate_url};

use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::types::{BuddyError, PsCmdlet, Result, RiskCategory};

use validators::{
    HOST_RE, ps_quote, reject_injection_chars, validate_optional_name, validate_safe_path,
};

const PS_TIMEOUT: Duration = Duration::from_secs(10);
const PS_OUTPUT_CAP_BYTES: usize = 64 * 1024;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;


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
