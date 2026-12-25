use std::time::{Duration, Instant};

use windows::Win32::UI::Accessibility::{
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern,
    IUIAutomationTogglePattern, IUIAutomationValuePattern, UIA_ExpandCollapsePatternId,
    UIA_InvokePatternId, UIA_LegacyIAccessiblePatternId, UIA_SelectionItemPatternId,
    UIA_TogglePatternId, UIA_ValuePatternId,
};
use windows::core::{BSTR, Interface};

use crate::types::{AxNode, BuddyError, Result};

use super::tree::find_live_element;
use super::{LOOKUP_TIME_CAP_MS, SECURE_BACKGROUND_FOCUS, UiaAct, UiaClient};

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
