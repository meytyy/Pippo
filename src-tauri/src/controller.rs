//! The recording state machine. All hotkey/tray actions go through one command
//! queue processed by a single thread, so start/stop can never race (e.g. a very
//! short push-to-talk tap). Transcription runs on its own worker thread.
//!
//! Idle → Recording → Processing → Idle

use std::{
    sync::{mpsc, Arc, OnceLock},
    time::{Duration, Instant},
};

use anyhow::anyhow;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    audio::dsp::{self, Trimmed},
    hotkey,
    overlay::{self, Phase as OverlayPhase},
    paste, permissions,
    settings::{self, EngineKind},
    sounds::{self, Cue},
    transcribe::{
        local::LocalTranscriber, openai::OpenAiTranscriber, TranscribeOptions, Transcriber,
    },
    tray, AppState,
};

#[derive(Debug, Clone, Copy)]
pub enum Command {
    Toggle,
    Start,
    Stop,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Idle,
    Recording,
    Processing,
}

static QUEUE: OnceLock<mpsc::Sender<Command>> = OnceLock::new();

pub fn send(cmd: Command) {
    if let Some(tx) = QUEUE.get() {
        let _ = tx.send(cmd);
    }
}

pub fn spawn(app: AppHandle) {
    let (tx, rx) = mpsc::channel::<Command>();
    if QUEUE.set(tx).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("pippo-controller".into())
        .spawn(move || {
            // Blocks on recv while idle: zero CPU.
            while let Ok(cmd) = rx.recv() {
                handle(&app, cmd);
            }
        });
    if let Err(e) = spawned {
        tracing::error!("controller thread: {e}");
    }
}

fn phase(app: &AppHandle) -> Phase {
    *app.state::<AppState>().phase.lock()
}

fn set_phase(app: &AppHandle, p: Phase) {
    *app.state::<AppState>().phase.lock() = p;
    let _ = app.emit("pippo://phase", p);
}

fn handle(app: &AppHandle, cmd: Command) {
    match (cmd, phase(app)) {
        (Command::Toggle | Command::Start, Phase::Idle) => start(app),
        (Command::Toggle | Command::Stop, Phase::Recording) => stop(app),
        (Command::Cancel, Phase::Recording) => cancel(app),
        _ => {}
    }
}

fn start(app: &AppHandle) {
    let state = app.state::<AppState>();
    let s = state.settings.get();

    if permissions::check().microphone == permissions::Status::Denied {
        fail(app, anyhow!("нет доступа к микрофону"), s.sounds);
        return;
    }
    if s.engine == EngineKind::Local && !state.models.is_downloaded(s.model) {
        fail(app, anyhow!("модель не скачана"), s.sounds);
        crate::open_settings(app);
        return;
    }

    *state.focus.lock() = paste::capture_focus();
    set_phase(app, Phase::Recording);
    overlay::show(app, OverlayPhase::Recording);
    if s.sounds {
        sounds::play(app, Cue::Start);
    }

    let level_app = app.clone();
    if let Err(e) = state
        .recorder
        .start(s.microphone.clone(), move |lvl| overlay::send_level(&level_app, lvl))
    {
        set_phase(app, Phase::Idle);
        fail(app, e, s.sounds);
        return;
    }
    tray::set_recording(app, true);
    hotkey::register_cancel(app);

    // Warm the model while the user speaks so the load time is hidden.
    if s.engine == EngineKind::Local {
        let whisper = state.whisper.clone();
        let path = state.models.path(s.model);
        whisper.touch();
        std::thread::spawn(move || {
            if let Err(e) = whisper.ensure_loaded(&path) {
                tracing::warn!("prewarm failed: {e:#}");
            }
        });
        if TranscribeOptions::from_settings(&s).language.is_none() {
            spawn_language_probe(app, state.models.path(s.model));
        }
    }
}

/// Seconds of detected speech at which the language is probed: a quick first
/// guess (so short phrases are covered), then a more reliable one.
const PROBE_STAGES: [f32; 2] = [1.0, 3.5];
/// A first guess at least this sure is final (no second probe holding the model).
const PROBE_SURE: f32 = 0.9;

/// Auto language mode: identify the language from the first seconds *while the
/// user keeps talking*, so the final pass runs once with an explicit language
/// (whisper.cpp's own auto-detect would encode the audio twice).
fn spawn_language_probe(app: &AppHandle, model_path: std::path::PathBuf) {
    let state = app.state::<AppState>();
    let session = state.next_session();
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let mut stage = 0;
        while stage < PROBE_STAGES.len() {
            std::thread::sleep(Duration::from_millis(250));
            if phase(&app) != Phase::Recording || state.session() != session {
                return;
            }
            let Some(snap) = state.recorder.snapshot(5.0) else { return };
            let Ok(audio) = dsp::resample_to_16k(&snap.samples, snap.sample_rate) else { return };
            let Trimmed::Speech(speech) = dsp::trim_silence(&audio) else { continue };
            if (speech.len() as f32) < PROBE_STAGES[stage] * dsp::WHISPER_RATE as f32 {
                continue;
            }
            stage += 1;
            *state.probed_language.lock() = Some((session, None));
            let found = state.whisper.detect_language(&model_path, &speech).unwrap_or_else(|e| {
                tracing::warn!("language probe: {e:#}");
                None
            });
            {
                let mut slot = state.probed_language.lock();
                if slot.as_ref().is_some_and(|(s, _)| *s == session) {
                    *slot = Some((session, Some(found.map(|(l, _)| l))));
                }
            }
            if found.is_some_and(|(_, p)| p >= PROBE_SURE) {
                return;
            }
        }
    });
}

/// Result of this recording's language probe, waiting for it if it is mid-run
/// (starting a second detection would only queue behind it on the model lock).
fn wait_probe(state: &AppState) -> Option<Option<&'static str>> {
    let session = state.session();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match *state.probed_language.lock() {
            Some((s, Some(lang))) if s == session => return Some(lang),
            Some((s, None)) if s == session && Instant::now() < deadline => {}
            _ => return None,
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn stop_capture(app: &AppHandle) -> anyhow::Result<crate::audio::Captured> {
    let state = app.state::<AppState>();
    hotkey::unregister_cancel(app);
    tray::set_recording(app, false);
    state.recorder.stop()
}

fn cancel(app: &AppHandle) {
    let _ = stop_capture(app);
    set_phase(app, Phase::Idle);
    overlay::hide_after(app, Duration::ZERO);
    tracing::info!("recording cancelled");
}

fn stop(app: &AppHandle) {
    let s = app.state::<AppState>().settings.get();
    let sounds_on = s.sounds;
    set_phase(app, Phase::Processing);
    let captured = match stop_capture(app) {
        Ok(c) => c,
        Err(e) => {
            set_phase(app, Phase::Idle);
            fail(app, e, s.sounds);
            return;
        }
    };
    if s.sounds {
        sounds::play(app, Cue::Stop);
    }
    overlay::set_phase(app, OverlayPhase::Transcribing, None);

    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("pippo-transcribe".into())
        .spawn({
            let app = app.clone();
            move || {
                let stopped_at = Instant::now();
                // A panic inside the native bindings must not leave us stuck in Processing.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process(&app, captured, &s)))
                    .unwrap_or_else(|_| Err(anyhow!("внутренняя ошибка распознавания")));
                match result {
                    Ok(Some(text)) => {
                        tracing::info!(
                            "inserted {} chars, {:?} after stop",
                            text.chars().count(),
                            stopped_at.elapsed()
                        );
                        overlay::set_phase(&app, OverlayPhase::Done, None);
                        overlay::hide_after(&app, Duration::from_millis(420));
                        let _ = app.emit("pippo://transcript", text);
                    }
                    Ok(None) => overlay::hide_after(&app, Duration::ZERO),
                    Err(e) => fail(&app, e, s.sounds),
                }
                set_phase(&app, Phase::Idle);
                schedule_unload(&app, s.unload_after_min);
            }
        });
    if let Err(e) = spawned {
        set_phase(&app, Phase::Idle);
        fail(&app, anyhow!("thread: {e}"), sounds_on);
    }
}

/// Resample → VAD → transcribe → insert. `Ok(None)` = nothing to insert.
fn process(
    app: &AppHandle,
    captured: crate::audio::Captured,
    s: &settings::Settings,
) -> anyhow::Result<Option<String>> {
    let state = app.state::<AppState>();
    let audio = dsp::resample_to_16k(&captured.samples, captured.sample_rate)?;
    let speech = match dsp::trim_silence(&audio) {
        Trimmed::Speech(a) => a,
        Trimmed::TooShort => {
            tracing::info!("recording too short, ignored");
            return Ok(None);
        }
        Trimmed::Silence => {
            tracing::info!("only silence, ignored");
            return Ok(None);
        }
        Trimmed::DeadMic => {
            return Err(anyhow!(if cfg!(windows) {
                "микрофон молчит — проверьте доступ в Параметрах"
            } else {
                "микрофон молчит — проверьте доступ"
            }))
        }
    };

    let transcriber: Box<dyn Transcriber> = match s.engine {
        EngineKind::Local => Box::new(LocalTranscriber {
            whisper: state.whisper.clone(),
            model_path: state.models.path(s.model),
        }),
        EngineKind::Api => Box::new(OpenAiTranscriber {
            base_url: s.api_base_url.clone(),
            model: s.api_model.clone(),
            api_key: state.api_key(),
        }),
    };
    let mut opts = TranscribeOptions::from_settings(s);
    if s.engine == EngineKind::Local && opts.language.is_none() {
        opts.language = match wait_probe(&state) {
            Some(Some(lang)) => Some(lang.to_string()),
            // Short phrase (or a failed probe): identify it now (≈0.3 s).
            _ => state
                .whisper
                .detect_language(&state.models.path(s.model), &speech)
                .unwrap_or_else(|e| {
                    tracing::warn!("language detect: {e:#}");
                    None
                })
                .map(|(l, _)| l.to_string()),
        };
    }
    let t0 = Instant::now();
    let text = transcriber.transcribe(&speech, &opts)?;
    tracing::info!(
        "{}: {:.1}s of speech → {} chars in {:?}",
        transcriber.name(),
        speech.len() as f32 / dsp::WHISPER_RATE as f32,
        text.chars().count(),
        t0.elapsed()
    );
    if text.is_empty() {
        return Ok(None);
    }

    let focus = state.focus.lock().clone();
    paste::ensure_focus(focus.as_ref());
    // Text followed by a space reads naturally when dictating several phrases in a row.
    let insert = format!("{text} ");
    paste::insert_text(&insert, s.paste_method)?;
    Ok(Some(text))
}

fn fail(app: &AppHandle, e: anyhow::Error, sounds_on: bool) {
    tracing::warn!("pipeline error: {e:#}");
    let msg = short_message(&e);
    overlay::show(app, OverlayPhase::Error);
    overlay::set_phase(app, OverlayPhase::Error, Some(msg));
    if sounds_on {
        sounds::play(app, Cue::Error);
    }
    overlay::hide_after(app, Duration::from_millis(2400));
}

fn short_message(e: &anyhow::Error) -> String {
    let s = e.to_string();
    let mut chars = s.chars();
    let mut out: String = chars.by_ref().take(48).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    // Sentence case for the overlay
    let mut c = out.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => out,
    }
}

/// Frees the local model after `minutes` of inactivity.
fn schedule_unload(app: &AppHandle, minutes: u32) {
    let state = app.state::<AppState>();
    let generation = state.whisper.touch();
    let whisper = Arc::clone(&state.whisper);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Once the overlay and the sounds are done, give the dictation's freed
        // memory (audio buffers, overlay frames) back to the OS.
        tokio::time::sleep(Duration::from_secs(3)).await;
        if whisper.generation() == generation && phase(&app) == Phase::Idle {
            crate::diag::trim_memory();
        }
        if minutes == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_secs(minutes as u64 * 60).saturating_sub(Duration::from_secs(3))).await;
        if whisper.generation() == generation && phase(&app) == Phase::Idle {
            whisper.unload();
            crate::diag::trim_memory();
        }
    });
}
