//! Top-level window enumeration via Win32/DWM with Store (`CoreWindow`) owner
//! re-attribution so UWP password managers cannot hide behind `ApplicationFrameHost.exe`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetClassNameW, GetForegroundWindow,
    GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::BOOL;

use crate::types::{RectPx, WindowInfo};
use crate::win::com;
use crate::win::privacy;

pub const FRAME_HOST_CLASS: &str = "ApplicationFrameWindow";
pub const CORE_WINDOW_CLASS: &str = "Windows.UI.Core.CoreWindow";
pub const FRAME_HOST_IMAGE: &str = "ApplicationFrameHost.exe";

/// Check if an executable name/path refers to the UWP frame host.
pub(crate) fn is_frame_host_exe(exe_name: &str) -> bool {
    exe_name
        .rsplit(['\\', '/'])
        .next()
        .is_some_and(|f| f.eq_ignore_ascii_case(FRAME_HOST_IMAGE))
}

fn hwnd_from_raw(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: valid writable buffer; invalid handles return 0.
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: valid writable buffer; invalid handles return 0.
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: valid out-pointer; invalid handles leave pid at 0.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

unsafe extern "system" fn collect_hwnd(h: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam points to a Vec<HWND> alive for the enumeration call.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    out.push(h);
    BOOL(1)
}

/// Resolve the real owning PID and UIA root window for UWP `ApplicationFrameWindow` hosts.
/// Only re-attributes when both class matches `ApplicationFrameWindow` AND the host exe
/// is `ApplicationFrameHost.exe`, preventing class-name spoofing.
fn resolve_uwp_owner(
    hwnd: HWND,
    host_pid: u32,
    class: &str,
    exe_of: &impl Fn(u32) -> Option<String>,
) -> (u32, isize) {
    if class != FRAME_HOST_CLASS {
        return (host_pid, hwnd.0 as isize);
    }
    if !exe_of(host_pid).is_some_and(|name| is_frame_host_exe(&name)) {
        return (host_pid, hwnd.0 as isize);
    }
    let mut children: Vec<HWND> = Vec::new();
    // SAFETY: callback only appends to `children`, which outlives the call.
    let _ = unsafe {
        EnumChildWindows(
            Some(hwnd),
            Some(collect_hwnd),
            LPARAM(&mut children as *mut Vec<HWND> as isize),
        )
    };
    for child in children {
        if class_name(child) == CORE_WINDOW_CLASS {
            let child_pid = pid_of(child);
            if child_pid != 0 && child_pid != host_pid {
                return (child_pid, child.0 as isize);
            }
        }
    }
    (host_pid, hwnd.0 as isize)
}

fn read_window_info(hwnd: HWND, exe_of: &impl Fn(u32) -> Option<String>) -> WindowInfo {
    // SAFETY: read-only queries on HWND; stale handles fail harmlessly.
    unsafe {
        let mut cloaked_u32 = 0u32;
        let cloaked = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked_u32 as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked_u32 != 0;

        let mut r = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            let _ = GetWindowRect(hwnd, &mut r);
        }

        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let class = class_name(hwnd);
        let raw_pid = pid_of(hwnd);
        let (pid, _) = resolve_uwp_owner(hwnd, raw_pid, &class, exe_of);
        let exe_name = exe_of(pid).unwrap_or_default();
        let title = window_title(hwnd);
        let mut affinity = 0u32;
        // Unreadable affinity counts as excluded so it never falsely covers a vault.
        let excluded_from_capture =
            GetWindowDisplayAffinity(hwnd, &mut affinity).is_err() || affinity != 0;
        let is_password_manager = privacy::is_password_manager_window(&exe_name, &title);

        WindowInfo {
            hwnd: hwnd.0 as isize,
            pid,
            title,
            class_name: class,
            exe_name,
            bounds: RectPx {
                x: r.left,
                y: r.top,
                w: r.right.saturating_sub(r.left),
                h: r.bottom.saturating_sub(r.top),
            },
            visible: IsWindowVisible(hwnd).as_bool(),
            cloaked,
            iconic: IsIconic(hwnd).as_bool(),
            tool: (ex & WS_EX_TOOLWINDOW.0) != 0 && (ex & WS_EX_APPWINDOW.0) == 0,
            see_through: (ex & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0)) != 0,
            excluded_from_capture,
            is_password_manager,
        }
    }
}

/// Enumerate all top-level windows in topmost-first Z-order, failing closed if EnumWindows errors.
pub fn try_enumerate_windows() -> crate::types::Result<Vec<WindowInfo>> {
    let mut hwnds: Vec<HWND> = Vec::new();
    // SAFETY: callback only appends to `hwnds`, which outlives EnumWindows.
    if let Err(err) = unsafe {
        EnumWindows(
            Some(collect_hwnd),
            LPARAM(&mut hwnds as *mut Vec<HWND> as isize),
        )
    } {
        return Err(crate::types::BuddyError::Capture(format!(
            "EnumWindows failed (refusing unredacted capture): {err}"
        )));
    }
    let cache: RefCell<HashMap<u32, Option<String>>> = RefCell::new(HashMap::new());
    let exe_of = |pid: u32| -> Option<String> {
        cache
            .borrow_mut()
            .entry(pid)
            .or_insert_with(|| com::process_exe_name(pid))
            .clone()
    };
    Ok(hwnds
        .into_iter()
        .map(|h| read_window_info(h, &exe_of))
        .collect())
}

/// Enumerate all top-level windows in topmost-first Z-order.
pub fn enumerate_windows() -> Vec<WindowInfo> {
    try_enumerate_windows().unwrap_or_default()
}

/// Return the owning `(pid, root_hwnd)` for a raw top-level window handle,
/// resolving UWP `CoreWindow` ownership safely when applicable.
pub fn owner_of(raw_hwnd: isize) -> (u32, isize) {
    let hwnd = hwnd_from_raw(raw_hwnd);
    let class = class_name(hwnd);
    let pid = pid_of(hwnd);
    resolve_uwp_owner(hwnd, pid, &class, &com::process_exe_name)
}

/// Metadata for the current foreground window, if any.
pub fn foreground_window() -> Option<WindowInfo> {
    // SAFETY: query-only Win32 call.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    Some(read_window_info(hwnd, &com::process_exe_name))
}

fn exe_stem_lower(exe_name: &str) -> String {
    let file = exe_name.rsplit(['\\', '/']).next().unwrap_or(exe_name);
    let stem = file
        .strip_suffix(".exe")
        .or_else(|| file.strip_suffix(".EXE"))
        .unwrap_or(file);
    stem.to_ascii_lowercase()
}

/// Pick the best visible non-cloaked window matching `query` by executable stem or title.
/// Ranking: exact exe stem > exe stem substring > title substring, preferring non-iconic
/// windows and topmost Z-order on ties.
pub fn find_window_by_title_or_app(query: &str) -> Option<WindowInfo> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let needle_stem = exe_stem_lower(&needle);
    let mut best: Option<(u8, WindowInfo)> = None;
    for w in enumerate_windows() {
        if !w.visible || w.cloaked || (w.bounds.is_empty() && !w.iconic) {
            continue;
        }
        let stem = exe_stem_lower(&w.exe_name);
        let title = w.title.to_ascii_lowercase();
        let base_score = if !needle_stem.is_empty() && stem == needle_stem {
            3u8
        } else if !needle_stem.is_empty() && stem.contains(&needle_stem) {
            2u8
        } else if title.contains(&needle) {
            1u8
        } else {
            continue;
        };
        let score = base_score * 2 + u8::from(!w.iconic);
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, w));
        }
    }
    best.map(|(_, w)| w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_host_matching_is_case_insensitive_basename_only() {
        assert!(is_frame_host_exe("ApplicationFrameHost.exe"));
        assert!(is_frame_host_exe(r"C:\Windows\System32\applicationframehost.EXE"));
        assert!(!is_frame_host_exe("NotApplicationFrameHost.exe"));
        assert!(!is_frame_host_exe("ApplicationFrameHost.exe.evil"));
    }

    #[test]
    fn enumerate_windows_smoke() {
        // Headless sandboxes may return zero windows; must never panic.
        let wins = enumerate_windows();
        for w in &wins {
            if w.is_password_manager {
                assert!(
                    privacy::is_password_manager_window(&w.exe_name, &w.title),
                    "flag mismatch for {} / {}",
                    w.exe_name,
                    w.title
                );
            }
        }
        assert!(find_window_by_title_or_app("   ").is_none());
        let _ = foreground_window();
    }
}
