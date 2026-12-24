use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, EndPaint, FillRect, HDC, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GWLP_USERDATA, HMENU, HWND_TOPMOST,
    IsWindow, SPI_GETWORKAREA, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM,
    WM_NCCREATE, WM_PAINT, WS_CHILD, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::types::{BuddyError, Result};

use super::win32_ui::{
    add_edit, add_owner_button, add_set_label, apply_opensky_dwm_chrome, create_ui_font,
    draw_rounded_frame, paint_pill_button, read_window_text, set_ctrl_font, to_wide,
};
use super::{
    OverlayApp, SET_BG_COLOR, SET_BORDER_COLOR, SET_ICE_COLOR, SET_PANEL_COLOR, SET_TEXT_COLOR,
    SHEET_CLOSE, SHEET_COPY, SHEET_EDIT, SHEET_PROMPT_H_DIP, SHEET_REPLY_BOX, SHEET_REPLY_H_DIP,
    SHEET_SEND, SHEET_TITLE, SHEET_W_DIP, SheetCtrls, SheetMode, UiCommand, UiRect,
    WM_APP_SHEET_CANCEL, WM_APP_SHEET_SUBMIT,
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
        let close_w = px(62.0);
        let copy_w = px(62.0);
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
                    let send_w = px(68.0);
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
            let _ = SetWindowTextW(sh.title, PCWSTR(to_wide("Ask Buddy").as_ptr()));
            let _ = SetWindowTextW(sh.edit, w!(""));
            let _ = SetWindowTextW(sh.close_btn, PCWSTR(to_wide("Cancel").as_ptr()));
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
            let _ = SetWindowTextW(sh.close_btn, PCWSTR(to_wide("Close").as_ptr()));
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
                let _ = SetWindowTextW(sh.copy_btn, PCWSTR(to_wide("Copied!").as_ptr()));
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

fn create_sheet_window(scale: f32, app_ptr: isize) -> Result<SheetCtrls> {
    let px = |d: f32| -> i32 { (d * scale).round() as i32 };
    let win_w = px(SHEET_W_DIP);
    let win_h = px(SHEET_PROMPT_H_DIP);
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("BuddySheetWindow"),
            w!("Buddy"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            win_w,
            win_h,
            None,
            None,
            Some(hinstance.into()),
            Some(app_ptr as *mut _),
        )
        .map_err(|e| BuddyError::Overlay(format!("sheet CreateWindowExW failed: {e}")))?
    };
    apply_opensky_dwm_chrome(hwnd);

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(SET_BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(SET_PANEL_COLOR)) };
    let ui_font = create_ui_font(px(13.0), false);
    let bold_font = create_ui_font(px(13.5), true);

    let title = add_set_label(
        hwnd,
        "Ask Buddy",
        UiRect {
            x: px(14.0),
            y: px(10.0),
            w: px(320.0),
            h: px(22.0),
        },
        bold_font,
        SHEET_TITLE,
    );
    let edit = add_edit(
        hwnd,
        UiRect {
            x: px(22.0),
            y: px(45.0),
            w: px(340.0),
            h: px(22.0),
        },
        ui_font,
        SHEET_EDIT,
    );
    let reply_box = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VSCROLL
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                ),
            px(22.0),
            px(46.0),
            win_w - px(44.0),
            px(90.0),
            Some(hwnd),
            Some(HMENU(SHEET_REPLY_BOX as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(reply_box, ui_font);

    let send_btn = add_owner_button(
        hwnd,
        "Send",
        UiRect {
            x: win_w - px(82.0),
            y: px(40.0),
            w: px(68.0),
            h: px(32.0),
        },
        bold_font,
        SHEET_SEND,
    );
    let close_btn = add_owner_button(
        hwnd,
        "Close",
        UiRect {
            x: win_w - px(76.0),
            y: px(9.0),
            w: px(62.0),
            h: px(24.0),
        },
        ui_font,
        SHEET_CLOSE,
    );

    let copy_btn = add_owner_button(
        hwnd,
        "Copy",
        UiRect {
            x: win_w - px(146.0),
            y: px(9.0),
            w: px(62.0),
            h: px(24.0),
        },
        ui_font,
        SHEET_COPY,
    );

    Ok(SheetCtrls {
        hwnd,
        title,
        edit,
        reply_box,
        send_btn,
        close_btn,
        copy_btn,
        bg_brush,
        panel_brush,
        ui_font,
        bold_font,
        mode: SheetMode::Hidden,
        prev_fg: HWND::default(),
    })
}

pub(super) unsafe extern "system" fn sheet_wndproc(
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
        WM_APP_SHEET_SUBMIT => {
            app.submit_ask_sheet();
            LRESULT(0)
        }
        WM_APP_SHEET_CANCEL => {
            app.hide_sheet(true);
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                SHEET_SEND => app.submit_ask_sheet(),
                SHEET_CLOSE => app.hide_sheet(true),
                SHEET_COPY => app.copy_reply_to_clipboard(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            if let Some(sh) = &app.sheet {
                let hdc = HDC(wparam.0 as *mut _);
                let ctrl = HWND(lparam.0 as *mut _);
                if ctrl == sh.title {
                    unsafe {
                        SetTextColor(hdc, COLORREF(SET_ICE_COLOR));
                        SetBkColor(hdc, COLORREF(SET_BG_COLOR));
                    }
                    return LRESULT(sh.bg_brush.0 as isize);
                }
                unsafe {
                    SetTextColor(hdc, COLORREF(SET_TEXT_COLOR));
                    SetBkColor(hdc, COLORREF(SET_PANEL_COLOR));
                }
                return LRESULT(sh.panel_brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DRAWITEM => {
            let dis = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            let primary = dis.CtlID as usize == SHEET_SEND;
            let text = if let Some(sh) = &app.sheet {
                if dis.CtlID as usize == SHEET_SEND {
                    "Send".to_string()
                } else if dis.CtlID as usize == SHEET_COPY {
                    read_window_text(sh.copy_btn)
                } else {
                    read_window_text(sh.close_btn)
                }
            } else {
                String::new()
            };
            paint_pill_button(dis, app.scale, primary, &text);
            LRESULT(1)
        }
        WM_PAINT => {
            if let Some(sh) = &app.sheet {
                let mut ps = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
                let mut client = RECT::default();
                let _ = unsafe {
                    windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut client)
                };
                let px = |d: f32| -> i32 { (d * app.scale).round() as i32 };
                let pad = px(14.0);
                let body_y = px(40.0);
                let well_r = match sh.mode {
                    SheetMode::Ask => RECT {
                        left: pad,
                        top: body_y,
                        right: client.right - pad - px(76.0),
                        bottom: body_y + px(32.0),
                    },
                    SheetMode::Reply | SheetMode::Hidden => RECT {
                        left: pad,
                        top: body_y,
                        right: client.right - pad,
                        bottom: (client.bottom - px(14.0)).max(body_y + px(32.0)),
                    },
                };
                unsafe {
                    let _ = FillRect(hdc, &ps.rcPaint, sh.bg_brush);
                    draw_rounded_frame(hdc, well_r, SET_PANEL_COLOR, SET_BORDER_COLOR, px(10.0));
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            app.hide_sheet(true);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
