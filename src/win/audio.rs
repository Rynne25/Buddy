use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED, HANDLE, RPC_E_CHANGED_MODE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDCLNT_STREAMOPTIONS_NONE, AUDIO_EFFECT, AUDIO_EFFECT_STATE_ON,
    AudioCategory_Communications, AudioClientProperties, DEVICE_STATE_ACTIVE, EDataFlow,
    IAudioCaptureClient, IAudioClient, IAudioClient2, IAudioEffectsManager, IAudioRenderClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture,
    eCommunications, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetEvent, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    WaitForSingleObject,
};
use windows::core::{GUID, Interface};

// Cargo.toml omits `Win32_Security`, so bind kernel32!CreateEventW directly for anonymous events.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        event_attributes: *const core::ffi::c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> HANDLE;
}

fn create_auto_reset_event() -> Result<OwnedHandle> {
    let raw = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    if raw.is_invalid() {
        return Err(BuddyError::Audio("CreateEventW failed".into()));
    }
    Ok(OwnedHandle(raw))
}

use crate::types::{BuddyError, Result};

/// Capture format expected by `gemini-transcribe-live-1` and `gemini-3.8-live`.
pub const CAPTURE_SAMPLE_RATE: u32 = 16_000;
/// Native render format returned by `gemini-3.8-live` and `gemini-3.8-flash-tts`.
pub const RENDER_SAMPLE_RATE: u32 = 24_000;
/// 32 ms frames at 16 kHz.
pub const CAPTURE_CHUNK_SAMPLES: usize = 512;
pub const CAPTURE_BUF_MS: u32 = 100;
/// Low-latency render buffer for fast barge-in cut.
pub const RENDER_BUF_MS: u32 = 60;
/// 10 ms anti-pop linear fade-out at 24 kHz on barge-in cut.
pub const FADE_OUT_SAMPLES: usize = (RENDER_SAMPLE_RATE as usize * 10) / 1000;
pub const IDLE_STOP_SECS: u32 = 4;
/// Extra tail hang time covering FxSound virtual APO DSP buffer latency.
pub const FXSOUND_HANG_TIME: Duration = Duration::from_millis(200);

const CAPTURE_CHANNEL_CAP: usize = 64;
const DEFAULT_DUCK_STEP: f32 = 0.002;
const HNS_PER_MS: i64 = 10_000;

// Standard Windows audio effect type GUIDs (audioprocessingobj.h).
const AUDIO_EFFECT_TYPE_AEC: GUID = GUID::from_u128(0x6f64adbe_8211_11e2_8c70_2c27d7f001fa);
const AUDIO_EFFECT_TYPE_NS: GUID = GUID::from_u128(0x6f64adbf_8211_11e2_8c70_2c27d7f001fa);
const AUDIO_EFFECT_TYPE_NS_ALT: GUID = GUID::from_u128(0x6f64adcf_8211_11e2_8c70_2c27d7f001fa);

/// Active Windows audio endpoint summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub is_fxsound: bool,
}

/// Verified runtime state of Windows communications audio effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioEffectsReport {
    pub aec_active: bool,
    pub ns_active: bool,
    pub effects_api_available: bool,
}

/// Echo suppression state machine guarding Live STT against AI speaker bleed.
#[derive(Debug, Clone)]
pub struct EchoGuard {
    ai_speaking: bool,
    ai_done_at: Option<Instant>,
    hang_time: Duration,
    barge_in_override: bool,
}

impl EchoGuard {
    pub fn new(fxsound_active: bool) -> Self {
        Self {
            ai_speaking: false,
            ai_done_at: None,
            hang_time: if fxsound_active {
                FXSOUND_HANG_TIME
            } else {
                Duration::ZERO
            },
            barge_in_override: false,
        }
    }

    pub fn on_ai_speaking(&mut self) {
        self.ai_speaking = true;
        self.ai_done_at = None;
        self.barge_in_override = false;
    }

    pub fn on_ai_done(&mut self, now: Instant) {
        if self.ai_speaking {
            self.ai_speaking = false;
            self.ai_done_at = Some(now);
        }
    }

    /// Immediate override triggered by explicit barge-in hotkey or button.
    pub fn trigger_barge_in(&mut self) {
        self.barge_in_override = true;
    }

    pub fn clear_barge_in(&mut self) {
        self.barge_in_override = false;
    }

    pub fn should_drop_mic_frame(&self, now: Instant) -> bool {
        if self.barge_in_override {
            return false;
        }
        if self.ai_speaking {
            return true;
        }
        match self.ai_done_at {
            Some(done) => now.saturating_duration_since(done) < self.hang_time,
            None => false,
        }
    }
}

/// Case-insensitive detection of FxSound virtual render endpoints.
pub fn is_fxsound_name(name: &str) -> bool {
    name.to_ascii_lowercase().contains("fxsound")
}

/// Normalized RMS energy in `[0.0, ~1.0]` for mono PCM16 samples.
pub fn rms_energy(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = s as f64 / 32768.0;
            v * v
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Applies an in-place linear fade-out reaching zero on the final sample.
pub fn apply_fade_out(samples: &mut [i16]) {
    let len = samples.len();
    if len == 0 {
        return;
    }
    if len == 1 {
        samples[0] = 0;
        return;
    }
    let denom = (len - 1) as f32;
    for (i, sample) in samples.iter_mut().enumerate() {
        let gain = (len - 1 - i) as f32 / denom;
        *sample = (*sample as f32 * gain).round().clamp(-32768.0, 32767.0) as i16;
    }
}

/// Linear mono PCM16 resampler used for 24 kHz <-> 16 kHz / 48 kHz conversion.
pub fn resample_linear_mono(samples: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return samples.to_vec();
    }
    let out_len = ((samples.len() as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let step = src_rate as f64 / dst_rate as f64;
    let last = samples.len() - 1;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * step;
        let idx = pos.floor() as usize;
        let frac = pos - idx as f64;
        let s0 = samples[idx.min(last)] as f64;
        let s1 = samples[(idx + 1).min(last)] as f64;
        let interpolated = s0 + (s1 - s0) * frac;
        out.push(interpolated.round().clamp(-32768.0, 32767.0) as i16);
    }
    out
}

/// Lists active `(capture_devices, render_devices)` via `IMMDeviceEnumerator`.
pub fn list_audio_devices() -> (Vec<AudioDeviceInfo>, Vec<AudioDeviceInfo>) {
    let _com = MtaGuard::enter();
    let enumerator: IMMDeviceEnumerator =
        match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(%err, "failed to create MMDeviceEnumerator");
                return (Vec::new(), Vec::new());
            }
        };
    (
        enumerate_flow(&enumerator, eCapture),
        enumerate_flow(&enumerator, eRender),
    )
}

/// Returns `true` when the default communications render device is FxSound.
pub fn is_default_render_fxsound() -> bool {
    let (_, render) = list_audio_devices();
    render.iter().any(|d| d.is_default && d.is_fxsound)
}

struct MtaGuard {
    should_uninit: bool,
}

impl MtaGuard {
    fn enter() -> Self {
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

struct OwnedHandle(HANDLE);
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

fn enumerate_flow(enumerator: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<AudioDeviceInfo> {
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

fn open_endpoint(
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

fn pcm16_mono_format(sample_rate: u32) -> WAVEFORMATEX {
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

fn set_communications_category(client: &IAudioClient) {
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

fn inspect_audio_effects(client: &IAudioClient) -> AudioEffectsReport {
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

fn map_capture_init_error(err: windows::core::Error) -> BuddyError {
    if err.code() == E_ACCESSDENIED {
        BuddyError::Audio(
            "microphone access denied (enable Windows Settings -> Privacy -> Microphone)".into(),
        )
    } else {
        BuddyError::Audio(format!("WASAPI capture init failed: {err}"))
    }
}

/// Active WASAPI shared-mode mono 16 kHz PCM16 capture stream.
pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    wake: Arc<OwnedHandle>,
    soft_mute: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    echo_guard: Arc<Mutex<EchoGuard>>,
    effects: AudioEffectsReport,
    device_name: String,
    thread: Option<JoinHandle<()>>,
}

impl AudioCapture {
    pub fn start(
        preferred_device: Option<String>,
        fxsound_active: bool,
    ) -> Result<(Self, mpsc::Receiver<Vec<i16>>)> {
        let stop = Arc::new(AtomicBool::new(false));
        let soft_mute = Arc::new(AtomicBool::new(false));
        let mic_level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let echo_guard = Arc::new(Mutex::new(EchoGuard::new(fxsound_active)));
        let wake = Arc::new(create_auto_reset_event()?);
        let (chunk_tx, chunk_rx) = mpsc::sync_channel::<Vec<i16>>(CAPTURE_CHANNEL_CAP);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(String, AudioEffectsReport)>>();

        let stop_t = Arc::clone(&stop);
        let wake_t = Arc::clone(&wake);
        let soft_mute_t = Arc::clone(&soft_mute);
        let mic_level_t = Arc::clone(&mic_level);
        let echo_t = Arc::clone(&echo_guard);

        let thread = thread::Builder::new()
            .name("buddy-audio-mic".into())
            .spawn(move || {
                run_capture_thread(CaptureThreadArgs {
                    preferred_device,
                    stop: stop_t,
                    wake: wake_t,
                    soft_mute: soft_mute_t,
                    mic_level: mic_level_t,
                    echo_guard: echo_t,
                    chunk_tx,
                    ready_tx,
                });
            })
            .map_err(|e| BuddyError::Audio(format!("spawn mic thread failed: {e}")))?;

        let (device_name, effects) = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| BuddyError::Audio("mic thread timed out initializing".into()))??;

        Ok((
            Self {
                stop,
                wake,
                soft_mute,
                mic_level,
                echo_guard,
                effects,
                device_name,
                thread: Some(thread),
            },
            chunk_rx,
        ))
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn effects_report(&self) -> AudioEffectsReport {
        self.effects
    }

    pub fn soft_mute_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.soft_mute)
    }

    pub fn mic_level_handle(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.mic_level)
    }

    pub fn set_soft_mute(&self, muted: bool) {
        self.soft_mute.store(muted, Ordering::Release);
    }

    pub fn on_ai_speaking(&self) {
        if let Ok(mut g) = self.echo_guard.lock() {
            g.on_ai_speaking();
        }
    }

    pub fn on_ai_done(&self) {
        if let Ok(mut g) = self.echo_guard.lock() {
            g.on_ai_done(Instant::now());
        }
    }

    pub fn trigger_barge_in(&self) {
        self.soft_mute.store(false, Ordering::Release);
        if let Ok(mut g) = self.echo_guard.lock() {
            g.trigger_barge_in();
        }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = SetEvent(self.wake.0);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct CaptureThreadArgs {
    preferred_device: Option<String>,
    stop: Arc<AtomicBool>,
    wake: Arc<OwnedHandle>,
    soft_mute: Arc<AtomicBool>,
    mic_level: Arc<AtomicU32>,
    echo_guard: Arc<Mutex<EchoGuard>>,
    chunk_tx: mpsc::SyncSender<Vec<i16>>,
    ready_tx: mpsc::Sender<Result<(String, AudioEffectsReport)>>,
}

fn run_capture_thread(args: CaptureThreadArgs) {
    let CaptureThreadArgs {
        preferred_device,
        stop,
        wake,
        soft_mute,
        mic_level,
        echo_guard,
        chunk_tx,
        ready_tx,
    } = args;
    let _com = MtaGuard::enter();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }

    let init = (|| -> Result<(IAudioClient, IAudioCaptureClient, String, AudioEffectsReport)> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| BuddyError::Audio(format!("MMDeviceEnumerator failed: {e}")))?;
        let (device, name) = open_endpoint(&enumerator, eCapture, preferred_device.as_deref())?;
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| BuddyError::Audio(format!("capture Activate failed: {e}")))?;
        set_communications_category(&client);

        let fmt = pcm16_mono_format(CAPTURE_SAMPLE_RATE);
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    CAPTURE_BUF_MS as i64 * HNS_PER_MS,
                    0,
                    &fmt,
                    None,
                )
                .map_err(map_capture_init_error)?;
            client
                .SetEventHandle(wake.0)
                .map_err(|e| BuddyError::Audio(format!("capture SetEventHandle failed: {e}")))?;
        }
        let effects = inspect_audio_effects(&client);
        let cap: IAudioCaptureClient = unsafe { client.GetService() }
            .map_err(|e| BuddyError::Audio(format!("IAudioCaptureClient failed: {e}")))?;
        unsafe { client.Start() }
            .map_err(|e| BuddyError::Audio(format!("capture Start failed: {e}")))?;
        Ok((client, cap, name, effects))
    })();

    let (client, cap, name, effects) = match init {
        Ok(tuple) => {
            let _ = ready_tx.send(Ok((tuple.2.clone(), tuple.3)));
            tuple
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    tracing::info!(device = %name, aec = effects.aec_active, ns = effects.ns_active, "audio capture started");
    let mut pending = Vec::with_capacity(CAPTURE_CHUNK_SAMPLES * 2);

    while !stop.load(Ordering::Acquire) {
        let _ = unsafe { WaitForSingleObject(wake.0, 40) };
        if stop.load(Ordering::Acquire) {
            break;
        }
        loop {
            let pkt = match unsafe { cap.GetNextPacketSize() } {
                Ok(n) => n,
                Err(_) => break,
            };
            if pkt == 0 {
                break;
            }
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut buf_flags: u32 = 0;
            if unsafe { cap.GetBuffer(&mut data_ptr, &mut frames, &mut buf_flags, None, None) }
                .is_err()
            {
                break;
            }
            let silent = (buf_flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            if frames > 0 {
                if silent || data_ptr.is_null() {
                    pending.resize(pending.len() + frames as usize, 0);
                } else {
                    let bytes =
                        unsafe { std::slice::from_raw_parts(data_ptr, frames as usize * 2) };
                    for pair in bytes.chunks_exact(2) {
                        pending.push(i16::from_le_bytes([pair[0], pair[1]]));
                    }
                }
            }
            let _ = unsafe { cap.ReleaseBuffer(frames) };

            while pending.len() >= CAPTURE_CHUNK_SAMPLES {
                let chunk: Vec<i16> = pending.drain(..CAPTURE_CHUNK_SAMPLES).collect();
                let muted = soft_mute.load(Ordering::Acquire)
                    || echo_guard
                        .lock()
                        .map(|g| g.should_drop_mic_frame(Instant::now()))
                        .unwrap_or(false);
                if !muted {
                    mic_level.store(rms_energy(&chunk).to_bits(), Ordering::Release);
                    // Non-blocking drop keeps the real-time capture thread responsive.
                    let _ = chunk_tx.try_send(chunk);
                } else {
                    mic_level.store(0.0f32.to_bits(), Ordering::Release);
                }
            }
        }
    }

    unsafe {
        let _ = client.Stop();
    }
}

struct PlayerQueue {
    samples: VecDeque<i16>,
    duck_target: f32,
    gain: f32,
    shutdown: bool,
    device_name: Option<String>,
}

/// Shared-mode WASAPI mono 24 kHz PCM16 render player with fast barge-in fade-out and 4 s idle stop.
pub struct AudioPlayer {
    state: Arc<(Mutex<PlayerQueue>, Condvar)>,
    playing: Arc<AtomicBool>,
    fxsound_output: bool,
    thread: Option<JoinHandle<()>>,
}

impl AudioPlayer {
    pub fn new(preferred_device: Option<String>) -> Self {
        let fxsound_output = match &preferred_device {
            Some(name) if !name.trim().is_empty() => is_fxsound_name(name),
            _ => is_default_render_fxsound(),
        };
        let state = Arc::new((
            Mutex::new(PlayerQueue {
                samples: VecDeque::with_capacity(RENDER_SAMPLE_RATE as usize),
                duck_target: 1.0,
                gain: 1.0,
                shutdown: false,
                device_name: preferred_device,
            }),
            Condvar::new(),
        ));
        let playing = Arc::new(AtomicBool::new(false));
        let state_t = Arc::clone(&state);
        let playing_t = Arc::clone(&playing);
        let thread = thread::Builder::new()
            .name("buddy-audio-speaker".into())
            .spawn(move || run_render_thread(state_t, playing_t))
            .ok();
        Self {
            state,
            playing,
            fxsound_output,
            thread,
        }
    }

    pub fn push_pcm16(&self, samples: &[i16], sample_rate: u32) {
        if samples.is_empty() {
            return;
        }
        let converted = resample_linear_mono(samples, sample_rate, RENDER_SAMPLE_RATE);
        let (lock, cv) = &*self.state;
        if let Ok(mut q) = lock.lock() {
            q.samples.extend(converted);
            // Flip playing synchronously before waking the render thread so callers
            // checking is_playing() cannot lift echo suppression during WASAPI spin-up.
            self.playing.store(true, Ordering::Release);
            cv.notify_one();
        }
    }

    /// Cuts queued audio immediately, retaining a 10 ms linear fade-out to avoid pops.
    pub fn cut(&self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut q) = lock.lock() {
            let keep = q.samples.len().min(FADE_OUT_SAMPLES);
            let mut tail: Vec<i16> = q.samples.drain(..keep).collect();
            q.samples.clear();
            apply_fade_out(&mut tail);
            q.samples.extend(tail);
            cv.notify_one();
        }
    }

    pub fn duck(&self, factor: f32) {
        let (lock, _) = &*self.state;
        if let Ok(mut q) = lock.lock() {
            q.duck_target = factor.clamp(0.0, 1.0);
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub fn is_fxsound_output(&self) -> bool {
        self.fxsound_output
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut q) = lock.lock() {
            q.shutdown = true;
            q.samples.clear();
            cv.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct ActiveRender {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    event: OwnedHandle,
}

impl ActiveRender {
    fn open(preferred_device: Option<&str>) -> Result<Self> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|e| BuddyError::Audio(format!("MMDeviceEnumerator failed: {e}")))?;
        let (device, name) = open_endpoint(&enumerator, eRender, preferred_device)?;
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| BuddyError::Audio(format!("render Activate failed: {e}")))?;
        set_communications_category(&client);

        let event = create_auto_reset_event()?;
        let fmt = pcm16_mono_format(RENDER_SAMPLE_RATE);
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    RENDER_BUF_MS as i64 * HNS_PER_MS,
                    0,
                    &fmt,
                    None,
                )
                .map_err(|e| BuddyError::Audio(format!("render Initialize failed: {e}")))?;
            client
                .SetEventHandle(event.0)
                .map_err(|e| BuddyError::Audio(format!("render SetEventHandle failed: {e}")))?;
        }
        let buffer_frames = unsafe { client.GetBufferSize() }
            .map_err(|e| BuddyError::Audio(format!("render GetBufferSize failed: {e}")))?;
        let render: IAudioRenderClient = unsafe { client.GetService() }
            .map_err(|e| BuddyError::Audio(format!("IAudioRenderClient failed: {e}")))?;
        unsafe { client.Start() }
            .map_err(|e| BuddyError::Audio(format!("render Start failed: {e}")))?;
        tracing::info!(device = %name, buffer_frames, "audio render started");
        Ok(Self {
            client,
            render,
            buffer_frames,
            event,
        })
    }
}

impl Drop for ActiveRender {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

fn run_render_thread(state: Arc<(Mutex<PlayerQueue>, Condvar)>, playing: Arc<AtomicBool>) {
    let _com = MtaGuard::enter();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }

    let idle_limit = Duration::from_secs(IDLE_STOP_SECS as u64);
    let mut active: Option<ActiveRender> = None;
    let mut last_audio = Instant::now();

    loop {
        let (has_audio, shutdown, device_name) = {
            let (lock, cv) = &*state;
            let mut q = match lock.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            while active.is_none() && q.samples.is_empty() && !q.shutdown {
                playing.store(false, Ordering::Release);
                q = match cv.wait(q) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            (!q.samples.is_empty(), q.shutdown, q.device_name.clone())
        };

        if shutdown {
            playing.store(false, Ordering::Release);
            break;
        }

        if active.is_none() && has_audio {
            match ActiveRender::open(device_name.as_deref()) {
                Ok(stream) => {
                    active = Some(stream);
                    last_audio = Instant::now();
                }
                Err(err) => {
                    tracing::warn!(%err, "failed to open WASAPI render stream");
                    let (lock, _) = &*state;
                    if let Ok(mut q) = lock.lock() {
                        q.samples.clear();
                    }
                    playing.store(false, Ordering::Release);
                    thread::sleep(Duration::from_millis(250));
                    continue;
                }
            }
        }

        let Some(stream) = active.as_ref() else {
            continue;
        };

        let wait = unsafe { WaitForSingleObject(stream.event.0, 20) };
        if wait != WAIT_OBJECT_0 && !has_audio {
            if last_audio.elapsed() >= idle_limit {
                active = None;
                playing.store(false, Ordering::Release);
            }
            continue;
        }

        let padding = unsafe { stream.client.GetCurrentPadding().unwrap_or(0) };
        let avail = stream.buffer_frames.saturating_sub(padding) as usize;
        if avail == 0 {
            continue;
        }

        let (lock, _) = &*state;
        let Ok(mut q) = lock.lock() else {
            break;
        };
        if q.shutdown {
            playing.store(false, Ordering::Release);
            break;
        }

        let wrote_nonzero = !q.samples.is_empty();
        if let Ok(ptr) = unsafe { stream.render.GetBuffer(avail as u32) } {
            let out_bytes = unsafe { std::slice::from_raw_parts_mut(ptr, avail * 2) };
            for frame in out_bytes.chunks_exact_mut(2) {
                let sample = if let Some(s) = q.samples.pop_front() {
                    q.gain += (q.duck_target - q.gain) * DEFAULT_DUCK_STEP;
                    ((s as f32) * q.gain).round().clamp(-32768.0, 32767.0) as i16
                } else {
                    0
                };
                frame.copy_from_slice(&sample.to_le_bytes());
            }
            let _ = unsafe { stream.render.ReleaseBuffer(avail as u32, 0) };
        }
        let has_more = !q.samples.is_empty();
        drop(q);

        if wrote_nonzero || has_more {
            last_audio = Instant::now();
            playing.store(true, Ordering::Release);
        } else {
            if padding == 0 {
                playing.store(false, Ordering::Release);
            }
            if last_audio.elapsed() >= idle_limit {
                active = None;
                playing.store(false, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fxsound_detection_is_case_insensitive() {
        assert!(is_fxsound_name("FxSound Speakers (FxSound Audio Enhancer)"));
        assert!(is_fxsound_name("fxsound virtual output"));
        assert!(!is_fxsound_name("Realtek(R) Audio Speakers"));
        assert!(!is_fxsound_name("Intel Smart Sound Technology Digital Mic"));
    }

    #[test]
    fn echo_guard_enforces_hang_time_and_barge_in_override() {
        let t0 = Instant::now();
        let mut fx_guard = EchoGuard::new(true);
        assert!(!fx_guard.should_drop_mic_frame(t0));
        fx_guard.on_ai_speaking();
        assert!(fx_guard.should_drop_mic_frame(t0));
        fx_guard.on_ai_done(t0);
        // Repeated idle notifications must not push the FxSound hang window forward.
        fx_guard.on_ai_done(t0 + Duration::from_millis(150));
        assert!(fx_guard.should_drop_mic_frame(t0 + Duration::from_millis(100)));
        assert!(fx_guard.should_drop_mic_frame(t0 + Duration::from_millis(199)));
        assert!(!fx_guard.should_drop_mic_frame(t0 + Duration::from_millis(200)));

        fx_guard.on_ai_speaking();
        assert!(fx_guard.should_drop_mic_frame(t0 + Duration::from_millis(250)));
        fx_guard.trigger_barge_in();
        assert!(!fx_guard.should_drop_mic_frame(t0 + Duration::from_millis(250)));

        let mut clean_guard = EchoGuard::new(false);
        clean_guard.on_ai_speaking();
        assert!(clean_guard.should_drop_mic_frame(t0));
        clean_guard.on_ai_done(t0);
        assert!(!clean_guard.should_drop_mic_frame(t0));
    }

    #[test]
    fn rms_energy_handles_silence_and_full_scale() {
        assert_eq!(rms_energy(&[]), 0.0);
        assert_eq!(rms_energy(&[0; 128]), 0.0);
        let energy = rms_energy(&[16384; 128]);
        assert!((energy - 0.5).abs() < 0.001, "expected ~0.5, got {energy}");
    }

    #[test]
    fn apply_fade_out_ramps_smoothly_to_zero() {
        let mut single = [12000i16];
        apply_fade_out(&mut single);
        assert_eq!(single[0], 0);

        let mut samples = vec![20000i16; 10];
        apply_fade_out(&mut samples);
        assert_eq!(samples[0], 20000);
        assert_eq!(samples[9], 0);
        assert!(samples.windows(2).all(|w| w[0] >= w[1]));
    }

    #[test]
    fn resample_linear_mono_converts_24k_to_16k_and_48k() {
        let src: Vec<i16> = (0..240).map(|i| (i * 100) as i16).collect();
        let down = resample_linear_mono(&src, 24_000, 16_000);
        assert_eq!(down.len(), 160);
        assert_eq!(down[0], 0);
        assert!(down[159] >= 23700);

        let up = resample_linear_mono(&src, 24_000, 48_000);
        assert_eq!(up.len(), 480);
        assert_eq!(up[0], 0);
        assert_eq!(up[1], 50);
        assert_eq!(up[2], 100);

        assert_eq!(resample_linear_mono(&src, 24_000, 24_000), src);
        assert!(resample_linear_mono(&[], 24_000, 16_000).is_empty());
    }
}
