use std::mem::size_of;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HBITMAP, HDC,
    HGDIOBJ, ReleaseDC, SRCCOPY, SelectObject,
};

use crate::types::{Bgra, BuddyError, RectPx, Result};

use super::cap_err;


struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: acquired via GetDC(None).
        unsafe {
            let _ = ReleaseDC(None, self.0);
        }
    }
}

struct MemDc(HDC);
impl Drop for MemDc {
    fn drop(&mut self) {
        // SAFETY: acquired via CreateCompatibleDC.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        // SAFETY: acquired via CreateCompatibleBitmap.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0.0));
        }
    }
}

/// Capture a desktop region using GDI `BitBlt` + `GetDIBits` (fallback when WGC is unavailable).
pub fn capture_monitor_gdi_fallback(region: RectPx) -> Result<Bgra> {
    if region.is_empty() {
        return Err(BuddyError::Capture("GDI fallback: empty region".into()));
    }
    let w = region.w;
    let h = region.h;

    // SAFETY: GDI resources are released deterministically by RAII guards above.
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err(BuddyError::Capture("GDI fallback: GetDC failed".into()));
        }
        let screen = ScreenDc(screen_dc);

        let mem_dc = CreateCompatibleDC(Some(screen.0));
        if mem_dc.is_invalid() {
            return Err(BuddyError::Capture("GDI fallback: CreateCompatibleDC failed".into()));
        }
        let mem = MemDc(mem_dc);

        let bmp = CreateCompatibleBitmap(screen.0, w, h);
        if bmp.is_invalid() {
            return Err(BuddyError::Capture(
                "GDI fallback: CreateCompatibleBitmap failed".into(),
            ));
        }
        let bmp_guard = BitmapGuard(bmp);
        let prev = SelectObject(mem.0, HGDIOBJ(bmp_guard.0.0));
        if prev.is_invalid() {
            return Err(BuddyError::Capture("GDI fallback: SelectObject failed".into()));
        }

        let blt_res = BitBlt(
            mem.0,
            0,
            0,
            w,
            h,
            Some(screen.0),
            region.x,
            region.y,
            SRCCOPY | CAPTUREBLT,
        );
        // Restore old bitmap before GetDIBits and before Drop deletes bmp.
        let _ = SelectObject(mem.0, prev);
        blt_res.map_err(cap_err("GDI BitBlt"))?;

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let byte_len = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| BuddyError::Capture("GDI fallback: buffer overflow".into()))?;
        let mut data = vec![0u8; byte_len];
        let lines = GetDIBits(
            mem.0,
            bmp_guard.0,
            0,
            h as u32,
            Some(data.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            return Err(BuddyError::Capture("GDI fallback: GetDIBits returned 0".into()));
        }
        // GDI BitBlt leaves alpha undefined/0 on many surfaces.
        for px in data.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(Bgra {
            width: w as u32,
            height: h as u32,
            data,
        })
    }
}
