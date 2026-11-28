<p align="center"><img src="ui/public/logo.png" width="96" alt="Pippo"></p>

# Pippo — голосовой ввод в любое поле

<p align="center">
  <a href="https://github.com/meytyy/Pippo/releases/latest/download/Pippo-macOS.dmg"><b>⬇ Скачать для macOS</b></a> (12+, Apple Silicon и Intel)
  &nbsp;·&nbsp;
  <a href="https://github.com/meytyy/Pippo/releases/latest/download/Pippo-Windows-Setup.exe"><b>⬇ Скачать для Windows</b></a> (10/11 x64)
</p>

> **macOS:** приложение пока не подписано сертификатом Apple Developer. При первом запуске
> откройте его через правый клик → «Открыть» (или Системные настройки → Конфиденциальность и
> безопасность → «Всё равно открыть»).
>
> **Windows:** SmartScreen может предупредить о неизвестном издателе — «Подробнее» → «Выполнить в любом случае».

Нажми хоткей, скажи фразу, нажми ещё раз — текст появится там, где стоит курсор:
в браузере, Notes, терминале, мессенджере, IDE, полях системных настроек.
Распознавание локальное (Whisper / whisper.cpp, Metal на macOS) или через OpenAI-совместимый API.

* macOS 12+ (universal: Apple Silicon + Intel) и Windows 10/11 x64
* Tauri v2 + Rust, фронтенд — чистый HTML/CSS/TS (Vite), без фреймворков
* Установщик ≈ 6 МБ (arm64 .dmg) / ≈ 10 МБ (universal .dmg), модель качается отдельно
* Обновляется само: при выходе новой версии появляется окно «Доступно обновление»

| | |
|---|---|
| Хоткей по умолчанию | `⌥ Space` (macOS), `Ctrl+Shift+Space` (Windows) — меняется в настройках |
| Режимы | **Нажать‑нажать** (по умолчанию) или **push‑to‑talk** (держишь — говоришь) |
| Отмена записи | `Esc` (глобальный, только пока идёт запись) |
| Модели | `base`, `small`, `large-v3-turbo` (q5_0, по умолчанию на Apple Silicon / GPU) |
| Языки | авто или выбранный; русский + английский вперемешку |

---

## Сборка

Нужно: Rust (stable), Node 20+, CMake, а также
* **macOS:** Xcode Command Line Tools;
* **Windows:** Visual Studio Build Tools (C++), LLVM (для bindgen whisper-rs: `LIBCLANG_PATH=C:\Program Files\LLVM\bin`).

```bash
npm ci
npm run tauri dev                    # разработка
npm run tauri build                  # релиз под текущую платформу (нужен ключ обновлений, см. ниже)

# macOS universal (arm64 + x64) .dmg
rustup target add aarch64-apple-darwin x86_64-apple-darwin
GGML_AVX=ON GGML_AVX2=ON GGML_FMA=ON GGML_F16C=ON \
  npx tauri build --target universal-apple-darwin --bundles app,dmg

# Windows: .msi + NSIS (.exe)
npx tauri build --bundles msi,nsis
# GPU-бэкенд whisper.cpp на Windows (опционально):
npx tauri build -- --features vulkan     # нужен Vulkan SDK (VULKAN_SDK)
npx tauri build -- --features cuda       # нужен CUDA Toolkit
```

> `src-tauri/.cargo/config.toml` выставляет `GGML_NATIVE=OFF`: whisper.cpp не компилируется
> под `-march=native` сборочной машины, иначе релиз из CI падал бы с «illegal instruction»
> у пользователей. Для x86_64 базовый уровень — AVX2/FMA/F16C (через env в CI).

Иконки пересобираются из `logo.png` командой `npm run icons` (`tauri icon` + монохромная
template‑иконка menu bar из `assets/tray-template.svg`, нужен `rsvg-convert`).

### Тесты и бенчмарк

```bash
cd src-tauri
cargo test --lib                     # DSP (ресемплинг, VAD), фильтр галлюцинаций
cargo clippy --all-targets --features bench -- -D warnings

# офлайн-замер «стоп → текст» без UI и микрофона (16‑битный WAV любой частоты)
say -v Milena -o /tmp/ru.wav --data-format=LEI16@48000 "Привет! Сегодня я закончил code review…"
cargo run --release --features bench --bin pippo-bench -- /tmp/ru.wav
# API-движок против любого совместимого сервера:
PIPPO_API=http://127.0.0.1:8000/v1 PIPPO_API_KEY=… cargo run --release --features bench --bin pippo-bench -- /tmp/ru.wav
```

### CI

`.github/workflows/build.yml`: clippy + тесты → universal `.dmg` (macos‑latest) и `.msi` + NSIS
(windows‑latest) как артефакты. Ручной запуск (`workflow_dispatch`) умеет дополнительно
собрать Windows‑версию с Vulkan.

## Выпуск версии и автообновление

Приложение раз в 6 часов (и через 20 с после запуска) читает
`https://github.com/meytyy/Pippo/releases/latest/download/latest.json`. Если там версия
новее — показывает окно «Доступно обновление» с описанием; «Обновить и перезапустить»
скачивает пакет, **проверяет подпись** и ставит его. Вручную — «Проверить обновления» в меню трея.

Как выпустить новую версию:

1. Поднять `version` в `src-tauri/tauri.conf.json` и `src-tauri/Cargo.toml` (например `0.2.0`).
2. Закоммитить и поставить тег, текст тега станет описанием в окне обновления:
   ```bash
   git tag -a v0.2.0 -m "• Быстрее распознавание коротких фраз
   • Точнее определение языка"
   git push origin main v0.2.0
   ```
3. CI соберёт macOS и Windows и опубликует релиз с файлами постоянных имён
   (`Pippo-macOS.dmg`, `Pippo-Windows-Setup.exe`, …) и `latest.json`. Ссылки «Скачать» в начале
   README всегда ведут на последний релиз.

**Ключ подписи обновлений.** Пакеты обновлений подписываются ключом minisign; публичная
половина лежит в `tauri.conf.json` → `plugins.updater.pubkey`, приватная — **только** в
секрете репозитория `TAURI_SIGNING_PRIVATE_KEY` (и в резервной копии у владельца,
`~/.tauri/pippo-updater.key`). Без неё нельзя выпустить обновление, которое примут уже
установленные копии — ключ нельзя терять и нельзя коммитить. Локальная релизная сборка:

```bash
export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/pippo-updater.key)" TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""
npx tauri build
```

> На macOS без подписи Developer ID каждое обновление — «новое» приложение для системы,
> поэтому разрешение «Универсальный доступ» придётся включить заново (Pippo само
> перезапустится, когда оно будет выдано). С подписью Developer ID этого нет.

---

## Подпись и нотаризация macOS (заготовка)

Без подписи сборка подписывается ad‑hoc (`signingIdentity: "-"`) — для своих тестов этого
достаточно, но Gatekeeper на чужих Mac будет ругаться, а **разрешение Accessibility слетает
после каждой пересборки** (меняется подпись бинарника).

1. Сертификат **Developer ID Application** → экспорт в `.p12`.
2. Секреты репозитория (их же можно задать как env локально):

   | Переменная | Что это |
   |---|---|
   | `APPLE_CERTIFICATE` | `base64 -i cert.p12` |
   | `APPLE_CERTIFICATE_PASSWORD` | пароль от `.p12` |
   | `APPLE_SIGNING_IDENTITY` | `Developer ID Application: Имя (TEAMID)` |
   | `APPLE_ID`, `APPLE_PASSWORD` | Apple ID и app‑specific password для notarytool |
   | `APPLE_TEAM_ID` | Team ID |

3. `npx tauri build --target universal-apple-darwin` — Tauri сам подпишет с hardened runtime
   и entitlements из `src-tauri/Entitlements.plist` (`com.apple.security.device.audio-input`),
   отправит в notarytool и сделает staple.
4. Проверка:
   ```bash
   codesign -dv --verbose=4 Pippo.app
   spctl -a -vvv -t install Pippo.app
   xcrun stapler validate Pippo_0.1.0_universal.dmg
   ```

Windows: для SmartScreen подпишите `.msi`/`.exe` (`bundle.windows.certificateThumbprint`
или `signCommand` в `tauri.conf.json`, например через Azure Trusted Signing).

---

## Как это устроено

```
 хоткей (global-shortcut) / трей
          │  команды в одну очередь → поток controller (без гонок start/stop)
          ▼
 ┌─────────────┐ RMS 60 Гц  ┌──────────────────────────────┐
 │ audio (cpal)│──────────▶ │ overlay: NSPanel / WS_EX_*    │ canvas‑волны, conic‑glow
 │ поток только│            │ не активируется, клики сквозь │
 │ во время    │            └──────────────────────────────┘
 │ записи      │──┐ после ~1 с речи: зонд языка (уточняется на 3.5 с, если не уверен)
 └─────────────┘  │ параллельно: прогрев модели
          │ стоп  ▼
 ресемплинг 16 кГц (rubato FFT) → VAD по энергии (обрезка краёв, <0.3 с / тишина → игнор)
          → нормализация громкости
          ▼
 transcribe::Transcriber ── Local (whisper-rs, Metal / CPU / CUDA / Vulkan)
                         └─ OpenAI (multipart WAV на /audio/transcriptions)
          ▼
 фильтр галлюцинаций («Продолжение следует…», «Thanks for watching», [Music] …)
          ▼
 paste: проверка фокуса → сохранить буфер (текст/картинка) → текст в буфер
        (помечен «не сохранять в историю») → ⌘V/Ctrl+V (enigo, физическая клавиша V —
        работает в русской раскладке) → 150 мс → вернуть буфер; при ошибке — посимвольный ввод
```

Модули `src-tauri/src`:

| Модуль | Что делает |
|---|---|
| `audio/` | cpal‑захват на отдельном потоке (Stream не `Send`), downmix, RMS → уровень 0..1 по шкале dB, `dsp.rs`: ресемплинг, VAD, нормализация |
| `transcribe/` | трейт `Transcriber`; `local.rs` (whisper.cpp, ленивый загрузчик, выгрузка по таймеру, зонд языка, адаптивное окно энкодера), `openai.rs`, `models.rs` (каталог, докачка, SHA‑256), `filter.rs` |
| `paste/` | буфер обмена + синтез ⌘V/Ctrl+V, ожидание отпускания модификаторов, проверка и возврат фокуса |
| `hotkey.rs` | регистрация/переназначение хоткея, toggle / push‑to‑talk, временный `Esc` |
| `overlay/` | создание окна; `macos.rs` — подмена класса на NSPanel (`NonactivatingPanel`, `canBecomeKey = NO`, все Spaces и full‑screen); `windows.rs` — `WS_EX_NOACTIVATE \| TOOLWINDOW \| TOPMOST \| TRANSPARENT`, `SW_SHOWNOACTIVATE` |
| `controller.rs` | машина состояний Idle → Recording → Processing, ошибки → красный оверлей |
| `settings.rs` | JSON в app config dir, API‑ключ — в Keychain / Credential Manager (`keyring`) |
| `tray.rs`, `sounds.rs`, `permissions.rs`, `logging.rs`, `commands.rs` | трей, синтезированные тихие звуки, Microphone/Accessibility, `tracing` в файл, команды для UI |

### Почему так быстро

whisper.cpp всегда кодирует 30‑секундное окно, а в режиме «авто‑язык» делает это **дважды**
(отдельно для определения языка). Pippo:

1. **прогревает модель**, как только началась запись;
2. **определяет язык во время речи** (после ~1 с речи, ~0.8 с работы, пока вы ещё говорите),
   а финальный проход идёт уже с явным языком; при сомнениях выбирает между ru и en
   (короткие русские фразы детектор иногда принимает за английский/украинский);
3. **подбирает окно энкодера под длину фразы** (1.5× длины + 3 с, минимум 1024 кадра —
   на меньших окнах large‑v3 зацикливается на коротких фразах); если результат похож на
   артефакт (повтор хвоста, неправдоподобная длина) — повторяет с полным окном;
4. **не использует температурный fallback** whisper.cpp (до 5 повторных декодирований со
   случайной выборкой — медленно и часто мусор) и ограничивает число токенов длиной фразы.

Замеры (`pippo-bench` + живой прогон, Apple **M2**, large‑v3‑turbo q5_0, Metal):

| | Полное окно, авто‑язык | Pippo |
|---|---|---|
| 9.7 с русской речи с англ. терминами | 2.80 с | **≈ 1.0 с** |
| 4.4 с английской речи | 2.63 с | **≈ 0.86 с** |
| 1.5–2.5 с короткая фраза | 2.4 с (с fallback) | **≈ 0.85 с** |

На M1 ожидается ≈ 1.2 с для 10‑секундной фразы (GPU M1 ~на четверть медленнее M2) — я
проверял на M2, на M1 нужно перепроверить (см. чек‑лист).

Простой (release, macOS): **≈ 40 МБ** footprint (26 МБ процесс + 14 МБ WebContent оверлея),
**0 % CPU**, аудиоустройство закрыто. Модель (~0.6–0.9 ГБ) живёт в памяти только после
первого использования и выгружается через N минут простоя (по умолчанию 10).

### Файлы

| | macOS | Windows |
|---|---|---|
| Настройки | `~/Library/Application Support/app.pippo.voice/settings.json` | `%APPDATA%\app.pippo.voice\settings.json` |
| Модели | `~/Library/Application Support/app.pippo.voice/models/` | `%APPDATA%\app.pippo.voice\models\` |
| Логи | `~/Library/Logs/app.pippo.voice/` | `%LOCALAPPDATA%\app.pippo.voice\logs\` |

Уровень логов: `PIPPO_LOG=debug`. Отключить адаптивное окно энкодера: `PIPPO_FULL_AUDIO_CTX=1`.

---

## Разрешения

* **macOS:** Microphone (`NSMicrophoneUsageDescription` в `Info.plist`) и **Accessibility**
  (без него нельзя синтезировать ⌘V). Онбординг показывает статусы, кнопки открывают нужные
  панели Системных настроек и обновляются сами.
  При запуске через `npm run tauri dev` разрешения наследуются от терминала.
* **Windows:** проверяются переключатели «Конфиденциальность → Микрофон» (включая «Разрешить
  классическим приложениям»); если доступ закрыт или микрофон отдаёт цифровую тишину,
  оверлей показывает понятную ошибку.

---

## Что проверить вручную

Проверено в этой среде (macOS 27, M2): сборка arm64 и universal, юнит‑тесты, clippy для
macOS и Windows (кросс‑проверка через `cargo xwin`), оверлей в WebKit (60 fps), живой прогон
«хоткей → запись → оверлей → Whisper → вставка» в TextEdit без потери фокуса, API‑движок
против мок‑сервера, RAM/CPU в простое. **Не проверено** — пройдите по списку:

**macOS**
- [ ] Установка из `.dmg` на чистой машине; онбординг: разрешить Microphone, включить Pippo в
      «Универсальном доступе» — статусы становятся зелёными без перезапуска.
- [ ] Скачивание модели из онбординга (прогресс, отмена, повторная докачка).
- [ ] Вставка в: Safari/Chrome (адресная строка и поле на сайте), Notes, Terminal/iTerm,
      поле поиска в Системных настройках, Telegram, VS Code. Буфер обмена (в т.ч. картинка)
      возвращается.
- [ ] Оверлей поверх **full‑screen** приложения и на другом Space; клик сквозь оверлей.
- [ ] Push‑to‑talk; `Esc` отменяет запись; переназначение хоткея.
- [ ] Задержка на **M1** (в логе: `inserted … after stop`, цель < 1.5 с на 10 с фразы).
- [ ] Intel‑Mac (x86_64‑срез universal‑сборки).
- [ ] Автозапуск после перезагрузки (в debug‑сборках автозапуск намеренно не регистрируется).

**Windows**
- [ ] Установка `.msi` и NSIS; иконка в трее, меню.
- [ ] Оверлей не крадёт фокус (Блокнот, Word, браузер, Windows Terminal), нет кнопки в таскбаре,
      клики проходят сквозь, прозрачный фон WebView2.
- [ ] Микрофон выключен в «Конфиденциальности» → понятная ошибка.
- [ ] Скорость `small` на CPU и `large-v3-turbo` со сборкой `--features vulkan`.
