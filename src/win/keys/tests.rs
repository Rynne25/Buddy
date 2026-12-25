use windows::Win32::UI::Input::KeyboardAndMouse::{
    KEYEVENTF_UNICODE, VK_DELETE, VK_ESCAPE, VK_F1, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_NEXT, VK_RETURN, VK_SPACE, VK_TAB, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};

use super::*;

#[test]
fn to_abs_virtual_single_1920x1200_vectors() {
    assert_eq!(to_abs_virtual(0, 0, 0, 0, 1920, 1200), (17, 27));
    assert_eq!(to_abs_virtual(1919, 1199, 0, 0, 1920, 1200), (65519, 65509));
    // Out-of-bounds pixels clamp cleanly inside virtual screen edges.
    assert_eq!(to_abs_virtual(-50, -10, 0, 0, 1920, 1200), (17, 27));
    assert_eq!(to_abs_virtual(5000, 9999, 0, 0, 1920, 1200), (65519, 65509));
}

#[test]
fn to_abs_virtual_negative_multimonitor_coords() {
    assert_eq!(to_abs_virtual(-1920, 0, -1920, 0, 3840, 1200), (9, 27));
    assert_eq!(to_abs_virtual(1919, 1199, -1920, 0, 3840, 1200), (65527, 65509));
    assert_eq!(to_abs_virtual(0, 0, 0, 0, 0, 1200), (0, 27));
    assert_eq!(to_abs_virtual(0, 0, 0, 0, 0, 0), (0, 0));
}

#[test]
fn map_key_name_covers_common_keys() {
    assert_eq!(map_key_name("ctrl"), Some(VK_LCONTROL));
    assert_eq!(map_key_name("Primary"), Some(VK_LCONTROL));
    assert_eq!(map_key_name("meta"), Some(VK_LWIN));
    assert_eq!(map_key_name("esc"), Some(VK_ESCAPE));
    assert_eq!(map_key_name("enter"), Some(VK_RETURN));
    assert_eq!(map_key_name("pgdn"), Some(VK_NEXT));
    assert_eq!(map_key_name("f12"), Some(VIRTUAL_KEY(VK_F1.0 + 11)));
    assert_eq!(map_key_name("a"), Some(VIRTUAL_KEY(b'A' as u16)));
    assert_eq!(map_key_name("7"), Some(VIRTUAL_KEY(b'7' as u16)));
    assert_eq!(map_key_name("volumeup"), Some(VK_VOLUME_UP));
    assert_eq!(map_key_name("volumedown"), Some(VK_VOLUME_DOWN));
    assert_eq!(map_key_name("volumemute"), Some(VK_VOLUME_MUTE));
    assert_eq!(map_key_name("invalid_key"), None);
}

#[test]
fn blocked_shortcuts_rejected() {
    assert!(is_blocked_shortcut(&[VK_LCONTROL, VK_LMENU, VK_DELETE]));
    assert!(is_blocked_shortcut(&[VK_LWIN, VIRTUAL_KEY(b'R' as u16)]));
    assert!(is_blocked_shortcut(&[VK_LCONTROL, VK_SPACE]));
    assert!(!is_blocked_shortcut(&[VK_LCONTROL, VIRTUAL_KEY(b'C' as u16)]));
}

#[test]
fn held_layout_tracks_and_clears_lifo_with_tags() {
    let mut held = HeldLayout::new();
    held.hold_key_with_layout(VK_LCONTROL, 0x0409);
    held.hold_key_with_layout(VK_LSHIFT, 0x0409);
    held.hold_key_with_layout(VIRTUAL_KEY(b'A' as u16), 0x042A);
    held.hold_button(MouseButton::Left);
    assert_eq!(held.held_modifiers(), vec![VK_LCONTROL.0, VK_LSHIFT.0]);

    let releases = held.clear_and_build_release_inputs();
    assert!(held.is_empty());
    assert_eq!(releases.len(), 4);
    unsafe {
        assert_eq!(releases[0].Anonymous.ki.wVk, VIRTUAL_KEY(b'A' as u16));
        assert_eq!(releases[0].Anonymous.ki.dwExtraInfo, EVENT_TAG);
        assert!(releases[0].Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP));
        assert_eq!(releases[1].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(releases[2].Anonymous.ki.wVk, VK_LCONTROL);
        assert_eq!(releases[3].r#type, INPUT_MOUSE);
        assert_eq!(releases[3].Anonymous.mi.dwExtraInfo, EVENT_TAG);
        assert_eq!(releases[3].Anonymous.mi.dwFlags, MOUSEEVENTF_LEFTUP);
    }
}

#[test]
fn build_unicode_char_inputs_handles_vietnamese_and_emoji_surrogates() {
    let cr = build_unicode_char_inputs('\r');
    assert!(cr.is_empty());

    let nl = build_unicode_char_inputs('\n');
    assert_eq!(nl.len(), 2);
    unsafe { assert_eq!(nl[0].Anonymous.ki.wVk, VK_RETURN) };

    let tab = build_unicode_char_inputs('\t');
    assert_eq!(tab.len(), 2);
    unsafe { assert_eq!(tab[0].Anonymous.ki.wVk, VK_TAB) };

    // Vietnamese character 'ệ' (U+1EC7) fits in one UTF-16 code unit -> down + up.
    let vn = build_unicode_char_inputs('ệ');
    assert_eq!(vn.len(), 2);
    unsafe {
        assert_eq!(vn[0].Anonymous.ki.wVk, VIRTUAL_KEY(0));
        assert_eq!(vn[0].Anonymous.ki.wScan, 'ệ' as u16);
        assert_eq!(vn[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
        assert_eq!(vn[0].Anonymous.ki.dwExtraInfo, EVENT_TAG);
        assert_eq!(
            vn[1].Anonymous.ki.dwFlags,
            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
        );
    }

    // Emoji '🚀' (U+1F680) encodes as surrogate pair [0xD83D, 0xDE80] -> 4 inputs.
    let emoji = build_unicode_char_inputs('🚀');
    assert_eq!(emoji.len(), 4);
    unsafe {
        assert_eq!(emoji[0].Anonymous.ki.wScan, 0xD83D);
        assert_eq!(emoji[1].Anonymous.ki.wScan, 0xD83D);
        assert_eq!(emoji[2].Anonymous.ki.wScan, 0xDE80);
        assert_eq!(emoji[3].Anonymous.ki.wScan, 0xDE80);
        assert_eq!(emoji[2].Anonymous.ki.dwExtraInfo, EVENT_TAG);
        assert_eq!(
            emoji[3].Anonymous.ki.dwFlags,
            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
        );
    }
}
