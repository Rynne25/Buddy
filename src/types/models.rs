use serde::{Deserialize, Serialize};

use super::actions::{ControlMode, RiskCategory, SafetyPreset, VoiceMode};

/// Physical-pixel rectangle (PerMonitorV2 coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RectPx {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl RectPx {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

/// Raw BGRA8 frame in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Encoded screenshot sent to AIStudio2API and used for dedup/patch checks.
#[derive(Debug, Clone)]
pub struct ScreenFrame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Physical desktop origin & dimensions that this frame covers `[x, y, w, h]`.
    pub region: RectPx,
    pub sha256: String,
    pub display_index: usize,
    /// Optional downsampled/raw BGRA crop source for pre-action `patch_matches`.
    pub bgra: Option<Bgra>,
}

/// Stable process binding preventing PID reuse bugs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TargetBinding {
    pub pid: u32,
    pub start_time: u64,
}

/// Top-level window metadata collected from Win32/DWM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub class_name: String,
    pub exe_name: String,
    pub bounds: RectPx,
    pub visible: bool,
    pub cloaked: bool,
    pub iconic: bool,
    pub tool: bool,
    pub see_through: bool,
    pub excluded_from_capture: bool,
    pub is_password_manager: bool,
}

/// Safe UI Automation node snapshot (password values are NEVER populated).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AxNode {
    pub id: usize,
    pub role: String,
    pub control_type: i32,
    pub name: String,
    pub automation_id: String,
    pub help_text: String,
    pub value: Option<String>,
    pub is_enabled: bool,
    pub is_password: bool,
    pub has_keyboard_focus: bool,
    pub toggled: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub is_dialog: bool,
    pub is_modal: bool,
    pub hwnd: isize,
    pub pid: u32,
    pub rect: RectPx,
    pub frame_rect: RectPx,
    pub supports_invoke: bool,
    pub supports_toggle: bool,
    pub supports_select: bool,
    pub supports_expand: bool,
    pub supports_value: bool,
    pub children: Vec<AxNode>,
}

/// Payload shown in the exact-payload Consent/Review modal (no model prose allowed).
#[derive(Debug, Clone)]
pub struct ReviewRequest {
    pub approval_id: String,
    pub action_verb: String,
    pub target_name: String,
    pub front_app: String,
    pub payload_text: String,
    pub category: RiskCategory,
    pub reason: String,
    pub spoken_allowed: bool,
    pub preview_crop: Option<Bgra>,
    pub marker_in_preview: Option<RectPx>,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewDecision {
    Allow,
    Deny(String),
    Stop,
}

/// Buddy runtime configuration stored in `%LOCALAPPDATA%\Buddy\config.json`.
/// Note: Intentionally omits `X-AIStudio-Account` pinning so AIStudio2API rotates accounts.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BuddyConfig {
    pub aistudio_url: String,
    /// Optional environment variable name holding PROXY_API_KEY (never raw key on disk).
    pub api_key_env: Option<String>,
    pub model_live: String,
    pub model_transcribe: String,
    pub model_planner: String,
    pub model_planner_fallbacks: Vec<String>,
    pub model_decision: String,
    pub model_tts: String,
    pub safety_preset: SafetyPreset,
    pub control_mode: ControlMode,
    pub voice_mode: VoiceMode,
    pub hotkey_ptt: String,
    pub hotkey_live: String,
    pub live_idle_timeout_secs: u64,
    pub max_frame_edge: u32,
    pub jpeg_quality: f32,
    pub mic_device_name: Option<String>,
    pub speaker_device_name: Option<String>,
    pub tts_enabled: bool,
    pub audit_log_enabled: bool,
}

impl Default for BuddyConfig {
    fn default() -> Self {
        Self {
            aistudio_url: "http://127.0.0.1:2048".to_string(),
            api_key_env: None,
            model_live: "gemini-3.8-live".to_string(),
            model_transcribe: "gemini-transcribe-live-1".to_string(),
            model_planner: "gemini-3.8-flash".to_string(),
            model_planner_fallbacks: vec![
                "gemini-helium".to_string(),
                "gemini-4-hydrogen".to_string(),
            ],
            model_decision: "gemini-decision-2".to_string(),
            model_tts: "gemini-3.8-flash-tts".to_string(),
            safety_preset: SafetyPreset::Personal,
            control_mode: ControlMode::Smart,
            voice_mode: VoiceMode::PushToTalk,
            hotkey_ptt: "Ctrl+Space".to_string(),
            hotkey_live: "Ctrl+Shift+Space".to_string(),
            live_idle_timeout_secs: 120,
            max_frame_edge: 1280,
            jpeg_quality: 0.7,
            mic_device_name: None,
            speaker_device_name: None,
            tts_enabled: true,
            audit_log_enabled: true,
        }
    }
}
