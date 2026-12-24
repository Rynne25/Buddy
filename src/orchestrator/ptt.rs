use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tracing::{debug, warn};

use crate::ai::http::AiHttpClient;
use crate::ai::live::{LiveClient, LiveConfig, LiveEvent};
use crate::types::{OrchestratorState, Origin, Result};
use crate::win::audio::{AudioCapture, rms_energy};

use super::{
    Orchestrator, PTT_CHANNEL_CAP, PTT_FINISH_TIMEOUT, PTT_MAX_BUFFER_SAMPLES,
    PTT_RMS_SPEECH_THRESHOLD, PTT_STREAM_END_TIMEOUT, PTT_TAIL_SILENCE_SAMPLES,
    PTT_WS_CONNECT_TIMEOUT, PendingPtt, PttHandle,
};

impl Orchestrator {
    pub(super) fn start_ptt_consent(&mut self) -> Result<()> {
        if self.ptt_session.is_some() || self.pending_ptt.is_some() {
            return Ok(());
        }
        if let Some(player) = &self.audio_player {
            player.cut();
        }
        let (capture, pcm_rx) =
            AudioCapture::start(self.config.mic_device_name.clone(), self.fxsound_active)?;
        self.overlay.set_mic_level_source(Some(capture.mic_level_handle()));
        let (pcm_tx, async_pcm_rx) = tokio::sync::mpsc::channel::<Vec<i16>>(PTT_CHANNEL_CAP);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let forward_task = spawn_ptt_transcribe_task(
            self.live_client.clone(),
            self.http.clone(),
            self.config.model_transcribe.clone(),
            async_pcm_rx,
            result_tx,
        );
        spawn_ptt_pump_thread("buddy-ptt-consent-pump", pcm_rx, pcm_tx.clone(), &stop_flag);

        self.ptt_session = Some(PttHandle {
            capture,
            pcm_tx,
            result_rx,
            stop_flag,
            forward_task,
        });
        Ok(())
    }


    pub(super) fn abort_ptt(&mut self) {
        self.overlay.set_mic_level_source(None);
        if let Some(p) = self.ptt_session.take() {
            p.stop_flag.store(true, Ordering::SeqCst);
            p.forward_task.abort();
            drop(p.capture);
        }
        if let Some(pending) = self.pending_ptt.take() {
            pending.forward_task.abort();
        }
    }

    pub(super) async fn start_ptt(&mut self) -> Result<()> {
        if self.ptt_session.is_some() || self.pending_ptt.is_some() {
            return Ok(());
        }
        if let Some(player) = &self.audio_player {
            player.cut();
        }
        self.set_state(OrchestratorState::PttListening, "Listening...");
        let (capture, pcm_rx) =
            AudioCapture::start(self.config.mic_device_name.clone(), self.fxsound_active)?;
        self.overlay.set_mic_level_source(Some(capture.mic_level_handle()));
        let (pcm_tx, async_pcm_rx) = tokio::sync::mpsc::channel::<Vec<i16>>(PTT_CHANNEL_CAP);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let forward_task = spawn_ptt_transcribe_task(
            self.live_client.clone(),
            self.http.clone(),
            self.config.model_transcribe.clone(),
            async_pcm_rx,
            result_tx,
        );
        spawn_ptt_pump_thread("buddy-ptt-pump", pcm_rx, pcm_tx.clone(), &stop_flag);

        self.ptt_session = Some(PttHandle {
            capture,
            pcm_tx,
            result_rx,
            stop_flag,
            forward_task,
        });
        Ok(())
    }

    pub(super) fn begin_finish_ptt(&mut self) {
        let Some(p) = self.ptt_session.take() else {
            return;
        };
        self.overlay.set_mic_level_source(None);
        // Drop capture first so buddy-audio-mic closes chunk_tx and buddy-ptt-pump drains
        // any buffered tail samples before exiting on Disconnected.
        drop(p.capture);
        drop(p.pcm_tx);
        self.set_state(OrchestratorState::Planning, "Transcribing...");
        self.pending_ptt = Some(PendingPtt {
            result_rx: p.result_rx,
            forward_task: p.forward_task,
            deadline: Instant::now() + PTT_FINISH_TIMEOUT,
        });
    }

    pub(super) async fn poll_pending_ptt(&mut self) {
        let Some(mut pending) = self.pending_ptt.take() else {
            return;
        };
        match pending.result_rx.try_recv() {
            Ok(Ok(text)) if !text.trim().is_empty() => {
                self.handle_user_utterance(text, Origin::Owner).await;
            }
            Ok(Ok(_)) => {
                self.set_state(OrchestratorState::Idle, "No speech");
            }
            Ok(Err(err)) => {
                warn!(%err, "PTT transcription failed");
                self.set_state(OrchestratorState::Idle, format!("STT err: {err}"));
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.set_state(OrchestratorState::Idle, "Idle");
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                if Instant::now() >= pending.deadline {
                    warn!("PTT transcription timed out");
                    pending.forward_task.abort();
                    self.set_state(OrchestratorState::Idle, "STT timeout");
                } else {
                    self.pending_ptt = Some(pending);
                }
            }
        }
    }

}

fn append_pcm_capped(buf: &mut Vec<i16>, chunk: &[i16]) {
    if buf.len() >= PTT_MAX_BUFFER_SAMPLES {
        return;
    }
    let avail = PTT_MAX_BUFFER_SAMPLES - buf.len();
    buf.extend_from_slice(&chunk[..chunk.len().min(avail)]);
}


fn spawn_ptt_pump_thread(
    name: &str,
    pcm_rx: mpsc::Receiver<Vec<i16>>,
    pcm_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
    stop_flag: &Arc<AtomicBool>,
) {
    let stop_pump = Arc::clone(stop_flag);
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            while !stop_pump.load(Ordering::SeqCst) {
                match pcm_rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(chunk) => {
                        if pcm_tx.blocking_send(chunk).is_err() {
                            break;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .ok();
}

fn spawn_ptt_transcribe_task(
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


pub(super) fn should_transcribe_ptt(chunks_sent: usize, spoke: bool) -> bool {
    chunks_sent > 0 && (spoke || chunks_sent >= 12)
}

pub(super) fn pick_ptt_transcript(final_transcript: String, interim_transcript: String) -> String {
    if !final_transcript.trim().is_empty() {
        final_transcript
    } else {
        interim_transcript
    }
}

