use std::time::{Duration, Instant};

use buddy::ai::http::{
    AiHttpClient, DecisionInput, DecisionQuestion, DecisionRequest, PlanContent, PlanPart,
    PlanRequest,
};
use buddy::ai::live::{LiveClient, LiveConfig, LiveEvent};
use buddy::ai::desktop_tool_declarations;
use buddy::audit::verify_chain;
use buddy::config::{audit_log_path, load_config};
use buddy::types::{ControlMode, OrchestratorState, RectPx};
use buddy::win::audio::{AudioCapture, AudioPlayer, list_audio_devices, resample_linear_mono};
use buddy::win::capture::ScreenCapture;
use buddy::win::com::{ComGuard, display_rects, ensure_per_monitor_dpi_v2};
use buddy::win::overlay::OverlayHandle;
use buddy::win::uia::UiaClient;
use buddy::win::winlist::{foreground_window, try_enumerate_windows};
use std::collections::BTreeMap;

#[test]
#[ignore = "exercises real Windows desktop capture, UIA, audio, DComp overlay, and local AIStudio2API"]
fn live_windows_capture_uia_overlay_and_audio() {
    let dpi = ensure_per_monitor_dpi_v2();
    let _com = ComGuard::init_mta().expect("MTA init");
    let displays = display_rects();
    assert!(!displays.is_empty(), "expected at least one display");
    println!("displays={displays:?} dpi_v2={dpi}");

    let wins = try_enumerate_windows().expect("EnumWindows");
    assert!(!wins.is_empty(), "expected top-level windows");
    println!("windows_count={}", wins.len());

    let mut cap = ScreenCapture::new().expect("ScreenCapture::new");
    let frame = cap.capture_frame(0, 1280, 0.8).expect("capture_frame");
    assert_eq!(&frame.jpeg[..2], &[0xFF, 0xD8], "JPEG SOI");
    assert!(frame.jpeg.len() > 1000, "JPEG too small: {}", frame.jpeg.len());
    let bgra = frame.bgra.as_ref().expect("frame bgra");
    assert_eq!((bgra.width, bgra.height), (frame.width, frame.height));
    let mut min_luma = 255u8;
    let mut max_luma = 0u8;
    for px in bgra.data.chunks_exact(4).step_by(97) {
        let l = ((px[0] as u32 + px[1] as u32 + px[2] as u32) / 3) as u8;
        min_luma = min_luma.min(l);
        max_luma = max_luma.max(l);
    }
    println!(
        "capture={}x{} jpeg_bytes={} luma_range=({min_luma},{max_luma}) sha256={}",
        frame.width,
        frame.height,
        frame.jpeg.len(),
        &frame.sha256[..12]
    );
    assert!(max_luma > min_luma, "captured frame is unexpectedly flat");

    if let Some(fg) = foreground_window() {
        let uia = UiaClient::new().expect("UiaClient::new");
        let nodes = uia
            .inspect_window(fg.hwnd, fg.bounds, 1000)
            .expect("UIA inspect_window");
        for n in &nodes {
            if n.is_password {
                assert!(n.value.is_none(), "password node leaked value");
                assert!(n.children.is_empty(), "password node leaked children");
            }
        }
        println!("uia_fg={} nodes={}", fg.exe_name, nodes.len());
    }

    let (mics, speakers) = list_audio_devices();
    println!("mics={} speakers={}", mics.len(), speakers.len());
    assert!(!mics.is_empty(), "expected at least one mic");
    assert!(!speakers.is_empty(), "expected at least one speaker");

    let (capture, rx) = AudioCapture::start(None, false).expect("AudioCapture::start");
    let deadline = Instant::now() + Duration::from_millis(700);
    let mut chunks = 0usize;
    let mut samples = 0usize;
    while Instant::now() < deadline {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
            chunks += 1;
            samples += chunk.len();
        }
    }
    drop(capture);
    println!("audio_capture chunks={chunks} samples={samples}");
    assert!(chunks > 0, "expected real mic PCM chunks");

    let player = AudioPlayer::new(None);
    // Push silence so we verify WASAPI render opens and drains cleanly without startling the user.
    player.push_pcm16(&vec![0i16; 2400], 24_000);
    std::thread::sleep(Duration::from_millis(250));
    drop(player);
    println!("audio_player silent open/drain OK");

    let cfg = load_config().expect("load_config");
    let (overlay, _ui_rx) = OverlayHandle::spawn(cfg).expect("OverlayHandle::spawn");
    overlay.set_mode(ControlMode::Drive);
    overlay.set_state(OrchestratorState::Acting, "E2E overlay check");
    overlay.set_cursor(600.0, 400.0, true);
    overlay.set_mark(
        Some(RectPx {
            x: 500,
            y: 350,
            w: 180,
            h: 90,
        }),
        "E2E Target".to_string(),
    );
    overlay.pulse_click(600.0, 400.0);
    std::thread::sleep(Duration::from_millis(200));
    overlay.clear_visuals();
    std::thread::sleep(Duration::from_millis(80));
    drop(overlay);
    println!("overlay DComp/D2D animation OK");

    let audit = audit_log_path();
    if audit.exists() {
        let verified = verify_chain(&audit).expect("verify_chain");
        println!("audit_verified={verified:?} path={}", audit.display());
    }
}

#[tokio::test]
#[ignore = "calls live local AIStudio2API on http://127.0.0.1:2048"]
async fn live_aistudio_http_vision_tts_transcribe_and_live() {
    let _com = ComGuard::init_mta().expect("MTA init");
    let cfg = load_config().expect("load_config");
    let http = AiHttpClient::from_config(&cfg).expect("AiHttpClient");
    let st = http.health_check().await.expect("health_check");
    println!(
        "health version={} ready={} accounts={}/{}",
        st.version, st.ready, st.accounts_ready, st.accounts_total
    );
    assert!(st.ready && st.accounts_ready > 0);

    let mut cap = ScreenCapture::new().expect("ScreenCapture");
    let frame = cap.capture_frame(0, cfg.max_frame_edge, cfg.jpeg_quality).expect("capture");

    let mut questions = BTreeMap::new();
    questions.insert(
        "risk".to_string(),
        DecisionQuestion::Choice {
            instructions: "Classify risk of typing 'hello' into Notepad.".to_string(),
            criteria: BTreeMap::from([
                ("safe".to_string(), "Harmless typing".to_string()),
                ("delete".to_string(), "Deletes data".to_string()),
            ]),
        },
    );
    let dec = http
        .decide_risk(&DecisionRequest {
            model: Some(cfg.model_decision.clone()),
            input: vec![
                DecisionInput::image_jpeg(&frame.jpeg),
                DecisionInput::text("Active app: notepad.exe\nAction: type hello"),
            ],
            questions,
        })
        .await
        .expect("decide");
    println!("decision={:?}", dec.answers.get("risk"));

    let plan = http
        .plan_next_step(&PlanRequest {
            model: Some(cfg.model_planner.clone()),
            system_instruction: Some("Be brief. Reply strictly with one word: OK.".to_string()),
            contents: vec![PlanContent::user(vec![
                PlanPart::text("Describe if you can see this screen and say OK."),
                PlanPart::image_jpeg(&frame.jpeg),
            ])],
            function_declarations: Some(desktop_tool_declarations()),
            temperature: Some(0.1),
            max_output_tokens: None,
            turn_token: None,
        })
        .await
        .expect("plan_next_step");
    println!(
        "plan_text={:?} tool_calls={}",
        plan.text.chars().take(80).collect::<String>(),
        plan.tool_calls.len()
    );

    let tts = http
        .synthesize_speech("Mở Notepad giúp tôi", Some("Puck"))
        .await
        .expect("synthesize_speech");
    assert!(!tts.pcm16.is_empty());
    println!("tts rate={} samples={}", tts.sample_rate, tts.pcm16.len());

    let pcm16k = resample_linear_mono(&tts.pcm16, tts.sample_rate, 16_000);
    let live_client = LiveClient::from_config(&cfg).expect("LiveClient");
    let tr_session = live_client
        .connect(LiveConfig::transcribe(cfg.model_transcribe.clone()))
        .await
        .expect("transcribe connect");
    for chunk in pcm16k.chunks(1600) {
        tr_session.send_audio_pcm16(chunk, 16_000).await.expect("send audio");
    }
    tr_session
        .send_audio_pcm16(&vec![0i16; 8000], 16_000)
        .await
        .expect("send tail silence");
    tr_session.send_audio_stream_end().await.expect("send audioStreamEnd");

    let mut transcript = String::new();
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(4), tr_session.next_event()).await {
            Ok(Ok(Some(LiveEvent::InterimInputTranscript(t))))
            | Ok(Ok(Some(LiveEvent::InputTranscript(t)))) => {
                transcript = t;
            }
            Ok(Ok(Some(LiveEvent::GenerationComplete)))
            | Ok(Ok(Some(LiveEvent::TurnComplete)))
            | Ok(Ok(None)) => break,
            Ok(Ok(Some(_))) => {}
            Ok(Err(e)) => panic!("transcribe error: {e}"),
            Err(_) => break,
        }
    }
    let _ = tr_session.close().await;
    println!("transcribe_result={transcript:?}");
    assert!(
        transcript.to_lowercase().contains("notepad"),
        "expected transcript to mention Notepad, got {transcript:?}"
    );

    let mut live_cfg = LiveConfig::live(cfg.model_live.clone());
    live_cfg.system_instruction = Some("You are Buddy.".to_string());
    live_cfg.tools = Some(desktop_tool_declarations());
    let live_session = live_client.connect(live_cfg).await.expect("live connect");
    let sent = live_session.send_frame(&frame.jpeg).await.expect("send_frame");
    assert!(sent, "expected first frame sent");
    let _ = live_session.close().await;
    println!("live_session connect + send_frame + close OK");
}
