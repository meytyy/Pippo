# Changelog

All notable changes to Pippo are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.0] - 2026-12-04

### Fixed
- Windows: transcription took up to several minutes. whisper.cpp was built without compiler optimisations on Windows; it is now an optimised build (AVX2/FMA/F16C), about 20–50× faster: a 10-second phrase takes ~1.5 s with the `base` model and ~5 s with `small` on a 2-core machine.
- Windows: Pippo starts and dictates on PCs without a Vulkan driver (falls back to the CPU).

### Changed
- The model is picked for your hardware by default (Settings → «Подбирать модель под компьютер»): `large-v3-turbo` on Apple Silicon and discrete GPUs, `small` on other GPUs and capable CPUs, `base` on modest machines. You can still choose any model.
- `base` and `small` now use quantised (q5_1) models: 2–3× smaller downloads and half the memory, practically the same accuracy. Existing downloads are replaced in the background.
- Windows: speech recognition runs on the GPU via Vulkan when available.
- The recording overlay is drawn natively instead of in a web view: same look and animation, half the CPU while recording and no browser processes in the background.
- Speech recognition runs in a separate process that starts when you press the hotkey and exits after 2 minutes of inactivity (configurable, or “never”), so the model’s memory goes back to the system. A GPU driver crash no longer takes Pippo down: it retries on the CPU.
- The model is no longer loaded at launch: it loads while you speak.
- Memory: idle Pippo uses ~20 MB on macOS (was ~150 MB with its web view helpers) and ~7 MB on Windows (was ~60 MB with WebView2); the settings window frees its memory when closed.
- Faster decoding for short phrases; recognition threads match the number of physical cores.

## [0.1.1] - 2026-11-28

### Fixed
- Privacy: the dictated text is no longer written to the log file in rare retry cases (only its length is logged).

### Changed
- The “Update available” window renders release notes with headings and bullet lists.

## [0.1.0] - 2026-11-28

First public release.

### Added
- Voice input into any text field: press the hotkey, speak, press again — the text is pasted at the cursor.
- Global hotkey (`⌥ Space` on macOS, `Ctrl+Shift+Space` on Windows), remappable; toggle or push-to-talk mode; `Esc` cancels a recording.
- Bottom-center overlay with live neon voice waves that never steals focus (non-activating panel on macOS, `WS_EX_NOACTIVATE` window on Windows).
- Local speech recognition with Whisper (whisper.cpp; Metal on Apple Silicon): `base`, `small` and `large-v3-turbo` models, downloaded on first run with progress and SHA-256 check.
- Optional OpenAI-compatible API engine; the API key is stored in the system keychain.
- Automatic Russian/English detection, mixed-language speech, custom vocabulary prompt.
- Silence and too-short recordings are ignored; well-known Whisper hallucinations are filtered out.
- Clipboard-safe paste (your clipboard is restored) with a typing fallback.
- Onboarding with microphone / Accessibility checks, settings window, launch at login, sound cues.
- Automatic updates from GitHub Releases with an in-app “Update available” window.
