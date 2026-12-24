use std::sync::mpsc;
use std::time::Instant;

use windows::Win32::Foundation::{COLORREF, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, IsChild, KillTimer, LoadCursorW,
    LWA_ALPHA, MSG, PostMessageW, RegisterClassExW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetTimer,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WM_KEYDOWN, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::types::{BuddyConfig, BuddyError, OrchestratorState, Result};

use super::d2d::{CompLayer, GpuStack, should_auto_show_reply_sheet};
use super::render_bar::bar_wndproc;
use super::render_overlay::overlay_wndproc;
use super::settings::settings_wndproc;
use super::sheet::sheet_wndproc;
use super::{
    ANIM_INTERVAL_MS, ANIM_TIMER_ID, BAR_H_DIP, BAR_W_DIP, MARK_ARRIVE_DURATION, OverlayApp,
    OverlayMsg, OverlayState, PULSE_DURATION, SheetMode, UiCommand, WM_APP_SHEET_CANCEL,
    WM_APP_SHEET_SUBMIT,
};

pub(super) fn run_overlay_thread(
    initial_config: BuddyConfig,
    msg_rx: mpsc::Receiver<OverlayMsg>,
    cmd_tx: mpsc::Sender<UiCommand>,
    ready_tx: mpsc::Sender<Result<isize>>,
) {
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let uninit = com_hr.is_ok();
    let app_res = build_overlay_app(initial_config, msg_rx, cmd_tx);
    let mut app = match app_res {
        Ok(a) => {
            let _ = ready_tx.send(Ok(a.bar_hwnd.0 as isize));
            a
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            if uninit {
                unsafe { CoUninitialize() };
            }
            return;
        }
    };

    let app_ptr = (&mut *app) as *mut OverlayApp as isize;
    unsafe {
        SetWindowLongPtrW(app.overlay_hwnd, GWLP_USERDATA, app_ptr);
        SetWindowLongPtrW(app.bar_hwnd, GWLP_USERDATA, app_ptr);
    }

    app.render_bar();
    app.render_overlay();
    app.register_tray_icon();

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
        if ret <= 0 {
            break;
        }
        if msg.message == WM_KEYDOWN {
            let vk = (msg.wParam.0 & 0xFFFF) as u16;
            if let Some(sh) = &app.sheet
                && sh.mode != SheetMode::Hidden
                && (msg.hwnd == sh.hwnd || unsafe { IsChild(sh.hwnd, msg.hwnd).as_bool() })
            {
                if vk == VK_ESCAPE.0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(sh.hwnd),
                            WM_APP_SHEET_CANCEL,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    continue;
                }
                if vk == VK_RETURN.0 && sh.mode == SheetMode::Ask {
                    unsafe {
                        let _ = PostMessageW(
                            Some(sh.hwnd),
                            WM_APP_SHEET_SUBMIT,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                    continue;
                }
            }
            if let Some(st) = &app.settings
                && (msg.hwnd == st.hwnd || unsafe { IsChild(st.hwnd, msg.hwnd).as_bool() })
                && vk == VK_ESCAPE.0
            {
                unsafe {
                    let _ = ShowWindow(st.hwnd, SW_HIDE);
                }
                continue;
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    app.remove_tray_icon();
    app.stop_anim_timer();
    if let Some(sh) = app.sheet.take() {
        unsafe {
            let _ = DestroyWindow(sh.hwnd);
            let _ = DeleteObject(HGDIOBJ(sh.bg_brush.0));
            let _ = DeleteObject(HGDIOBJ(sh.panel_brush.0));
            let _ = DeleteObject(HGDIOBJ(sh.ui_font.0));
            let _ = DeleteObject(HGDIOBJ(sh.bold_font.0));
        }
    }
    if let Some(s) = app.settings.take() {
        unsafe {
            let _ = DestroyWindow(s.hwnd);
            let _ = DeleteObject(HGDIOBJ(s.bg_brush.0));
            let _ = DeleteObject(HGDIOBJ(s.panel_brush.0));
            let _ = DeleteObject(HGDIOBJ(s.font.0));
        }
    }
    unsafe {
        SetWindowLongPtrW(app.overlay_hwnd, GWLP_USERDATA, 0);
        SetWindowLongPtrW(app.bar_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(app.overlay_hwnd);
        let _ = DestroyWindow(app.bar_hwnd);
    }
    drop(app);
    if uninit {
        unsafe { CoUninitialize() };
    }
}

fn build_overlay_app(
    initial_config: BuddyConfig,
    msg_rx: mpsc::Receiver<OverlayMsg>,
    cmd_tx: mpsc::Sender<UiCommand>,
) -> Result<Box<OverlayApp>> {
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    let scale = dpi / 96.0;
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };

    let overlay_class = w!("BuddyOverlayClickThrough");
    let bar_class = w!("BuddyCommandBar");
    let settings_class = w!("BuddySettingsWindow");
    let sheet_class = w!("BuddySheetWindow");
    unsafe {
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: overlay_class,
            ..Default::default()
        });
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: bar_class,
            ..Default::default()
        });
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: settings_class,
            ..Default::default()
        });
        let _ = RegisterClassExW(&WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(sheet_wndproc),
            hInstance: hinstance.into(),
            hCursor: cursor,
            lpszClassName: sheet_class,
            ..Default::default()
        });
    }

    let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
    let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
    let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) }.max(1);
    let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) }.max(1);

    let overlay_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            overlay_class,
            w!("Buddy Overlay"),
            WS_POPUP,
            vx,
            vy,
            vw,
            vh,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| BuddyError::Overlay(format!("overlay CreateWindowExW failed: {e}")))?
    };
    let _ = unsafe { SetLayeredWindowAttributes(overlay_hwnd, COLORREF(0), 255, LWA_ALPHA) };
    let _ = unsafe { SetWindowDisplayAffinity(overlay_hwnd, WDA_EXCLUDEFROMCAPTURE) };

    let bar_w = (BAR_W_DIP * scale).round() as i32;
    let bar_h = (BAR_H_DIP * scale).round() as i32;
    let mut work = RECT::default();
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            Default::default(),
        )
    };
    let bar_x = work.left + ((work.right - work.left) - bar_w) / 2;
    let bar_y = work.top + (12.0 * scale).round() as i32;

    let bar_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            bar_class,
            w!("Buddy Bar"),
            WS_POPUP,
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            None,
            None,
            Some(hinstance.into()),
            None,
        )
        .map_err(|e| BuddyError::Overlay(format!("bar CreateWindowExW failed: {e}")))?
    };
    let _ = unsafe { SetWindowDisplayAffinity(bar_hwnd, WDA_EXCLUDEFROMCAPTURE) };

    let gpu = GpuStack::new(scale)?;
    let overlay_layer = CompLayer::new(&gpu.dcomp, overlay_hwnd, vw as u32, vh as u32)?;
    let bar_layer = CompLayer::new(&gpu.dcomp, bar_hwnd, bar_w as u32, bar_h as u32)?;

    unsafe {
        let _ = ShowWindow(overlay_hwnd, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(bar_hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            overlay_hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        let _ = SetWindowPos(
            bar_hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }

    let state = OverlayState {
        control_mode: initial_config.control_mode,
        voice_mode: initial_config.voice_mode,
        safety_preset: initial_config.safety_preset,
        config: initial_config,
        ..OverlayState::default()
    };

    Ok(Box::new(OverlayApp {
        state,
        scale,
        virt_origin: (vx, vy),
        overlay_hwnd,
        bar_hwnd,
        gpu,
        overlay_layer,
        bar_layer,
        bar_buttons: Vec::new(),
        cursor_current: None,
        anim_running: false,
        msg_rx,
        cmd_tx,
        settings: None,
        sheet: None,
    }))
}

impl OverlayApp {
    pub(super) fn drain_messages(&mut self) {
        let mut need_overlay = false;
        let mut need_bar = false;
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                OverlayMsg::SetState(orch, text) => {
                    self.state.orch_state = orch;
                    self.state.status_text = text.clone();
                    need_bar = true;
                    if matches!(
                        orch,
                        OrchestratorState::PttListening
                            | OrchestratorState::LiveActive
                            | OrchestratorState::Planning
                            | OrchestratorState::Acting
                    ) {
                        self.ensure_anim_timer();
                        if self.sheet.as_ref().is_some_and(|sh| sh.mode == SheetMode::Reply) {
                            self.hide_sheet(false);
                        }
                    } else if should_auto_show_reply_sheet(orch, &text) {
                        self.show_reply_sheet(&text);
                    }
                }
                OverlayMsg::SetMode(mode) => {
                    self.state.control_mode = mode;
                    self.state.config.control_mode = mode;
                    need_bar = true;
                }
                OverlayMsg::SetLive(active) => {
                    self.state.live_active = active;
                    need_bar = true;
                }
                OverlayMsg::SetCursor(x, y, visible) => {
                    self.state.cursor_pos = Some((x, y));
                    self.state.cursor_visible = visible;
                    if self.cursor_current.is_none() {
                        self.cursor_current = Some((x, y));
                    }
                    need_overlay = true;
                    if visible {
                        self.ensure_anim_timer();
                    }
                }
                OverlayMsg::SetMark(mark) => {
                    self.state.target_mark = mark;
                    self.state.target_mark_started =
                        self.state.target_mark.as_ref().map(|_| Instant::now());
                    need_overlay = true;
                    if self.state.target_mark.is_some() {
                        self.ensure_anim_timer();
                    }
                }
                OverlayMsg::PulseClick(x, y) => {
                    self.state.pulse_origin = Some((x, y, Instant::now()));
                    need_overlay = true;
                    self.ensure_anim_timer();
                }
                OverlayMsg::SetConfig(cfg) => {
                    let cfg = *cfg;
                    self.state.control_mode = cfg.control_mode;
                    self.state.voice_mode = cfg.voice_mode;
                    self.state.safety_preset = cfg.safety_preset;
                    self.state.config = cfg;
                    self.sync_settings_controls();
                    need_bar = true;
                }
                OverlayMsg::SetAudioDevices(mics, speakers) => {
                    self.state.fxsound_warning =
                        speakers.iter().any(|d| d.is_fxsound) || mics.iter().any(|d| d.is_fxsound);
                    self.state.mic_devices = mics;
                    self.state.speaker_devices = speakers;
                    self.sync_settings_controls();
                }
                OverlayMsg::SetMicLevelSource(src) => {
                    self.state.mic_level_src = src;
                    if self.state.mic_level_src.is_some() {
                        self.ensure_anim_timer();
                    }
                    need_bar = true;
                }
                OverlayMsg::OpenSettings => {
                    self.open_or_show_settings();
                }
                OverlayMsg::ClearVisuals => {
                    self.state.cursor_visible = false;
                    self.state.target_mark = None;
                    self.state.target_mark_started = None;
                    self.state.pulse_origin = None;
                    need_overlay = true;
                }
            }
        }
        if need_overlay {
            self.render_overlay();
        }
        if need_bar {
            self.render_bar();
            self.update_tray_tooltip();
        }
    }

    pub(super) fn ensure_anim_timer(&mut self) {
        if !self.anim_running {
            self.anim_running = true;
            let _ = unsafe { SetTimer(Some(self.overlay_hwnd), ANIM_TIMER_ID, ANIM_INTERVAL_MS, None) };
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_running {
            self.anim_running = false;
            let _ = unsafe { KillTimer(Some(self.overlay_hwnd), ANIM_TIMER_ID) };
        }
    }

    pub(super) fn tick_animation(&mut self) {
        let mut keep_going = false;
        let mut redraw_overlay = false;
        if let (Some((tx, ty)), Some((cx, cy))) = (self.state.cursor_pos, self.cursor_current) {
            let dx = tx - cx;
            let dy = ty - cy;
            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                self.cursor_current = Some((cx + dx * 0.35, cy + dy * 0.35));
                keep_going = true;
                redraw_overlay = true;
            } else {
                self.cursor_current = Some((tx, ty));
            }
        }
        if let Some((_, _, started)) = self.state.pulse_origin {
            if started.elapsed() < PULSE_DURATION {
                keep_going = true;
                redraw_overlay = true;
            } else {
                self.state.pulse_origin = None;
                redraw_overlay = true;
            }
        }
        if let Some(started) = self.state.target_mark_started {
            if self.state.target_mark.is_some() && started.elapsed() < MARK_ARRIVE_DURATION {
                keep_going = true;
                redraw_overlay = true;
            } else {
                self.state.target_mark_started = None;
            }
        }
        let bar_anim = matches!(
            self.state.orch_state,
            OrchestratorState::PttListening
                | OrchestratorState::LiveActive
                | OrchestratorState::Planning
                | OrchestratorState::Acting
        ) || self.state.mic_level_src.is_some();
        if bar_anim {
            self.state.wave_phase += 0.14;
            self.render_bar();
            keep_going = true;
        }
        if redraw_overlay {
            self.render_overlay();
        }
        if !keep_going {
            self.stop_anim_timer();
        }
    }


    pub(super) fn reset_bar_position(&mut self) {
        let bar_w = (BAR_W_DIP * self.scale).round() as i32;
        let bar_h = (BAR_H_DIP * self.scale).round() as i32;
        let mut work = RECT::default();
        let _ = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            )
        };
        let bar_x = work.left + ((work.right - work.left) - bar_w) / 2;
        let bar_y = work.top + (12.0 * self.scale).round() as i32;
        unsafe {
            let _ = SetWindowPos(
                self.bar_hwnd,
                Some(HWND_TOPMOST),
                bar_x,
                bar_y,
                bar_w,
                bar_h,
                SWP_NOACTIVATE,
            );
        }
        self.reposition_sheet();
    }
}
