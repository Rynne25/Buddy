use crate::ai::http::{PlanContent, PlanPart};
use crate::types::{BuddyError, DesktopAction, RectPx, Result, ScreenFrame};
use crate::win::audio::AudioDeviceInfo;
use crate::win::com::display_rects;
use crate::win::frame::crop_bgra;

pub(super) fn resolve_action_to_screen(
    action: &DesktopAction,
    rect: RectPx,
    cursor_pos: Option<(i32, i32)>,
) -> DesktopAction {
    let sentinel = crate::fast_path::CURSOR_COORD_SENTINEL;
    let scale = |nx: i32, ny: i32| -> (i32, i32) {
        let fallback = cursor_pos.unwrap_or((rect.x + rect.w / 2, rect.y + rect.h / 2));
        let px = if nx == sentinel {
            fallback.0
        } else {
            rect.x + (nx.clamp(0, 1000) as i64 * rect.w as i64 / 1000) as i32
        };
        let py = if ny == sentinel {
            fallback.1
        } else {
            rect.y + (ny.clamp(0, 1000) as i64 * rect.h as i64 / 1000) as i32
        };
        (px, py)
    };
    match action {
        DesktopAction::Click {
            x,
            y,
            button,
            target_name,
        } => {
            let (px, py) = scale(*x, *y);
            DesktopAction::Click {
                x: px,
                y: py,
                button: *button,
                target_name: target_name.clone(),
            }
        }
        DesktopAction::DoubleClick { x, y, target_name } => {
            let (px, py) = scale(*x, *y);
            DesktopAction::DoubleClick {
                x: px,
                y: py,
                target_name: target_name.clone(),
            }
        }
        DesktopAction::Move { x, y } => {
            let (px, py) = scale(*x, *y);
            DesktopAction::Move { x: px, y: py }
        }
        DesktopAction::Scroll { x, y, dx, dy } => {
            let (px, py) = match (x, y) {
                (Some(ix), Some(iy)) => {
                    let (a, b) = scale(*ix, *iy);
                    (Some(a), Some(b))
                }
                _ => (*x, *y),
            };
            DesktopAction::Scroll {
                x: px,
                y: py,
                dx: *dx,
                dy: *dy,
            }
        }
        _ => action.clone(),
    }
}


pub(super) fn prune_old_plan_screenshots(contents: &mut [PlanContent], keep_latest: usize) {
    let mut kept = 0usize;
    for content in contents.iter_mut().rev() {
        if content.role != "user" {
            continue;
        }
        let has_image = content.parts.iter().any(|p| {
            matches!(
                p,
                PlanPart::InlineData { mime_type, .. } if mime_type.starts_with("image/")
            )
        });
        if !has_image {
            continue;
        }
        kept += 1;
        if kept > keep_latest {
            content.parts.retain(|p| {
                !matches!(
                    p,
                    PlanPart::InlineData { mime_type, .. } if mime_type.starts_with("image/")
                )
            });
        }
    }
}


pub(super) fn action_target_label(action: &DesktopAction) -> Option<String> {
    match action {
        DesktopAction::Click {
            target_name: Some(name),
            ..
        }
        | DesktopAction::DoubleClick {
            target_name: Some(name),
            ..
        } if !name.trim().is_empty() => Some(name.clone()),
        DesktopAction::OpenApp { name } => Some(name.clone()),
        DesktopAction::OpenUrl { url } => Some(url.clone()),
        DesktopAction::FocusWindow { title_or_app } => Some(title_or_app.clone()),
        DesktopAction::KeyPress { keys } => Some(keys.join("+")),
        _ => None,
    }
}

pub(super) fn action_text_summary(action: &DesktopAction) -> Option<String> {
    match action {
        DesktopAction::Type { text } => Some(text.clone()),
        DesktopAction::OpenApp { name } => Some(format!("open app {name}")),
        DesktopAction::OpenUrl { url } => Some(format!("open url {url}")),
        DesktopAction::FocusWindow { title_or_app } => Some(format!("focus {title_or_app}")),
        DesktopAction::KeyPress { keys } => Some(format!("press {}", keys.join("+"))),
        DesktopAction::Click {
            target_name: Some(name),
            ..
        }
        | DesktopAction::DoubleClick {
            target_name: Some(name),
            ..
        } => Some(format!("click {name}")),
        DesktopAction::RunPsCmdlet { cmd } => serde_json::to_string(cmd).ok(),
        _ => None,
    }
}

pub(super) fn effective_speaker_is_fxsound(preferred: Option<&str>, speakers: &[AudioDeviceInfo]) -> bool {
    if let Some(name) = preferred.filter(|s| !s.trim().is_empty()) {
        return crate::win::audio::is_fxsound_name(name);
    }
    speakers.iter().any(|d| d.is_default && d.is_fxsound)
}

pub(super) fn focus_hwnd_checked(hwnd: isize) -> Result<()> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    let h = HWND(hwnd as *mut _);
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if !SetForegroundWindow(h).as_bool() {
            return Err(BuddyError::Input(format!(
                "SetForegroundWindow rejected hwnd {hwnd:#x}"
            )));
        }
    }
    Ok(())
}

pub(super) fn map_normalized_rect(x: i32, y: i32, w: i32, h: i32) -> RectPx {
    let Some(rect) = display_rects().into_iter().next() else {
        return RectPx { x, y, w, h };
    };
    let sx = rect.x + (x.clamp(0, 1000) as i64 * rect.w as i64 / 1000) as i32;
    let sy = rect.y + (y.clamp(0, 1000) as i64 * rect.h as i64 / 1000) as i32;
    let sw = (w.max(0) as i64 * rect.w as i64 / 1000) as i32;
    let sh = (h.max(0) as i64 * rect.h as i64 / 1000) as i32;
    RectPx {
        x: sx,
        y: sy,
        w: sw,
        h: sh,
    }
}

pub(super) fn action_target_rect_in_frame(action: &DesktopAction, frame: &ScreenFrame) -> Option<RectPx> {
    let screen_rect = action_target_rect(action)?;
    if frame.region.w <= 0 || frame.region.h <= 0 {
        return Some(screen_rect);
    }
    let rx = ((screen_rect.x - frame.region.x) as i64 * frame.width as i64 / frame.region.w as i64)
        as i32;
    let ry = ((screen_rect.y - frame.region.y) as i64 * frame.height as i64 / frame.region.h as i64)
        as i32;
    let rw = (screen_rect.w as i64 * frame.width as i64 / frame.region.w as i64).max(1) as i32;
    let rh = (screen_rect.h as i64 * frame.height as i64 / frame.region.h as i64).max(1) as i32;
    Some(RectPx {
        x: rx.clamp(0, frame.width as i32 - 1),
        y: ry.clamp(0, frame.height as i32 - 1),
        w: rw,
        h: rh,
    })
}

pub(super) fn build_preview_crop(
    frame: Option<&ScreenFrame>,
    action: &DesktopAction,
) -> (Option<crate::types::Bgra>, Option<RectPx>) {
    let Some(f) = frame else {
        return (None, None);
    };
    let Some(bgra) = &f.bgra else {
        return (None, None);
    };
    let Some(target) = action_target_rect_in_frame(action, f) else {
        return (None, None);
    };
    let pad = 64;
    let crop_rect = RectPx {
        x: (target.x - pad).max(0),
        y: (target.y - pad).max(0),
        w: target.w + pad * 2,
        h: target.h + pad * 2,
    };
    let crop = crop_bgra(bgra, crop_rect);
    let marker = crop.as_ref().map(|_| RectPx {
        x: target.x - crop_rect.x,
        y: target.y - crop_rect.y,
        w: target.w,
        h: target.h,
    });
    (crop, marker)
}

pub(super) fn action_target_rect(action: &DesktopAction) -> Option<RectPx> {
    let sentinel = crate::fast_path::CURSOR_COORD_SENTINEL;
    match action {
        DesktopAction::Click { x, y, .. } | DesktopAction::DoubleClick { x, y, .. } => {
            if *x == sentinel || *y == sentinel {
                return None;
            }
            Some(RectPx {
                x: x.saturating_sub(16),
                y: y.saturating_sub(16),
                w: 32,
                h: 32,
            })
        }
        DesktopAction::Mark { x, y, w, h, .. } => Some(RectPx {
            x: *x,
            y: *y,
            w: *w,
            h: *h,
        }),
        _ => None,
    }
}

