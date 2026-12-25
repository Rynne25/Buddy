use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, CB_SETCURSEL, HWND_TOPMOST, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetWindowPos, SetWindowTextW, ShowWindow,
};
use windows::core::PCWSTR;

use crate::types::{ControlMode, SafetyPreset, VoiceMode};

use super::settings_window::create_settings_window;
use super::win32_ui::{
    combo_sel, populate_device_combo, read_window_text, selected_device_name, to_wide,
};
use super::{OverlayApp, UiCommand};

impl OverlayApp {
    pub(super) fn open_or_show_settings(&mut self) {
        if self.settings.is_none()
            && let Ok(ctrls) = create_settings_window(self.scale, self as *mut OverlayApp as isize)
        {
            self.settings = Some(ctrls);
        }
        self.sync_settings_controls();
        if let Some(s) = &self.settings {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    s.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub(super) fn sync_settings_controls(&self) {
        let Some(s) = &self.settings else {
            return;
        };
        let preset_idx = match self.state.config.safety_preset {
            SafetyPreset::Careful => 0,
            SafetyPreset::Personal => 1,
            SafetyPreset::Free => 2,
        };
        let control_idx = match self.state.config.control_mode {
            ControlMode::Smart => 0,
            ControlMode::Drive => 1,
            ControlMode::Guide => 2,
        };
        let voice_idx = match self.state.config.voice_mode {
            VoiceMode::PushToTalk => 0,
            VoiceMode::Live => 1,
        };
        unsafe {
            SendMessageW(s.preset, CB_SETCURSEL, Some(WPARAM(preset_idx)), Some(LPARAM(0)));
            SendMessageW(s.control, CB_SETCURSEL, Some(WPARAM(control_idx)), Some(LPARAM(0)));
            SendMessageW(s.voice, CB_SETCURSEL, Some(WPARAM(voice_idx)), Some(LPARAM(0)));
            let _ = SetWindowTextW(s.url, PCWSTR(to_wide(&self.state.config.aistudio_url).as_ptr()));
            let key_env = self.state.config.api_key_env.as_deref().unwrap_or("");
            let _ = SetWindowTextW(s.key_env, PCWSTR(to_wide(key_env).as_ptr()));
            SendMessageW(
                s.tts,
                BM_SETCHECK,
                Some(WPARAM(usize::from(self.state.config.tts_enabled))),
                Some(LPARAM(0)),
            );
            populate_device_combo(
                s.mic,
                &self.state.mic_devices,
                self.state.config.mic_device_name.as_deref(),
            );
            populate_device_combo(
                s.speaker,
                &self.state.speaker_devices,
                self.state.config.speaker_device_name.as_deref(),
            );
            let warn = if self.state.fxsound_warning {
                "Cảnh báo: Đang bật FxSound — dễ dội âm khi Live (đã giảm âm tạm)."
            } else {
                ""
            };
            let _ = SetWindowTextW(s.fx_warn, PCWSTR(to_wide(warn).as_ptr()));
        }
    }

    pub(super) fn save_settings_and_hide(&mut self) {
        let Some(s) = &self.settings else {
            return;
        };
        let mut cfg = self.state.config.clone();
        cfg.safety_preset = match combo_sel(s.preset) {
            0 => SafetyPreset::Careful,
            2 => SafetyPreset::Free,
            _ => SafetyPreset::Personal,
        };
        cfg.control_mode = match combo_sel(s.control) {
            1 => ControlMode::Drive,
            2 => ControlMode::Guide,
            _ => ControlMode::Smart,
        };
        cfg.voice_mode = match combo_sel(s.voice) {
            1 => VoiceMode::Live,
            _ => VoiceMode::PushToTalk,
        };
        let url = read_window_text(s.url);
        if !url.trim().is_empty() {
            cfg.aistudio_url = url.trim().to_string();
        }
        let key_env = read_window_text(s.key_env);
        cfg.api_key_env = (!key_env.trim().is_empty()).then(|| key_env.trim().to_string());
        cfg.tts_enabled =
            unsafe { SendMessageW(s.tts, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 } != 0;
        cfg.mic_device_name = selected_device_name(s.mic, &self.state.mic_devices);
        cfg.speaker_device_name = selected_device_name(s.speaker, &self.state.speaker_devices);

        self.state.control_mode = cfg.control_mode;
        self.state.voice_mode = cfg.voice_mode;
        self.state.safety_preset = cfg.safety_preset;
        self.state.config = cfg.clone();
        unsafe {
            let _ = ShowWindow(s.hwnd, SW_HIDE);
        }
        let _ = self.cmd_tx.send(UiCommand::SaveConfig(Box::new(cfg)));
        self.render_bar();
    }
}

