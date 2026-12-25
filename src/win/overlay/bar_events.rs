use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, GetWindowLongPtrW, GWLP_USERDATA, HTCAPTION, MA_NOACTIVATE, PostQuitMessage,
    SendMessageW, WM_COMMAND, WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOVE, WM_NCLBUTTONDOWN, WM_RBUTTONUP,
};

use crate::types::ControlMode;

use super::{
    BarAction, IDM_TRAY_ASK, IDM_TRAY_LIVE, IDM_TRAY_PTT, IDM_TRAY_QUIT, IDM_TRAY_RESET_BAR,
    IDM_TRAY_SETTINGS, IDM_TRAY_STOP, OverlayApp, UiCommand, WM_APP_QUIT, WM_APP_TRAY, WM_APP_WAKE,
};

impl OverlayApp {
    pub(super) fn handle_bar_click(&mut self, x: f32, y: f32) -> bool {
        let hit = self.bar_buttons.iter().find(|btn| {
            x >= btn.rect.left && x <= btn.rect.right && y >= btn.rect.top && y <= btn.rect.bottom
        });
        let Some(action) = hit.map(|b| b.action) else {
            return false;
        };
        match action {
            BarAction::Ask => {
                self.toggle_ask_sheet();
            }
            BarAction::Smart => {
                let _ = self.cmd_tx.send(UiCommand::ToggleMode(ControlMode::Smart));
            }
            BarAction::Drive => {
                let _ = self.cmd_tx.send(UiCommand::ToggleMode(ControlMode::Drive));
            }
            BarAction::Guide => {
                let _ = self.cmd_tx.send(UiCommand::ToggleMode(ControlMode::Guide));
            }
            BarAction::Ptt => {
                let _ = self.cmd_tx.send(UiCommand::StartPtt);
            }
            BarAction::Live => {
                let _ = self.cmd_tx.send(UiCommand::ToggleLive);
            }
            BarAction::Stop => {
                let _ = self.cmd_tx.send(UiCommand::StopAll);
            }
            BarAction::Settings => {
                let _ = self.cmd_tx.send(UiCommand::OpenSettings);
            }
        }
        true
    }
}

pub(super) unsafe extern "system" fn bar_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayApp };
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    if !ptr.is_null() {
        let app = unsafe { &mut *ptr };
        match msg {
            WM_APP_WAKE => {
                app.drain_messages();
                return LRESULT(0);
            }
            WM_APP_QUIT => {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (lparam.0 & 0xFFFF) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                if !app.handle_bar_click(x, y) {
                    // Allow dragging the floating pill by its non-button background.
                    unsafe {
                        let _ = SendMessageW(
                            hwnd,
                            WM_NCLBUTTONDOWN,
                            Some(WPARAM(HTCAPTION as usize)),
                            Some(LPARAM(0)),
                        );
                    }
                }
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut tme) };

                let x = (lparam.0 & 0xFFFF) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let hit = app.bar_buttons.iter().position(|b| {
                    x >= b.rect.left && x <= b.rect.right && y >= b.rect.top && y <= b.rect.bottom
                });
                if hit != app.state.hovered_bar_btn {
                    app.state.hovered_bar_btn = hit;
                    app.render_bar();
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                if app.state.hovered_bar_btn.is_some() {
                    app.state.hovered_bar_btn = None;
                    app.render_bar();
                }
                return LRESULT(0);
            }
            WM_RBUTTONUP => {
                app.show_tray_popup_menu();
                return LRESULT(0);
            }
            WM_APP_TRAY => {
                let evt = (lparam.0 & 0xFFFF) as u32;
                match evt {
                    WM_LBUTTONUP => {
                        app.toggle_ask_sheet();
                    }
                    WM_RBUTTONUP => {
                        app.show_tray_popup_menu();
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_COMMAND => {
                match wparam.0 & 0xFFFF {
                    IDM_TRAY_ASK => app.toggle_ask_sheet(),
                    IDM_TRAY_PTT => {
                        let _ = app.cmd_tx.send(UiCommand::StartPtt);
                    }
                    IDM_TRAY_LIVE => {
                        let _ = app.cmd_tx.send(UiCommand::ToggleLive);
                    }
                    IDM_TRAY_STOP => {
                        let _ = app.cmd_tx.send(UiCommand::StopAll);
                    }
                    IDM_TRAY_SETTINGS => app.open_or_show_settings(),
                    IDM_TRAY_RESET_BAR => app.reset_bar_position(),
                    IDM_TRAY_QUIT => {
                        let _ = app.cmd_tx.send(UiCommand::QuitApp);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP => return LRESULT(0),
            WM_MOVE => {
                app.reposition_sheet();
                return LRESULT(0);
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
