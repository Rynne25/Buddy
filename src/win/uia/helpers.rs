use windows::Win32::UI::Accessibility::{
    UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_DataItemControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
    UIA_GroupControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
    UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId, UIA_MenuControlTypeId,
    UIA_MenuItemControlTypeId, UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId,
    UIA_SliderControlTypeId, UIA_SpinnerControlTypeId, UIA_SplitButtonControlTypeId,
    UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_ToolBarControlTypeId,
    UIA_TreeItemControlTypeId, UIA_WindowControlTypeId,
};

use crate::types::{AxNode, RectPx};

use super::MAX_VALUE_CHARS;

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

