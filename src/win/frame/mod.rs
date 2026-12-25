//! BGRA frame operations: aspect-preserving resize, cropping, row unpacking,
//! 24-bit BGR packing for WIC, SHA-256 hashing, and L1 patch comparison.

use crate::types::{Bgra, RectPx, Result, BuddyError, sha256_hex};

/// Default long-edge pixel cap matching Buddy's capture specification.
pub const DEFAULT_MAX_EDGE: u32 = 1280;
/// Default per-pixel L1 RGB delta threshold ignoring JPEG jitter and caret blink.
pub const DEFAULT_PATCH_THRESHOLD_L1: u32 = 84;
/// Maximum tolerated changed pixels in `patch_matches`.
const PATCH_MAX_DIFF_PIXELS: usize = 320;
/// Tolerated fraction of changed pixels in `patch_matches`.
const PATCH_DIFF_RATIO: f64 = 0.003;

/// Whether a WGC frame `ContentSize` carries pixels (`Recreate` fails on <= 0).
pub(crate) fn has_pixels(width: i32, height: i32) -> bool {
    width > 0 && height > 0
}

/// Unpack tightly-packed BGRA pixels from a pitched D3D11 staging buffer.
pub(crate) fn from_rows(width: u32, height: u32, row_pitch: usize, src: &[u8]) -> Result<Bgra> {
    if width == 0 || height == 0 {
        return Err(BuddyError::Capture("empty frame dimensions".into()));
    }
    let row = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| BuddyError::Capture("frame row overflow".into()))?;
    let needed = row_pitch
        .checked_mul((height as usize).saturating_sub(1))
        .and_then(|n| n.checked_add(row))
        .ok_or_else(|| BuddyError::Capture("frame buffer size overflow".into()))?;
    if row_pitch < row || src.len() < needed {
        return Err(BuddyError::Capture("short texture readback".into()));
    }
    let mut data = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let start = y * row_pitch;
        data.extend_from_slice(&src[start..start + row]);
    }
    Ok(Bgra { width, height, data })
}

/// Fit `(w, h)` within `max_edge` on the longer side without ever upscaling.
pub fn fit_dimensions(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let edge = max_edge.max(1);
    if w.max(h) <= edge {
        return (w, h);
    }
    if w >= h {
        let dst_h = ((h as u64 * edge as u64) / w as u64).max(1) as u32;
        (edge, dst_h)
    } else {
        let dst_w = ((w as u64 * edge as u64) / h as u64).max(1) as u32;
        (dst_w, edge)
    }
}

/// Resize a BGRA frame using an integer-bounded box filter (sharp downscale, no aliasing).
pub fn resize_bgra_box(src: &Bgra, dst_w: u32, dst_h: u32) -> Bgra {
    if src.width == dst_w && src.height == dst_h {
        return src.clone();
    }
    let expected = (src.width as usize)
        .checked_mul(src.height as usize)
        .and_then(|px| px.checked_mul(4));
    if dst_w == 0 || dst_h == 0 || src.width == 0 || src.height == 0 || expected != Some(src.data.len()) {
        return Bgra {
            width: 0,
            height: 0,
            data: Vec::new(),
        };
    }
    let sw = src.width as u64;
    let sh = src.height as u64;
    let dw = dst_w as u64;
    let dh = dst_h as u64;
    let mut data = vec![0u8; dst_w as usize * dst_h as usize * 4];

    for y in 0..dst_h {
        let y0 = y as u64 * sh / dh;
        let y1 = (((y as u64 + 1) * sh) / dh).max(y0 + 1).min(sh);
        for x in 0..dst_w {
            let x0 = x as u64 * sw / dw;
            let x1 = (((x as u64 + 1) * sw) / dw).max(x0 + 1).min(sw);
            let mut acc = [0u64; 4];
            for sy in y0..y1 {
                let row_off = (sy * sw) as usize;
                for sx in x0..x1 {
                    let i = (row_off + sx as usize) * 4;
                    acc[0] += src.data[i] as u64;
                    acc[1] += src.data[i + 1] as u64;
                    acc[2] += src.data[i + 2] as u64;
                    acc[3] += src.data[i + 3] as u64;
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let out = (y as usize * dst_w as usize + x as usize) * 4;
            data[out] = (acc[0] / n) as u8;
            data[out + 1] = (acc[1] / n) as u8;
            data[out + 2] = (acc[2] / n) as u8;
            data[out + 3] = (acc[3] / n) as u8;
        }
    }
    Bgra {
        width: dst_w,
        height: dst_h,
        data,
    }
}

/// Crop `rect` (in `src` local pixel coordinates), clamped to frame bounds.
pub fn crop_bgra(src: &Bgra, rect: RectPx) -> Option<Bgra> {
    if rect.is_empty() || src.width == 0 || src.height == 0 {
        return None;
    }
    let expected = (src.width as usize)
        .checked_mul(src.height as usize)
        .and_then(|px| px.checked_mul(4))?;
    if src.data.len() != expected {
        return None;
    }
    let x0 = (rect.x as i64).clamp(0, src.width as i64) as usize;
    let y0 = (rect.y as i64).clamp(0, src.height as i64) as usize;
    let x1 = (rect.x as i64 + rect.w as i64).clamp(0, src.width as i64) as usize;
    let y1 = (rect.y as i64 + rect.h as i64).clamp(0, src.height as i64) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let w = x1 - x0;
    let h = y1 - y0;
    let mut data = Vec::with_capacity(w * h * 4);
    let src_stride = src.width as usize * 4;
    for row in y0..y1 {
        let start = row * src_stride + x0 * 4;
        data.extend_from_slice(&src.data[start..start + w * 4]);
    }
    Some(Bgra {
        width: w as u32,
        height: h as u32,
        data,
    })
}

/// Pack BGRA pixels into 24-bit BGR rows aligned to 4-byte stride for WIC JPEG encoding.
pub(crate) fn to_bgr24(src: &Bgra) -> (u32, Vec<u8>) {
    let stride = (src.width as usize * 3).div_ceil(4) * 4;
    let mut out = vec![0u8; stride * src.height as usize];
    for y in 0..src.height as usize {
        for x in 0..src.width as usize {
            let s = (y * src.width as usize + x) * 4;
            let d = y * stride + x * 3;
            out[d..d + 3].copy_from_slice(&src.data[s..s + 3]);
        }
    }
    (stride as u32, out)
}

/// Lowercase SHA-256 hex digest covering frame dimensions and raw BGRA bytes.
pub fn dedup_hash(frame: &Bgra) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(frame.width.to_le_bytes());
    hasher.update(frame.height.to_le_bytes());
    hasher.update(&frame.data);
    crate::types::hex_encode(&hasher.finalize())
}

/// Hash helper for encoded frame payloads (e.g. JPEG bytes).
pub(crate) fn bytes_hash(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

/// Returns `true` when pixels inside `rect` still match within the L1 delta budget.
/// Counts pixels with `|dB| + |dG| + |dR| > threshold_l1` and allows at most
/// `min(320, ceil(pixel_count * 0.003))` differing pixels.
pub fn patch_matches(before: &Bgra, after: &Bgra, rect: RectPx, threshold_l1: u32) -> bool {
    if before.width != after.width || before.height != after.height {
        return false;
    }
    let w = before.width as usize;
    let h = before.height as usize;
    let Some(expected) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
        return false;
    };
    if before.data.len() != expected || after.data.len() != expected || rect.is_empty() {
        return false;
    }
    let x0 = (rect.x as i64).clamp(0, w as i64) as usize;
    let y0 = (rect.y as i64).clamp(0, h as i64) as usize;
    let x1 = (rect.x as i64 + rect.w as i64).clamp(0, w as i64) as usize;
    let y1 = (rect.y as i64 + rect.h as i64).clamp(0, h as i64) as usize;
    if x1 <= x0 || y1 <= y0 {
        return false;
    }
    let pixel_count = (x1 - x0) * (y1 - y0);
    let limit = ((pixel_count as f64) * PATCH_DIFF_RATIO)
        .ceil()
        .min(PATCH_MAX_DIFF_PIXELS as f64) as usize;

    let mut changed = 0usize;
    for y in y0..y1 {
        let row_off = y * w;
        for x in x0..x1 {
            let i = (row_off + x) * 4;
            let db = before.data[i].abs_diff(after.data[i]) as u32;
            let dg = before.data[i + 1].abs_diff(after.data[i + 1]) as u32;
            let dr = before.data[i + 2].abs_diff(after.data[i + 2]) as u32;
            if db + dg + dr > threshold_l1 {
                changed += 1;
                if changed > limit {
                    return false;
                }
            }
        }
    }
    true
}

/// Returns `true` if `rect` changed materially between two frames (default L1 > 84).
pub fn region_changed(before: &Bgra, after: &Bgra, rect: RectPx) -> bool {
    !patch_matches(before, after, rect, DEFAULT_PATCH_THRESHOLD_L1)
}


#[cfg(test)]
mod tests;
