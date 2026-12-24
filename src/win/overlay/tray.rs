use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Shell::{
    NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::PCWSTR;

use super::win32_ui::to_wide;
use super::{
    IDM_TRAY_ASK, IDM_TRAY_HEADER, IDM_TRAY_LIVE, IDM_TRAY_PTT, IDM_TRAY_QUIT, IDM_TRAY_RESET_BAR,
    IDM_TRAY_SETTINGS, IDM_TRAY_STOP, OverlayApp, TRAY_ICON_ID, WM_APP_TRAY,
};

impl OverlayApp {
    pub(super) fn register_tray_icon(&self) {
        let tooltip = format!("Buddy (Mode={:?})", self.state.control_mode);
        let wide_tip = to_wide(&tooltip);
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.bar_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            ..Default::default()
        };
        let copy_len = wide_tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    pub(super) fn update_tray_tooltip(&self) {
        let tooltip = format!(
            "Buddy (Mode={:?}, State={:?})",
            self.state.control_mode, self.state.orch_state
        );
        let wide_tip = to_wide(&tooltip);
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.bar_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        let copy_len = wide_tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub(super) fn remove_tray_icon(&self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.bar_hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    pub(super) fn show_tray_popup_menu(&self) {
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let mut pt = POINT::default();
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };

        let header_text = format!("Buddy v{} - {:?}", env!("CARGO_PKG_VERSION"), self.state.control_mode);
        unsafe {
            let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, IDM_TRAY_HEADER, PCWSTR(to_wide(&header_text).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_ASK, PCWSTR(to_wide("Ask Buddy...").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_PTT, PCWSTR(to_wide("Push-to-Talk (Ctrl+Space)").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_LIVE, PCWSTR(to_wide("Toggle Live (Ctrl+Shift+Space)").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_STOP, PCWSTR(to_wide("Stop / Esc").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_SETTINGS, PCWSTR(to_wide("Settings...").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_RESET_BAR, PCWSTR(to_wide("Center Bar").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_QUIT, PCWSTR(to_wide("Quit Buddy").as_ptr()));

            let _ = SetForegroundWindow(self.bar_hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                Some(0),
                self.bar_hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}
