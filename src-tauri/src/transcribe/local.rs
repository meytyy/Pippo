//! Local Whisper (whisper.cpp via whisper-rs). Metal on macOS, CPU (or CUDA/Vulkan
//! via cargo features) on Windows.
//!
//! The model is loaded lazily on first use (and pre-warmed when a recording starts,
//! so loading overlaps with speaking) and dropped after N idle minutes.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};

use anyhow::anyhow;
use parking_lot::Mutex;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState};

use super::{filter, TranscribeOptions, Transcriber};
use crate::audio::dsp::WHISPER_RATE;

/// Audio used for the probe: the first 5 s.
pub const PROBE_SAMPLES: usize = WHISPER_RATE as usize * 5;

struct Loaded {
    path: PathBuf,
    state: WhisperState,
    // Keep the context alive for as long as the state exists.
    _ctx: WhisperContext,
}

#[derive(Default)]
pub struct LocalWhisper {
    loaded: Mutex<Option<Loaded>>,
    /// Bumped on every use; the idle-unload timer only fires if it is unchanged.
    generation: AtomicU64,
}

impl LocalWhisper {
    pub fn touch(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.try_lock().map(|g| g.is_some()).unwrap_or(true)
    }

    pub fn unload(&self) {
        if let Some(mut guard) = self.loaded.try_lock() {
            if guard.take().is_some() {
                tracing::info!("local model unloaded");
            }
        }
    }

    /// Loads `path` (if a different/no model is loaded). Blocks; call off the UI thread.
    pub fn ensure_loaded(&self, path: &Path) -> anyhow::Result<()> {
        let mut guard = self.loaded.lock();
        Self::load_locked(&mut guard, path)
    }

    fn load_locked(slot: &mut Option<Loaded>, path: &Path) -> anyhow::Result<()> {
        if slot.as_ref().is_some_and(|l| l.path == path) {
            return Ok(());
        }
        *slot = None; // free the previous model first
        let started = Instant::now();
        let path_str = path.to_str().ok_or_else(|| anyhow!("bad model path"))?;
        let mut params = WhisperContextParameters::default();
        // PIPPO_FORCE_CPU=1: diagnostics / benchmarking of the CPU path.
        params
            .use_gpu(std::env::var_os("PIPPO_FORCE_CPU").is_none())
            .flash_attn(std::env::var_os("PIPPO_NO_FLASH").is_none());
        let ctx = WhisperContext::new_with_params(path_str, params)
            .map_err(|e| anyhow!("не удалось загрузить модель: {e}"))?;
        let state = ctx.create_state().map_err(|e| anyhow!("whisper state: {e}"))?;
        tracing::info!(
            "loaded {} in {:?}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
            started.elapsed()
        );
        *slot = Some(Loaded {
            path: path.to_path_buf(),
            state,
            _ctx: ctx,
        });
        Ok(())
    }

    /// Language identification on the first seconds of speech.
    ///
    /// whisper.cpp's built-in auto-detect would run before the real pass and double
    /// the latency after the user stops. Pippo instead probes the language *while the
    /// user is still speaking* and then transcribes with an explicit language.
    ///
    /// The detector encodes with the window of the state's previous `full()` call:
    /// the full 30 s right after loading, otherwise the last transcription's window
    /// (≥ [`MIN_WINDOW`]). Very small windows (≈6 s) made it call Russian English.
    ///
    /// Returns the language and the detector's confidence in it.
    pub fn detect_language(&self, path: &Path, audio: &[f32]) -> anyhow::Result<Option<(&'static str, f32)>> {
        let mut guard = self.loaded.lock();
        Self::load_locked(&mut guard, path)?;
        let loaded = guard.as_mut().ok_or_else(|| anyhow!("model not loaded"))?;
        let started = Instant::now();
        let clip = &audio[..audio.len().min(PROBE_SAMPLES)];

        let threads = Self::threads();
        loaded.state.pcm_to_mel(clip, threads).map_err(|e| anyhow!("probe mel: {e}"))?;
        let (top, probs) = loaded
            .state
            .lang_detect(0, threads)
            .map_err(|e| anyhow!("detect: {e}"))?;
        let lang = pick_language(top, &probs);
        tracing::info!("language probe: {lang:?} in {:?}", started.elapsed());
        let lang = lang.map(|l| {
            let p = whisper_rs::get_lang_id(l).and_then(|id| probs.get(id as usize).copied()).unwrap_or(0.0);
            (l, p)
        });
        Ok(lang)
    }

    /// Threads given to whisper.cpp.
    pub fn threads() -> usize {
        if let Some(n) = std::env::var("PIPPO_THREADS").ok().and_then(|v| v.parse::<usize>().ok()) {
            return n.max(1);
        }
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8)
    }

    fn base_params<'a, 'b>() -> FullParams<'a, 'b> {
        let threads = Self::threads() as i32;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(threads);
        params.set_translate(false);
        params.set_no_context(true);
        params.set_no_timestamps(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params
    }

    /// Transcribes with the model at `path` (loading it if needed).
    ///
    /// Fast path: the encoder window is sized to the clip (see [`encoder_window`]),
    /// which roughly halves latency for typical dictation. If the result looks like a
    /// window artefact (repeated tail, implausible length) it is redone with the full
    /// 30 s window, so speed never costs accuracy.
    pub fn transcribe_with(&self, path: &Path, audio: &[f32], opts: &TranscribeOptions) -> anyhow::Result<String> {
        let mut guard = self.loaded.lock();
        Self::load_locked(&mut guard, path)?;
        let loaded = guard.as_mut().ok_or_else(|| anyhow!("model not loaded"))?;

        // whisper.cpp wants at least ~1 s of input; pad short clips with silence.
        let min = WHISPER_RATE as usize + WHISPER_RATE as usize / 10;
        let padded;
        let audio = if audio.len() < min {
            let mut v = audio.to_vec();
            v.resize(min, 0.0);
            padded = v;
            &padded[..]
        } else {
            audio
        };
        let secs = audio.len() as f32 / WHISPER_RATE as f32;

        let started = Instant::now();
        let window = encoder_window(audio.len());
        let mut text = Self::decode(&mut loaded.state, audio, opts, window)?;
        if window != FULL_WINDOW && filter::looks_degenerate(&text, secs) {
            // Never log the dictated text itself (privacy): only its size.
            tracing::info!(
                "window {window} looked degenerate ({} chars), retrying with the full window",
                text.chars().count()
            );
            text = Self::decode(&mut loaded.state, audio, opts, FULL_WINDOW)?;
        }
        tracing::info!("local inference: {secs:.2}s audio, window {window}, {:?}", started.elapsed());
        Ok(text)
    }

    fn decode(state: &mut WhisperState, audio: &[f32], opts: &TranscribeOptions, window: i32) -> anyhow::Result<String> {
        let mut params = Self::base_params();
        params.set_language(Some(opts.language.as_deref().unwrap_or("auto")));
        // Always explicit: the state remembers the last value.
        params.set_audio_ctx(window);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_temperature(0.0);
        // No sampling fallback: on short or unusual phrases it re-decodes up to 5×
        // with random sampling (slow, and the output is often garbage). Window
        // artefacts are handled by the full-window retry in `transcribe_with`.
        params.set_temperature_inc(0.0);
        // Nobody says more than ~10 tokens a second; a cap stops a looping decoder
        // early instead of letting it run to the 224-token limit.
        let secs = audio.len() as f32 / WHISPER_RATE as f32;
        params.set_max_tokens((secs * 10.0) as i32 + 24);
        params.set_no_speech_thold(0.6);
        if let Some(p) = opts.prompt.as_deref() {
            params.set_initial_prompt(p);
        }
        state.full(params, audio).map_err(|e| anyhow!("ошибка распознавания: {e}"))?;

        let mut segments = Vec::new();
        for seg in state.as_iter() {
            let nsp = seg.no_speech_probability();
            let text = seg.to_str_lossy().map(|c| c.into_owned()).unwrap_or_default();
            if nsp > 0.9 {
                tracing::debug!("dropping no-speech segment ({nsp:.2}, {} chars)", text.chars().count());
                continue;
            }
            segments.push(text);
        }
        Ok(filter::clean_segments(&segments))
    }
}

/// Full 30 s encoder window (1500 frames).
const FULL_WINDOW: i32 = 1500;

/// Encoder frames for a clip of `samples` (50 frames per second of audio):
/// 1.5× the clip + 3 s headroom, multiple of 64, at least [`MIN_WINDOW`]. Long clips get the full window.
/// `PIPPO_FULL_AUDIO_CTX=1` disables the optimisation.
/// Smaller windows are faster but large-v3 gets unstable on short phrases: it
/// loops ("Раз, два. Раз, два. …") or drops words. 1024 (≈20 s) was stable on every
/// test clip and still costs only ~0.35 s of the full window's ~1.3 s on an M2.
const MIN_WINDOW: i32 = 1024;

pub fn encoder_window(samples: usize) -> i32 {
    if std::env::var_os("PIPPO_FULL_AUDIO_CTX").is_some() {
        return FULL_WINDOW;
    }
    let frames = samples as f32 / (WHISPER_RATE as f32 / 50.0);
    let w = ((frames * 1.5 + 150.0).ceil() as i32 + 63) / 64 * 64;
    if w >= FULL_WINDOW {
        FULL_WINDOW
    } else {
        w.max(MIN_WINDOW)
    }
}

/// [`Transcriber`] bound to a specific model file.
pub struct LocalTranscriber {
    pub whisper: Arc<LocalWhisper>,
    pub model_path: PathBuf,
}

impl Transcriber for LocalTranscriber {
    fn name(&self) -> &'static str {
        "local"
    }

    fn transcribe(&self, audio: &[f32], opts: &TranscribeOptions) -> anyhow::Result<String> {
        if !self.model_path.exists() {
            return Err(anyhow!("модель не скачана — откройте настройки"));
        }
        self.whisper.transcribe_with(&self.model_path, audio, opts)
    }
}

/// Pippo is tuned for Russian/English dictation. On short clips Whisper's detector
/// is shaky (Russian "раз, два, три" is often called English or Ukrainian), so a
/// language outside ru/en wins only when the detector is really sure.
fn pick_language(top: i32, probs: &[f32]) -> Option<&'static str> {
    const CONFIDENT: f32 = 0.7;
    let p = |code: &str| {
        whisper_rs::get_lang_id(code)
            .and_then(|id| probs.get(id as usize).copied())
            .unwrap_or(0.0)
    };
    let top_code = whisper_rs::get_lang_str(top);
    let top_p = probs.get(top as usize).copied().unwrap_or(0.0);
    let (ru, en) = (p("ru"), p("en"));
    let chosen = match top_code {
        Some(c) if c != "ru" && c != "en" && top_p >= CONFIDENT => Some(c),
        _ if ru + en > 0.0 => Some(if ru >= en { "ru" } else { "en" }),
        other => other,
    };
    tracing::info!("language probs: top {top_code:?}={top_p:.2}, ru={ru:.2}, en={en:.2} → {chosen:?}");
    chosen
}
