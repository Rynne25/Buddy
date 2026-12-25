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
