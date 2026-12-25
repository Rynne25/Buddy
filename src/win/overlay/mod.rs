mod app;
mod app_loop;
mod bar_events;
mod d2d;
mod d2d_draw;
mod render_bar;
mod render_overlay;
mod settings;
mod settings_window;
mod sheet;
mod sheet_window;
mod tray;
mod win32_ui;

#[cfg(test)]
mod tests;

use std::sync::atomic::AtomicU32;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Gdi::{HBRUSH, HFONT};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::types::{
    BuddyConfig, BuddyError, ControlMode, OrchestratorState, RectPx, Result, SafetyPreset,
    VoiceMode,
};
use crate::win::audio::AudioDeviceInfo;

use app::run_overlay_thread;
use d2d::{CompLayer, GpuStack};

pub(super) const WM_APP_WAKE: u32 = WM_APP + 1;
pub(super) const WM_APP_QUIT: u32 = WM_APP + 2;
pub(super) const WM_APP_SHEET_SUBMIT: u32 = WM_APP + 3;
pub(super) const WM_APP_SHEET_CANCEL: u32 = WM_APP + 4;
pub(super) const WM_APP_TRAY: u32 = WM_APP + 5;
pub(super) const ANIM_TIMER_ID: usize = 1;
pub(super) const ANIM_INTERVAL_MS: u32 = 16;
pub(super) const PULSE_DURATION: Duration = Duration::from_millis(360);
pub(super) const MARK_ARRIVE_DURATION: Duration = Duration::from_millis(500);

pub(super) const TRAY_ICON_ID: u32 = 1001;

pub(super) const IDM_TRAY_HEADER: usize = 4001;
pub(super) const IDM_TRAY_ASK: usize = 4002;
pub(super) const IDM_TRAY_PTT: usize = 4003;
pub(super) const IDM_TRAY_LIVE: usize = 4004;
pub(super) const IDM_TRAY_STOP: usize = 4005;
pub(super) const IDM_TRAY_SETTINGS: usize = 4006;
pub(super) const IDM_TRAY_RESET_BAR: usize = 4007;
pub(super) const IDM_TRAY_QUIT: usize = 4008;

pub(super) const BAR_W_DIP: f32 = 656.0;
pub(super) const BAR_H_DIP: f32 = 46.0;
pub(super) const SHEET_W_DIP: f32 = 500.0;
pub(super) const SHEET_PROMPT_H_DIP: f32 = 86.0;
pub(super) const SHEET_REPLY_H_DIP: f32 = 148.0;

// Settings dialog control IDs.
pub(super) const SET_PRESET: usize = 2001;
pub(super) const SET_CONTROL: usize = 2002;
pub(super) const SET_VOICE: usize = 2003;
pub(super) const SET_URL: usize = 2004;
pub(super) const SET_KEY_ENV: usize = 2005;
pub(super) const SET_TTS: usize = 2006;
pub(super) const SET_MIC: usize = 2007;
pub(super) const SET_SPEAKER: usize = 2008;
pub(super) const SET_FX_WARN: usize = 2009;
pub(super) const SET_SAVE: usize = 2010;
pub(super) const SET_CLOSE: usize = 2011;

// Sheet drawer control IDs.
pub(super) const SHEET_TITLE: usize = 3001;
pub(super) const SHEET_EDIT: usize = 3002;
pub(super) const SHEET_REPLY_BOX: usize = 3003;
pub(super) const SHEET_SEND: usize = 3004;
pub(super) const SHEET_CLOSE: usize = 3005;
pub(super) const SHEET_COPY: usize = 3006;

// Graphite obsidian palette inspired by ITACHI (Win32 COLORREF is 0x00BBGGRR).
pub(super) const SET_BG_COLOR: u32 = 0x000F_0D0B; // #0b0d0f graphite surface
pub(super) const SET_TOP_COLOR: u32 = 0x001E_1915; // #15191e elevated pill
pub(super) const SET_PANEL_COLOR: u32 = 0x000B_0907; // #07090b recessed well
pub(super) const SET_BORDER_COLOR: u32 = 0x003A_312A; // #2a313a hairline border
pub(super) const SET_TEXT_COLOR: u32 = 0x00F9_F6F1; // #f1f6f9 ice primary ink
pub(super) const SET_TEXT2_COLOR: u32 = 0x00BE_B4A7; // #a7b4be mist secondary ink
pub(super) const SET_ON_LIGHT_COLOR: u32 = 0x000F_0D0B; // #0b0d0f dark ink on ice pill
pub(super) const SET_SKY_COLOR: u32 = 0x00ED_DB80; // #80dbed optical signal cyan
pub(super) const SET_ICE_COLOR: u32 = 0x00ED_DB80; // #80dbed accent cyan
pub(super) const SET_AMBER_COLOR: u32 = 0x005C_B8F5; // #f5b85c warm amber


#[derive(Debug, Clone)]
pub enum UiCommand {
    ToggleMode(ControlMode),
    ToggleLive,
    StartPtt,
    StopAll,
    QuitApp,
    OpenSettings,
    SubmitText(String),
    SaveConfig(Box<BuddyConfig>),
}

/// Visual state mirrored on the overlay UI thread.
#[derive(Debug, Clone)]
pub struct OverlayState {
    pub orch_state: OrchestratorState,
    pub control_mode: ControlMode,
    pub voice_mode: VoiceMode,
    pub safety_preset: SafetyPreset,
    pub status_text: String,
    pub cursor_pos: Option<(f32, f32)>,
    pub cursor_visible: bool,
    pub target_mark: Option<(RectPx, String)>,
    pub target_mark_started: Option<Instant>,
    pub pulse_origin: Option<(f32, f32, Instant)>,
    pub live_active: bool,
    pub fxsound_warning: bool,
    pub config: BuddyConfig,
    pub mic_devices: Vec<AudioDeviceInfo>,
    pub speaker_devices: Vec<AudioDeviceInfo>,
    pub hovered_bar_btn: Option<usize>,
    pub mic_level_src: Option<Arc<AtomicU32>>,
    pub wave_phase: f32,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            orch_state: OrchestratorState::Idle,
            control_mode: ControlMode::Smart,
            voice_mode: VoiceMode::PushToTalk,
            safety_preset: SafetyPreset::Personal,
            status_text: "Sẵn sàng".to_string(),
            cursor_pos: None,
            cursor_visible: false,
            target_mark: None,
            target_mark_started: None,
            pulse_origin: None,
            live_active: false,
            fxsound_warning: false,
            config: BuddyConfig::default(),
            mic_devices: Vec::new(),
            speaker_devices: Vec::new(),
            hovered_bar_btn: None,
            mic_level_src: None,
            wave_phase: 0.0,
        }
    }
}

pub(super) enum OverlayMsg {
    SetState(OrchestratorState, String),
    SetMode(ControlMode),
    SetLive(bool),
    SetCursor(f32, f32, bool),
    SetMark(Option<(RectPx, String)>),
    PulseClick(f32, f32),
    SetConfig(Box<BuddyConfig>),
    SetAudioDevices(Vec<AudioDeviceInfo>, Vec<AudioDeviceInfo>),
    SetMicLevelSource(Option<Arc<AtomicU32>>),
    OpenSettings,
    ClearVisuals,
}

/// Thread-safe handle driving the dedicated `"buddy-overlay"` STA UI thread.
pub struct OverlayHandle {
    tx: mpsc::Sender<OverlayMsg>,
    wake_hwnd: isize,
    thread: Option<JoinHandle<()>>,
}

impl OverlayHandle {
    pub fn spawn(initial_config: BuddyConfig) -> Result<(Self, mpsc::Receiver<UiCommand>)> {
        let (msg_tx, msg_rx) = mpsc::channel::<OverlayMsg>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<UiCommand>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<isize>>();

        let thread = thread::Builder::new()
            .name("buddy-overlay".into())
            .spawn(move || run_overlay_thread(initial_config, msg_rx, cmd_tx, ready_tx))
            .map_err(|e| BuddyError::Overlay(format!("spawn overlay thread failed: {e}")))?;

        let wake_hwnd = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| BuddyError::Overlay("overlay thread timed out starting".into()))??;

        Ok((
            Self {
                tx: msg_tx,
                wake_hwnd,
                thread: Some(thread),
            },
            cmd_rx,
        ))
    }

    pub fn set_state(&self, orch: OrchestratorState, status: impl Into<String>) {
        self.send(OverlayMsg::SetState(orch, status.into()));
    }

    pub fn set_mode(&self, mode: ControlMode) {
        self.send(OverlayMsg::SetMode(mode));
    }

    pub fn set_live(&self, active: bool) {
        self.send(OverlayMsg::SetLive(active));
    }

    pub fn set_cursor(&self, x: f32, y: f32, visible: bool) {
        self.send(OverlayMsg::SetCursor(x, y, visible));
    }

    pub fn set_mark(&self, rect: Option<RectPx>, label: impl Into<String>) {
        self.send(OverlayMsg::SetMark(rect.map(|r| (r, label.into()))));
    }

    pub fn pulse_click(&self, x: f32, y: f32) {
        self.send(OverlayMsg::PulseClick(x, y));
    }

    pub fn set_config(&self, cfg: BuddyConfig) {
        self.send(OverlayMsg::SetConfig(Box::new(cfg)));
    }

    pub fn set_audio_devices(
        &self,
        mics: Vec<AudioDeviceInfo>,
        speakers: Vec<AudioDeviceInfo>,
    ) {
        self.send(OverlayMsg::SetAudioDevices(mics, speakers));
    }

    pub fn set_mic_level_source(&self, level: Option<Arc<AtomicU32>>) {
        self.send(OverlayMsg::SetMicLevelSource(level));
    }

    pub fn open_settings(&self) {
        self.send(OverlayMsg::OpenSettings);
    }

    pub fn clear_visuals(&self) {
        self.send(OverlayMsg::ClearVisuals);
    }

    pub fn close(mut self) {
        self.shutdown_inner();
    }

    fn send(&self, msg: OverlayMsg) {
        let _ = self.tx.send(msg);
        unsafe {
            let _ = PostMessageW(
                Some(HWND(self.wake_hwnd as *mut _)),
                WM_APP_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    fn shutdown_inner(&mut self) {
        if self.wake_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.wake_hwnd as *mut _)),
                    WM_APP_QUIT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        self.wake_hwnd = 0;
    }
}

impl Drop for OverlayHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

#[derive(Clone, Copy)]
pub(super) struct HitButton {
    pub(super) rect: D2D_RECT_F,
    pub(super) action: BarAction,
}

#[derive(Clone, Copy)]
pub(super) enum BarAction {
    Smart,
    Drive,
    Guide,
    Ask,
    Ptt,
    Live,
    Stop,
    Settings,
}

#[derive(Clone, Copy)]
pub(super) struct UiRect {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SheetMode {
    Hidden,
    Ask,
    Reply,
}

pub(super) struct SheetCtrls {
    pub(super) hwnd: HWND,
    pub(super) title: HWND,
    pub(super) edit: HWND,
    pub(super) reply_box: HWND,
    pub(super) send_btn: HWND,
    pub(super) close_btn: HWND,
    pub(super) copy_btn: HWND,
    pub(super) bg_brush: HBRUSH,
    pub(super) panel_brush: HBRUSH,
    pub(super) ui_font: HFONT,
    pub(super) bold_font: HFONT,
    pub(super) mode: SheetMode,
    pub(super) prev_fg: HWND,
}

pub(super) struct SettingsCtrls {
    pub(super) hwnd: HWND,
    pub(super) preset: HWND,
    pub(super) control: HWND,
    pub(super) voice: HWND,
    pub(super) url: HWND,
    pub(super) key_env: HWND,
    pub(super) tts: HWND,
    pub(super) mic: HWND,
    pub(super) speaker: HWND,
    pub(super) fx_warn: HWND,
    pub(super) bg_brush: HBRUSH,
    pub(super) panel_brush: HBRUSH,
    pub(super) font: HFONT,
}

struct OverlayApp {
    state: OverlayState,
    scale: f32,
    virt_origin: (i32, i32),
    overlay_hwnd: HWND,
    bar_hwnd: HWND,
    gpu: GpuStack,
    overlay_layer: CompLayer,
    bar_layer: CompLayer,
    bar_buttons: Vec<HitButton>,
    cursor_current: Option<(f32, f32)>,
    anim_running: bool,
    msg_rx: mpsc::Receiver<OverlayMsg>,
    cmd_tx: mpsc::Sender<UiCommand>,
    settings: Option<SettingsCtrls>,
    sheet: Option<SheetCtrls>,
}
