use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, WaitForSingleObject,
};

use crate::types::{BuddyError, Result};

use super::wasapi::{
    MtaGuard, OwnedHandle, create_auto_reset_event, open_endpoint, pcm16_mono_format,
    set_communications_category,
};
use super::{
    DEFAULT_DUCK_STEP, FADE_OUT_SAMPLES, HNS_PER_MS, IDLE_STOP_SECS, RENDER_BUF_MS,
    RENDER_SAMPLE_RATE, apply_fade_out, is_default_render_fxsound, is_fxsound_name,
    resample_linear_mono,
};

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
