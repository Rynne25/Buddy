use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_I4};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, ToggleState_Off, ToggleState_On,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ClassNamePropertyId,
    UIA_ComboBoxControlTypeId, UIA_ControlTypePropertyId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ExpandCollapsePatternId,
    UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId, UIA_HelpTextPropertyId,
    UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_InvokePatternId,
    UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsInvokePatternAvailablePropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_LegacyIAccessiblePatternId,
    UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId, UIA_MenuControlTypeId,
    UIA_MenuItemControlTypeId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId,
    UIA_PaneControlTypeId, UIA_ProcessIdPropertyId, UIA_RadioButtonControlTypeId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_SliderControlTypeId,
    UIA_SpinnerControlTypeId, UIA_SplitButtonControlTypeId, UIA_TabItemControlTypeId,
    UIA_TextControlTypeId, UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId,
    UIA_ToolBarControlTypeId, UIA_TreeItemControlTypeId, UIA_ValuePatternId,
    UIA_WindowControlTypeId, UIA_WindowIsModalPropertyId,
};
use windows::core::{BSTR, Interface};

use crate::types::{AxNode, BuddyError, RectPx, Result};

pub const MAX_NODES: usize = 3000;
pub const MAX_DEPTH: usize = 40;
pub const MAX_VALUE_CHARS: usize = 200;
pub const NORMAL_TIME_CAP_MS: u64 = 600;
pub const LOOKUP_TIME_CAP_MS: u64 = 3000;
pub const CONNECTION_TIMEOUT_MS: u32 = 2000;
pub const TRANSACTION_TIMEOUT_MS: u32 = 2500;
pub const SECURE_BACKGROUND_FOCUS: &str = "SECURE_BACKGROUND_FOCUS";

// Verify core and dialog UIA property IDs match Windows SDK constants at compile time.
const _: () = assert!(UIA_BoundingRectanglePropertyId.0 == 30001);
const _: () = assert!(UIA_ProcessIdPropertyId.0 == 30002);
const _: () = assert!(UIA_ControlTypePropertyId.0 == 30003);
const _: () = assert!(UIA_NamePropertyId.0 == 30005);
const _: () = assert!(UIA_HasKeyboardFocusPropertyId.0 == 30008);
const _: () = assert!(UIA_IsEnabledPropertyId.0 == 30010);
const _: () = assert!(UIA_AutomationIdPropertyId.0 == 30011);
const _: () = assert!(UIA_ClassNamePropertyId.0 == 30012);
const _: () = assert!(UIA_HelpTextPropertyId.0 == 30013);
const _: () = assert!(UIA_IsPasswordPropertyId.0 == 30019);
const _: () = assert!(UIA_NativeWindowHandlePropertyId.0 == 30020);
const _: () = assert!(UIA_WindowIsModalPropertyId.0 == 30077);
const _: () = assert!(UIA_IsDialogPropertyId.0 == 30174);

/// Actions executed directly via UI Automation patterns without moving the physical cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiaAct {
    Invoke,
    Toggle,
    Select,
    Expand,
    Collapse,
    Focus,
    SetValue(String),
}

/// Thread-local MTA COM initialization guard; handles `RPC_E_CHANGED_MODE` gracefully.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_mta() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(BuddyError::Uia(format!("CoInitializeEx failed: {hr:?}")))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Wraps `CUIAutomation8` with bounded connection and transaction timeouts.
pub struct UiaClient {
    uia: IUIAutomation,
    _com: ComGuard,
}

impl UiaClient {
    pub fn new() -> Result<Self> {
        let com = ComGuard::init_mta()?;
        let uia: IUIAutomation =
            unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| BuddyError::Uia(format!("CUIAutomation8 init failed: {e}")))?;
        if let Ok(uia2) = uia.cast::<IUIAutomation2>() {
            unsafe {
                let _ = uia2.SetConnectionTimeout(CONNECTION_TIMEOUT_MS);
                let _ = uia2.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
            }
        }
        Ok(Self { uia, _com: com })
    }

    /// Builds a single subtree cache request for the 10 core IDs + best-effort dialog/state IDs.
    /// Intentionally never caches `ValuePattern.Value`.
    fn build_cache_request(&self) -> Result<IUIAutomationCacheRequest> {
        let req = unsafe { self.uia.CreateCacheRequest() }
            .map_err(|e| BuddyError::Uia(format!("CreateCacheRequest failed: {e}")))?;
        let cond = unsafe { self.uia.ControlViewCondition() }
            .map_err(|e| BuddyError::Uia(format!("ControlViewCondition failed: {e}")))?;
        unsafe {
            req.SetTreeScope(TreeScope_Subtree)
                .map_err(|e| BuddyError::Uia(format!("SetTreeScope failed: {e}")))?;
            req.SetTreeFilter(&cond)
                .map_err(|e| BuddyError::Uia(format!("SetTreeFilter failed: {e}")))?;

            // 10 required core property IDs.
            for prop in [
                UIA_BoundingRectanglePropertyId,
                UIA_ProcessIdPropertyId,
                UIA_ControlTypePropertyId,
                UIA_NamePropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_AutomationIdPropertyId,
                UIA_HelpTextPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_NativeWindowHandlePropertyId,
            ] {
                req.AddProperty(prop)
                    .map_err(|e| BuddyError::Uia(format!("AddProperty({prop:?}) failed: {e}")))?;
            }

            // 3 best-effort dialog property IDs + optional pattern/state metadata (never Value).
            for prop in [
                UIA_ClassNamePropertyId,
                UIA_WindowIsModalPropertyId,
                UIA_IsDialogPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsInvokePatternAvailablePropertyId,
                UIA_IsTogglePatternAvailablePropertyId,
                UIA_IsSelectionItemPatternAvailablePropertyId,
                UIA_IsExpandCollapsePatternAvailablePropertyId,
                UIA_IsValuePatternAvailablePropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
            ] {
                let _ = req.AddProperty(prop);
            }
        }
        Ok(req)
    }

    fn root_from_hwnd(&self, hwnd: isize) -> Result<(IUIAutomationElement, IUIAutomationCacheRequest)> {
        if hwnd == 0 {
            return Err(BuddyError::Uia("invalid hwnd (0)".into()));
        }
        let req = self.build_cache_request()?;
        let root = unsafe {
            self.uia
                .ElementFromHandleBuildCache(HWND(hwnd as *mut _), &req)
        }
        .map_err(|e| BuddyError::Uia(format!("ElementFromHandleBuildCache failed: {e}")))?;
        Ok((root, req))
    }

    /// Snapshots the UIA subtree of `hwnd` clamped to `frame_rect` with bounded nodes/depth/time.
    pub fn inspect_window(
        &self,
        hwnd: isize,
        frame_rect: RectPx,
        time_cap_ms: u64,
    ) -> Result<Vec<AxNode>> {
        let (root, _) = self.root_from_hwnd(hwnd)?;
        let deadline = Instant::now() + Duration::from_millis(time_cap_ms.max(50));
        let mut count = 0usize;
        let mut next_id = 1usize;
        let node = walk_element(
            &root,
            frame_rect,
            false,
            0,
            deadline,
            &mut count,
            &mut next_id,
        );
        Ok(node.into_iter().collect())
    }
}

/// Fail-closed password resolution: any error reading `IsPassword` is treated as secret.
pub fn resolve_is_password(cached: std::result::Result<bool, ()>) -> bool {
    cached.unwrap_or(true)
}

/// Returns true only when safe to read `ValuePattern.CurrentValue` after caching.
pub fn should_read_value(control_type: i32, is_password: bool, under_password: bool) -> bool {
    !is_password
        && !under_password
        && (control_type == UIA_EditControlTypeId.0 || control_type == UIA_ComboBoxControlTypeId.0)
}

/// Clips non-password text values to `MAX_VALUE_CHARS` on a valid UTF-8 char boundary.
pub fn clip_value(value: &str) -> String {
    match value.char_indices().nth(MAX_VALUE_CHARS) {
        Some((byte_idx, _)) => value[..byte_idx].to_string(),
        None => value.to_string(),
    }
}

/// Enforces fail-closed scrubbing on any node flagged as password or under a password subtree.
pub fn sanitize_password_node(node: &mut AxNode) {
    if node.is_password {
        node.value = None;
        node.is_dialog = false;
        node.children.clear();
    }
}

/// Detects UIA dialog flag or classic Win32 `#32770` dialog class.
pub fn is_dialog_node(class_name: &str, uia_is_dialog: bool) -> bool {
    uia_is_dialog || class_name == "#32770"
}

/// Clamps `rect` to `clip` (guards against fractional 125%-DPI rounding outside frame bounds).
/// Returns `None` when the clipped rectangle has width or height `< 1`.
pub fn clamp_rect(rect: RectPx, clip: RectPx) -> Option<RectPx> {
    if rect.is_empty() || clip.is_empty() {
        return None;
    }
    let x0 = rect.x.max(clip.x);
    let y0 = rect.y.max(clip.y);
    let x1 = rect.right().min(clip.right());
    let y1 = rect.bottom().min(clip.bottom());
    let w = x1 - x0;
    let h = y1 - y0;
    if w < 1 || h < 1 {
        None
    } else {
        Some(RectPx { x: x0, y: y0, w, h })
    }
}

/// Checks if two bounding rects match within `1 px` tolerance on every edge/size field.
pub fn rects_match_1px(a: RectPx, b: RectPx) -> bool {
    (a.x - b.x).abs() <= 1
        && (a.y - b.y).abs() <= 1
        && (a.w - b.w).abs() <= 1
        && (a.h - b.h).abs() <= 1
}

/// Returns a concise readable role label for a UIA control type ID.
pub fn role_name(control_type: i32) -> &'static str {
    match control_type {
        x if x == UIA_ButtonControlTypeId.0 => "button",
        x if x == UIA_EditControlTypeId.0 => "edit",
        x if x == UIA_ComboBoxControlTypeId.0 => "combobox",
        x if x == UIA_CheckBoxControlTypeId.0 => "checkbox",
        x if x == UIA_RadioButtonControlTypeId.0 => "radio",
        x if x == UIA_HyperlinkControlTypeId.0 => "hyperlink",
        x if x == UIA_MenuItemControlTypeId.0 => "menuitem",
        x if x == UIA_TabItemControlTypeId.0 => "tabitem",
        x if x == UIA_ListItemControlTypeId.0 => "listitem",
        x if x == UIA_TreeItemControlTypeId.0 => "treeitem",
        x if x == UIA_DocumentControlTypeId.0 => "document",
        x if x == UIA_WindowControlTypeId.0 => "window",
        x if x == UIA_PaneControlTypeId.0 => "pane",
        x if x == UIA_TextControlTypeId.0 => "text",
        x if x == UIA_ImageControlTypeId.0 => "image",
        x if x == UIA_GroupControlTypeId.0 => "group",
        x if x == UIA_MenuBarControlTypeId.0 => "menubar",
        x if x == UIA_MenuControlTypeId.0 => "menu",
        x if x == UIA_ToolBarControlTypeId.0 => "toolbar",
        x if x == UIA_SplitButtonControlTypeId.0 => "splitbutton",
        x if x == UIA_DataItemControlTypeId.0 => "dataitem",
        x if x == UIA_SliderControlTypeId.0 => "slider",
        x if x == UIA_SpinnerControlTypeId.0 => "spinner",
        _ => "control",
    }
}

fn is_interactive_control(node: &AxNode) -> bool {
    node.supports_invoke
        || node.supports_toggle
        || node.supports_select
        || node.supports_expand
        || node.supports_value
        || matches!(
            node.control_type,
            x if x == UIA_ButtonControlTypeId.0
                || x == UIA_EditControlTypeId.0
                || x == UIA_ComboBoxControlTypeId.0
                || x == UIA_CheckBoxControlTypeId.0
                || x == UIA_RadioButtonControlTypeId.0
                || x == UIA_HyperlinkControlTypeId.0
                || x == UIA_MenuItemControlTypeId.0
                || x == UIA_TabItemControlTypeId.0
                || x == UIA_ListItemControlTypeId.0
                || x == UIA_TreeItemControlTypeId.0
                || x == UIA_SplitButtonControlTypeId.0
        )
}

fn normalize_label(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Resolves a node matching `target_name` (exact normalized match first, then substring scoring).
/// Prefers enabled interactive controls when multiple nodes tie.
pub fn resolve_target<'a>(tree: &'a [AxNode], target_name: &str) -> Option<&'a AxNode> {
    let query = normalize_label(target_name);
    if query.is_empty() {
        return None;
    }

    let mut best: Option<(&'a AxNode, i32)> = None;
    let mut stack: Vec<&'a AxNode> = tree.iter().collect();
    while let Some(node) = stack.pop() {
        let name = normalize_label(&node.name);
        let auto_id = normalize_label(&node.automation_id);
        let help = normalize_label(&node.help_text);

        let base = if name == query && !name.is_empty() {
            1000
        } else if auto_id == query && !auto_id.is_empty() {
            900
        } else if !name.is_empty() && name.contains(&query) {
            500 - (name.len().saturating_sub(query.len()).min(200) as i32)
        } else if !auto_id.is_empty() && auto_id.contains(&query) {
            420 - (auto_id.len().saturating_sub(query.len()).min(200) as i32)
        } else if !help.is_empty() && help.contains(&query) {
            300 - (help.len().saturating_sub(query.len()).min(200) as i32)
        } else {
            0
        };

        if base > 0 {
            let mut score = base;
            if node.is_enabled {
                score += 60;
            }
            if is_interactive_control(node) {
                score += 40;
            }
            if best.is_none_or(|(_, s)| score > s) {
                best = Some((node, score));
            }
        }

        for child in &node.children {
            stack.push(child);
        }
    }

    best.map(|(node, _)| node)
}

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

fn walk_element(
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
    if !secret && depth < MAX_DEPTH && *count < MAX_NODES && Instant::now() < deadline {
        if let Ok(arr) = unsafe { el.GetCachedChildren() } {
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

fn find_live_element(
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
            if let Ok(child) = unsafe { arr.GetElement(i) } {
                if let Some(found) = find_live_element(
                    &child,
                    target,
                    secret,
                    depth + 1,
                    deadline,
                    count,
                )? {
                    return Ok(Some(found));
                }
            }
        }
    }
    Ok(None)
}

/// Re-locates `target_node` live within `1 px` tolerance and executes `act` via UIA patterns.
/// Refuses password fields (`SECURE_BACKGROUND_FOCUS`) and missing/moved targets (`"stale_target"`).
pub fn perform_uia_act(hwnd: isize, target_node: &AxNode, act: UiaAct) -> Result<bool> {
    if target_node.is_password {
        return Err(BuddyError::Uia(SECURE_BACKGROUND_FOCUS.to_string()));
    }
    let client = UiaClient::new()?;
    let (root, _) = client.root_from_hwnd(hwnd)?;
    let deadline = Instant::now() + Duration::from_millis(LOOKUP_TIME_CAP_MS);
    let mut count = 0usize;
    let el = find_live_element(&root, target_node, false, 0, deadline, &mut count)?
        .ok_or_else(|| BuddyError::Uia("stale_target".to_string()))?;

    unsafe {
        match act {
            UiaAct::Invoke => {
                if let Ok(p) = el
                    .GetCurrentPattern(UIA_InvokePatternId)
                    .and_then(|u| u.cast::<IUIAutomationInvokePattern>())
                {
                    p.Invoke()
                        .map_err(|e| BuddyError::Uia(format!("Invoke failed: {e}")))?;
                    Ok(true)
                } else if let Ok(p) = el
                    .GetCurrentPattern(UIA_LegacyIAccessiblePatternId)
                    .and_then(|u| u.cast::<IUIAutomationLegacyIAccessiblePattern>())
                    && p.CurrentDefaultAction()
                        .map(|s| !s.is_empty())
                        .unwrap_or(false)
                {
                    p.DoDefaultAction()
                        .map_err(|e| BuddyError::Uia(format!("DoDefaultAction failed: {e}")))?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            UiaAct::Toggle => {
                if let Ok(p) = el
                    .GetCurrentPattern(UIA_TogglePatternId)
                    .and_then(|u| u.cast::<IUIAutomationTogglePattern>())
                {
                    p.Toggle()
                        .map_err(|e| BuddyError::Uia(format!("Toggle failed: {e}")))?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            UiaAct::Select => {
                if let Ok(p) = el
                    .GetCurrentPattern(UIA_SelectionItemPatternId)
                    .and_then(|u| u.cast::<IUIAutomationSelectionItemPattern>())
                {
                    p.Select()
                        .map_err(|e| BuddyError::Uia(format!("Select failed: {e}")))?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            UiaAct::Expand => {
                if let Ok(p) = el
                    .GetCurrentPattern(UIA_ExpandCollapsePatternId)
                    .and_then(|u| u.cast::<IUIAutomationExpandCollapsePattern>())
                {
                    p.Expand()
                        .map_err(|e| BuddyError::Uia(format!("Expand failed: {e}")))?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            UiaAct::Collapse => {
                if let Ok(p) = el
                    .GetCurrentPattern(UIA_ExpandCollapsePatternId)
                    .and_then(|u| u.cast::<IUIAutomationExpandCollapsePattern>())
                {
                    p.Collapse()
                        .map_err(|e| BuddyError::Uia(format!("Collapse failed: {e}")))?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            UiaAct::Focus => {
                el.SetFocus()
                    .map_err(|e| BuddyError::Uia(format!("SetFocus failed: {e}")))?;
                Ok(true)
            }
            UiaAct::SetValue(value) => {
                if let Ok(p) = el
                    .GetCurrentPattern(UIA_ValuePatternId)
                    .and_then(|u| u.cast::<IUIAutomationValuePattern>())
                {
                    if p.CurrentIsReadOnly()
                        .map(|b| b.as_bool())
                        .unwrap_or(true)
                    {
                        return Err(BuddyError::Uia("target value is read-only".into()));
                    }
                    p.SetValue(&BSTR::from(value.as_str()))
                        .map_err(|e| BuddyError::Uia(format!("SetValue failed: {e}")))?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_node(id: usize, name: &str, ct: i32, enabled: bool, password: bool) -> AxNode {
        AxNode {
            id,
            role: role_name(ct).to_string(),
            control_type: ct,
            name: name.to_string(),
            automation_id: String::new(),
            help_text: String::new(),
            value: Some("secret".to_string()),
            is_enabled: enabled,
            is_password: password,
            has_keyboard_focus: false,
            toggled: None,
            selected: None,
            expanded: None,
            is_dialog: true,
            is_modal: false,
            hwnd: 1,
            pid: 100,
            rect: RectPx {
                x: 10,
                y: 10,
                w: 80,
                h: 30,
            },
            frame_rect: RectPx {
                x: 0,
                y: 0,
                w: 1920,
                h: 1200,
            },
            supports_invoke: ct == UIA_ButtonControlTypeId.0,
            supports_toggle: false,
            supports_select: false,
            supports_expand: false,
            supports_value: ct == UIA_EditControlTypeId.0,
            children: Vec::new(),
        }
    }

    #[test]
    fn clamp_rect_handles_125pct_dpi_rounding_overflow() {
        let frame = RectPx {
            x: 0,
            y: 0,
            w: 1920,
            h: 1200,
        };
        // Control extending 2 px outside frame edges due to 1.25x rounding.
        let edge = RectPx {
            x: -2,
            y: 1180,
            w: 1925,
            h: 24,
        };
        assert_eq!(
            clamp_rect(edge, frame),
            Some(RectPx {
                x: 0,
                y: 1180,
                w: 1920,
                h: 20,
            })
        );
        // Fully outside returns None.
        let outside = RectPx {
            x: 1921,
            y: 100,
            w: 40,
            h: 20,
        };
        assert_eq!(clamp_rect(outside, frame), None);
    }

    #[test]
    fn password_helpers_fail_closed() {
        assert!(resolve_is_password(Err(())));
        assert!(resolve_is_password(Ok(true)));
        assert!(!resolve_is_password(Ok(false)));

        assert!(should_read_value(UIA_EditControlTypeId.0, false, false));
        assert!(should_read_value(UIA_ComboBoxControlTypeId.0, false, false));
        assert!(!should_read_value(UIA_EditControlTypeId.0, true, false));
        assert!(!should_read_value(UIA_EditControlTypeId.0, false, true));
        assert!(!should_read_value(UIA_ButtonControlTypeId.0, false, false));

        let mut node = sample_node(1, "Password", UIA_EditControlTypeId.0, true, true);
        node.children
            .push(sample_node(2, "Reveal", UIA_ButtonControlTypeId.0, true, false));
        sanitize_password_node(&mut node);
        assert_eq!(node.value, None);
        assert!(!node.is_dialog);
        assert!(node.children.is_empty());

        let err = perform_uia_act(1234, &node, UiaAct::Focus).unwrap_err();
        assert!(err.to_string().contains(SECURE_BACKGROUND_FOCUS));
    }

    #[test]
    fn clip_value_respects_utf8_boundaries() {
        let viet = "ệ".repeat(250);
        let clipped = clip_value(&viet);
        assert_eq!(clipped.chars().count(), MAX_VALUE_CHARS);
    }

    #[test]
    fn resolve_target_prefers_exact_then_enabled_interactive() {
        let disabled_btn = sample_node(1, "Save", UIA_ButtonControlTypeId.0, false, false);
        let enabled_btn = sample_node(2, "Save", UIA_ButtonControlTypeId.0, true, false);
        let partial_btn = sample_node(3, "Save As...", UIA_ButtonControlTypeId.0, true, false);
        let tree = vec![disabled_btn, partial_btn, enabled_btn];
        assert_eq!(resolve_target(&tree, "save").map(|n| n.id), Some(2));
        assert_eq!(resolve_target(&tree, "save as").map(|n| n.id), Some(3));
        assert!(is_dialog_node("#32770", false));
        assert!(!is_dialog_node("Notepad", false));
        assert!(rects_match_1px(
            RectPx { x: 10, y: 20, w: 30, h: 40 },
            RectPx { x: 11, y: 19, w: 31, h: 39 }
        ));
        assert!(!rects_match_1px(
            RectPx { x: 10, y: 20, w: 30, h: 40 },
            RectPx { x: 12, y: 20, w: 30, h: 40 }
        ));
    }
}
