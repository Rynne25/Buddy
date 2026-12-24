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
    let _ = http.health_check().await.expect("health_check");
    let t0 = Instant::now();
    let st = http.health_check().await.expect("health_check");
    let health_lat = t0.elapsed();
    println!(
        "[BENCHMARK] health_check: {:?} (version={} ready={} accounts={}/{})",
        health_lat, st.version, st.ready, st.accounts_ready, st.accounts_total
    );
    assert!(st.ready && st.accounts_ready > 0);

    let t0 = Instant::now();
    let mut cap = ScreenCapture::new().expect("ScreenCapture");
    let frame = cap.capture_frame(0, cfg.max_frame_edge, cfg.jpeg_quality).expect("capture");
    let cap_lat = t0.elapsed();
    println!("[BENCHMARK] screen_capture ({}x{} jpeg {} bytes): {:?}", frame.width, frame.height, frame.jpeg.len(), cap_lat);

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
    let t0 = Instant::now();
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
    let dec_lat = t0.elapsed();
    println!("[BENCHMARK] decide_risk ({:?}): {:?}", dec.answers.get("risk"), dec_lat);

    let t0 = Instant::now();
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
            thinking_level: Some("LOW".to_string()),
            turn_token: None,
        })
        .await
        .expect("plan_next_step");
    let plan_lat = t0.elapsed();
    println!(
        "[BENCHMARK] plan_next_step ({:?}): {:?} (tools={})",
        plan.text.chars().take(80).collect::<String>(),
        plan_lat,
        plan.tool_calls.len()
    );

    for fb_model in &cfg.model_planner_fallbacks {
        let t0 = Instant::now();
        let fb = http
            .plan_next_step(&PlanRequest {
                model: Some(fb_model.clone()),
                system_instruction: Some("Reply strictly with OK.".to_string()),
                contents: vec![PlanContent::user(vec![PlanPart::text("Say OK.")])],
                function_declarations: None,
                temperature: Some(0.0),
                max_output_tokens: None,
                thinking_level: Some("LOW".to_string()),
                turn_token: None,
            })
            .await
            .unwrap_or_else(|e| panic!("fallback planner {fb_model} failed: {e}"));
        let fb_lat = t0.elapsed();
        assert!(
            !fb.text.trim().is_empty(),
            "fallback planner {fb_model} returned empty text"
        );
        println!(
            "[BENCHMARK] fallback_planner ({fb_model}): {:?} -> {:?}",
            fb_lat,
            fb.text.trim()
        );
    }

    let t0 = Instant::now();
    let tts = http
        .synthesize_speech("Mở Notepad giúp tôi", Some("Puck"))
        .await
        .expect("synthesize_speech");
    let tts_lat = t0.elapsed();
    assert!(!tts.pcm16.is_empty());
    println!("[BENCHMARK] synthesize_speech (rate={} samples={}): {:?}", tts.sample_rate, tts.pcm16.len(), tts_lat);

    let pcm16k = resample_linear_mono(&tts.pcm16, tts.sample_rate, 16_000);
    let t0 = Instant::now();
    let http_tr = http
        .transcribe_audio(Some("gemini-transcribe-1"), &pcm16k, 16_000)
        .await
        .expect("http transcribe_audio");
    let http_tr_lat = t0.elapsed();
    println!("[BENCHMARK] http_transcribe_1 ({http_tr:?}): {:?}", http_tr_lat);
    assert!(
        http_tr.to_lowercase().contains("notepad"),
        "expected HTTP transcript to mention Notepad, got {http_tr:?}"
    );
    let live_client = LiveClient::from_config(&cfg).expect("LiveClient");
    let t0 = Instant::now();
    let tr_session = live_client
        .connect(LiveConfig::transcribe(cfg.model_transcribe.clone()))
        .await
        .expect("transcribe connect");
    let tr_conn_lat = t0.elapsed();
    println!("[BENCHMARK] transcribe_ws_connect: {:?}", tr_conn_lat);

    let t0 = Instant::now();
    for chunk in pcm16k.chunks(1600) {
        tr_session.send_audio_pcm16(chunk, 16_000).await.expect("send audio");
    }
    tr_session
        .send_audio_pcm16(&vec![0i16; 8000], 16_000)
        .await
        .expect("send tail silence");
    tr_session.send_audio_stream_end().await.expect("send audioStreamEnd");

    let mut final_tr = String::new();
    let mut interim_tr = String::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(8), tr_session.next_event()).await {
            Ok(Ok(Some(LiveEvent::InterimInputTranscript(t)))) => {
                interim_tr = t;
            }
            Ok(Ok(Some(LiveEvent::InputTranscript(t)))) => {
                final_tr = t;
            }
            Ok(Ok(Some(LiveEvent::GenerationComplete)))
            | Ok(Ok(Some(LiveEvent::TurnComplete)))
            | Ok(Ok(None)) => break,
            Ok(Ok(Some(other))) => {
                println!("  [transcribe_ws event] {other:?}");
            }
            Ok(Err(e)) => panic!("transcribe error: {e}"),
            Err(_) => {
                println!("  [transcribe_ws timeout waiting for event]");
                break;
            }
        }
    }
    let transcript = if !final_tr.trim().is_empty() {
        final_tr
    } else {
        interim_tr
    };
    let tr_lat = t0.elapsed();
    let _ = tr_session.close().await;
    println!("[BENCHMARK] transcribe_result ({transcript:?}): {:?}", tr_lat);
    assert!(
        transcript.to_lowercase().contains("notepad"),
        "expected transcript to mention Notepad, got {transcript:?}"
    );

    let t0 = Instant::now();
    let mut live_cfg = LiveConfig::live(cfg.model_live.clone());
    live_cfg.system_instruction = Some("You are Buddy.".to_string());
    live_cfg.tools = Some(desktop_tool_declarations());
    let live_session = live_client.connect(live_cfg).await.expect("live connect");
    let live_conn_lat = t0.elapsed();
    let sent = live_session.send_frame(&frame.jpeg).await.expect("send_frame");
    assert!(sent, "expected first frame sent");

    let t_turn = Instant::now();
    for chunk in pcm16k.chunks(1600) {
        live_session
            .send_audio_pcm16(chunk, 16_000)
            .await
            .expect("live send audio");
    }
    live_session
        .send_audio_pcm16(&vec![0i16; 8000], 16_000)
        .await
        .expect("live send tail silence");
    live_session
        .send_audio_stream_end()
        .await
        .expect("live send audioStreamEnd");

    let mut live_in_text = String::new();
    let mut live_out_text = String::new();
    let mut live_audio_chunks = 0usize;
    let mut live_tool_calls: Vec<String> = Vec::new();
    let mut responded_tool = false;
    let live_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < live_deadline {
        match tokio::time::timeout(Duration::from_secs(8), live_session.next_event()).await {
            Ok(Ok(Some(LiveEvent::InputTranscript(t)))) => {
                live_in_text = t;
            }
            Ok(Ok(Some(LiveEvent::OutputTranscript(t)))) => {
                live_out_text.push_str(&t);
            }
            Ok(Ok(Some(LiveEvent::AudioChunk { pcm16, .. }))) if !pcm16.is_empty() => {
                live_audio_chunks += 1;
            }
            Ok(Ok(Some(LiveEvent::ToolCall(calls)))) => {
                for call in calls {
                    live_tool_calls.push(call.name.clone());
                    live_session
                        .send_tool_response(
                            call.id.as_deref().unwrap_or(""),
                            &call.name,
                            serde_json::json!({ "ok": true, "simulated": true }),
                        )
                        .await
                        .expect("live send_tool_response");
                    responded_tool = true;
                }
            }
            Ok(Ok(Some(LiveEvent::TurnComplete)))
            | Ok(Ok(Some(LiveEvent::GenerationComplete))) => {
                if !responded_tool && live_out_text.is_empty() && live_audio_chunks == 0 {
                    // Wait one beat for post-tool turn or trailing events only if nothing received yet.
                    if live_tool_calls.is_empty() {
                        break;
                    }
                } else if !live_out_text.is_empty() || live_audio_chunks > 0 {
                    break;
                }
            }
            Ok(Ok(None)) => break,
            Ok(Ok(Some(_))) => {}
            Ok(Err(e)) => panic!("live session error: {e}"),
            Err(_) => break,
        }
    }
    let live_turn_lat = t_turn.elapsed();
    let _ = live_session.close().await;
    assert!(
        !live_out_text.trim().is_empty() || live_audio_chunks > 0 || !live_tool_calls.is_empty(),
        "expected live_session audio/text/tool turn response (in={live_in_text:?})"
    );
    println!(
        "[BENCHMARK] live_session_ws (connect={:?}, turn={:?}, in={:?}, tools={:?}, audio_chunks={}, out={:?})",
        live_conn_lat,
        live_turn_lat,
        live_in_text,
        live_tool_calls,
        live_audio_chunks,
        live_out_text.chars().take(60).collect::<String>()
    );
}
