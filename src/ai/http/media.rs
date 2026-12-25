use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};
use tracing::warn;

use crate::types::{BuddyError, Result};

use super::codec::{
    build_transcribe_chain, is_transient_reqwest_error, is_transient_status, parse_plan_response,
    read_error_snippet,
};
use super::types::SpeechAudio;
use super::wav::{decode_pcm16_le, encode_wav_pcm16_mono, parse_rate_param, parse_wav_pcm16};
use super::{AiHttpClient, DEFAULT_TTS_SAMPLE_RATE, DEFAULT_TTS_VOICE};

impl AiHttpClient {
    /// Calls `POST /v1/audio/speech` (`response_format: "pcm"`) and returns mono PCM16 samples.
    pub async fn synthesize_speech(&self, text: &str, voice: Option<&str>) -> Result<SpeechAudio> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(BuddyError::Ai("TTS text cannot be empty".into()));
        }

        let body = json!({
            "model": self.model_tts,
            "input": trimmed,
            "voice": voice.unwrap_or(DEFAULT_TTS_VOICE),
            "response_format": "pcm",
        });

        let resp = self
            .http
            .post(format!("{}/v1/audio/speech", self.base_url))
            .json(&body)
            .send()
            .await
            .map_err(|e| BuddyError::Ai(format!("POST /v1/audio/speech failed: {e}")))?;

        let status = resp.status();
        if !status.is_success() {
            let body = read_error_snippet(resp).await;
            return Err(BuddyError::Ai(format!(
                "POST /v1/audio/speech HTTP {status}: {body}"
            )));
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| BuddyError::Ai(format!("failed reading TTS body: {e}")))?;

        if bytes.starts_with(b"RIFF") {
            return parse_wav_pcm16(&bytes);
        }
        if content_type.starts_with("audio/l16") || content_type.starts_with("audio/pcm") {
            let rate = parse_rate_param(&content_type).unwrap_or(DEFAULT_TTS_SAMPLE_RATE);
            let pcm16 = decode_pcm16_le(&bytes)?;
            return Ok(SpeechAudio {
                pcm16,
                sample_rate: rate,
                channels: 1,
            });
        }

        Err(BuddyError::Ai(format!(
            "unexpected TTS audio format (content-type='{content_type}', len={})",
            bytes.len()
        )))
    }

    /// Transcribes mono PCM16 audio via `POST /v1beta/models/{model}:generateContent`
    /// using an inline WAV payload (~1.5s on `gemini-transcribe-1`).
    pub async fn transcribe_audio(
        &self,
        model_override: Option<&str>,
        pcm16: &[i16],
        sample_rate: u32,
    ) -> Result<String> {
        if pcm16.is_empty() || sample_rate == 0 {
            return Ok(String::new());
        }
        let wav = encode_wav_pcm16_mono(pcm16, sample_rate)?;
        let wav_b64 = BASE64.encode(&wav);
        let models = build_transcribe_chain(model_override);
        let body = json!({
            "contents": [{
                "role": "user",
                "parts": [
                    {
                        "text": "Transcribe the spoken speech verbatim in its spoken language (Vietnamese or English). Output ONLY the transcript text; output nothing if there is no speech."
                    },
                    {
                        "inlineData": {
                            "mimeType": "audio/wav",
                            "data": wav_b64
                        }
                    }
                ]
            }],
            "generationConfig": {
                "temperature": 0.0
            }
        });

        let mut last_err = None;
        for (idx, model) in models.iter().enumerate() {
            let url = format!("{}/v1beta/models/{model}:generateContent", self.base_url);
            let resp = match self.http.post(&url).json(&body).send().await {
                Ok(r) => r,
                Err(e) if is_transient_reqwest_error(&e) && idx + 1 < models.len() => {
                    warn!(model = %model, error = %e, "transcribe transport error; trying fallback");
                    last_err = Some(BuddyError::Ai(format!("transcribe '{model}' failed: {e}")));
                    continue;
                }
                Err(e) => return Err(BuddyError::Ai(format!("transcribe '{model}' failed: {e}"))),
            };

            let status = resp.status();
            if !status.is_success() {
                let snippet = read_error_snippet(resp).await;
                let err = BuddyError::Ai(format!("transcribe '{model}' HTTP {status}: {snippet}"));
                if (is_transient_status(status) || status == StatusCode::NOT_FOUND)
                    && idx + 1 < models.len()
                {
                    warn!(model = %model, %status, "transcribe HTTP error; trying fallback");
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }

            let payload: Value = resp
                .json()
                .await
                .map_err(|e| BuddyError::Ai(format!("invalid transcribe JSON: {e}")))?;
            let parsed = parse_plan_response(model, &payload)?;
            return Ok(parsed.text.trim().to_string());
        }

        Err(last_err.unwrap_or_else(|| BuddyError::Ai("no transcribe model configured".into())))
    }
}

