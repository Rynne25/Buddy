use std::time::Instant;

use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_I4};
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded, IUIAutomationElement,
    IUIAutomationValuePattern, ToggleState_Off, ToggleState_On,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_IsDialogPropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_ToggleToggleStatePropertyId, UIA_ValuePatternId, UIA_WindowIsModalPropertyId,
};
use windows::core::Interface;

use crate::types::{AxNode, BuddyError, RectPx};

use super::{
    MAX_DEPTH, MAX_NODES, SECURE_BACKGROUND_FOCUS, clamp_rect, clip_value, is_dialog_node,
    rects_match_1px, resolve_is_password, role_name, sanitize_password_node, should_read_value,
};

fn read_cached_bool(el: &IUIAutomationElement, prop_id: windows::Win32::UI::Accessibility::UIA_PROPERTY_ID) -> Option<bool> {
    let var = unsafe { el.GetCachedPropertyValue(prop_id).ok()? };
    variant_to_bool(&var)
}

fn read_cached_i32(el: &IUIAutomationElement, prop_id: windows::Win32::UI::Accessibility::UIA_PROPERTY_ID) -> Option<i32> {
    let var = unsafe { el.GetCachedPropertyValue(prop_id).ok()? };
    variant_to_i32(&var)
}

fn variant_to_bool(var: &VARIANT) -> Option<bool> {
    unsafe {
        let inner = &var.Anonymous.Anonymous;
        if inner.vt == VT_BOOL {
            Some(inner.Anonymous.boolVal.as_bool())
        } else {
            None
        }
    }
}

fn variant_to_i32(var: &VARIANT) -> Option<i32> {
    unsafe {
        let inner = &var.Anonymous.Anonymous;
        if inner.vt == VT_I4 {
            Some(inner.Anonymous.lVal)
        } else {
            None
        }
    }
}

fn raw_rect(el: &IUIAutomationElement) -> RectPx {
    match unsafe { el.CachedBoundingRectangle() } {
        Ok(r) => RectPx {
            x: r.left,
            y: r.top,
            w: r.right.saturating_sub(r.left),
            h: r.bottom.saturating_sub(r.top),
        },
        Err(_) => RectPx::default(),
    }
}

pub(super) fn walk_element(
    el: &IUIAutomationElement,
    frame_rect: RectPx,
    under_password: bool,
    depth: usize,
    deadline: Instant,
    count: &mut usize,
    next_id: &mut usize,
) -> Option<AxNode> {
    if *count >= MAX_NODES || depth > MAX_DEPTH || Instant::now() >= deadline {
        return None;
    }
    *count += 1;

    // Skip offscreen nodes (missing property treated as visible so root/win32 controls stay).
    if unsafe { el.CachedIsOffscreen() }
        .map(|b| b.as_bool())
        .unwrap_or(false)
        && depth > 0
    {
        return None;
    }

    let is_password =
        resolve_is_password(unsafe { el.CachedIsPassword() }.map(|b| b.as_bool()).map_err(|_| ()));
    let secret = under_password || is_password;
    let control_type = unsafe { el.CachedControlType() }.map(|c| c.0).unwrap_or(0);
    let name = unsafe { el.CachedName() }
        .map(|s| s.to_string())
        .unwrap_or_default();
    let automation_id = unsafe { el.CachedAutomationId() }
        .map(|s| s.to_string())
        .unwrap_or_default();
    let help_text = unsafe { el.CachedHelpText() }
        .map(|s| s.to_string())
        .unwrap_or_default();
    let class_name = unsafe { el.CachedClassName() }
        .map(|s| s.to_string())
        .unwrap_or_default();
    let is_enabled = unsafe { el.CachedIsEnabled() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let has_keyboard_focus = unsafe { el.CachedHasKeyboardFocus() }
        .map(|b| b.as_bool())
        .unwrap_or(false);
    let hwnd = unsafe { el.CachedNativeWindowHandle() }
        .map(|h| h.0 as isize)
        .unwrap_or(0);
    let pid = unsafe { el.CachedProcessId() }.unwrap_or(0).max(0) as u32;
    let rect = raw_rect(el);
    let effective_clip = if frame_rect.is_empty() {
        rect
    } else {
        frame_rect
    };
    let clamped = clamp_rect(rect, effective_clip).unwrap_or_default();

    let uia_is_dialog = read_cached_bool(el, UIA_IsDialogPropertyId).unwrap_or(false);
    let is_modal = read_cached_bool(el, UIA_WindowIsModalPropertyId).unwrap_or(false);
    let is_dialog = if secret {
        false
    } else {
        is_dialog_node(&class_name, uia_is_dialog)
    };

    let supports_invoke = read_cached_bool(el, UIA_IsInvokePatternAvailablePropertyId).unwrap_or(false);
    let supports_toggle = read_cached_bool(el, UIA_IsTogglePatternAvailablePropertyId).unwrap_or(false);
    let supports_select =
        read_cached_bool(el, UIA_IsSelectionItemPatternAvailablePropertyId).unwrap_or(false);
    let supports_expand =
        read_cached_bool(el, UIA_IsExpandCollapsePatternAvailablePropertyId).unwrap_or(false);
    let supports_value = read_cached_bool(el, UIA_IsValuePatternAvailablePropertyId).unwrap_or(false);

    let toggled = if supports_toggle {
        read_cached_i32(el, UIA_ToggleToggleStatePropertyId).and_then(|s| match s {
            x if x == ToggleState_On.0 => Some(true),
            x if x == ToggleState_Off.0 => Some(false),
            _ => None,
        })
    } else {
        None
    };
    let selected = if supports_select {
        read_cached_bool(el, UIA_SelectionItemIsSelectedPropertyId)
    } else {
        None
    };
    let expanded = if supports_expand {
        read_cached_i32(el, UIA_ExpandCollapseExpandCollapseStatePropertyId).and_then(|s| match s {
            x if x == ExpandCollapseState_Expanded.0 => Some(true),
            x if x == ExpandCollapseState_Collapsed.0 => Some(false),
            _ => None,
        })
    } else {
        None
    };

    // Never read ValuePattern.Value on password fields or their descendants.
    let value = if supports_value && should_read_value(control_type, is_password, under_password) {
        unsafe { el.GetCurrentPattern(UIA_ValuePatternId) }
            .ok()
            .and_then(|p| p.cast::<IUIAutomationValuePattern>().ok())
            .and_then(|vp| unsafe { vp.CurrentValue().ok() })
            .map(|b| clip_value(&b.to_string()))
    } else {
        None
    };

    let id = *next_id;
    *next_id += 1;

    let mut children = Vec::new();
    if !secret
        && depth < MAX_DEPTH
        && *count < MAX_NODES
        && Instant::now() < deadline
        && let Ok(arr) = unsafe { el.GetCachedChildren() }
    {
        let len = unsafe { arr.Length() }.unwrap_or(0).max(0);
        for i in 0..len {
            if *count >= MAX_NODES || Instant::now() >= deadline {
                break;
            }
            if let Ok(child) = unsafe { arr.GetElement(i) } {
                let child_clip = if clamped.is_empty() {
                    effective_clip
                } else {
                    clamped
                };
                if let Some(child_node) = walk_element(
                    &child,
                    child_clip,
                    secret,
                    depth + 1,
                    deadline,
                    count,
                    next_id,
                ) {
                    children.push(child_node);
                }
            }
        }
    }

    let mut node = AxNode {
        id,
        role: role_name(control_type).to_string(),
        control_type,
        name,
        automation_id,
        help_text,
        value,
        is_enabled,
        is_password: secret,
        has_keyboard_focus,
        toggled,
        selected,
        expanded,
        is_dialog,
        is_modal,
        hwnd,
        pid,
        rect: clamped,
        frame_rect,
        supports_invoke,
        supports_toggle,
        supports_select,
        supports_expand,
        supports_value,
        children,
    };
    sanitize_password_node(&mut node);
    Some(node)
}

pub(super) fn find_live_element(
    el: &IUIAutomationElement,
    target: &AxNode,
    under_password: bool,
    depth: usize,
    deadline: Instant,
    count: &mut usize,
) -> std::result::Result<Option<IUIAutomationElement>, BuddyError> {
    if *count >= MAX_NODES || depth > MAX_DEPTH || Instant::now() >= deadline {
        return Ok(None);
    }
    *count += 1;

    let is_password =
        resolve_is_password(unsafe { el.CachedIsPassword() }.map(|b| b.as_bool()).map_err(|_| ()));
    let secret = under_password || is_password;
    let control_type = unsafe { el.CachedControlType() }.map(|c| c.0).unwrap_or(0);
    let name = unsafe { el.CachedName() }
        .map(|s| s.to_string())
        .unwrap_or_default();
    let auto_id = unsafe { el.CachedAutomationId() }
        .map(|s| s.to_string())
        .unwrap_or_default();
    let raw = raw_rect(el);
    let clipped = clamp_rect(raw, target.frame_rect).unwrap_or(raw);

    if control_type == target.control_type
        && name == target.name
        && auto_id == target.automation_id
        && (rects_match_1px(raw, target.rect) || rects_match_1px(clipped, target.rect))
    {
        if secret {
            return Err(BuddyError::Uia(SECURE_BACKGROUND_FOCUS.to_string()));
        }
        return Ok(Some(el.clone()));
    }

    if secret {
        return Ok(None);
    }
    if let Ok(arr) = unsafe { el.GetCachedChildren() } {
        let len = unsafe { arr.Length() }.unwrap_or(0).max(0);
        for i in 0..len {
            if *count >= MAX_NODES || Instant::now() >= deadline {
                break;
            }
            if let Ok(child) = unsafe { arr.GetElement(i) }
                && let Some(found) = find_live_element(
                    &child,
                    target,
                    secret,
                    depth + 1,
                    deadline,
                    count,
                )?
            {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}
