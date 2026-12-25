use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, HWND_TOPMOST, IsWindow, SPI_GETWORKAREA, SW_HIDE, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow, SetWindowPos, SetWindowTextW,
    ShowWindow, SystemParametersInfoW,
};
use windows::core::{PCWSTR, w};

use super::sheet_window::create_sheet_window;
use super::win32_ui::{read_window_text, to_wide};
use super::{
    OverlayApp, SHEET_PROMPT_H_DIP, SHEET_REPLY_H_DIP, SHEET_W_DIP, SheetCtrls, SheetMode,
    UiCommand, UiRect,
};

impl OverlayApp {
    pub(super) fn toggle_ask_sheet(&mut self) {
        if self
            .sheet
            .as_ref()
            .is_some_and(|sh| sh.mode == SheetMode::Ask)
        {
            self.hide_sheet(true);
        } else {
            self.show_ask_sheet();
        }
    }

    fn ensure_sheet(&mut self) -> bool {
        if self.sheet.is_none()
            && let Ok(sh) = create_sheet_window(self.scale, self as *mut OverlayApp as isize)
        {
            self.sheet = Some(sh);
        }
        self.sheet.is_some()
    }

    fn anchor_sheet_rect(&self, width_dip: f32, height_dip: f32) -> UiRect {
        let px = |d: f32| -> i32 { (d * self.scale).round() as i32 };
        let sw = px(width_dip);
        let sh = px(height_dip);
        let mut bar_r = RECT::default();
        let _ = unsafe { GetWindowRect(self.bar_hwnd, &mut bar_r) };
        let mut work = RECT::default();
        let _ = unsafe {
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut work as *mut _ as *mut _),
                Default::default(),
            )
        };
        let cx = (bar_r.left + bar_r.right) / 2;
        let x = (cx - sw / 2).clamp(work.left + px(8.0), (work.right - sw - px(8.0)).max(work.left + px(8.0)));
        let gap = px(8.0);
        let below_y = bar_r.bottom + gap;
        let y = if below_y + sh <= work.bottom - px(8.0) {
            below_y
        } else {
            (bar_r.top - gap - sh).max(work.top + px(8.0))
        };
        UiRect { x, y, w: sw, h: sh }
    }

    fn layout_sheet_controls(sh: &SheetCtrls, mode: SheetMode, scale: f32, w: i32, h: i32) {
        let px = |d: f32| -> i32 { (d * scale).round() as i32 };
        let pad = px(14.0);
        let header_h = px(22.0);
        let close_w = px(58.0);
        let copy_w = px(74.0);
        let top_y = px(10.0);
        let inner_w = w - pad * 2;
        unsafe {
            let title_w = (inner_w - close_w - copy_w - px(16.0)).max(px(120.0));
            let _ = SetWindowPos(
                sh.title,
                None,
                pad,
                top_y,
                title_w,
                header_h,
                SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                sh.close_btn,
                None,
                w - pad - close_w,
                top_y - px(1.0),
                close_w,
                px(24.0),
                SWP_NOACTIVATE,
            );
            let _ = SetWindowPos(
                sh.copy_btn,
                None,
                w - pad - close_w - px(8.0) - copy_w,
                top_y - px(1.0),
                copy_w,
                px(24.0),
                SWP_NOACTIVATE,
            );
            let body_y = top_y + header_h + px(8.0);
            match mode {
                SheetMode::Ask => {
                    let send_w = px(64.0);
                    let edit_h = px(32.0);
                    let _ = SetWindowPos(
                        sh.edit,
                        None,
                        pad + px(8.0),
                        body_y + px(5.0),
                        inner_w - send_w - px(24.0),
                        edit_h - px(10.0),
                        SWP_NOACTIVATE,
                    );
                    let _ = SetWindowPos(
                        sh.send_btn,
                        None,
                        w - pad - send_w,
                        body_y,
                        send_w,
                        edit_h,
                        SWP_NOACTIVATE,
                    );
                    let _ = ShowWindow(sh.reply_box, SW_HIDE);
                    let _ = ShowWindow(sh.copy_btn, SW_HIDE);
                    let _ = ShowWindow(sh.edit, SW_SHOW);
                    let _ = ShowWindow(sh.send_btn, SW_SHOW);
                }
                SheetMode::Reply => {
                    let box_h = (h - body_y - px(14.0)).max(px(48.0));
                    let _ = SetWindowPos(
                        sh.reply_box,
                        None,
                        pad + px(10.0),
                        body_y + px(8.0),
                        inner_w - px(20.0),
                        box_h - px(16.0),
                        SWP_NOACTIVATE,
                    );
                    let _ = ShowWindow(sh.edit, SW_HIDE);
                    let _ = ShowWindow(sh.send_btn, SW_HIDE);
                    let _ = ShowWindow(sh.reply_box, SW_SHOW);
                    let _ = ShowWindow(sh.copy_btn, SW_SHOW);
                }
                SheetMode::Hidden => {}
            }
        }
    }

    pub(super) fn show_ask_sheet(&mut self) {
        if !self.ensure_sheet() {
            return;
        }
        let fg_now = unsafe { GetForegroundWindow() };
        let r = self.anchor_sheet_rect(SHEET_W_DIP, SHEET_PROMPT_H_DIP);
        let Some(sh) = self.sheet.as_mut() else {
            return;
        };
        if sh.mode == SheetMode::Hidden
            && !fg_now.0.is_null()
            && fg_now != sh.hwnd
            && fg_now != self.bar_hwnd
        {
            sh.prev_fg = fg_now;
        }
        sh.mode = SheetMode::Ask;
        unsafe {
            let _ = SetWindowTextW(sh.title, PCWSTR(to_wide("Hỏi Buddy").as_ptr()));
            let _ = SetWindowTextW(sh.edit, w!(""));
            let _ = SetWindowTextW(sh.close_btn, PCWSTR(to_wide("Hủy").as_ptr()));
            let _ = SetWindowPos(
                sh.hwnd,
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE,
            );
            Self::layout_sheet_controls(sh, SheetMode::Ask, self.scale, r.w, r.h);
            let _ = ShowWindow(sh.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(sh.hwnd);
            let _ = SetFocus(Some(sh.edit));
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(sh.hwnd), None, true);
        }
        self.render_bar();
    }

    pub(super) fn show_reply_sheet(&mut self, text: &str) {
        if !self.ensure_sheet() {
            return;
        }
        let r = self.anchor_sheet_rect(SHEET_W_DIP, SHEET_REPLY_H_DIP);
        let body = text.trim().replace("\r\n", "\n").replace('\n', "\r\n");
        let Some(sh) = self.sheet.as_mut() else {
            return;
        };
        sh.mode = SheetMode::Reply;
        sh.prev_fg = HWND::default();
        unsafe {
            let _ = SetWindowTextW(sh.title, PCWSTR(to_wide("Buddy").as_ptr()));
            let _ = SetWindowTextW(sh.reply_box, PCWSTR(to_wide(&body).as_ptr()));
            let _ = SetWindowTextW(sh.copy_btn, PCWSTR(to_wide("Sao chép").as_ptr()));
            let _ = SetWindowTextW(sh.close_btn, PCWSTR(to_wide("Đóng").as_ptr()));
            let _ = SetWindowPos(
                sh.hwnd,
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE,
            );
            Self::layout_sheet_controls(sh, SheetMode::Reply, self.scale, r.w, r.h);
            let _ = ShowWindow(sh.hwnd, SW_SHOWNOACTIVATE);
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(sh.hwnd), None, true);
        }
        self.render_bar();
    }

    pub(super) fn hide_sheet(&mut self, restore_focus: bool) {
        let Some(sh) = self.sheet.as_mut() else {
            return;
        };
        if sh.mode == SheetMode::Hidden {
            return;
        }
        sh.mode = SheetMode::Hidden;
        let prev = sh.prev_fg;
        sh.prev_fg = HWND::default();
        let sh_hwnd = sh.hwnd;
        unsafe {
            let _ = ShowWindow(sh_hwnd, SW_HIDE);
            if restore_focus
                && !prev.0.is_null()
                && prev != sh_hwnd
                && IsWindow(Some(prev)).as_bool()
            {
                let _ = SetForegroundWindow(prev);
            }
        }
        self.render_bar();
    }

    pub(super) fn submit_ask_sheet(&mut self) {
        let text = self
            .sheet
            .as_ref()
            .map(|sh| read_window_text(sh.edit))
            .unwrap_or_default();
        self.hide_sheet(true);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let _ = self.cmd_tx.send(UiCommand::SubmitText(trimmed.to_string()));
        }
    }

    pub(super) fn copy_reply_to_clipboard(&mut self) {
        let text = self
            .sheet
            .as_ref()
            .map(|sh| read_window_text(sh.reply_box))
            .unwrap_or_default();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }

        let wide = to_wide(trimmed);
        let byte_len = wide.len() * std::mem::size_of::<u16>();
        let copied_ok = unsafe {
            if OpenClipboard(None).is_ok() {
                let _ = EmptyClipboard();
                if let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
                    let ptr = GlobalLock(hglobal);
                    if !ptr.is_null() {
                        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast(), wide.len());
                        let _ = GlobalUnlock(hglobal);
                        let set_res = SetClipboardData(13, Some(windows::Win32::Foundation::HANDLE(hglobal.0)));
                        let _ = CloseClipboard();
                        set_res.is_ok()
                    } else {
                        let _ = CloseClipboard();
                        false
                    }
                } else {
                    let _ = CloseClipboard();
                    false
                }
            } else {
                false
            }
        };

        if copied_ok && let Some(sh) = &self.sheet {
            unsafe {
                let _ = SetWindowTextW(sh.copy_btn, PCWSTR(to_wide("Đã chép!").as_ptr()));
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(sh.hwnd), None, true);
            }
        }
    }

    pub(super) fn reposition_sheet(&mut self) {
        let Some(mode) = self.sheet.as_ref().map(|sh| sh.mode) else {
            return;
        };
        if mode == SheetMode::Hidden {
            return;
        }
        let h_dip = match mode {
            SheetMode::Ask => SHEET_PROMPT_H_DIP,
            SheetMode::Reply => SHEET_REPLY_H_DIP,
            SheetMode::Hidden => return,
        };
        let r = self.anchor_sheet_rect(SHEET_W_DIP, h_dip);
        if let Some(sh) = &self.sheet {
            unsafe {
                let _ = SetWindowPos(
                    sh.hwnd,
                    Some(HWND_TOPMOST),
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    SWP_NOACTIVATE,
                );
            }
        }
    }
}

