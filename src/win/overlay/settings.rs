use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, HDC, HGDIOBJ, PAINTSTRUCT,
    SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, CB_SETCURSEL, CreateWindowExW, DefWindowProcW,
    GetWindowLongPtrW, GWLP_USERDATA, HMENU, HWND_TOPMOST, SPI_GETWORKAREA, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, SystemParametersInfoW, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM, WM_NCCREATE, WM_PAINT, WS_CHILD,
    WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::types::{BuddyError, ControlMode, Result, SafetyPreset, VoiceMode};

use super::win32_ui::{
    add_combo, add_edit, add_owner_button, add_set_label, apply_opensky_dwm_chrome, combo_sel,
    create_ui_font, draw_rounded_frame, paint_pill_button, populate_device_combo, read_window_text,
    selected_device_name, set_ctrl_font, to_wide,
};
use super::{
    OverlayApp, SET_AMBER_COLOR, SET_BG_COLOR, SET_BORDER_COLOR, SET_CLOSE, SET_CONTROL,
    SET_FX_WARN, SET_KEY_ENV, SET_MIC, SET_PANEL_COLOR, SET_PRESET, SET_SAVE, SET_SKY_COLOR,
    SET_SPEAKER, SET_TEXT_COLOR, SET_TTS, SET_URL, SET_VOICE, SettingsCtrls, UiCommand, UiRect,
};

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
                "Warning: FxSound detected — loopback echo risk (soft-mute active)"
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

fn create_settings_window(scale: f32, app_ptr: isize) -> Result<SettingsCtrls> {
    let px = |d: f32| -> i32 { (d * scale).round() as i32 };
    let win_w = px(404.0);
    let win_h = px(422.0);
    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            Default::default(),
        )
    };
    let pos_x = work.left + ((work.right - work.left) - win_w) / 2;
    let pos_y = work.top + px(68.0);
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("BuddySettingsWindow"),
            w!("Buddy Settings"),
            WS_POPUP | WS_CLIPCHILDREN,
            pos_x,
            pos_y,
            win_w,
            win_h,
            None,
            None,
            Some(hinstance.into()),
            Some(app_ptr as *mut _),
        )
        .map_err(|e| BuddyError::Overlay(format!("settings CreateWindowExW failed: {e}")))?
    };
    apply_opensky_dwm_chrome(hwnd);

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(SET_BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(SET_PANEL_COLOR)) };
    let font = create_ui_font(px(13.0), false);
    let bold_font = create_ui_font(px(14.0), true);

    let pad = px(18.0);
    let lbl_w = px(124.0);
    let fld_x = pad + lbl_w + px(8.0);
    let fld_w = win_w - fld_x - pad;
    let row_h = px(24.0);

    add_set_label(
        hwnd,
        "Buddy Settings",
        UiRect {
            x: px(22.0),
            y: px(12.0),
            w: px(200.0),
            h: px(24.0),
        },
        bold_font,
        0,
    );

    let mut y = px(56.0);
    add_set_label(hwnd, "Safety preset", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let preset = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(120.0) },
        font,
        SET_PRESET,
        &["Careful", "Personal", "Free"],
    );
    y += px(34.0);

    add_set_label(hwnd, "Control mode", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let control = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(120.0) },
        font,
        SET_CONTROL,
        &["Smart", "Drive", "Guide"],
    );
    y += px(34.0);

    add_set_label(hwnd, "Voice mode", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let voice = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(100.0) },
        font,
        SET_VOICE,
        &["PushToTalk", "Live"],
    );
    y += px(34.0);

    add_set_label(hwnd, "AIStudio2API URL", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let url = add_edit(hwnd, UiRect { x: fld_x, y, w: fld_w, h: row_h }, font, SET_URL);
    y += px(34.0);

    add_set_label(hwnd, "API key env var", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let key_env = add_edit(hwnd, UiRect { x: fld_x, y, w: fld_w, h: row_h }, font, SET_KEY_ENV);
    y += px(46.0);

    let tts = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Enable TTS voice replies"),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            pad,
            y,
            win_w - pad * 2,
            row_h,
            Some(hwnd),
            Some(HMENU(SET_TTS as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(tts, font);
    y += px(34.0);

    add_set_label(hwnd, "Microphone", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let mic = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(140.0) },
        font,
        SET_MIC,
        &["System default"],
    );
    y += px(34.0);

    add_set_label(hwnd, "Speaker", UiRect { x: pad, y, w: lbl_w, h: row_h }, font, 0);
    let speaker = add_combo(
        hwnd,
        UiRect { x: fld_x, y, w: fld_w, h: px(140.0) },
        font,
        SET_SPEAKER,
        &["System default"],
    );
    y += px(36.0);

    let fx_warn = add_set_label(
        hwnd,
        "",
        UiRect { x: pad, y, w: win_w - pad * 2, h: px(22.0) },
        font,
        SET_FX_WARN,
    );
    y += px(26.0);

    let btn_w = (win_w - pad * 2 - px(10.0)) / 2;
    add_owner_button(
        hwnd,
        "Close",
        UiRect { x: pad, y, w: btn_w, h: px(32.0) },
        font,
        SET_CLOSE,
    );
    add_owner_button(
        hwnd,
        "Save",
        UiRect { x: pad + btn_w + px(10.0), y, w: btn_w, h: px(32.0) },
        font,
        SET_SAVE,
    );
    let _ = unsafe { DeleteObject(HGDIOBJ(bold_font.0)) };

    Ok(SettingsCtrls {
        hwnd,
        preset,
        control,
        voice,
        url,
        key_env,
        tts,
        mic,
        speaker,
        fx_warn,
        bg_brush,
        panel_brush,
        font,
    })
}

pub(super) unsafe extern "system" fn settings_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe {
            &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW)
        };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayApp };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let app = unsafe { &mut *ptr };

    match msg {
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                SET_SAVE => app.save_settings_and_hide(),
                SET_CLOSE => unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                },
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            if let Some(s) = &app.settings {
                let hdc = HDC(wparam.0 as *mut _);
                let ctrl = HWND(lparam.0 as *mut _);
                unsafe {
                    let fg = if ctrl == s.fx_warn {
                        SET_AMBER_COLOR
                    } else {
                        SET_TEXT_COLOR
                    };
                    SetTextColor(hdc, COLORREF(fg));
                    SetBkColor(hdc, COLORREF(SET_BG_COLOR));
                }
                return LRESULT(s.bg_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLOREDIT => {
            if let Some(s) = &app.settings {
                let hdc = HDC(wparam.0 as *mut _);
                unsafe {
                    SetTextColor(hdc, COLORREF(SET_TEXT_COLOR));
                    SetBkColor(hdc, COLORREF(SET_PANEL_COLOR));
                }
                return LRESULT(s.panel_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            let id = dis.CtlID as usize;
            let label = if id == SET_SAVE { "Save" } else { "Close" };
            paint_pill_button(dis, app.scale, id == SET_SAVE, label);
            LRESULT(1)
        }
        WM_PAINT => {
            if let Some(s) = &app.settings {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let mut client = RECT::default();
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client)
                };
                let px = |d: f32| -> i32 { (d * app.scale).round() as i32 };
                let card1 = RECT {
                    left: px(10.0),
                    top: px(46.0),
                    right: client.right - px(10.0),
                    bottom: px(228.0),
                };
                let card2 = RECT {
                    left: px(10.0),
                    top: px(236.0),
                    right: client.right - px(10.0),
                    bottom: px(348.0),
                };
                let accent = RECT {
                    left: px(14.0),
                    top: px(15.0),
                    right: px(17.5),
                    bottom: px(33.0),
                };
                unsafe {
                    let _ = FillRect(hdc, &ps.rcPaint, s.bg_brush);
                    draw_rounded_frame(hdc, accent, SET_SKY_COLOR, SET_SKY_COLOR, px(2.0));
                    draw_rounded_frame(hdc, card1, SET_BG_COLOR, SET_BORDER_COLOR, px(12.0));
                    draw_rounded_frame(hdc, card2, SET_BG_COLOR, SET_BORDER_COLOR, px(12.0));
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            // Hide instead of destroying or activating another window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
