//! Offline benchmark of the transcription pipeline (no UI, no microphone).
//!
//!   cargo run --release --features bench --bin bench -- <wav | dir of wavs> <model.bin> [lang]
//!
//! For every 16-bit PCM WAV: resample → VAD trim → local Whisper (the same code
//! path as the app after the user stops recording). Prints model load time,
//! stop→text latency, real-time factor, peak memory, backend, threads and the
//! CPU features ggml was built with. If `<name>.txt` sits next to a WAV it is
//! used as the reference text and WER/CER are reported.
//!
//! Language: the `lang` argument, else the file-name prefix (`ru_…`, `en_…`),
//! else whisper's language probe (as in the app).
//!
//! `BENCH_RUNS` (default 3) sets the runs per file; `BENCH_SUMMARY=<file>` appends
//! a markdown report (CI points it at `$GITHUB_STEP_SUMMARY`).

use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use pippo_lib::{
    audio::dsp::{self, Trimmed},
    diag::{self, SystemReport},
    transcribe::{local::LocalWhisper, worker::WhisperWorker, TranscribeOptions},
};

/// In-process whisper, or the worker process the app uses (BENCH_WORKER=1).
enum Engine {
    Local(LocalWhisper),
    Worker(WhisperWorker),
}

impl Engine {
    fn ensure_loaded(&self, m: &Path) -> anyhow::Result<()> {
        match self {
            Engine::Local(w) => w.ensure_loaded(m),
            Engine::Worker(w) => w.ensure_loaded(m),
        }
    }
    fn detect_language(&self, m: &Path, a: &[f32]) -> anyhow::Result<Option<(&'static str, f32)>> {
        match self {
            Engine::Local(w) => w.detect_language(m, a),
            Engine::Worker(w) => w.detect_language(m, a),
        }
    }
    fn transcribe_with(&self, m: &Path, a: &[f32], o: &TranscribeOptions) -> anyhow::Result<String> {
        match self {
            Engine::Local(w) => w.transcribe_with(m, a, o),
            Engine::Worker(w) => w.transcribe_with(m, a, o),
        }
    }
    fn unload(&self) {
        match self {
            Engine::Local(w) => w.unload(),
            Engine::Worker(w) => w.unload(),
        }
    }
}

fn engine() -> Engine {
    if std::env::var_os("BENCH_WORKER").is_some() {
        let w = WhisperWorker::default();
        w.set_use_gpu(std::env::var_os("PIPPO_FORCE_CPU").is_none());
        Engine::Worker(w)
    } else {
        Engine::Local(LocalWhisper::default())
    }
}

fn read_wav(path: &Path) -> anyhow::Result<(Vec<f32>, u32)> {
    let bytes = std::fs::read(path)?;
    anyhow::ensure!(bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE", "not a WAV file");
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

/// Lowercase words without punctuation; `ё` folded into `е`.
fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn edit_distance<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(x != y)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// (WER, CER) of `hyp` against `reference`.
fn error_rates(reference: &str, hyp: &str) -> (f32, f32) {
    let (r, h) = (words(reference), words(hyp));
    let wer = edit_distance(&r, &h) as f32 / r.len().max(1) as f32;
    let (rc, hc): (Vec<char>, Vec<char>) = (r.join(" ").chars().collect(), h.join(" ").chars().collect());
    let cer = edit_distance(&rc, &hc) as f32 / rc.len().max(1) as f32;
    (wer, cer)
}

struct Row {
    file: String,
    secs: f32,
    lang: String,
    first: Duration,
    median: Duration,
    wer: Option<(f32, f32)>,
    text: String,
}

fn ms(d: Duration) -> String {
    format!("{:.0} ms", d.as_secs_f64() * 1000.0)
}

#[cfg(all(windows, feature = "vulkan"))]
#[path = "../delayload.rs"]
mod delayload;

fn main() -> anyhow::Result<()> {
    // BENCH_WORKER=1 runs the model in a worker process, like the app.
    pippo_lib::transcribe::worker::run_if_worker();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            std::env::var("PIPPO_LOG").unwrap_or_else(|_| "warn".into()),
        ))
        .with_writer(std::io::stderr)
        .init();
    whisper_rs::install_logging_hooks();

    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: bench <wav | dir> <model.bin> [lang]";
    let input = PathBuf::from(args.get(1).ok_or_else(|| anyhow::anyhow!(usage))?);
    let model = PathBuf::from(args.get(2).ok_or_else(|| anyhow::anyhow!(usage))?);
    let lang_arg = args.get(3).cloned();
    let runs: usize = std::env::var("BENCH_RUNS").ok().and_then(|v| v.parse().ok()).unwrap_or(3).max(1);

    let mut wavs: Vec<PathBuf> = if input.is_dir() {
        std::fs::read_dir(&input)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")))
            .collect()
    } else {
        vec![input.clone()]
    };
    wavs.sort();
    anyhow::ensure!(!wavs.is_empty(), "no WAV files in {}", input.display());

    let model_name = model.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
    let report = SystemReport::collect(LocalWhisper::threads(), std::env::var_os("PIPPO_FORCE_CPU").is_none());
    let variant = format!(
        "openmp {} · flash_attn {} · {}",
        if cfg!(feature = "openmp") { "on" } else { "off" },
        if std::env::var_os("PIPPO_NO_FLASH").is_some() || report.backend.starts_with("CPU") { "off" } else { "on" },
        std::env::var("BENCH_VARIANT").unwrap_or_else(|_| "local build".into())
    );
    println!("variant:  {variant}");
    println!("model:    {model_name}");
    println!("backend:  {}", report.backend);
    println!("devices:  {}", report.devices.join("; "));
    println!(
        "threads:  {} (physical cores {}, logical {})",
        report.threads, report.physical_cores, report.logical_cores
    );
    println!("ggml cpu: {}", report.ggml_cpu_features.join(" "));
    if !report.cpu_supports.is_empty() {
        println!("cpu has:  {}", report.cpu_supports.join(" "));
    }
    let missing = report.missing_simd();
    if !missing.is_empty() {
        println!("WARNING:  ggml built without {missing:?} that this CPU supports");
    }
    println!("whisper:  {}", report.whisper_system_info.trim());

    if std::env::var_os("BENCH_UNLOAD").is_some() {
        // Does memory go back to the OS after a model is dropped?
        let show = |what: &str| println!("{what:<28} {:>6.0} MB", diag::mb(diag::memory().current));
        show("start");
        let w = engine();
        for i in 1..=3 {
            w.ensure_loaded(&model)?;
            show(&format!("loaded #{i}"));
            let (raw, rate) = read_wav(&wavs[0])?;
            let audio = dsp::resample_to_16k(&raw, rate)?;
            let _ = w.transcribe_with(&model, &audio, &TranscribeOptions { language: Some("en".into()), prompt: None })?;
            show(&format!("after transcribe #{i}"));
            w.unload();
            std::thread::sleep(Duration::from_millis(500));
            show(&format!("unloaded #{i}"));
        }
        return Ok(());
    }
    let mem_before = diag::memory().current;
    let whisper = engine();
    let t = Instant::now();
    whisper.ensure_loaded(&model)?;
    let load = t.elapsed();
    let mem_loaded = diag::memory().current;
    println!(
        "load:     {} (memory {:.0} → {:.0} MB)\n",
        ms(load),
        diag::mb(mem_before),
        diag::mb(mem_loaded)
    );

    let mut rows = Vec::new();
    for wav in &wavs {
        let (raw, rate) = read_wav(wav)?;
        let file = wav.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        let secs = raw.len() as f32 / rate as f32;
        let mut lang = lang_arg.clone().or_else(|| {
            let prefix = file.split(['_', '-', '.']).next().unwrap_or("");
            (prefix.len() == 2 && prefix.chars().all(|c| c.is_ascii_lowercase())).then(|| prefix.to_string())
        });
        if lang.is_none() {
            let audio = dsp::resample_to_16k(&raw, rate)?;
            lang = whisper.detect_language(&model, &audio)?.map(|(l, _)| l.to_string());
        }
        let opts = TranscribeOptions {
            language: lang.clone(),
            prompt: None,
        };
        let mut times = Vec::new();
        let mut text = String::new();
        for _ in 0..runs {
            // Same steps as controller::process after the user stops recording.
            let t0 = Instant::now();
            let audio = dsp::resample_to_16k(&raw, rate)?;
            let speech = match dsp::trim_silence(&audio) {
                Trimmed::Speech(s) => s,
                other => anyhow::bail!("{file}: VAD rejected input: {other:?}"),
            };
            text = whisper.transcribe_with(&model, &speech, &opts)?;
            times.push(t0.elapsed());
        }
        let first = times[0];
        times.sort();
        let median = times[times.len() / 2];
        let reference = std::fs::read_to_string(wav.with_extension("txt")).ok();
        let wer = reference.as_deref().map(|r| error_rates(r, &text));
        println!(
            "{file}: {secs:.1}s [{}] first {} · median {} · RTF {:.3}{}",
            lang.as_deref().unwrap_or("?"),
            ms(first),
            ms(median),
            median.as_secs_f32() / secs,
            wer.map(|(w, c)| format!(" · WER {:.1}% CER {:.1}%", w * 100.0, c * 100.0)).unwrap_or_default()
        );
        println!("  → {text}");
        if std::env::var_os("BENCH_PROBE").is_some() {
            // The app's language probe reuses the encoder window of the previous
            // transcription (this file's). Check it still identifies every clip.
            let window = pippo_lib::transcribe::local::encoder_window(raw.len() * 16_000 / rate as usize);
            let mut ok = 0;
            let mut worst = 1.0f32;
            for other in &wavs {
                let (r2, rate2) = read_wav(other)?;
                let a2 = dsp::resample_to_16k(&r2, rate2)?;
                let Trimmed::Speech(sp) = dsp::trim_silence(&a2) else { continue };
                let expect = other.file_name().and_then(|n| n.to_str()).unwrap_or("").get(..2).unwrap_or("").to_string();
                let got = whisper.detect_language(&model, &sp)?;
                if got.map(|(l, _)| l) == Some(expect.as_str()) {
                    ok += 1;
                }
                worst = worst.min(got.map(|(_, p)| p).unwrap_or(0.0));
            }
            println!("  probe after window ≈{window}: {ok}/{} correct, lowest p {worst:.2}", wavs.len());
        }
        rows.push(Row {
            file,
            secs,
            lang: lang.unwrap_or_else(|| "?".into()),
            first,
            median,
            wer,
            text,
        });
    }
    let mem = diag::memory();
    println!("\npeak memory: {:.0} MB (now {:.0} MB)", diag::mb(mem.peak), diag::mb(mem.current));

    if let Ok(path) = std::env::var("BENCH_SUMMARY") {
        let os = if cfg!(windows) {
            "Windows"
        } else if cfg!(target_os = "macos") {
            "macOS"
        } else {
            std::env::consts::OS
        };
        let mut md = String::new();
        md.push_str(&format!(
            "### {os} · `{model_name}` · {} · {variant}\n\n",
            report.backend
        ));
        md.push_str(&format!(
            "threads {} (physical {}, logical {}) · ggml CPU: {} · load {} · peak memory {:.0} MB{}\n\n",
            report.threads,
            report.physical_cores,
            report.logical_cores,
            report.ggml_cpu_features.join(" "),
            ms(load),
            diag::mb(mem.peak),
            if missing.is_empty() {
                String::new()
            } else {
                format!(" · **missing SIMD: {}**", missing.join(" "))
            }
        ));
        md.push_str("| file | audio | lang | first run | median | RTF | WER | CER |\n|---|---|---|---|---|---|---|---|\n");
        for r in &rows {
            let (w, c) = r
                .wer
                .map(|(w, c)| (format!("{:.1}%", w * 100.0), format!("{:.1}%", c * 100.0)))
                .unwrap_or_default();
            md.push_str(&format!(
                "| {} | {:.0} s | {} | {} | {} | {:.3} | {w} | {c} |\n",
                r.file,
                r.secs,
                r.lang,
                ms(r.first),
                ms(r.median),
                r.median.as_secs_f32() / r.secs
            ));
        }
        md.push_str("\n<details><summary>texts</summary>\n\n");
        for r in &rows {
            md.push_str(&format!("- `{}`: {}\n", r.file, r.text));
        }
        md.push_str("\n</details>\n\n");
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(md.as_bytes())?;
    }
    Ok(())
}
