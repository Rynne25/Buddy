use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetEvent, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    WaitForSingleObject,
};

use crate::types::{BuddyError, Result};

use super::wasapi::{
    MtaGuard, OwnedHandle, create_auto_reset_event, inspect_audio_effects, map_capture_init_error,
    open_endpoint, pcm16_mono_format, set_communications_category,
};
use super::{
    AudioEffectsReport, CAPTURE_BUF_MS, CAPTURE_CHANNEL_CAP, CAPTURE_CHUNK_SAMPLES,
    CAPTURE_SAMPLE_RATE, EchoGuard, HNS_PER_MS, rms_energy,
};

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
