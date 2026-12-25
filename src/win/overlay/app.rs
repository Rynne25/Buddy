use std::sync::mpsc;

use windows::Win32::Foundation::{COLORREF, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, IsChild, LoadCursorW, LWA_ALPHA, MSG,
    PostMessageW, RegisterClassExW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WDA_EXCLUDEFROMCAPTURE,
    WM_KEYDOWN, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::types::{BuddyConfig, BuddyError, Result};

use super::bar_events::bar_wndproc;
use super::d2d::{CompLayer, GpuStack};
use super::render_overlay::overlay_wndproc;
use super::settings_window::settings_wndproc;
use super::sheet_window::sheet_wndproc;
use super::{
    BAR_H_DIP, BAR_W_DIP, OverlayApp, OverlayMsg, OverlayState, SheetMode, UiCommand,
    WM_APP_SHEET_CANCEL, WM_APP_SHEET_SUBMIT,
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

