#[cfg(windows)]
fn enable_per_monitor_dpi_v2() -> Result<bool, windows::core::Error> {
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };

    // SAFETY: Process-wide DPI awareness is set once at startup before creating any window.
    match unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        Ok(()) => Ok(true),
        // ERROR_ACCESS_DENIED (0x80070005) means the manifest/host already locked DPI awareness.
        Err(err) if err.code().0 as u32 == 0x80070005 => Ok(false),
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
fn display_metrics() -> (u32, i32, i32) {
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    // SAFETY: Read-only Win32 metric queries with no borrowed pointers.
    unsafe {
        (
            GetDpiForSystem(),
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    }
}

#[cfg(not(windows))]
fn enable_per_monitor_dpi_v2() -> Result<bool, std::io::Error> {
    Ok(false)
}

#[cfg(not(windows))]
fn display_metrics() -> (u32, i32, i32) {
    (96, 0, 0)
}

fn startup_summary(dpi_v2_applied: bool, dpi: u32, width: i32, height: i32) -> String {
    let scale_pct = (dpi as f32 / 96.0 * 100.0).round() as u32;
    format!(
        "buddy v{} starting (dpi_v2_applied={}, system_dpi={} ({}%), primary={}x{})",
        env!("CARGO_PKG_VERSION"),
        dpi_v2_applied,
        dpi,
        scale_pct,
        width,
        height
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dpi_v2_applied = enable_per_monitor_dpi_v2()?;
    let (dpi, width, height) = display_metrics();
    println!("{}", startup_summary(dpi_v2_applied, dpi, width, height));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_summary_formats_scale_percent() {
        let line = startup_summary(true, 120, 1920, 1200);
        assert!(line.contains("dpi_v2_applied=true"));
        assert!(line.contains("system_dpi=120 (125%)"));
        assert!(line.contains("primary=1920x1200"));
    }

    #[cfg(windows)]
    #[test]
    fn dpi_setup_and_metrics_succeed() {
        let _applied = enable_per_monitor_dpi_v2().expect("DPI setup should succeed or be pre-set");
        let (dpi, width, height) = display_metrics();
        assert!(dpi >= 96);
        assert!(width > 0 && height > 0);
    }
}
