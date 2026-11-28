<p align="center">
  <img src="assets/readme/banner.svg" alt="Pippo — Speak anywhere. Type nowhere." width="100%">
</p>

<p align="center">
  <b>English</b> · <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  <a href="https://github.com/meytyy/Pippo/releases/latest"><img src="https://img.shields.io/github/v/release/meytyy/Pippo?style=for-the-badge&label=release&color=a855f7&labelColor=000000" alt="Latest release"></a>
  <a href="https://github.com/meytyy/Pippo/actions/workflows/build.yml"><img src="https://img.shields.io/github/actions/workflow/status/meytyy/Pippo/build.yml?branch=main&style=for-the-badge&label=build&labelColor=000000" alt="Build status"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-22e5d4?style=for-the-badge&labelColor=000000" alt="Platforms: macOS, Windows">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/meytyy/Pippo?style=for-the-badge&color=3b82f6&labelColor=000000" alt="MIT license"></a>
</p>

<p align="center">
  Press a hotkey, say what you want to write, press it again — the text appears right where your cursor is.<br>
  In the browser, a chat, your IDE, a terminal or a document. Speech recognition runs <b>locally</b> on your computer.
</p>

<p align="center">
  <a href="https://github.com/meytyy/Pippo/releases/latest/download/Pippo-macOS.dmg"><img src="assets/readme/download-macos.svg" alt="Download for macOS" height="64"></a>
  &nbsp;
  <a href="https://github.com/meytyy/Pippo/releases/latest/download/Pippo-Windows-Setup.exe"><img src="assets/readme/download-windows.svg" alt="Download for Windows" height="64"></a>
</p>

<p align="center">
  <!--
    Demo. This GIF is the real overlay animation (recording → transcribing → done), rendered from
    ui/overlay.html?demo=sequence. To record a full-screen demo instead: capture the screen with
    ⌘⇧5 (macOS) or Win+Alt+R (Windows) while dictating into an app, trim to ~6 s, then
      ffmpeg -i demo.mov -vf "fps=25,scale=720:-1:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse" -loop 0 assets/demo.gif
  -->
  <img src="assets/demo.gif" alt="Pippo overlay: live voice waves while recording, shimmer while transcribing" width="520">
</p>

---

## Features

- **Works in any app.** Text is pasted at the cursor in any text field. Your clipboard is restored afterwards, and if pasting is blocked Pippo types the text instead.
- **Local Whisper.** Recognition uses [whisper.cpp](https://github.com/ggerganov/whisper.cpp): Metal GPU on Apple Silicon, CPU on Windows. No account and no internet needed after the model is downloaded.
- **Private by design.** Audio stays in memory and is never written to disk. Dictated text is never logged. See [Privacy](#privacy).
- **Fast.** About **1 s** from the second key press to text for a 10-second phrase (large-v3-turbo, Apple M2). The language is detected *while you are still speaking*.
- **Russian + English, mixed.** Auto-detects the language, or you pick one of 16. You can add a vocabulary hint for names and terms.
- **Global hotkey.** `⌥ Space` on macOS, `Ctrl+Shift+Space` on Windows, remappable. Two modes: **toggle** (press, speak, press) or **push-to-talk** (hold while speaking). `Esc` cancels.
- **Neon overlay that never steals focus.** A small pill at the bottom of the screen shows live voice waves. It appears over full-screen apps and on every Space, and clicks pass through it.
- **Smart about silence.** Recordings shorter than 0.3 s or with no speech are ignored. Typical Whisper hallucinations (“Thanks for watching”, “Продолжение следует…”) are filtered out.
- **Optional cloud engine.** Any OpenAI-compatible `/audio/transcriptions` API. The key is kept in the system keychain.
- **Auto-updates.** When a new version is out, Pippo shows an “Update available” window and installs the update in one click.
- **Lightweight.** The installer is 12 MB on macOS (universal) and 4 MB on Windows. When idle Pippo uses about 40 MB of RAM and 0% CPU. The microphone is opened only while recording, and the model is unloaded after 10 idle minutes.

## How it works

<table>
  <tr>
    <td align="center" width="33%"><img src="assets/readme/step-1.svg" width="96" alt=""><br><b>Press the hotkey</b><br><sub><code>⌥ Space</code> · <code>Ctrl+Shift+Space</code></sub></td>
    <td align="center" width="33%"><img src="assets/readme/step-2.svg" width="96" alt=""><br><b>Speak</b><br><sub>the overlay shows your voice</sub></td>
    <td align="center" width="33%"><img src="assets/readme/step-3.svg" width="96" alt=""><br><b>Press again: the text is there</b><br><sub>pasted where the cursor is</sub></td>
  </tr>
</table>

## Installation

### macOS (12 Monterey or newer, Apple Silicon or Intel)

1. [Download `Pippo-macOS.dmg`](https://github.com/meytyy/Pippo/releases/latest/download/Pippo-macOS.dmg) and drag **Pippo** to **Applications**.
2. **First launch.** Pippo is not notarized by Apple yet, so macOS will refuse to open it the first time. Use one of these:
   - Right-click **Pippo.app** → **Open** → **Open**. On macOS 15 and newer, go to **System Settings → Privacy & Security** and click **Open Anyway** instead.
   - Or run this in Terminal:
     ```bash
     xattr -cr /Applications/Pippo.app
     ```
3. **Permissions.** Pippo walks you through them on first launch:

   | Permission | Why | Where |
   |---|---|---|
   | **Microphone** | to hear you while recording | asked on first use |
   | **Accessibility** | to paste the text into other apps | System Settings → Privacy & Security → Accessibility → enable **Pippo** (or **+** and pick it) |

   *Input Monitoring* is **not** needed: the hotkey uses the standard system shortcut API.
   After you enable Accessibility, Pippo restarts itself. macOS only applies this permission to a freshly started process.

4. Pick a model. The recommended one is preselected; it downloads once with a progress bar.

<p align="center">
  <img src="assets/readme/onboarding-permissions.png" width="380" alt="Onboarding: microphone and Accessibility permissions">
  &nbsp;
  <img src="assets/readme/settings.png" width="380" alt="Settings window">
</p>

> The app interface is in Russian for now. Recognition works in any of the supported languages.

### Windows (10 / 11, x64)

1. [Download `Pippo-Windows-Setup.exe`](https://github.com/meytyy/Pippo/releases/latest/download/Pippo-Windows-Setup.exe) and run it. It installs for the current user, no admin rights needed. If you prefer MSI, use [`Pippo-Windows.msi`](https://github.com/meytyy/Pippo/releases/latest/download/Pippo-Windows.msi).
2. **SmartScreen** may warn about an unknown publisher, because the installer is not code-signed yet. Click **More info → Run anyway**.
3. Allow microphone access if Windows asks: **Settings → Privacy & security → Microphone → Let desktop apps access your microphone**.

## Usage

| Action | macOS | Windows |
|---|---|---|
| Start / stop recording (toggle mode) | `⌥ Option` + `Space` | `Ctrl` + `Shift` + `Space` |
| Push-to-talk mode | hold the hotkey while speaking | hold the hotkey while speaking |
| Cancel the current recording | `Esc` | `Esc` |
| Settings, check for updates, quit | menu-bar icon | tray icon |

- **Toggle** (default): press once to start and once to stop. Easy for long phrases.
- **Push-to-talk**: hold while speaking and release to transcribe. Switch modes in Settings → Управление.
- **Remap the hotkey** in Settings: click the shortcut field and press a new combination.
- Other settings: microphone, engine and model, language and vocabulary hint, paste method (clipboard or typing), launch at login, start/stop sounds, how soon to unload the model.

## Models

Models are downloaded on first run from the official [whisper.cpp repository on Hugging Face](https://huggingface.co/ggerganov/whisper.cpp) and checked against a SHA-256 hash.

| Model | Download | Speed | Quality | Default when |
|---|---|---|---|---|
| **Large v3 Turbo** (q5_0) | 574 MB | ≈ 1 s per 10 s phrase on Apple M2 (Metal) | best; handles mixed Russian/English | Apple Silicon with ≥ 8 GB RAM, or a PC with ≥ 16 GB RAM and ≥ 12 CPU threads |
| **Small** | 488 MB | faster on CPU-only machines | good | everything else |
| **Base** | 148 MB | fastest | basic | (manual choice for slow machines) |

You can switch, download or delete models at any time in Settings. Models live in
`~/Library/Application Support/app.pippo.voice/models` (macOS) or `%APPDATA%\app.pippo.voice\models` (Windows).

## Privacy

- **Local by default.** Audio is captured only while you record. It is processed in memory and discarded, never written to disk. Recognized text goes into the active app and nowhere else; logs contain timings and sizes, not your words.
- **Network access happens only for:**
  1. **downloading a model** you selected (from `huggingface.co`);
  2. **checking for updates** (`github.com/meytyy/Pippo/releases/latest/download/latest.json`): at launch and every 6 hours, no personal data sent;
  3. **the API engine**, only if you turn it on: the recording is sent to the server *you* configure (OpenAI or any compatible one).
- No analytics, no telemetry, no account.

## Updates

About 20 seconds after launch, and then every 6 hours, Pippo checks for the latest release on GitHub. You can also check any time from **tray → «Проверить обновления»**. When a newer version exists, a small window shows what's new:

<p align="center"><img src="assets/readme/update-window.png" width="380" alt="Update available window"></p>

**Обновить** downloads the update with a progress bar, verifies its cryptographic signature, installs it and restarts Pippo. **Позже** hides the window until the next launch. If there is no network or a signature does not match, nothing is installed. Background checks fail silently and only leave a line in the log.

> macOS: until Pippo is signed with an Apple Developer ID, macOS treats each update as a new app. You will need to switch **Accessibility** on again after updating; Pippo restarts itself once you do.

## FAQ / Troubleshooting

<details>
<summary><b>The overlay appears, but no text is pasted</b></summary>

- **macOS:** check **System Settings → Privacy & Security → Accessibility → Pippo**. If it is on but still not working, turn it off and on, or remove Pippo with **−** and add it again. This is needed after every update while the app is unsigned.
- Some apps block synthetic key presses. Switch **Settings → Способ вставки** to **typing**.
- The text goes into the window that is focused when recognition finishes. If you clicked into another app meanwhile, it lands there.
</details>

<details>
<summary><b>The microphone is silent / “микрофон молчит”</b></summary>

- macOS: **System Settings → Privacy & Security → Microphone → Pippo** must be on.
- Windows: **Settings → Privacy & security → Microphone** → allow access for desktop apps.
- Pick the right input device in **Settings → Звук**. Bluetooth headsets sometimes need a second to switch profiles.
</details>

<details>
<summary><b>Nothing happens when I press the hotkey</b></summary>

Another app may already use the same shortcut (for example `⌥ Space` in launchers like Raycast or the ChatGPT app). Set a different one in Settings.
</details>

<details>
<summary><b>Windows: text does not appear in a terminal opened “as Administrator”</b></summary>

Windows does not let normal apps send input to elevated windows (UIPI). Run the terminal normally, or start Pippo as administrator too.
</details>

<details>
<summary><b>macOS: text does not appear in Terminal / password fields</b></summary>

When **Secure Keyboard Entry** is on (Terminal or iTerm2 → menu → *Secure Keyboard Entry*) or a password field is focused, macOS blocks all synthetic input. Turn Secure Keyboard Entry off to dictate into the terminal. Password fields stay protected on purpose.
</details>

<details>
<summary><b>The language is detected wrong</b></summary>

Very short phrases (1–2 words) carry little information. Choose your language explicitly in **Settings → Язык**, which is also slightly faster.
</details>

<details>
<summary><b>Where are the logs?</b></summary>

Settings → **Логи** button at the bottom. On macOS: `~/Library/Logs/app.pippo.voice/`. Logs contain timings and errors, never your dictated text.
</details>

## Build from source

You need Rust (stable), Node 20+ and CMake. On macOS also the Xcode Command Line Tools; on Windows also the VS Build Tools and LLVM.

```bash
git clone https://github.com/meytyy/Pippo && cd Pippo
npm ci
npm run tauri dev       # run in development
npm run tauri build     # build an installer for your platform
```

Architecture, latency measurements, the benchmark tool, signing and the release process are covered in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) (in Russian). Releases are cut with `scripts/release.sh <version>`.

## Roadmap

- [ ] Apple Developer ID signing + notarization (no Gatekeeper warning, permissions survive updates)
- [ ] Windows code signing (no SmartScreen warning)
- [ ] English interface (currently Russian)
- [ ] Core ML / Neural Engine encoder on macOS for even faster recognition
- [ ] GPU builds for Windows (Vulkan / CUDA are supported in code, not shipped yet)

## License

[MIT](LICENSE) © 2026 meytyy. Speech recognition by [whisper.cpp](https://github.com/ggerganov/whisper.cpp) (MIT) and OpenAI Whisper models (MIT).
