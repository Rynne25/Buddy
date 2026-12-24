use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

use crate::types::BuddyConfig;

use super::protocol::{build_video_frame_json, serialize_checked};
use super::*;

fn test_config(port: u16) -> BuddyConfig {
    BuddyConfig {
        aistudio_url: format!("http://127.0.0.1:{port}"),
        api_key_env: None,
        ..BuddyConfig::default()
    }
}

#[test]
fn build_setup_json_enforces_required_and_forbidden_fields() {
    let mut cfg = LiveConfig::live("gemini-3.8-live");
    cfg.tools = Some(crate::ai::desktop_tool_declarations());
    let raw = build_setup_json(&cfg);
    let serialized = raw.to_string();

    assert_eq!(raw["setup"]["model"], "models/gemini-3.8-live");
    assert_eq!(raw["setup"]["generationConfig"]["responseModalities"], json!(["AUDIO"]));
    assert_eq!(raw["setup"]["sessionResumption"], json!({}));
    assert!(raw["setup"].get("inputAudioTranscription").is_some());
    assert!(raw["setup"].get("outputAudioTranscription").is_some());
    assert!(raw["setup"].get("contextWindowCompression").is_some());
    assert!(!serialized.contains("turnCoverage"));
    assert!(!serialized.contains("enableAffectiveDialog"));
    assert!(!serialized.contains("proactivity"));
    assert!(!serialized.contains("replicatedVoiceConfig"));

    let mut tx = LiveConfig::transcribe("gemini-transcribe-live-1");
    tx.resumption_handle = Some("h_prev".into());
    let tx_json = build_setup_json(&tx);
    assert_eq!(tx_json["setup"]["generationConfig"]["responseModalities"], json!(["TEXT"]));
    assert_eq!(tx_json["setup"]["inputAudioTranscription"]["languageCodes"], json!(["vi", "en"]));
    assert_eq!(tx_json["setup"]["sessionResumption"], json!({ "handle": "h_prev" }));
    assert!(tx_json["setup"].get("outputAudioTranscription").is_none());
    assert!(tx_json["setup"].get("tools").is_none());
}

#[test]
fn parse_server_payload_handles_transcribe_live_without_turn_complete() {
    let interim = parse_server_payload(
        r#"{"serverContent":{"interimInputTranscription":{"text":"Xin chào buddy"}}}"#,
    )
    .unwrap();
    assert_eq!(
        interim,
        vec![LiveEvent::InterimInputTranscript("Xin chào buddy".into())]
    );

    let final_tx = parse_server_payload(
        r#"{"serverContent":{"inputTranscription":{"text":"Xin chào buddy, open Notepad."},"generationComplete":true}}"#,
    )
    .unwrap();
    assert_eq!(
        final_tx,
        vec![
            LiveEvent::InputTranscript("Xin chào buddy, open Notepad.".into()),
            LiveEvent::GenerationComplete,
        ]
    );
}

#[test]
fn frame_size_guard_rejects_over_8mib() {
    let huge = vec![0u8; MAX_CLIENT_FRAME_BYTES];
    let payload = build_video_frame_json(&huge);
    assert!(serialize_checked(&payload).is_err());
}

#[tokio::test]
async fn live_session_handles_binary_frames_tool_response_ordering_and_reconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = tokio::spawn(async move {
        // Connection 1: verify setup, binary replies, toolResponse+video ordering, dedup.
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(tcp).await.unwrap();

        let setup_msg = ws.next().await.unwrap().unwrap();
        let setup_val: Value = serde_json::from_str(setup_msg.to_text().unwrap()).unwrap();
        assert_eq!(setup_val["setup"]["sessionResumption"], json!({}));
        assert!(!setup_msg.to_text().unwrap().contains("turnCoverage"));

        // Send Binary UTF-8 JSON frames just like AIStudio2API v0.4.2.
        ws.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()))
            .await
            .unwrap();
        ws.send(Message::Binary(
            br#"{"sessionResumptionUpdate":{"newHandle":"handle_42","resumable":true}}"#
                .to_vec()
                .into(),
        ))
        .await
        .unwrap();
        let pcm_b64 = BASE64.encode(1000i16.to_le_bytes());
        let audio_frame = json!({
            "serverContent": {
                "modelTurn": {
                    "parts": [{
                        "inlineData": { "mimeType": "audio/pcm;rate=24000", "data": pcm_b64 }
                    }]
                },
                "outputTranscription": { "text": "Ok" }
            }
        });
        ws.send(Message::Binary(audio_frame.to_string().into_bytes().into()))
            .await
            .unwrap();

        // Expect toolResponse (no parts/scheduling) immediately followed by realtimeInput.video.
        let tr_msg = ws.next().await.unwrap().unwrap();
        let tr_val: Value = serde_json::from_str(tr_msg.to_text().unwrap()).unwrap();
        let fr = &tr_val["toolResponse"]["functionResponses"][0];
        assert_eq!(fr["id"], "call_9");
        assert_eq!(fr["name"], "screenshot");
        assert!(fr.get("parts").is_none());
        assert!(fr.get("scheduling").is_none());

        let vid_msg = ws.next().await.unwrap().unwrap();
        let vid_val: Value = serde_json::from_str(vid_msg.to_text().unwrap()).unwrap();
        assert_eq!(vid_val["realtimeInput"]["video"]["mimeType"], "image/jpeg");

        // Connection 2 (reconnect): verify handle_42 echoed.
        let (tcp2, _) = listener.accept().await.unwrap();
        let mut ws2 = accept_async(tcp2).await.unwrap();
        let setup2 = ws2.next().await.unwrap().unwrap();
        let setup2_val: Value = serde_json::from_str(setup2.to_text().unwrap()).unwrap();
        assert_eq!(
            setup2_val["setup"]["sessionResumption"]["handle"],
            "handle_42"
        );
        ws2.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()))
            .await
            .unwrap();
    });

    let client = LiveClient::from_config(&test_config(port)).unwrap();
    let session = client.connect(LiveConfig::live("gemini-3.8-live")).await.unwrap();

    assert_eq!(
        session.next_event().await.unwrap(),
        Some(LiveEvent::SessionResumption {
            handle: Some("handle_42".into()),
            resumable: true
        })
    );
    assert_eq!(
        session.next_event().await.unwrap(),
        Some(LiveEvent::AudioChunk {
            pcm16: vec![1000],
            sample_rate: 24_000
        })
    );
    assert_eq!(
        session.next_event().await.unwrap(),
        Some(LiveEvent::OutputTranscript("Ok".into()))
    );

    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
    session
        .send_tool_response_with_frame("call_9", "screenshot", json!({"status": "ok"}), &jpeg)
        .await
        .unwrap();
    // Immediate duplicate/throttled send_frame must be skipped.
    assert!(!session.send_frame(&jpeg).await.unwrap());

    let resumed = client.reconnect(&session).await.unwrap();
    assert_eq!(resumed.last_resumption_handle().await.as_deref(), Some("handle_42"));
    server.await.unwrap();
}

#[tokio::test]
async fn duplex_model_refuses_send_text_turn() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(tcp).await.unwrap();
        let _ = ws.next().await;
        ws.send(Message::Binary(br#"{"setupComplete":{}}"#.to_vec().into()))
            .await
            .unwrap();
        // Keep socket open briefly so client sees our local refusal error, not EOF.
        let _ = ws.next().await;
    });

    let client = LiveClient::from_config(&test_config(port)).unwrap();
    let mut cfg = LiveConfig::live("gemini-live-duplex-1");
    cfg.mode = LiveMode::Duplex;
    let session = client.connect(cfg).await.unwrap();

    let err = session.send_text_turn("hello").await.unwrap_err();
    assert!(err.to_string().contains("1007"));
    session.close().await.unwrap();
    server.await.unwrap();
}
