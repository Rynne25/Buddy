use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tracing::warn;

use crate::types::{OrchestratorState, Origin, Result};
use crate::win::audio::AudioCapture;

use super::ptt_transcribe::spawn_ptt_transcribe_task;
use super::{
    Orchestrator, PTT_CHANNEL_CAP, PTT_FINISH_TIMEOUT, PTT_MAX_BUFFER_SAMPLES, PendingPtt,
    PttHandle,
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
        self.set_state(OrchestratorState::PttListening, "Đang nghe...");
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
        self.set_state(OrchestratorState::Planning, "Đang nhận dạng...");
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
                self.set_state(OrchestratorState::Idle, "Không thấy giọng nói");
            }
            Ok(Err(err)) => {
                warn!(%err, "PTT transcription failed");
                self.set_state(OrchestratorState::Idle, format!("Lỗi STT: {err}"));
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.set_state(OrchestratorState::Idle, "Sẵn sàng");
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                if Instant::now() >= pending.deadline {
                    warn!("PTT transcription timed out");
                    pending.forward_task.abort();
                    self.set_state(OrchestratorState::Idle, "Hết giờ nhận dạng");
                } else {
                    self.pending_ptt = Some(pending);
                }
            }
        }
    }

}

pub(super) fn append_pcm_capped(buf: &mut Vec<i16>, chunk: &[i16]) {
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

