use crate::safety::keywords::escape_visible;
use crate::types::{
    sha256_hex, BuddyError, DesktopAction, Result, ReviewRequest, RiskCategory, SafetyPreset,
};
use chrono::Utc;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const DEFAULT_APPROVAL_TTL: Duration = Duration::from_secs(60);
pub const DEFAULT_REVIEW_TIMEOUT_MS: u64 = 24_000;

/// Single-use cryptographic token returned to the consent UI and redeemed once before execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalToken {
    pub approval_id: String,
    pub binding_sha256: String,
    pub front_app: String,
    pub preset: SafetyPreset,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

struct StoredApproval {
    binding_sha256: String,
    epoch: u64,
    expires_at: Instant,
}

/// Manages single-use SHA-256-bound approval tokens invalidated on consume, expiry,
/// preset changes, or connection changes.
pub struct ApprovalStore {
    ttl: Duration,
    epoch: u64,
    pending: HashMap<String, StoredApproval>,
}

impl Default for ApprovalStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ApprovalStore {
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_APPROVAL_TTL)
    }

    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            epoch: 0,
            pending: HashMap::new(),
        }
    }

    fn compute_binding(
        approval_id: &str,
        action: &DesktopAction,
        front_app: &str,
        preset: SafetyPreset,
    ) -> Result<String> {
        let action_json = serde_json::to_string(action)
            .map_err(|e| BuddyError::Input(format!("failed to serialize action: {e}")))?;
        let preset_json = serde_json::to_string(&preset)
            .map_err(|e| BuddyError::Input(format!("failed to serialize preset: {e}")))?;
        let material = format!(
            "{approval_id}\n{action_json}\n{}\n{preset_json}",
            front_app.trim().to_ascii_lowercase()
        );
        Ok(sha256_hex(material.as_bytes()))
    }

    fn prune_expired(&mut self, now: Instant) {
        self.pending.retain(|_, v| v.expires_at > now);
    }

    /// Issues a new single-use approval token bound to `action`, `front_app`, and `preset`.
    pub fn issue(
        &mut self,
        action: &DesktopAction,
        front_app: &str,
        preset: SafetyPreset,
    ) -> Result<ApprovalToken> {
        let now_instant = Instant::now();
        self.prune_expired(now_instant);

        let approval_id = format!("apr_{}", Uuid::new_v4().simple());
        let binding_sha256 = Self::compute_binding(&approval_id, action, front_app, preset)?;
        let now_ms = Utc::now().timestamp_millis();
        let ttl_ms = i64::try_from(self.ttl.as_millis()).unwrap_or(60_000);

        self.pending.insert(
            approval_id.clone(),
            StoredApproval {
                binding_sha256: binding_sha256.clone(),
                epoch: self.epoch,
                expires_at: now_instant + self.ttl,
            },
        );

        Ok(ApprovalToken {
            approval_id,
            binding_sha256,
            front_app: front_app.to_string(),
            preset,
            created_at_ms: now_ms,
            expires_at_ms: now_ms + ttl_ms,
        })
    }

    /// Consumes a token exactly once. Any replay, expiry, invalidation, or parameter tampering fails.
    pub fn consume(
        &mut self,
        approval_id: &str,
        action: &DesktopAction,
        front_app: &str,
        preset: SafetyPreset,
    ) -> Result<()> {
        let Some(entry) = self.pending.remove(approval_id) else {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: "approval token missing or already used".to_string(),
            });
        };
        if entry.epoch != self.epoch {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: "approval token invalidated by preset or connection change".to_string(),
            });
        }
        if Instant::now() >= entry.expires_at {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: "approval token expired".to_string(),
            });
        }
        let expected = Self::compute_binding(approval_id, action, front_app, preset)?;
        if expected != entry.binding_sha256 {
            return Err(BuddyError::SafetyBlocked {
                category: RiskCategory::HardDeny,
                reason: "approval token binding mismatch".to_string(),
            });
        }
        Ok(())
    }

    /// Invalidates all outstanding tokens (e.g. on emergency stop).
    pub fn invalidate_all(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.pending.clear();
    }

    /// Must be called whenever the active `SafetyPreset` changes.
    pub fn on_preset_change(&mut self) {
        self.invalidate_all();
    }

    /// Must be called whenever the Live/API connection drops or resets.
    pub fn on_connection_change(&mut self) {
        self.invalidate_all();
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Builds an OS-fact-only `ReviewRequest` with invisible characters visibly escaped.
    #[allow(clippy::too_many_arguments)]
    pub fn build_review_request(
        &mut self,
        action: &DesktopAction,
        front_app: &str,
        target_name: &str,
        preset: SafetyPreset,
        category: RiskCategory,
        reason: String,
        spoken_allowed: bool,
    ) -> Result<(ApprovalToken, ReviewRequest)> {
        let token = self.issue(action, front_app, preset)?;
        let action_json = serde_json::to_string(action)
            .map_err(|e| BuddyError::Input(format!("failed to serialize action: {e}")))?;
        let verb = action_verb(action).to_string();
        let req = ReviewRequest {
            approval_id: token.approval_id.clone(),
            action_verb: verb,
            target_name: escape_visible(target_name),
            front_app: escape_visible(front_app),
            payload_text: escape_visible(&action_json),
            category,
            reason: escape_visible(&reason),
            spoken_allowed,
            preview_crop: None,
            marker_in_preview: None,
            timeout_ms: DEFAULT_REVIEW_TIMEOUT_MS,
        };
        Ok((token, req))
    }
}

fn action_verb(action: &DesktopAction) -> &'static str {
    match action {
        DesktopAction::Click { .. } => "click",
        DesktopAction::DoubleClick { .. } => "double_click",
        DesktopAction::Scroll { .. } => "scroll",
        DesktopAction::Move { .. } => "move",
        DesktopAction::Type { .. } => "type",
        DesktopAction::KeyPress { .. } => "key_press",
        DesktopAction::HoldKey { .. } => "hold_key",
        DesktopAction::ReleaseKey { .. } => "release_key",
        DesktopAction::ReleaseAll => "release_all",
        DesktopAction::OpenApp { .. } => "open_app",
        DesktopAction::OpenUrl { .. } => "open_url",
        DesktopAction::FocusWindow { .. } => "focus_window",
        DesktopAction::Wait { .. } => "wait",
        DesktopAction::Screenshot => "screenshot",
        DesktopAction::Mark { .. } => "mark",
        DesktopAction::RunPsCmdlet { .. } => "run_ps_cmdlet",
        DesktopAction::Stop => "stop",
    }
}
