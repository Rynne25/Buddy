use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::types::BuddyConfig;

use super::codec::build_plan_body;
use super::*;

fn test_config(base_url: String) -> BuddyConfig {
    BuddyConfig {
        aistudio_url: base_url,
        api_key_env: None,
        ..BuddyConfig::default()
    }
}

fn make_wav_pcm16(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let riff_len = 4 + (8 + 16) + (8 + 5) + 1 + (8 + data_len); // includes odd JUNK chunk!
    let mut buf = Vec::with_capacity((riff_len + 8) as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_len.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * channels as u32 * 2;
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&(channels * 2).to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"JUNK");
    buf.extend_from_slice(&5u32.to_le_bytes());
    buf.extend_from_slice(b"12345\0");
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    buf
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String, String) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP request");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(idx) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break idx + 4;
        }
    };
    let header_text = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let first_line = header_text.lines().next().unwrap_or("").to_owned();
    let content_len = header_text
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "unexpected EOF reading HTTP body");
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..header_end + content_len]).into_owned();
    (first_line, header_text, body)
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    stream.flush().await.unwrap();
}

#[test]
fn parse_wav_pcm16_handles_junk_chunk_and_stereo() {
    let wav = make_wav_pcm16(24_000, 1, &[0, 1200, -1200, 32000]);
    let audio = parse_wav_pcm16(&wav).unwrap();
    assert_eq!(audio.sample_rate, 24_000);
    assert_eq!(audio.channels, 1);
    assert_eq!(audio.pcm16, vec![0, 1200, -1200, 32000]);

    let stereo = make_wav_pcm16(24_000, 2, &[100, 300, -200, 0]);
    let downmixed = parse_wav_pcm16(&stereo).unwrap();
    assert_eq!(downmixed.channels, 1);
    assert_eq!(downmixed.pcm16, vec![200, -100]);

    assert!(parse_wav_pcm16(b"not a wav").is_err());
}

#[tokio::test]
async fn health_check_parses_status() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (line, headers, _) = read_http_request(&mut stream).await;
            assert!(!headers.to_ascii_lowercase().contains("x-aistudio-account"));
            if line.starts_with("GET /health ") {
                write_http_response(&mut stream, "200 OK", "application/json", br#"{"ok":true}"#).await;
            } else if line.starts_with("GET /api/status ") {
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    br#"{"version":"0.4.2","running":true,"ready":true,"accounts":{"total":3,"ready":2}}"#,
                )
                .await;
            } else {
                panic!("unexpected route: {line}");
            }
        }
    });

    let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
    let st = client.health_check().await.unwrap();
    assert!(st.healthy && st.running && st.ready);
    assert_eq!(st.version, "0.4.2");
    assert_eq!((st.accounts_total, st.accounts_ready), (3, 2));
    server.await.unwrap();
}

#[tokio::test]
async fn plan_next_step_falls_back_and_preserves_thought_signature() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (line, headers, body) = read_http_request(&mut stream).await;
            assert!(!headers.to_ascii_lowercase().contains("x-aistudio-account"));
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(
                parsed["contents"][0]["parts"][1]["inlineData"]["mimeType"],
                "image/jpeg"
            );
            let n = hits_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                assert!(line.contains("gemini-3.8-flash:generateContent"));
                write_http_response(
                    &mut stream,
                    "503 Service Unavailable",
                    "application/json",
                    br#"{"error":{"code":"unavailable","message":"cold account"}}"#,
                )
                .await;
            } else {
                assert!(line.contains("gemini-helium:generateContent"));
                let ok = json!({
                    "candidates": [{
                        "content": {
                            "role": "model",
                            "parts": [{
                                "functionCall": {
                                    "id": "call_1",
                                    "name": "click",
                                    "args": {"x": 32, "y": 32}
                                },
                                "thoughtSignature": "sig_abc"
                            }]
                        },
                        "finishReason": "STOP"
                    }],
                    "usageMetadata": {
                        "promptTokenCount": 1200,
                        "candidatesTokenCount": 20,
                        "thoughtsTokenCount": 10,
                        "totalTokenCount": 1230
                    },
                    "modelVersion": "gemini-helium",
                    "responseId": "resp_1",
                    "turnToken": "tt_1"
                });
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/json",
                    ok.to_string().as_bytes(),
                )
                .await;
            }
        }
    });

    let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
    let resp = client
        .plan_next_step(&PlanRequest {
            system_instruction: Some("sys".into()),
            contents: vec![PlanContent::user(vec![
                PlanPart::text("click square"),
                PlanPart::image_jpeg(&[0xFF, 0xD8, 0xFF]),
            ])],
            function_declarations: Some(crate::ai::desktop_tool_declarations()),
            ..PlanRequest::default()
        })
        .await
        .unwrap();

    assert_eq!(resp.model, "gemini-helium");
    assert_eq!(resp.turn_token.as_deref(), Some("tt_1"));
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].thought_signature.as_deref(), Some("sig_abc"));
    // Re-serializing model part must echo thoughtSignature verbatim.
    let echoed = resp.parts[0].to_gemini_json();
    assert_eq!(echoed["thoughtSignature"], "sig_abc");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    server.await.unwrap();
}

#[tokio::test]
async fn decide_risk_uses_snake_case_and_validates_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (line, headers, body) = read_http_request(&mut stream).await;
        assert!(line.starts_with("POST /v1beta/decisions "));
        assert!(!headers.to_ascii_lowercase().contains("x-aistudio-account"));
        let req: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(req["model"], "gemini-decision-2");
        assert_eq!(req["input"][1]["type"], "image");
        assert_eq!(req["input"][1]["mime_type"], "image/jpeg");
        assert!(req["input"][1].get("mimeType").is_none());

        let resp = json!({
            "answers": {
                "is_destructive": { "type": "noul", "noul": 0.94, "confidence": 0.94 },
                "next_step": {
                    "type": "choice",
                    "choice": "confirm",
                    "probabilities": { "confirm": 0.85, "proceed": 0.15 },
                    "confidence": 0.85
                },
                "risk_level": {
                    "type": "score",
                    "score": 2.1,
                    "legend": { "0": "none", "1": "low", "2": "high" },
                    "probabilities": { "0": 0.05, "1": 0.25, "2": 0.70 },
                    "confidence": 0.70
                }
            },
            "usage": { "total_input_tokens": 200, "total_output_tokens": 0, "total_tokens": 200 }
        });
        write_http_response(
            &mut stream,
            "200 OK",
            "application/json",
            resp.to_string().as_bytes(),
        )
        .await;
    });

    let mut questions = BTreeMap::new();
    questions.insert(
        "is_destructive".into(),
        DecisionQuestion::Noul {
            instructions: "Destructive?".into(),
            true_description: Some("Data loss".into()),
            false_description: Some("Safe".into()),
        },
    );
    let mut choice_map = BTreeMap::new();
    choice_map.insert("confirm".into(), "Ask".into());
    choice_map.insert("proceed".into(), "Run".into());
    questions.insert(
        "next_step".into(),
        DecisionQuestion::Choice {
            instructions: "Next step?".into(),
            criteria: choice_map,
        },
    );
    questions.insert(
        "risk_level".into(),
        DecisionQuestion::Score {
            instructions: "Risk?".into(),
            criteria: vec!["none".into(), "low".into(), "high".into()],
        },
    );

    let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
    let res = client
        .decide_risk(&DecisionRequest {
            model: None,
            input: vec![
                DecisionInput::text("Delete DB?"),
                DecisionInput::image_jpeg(&[1, 2, 3]),
            ],
            questions,
        })
        .await
        .unwrap();
    assert_eq!(res.answers.len(), 3);
    assert!(matches!(
        res.answers["is_destructive"],
        DecisionAnswer::Noul { noul, .. } if (noul - 0.94).abs() < 1e-6
    ));
    server.await.unwrap();
}

#[tokio::test]
async fn synthesize_speech_requests_pcm_and_decodes_l16_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut pcm_bytes = Vec::new();
    for sample in [10i16, -20, 300] {
        pcm_bytes.extend_from_slice(&sample.to_le_bytes());
    }
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (line, _, body) = read_http_request(&mut stream).await;
        assert!(line.starts_with("POST /v1/audio/speech "));
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["model"], "gemini-3.8-flash-tts");
        assert_eq!(parsed["response_format"], "pcm");
        write_http_response(&mut stream, "200 OK", "audio/l16", &pcm_bytes).await;
    });

    let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
    let audio = client.synthesize_speech("Xin chào Buddy", None).await.unwrap();
    assert_eq!(audio.sample_rate, 24_000);
    assert_eq!(audio.pcm16, vec![10, -20, 300]);
    server.await.unwrap();
}

#[tokio::test]
async fn synthesize_speech_falls_back_to_wav_riff_payload() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let wav = make_wav_pcm16(24_000, 1, &[10, -20, 300]);
    let wav_srv = wav.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (line, _, body) = read_http_request(&mut stream).await;
        assert!(line.starts_with("POST /v1/audio/speech "));
        let parsed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["response_format"], "pcm");
        write_http_response(&mut stream, "200 OK", "audio/wav", &wav_srv).await;
    });

    let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
    let audio = client.synthesize_speech("Xin chào Buddy", None).await.unwrap();
    assert_eq!(audio.sample_rate, 24_000);
    assert_eq!(audio.pcm16, vec![10, -20, 300]);
    server.await.unwrap();
}

#[test]
fn build_plan_body_includes_thinking_level_when_set() {
    let req = PlanRequest {
        contents: vec![PlanContent::user(vec![PlanPart::text("hi")])],
        thinking_level: Some("LOW".to_string()),
        ..Default::default()
    };
    let body = build_plan_body(&req);
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );
}

#[test]
fn encode_wav_pcm16_mono_round_trips_through_parser() {
    let samples = vec![0i16, 1500, -1500, i16::MAX, i16::MIN];
    let wav = encode_wav_pcm16_mono(&samples, 16_000).unwrap();
    let decoded = parse_wav_pcm16(&wav).unwrap();
    assert_eq!(decoded.sample_rate, 16_000);
    assert_eq!(decoded.channels, 1);
    assert_eq!(decoded.pcm16, samples);
}

#[tokio::test]
async fn transcribe_audio_posts_wav_and_handles_empty_silence_candidate() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for idx in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (line, _, body) = read_http_request(&mut stream).await;
            assert!(line.starts_with("POST /v1beta/models/gemini-transcribe-1:generateContent "));
            let parsed: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(
                parsed["contents"][0]["parts"][1]["inlineData"]["mimeType"],
                "audio/wav"
            );
            let resp = if idx == 0 {
                json!({
                    "candidates": [{
                        "content": { "role": "model", "parts": [{ "text": "Mở Notepad giúp tôi." }] },
                        "finishReason": "STOP"
                    }]
                })
            } else {
                json!({
                    "candidates": [{ "finishReason": "STOP", "index": 0 }]
                })
            };
            write_http_response(
                &mut stream,
                "200 OK",
                "application/json",
                resp.to_string().as_bytes(),
            )
            .await;
        }
    });

    let client = AiHttpClient::from_config(&test_config(format!("http://{addr}"))).unwrap();
    let text = client
        .transcribe_audio(Some("gemini-transcribe-live-1"), &[100, -100, 200], 16_000)
        .await
        .unwrap();
    assert_eq!(text, "Mở Notepad giúp tôi.");

    let silence = client
        .transcribe_audio(None, &[0, 0, 0], 16_000)
        .await
        .unwrap();
    assert_eq!(silence, "");
    server.await.unwrap();
}
