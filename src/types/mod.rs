mod actions;
mod models;

pub use actions::{
    ControlMode, DesktopAction, Effect, MouseButton, OrchestratorState, Origin, PsCmdlet,
    RiskCategory, SafetyPreset, TaintState, Verdict, VoiceMode,
};
pub use models::{
    AxNode, Bgra, BuddyConfig, RectPx, ReviewDecision, ReviewRequest, ScreenFrame, TargetBinding,
    WindowInfo,
};

use thiserror::Error;

/// Shared crate error type.
#[derive(Debug, Error)]
pub enum BuddyError {
    #[error("config error: {0}")]
    Config(String),
    #[error("safety blocked ({category:?}): {reason}")]
    SafetyBlocked {
        category: RiskCategory,
        reason: String,
    },
    #[error("ai error: {0}")]
    Ai(String),
    #[error("capture error: {0}")]
    Capture(String),
    #[error("uia error: {0}")]
    Uia(String),
    #[error("input error: {0}")]
    Input(String),
    #[error("audio error: {0}")]
    Audio(String),
    #[error("overlay error: {0}")]
    Overlay(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, BuddyError>;

/// Lowercase hex encoding helper (avoids pulling an extra `hex` crate).
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Lowercase SHA-256 hex digest helper.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    hex_encode(&digest)
}
