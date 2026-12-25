use crate::types::{BuddyConfig, BuddyError, Result, SafetyPreset};
use chrono::Utc;
use directories::BaseDirs;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const APP_DIR_NAME: &str = "Buddy";
const CONFIG_FILE_NAME: &str = "config.json";
const FALLBACK_CONFIG_FILE: &str = "buddy-config.json";

/// Returns `%LOCALAPPDATA%\Buddy` (or platform local data dir) when available.
pub fn buddy_data_dir() -> Option<PathBuf> {
    BaseDirs::new().map(|dirs| dirs.data_local_dir().join(APP_DIR_NAME))
}

/// Returns the Buddy configuration path, falling back to `./buddy-config.json` if unavailable.
pub fn config_path() -> PathBuf {
    buddy_data_dir()
        .map(|dir| dir.join(CONFIG_FILE_NAME))
        .unwrap_or_else(|| PathBuf::from(FALLBACK_CONFIG_FILE))
}

/// Returns today's append-only JSONL audit log path under `%LOCALAPPDATA%\Buddy\audit\`.
pub fn audit_log_path() -> PathBuf {
    let filename = format!("audit-{}.jsonl", Utc::now().format("%Y-%m-%d"));
    buddy_data_dir()
        .map(|dir| dir.join("audit").join(&filename))
        .unwrap_or_else(|| PathBuf::from("audit").join(filename))
}

/// Validates and normalizes the AIStudio2API base URL.
///
/// Permits `https://...` and loopback-only `http://` (`127.0.0.1`, `localhost`, `[::1]`).
/// Rejects cleartext non-loopback `http://`, userinfo, queries, fragments, and invalid ports.
pub fn validate_aistudio_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(BuddyError::Config("aistudio_url must not be empty".into()));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(BuddyError::Config(
            "aistudio_url must not contain whitespace or control characters".into(),
        ));
    }

    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| BuddyError::Config("aistudio_url must include http:// or https://".into()))?;
    let scheme_lower = scheme.to_ascii_lowercase();
    if scheme_lower != "http" && scheme_lower != "https" {
        return Err(BuddyError::Config(format!(
            "unsupported aistudio_url scheme '{scheme_lower}' (expected http or https)"
        )));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(BuddyError::Config(
            "aistudio_url must not include query string or fragment".into(),
        ));
    }

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() {
        return Err(BuddyError::Config("aistudio_url is missing host".into()));
    }
    if authority.contains('@') {
        return Err(BuddyError::Config(
            "aistudio_url must not include userinfo (@)".into(),
        ));
    }

    let (host, port_str) = parse_host_port(authority)?;
    if host.is_empty() {
        return Err(BuddyError::Config("aistudio_url is missing host".into()));
    }
    if let Some(port) = port_str {
        let parsed: u16 = port
            .parse()
            .map_err(|_| BuddyError::Config(format!("invalid port '{port}' in aistudio_url")))?;
        if parsed == 0 {
            return Err(BuddyError::Config("aistudio_url port must be 1..=65535".into()));
        }
    }

    if scheme_lower == "http" && !is_loopback_host(host) {
        tracing::warn!(url = %trimmed, "rejected cleartext non-loopback aistudio_url");
        return Err(BuddyError::Config(
            "cleartext http:// is only allowed for loopback hosts (127.0.0.1, localhost, [::1]); use https:// for remote hosts".into(),
        ));
    }

    let path_trimmed = path.trim_end_matches('/');
    Ok(format!("{scheme_lower}://{authority}{path_trimmed}"))
}

fn parse_host_port(authority: &str) -> Result<(&str, Option<&str>)> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let (host, remainder) = after_open
            .split_once(']')
            .ok_or_else(|| BuddyError::Config("unclosed IPv6 bracket in aistudio_url".into()))?;
        if remainder.is_empty() {
            Ok((host, None))
        } else if let Some(port) = remainder.strip_prefix(':') {
            Ok((host, Some(port)))
        } else {
            Err(BuddyError::Config(
                "invalid IPv6 authority in aistudio_url".into(),
            ))
        }
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return Err(BuddyError::Config(
                "IPv6 address in aistudio_url must be wrapped in brackets".into(),
            ));
        }
        Ok((host, Some(port)))
    } else {
        Ok((authority, None))
    }
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1"
}

/// Resolves the AIStudio2API key from the environment variable named by `cfg.api_key_env`.
/// Raw API keys are never stored in `config.json`.
pub fn resolve_api_key(cfg: &BuddyConfig) -> Option<String> {
    let var_name = cfg.api_key_env.as_deref()?.trim();
    if var_name.is_empty() {
        return None;
    }
    std::env::var(var_name)
        .ok()
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

/// Loads `BuddyConfig` from the default path (returns defaults if the file does not exist).
/// Automatically downgrades `SafetyPreset::Free` to `SafetyPreset::Personal` on startup.
pub fn load_config() -> Result<BuddyConfig> {
    load_config_from(&config_path())
}

/// Loads and validates `BuddyConfig` from `path`.
pub fn load_config_from(path: &Path) -> Result<BuddyConfig> {
    if !path.exists() {
        return Ok(BuddyConfig::default());
    }
    let raw = fs::read_to_string(path)?;
    let mut cfg: BuddyConfig = serde_json::from_str(&raw)
        .map_err(|err| BuddyError::Config(format!("failed to parse {}: {err}", path.display())))?;
    cfg.aistudio_url = validate_aistudio_url(&cfg.aistudio_url)?;
    if cfg.safety_preset == SafetyPreset::Free {
        tracing::warn!(
            path = %path.display(),
            "safety_preset 'free' is session-scoped; resetting to 'personal' on startup"
        );
        cfg.safety_preset = SafetyPreset::Personal;
    }
    Ok(cfg)
}

/// Saves `BuddyConfig` atomically to the default path.
pub fn save_config(cfg: &BuddyConfig) -> Result<()> {
    save_config_to(&config_path(), cfg)
}

/// Saves `BuddyConfig` atomically (temp file + sync + rename) to `path`.
/// Never persists `SafetyPreset::Free` to disk.
pub fn save_config_to(path: &Path, cfg: &BuddyConfig) -> Result<()> {
    let mut persisted = cfg.clone();
    persisted.aistudio_url = validate_aistudio_url(&persisted.aistudio_url)?;
    if persisted.safety_preset == SafetyPreset::Free {
        tracing::warn!(
            path = %path.display(),
            "safety_preset 'free' is session-scoped; persisting 'personal' instead"
        );
        persisted.safety_preset = SafetyPreset::Personal;
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let payload = serde_json::to_vec_pretty(&persisted)
        .map_err(|err| BuddyError::Config(format!("failed to serialize config: {err}")))?;
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(CONFIG_FILE_NAME),
        Uuid::new_v4()
    );
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(BuddyError::Io(err));
    }
    Ok(())
}


#[cfg(test)]
mod tests;
