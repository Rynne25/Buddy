//! COM/WinRT apartment guards, PerMonitorV2 DPI setup, live monitor enumeration,
//! and process identity helpers (PID + creation FILETIME to prevent PID reuse).

use std::marker::PhantomData;

use windows::Win32::Foundation::{
    CloseHandle, E_ACCESSDENIED, FILETIME, HANDLE, LPARAM, RECT, RPC_E_CHANGED_MODE, S_FALSE,
    S_OK, WAIT_TIMEOUT,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::System::WinRT::{
    RO_INIT_MULTITHREADED, RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::{BOOL, PWSTR};

use crate::types::{BuddyError, RectPx, Result, TargetBinding};

/// RAII guard for COM apartment initialization on the current thread.
///
/// Treats `RPC_E_CHANGED_MODE` as success without calling `CoUninitialize` on drop,
/// preventing mismatched uninitialization when a thread already holds another apartment.
pub struct ComGuard {
    should_uninit: bool,
    _not_send: PhantomData<*const ()>,
}

impl ComGuard {
    pub fn init_mta() -> Result<Self> {
        Self::init(COINIT_MULTITHREADED)
    }

    pub fn init_sta() -> Result<Self> {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    fn init(mode: windows::Win32::System::Com::COINIT) -> Result<Self> {
        // SAFETY: CoInitializeEx only affects the calling thread's apartment state.
        let hr = unsafe { CoInitializeEx(None, mode) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
                _not_send: PhantomData,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
                _not_send: PhantomData,
            })
        } else {
            Err(BuddyError::Capture(format!(
                "CoInitializeEx failed: {}",
                windows::core::Error::from_hresult(hr)
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: balanced with S_OK/S_FALSE from CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// RAII guard for WinRT apartment initialization on the current thread.
pub struct WinRtGuard {
    should_uninit: bool,
    _not_send: PhantomData<*const ()>,
}

impl WinRtGuard {
    pub fn init_mta() -> Result<Self> {
        Self::init(RO_INIT_MULTITHREADED)
    }

    pub fn init_sta() -> Result<Self> {
        Self::init(RO_INIT_SINGLETHREADED)
    }

    fn init(mode: windows::Win32::System::WinRT::RO_INIT_TYPE) -> Result<Self> {
        // SAFETY: RoInitialize only affects the calling thread's WinRT apartment state.
        let res = unsafe { RoInitialize(mode) };
        match res {
            Ok(()) => Ok(Self {
                should_uninit: true,
                _not_send: PhantomData,
            }),
            Err(e) if e.code() == RPC_E_CHANGED_MODE => Ok(Self {
                should_uninit: false,
                _not_send: PhantomData,
            }),
            Err(e) => Err(BuddyError::Capture(format!("RoInitialize failed: {e}"))),
        }
    }
}

impl Drop for WinRtGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: balanced with Ok(()) from RoInitialize on this thread.
            unsafe { RoUninitialize() };
        }
    }
}

/// Enable `PerMonitorV2` DPI awareness so all Win32/UIA/WGC coordinates are physical pixels.
/// Returns `true` if newly applied or already set via process manifest.
pub fn ensure_per_monitor_dpi_v2() -> bool {
    // SAFETY: process-wide DPI awareness configuration with a constant context handle.
    match unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        Ok(()) => true,
        Err(e) => e.code() == E_ACCESSDENIED,
    }
}

/// Enumerate active monitors sorted primary-first, then left-to-right, top-to-bottom.
pub(crate) fn display_monitors() -> Vec<(HMONITOR, RectPx)> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        // SAFETY: lparam points to `found`, which lives for the duration of EnumDisplayMonitors.
        let out = unsafe { &mut *(lparam.0 as *mut Vec<(HMONITOR, bool, RectPx)>) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: valid HMONITOR from callback and properly sized MONITORINFO.
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            let r = info.rcMonitor;
            let rect = RectPx {
                x: r.left,
                y: r.top,
                w: r.right.saturating_sub(r.left),
                h: r.bottom.saturating_sub(r.top),
            };
            if !rect.is_empty() {
                out.push((monitor, (info.dwFlags & MONITORINFOF_PRIMARY) != 0, rect));
            }
        }
        BOOL(1)
    }

    let mut found: Vec<(HMONITOR, bool, RectPx)> = Vec::new();
    // SAFETY: callback only pushes into `found`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut found as *mut _ as isize),
        )
    };
    found.sort_by_key(|(_, primary, r)| (!*primary, r.x, r.y));
    found.into_iter().map(|(h, _, r)| (h, r)).collect()
}

/// Live physical-pixel rectangles of connected displays (primary first).
pub fn display_rects() -> Vec<RectPx> {
    display_monitors().into_iter().map(|(_, r)| r).collect()
}

struct ProcessHandle(HANDLE);

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: handle was acquired from OpenProcess and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn open_process(pid: u32) -> Option<ProcessHandle> {
    if pid == 0 {
        return None;
    }
    // SAFETY: limited query + synchronize access only; owned by ProcessHandle.
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, pid) }
        .ok()
        .map(ProcessHandle)
}

/// Combine 32-bit FILETIME halves into a 64-bit tick count (100 ns since 1601).
pub(crate) fn filetime_to_u64(low: u32, high: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

/// Creation timestamp (FILETIME ticks) of a live process, or `None` if exited/unreadable.
pub fn process_start_time(pid: u32) -> Option<u64> {
    let proc_handle = open_process(pid)?;
    // A process object stays alive while handles remain; signaled means it has exited.
    // SAFETY: zero-timeout wait on an owned process handle.
    if unsafe { WaitForSingleObject(proc_handle.0, 0) } != WAIT_TIMEOUT {
        return None;
    }
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: four valid out-pointers for the duration of the call.
    unsafe {
        GetProcessTimes(
            proc_handle.0,
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let ticks = filetime_to_u64(created.dwLowDateTime, created.dwHighDateTime);
    (ticks != 0).then_some(ticks)
}

/// Full Win32 image path for a running process.
pub fn process_image_path(pid: u32) -> Option<String> {
    let proc_handle = open_process(pid)?;
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buf holds `len` UTF-16 code units; len is updated to written length.
    unsafe {
        QueryFullProcessImageNameW(
            proc_handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Executable file name (basename, e.g. `notepad.exe`) for a running process.
pub fn process_exe_name(pid: u32) -> Option<String> {
    let path = process_image_path(pid)?;
    let name = path.rsplit(['\\', '/']).next().unwrap_or(&path);
    (!name.is_empty()).then(|| name.to_string())
}

/// Stable `(pid, start_time)` binding for a currently running process.
pub fn target_binding(pid: u32) -> Option<TargetBinding> {
    Some(TargetBinding {
        pid,
        start_time: process_start_time(pid)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn com_guard_handles_reinit_and_changed_mode() {
        let g1 = ComGuard::init_mta().expect("MTA init");
        // Calling STA on an MTA thread returns RPC_E_CHANGED_MODE and must not panic or uninit.
        let g2 = ComGuard::init_sta().expect("changed mode handled safely");
        assert!(!g2.should_uninit);
        drop(g2);
        drop(g1);
    }

    #[test]
    fn process_identity_works_for_current_and_exited_process() {
        let me = std::process::id();
        let b1 = target_binding(me).expect("current process binding");
        let b2 = target_binding(me).expect("stable binding");
        assert_eq!(b1, b2);
        assert!(
            process_exe_name(me)
                .expect("exe name")
                .to_ascii_lowercase()
                .ends_with(".exe")
        );
        assert_eq!(target_binding(0), None);

        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .expect("spawn cmd");
        let pid = child.id();
        child.wait().expect("wait cmd");
        assert_eq!(process_start_time(pid), None);
    }

    #[test]
    fn filetime_combines_halves() {
        assert_eq!(filetime_to_u64(0x0000_0001, 0x01DB_0000), 0x01DB_0000_0000_0001);
    }

    #[test]
    fn dpi_and_displays_smoke() {
        let _ = ensure_per_monitor_dpi_v2();
        let rects = display_rects();
        for r in &rects {
            assert!(!r.is_empty(), "empty display rect: {r:?}");
        }
    }
}
