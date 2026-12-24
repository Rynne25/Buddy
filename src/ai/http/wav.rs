use crate::types::{BuddyError, Result};

use super::types::SpeechAudio;

/// Encodes mono 16-bit PCM samples into a canonical 44-byte RIFF/WAVE PCM16 buffer.
pub fn encode_wav_pcm16_mono(pcm16: &[i16], sample_rate: u32) -> Result<Vec<u8>> {
    if sample_rate == 0 {
        return Err(BuddyError::Ai("WAV sample rate must be > 0".into()));
    }
    let data_bytes = pcm16
        .len()
        .checked_mul(2)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| BuddyError::Ai("WAV audio payload exceeds 4 GiB limit".into()))?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| BuddyError::Ai("WAV RIFF size overflow".into()))?;
    let byte_rate = sample_rate
        .checked_mul(2)
        .ok_or_else(|| BuddyError::Ai("WAV byte rate overflow".into()))?;

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &sample in pcm16 {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(out)
}


/// Parses a RIFF/WAVE PCM16 buffer (skipping metadata chunks) into mono `Vec<i16>`.
pub fn parse_wav_pcm16(bytes: &[u8]) -> Result<SpeechAudio> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(BuddyError::Ai("invalid WAV header (expected RIFF/WAVE)".into()));
    }

    let mut pos = 12usize;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let end = pos
            .checked_add(chunk_len)
            .ok_or_else(|| BuddyError::Ai("WAV chunk length overflow".into()))?;
        if end > bytes.len() {
            return Err(BuddyError::Ai("truncated WAV chunk".into()));
        }

        match id {
            b"fmt " => {
                if chunk_len < 16 {
                    return Err(BuddyError::Ai("WAV fmt chunk too short".into()));
                }
                let fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
                if fmt != 1 {
                    return Err(BuddyError::Ai(format!(
                        "unsupported WAV audio format {fmt} (expected PCM=1)"
                    )));
                }
                channels = Some(u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]));
                sample_rate = Some(u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()));
                bits_per_sample = Some(u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]));
            }
            b"data" => {
                data_slice = Some(&bytes[pos..end]);
            }
            _ => {}
        }

        // RIFF chunks are word-aligned (even offset).
        pos = end + (chunk_len & 1);
    }

    let ch = channels.ok_or_else(|| BuddyError::Ai("WAV missing fmt chunk".into()))?;
    let rate = sample_rate.ok_or_else(|| BuddyError::Ai("WAV missing sample rate".into()))?;
    let bps = bits_per_sample.ok_or_else(|| BuddyError::Ai("WAV missing bits per sample".into()))?;
    let raw = data_slice.ok_or_else(|| BuddyError::Ai("WAV missing data chunk".into()))?;

    if ch == 0 {
        return Err(BuddyError::Ai("WAV channel count is 0".into()));
    }
    if rate == 0 {
        return Err(BuddyError::Ai("WAV sample rate is 0".into()));
    }
    if bps != 16 {
        return Err(BuddyError::Ai(format!(
            "unsupported WAV bit depth {bps} (expected 16)"
        )));
    }

    let interleaved = decode_pcm16_le(raw)?;
    let pcm16 = if ch == 1 {
        interleaved
    } else {
        if interleaved.len() % ch as usize != 0 {
            return Err(BuddyError::Ai("WAV frame alignment mismatch".into()));
        }
        interleaved
            .chunks_exact(ch as usize)
            .map(|frame| {
                let sum: i32 = frame.iter().map(|&s| s as i32).sum();
                (sum / ch as i32) as i16
            })
            .collect()
    };

    Ok(SpeechAudio {
        pcm16,
        sample_rate: rate,
        channels: 1,
    })
}

pub(crate) fn decode_pcm16_le(bytes: &[u8]) -> Result<Vec<i16>> {
    if !bytes.len().is_multiple_of(2) {
        return Err(BuddyError::Ai(format!(
            "PCM16 byte length must be even (got {})",
            bytes.len()
        )));
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

pub(crate) fn parse_rate_param(mime: &str) -> Option<u32> {
    mime.split(';').find_map(|part| {
        let (k, v) = part.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("rate") {
            v.trim().parse::<u32>().ok().filter(|&r| r > 0)
        } else {
            None
        }
    })
}

