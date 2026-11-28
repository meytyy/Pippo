# Changelog

All notable changes to Pippo are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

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
