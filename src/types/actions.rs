use serde::{Deserialize, Serialize};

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
