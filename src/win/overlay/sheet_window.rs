use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, EndPaint, FillRect, HDC, PAINTSTRUCT, SetBkColor, SetTextColor,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY,
    GetWindowLongPtrW, GWLP_USERDATA, HMENU, LWA_ALPHA, SetLayeredWindowAttributes,
    SetWindowLongPtrW, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DRAWITEM,
    WM_NCCREATE, WM_PAINT, WS_CHILD, WS_CLIPCHILDREN, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VSCROLL,
};
use windows::core::w;

use crate::types::{BuddyError, Result};

use super::win32_ui::{
    add_edit, add_owner_button, add_set_label, apply_opensky_dwm_chrome, create_ui_font,
    draw_rounded_frame, paint_pill_button, read_window_text, set_ctrl_font,
};
use super::{
    OverlayApp, SET_BG_COLOR, SET_ICE_COLOR, SET_PANEL_COLOR, SET_TEXT_COLOR, SET_TOP_COLOR,
    SHEET_CLOSE, SHEET_COPY, SHEET_EDIT, SHEET_PROMPT_H_DIP, SHEET_REPLY_BOX, SHEET_SEND,
    SHEET_TITLE, SHEET_W_DIP, SheetCtrls, SheetMode, UiRect, WM_APP_SHEET_CANCEL,
    WM_APP_SHEET_SUBMIT,
};

pub(super) fn create_sheet_window(scale: f32, app_ptr: isize) -> Result<SheetCtrls> {
    let px = |d: f32| -> i32 { (d * scale).round() as i32 };
    let win_w = px(SHEET_W_DIP);
    let win_h = px(SHEET_PROMPT_H_DIP);
    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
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
    let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 236, LWA_ALPHA) };
    apply_opensky_dwm_chrome(hwnd);

    let bg_brush = unsafe { CreateSolidBrush(COLORREF(SET_BG_COLOR)) };
    let panel_brush = unsafe { CreateSolidBrush(COLORREF(SET_PANEL_COLOR)) };
    let ui_font = create_ui_font(px(13.0), false);
    let bold_font = create_ui_font(px(13.5), true);

    let title = add_set_label(
        hwnd,
        "Hỏi Buddy",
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
        "Gửi",
        UiRect {
            x: win_w - px(78.0),
            y: px(40.0),
            w: px(64.0),
            h: px(32.0),
        },
        bold_font,
        SHEET_SEND,
    );
    let close_btn = add_owner_button(
        hwnd,
        "Đóng",
        UiRect {
            x: win_w - px(72.0),
            y: px(9.0),
            w: px(58.0),
            h: px(24.0),
        },
        ui_font,
        SHEET_CLOSE,
    );

    let copy_btn = add_owner_button(
        hwnd,
        "Sao chép",
        UiRect {
            x: win_w - px(152.0),
            y: px(9.0),
            w: px(74.0),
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
                    "Gửi".to_string()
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
                        right: client.right - pad - px(72.0),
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
                    draw_rounded_frame(hdc, well_r, SET_PANEL_COLOR, SET_TOP_COLOR, px(10.0));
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
