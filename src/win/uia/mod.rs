mod act;
mod helpers;
mod tree;

pub use act::perform_uia_act;
pub use helpers::{
    clamp_rect, clip_value, is_dialog_node, rects_match_1px, resolve_is_password, resolve_target,
    role_name, sanitize_password_node, should_read_value,
};

#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_HasKeyboardFocusPropertyId,
    UIA_HelpTextPropertyId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsExpandCollapsePatternAvailablePropertyId, UIA_IsInvokePatternAvailablePropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsTogglePatternAvailablePropertyId,
    UIA_IsValuePatternAvailablePropertyId, UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId,
    UIA_ProcessIdPropertyId, UIA_SelectionItemIsSelectedPropertyId,
    UIA_ToggleToggleStatePropertyId, UIA_WindowIsModalPropertyId,
};
use windows::core::Interface;

use crate::types::{AxNode, BuddyError, RectPx, Result};

use tree::walk_element;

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

