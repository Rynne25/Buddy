//! Privacy protections: password-manager detection, protected-app checks,
//! top-to-bottom visible vault region calculation, and outward-rounded blackout.

use crate::types::{Bgra, RectPx, WindowInfo};

/// Lowercase alphanumeric-squashed executable stems of password managers and
/// OS credential prompts. Matched by stem prefix (e.g. `1password-gui.exe`).
const PASSWORD_MANAGER_STEMS: &[&str] = &[
    "1password",
    "bitwarden",
    "keepassxc",
    "keepass",
    "dashlane",
    "lastpass",
    "protonpass",
    "enpass",
    "nordpass",
    "roboform",
    "keeper",
    "vault",
    "credentialuibroker",
    "seahorse",
    "gcrprompter",
    "kwalletmanager",
];

/// System password dialogs hosted inside general shell executables (exact
/// squashed title match paired with owner stem prefix).
const PASSWORD_MANAGER_TITLES: &[(&str, &str)] = &[
    ("explorer", "credentialmanager"),
    ("seahorse", "passwordsandkeys"),
    ("kwalletd", "kdewallet"),
];

/// Additional protected system / security / anti-cheat apps where automated
/// clicks and typing must be refused.
const PROTECTED_SYSTEM_STEMS: &[&str] = &[
    "consent",
    "credentialuibroker",
    "logonui",
    "windowssecurity",
    "sechealthui",
    "easyanticheat",
    "beservice",
    "vgtray",
    "lockapp",
];

fn exe_stem_squashed(exe_name: &str) -> String {
    let file = exe_name.rsplit(['\\', '/']).next().unwrap_or(exe_name);
    let stem = file
        .strip_suffix(".exe")
        .or_else(|| file.strip_suffix(".EXE"))
        .unwrap_or(file);
    squash(stem)
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Returns `true` if `exe_name` (file name or full path) belongs to a password manager.
pub fn is_password_manager_exe(exe_name: &str) -> bool {
    let app = exe_stem_squashed(exe_name);
    !app.is_empty() && PASSWORD_MANAGER_STEMS.iter().any(|p| app.starts_with(p))
}

/// Returns `true` if a window belongs to a password manager by exe or owner+title.
pub fn is_password_manager_window(exe_name: &str, title: &str) -> bool {
    if is_password_manager_exe(exe_name) {
        return true;
    }
    let app = exe_stem_squashed(exe_name);
    let t = squash(title);
    !app.is_empty()
        && PASSWORD_MANAGER_TITLES
            .iter()
            .any(|(owner, exact)| app.starts_with(owner) && t == *exact)
}

/// Returns `true` for password managers, UAC/credential dialogs, Windows Security,
/// and anti-cheat/lock-screen surfaces that Buddy must not automate.
pub fn is_protected_app(exe_name: &str, title: &str) -> bool {
    if is_password_manager_window(exe_name, title) {
        return true;
    }
    let app = exe_stem_squashed(exe_name);
    if !app.is_empty() && PROTECTED_SYSTEM_STEMS.iter().any(|p| app.starts_with(p)) {
        return true;
    }
    let t = squash(title);
    // Match exact security dialog titles on system hosts to avoid false positives on web tabs.
    let is_host = app.is_empty()
        || app.starts_with("applicationframehost")
        || app.starts_with("explorer")
        || app.starts_with("sechealthui");
    is_host && matches!(t.as_str(), "windowssecurity" | "useraccountcontrol" | "credentialmanager")
}

/// Integer intersection in `i64` space so negative multi-monitor coordinates cannot overflow.
pub(crate) fn rect_intersect(a: RectPx, b: RectPx) -> Option<RectPx> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let x0 = (a.x as i64).max(b.x as i64);
    let y0 = (a.y as i64).max(b.y as i64);
    let x1 = (a.x as i64 + a.w as i64).min(b.x as i64 + b.w as i64);
    let y1 = (a.y as i64 + a.h as i64).min(b.y as i64 + b.h as i64);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let w = i32::try_from(x1 - x0).ok()?;
    let h = i32::try_from(y1 - y0).ok()?;
    let x = i32::try_from(x0).ok()?;
    let y = i32::try_from(y0).ok()?;
    Some(RectPx { x, y, w, h })
}

/// Split `rect` minus every occluding rect in `above` into non-overlapping visible pieces.
fn visible_parts(rect: RectPx, above: &[RectPx]) -> Vec<RectPx> {
    let mut parts = vec![rect];
    for &hole in above {
        let mut next = Vec::with_capacity(parts.len() + 3);
        for p in parts {
            let Some(hit) = rect_intersect(p, hole) else {
                next.push(p);
                continue;
            };
            let p_right = p.x as i64 + p.w as i64;
            let p_bottom = p.y as i64 + p.h as i64;
            let h_right = hit.x as i64 + hit.w as i64;
            let h_bottom = hit.y as i64 + hit.h as i64;
            if hit.y > p.y {
                next.push(RectPx {
                    x: p.x,
                    y: p.y,
                    w: p.w,
                    h: (hit.y as i64 - p.y as i64) as i32,
                });
            }
            if h_bottom < p_bottom {
                next.push(RectPx {
                    x: p.x,
                    y: h_bottom as i32,
                    w: p.w,
                    h: (p_bottom - h_bottom) as i32,
                });
            }
            if hit.x > p.x {
                next.push(RectPx {
                    x: p.x,
                    y: hit.y,
                    w: (hit.x as i64 - p.x as i64) as i32,
                    h: hit.h,
                });
            }
            if h_right < p_right {
                next.push(RectPx {
                    x: h_right as i32,
                    y: hit.y,
                    w: (p_right - h_right) as i32,
                    h: hit.h,
                });
            }
        }
        parts = next;
        if parts.is_empty() {
            break;
        }
    }
    parts
}

/// Compute visible portions of password-manager windows inside `target_region`.
///
/// Expects `windows` in topmost-first Z-order (`EnumWindows` order). Only opaque,
/// visible, non-cloaked, non-iconic, non-excluded windows count as occluding a vault
/// behind them (fail-closed against transparent overlays and `WDA_EXCLUDEFROMCAPTURE`).
pub fn compute_visible_blackout_rects(
    windows: &[WindowInfo],
    target_region: RectPx,
) -> Vec<RectPx> {
    if target_region.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut above: Vec<RectPx> = Vec::new();
    for w in windows {
        let on_screen = w.visible && !w.cloaked && !w.iconic && !w.bounds.is_empty();
        if !on_screen {
            continue;
        }
        let is_vault =
            w.is_password_manager || is_password_manager_window(&w.exe_name, &w.title);
        if is_vault && let Some(clipped) = rect_intersect(w.bounds, target_region) {
            out.extend(visible_parts(clipped, &above));
        }
        if !w.see_through && !w.excluded_from_capture {
            above.push(w.bounds);
        }
    }
    out
}

/// Black out `rects` (in global physical desktop coordinates) inside `frame`,
/// which spans `frame_region`. Coordinates are rounded outward and clamped to
/// `[0..width, 0..height]`, filling pixels with opaque black `(B=0, G=0, R=0, A=255)`.
pub fn blackout_rects(frame: &mut Bgra, frame_region: RectPx, rects: &[RectPx]) {
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|px| px.checked_mul(4));
    if frame.width == 0
        || frame.height == 0
        || frame_region.is_empty()
        || expected != Some(frame.data.len())
    {
        return;
    }
    let sx = frame.width as f64 / frame_region.w as f64;
    let sy = frame.height as f64 / frame_region.h as f64;
    let fw = frame.width as usize;
    let fh = frame.height as usize;

    for &r in rects {
        let Some(hit) = rect_intersect(r, frame_region) else {
            continue;
        };
        let rx0 = (hit.x as i64 - frame_region.x as i64) as f64;
        let ry0 = (hit.y as i64 - frame_region.y as i64) as f64;
        let rx1 = rx0 + hit.w as f64;
        let ry1 = ry0 + hit.h as f64;

        let x0 = ((rx0 * sx).floor().max(0.0) as usize).min(fw);
        let y0 = ((ry0 * sy).floor().max(0.0) as usize).min(fh);
        let x1 = ((rx1 * sx).ceil().max(0.0) as usize).min(fw);
        let y1 = ((ry1 * sy).ceil().max(0.0) as usize).min(fh);

        for row in y0..y1 {
            let start = (row * fw + x0) * 4;
            let end = (row * fw + x1) * 4;
            for px in frame.data[start..end].chunks_exact_mut(4) {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                px[3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_white(w: u32, h: u32) -> Bgra {
        Bgra {
            width: w,
            height: h,
            data: vec![255u8; (w * h * 4) as usize],
        }
    }

    fn make_win(hwnd: isize, exe: &str, title: &str, bounds: RectPx) -> WindowInfo {
        WindowInfo {
            hwnd,
            pid: hwnd as u32,
            title: title.to_string(),
            class_name: "TestClass".to_string(),
            exe_name: exe.to_string(),
            bounds,
            visible: true,
            cloaked: false,
            iconic: false,
            tool: false,
            see_through: false,
            excluded_from_capture: false,
            is_password_manager: is_password_manager_window(exe, title),
        }
    }

    #[test]
    fn detects_password_managers_and_protected_apps() {
        for exe in [
            "1Password.exe",
            r"C:\Program Files\Bitwarden\bitwarden.EXE",
            "KeePass.exe",
            "KeePassXC.exe",
            "dashlane",
            "LastPass.exe",
            "ProtonPass.exe",
            "Enpass.exe",
            "NordPass.exe",
            "RoboForm.exe",
            "Keeper.exe",
            "Vault.exe",
            "CredentialUIBroker.exe",
        ] {
            assert!(is_password_manager_exe(exe), "should match {exe}");
            assert!(is_protected_app(exe, ""), "should protect {exe}");
        }
        assert!(!is_password_manager_exe("notepad.exe"));
        assert!(!is_password_manager_exe("chrome.exe"));
        assert!(is_password_manager_window("explorer.exe", "Credential Manager"));
        assert!(!is_password_manager_window("chrome.exe", "Credential Manager"));
        assert!(is_protected_app("consent.exe", "User Account Control"));
        assert!(is_protected_app("SecHealthUI.exe", "Windows Security"));
        assert!(is_protected_app("ApplicationFrameHost.exe", "Windows Security"));
        assert!(!is_protected_app("chrome.exe", "Windows Security settings guide"));
    }

    #[test]
    fn blackout_handles_negative_coords_clipping_and_dpi_scaling() {
        // Negative secondary monitor at (-1920, -120) sized 1920x1200, scaled to 1280x800 (125% DPI box).
        let region = RectPx {
            x: -1920,
            y: -120,
            w: 1920,
            h: 1200,
        };
        let mut frame = solid_white(1280, 800);
        // Vault partially off left edge: covers x=[-2000..-1917], y=[-119..-115].
        // Relative x=[0..3] -> * (2/3) = [0.0..2.0]; relative y=[1..5] -> * (2/3) = [0.66..3.33] -> outward [0..4].
        let rects = [
            RectPx {
                x: -2000,
                y: -119,
                w: 83,
                h: 4,
            },
            // Completely outside region — ignored.
            RectPx {
                x: 100,
                y: 100,
                w: 50,
                h: 50,
            },
        ];
        blackout_rects(&mut frame, region, &rects);

        let px = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * frame.width + x) * 4) as usize;
            frame.data[i..i + 4].try_into().unwrap()
        };
        // Outward rounding blacks out (0,0)..(2,4).
        assert_eq!(px(0, 0), [0, 0, 0, 255]);
        assert_eq!(px(1, 3), [0, 0, 0, 255]);
        // Just outside remains white.
        assert_eq!(px(2, 0), [255, 255, 255, 255]);
        assert_eq!(px(0, 4), [255, 255, 255, 255]);
    }

    #[test]
    fn visible_blackout_subtracts_opaque_covers_only() {
        let region = RectPx {
            x: 0,
            y: 0,
            w: 1920,
            h: 1200,
        };
        let mut transparent_overlay =
            make_win(1, "overlay.exe", "HUD", RectPx { x: 0, y: 0, w: 1920, h: 1200 });
        transparent_overlay.see_through = true;

        let mut excluded =
            make_win(2, "buddy.exe", "Ring", RectPx { x: 0, y: 0, w: 200, h: 200 });
        excluded.excluded_from_capture = true;

        let opaque_cover =
            make_win(3, "notepad.exe", "Notes", RectPx { x: 200, y: 0, w: 400, h: 400 });
        let vault =
            make_win(4, "1Password.exe", "1Password", RectPx { x: 0, y: 0, w: 400, h: 300 });
        let mut hidden_vault =
            make_win(5, "KeePass.exe", "DB", RectPx { x: 600, y: 0, w: 300, h: 300 });
        hidden_vault.iconic = true;

        let got = compute_visible_blackout_rects(
            &[transparent_overlay, excluded, opaque_cover, vault, hidden_vault],
            region,
        );
        // Only the left half [0..200, 0..300] of 1Password stays exposed.
        assert_eq!(
            got,
            vec![RectPx {
                x: 0,
                y: 0,
                w: 200,
                h: 300,
            }]
        );
    }
}
