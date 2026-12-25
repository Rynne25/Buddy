use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject,
    DrawTextW, FillRect, HDC, HFONT, HGDIOBJ, PS_SOLID, RoundRect, SelectObject, SetBkMode,
    SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL, CBS_DROPDOWNLIST,
    CreateWindowExW, ES_AUTOHSCROLL, GetWindowRect, GetWindowTextW, HMENU, SendMessageW,
    SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WS_CHILD, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};
use windows::core::{PCWSTR, w};

use crate::win::audio::AudioDeviceInfo;

use super::{
    SET_BG_COLOR, SET_BORDER_COLOR, SET_ON_LIGHT_COLOR, SET_SKY_COLOR, SET_TEXT_COLOR,
    SET_TEXT2_COLOR, SET_TOP_COLOR, UiRect,
};

pub(super) fn apply_opensky_dwm_chrome(hwnd: HWND) {
    let _ = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) };
    let dark: i32 = 1;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        )
    };
    let border_color: u32 = SET_BORDER_COLOR;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
}

pub(super) fn create_ui_font(px_h: i32, bold: bool) -> HFONT {
    unsafe {
        CreateFontW(
            -px_h,
            0,
            0,
            0,
            if bold { 600 } else { 400 },
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            w!("Segoe UI"),
        )
    }
}

pub(super) fn draw_rounded_frame(hdc: HDC, r: RECT, fill_c: u32, border_c: u32, radius: i32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(fill_c));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(border_c));
        let prev_b = SelectObject(hdc, HGDIOBJ(brush.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

pub(super) fn paint_pill_button(dis: &DRAWITEMSTRUCT, scale: f32, primary: bool, text: &str) {
    let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
    let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let focused = (dis.itemState.0 & ODS_FOCUS.0) != 0;
    let r = dis.rcItem;
    let rad = (14.0 * scale).round() as i32;

    let (fill_c, border_c, text_c) = if primary {
        if disabled {
            (SET_TOP_COLOR, SET_BORDER_COLOR, SET_TEXT2_COLOR)
        } else if pressed {
            (SET_TEXT2_COLOR, SET_TEXT_COLOR, SET_ON_LIGHT_COLOR)
        } else {
            (SET_TEXT_COLOR, SET_TEXT_COLOR, SET_ON_LIGHT_COLOR)
        }
    } else if pressed {
        (SET_BORDER_COLOR, SET_SKY_COLOR, SET_TEXT_COLOR)
    } else {
        (SET_TOP_COLOR, SET_BORDER_COLOR, SET_TEXT_COLOR)
    };

    unsafe {
        let bg = CreateSolidBrush(COLORREF(SET_BG_COLOR));
        let _ = FillRect(dis.hDC, &r, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let fill = CreateSolidBrush(COLORREF(fill_c));
        let pen_c = if focused && !disabled {
            SET_SKY_COLOR
        } else if !primary && pressed {
            SET_TEXT2_COLOR
        } else {
            border_c
        };
        let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, COLORREF(pen_c));
        let prev_b = SelectObject(dis.hDC, HGDIOBJ(fill.0));
        let prev_p = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let _ = RoundRect(dis.hDC, r.left, r.top, r.right, r.bottom, rad, rad);

        SetBkMode(dis.hDC, TRANSPARENT);
        SetTextColor(dis.hDC, COLORREF(text_c));
        let mut label_w = to_wide(text);
        let len = label_w.len().saturating_sub(1);
        let mut tr = r;
        let _ = DrawTextW(
            dis.hDC,
            &mut label_w[..len],
            &mut tr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        SelectObject(dis.hDC, prev_b);
        SelectObject(dis.hDC, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(fill.0));
    }
}

pub(super) fn add_set_label(parent: HWND, text: &str, r: UiRect, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(to_wide(text).as_ptr()),
            WS_CHILD | WS_VISIBLE,
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    hwnd
}

pub(super) fn add_owner_button(parent: HWND, text: &str, r: UiRect, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(to_wide(text).as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    hwnd
}

pub(super) fn add_edit(parent: HWND, r: UiRect, font: HFONT, id: usize) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    hwnd
}

pub(super) fn add_combo(
    parent: HWND,
    r: UiRect,
    font: HFONT,
    id: usize,
    items: &[&str],
) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("COMBOBOX"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_ctrl_font(hwnd, font);
    for item in items {
        let wide = to_wide(item);
        unsafe {
            SendMessageW(
                hwnd,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(wide.as_ptr() as isize)),
            );
        }
    }
    hwnd
}

pub(super) fn populate_device_combo(combo: HWND, devices: &[AudioDeviceInfo], selected: Option<&str>) {
    unsafe {
        SendMessageW(combo, CB_RESETCONTENT, Some(WPARAM(0)), Some(LPARAM(0)));
        let def = to_wide("Mặc định hệ thống");
        SendMessageW(
            combo,
            CB_ADDSTRING,
            Some(WPARAM(0)),
            Some(LPARAM(def.as_ptr() as isize)),
        );
    }
    let mut sel_idx = 0usize;
    for (i, d) in devices.iter().enumerate() {
        let label = if d.is_fxsound {
            format!("{} (FxSound)", d.name)
        } else {
            d.name.clone()
        };
        let wide = to_wide(&label);
        unsafe {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(wide.as_ptr() as isize)),
            );
        }
        if selected.is_some_and(|s| s == d.name) {
            sel_idx = i + 1;
        }
    }
    unsafe {
        SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(sel_idx)), Some(LPARAM(0)));
    }
}

pub(super) fn selected_device_name(combo: HWND, devices: &[AudioDeviceInfo]) -> Option<String> {
    let idx = combo_sel(combo);
    if idx == 0 {
        None
    } else {
        devices.get(idx - 1).map(|d| d.name.clone())
    }
}

pub(super) fn combo_sel(combo: HWND) -> usize {
    let idx = unsafe { SendMessageW(combo, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 };
    if idx < 0 { 0 } else { idx as usize }
}

pub(super) fn read_window_text(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

pub(super) fn set_ctrl_font(hwnd: HWND, font: HFONT) {
    unsafe {
        let _ = SendMessageW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

#[allow(dead_code)]
fn _window_rect_unused(_hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(_hwnd, &mut r) };
    r
}

pub(super) fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}
