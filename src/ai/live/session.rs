use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use crate::types::{BuddyError, Result, sha256_hex};

use super::client::{WsReader, WsSink};
use super::protocol::{
    build_tool_response_json, build_video_frame_json, is_duplex_model, parse_server_payload,
    serialize_checked,
};
use super::{
    FrameLimiter, LiveConfig, LiveEvent, LiveMode, MAX_INPUT_AUDIO_RATE, MIN_FRAME_INTERVAL,
    MIN_INPUT_AUDIO_RATE,
};

/// Active `BidiGenerateContent` session supporting concurrent send and receive.
pub struct LiveSession {
    pub(super) config: LiveConfig,
    pub(super) sink: Arc<Mutex<WsSink>>,
    pub(super) reader: Mutex<WsReader>,
    pub(super) pending_events: Mutex<VecDeque<LiveEvent>>,
    pub(super) frame_limiter: Mutex<FrameLimiter>,
    pub(super) last_resumption_handle: Arc<Mutex<Option<String>>>,
}

impl LiveSession {
    pub fn model(&self) -> &str {
        &self.config.model
    }

    pub fn mode(&self) -> LiveMode {
        self.config.mode
    }

    pub async fn last_resumption_handle(&self) -> Option<String> {
        self.last_resumption_handle.lock().await.clone()
    }

    /// Reads the next normalized `LiveEvent`, decoding both `Message::Binary` and `Message::Text`.
    pub async fn next_event(&self) -> Result<Option<LiveEvent>> {
        if let Some(ev) = self.pending_events.lock().await.pop_front() {
            return Ok(Some(ev));
        }

        let mut reader = self.reader.lock().await;
        loop {
            let msg = match reader.next().await {
                Some(Ok(m)) => m,
                Some(Err(e)) => {
                    return Err(BuddyError::Ai(format!("live WebSocket read error: {e}")));
                }
                None => return Ok(None),
            };

            let text = match msg {
                // AIStudio2API v0.4.2 sends UTF-8 JSON inside Binary frames on BidiGenerateContent.
                Message::Binary(bytes) => std::str::from_utf8(&bytes)
                    .map_err(|e| {
                        BuddyError::Ai(format!("invalid UTF-8 in binary live frame: {e}"))
                    })?
                    .to_owned(),
                Message::Text(text) => text.to_string(),
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(frame) => {
                    if let Some(cf) = frame {
                        let code = u16::from(cf.code);
                        if cf.code == CloseCode::Normal || cf.code == CloseCode::Away {
                            return Ok(None);
                        }
                        return Err(BuddyError::Ai(format!(
                            "live WebSocket closed ({code}): {}",
                            cf.reason
                        )));
                    }
                    return Ok(None);
                }
                _ => continue,
            };

            let events = parse_server_payload(&text)?;
            if events.is_empty() {
                continue;
            }

            let mut latest_handle = None;
            for ev in &events {
                if let LiveEvent::SessionResumption {
                    handle: Some(h), ..
                } = ev
                {
                    latest_handle = Some(h.clone());
                }
            }
            if let Some(h) = latest_handle {
                *self.last_resumption_handle.lock().await = Some(h);
            }

            let mut queue = self.pending_events.lock().await;
            queue.extend(events);
            return Ok(queue.pop_front());
        }
    }

    /// Streams a JPEG frame over `realtimeInput.video`, enforcing `<= 1 fps`, SHA-256 dedup,
    /// and the `8 MiB` frame guard. Returns `Ok(false)` when throttled or duplicate.
    pub async fn send_frame(&self, jpeg_bytes: &[u8]) -> Result<bool> {
        if jpeg_bytes.is_empty() {
            return Err(BuddyError::Ai("cannot send empty JPEG frame".into()));
        }
        let digest = sha256_hex(jpeg_bytes);
        {
            let limiter = self.frame_limiter.lock().await;
            if let Some(last_at) = limiter.last_sent_at
                && last_at.elapsed() < MIN_FRAME_INTERVAL
            {
                return Ok(false);
            }
            if limiter.last_sha256.as_deref() == Some(digest.as_str()) {
                return Ok(false);
            }
        }

        let frame_json = build_video_frame_json(jpeg_bytes);
        let serialized = serialize_checked(&frame_json)?;
        self.send_serialized(serialized).await?;

        let mut limiter = self.frame_limiter.lock().await;
        limiter.last_sent_at = Some(Instant::now());
        limiter.last_sha256 = Some(digest);
        Ok(true)
    }

    /// Sends a `toolResponse` without `parts` or `scheduling` (dropped by `live_gemini.go`).
    pub async fn send_tool_response(&self, id: &str, name: &str, response: Value) -> Result<()> {
        let payload = build_tool_response_json(id, name, response);
        self.send_json_checked(&payload).await
    }

    /// Sends a minimal `toolResponse` followed immediately by the fresh JPEG screenshot on
    /// `realtimeInput.video` (required workaround for AIStudio2API v0.4.2).
    pub async fn send_tool_response_with_frame(
        &self,
        id: &str,
        name: &str,
        response: Value,
        jpeg_bytes: &[u8],
    ) -> Result<()> {
        if jpeg_bytes.is_empty() {
            return Err(BuddyError::Ai("cannot attach empty JPEG frame".into()));
        }
        let tool_json = build_tool_response_json(id, name, response);
        let video_json = build_video_frame_json(jpeg_bytes);
        // Validate both frame sizes before sending so we never emit a half-pair.
        let tool_text = serialize_checked(&tool_json)?;
        let video_text = serialize_checked(&video_json)?;
        let digest = sha256_hex(jpeg_bytes);

        {
            let mut sink = self.sink.lock().await;
            sink.send(Message::Text(tool_text.into()))
                .await
                .map_err(|e| BuddyError::Ai(format!("live send toolResponse failed: {e}")))?;
            sink.send(Message::Text(video_text.into()))
                .await
                .map_err(|e| BuddyError::Ai(format!("live send video frame failed: {e}")))?;
        }

        let mut limiter = self.frame_limiter.lock().await;
        limiter.last_sent_at = Some(Instant::now());
        limiter.last_sha256 = Some(digest);
        Ok(())
    }

    /// Sends a discrete `clientContent` user text turn.
    /// Explicitly refused on `gemini-live-duplex-1` (server closes with `1007`).
    pub async fn send_text_turn(&self, text: &str) -> Result<()> {
        if self.config.mode == LiveMode::Duplex || is_duplex_model(&self.config.model) {
            return Err(BuddyError::Ai(format!(
                "send_text_turn is not supported on duplex model '{}' (server closes with 1007)",
                self.config.model
            )));
        }
        let payload = json!({
            "clientContent": {
                "turns": [{
                    "role": "user",
                    "parts": [{ "text": text }]
                }],
                "turnComplete": true
            }
        });
        self.send_json_checked(&payload).await
    }

    /// Streams mono PCM16 audio (`8000 <= rate <= 192000`; recommended `16000 Hz`).
    pub async fn send_audio_pcm16(&self, pcm16: &[i16], rate: u32) -> Result<()> {
        if !(MIN_INPUT_AUDIO_RATE..=MAX_INPUT_AUDIO_RATE).contains(&rate) {
            return Err(BuddyError::Ai(format!(
                "unsupported input audio rate {rate} Hz (expected {MIN_INPUT_AUDIO_RATE}..={MAX_INPUT_AUDIO_RATE})"
            )));
        }
        if pcm16.is_empty() {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(pcm16.len() * 2);
        for &sample in pcm16 {
            raw.extend_from_slice(&sample.to_le_bytes());
        }
        let payload = json!({
            "realtimeInput": {
                "audio": {
                    "mimeType": format!("audio/pcm;rate={rate}"),
                    "data": BASE64.encode(&raw),
                }
            }
        });
        self.send_json_checked(&payload).await
    }

    /// Signals end of the current audio utterance stream.
    pub async fn send_audio_stream_end(&self) -> Result<()> {
        let payload = json!({
            "realtimeInput": {
                "audioStreamEnd": true
            }
        });
        self.send_json_checked(&payload).await
    }

    /// Sends a graceful WebSocket close frame.
    pub async fn close(&self) -> Result<()> {
        let mut sink = self.sink.lock().await;
        let _ = sink.send(Message::Close(None)).await;
        Ok(())
    }

    pub(super) async fn send_json_checked(&self, value: &Value) -> Result<()> {
        let text = serialize_checked(value)?;
        self.send_serialized(text).await
    }

    async fn send_serialized(&self, text: String) -> Result<()> {
        let mut sink = self.sink.lock().await;
        sink.send(Message::Text(text.into()))
            .await
            .map_err(|e| BuddyError::Ai(format!("live WebSocket send failed: {e}")))
    }
}

