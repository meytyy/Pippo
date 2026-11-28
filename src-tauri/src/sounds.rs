//! Quiet start/stop chimes, synthesised in memory (no asset files) and played
//! through the native system API, so no audio output stream is kept open.

use std::sync::OnceLock;

use tauri::AppHandle;

use crate::transcribe::openai::encode_wav;

#[derive(Clone, Copy, Debug)]
pub enum Cue {
    Start,
    Stop,
    Error,
}

fn synth(notes: &[(f32, f32, f32)], total: f32, volume: f32) -> Vec<u8> {
    const RATE: f32 = 16_000.0;
    let n = (total * RATE) as usize;
    let mut buf = vec![0.0f32; n];
    for &(freq, start, len) in notes {
        let s0 = (start * RATE) as usize;
        let len_n = (len * RATE) as usize;
        for i in 0..len_n {
            let idx = s0 + i;
            if idx >= n {
                break;
            }
            let t = i as f32 / RATE;
            let attack = (t / 0.006).min(1.0);
            let decay = (-t * 18.0).exp();
            // fundamental + a soft octave for a "glassy" tone
            let w = 2.0 * std::f32::consts::PI * freq * t;
            buf[idx] += volume * attack * decay * (w.sin() + 0.25 * (2.0 * w).sin());
        }
    }
    // encode_wav writes 16 kHz mono, matching RATE above
    encode_wav(&buf)
}

fn data(cue: Cue) -> &'static [u8] {
    static START: OnceLock<Vec<u8>> = OnceLock::new();
    static STOP: OnceLock<Vec<u8>> = OnceLock::new();
    static ERROR: OnceLock<Vec<u8>> = OnceLock::new();
    match cue {
        Cue::Start => START.get_or_init(|| synth(&[(880.0, 0.0, 0.16), (1318.5, 0.07, 0.2)], 0.3, 0.12)),
        Cue::Stop => STOP.get_or_init(|| synth(&[(1318.5, 0.0, 0.16), (880.0, 0.07, 0.2)], 0.3, 0.10)),
        Cue::Error => ERROR.get_or_init(|| synth(&[(330.0, 0.0, 0.18), (247.0, 0.1, 0.25)], 0.4, 0.12)),
    }
}

pub fn play(app: &AppHandle, cue: Cue) {
    let bytes = data(cue);
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || macos::play(bytes));
    }
    #[cfg(windows)]
    {
        let _ = app;
        windows_play(bytes);
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = (app, bytes);
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;

    use objc2::{rc::Retained, AnyThread};
    use objc2_app_kit::NSSound;
    use objc2_foundation::NSData;

    thread_local! {
        // NSSound must stay alive while playing.
        static CURRENT: RefCell<Option<Retained<NSSound>>> = const { RefCell::new(None) };
    }

    pub fn play(bytes: &'static [u8]) {
        let data = NSData::with_bytes(bytes);
        let Some(sound) = NSSound::initWithData(NSSound::alloc(), &data) else {
            return;
        };
        sound.play();
        CURRENT.with(|c| *c.borrow_mut() = Some(sound));
    }
}

#[cfg(windows)]
fn windows_play(bytes: &'static [u8]) {
    use windows::{
        core::PCWSTR,
        Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT},
    };
    // SAFETY: `bytes` is a 'static in-memory WAV, as required by SND_MEMORY|SND_ASYNC.
    unsafe {
        let _ = PlaySoundW(PCWSTR(bytes.as_ptr().cast()), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
    }
}
