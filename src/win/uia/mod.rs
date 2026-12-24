mod tree;

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
    UIA_CheckBoxControlTypeId, UIA_ClassNamePropertyId, UIA_ComboBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_DataItemControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
    UIA_ExpandCollapsePatternId, UIA_GroupControlTypeId, UIA_HasKeyboardFocusPropertyId,
    UIA_HelpTextPropertyId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
    UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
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

use tree::{find_live_element, walk_element};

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
