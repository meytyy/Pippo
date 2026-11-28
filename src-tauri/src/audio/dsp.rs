//! Offline DSP for a finished recording: resample to 16 kHz, energy VAD trim,
//! gain normalisation.

use anyhow::anyhow;
use rubato::{
    audioadapter_buffers::direct::InterleavedSlice, Fft, FixedSync, Resampler,
};

pub const WHISPER_RATE: u32 = 16_000;
/// Recordings (after trimming) shorter than this are ignored.
pub const MIN_SPEECH_SECONDS: f32 = 0.3;

const FRAME: usize = 480; // 30 ms @ 16 kHz
const PAD_BEFORE: usize = 8; // 240 ms
const PAD_AFTER: usize = 10; // 300 ms
/// Absolute floor for "speech": ≈ -50 dBFS.
const MIN_SPEECH_RMS: f32 = 0.0032;
/// Need at least this many loud frames (≈150 ms) to count as speech.
const MIN_VOICED_FRAMES: usize = 5;

/// High quality FFT resampling of a whole mono clip to 16 kHz.
pub fn resample_to_16k(samples: &[f32], rate: u32) -> anyhow::Result<Vec<f32>> {
    if rate == WHISPER_RATE || samples.is_empty() {
        return Ok(samples.to_vec());
    }
    let mut resampler = Fft::<f32>::new(rate as usize, WHISPER_RATE as usize, 1024, 1, FixedSync::Input)
        .map_err(|e| anyhow!("resampler init: {e}"))?;
    let input = InterleavedSlice::new(samples, 1, samples.len())
        .map_err(|e| anyhow!("resampler input: {e}"))?;
    let out = resampler
        .process_all(&input, samples.len(), None)
        .map_err(|e| anyhow!("resample: {e}"))?;
    Ok(out.take_data())
}

#[derive(Debug, PartialEq)]
pub enum Trimmed {
    Speech(Vec<f32>),
    TooShort,
    Silence,
    /// The device delivered digital zeros — almost always a privacy block.
    DeadMic,
}

fn frame_rms(f: &[f32]) -> f32 {
    if f.is_empty() {
        return 0.0;
    }
    (f.iter().map(|s| s * s).sum::<f32>() / f.len() as f32).sqrt()
}

/// Simple energy VAD: estimates the noise floor, keeps the span from the first to
/// the last voiced frame (+ padding) and normalises the gain.
pub fn trim_silence(audio: &[f32]) -> Trimmed {
    let min_len = (MIN_SPEECH_SECONDS * WHISPER_RATE as f32) as usize;
    if audio.len() < min_len {
        return Trimmed::TooShort;
    }
    if audio.iter().all(|s| *s == 0.0) {
        return Trimmed::DeadMic;
    }
    let rms: Vec<f32> = audio.chunks(FRAME).map(frame_rms).collect();
    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let noise_floor = sorted[sorted.len() / 10];
    // ~+9 dB above the floor, but never below the absolute minimum.
    let threshold = (noise_floor * 2.8).max(MIN_SPEECH_RMS);

    let voiced: Vec<usize> = rms
        .iter()
        .enumerate()
        .filter(|(_, r)| **r > threshold)
        .map(|(i, _)| i)
        .collect();
    if voiced.len() < MIN_VOICED_FRAMES {
        return Trimmed::Silence;
    }
    let first = voiced[0].saturating_sub(PAD_BEFORE);
    let last = (voiced[voiced.len() - 1] + PAD_AFTER).min(rms.len() - 1);
    let start = first * FRAME;
    let end = ((last + 1) * FRAME).min(audio.len());
    let mut out = audio[start..end].to_vec();
    if out.len() < min_len {
        return Trimmed::TooShort;
    }
    normalize(&mut out);
    Trimmed::Speech(out)
}

/// Brings quiet recordings up to a healthy peak (max ×8 gain), never attenuates.
fn normalize(audio: &mut [f32]) {
    let peak = audio.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak <= 1e-6 {
        return;
    }
    let gain = (0.7 / peak).clamp(1.0, 8.0);
    if gain > 1.01 {
        for s in audio.iter_mut() {
            *s *= gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(secs: f32, amp: f32) -> Vec<f32> {
        let n = (secs * WHISPER_RATE as f32) as usize;
        (0..n)
            .map(|i| amp * (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / WHISPER_RATE as f32).sin())
            .collect()
    }

    #[test]
    fn rejects_short_and_silent() {
        assert_eq!(trim_silence(&tone(0.2, 0.3)), Trimmed::TooShort);
        assert_eq!(trim_silence(&vec![0.0; 32_000]), Trimmed::DeadMic);
        let hiss: Vec<f32> = (0..32_000).map(|i| ((i * 7919 % 101) as f32 / 101.0 - 0.5) * 0.002).collect();
        assert_eq!(trim_silence(&hiss), Trimmed::Silence);
    }

    #[test]
    fn trims_edges() {
        let mut a = vec![0.0005; 16_000];
        a.extend(tone(1.0, 0.2));
        a.extend(vec![0.0005; 32_000]);
        match trim_silence(&a) {
            Trimmed::Speech(s) => {
                let secs = s.len() as f32 / WHISPER_RATE as f32;
                assert!(secs > 1.0 && secs < 1.7, "{secs}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn resamples_48k() {
        let a = vec![0.1f32; 48_000];
        let r = resample_to_16k(&a, 48_000).unwrap();
        assert!((r.len() as i64 - 16_000).abs() < 50, "{}", r.len());
    }
}
