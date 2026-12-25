use std::time::Instant;

use tracing::{debug, warn};

use crate::ai::http::AiHttpClient;
use crate::ai::live::{LiveClient, LiveConfig, LiveEvent};
use crate::types::Result;
use crate::win::audio::rms_energy;

use super::ptt::{append_pcm_capped, pick_ptt_transcript, should_transcribe_ptt};
use super::{
    PTT_RMS_SPEECH_THRESHOLD, PTT_STREAM_END_TIMEOUT, PTT_TAIL_SILENCE_SAMPLES,
    PTT_WS_CONNECT_TIMEOUT,
};

pub(super) fn spawn_ptt_transcribe_task(
    live_client: LiveClient,
    http: AiHttpClient,
    model: String,
    mut async_pcm_rx: tokio::sync::mpsc::Receiver<Vec<i16>>,
    result_tx: tokio::sync::oneshot::Sender<Result<String>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let use_live_ws = model.to_ascii_lowercase().contains("live");
        let mut recorded_pcm: Vec<i16> = Vec::with_capacity(16_000 * 5);
        let mut spoke = false;
        let mut chunks_sent: usize = 0;

        if !use_live_ws {
            while let Some(chunk) = async_pcm_rx.recv().await {
                if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                    spoke = true;
                }
                chunks_sent += 1;
                append_pcm_capped(&mut recorded_pcm, &chunk);
            }
            if !should_transcribe_ptt(chunks_sent, spoke) || recorded_pcm.is_empty() {
                let _ = result_tx.send(Ok(String::new()));
                return;
            }
            let res = http
                .transcribe_audio(Some(&model), &recorded_pcm, 16_000)
                .await;
            let _ = result_tx.send(res);
            return;
        }

        let cfg = LiveConfig::transcribe(model);
        let mut session = None;
        let mut rx_closed = false;
        let mut ws_failed = false;

        // Drain audio chunks while WS handshake runs so buffered tail audio never stalls
        // WASAPI capture and short utterances released before handshake go straight to HTTP.
        {
            let connect_fut = live_client.connect(cfg);
            tokio::pin!(connect_fut);
            let connect_deadline = tokio::time::sleep(PTT_WS_CONNECT_TIMEOUT);
            tokio::pin!(connect_deadline);

            loop {
                tokio::select! {
                    res = &mut connect_fut => {
                        match res {
                            Ok(s) => session = Some(s),
                            Err(err) => {
                                warn!(%err, "PTT live WS connect failed; buffering for HTTP transcribe fallback");
                                ws_failed = true;
                            }
                        }
                        break;
                    }
                    _ = &mut connect_deadline => {
                        warn!("PTT live WS connect timed out; switching to HTTP transcribe fallback");
                        ws_failed = true;
                        break;
                    }
                    maybe_chunk = async_pcm_rx.recv() => {
                        match maybe_chunk {
                            Some(chunk) => {
                                if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                                    spoke = true;
                                }
                                chunks_sent += 1;
                                append_pcm_capped(&mut recorded_pcm, &chunk);
                            }
                            None => {
                                rx_closed = true;
                                ws_failed = true;
                                break;
                            }
                        }
                    }
                }
            }
        }

        if let Some(sess) = session.as_ref()
            && !recorded_pcm.is_empty()
        {
            for slice in recorded_pcm.chunks(512) {
                if let Err(err) = sess.send_audio_pcm16(slice, 16_000).await {
                    warn!(%err, "PTT live buffered flush failed; switching to HTTP fallback");
                    ws_failed = true;
                    if let Some(s) = session.take() {
                        let _ = s.close().await;
                    }
                    break;
                }
            }
        }

        let mut final_transcript = String::new();
        let mut interim_transcript = String::new();
        let mut stream_end_deadline: Option<Instant> = None;

        loop {
            if session.is_none() {
                if !rx_closed {
                    // Drain remaining mic audio while key is held so HTTP fallback gets the full phrase.
                    while let Some(chunk) = async_pcm_rx.recv().await {
                        if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                            spoke = true;
                        }
                        chunks_sent += 1;
                        append_pcm_capped(&mut recorded_pcm, &chunk);
                    }
                }
                break;
            }

            let sess = session.as_ref().expect("checked Some above");
            tokio::select! {
                maybe_chunk = async_pcm_rx.recv(), if !rx_closed => {
                    match maybe_chunk {
                        Some(chunk) => {
                            if rms_energy(&chunk) >= PTT_RMS_SPEECH_THRESHOLD {
                                spoke = true;
                            }
                            chunks_sent += 1;
                            append_pcm_capped(&mut recorded_pcm, &chunk);
                            if let Err(err) = sess.send_audio_pcm16(&chunk, 16_000).await {
                                warn!(%err, "PTT live send_audio_pcm16 failed; switching to HTTP fallback");
                                ws_failed = true;
                                if let Some(s) = session.take() {
                                    let _ = s.close().await;
                                }
                            }
                        }
                        None => {
                            rx_closed = true;
                            if !should_transcribe_ptt(chunks_sent, spoke) {
                                break;
                            }
                            // Trailing silence helps live VAD commit final syllables quickly.
                            let _ = sess
                                .send_audio_pcm16(&vec![0i16; PTT_TAIL_SILENCE_SAMPLES], 16_000)
                                .await;
                            if let Err(err) = sess.send_audio_stream_end().await {
                                warn!(%err, "PTT live send_audio_stream_end failed; switching to HTTP fallback");
                                ws_failed = true;
                                if let Some(s) = session.take() {
                                    let _ = s.close().await;
                                }
                            } else {
                                stream_end_deadline = Some(Instant::now() + PTT_STREAM_END_TIMEOUT);
                            }
                        }
                    }
                }
                ev = sess.next_event() => {
                    match ev {
                        Ok(Some(LiveEvent::InterimInputTranscript(t))) => {
                            interim_transcript = t;
                        }
                        Ok(Some(LiveEvent::InputTranscript(t))) => {
                            final_transcript = t;
                        }
                        Ok(Some(LiveEvent::GenerationComplete | LiveEvent::TurnComplete)) => {
                            break;
                        }
                        Ok(Some(LiveEvent::Error(e))) => {
                            warn!(err = %e, "PTT live event error; switching to HTTP fallback");
                            ws_failed = true;
                            if let Some(s) = session.take() {
                                let _ = s.close().await;
                            }
                            if rx_closed {
                                break;
                            }
                        }
                        Ok(None) => {
                            let _ = session.take();
                            break;
                        }
                        Err(err) => {
                            warn!(%err, "PTT live recv error; switching to HTTP fallback");
                            ws_failed = true;
                            if let Some(s) = session.take() {
                                let _ = s.close().await;
                            }
                            if rx_closed {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                _ = async {
                    if let Some(deadline) = stream_end_deadline {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if stream_end_deadline.is_some() => {
                    let has_transcript = !final_transcript.trim().is_empty()
                        || !interim_transcript.trim().is_empty();
                    debug!(
                        chunks_sent,
                        spoke,
                        has_transcript,
                        "PTT stream_end wait timed out"
                    );
                    if !has_transcript {
                        ws_failed = true;
                    }
                    break;
                }
            }
        }

        if let Some(s) = session {
            let _ = s.close().await;
        }

        let transcript = pick_ptt_transcript(final_transcript, interim_transcript);
        if !transcript.trim().is_empty() {
            let _ = result_tx.send(Ok(transcript));
            return;
        }

        if should_transcribe_ptt(chunks_sent, spoke) && !recorded_pcm.is_empty() {
            debug!(
                chunks_sent,
                spoke,
                ws_failed,
                samples = recorded_pcm.len(),
                "PTT falling back to HTTP transcribe_audio"
            );
            let res = http
                .transcribe_audio(Some("gemini-transcribe-1"), &recorded_pcm, 16_000)
                .await;
            let _ = result_tx.send(res);
            return;
        }

        let _ = result_tx.send(Ok(String::new()));
    })
}


