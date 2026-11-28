//! Offline benchmark of the transcription pipeline (no UI, no microphone).
//!
//! cargo run --release --features bench --bin pippo-bench -- speech.wav [model.bin] [lang]
//!
//! Reads a 16-bit PCM WAV, runs resample → VAD trim → local Whisper and prints
//! the text and the timings that matter for "stop → paste" latency.

use std::{path::PathBuf, time::Instant};

use pippo_lib::{
    audio::dsp::{self, Trimmed},
    transcribe::{local::LocalWhisper, TranscribeOptions},
};

fn read_wav(path: &str) -> anyhow::Result<(Vec<f32>, u32)> {
    let bytes = std::fs::read(path)?;
    anyhow::ensure!(&bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE", "not a WAV file");
    let (mut pos, mut rate, mut channels, mut bits) = (12usize, 0u32, 1usize, 16u16);
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into()?) as usize;
        let body = &bytes[pos + 8..(pos + 8 + len).min(bytes.len())];
        if id == b"fmt " {
            channels = u16::from_le_bytes(body[2..4].try_into()?) as usize;
            rate = u32::from_le_bytes(body[4..8].try_into()?);
            bits = u16::from_le_bytes(body[14..16].try_into()?);
        } else if id == b"data" {
            anyhow::ensure!(bits == 16, "only 16-bit PCM supported");
            let samples: Vec<f32> = body
                .chunks_exact(2 * channels)
                .map(|f| {
                    f.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0).sum::<f32>()
                        / channels as f32
                })
                .collect();
            return Ok((samples, rate));
        }
        pos += 8 + len + (len & 1);
    }
    anyhow::bail!("no data chunk")
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            std::env::var("PIPPO_LOG").unwrap_or_else(|_| "pippo_lib=info".into()),
        ))
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().collect();
    let wav = args.get(1).ok_or_else(|| anyhow::anyhow!("usage: pippo-bench <wav> [model] [lang]"))?;
    let model = args.get(2).map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var("HOME").unwrap_or_default();
        PathBuf::from(home).join("Library/Application Support/app.pippo.voice/models/ggml-large-v3-turbo-q5_0.bin")
    });
    let lang = args.get(3).cloned();

    let (raw, rate) = read_wav(wav)?;

    // API mode: PIPPO_API=<base url> [PIPPO_API_KEY=...]
    if let Ok(base) = std::env::var("PIPPO_API") {
        use pippo_lib::transcribe::{openai::OpenAiTranscriber, Transcriber};
        let t = OpenAiTranscriber { base_url: base, model: "whisper-1".into(), api_key: std::env::var("PIPPO_API_KEY").ok() };
        let audio = dsp::resample_to_16k(&raw, rate)?;
        let opts = TranscribeOptions { language: Some("ru".into()), prompt: Some("Pippo".into()) };
        match t.transcribe(&audio, &opts) {
            Ok(text) => println!("api → {text:?}"),
            Err(e) => println!("api error → {e}"),
        }
        return Ok(());
    }
    println!("input: {:.2}s @ {rate} Hz", raw.len() as f32 / rate as f32);

    let whisper = LocalWhisper::default();
    let t = Instant::now();
    whisper.ensure_loaded(&model)?;
    println!("model load: {:?}", t.elapsed());

    let mut lang = lang;
    if lang.is_none() {
        let audio = dsp::resample_to_16k(&raw, rate)?;
        for _ in 0..2 {
            let t = Instant::now();
            let l = whisper.detect_language(&model, &audio)?;
            println!("language probe (runs during recording): {l:?} in {:?}", t.elapsed());
            lang = l.map(|(l, _)| l.to_string());
        }
    }
    let opts = TranscribeOptions { language: lang, prompt: None };
    for run in 1..=3 {
        let t0 = Instant::now();
        let audio = dsp::resample_to_16k(&raw, rate)?;
        let t_rs = t0.elapsed();
        let speech = match dsp::trim_silence(&audio) {
            Trimmed::Speech(s) => s,
            other => anyhow::bail!("VAD rejected input: {other:?}"),
        };
        let t_vad = t0.elapsed();
        let text = whisper.transcribe_with(&model, &speech, &opts)?;
        println!(
            "run {run}: resample {:?}, vad {:?}, total stop→text {:?} ({:.2}s speech)\n  → {text}",
            t_rs,
            t_vad - t_rs,
            t0.elapsed(),
            speech.len() as f32 / 16_000.0
        );
    }
    if std::env::var_os("PIPPO_PROFILE").is_none() {
        // In the app the probe usually follows an earlier dictation (window ≥ 1024).
        let audio = dsp::resample_to_16k(&raw, rate)?;
        let t = Instant::now();
        let l = whisper.detect_language(&model, &audio)?;
        println!("language probe after a dictation: {l:?} in {:?}", t.elapsed());
    }
    if std::env::var_os("PIPPO_PROFILE").is_some() {
        profile(&model, &raw, rate)?;
    }
    Ok(())
}

/// Times mel / encoder separately to see where the latency goes.
fn profile(model: &std::path::Path, raw: &[f32], rate: u32) -> anyhow::Result<()> {
    use whisper_rs::{WhisperContext, WhisperContextParameters};
    let audio = dsp::resample_to_16k(raw, rate)?;
    for flash in [true, false] {
        let mut p = WhisperContextParameters::default();
        p.use_gpu(true).flash_attn(flash);
        let ctx = WhisperContext::new_with_params(model.to_str().unwrap_or_default(), p)?;
        let mut st = ctx.create_state()?;
        for i in 0..3 {
            let t = Instant::now();
            st.pcm_to_mel(&audio, 4)?;
            let mel = t.elapsed();
            let t = Instant::now();
            st.encode(0, 4)?;
            println!("flash={flash} #{i}: mel {:?}, encode {:?}", mel, t.elapsed());
        }
    }
    Ok(())
}
