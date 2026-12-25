use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Shell::{
    NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, MF_DISABLED, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
};
use windows::core::PCWSTR;

use crate::types::{ControlMode, OrchestratorState};

use super::win32_ui::to_wide;
use super::{
    IDM_TRAY_ASK, IDM_TRAY_HEADER, IDM_TRAY_LIVE, IDM_TRAY_PTT, IDM_TRAY_QUIT, IDM_TRAY_RESET_BAR,
    IDM_TRAY_SETTINGS, IDM_TRAY_STOP, OverlayApp, TRAY_ICON_ID, WM_APP_TRAY,
};

fn mode_vi(mode: ControlMode) -> &'static str {
    match mode {
        ControlMode::Smart => "Thông minh",
        ControlMode::Drive => "Tự lái",
        ControlMode::Guide => "Hướng dẫn",
    }
}

fn state_vi(state: OrchestratorState) -> &'static str {
    match state {
        OrchestratorState::Idle => "Sẵn sàng",
        OrchestratorState::PttListening => "Đang nghe",
        OrchestratorState::Planning => "Đang nghĩ",
        OrchestratorState::Acting => "Đang thao tác",
        OrchestratorState::Reviewing => "Chờ duyệt",
        OrchestratorState::LiveActive => "Live",
        OrchestratorState::Stopped => "Đã dừng",
    }
}

impl OverlayApp {
    pub(super) fn register_tray_icon(&self) {
        let tooltip = format!("Buddy ({})", mode_vi(self.state.control_mode));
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
            "Buddy ({} · {})",
            mode_vi(self.state.control_mode),
            state_vi(self.state.orch_state)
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

        let header_text = format!(
            "Buddy v{} · {}",
            env!("CARGO_PKG_VERSION"),
            mode_vi(self.state.control_mode)
        );
        unsafe {
            let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, IDM_TRAY_HEADER, PCWSTR(to_wide(&header_text).as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_ASK, PCWSTR(to_wide("Hỏi Buddy...").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_PTT, PCWSTR(to_wide("Nhấn để nói (Ctrl+Space)").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_LIVE, PCWSTR(to_wide("Bật/tắt Live (Ctrl+Shift+Space)").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_STOP, PCWSTR(to_wide("Dừng khẩn cấp (Esc)").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_SETTINGS, PCWSTR(to_wide("Cài đặt...").as_ptr()));
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_RESET_BAR, PCWSTR(to_wide("Đưa thanh về giữa").as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, IDM_TRAY_QUIT, PCWSTR(to_wide("Thoát Buddy").as_ptr()));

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
