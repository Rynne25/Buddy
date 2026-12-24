use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    AUDCLNT_STREAMOPTIONS_NONE, AUDIO_EFFECT, AUDIO_EFFECT_STATE_ON,
    AudioCategory_Communications, AudioClientProperties, DEVICE_STATE_ACTIVE, EDataFlow,
    IAudioClient, IAudioClient2, IAudioEffectsManager, IMMDevice, IMMDeviceEnumerator,
    WAVE_FORMAT_PCM, WAVEFORMATEX, eCommunications,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ,
};
use windows::core::Interface;

use crate::types::{BuddyError, Result};

use super::{
    AUDIO_EFFECT_TYPE_AEC, AUDIO_EFFECT_TYPE_NS, AUDIO_EFFECT_TYPE_NS_ALT, AudioDeviceInfo,
    AudioEffectsReport, is_fxsound_name,
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        event_attributes: *const core::ffi::c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> HANDLE;
}

pub(super) fn create_auto_reset_event() -> Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    if raw.is_invalid() {
        return Err(BuddyError::Audio("CreateEventW failed".into()));
    }
    Ok(OwnedHandle(raw))
}


pub(super) struct MtaGuard {
    should_uninit: bool,
}

impl MtaGuard {
    pub(super) fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr.is_ok();
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            tracing::warn!(?hr, "CoInitializeEx(MTA) failed on audio thread");
        }
        Self { should_uninit }
    }
}

impl Drop for MtaGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) struct OwnedHandle(pub(super) HANDLE);
// SAFETY: Win32 event handles are kernel objects safe to signal across threads.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn device_id_string(device: &IMMDevice) -> Option<String> {
    let raw = unsafe { device.GetId().ok()? };
    let text = unsafe { raw.to_string().ok() };
    unsafe { CoTaskMemFree(Some(raw.0 as _)) };
    text
}

fn device_friendly_name(device: &IMMDevice) -> Option<String> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ).ok()? };
    let mut prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName).ok()? };
    let text = unsafe {
        match PropVariantToStringAlloc(&prop) {
            Ok(pwstr) => {
                let s = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as _));
                s
            }
            Err(_) => None,
        }
    };
    unsafe {
        let _ = PropVariantClear(&mut prop);
    }
    text
}

pub(super) fn enumerate_flow(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<AudioDeviceInfo> {
    let default_id = unsafe {
        enumerator
            .GetDefaultAudioEndpoint(flow, eCommunications)
            .ok()
            .and_then(|d| device_id_string(&d))
    };
    let collection = match unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) } {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let count = unsafe { collection.GetCount().unwrap_or(0) };
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let Ok(dev) = (unsafe { collection.Item(i) }) else {
            continue;
        };
        let id = device_id_string(&dev);
        let name = device_friendly_name(&dev).unwrap_or_else(|| format!("Audio Device {}", i + 1));
        let is_default = default_id.is_some() && id == default_id;
        let is_fxsound = is_fxsound_name(&name);
        out.push(AudioDeviceInfo {
            name,
            is_default,
            is_fxsound,
        });
    }
    out
}

pub(super) fn open_endpoint(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    preferred_name: Option<&str>,
) -> Result<(IMMDevice, String)> {
    if let Some(target) = preferred_name.filter(|s| !s.trim().is_empty()) {
        let needle = target.to_ascii_lowercase();
        if let Ok(collection) =
            unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
        {
            let count = unsafe { collection.GetCount().unwrap_or(0) };
            for i in 0..count {
                let Ok(dev) = (unsafe { collection.Item(i) }) else {
                    continue;
                };
                if let Some(name) = device_friendly_name(&dev)
                    && name.to_ascii_lowercase().contains(&needle)
                {
                    return Ok((dev, name));
                }
            }
        }
        tracing::warn!(target, "preferred audio endpoint not found; falling back to default");
    }
    let dev = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eCommunications) }
        .map_err(|e| BuddyError::Audio(format!("no default audio endpoint: {e}")))?;
    let name = device_friendly_name(&dev).unwrap_or_else(|| "Default Audio Device".to_string());
    Ok((dev, name))
}

pub(super) fn pcm16_mono_format(sample_rate: u32) -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

pub(super) fn set_communications_category(client: &IAudioClient) {
    if let Ok(client2) = client.cast::<IAudioClient2>() {
        let props = AudioClientProperties {
            cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Communications,
            Options: AUDCLNT_STREAMOPTIONS_NONE,
        };
        if let Err(err) = unsafe { client2.SetClientProperties(&props) } {
            tracing::debug!(%err, "SetClientProperties(AudioCategory_Communications) unsupported");
        }
    }
}

pub(super) fn inspect_audio_effects(client: &IAudioClient) -> AudioEffectsReport {
    let mut report = AudioEffectsReport::default();
    let Ok(mgr) = (unsafe { client.GetService::<IAudioEffectsManager>() }) else {
        return report;
    };
    report.effects_api_available = true;
    let mut ptr: *mut AUDIO_EFFECT = std::ptr::null_mut();
    let mut count: u32 = 0;
    if unsafe { mgr.GetAudioEffects(&mut ptr, &mut count) }.is_err() {
        return report;
    }
    if !ptr.is_null() && count > 0 {
        let effects = unsafe { std::slice::from_raw_parts(ptr, count as usize) };
        for fx in effects {
            if fx.state == AUDIO_EFFECT_STATE_ON {
                if fx.id == AUDIO_EFFECT_TYPE_AEC {
                    report.aec_active = true;
                } else if fx.id == AUDIO_EFFECT_TYPE_NS || fx.id == AUDIO_EFFECT_TYPE_NS_ALT {
                    report.ns_active = true;
                }
            }
        }
    }
    if !ptr.is_null() {
        unsafe { CoTaskMemFree(Some(ptr as _)) };
    }
    report
}

pub(super) fn map_capture_init_error(err: windows::core::Error) -> BuddyError {
    if err.code() == E_ACCESSDENIED {
        BuddyError::Audio(
            "microphone access denied (enable Windows Settings -> Privacy -> Microphone)".into(),
        )
    } else {
        BuddyError::Audio(format!("WASAPI capture init failed: {err}"))
    }
}

