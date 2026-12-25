use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use futures_util::StreamExt;
use futures_util::stream::{SplitSink, SplitStream};
use reqwest::header::HeaderValue;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tracing::warn;

use crate::ai::http::normalize_base_url;
use crate::types::{BuddyConfig, BuddyError, Result};

use super::protocol::{build_setup_json, is_retryable_live_error};
use super::session::LiveSession;
use super::{BIDI_WS_PATH, FrameLimiter, LiveConfig, LiveEvent};

pub(super) type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub(super) type WsSink = SplitSink<WsStream, Message>;
pub(super) type WsReader = SplitStream<WsStream>;

/// Client factory for AIStudio2API `BidiGenerateContent` WebSocket sessions.
#[derive(Clone)]
pub struct LiveClient {
    ws_url: String,
    api_key: Option<String>,
}

impl LiveClient {
    pub fn from_config(config: &BuddyConfig) -> Result<Self> {
        let base = normalize_base_url(&config.aistudio_url)?;
        let ws_base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            return Err(BuddyError::Config(format!(
                "invalid aistudio_url scheme: '{base}'"
            )));
        };

        let api_key = config
            .api_key_env
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .and_then(|name| std::env::var(name).ok())
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());

        Ok(Self {
            ws_url: format!("{ws_base}{BIDI_WS_PATH}"),
            api_key,
        })
    }

    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// Connects, sends the `setup` frame, and waits for `setupComplete`.
    /// Retries once on transient connect/1011 errors (cold WAA account spikes).
    pub async fn connect(&self, live_cfg: LiveConfig) -> Result<LiveSession> {
        match self.connect_once(&live_cfg).await {
            Ok(session) => Ok(session),
            Err(err) if is_retryable_live_error(&err) => {
                warn!(error = %err, "live connect transient error; retrying once");
                self.connect_once(&live_cfg).await
            }
            Err(err) => Err(err),
        }
    }

    /// Opens a fresh session reusing `previous`'s latest `sessionResumptionUpdate` handle.
    pub async fn reconnect(&self, previous: &LiveSession) -> Result<LiveSession> {
        let mut cfg = previous.config.clone();
        cfg.resumption_handle = previous.last_resumption_handle().await;
        self.connect(cfg).await
    }

    async fn connect_once(&self, live_cfg: &LiveConfig) -> Result<LiveSession> {
        let mut req = self
            .ws_url
            .clone()
            .into_client_request()
            .map_err(|e| BuddyError::Config(format!("invalid WebSocket URL: {e}")))?;

        // Never attach X-AIStudio-Account so AIStudio2API rotates accounts automatically.
        if let Some(key) = &self.api_key {
            let value = HeaderValue::from_str(key).map_err(|_| {
                BuddyError::Config("API key contains invalid HTTP header characters".into())
            })?;
            req.headers_mut().insert("x-goog-api-key", value);
        }

        let (ws, _) = tokio::time::timeout(live_cfg.connect_timeout, connect_async(req))
            .await
            .map_err(|_| BuddyError::Ai("live WebSocket connect timed out".into()))?
            .map_err(|e| BuddyError::Ai(format!("live WebSocket connect failed: {e}")))?;

        let (sink, reader) = ws.split();
        let session = LiveSession {
            config: live_cfg.clone(),
            sink: Arc::new(Mutex::new(sink)),
            reader: Mutex::new(reader),
            pending_events: Mutex::new(VecDeque::new()),
            frame_limiter: Mutex::new(FrameLimiter {
                last_sent_at: None,
                last_sha256: None,
            }),
            last_resumption_handle: Arc::new(Mutex::new(live_cfg.resumption_handle.clone())),
        };

        let setup = build_setup_json(live_cfg);
        session.send_json_checked(&setup).await?;

        // Wait until the server confirms setupComplete (accepting Binary or Text JSON).
        let deadline = Instant::now() + live_cfg.setup_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = session.close().await;
                return Err(BuddyError::Ai("timed out waiting for setupComplete".into()));
            }
            let event = tokio::time::timeout(remaining, session.next_event())
                .await
                .map_err(|_| BuddyError::Ai("timed out waiting for setupComplete".into()))??;
            match event {
                Some(LiveEvent::SetupComplete) => return Ok(session),
                Some(LiveEvent::Error(msg)) => {
                    let _ = session.close().await;
                    return Err(BuddyError::Ai(format!("live setup error: {msg}")));
                }
                Some(LiveEvent::SessionResumption { handle: Some(h), .. }) => {
                    *session.last_resumption_handle.lock().await = Some(h);
                }
                Some(_) => continue,
                None => {
                    return Err(BuddyError::Ai(
                        "live WebSocket closed before setupComplete".into(),
                    ));
                }
            }
        }
    }
}

