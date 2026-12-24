use std::time::{Duration, Instant};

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
