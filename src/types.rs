use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Safety enforcement preset (default: `Personal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SafetyPreset {
    /// Strict approval on mutations, similar to Opensky/Freefall defaults.
    Careful,
    /// Personal workstation preset: auto-runs UI actions on normal apps & whitelisted
    /// read-only/utility PowerShell; still requires Review on delete/send/money/login/install/registry.
    #[default]
    Personal,
    /// Temporary per-session elevated autonomy; resets to `Personal` on Stop/restart/idle.
    /// Still enforces `Esc x2` kill switch and blocks irreversible financial/destructive commands.
    Free,
}

/// Cursor / action execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    /// UIA-first without hijacking the mouse; falls back to SendInput + cursor restore.
    #[default]
    Smart,
    /// Direct SendInput pointer/keyboard drive with immediate user takeover detection.
    Drive,
    /// Visual-only virtual cursor and highlight ring; posts zero input.
    Guide,
}

/// Voice activation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    /// Default: hold `Ctrl+Space` to talk using `gemini-transcribe-live-1`.
    #[default]
    PushToTalk,
    /// Toggle: continuous Live audio+vision+tools via `gemini-3.8-live`.
    Live,
}

/// Provenance of a proposed action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Owner,
    LocalFastPath,
    Model,
    ExternalTool,
}

/// Tracks whether untrusted screen/web/file content influenced a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaintState {
    #[default]
    Clean,
    Tainted,
}

/// Coarse side-effect level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Read,
    Reversible,
    Consequential,
    Irreversible,
}

/// Specific risk classification for bilingual safety rules & audit trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskCategory {
    None,
    SendMessage,
    Delete,
    Money,
    Credentials,
    InstallOrSystem,
    CloseWindow,
    ShellDestructive,
    ExternalTainted,
    ProtectedApp,
    HardDeny,
}

/// Safety gate decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Allow,
    Ask {
        reason: String,
        category: RiskCategory,
        spoken_allowed: bool,
    },
    Deny {
        reason: String,
        category: RiskCategory,
    },
}

/// Orchestrator lifecycle state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OrchestratorState {
    #[default]
    Idle,
    PttListening,
    LiveActive,
    Planning,
    Reviewing,
    Acting,
    Stopped,
}

/// Strict typed whitelist for read-only & utility PowerShell operations under `Personal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmdlet", rename_all = "snake_case")]
pub enum PsCmdlet {
    GetChildItem { path: String },
    GetContent { path: String, tail: Option<u32> },
    GetItem { path: String },
    TestPath { path: String },
    GetProcess { name: Option<String> },
    GetService { name: Option<String> },
    GetNetIpAddress,
    TestNetConnection { host: String, port: Option<u16> },
    GetComputerInfo,
    GetDate,
    GetClipboard,
    SetClipboard { text: String },
    GetVolume,
    SetVolume { level_pct: u8 },
    SelectString { path: String, pattern: String },
}

/// Closed desktop action schema (no arbitrary shell execution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DesktopAction {
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        button: MouseButton,
        target_name: Option<String>,
    },
    DoubleClick {
        x: i32,
        y: i32,
        target_name: Option<String>,
    },
    Scroll {
        x: Option<i32>,
        y: Option<i32>,
        dx: i32,
        dy: i32,
    },
    Move {
        x: i32,
        y: i32,
    },
    Type {
        text: String,
    },
    KeyPress {
        keys: Vec<String>,
    },
    HoldKey {
        key: String,
    },
    ReleaseKey {
        key: String,
    },
    ReleaseAll,
    OpenApp {
        name: String,
    },
    OpenUrl {
        url: String,
    },
    FocusWindow {
        title_or_app: String,
    },
    Wait {
        ms: u32,
    },
    Screenshot,
    Mark {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        label: String,
    },
    RunPsCmdlet {
        cmd: PsCmdlet,
    },
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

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
