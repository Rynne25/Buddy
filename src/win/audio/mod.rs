mod capture;
mod player;
mod wasapi;

#[cfg(test)]
mod tests;

pub use capture::AudioCapture;
pub use player::AudioPlayer;

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::GUID;

use wasapi::{MtaGuard, enumerate_flow};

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

pub(super) const CAPTURE_CHANNEL_CAP: usize = 64;
pub(super) const DEFAULT_DUCK_STEP: f32 = 0.002;
pub(super) const HNS_PER_MS: i64 = 10_000;

// Standard Windows audio effect type GUIDs (audioprocessingobj.h).
pub(super) const AUDIO_EFFECT_TYPE_AEC: GUID = GUID::from_u128(0x6f64adbe_8211_11e2_8c70_2c27d7f001fa);
pub(super) const AUDIO_EFFECT_TYPE_NS: GUID = GUID::from_u128(0x6f64adbf_8211_11e2_8c70_2c27d7f001fa);
pub(super) const AUDIO_EFFECT_TYPE_NS_ALT: GUID = GUID::from_u128(0x6f64adcf_8211_11e2_8c70_2c27d7f001fa);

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

