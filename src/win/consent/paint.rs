use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateFontW, CreatePen, CreateSolidBrush, DIB_RGB_COLORS,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, Ellipse, FillRect, HDC, HFONT,
    HGDIOBJ, HPEN, LineTo, MoveToEx, PS_SOLID, RoundRect, SRCCOPY, SelectObject, SetBkMode,
    SetTextColor, StretchDIBits, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, CreateWindowExW, WS_CHILD, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

use crate::types::{Bgra, RectPx};

use super::wndproc::ModalState;
use super::{
    BG_COLOR, BORDER_COLOR, CtrlRect, ID_ALLOW, ID_DENY, ID_STOP, PANEL_COLOR, SKY_COLOR, STOP_BG,
    STOP_FG, SURFACE_TOP_COLOR, TEXT_LIGHT, TEXT_MUTED,
};

pub(super) fn draw_header_badge(hdc: HDC, scale: f32, win_w: i32, header_y: i32) {
    let s = |d: f32| -> i32 { (d * scale).round() as i32 };
    unsafe {
        let cap_brush = CreateSolidBrush(COLORREF(SURFACE_TOP_COLOR));
        let cap_pen = CreatePen(PS_SOLID, 1, COLORREF(BORDER_COLOR));
        let prev_b = SelectObject(hdc, HGDIOBJ(cap_brush.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(cap_pen.0));
        let _ = RoundRect(hdc, s(14.0), s(9.0), s(40.0), s(35.0), s(10.0), s(10.0));

        // Minimalist Cloud emblem in Ice ink + subtle Signal Cyan accent dot.
        let cloud_brush = CreateSolidBrush(COLORREF(TEXT_LIGHT));
        let cloud_pen = CreatePen(PS_SOLID, 1, COLORREF(TEXT_LIGHT));
        SelectObject(hdc, HGDIOBJ(cloud_brush.0));
        SelectObject(hdc, HGDIOBJ(cloud_pen.0));
        let _ = Ellipse(hdc, s(19.0), s(20.0), s(26.0), s(27.0));
        let _ = Ellipse(hdc, s(23.0), s(16.0), s(32.0), s(25.0));
        let _ = Ellipse(hdc, s(29.0), s(20.0), s(35.0), s(27.0));
        let _ = RoundRect(hdc, s(20.0), s(22.0), s(34.0), s(27.0), s(3.0), s(3.0));

        let dot_brush = CreateSolidBrush(COLORREF(SKY_COLOR));
        let dot_pen = CreatePen(PS_SOLID, 1, COLORREF(SKY_COLOR));
        SelectObject(hdc, HGDIOBJ(dot_brush.0));
        SelectObject(hdc, HGDIOBJ(dot_pen.0));
        let _ = Ellipse(hdc, s(33.0), s(27.0), s(38.0), s(32.0));

        let div_pen: HPEN = CreatePen(PS_SOLID, 1, COLORREF(BORDER_COLOR));
        SelectObject(hdc, HGDIOBJ(div_pen.0));
        let _ = MoveToEx(hdc, 0, header_y, None);
        let _ = LineTo(hdc, win_w, header_y);

        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(div_pen.0));
        let _ = DeleteObject(HGDIOBJ(dot_pen.0));
        let _ = DeleteObject(HGDIOBJ(dot_brush.0));
        let _ = DeleteObject(HGDIOBJ(cloud_pen.0));
        let _ = DeleteObject(HGDIOBJ(cloud_brush.0));
        let _ = DeleteObject(HGDIOBJ(cap_pen.0));
        let _ = DeleteObject(HGDIOBJ(cap_brush.0));
    }
}

pub(super) fn draw_well_frame(hdc: HDC, rect: RECT, scale: f32) {
    let rad = (10.0 * scale).round() as i32;
    unsafe {
        let brush = CreateSolidBrush(COLORREF(PANEL_COLOR));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(BORDER_COLOR));
        let prev_b = SelectObject(hdc, HGDIOBJ(brush.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, rad, rad);
        SelectObject(hdc, prev_b);
        SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

pub(super) fn paint_owner_button(dis: &DRAWITEMSTRUCT, state: &ModalState) {
    let id = dis.CtlID as usize;
    let disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;
    let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let focused = (dis.itemState.0 & ODS_FOCUS.0) != 0;
    let r = dis.rcItem;
    let s = state.scale;

    let (fill_c, border_c, text_c, text_str): (u32, u32, u32, &str) = match id {
        ID_ALLOW => {
            if disabled {
                (0x0018_1411, BORDER_COLOR, TEXT_MUTED, "Cho phép")
            } else if pressed {
                (0x00D8_D0C6, TEXT_LIGHT, BG_COLOR, "Cho phép")
            } else {
                (TEXT_LIGHT, TEXT_LIGHT, BG_COLOR, "Cho phép")
            }
        }
        ID_DENY => {
            if pressed {
                (BORDER_COLOR, SKY_COLOR, TEXT_LIGHT, &state.no_label)
            } else {
                (SURFACE_TOP_COLOR, BORDER_COLOR, TEXT_LIGHT, &state.no_label)
            }
        }
        ID_STOP => {
            if pressed {
                (STOP_FG, STOP_FG, BG_COLOR, "")
            } else {
                (STOP_BG, BORDER_COLOR, STOP_FG, "")
            }
        }
        _ => (SURFACE_TOP_COLOR, BORDER_COLOR, TEXT_LIGHT, ""),
    };

    unsafe {
        let bg = CreateSolidBrush(COLORREF(BG_COLOR));
        let _ = FillRect(dis.hDC, &r, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let fill = CreateSolidBrush(COLORREF(fill_c));
        let pen_c = if focused && !disabled { SKY_COLOR } else { border_c };
        let pen = CreatePen(PS_SOLID, if focused { 2 } else { 1 }, COLORREF(pen_c));
        let prev_b = SelectObject(dis.hDC, HGDIOBJ(fill.0));
        let prev_p = SelectObject(dis.hDC, HGDIOBJ(pen.0));
        let rad = if id == ID_STOP {
            (14.0 * s).round() as i32
        } else {
            (16.0 * s).round() as i32
        };
        let _ = RoundRect(dis.hDC, r.left, r.top, r.right, r.bottom, rad, rad);

        if id == ID_STOP {
            let sq = CreateSolidBrush(COLORREF(text_c));
            let cx = (r.left + r.right) / 2;
            let cy = (r.top + r.bottom) / 2;
            let half = (5.0 * s).round().max(4.0) as i32;
            let icon_r = RECT {
                left: cx - half,
                top: cy - half,
                right: cx + half,
                bottom: cy + half,
            };
            let _ = FillRect(dis.hDC, &icon_r, sq);
            let _ = DeleteObject(HGDIOBJ(sq.0));
        } else {
            SetBkMode(dis.hDC, TRANSPARENT);
            SetTextColor(dis.hDC, COLORREF(text_c));
            let mut label_w = to_wide(text_str);
            let len = label_w.len().saturating_sub(1);
            let mut tr = r;
            let _ = DrawTextW(
                dis.hDC,
                &mut label_w[..len],
                &mut tr,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }

        SelectObject(dis.hDC, prev_b);
        SelectObject(dis.hDC, prev_p);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(fill.0));
    }
}

pub(super) fn paint_bgra_preview(hdc: HDC, img: &Bgra, dst: RECT) {
    if img.width == 0 || img.height == 0 || dst.right <= dst.left || dst.bottom <= dst.top {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: img.width as i32,
            biHeight: -(img.height as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let _ = StretchDIBits(
            hdc,
            dst.left,
            dst.top,
            dst.right - dst.left,
            dst.bottom - dst.top,
            0,
            0,
            img.width as i32,
            img.height as i32,
            Some(img.data.as_ptr().cast()),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

pub(super) fn draw_marker_copy(src: &Bgra, marker: Option<RectPx>) -> Bgra {
    let mut copy = src.clone();
    let Some(r) = marker else {
        return copy;
    };
    let w = copy.width as i32;
    let h = copy.height as i32;
    let x0 = (r.x - 4).clamp(0, w - 1);
    let y0 = (r.y - 4).clamp(0, h - 1);
    let x1 = (r.right() + 4).clamp(0, w - 1);
    let y1 = (r.bottom() + 4).clamp(0, h - 1);
    // Outer Ice contrast halo (#F1F6F9 -> BGRA 0xF9, 0xF6, 0xF1).
    let outer_x0 = (x0 - 2).max(0);
    let outer_y0 = (y0 - 2).max(0);
    let outer_x1 = (x1 + 2).min(w - 1);
    let outer_y1 = (y1 + 2).min(h - 1);
    for t in 0..2 {
        for x in outer_x0..=outer_x1 {
            set_px_bgra(&mut copy, x, (outer_y0 + t).min(h - 1), [0xF9, 0xF6, 0xF1, 0xFF]);
            set_px_bgra(&mut copy, x, (outer_y1 - t).max(0), [0xF9, 0xF6, 0xF1, 0xFF]);
        }
        for y in outer_y0..=outer_y1 {
            set_px_bgra(&mut copy, (outer_x0 + t).min(w - 1), y, [0xF9, 0xF6, 0xF1, 0xFF]);
            set_px_bgra(&mut copy, (outer_x1 - t).max(0), y, [0xF9, 0xF6, 0xF1, 0xFF]);
        }
    }
    // Primary 3 px ITACHI Signal Cyan ring (#80DBED -> BGRA 0xED, 0xDB, 0x80).
    for t in 0..3 {
        for x in x0..=x1 {
            set_px_bgra(&mut copy, x, (y0 + t).min(h - 1), [0xED, 0xDB, 0x80, 0xFF]);
            set_px_bgra(&mut copy, x, (y1 - t).max(0), [0xED, 0xDB, 0x80, 0xFF]);
        }
        for y in y0..=y1 {
            set_px_bgra(&mut copy, (x0 + t).min(w - 1), y, [0xED, 0xDB, 0x80, 0xFF]);
            set_px_bgra(&mut copy, (x1 - t).max(0), y, [0xED, 0xDB, 0x80, 0xFF]);
        }
    }
    copy
}

fn set_px_bgra(img: &mut Bgra, x: i32, y: i32, bgra: [u8; 4]) {
    let idx = (y as usize * img.width as usize + x as usize) * 4;
    if idx + 4 <= img.data.len() {
        img.data[idx..idx + 4].copy_from_slice(&bgra);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn add_static(
    parent: HWND,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
    id: usize,
) -> HWND {
    let wide = to_wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(wide.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            x,
            y,
            w,
            h,
            Some(parent),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_font(hwnd, font);
    hwnd
}

pub(super) fn add_button(parent: HWND, text: &str, r: CtrlRect, font: HFONT, id: usize) -> HWND {
    let wide = to_wide(text);
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(wide.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_OWNERDRAW as u32),
            r.x,
            r.y,
            r.w,
            r.h,
            Some(parent),
            Some(windows::Win32::UI::WindowsAndMessaging::HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default()
    };
    set_font(hwnd, font);
    hwnd
}

pub(super) fn make_font(name: &str, height_px: i32, bold: bool) -> HFONT {
    let wide = to_wide(name);
    let weight = if bold { 600 } else { 400 };
    unsafe {
        CreateFontW(
            -height_px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            Default::default(),
            PCWSTR(wide.as_ptr()),
        )
    }
}

pub(super) fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
}

pub(super) fn cleanup_gdi(state: &ModalState, f1: HFONT, f2: HFONT, f3: HFONT) {
    unsafe {
        let _ = DeleteObject(HGDIOBJ(state.bg_brush.0));
        let _ = DeleteObject(HGDIOBJ(state.panel_brush.0));
        let _ = DeleteObject(HGDIOBJ(f1.0));
        let _ = DeleteObject(HGDIOBJ(f2.0));
        let _ = DeleteObject(HGDIOBJ(f3.0));
    }
}

pub(super) fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}
