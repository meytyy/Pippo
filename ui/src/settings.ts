// Settings + onboarding window. Plain TS, no framework: each dynamic block has
// its own render function so typing in inputs is never interrupted by re-renders.

import { api, type AppInfo, type ModelInfo, type Mic, type Perms, type Progress, type Settings } from "./api";

const $app = document.getElementById("app") as HTMLElement;
const $toast = document.getElementById("toast") as HTMLElement;

let info: AppInfo;
let models: ModelInfo[] = [];
let mics: Mic[] = [];
let perms: Perms = { microphone: "notDetermined", accessibility: "notDetermined", needsAccessibility: false };
const progress = new Map<string, Progress>();
let view: "onboarding" | "settings" = "settings";
let step = 0;
let capturing = false;
let permTimer: number | undefined;

const LANGUAGES: [string, string][] = [
  ["auto", "Автоопределение"],
  ["ru", "Русский"],
  ["en", "English"],
  ["uk", "Українська"],
  ["be", "Беларуская"],
  ["kk", "Қазақша"],
  ["de", "Deutsch"],
  ["fr", "Français"],
  ["es", "Español"],
  ["it", "Italiano"],
  ["pt", "Português"],
  ["pl", "Polski"],
  ["tr", "Türkçe"],
  ["nl", "Nederlands"],
  ["ja", "日本語"],
  ["zh", "中文"],
  ["ko", "한국어"],
];

// ---------------------------------------------------------------- helpers
const esc = (s: string) =>
  s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);

const mb = (bytes: number) => `${Math.round(bytes / 1_000_000)} МБ`;
const isMac = () => info.platform === "macos";

function toast(text: string, bad = false) {
  $toast.textContent = text;
  $toast.classList.toggle("bad", bad);
  $toast.classList.add("show");
  clearTimeout((toast as any).t);
  (toast as any).t = setTimeout(() => $toast.classList.remove("show"), 2800);
}

function keyLabel(token: string): string {
  const mac: Record<string, string> = { Super: "⌘", Cmd: "⌘", Command: "⌘", Alt: "⌥", Option: "⌥", Ctrl: "⌃", Control: "⌃", Shift: "⇧" };
  const win: Record<string, string> = { Super: "Win", Cmd: "Win", Alt: "Alt", Ctrl: "Ctrl", Control: "Ctrl", Shift: "Shift" };
  const named: Record<string, string> = {
    Space: "Space", Enter: "↵", Backspace: "⌫", Tab: "⇥", Escape: "Esc", Backquote: "`", Minus: "−", Equal: "=",
    BracketLeft: "[", BracketRight: "]", Backslash: "\\", Semicolon: ";", Quote: "'", Comma: ",", Period: ".", Slash: "/",
    ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→",
  };
  const mods = isMac() ? mac : win;
  if (mods[token]) return mods[token];
  if (/^Key[A-Z]$/.test(token)) return token.slice(3);
  if (/^Digit\d$/.test(token)) return token.slice(5);
  return named[token] ?? token;
}

function keycaps(accel: string, big = false) {
  const caps = accel.split("+").map((t) => `<kbd>${esc(keyLabel(t))}</kbd>`).join("");
  return `<span class="keys${big ? " big" : ""}">${caps}</span>`;
}

function seg(name: string, value: string, options: [string, string][]) {
  return `<div class="segmented" role="group">${options
    .map(([v, l]) => `<button data-seg="${name}" data-value="${v}" aria-pressed="${v === value}">${esc(l)}</button>`)
    .join("")}</div>`;
}

function toggle(name: string, on: boolean) {
  return `<label class="switch"><input type="checkbox" data-toggle="${name}" ${on ? "checked" : ""}/><span class="track"></span></label>`;
}

async function save(patch: Partial<Settings>): Promise<boolean> {
  try {
    info.settings = await api.updateSettings(patch);
    return true;
  } catch (e) {
    toast(String(e), true);
    return false;
  }
}

// ---------------------------------------------------------------- blocks
function hotkeyBlock(): string {
  const s = info.settings;
  return `
    <div class="row">
      <div class="label"><strong>Горячая клавиша</strong><span>${s.mode === "toggle" ? "Нажмите, чтобы начать, и ещё раз — чтобы вставить текст" : "Удерживайте, пока говорите, отпустите — текст вставится"}</span></div>
      <div id="hotkey-view">${capturing ? `<span class="capture">Нажмите сочетание…</span>` : keycaps(s.hotkey)}</div>
      <button class="btn" data-action="${capturing ? "hotkey-cancel" : "hotkey-capture"}">${capturing ? "Отмена" : "Изменить"}</button>
    </div>
    <div class="row">
      <div class="label"><strong>Режим</strong><span>Push-to-talk удобен для коротких фраз</span></div>
      ${seg("mode", s.mode, [["toggle", "Нажать‑нажать"], ["pushToTalk", "Удерживать"]])}
    </div>`;
}

function micBlock(): string {
  const cur = info.settings.microphone ?? "";
  const opts = [`<option value="">Системный по умолчанию</option>`]
    .concat(mics.map((m) => `<option value="${esc(m.id)}" ${m.id === cur ? "selected" : ""}>${esc(m.name)}${m.isDefault ? " ·  по умолчанию" : ""}</option>`))
    .join("");
  return `
    <div class="row">
      <div class="label"><strong>Микрофон</strong><span>Открывается только во время записи</span></div>
      <select data-select="microphone">${opts}</select>
    </div>`;
}

function modelRow(m: ModelInfo, selectable: boolean): string {
  const p = progress.get(m.id);
  const busy = p && (p.status === "downloading" || p.status === "verifying");
  const selected = info.settings.model === m.id;
  let right = "";
  if (busy) {
    right = `<button class="btn ghost" data-action="cancel-download">Отмена</button>`;
  } else if (m.downloaded) {
    right = `<button class="btn ghost danger" data-action="delete-model" data-id="${m.id}" title="Удалить файл модели">Удалить</button>`;
  } else {
    right = `<button class="btn ${m.recommended ? "primary" : ""}" data-action="download" data-id="${m.id}" ${info.downloading ? "disabled" : ""}>Скачать · ${mb(m.size)}</button>`;
  }
  let bar = "";
  if (busy && p) {
    const pct = p.total ? Math.min(100, (p.downloaded / p.total) * 100) : 0;
    bar = `<div class="progress"><div style="width:${pct.toFixed(1)}%"></div></div>
      <div class="progress-label">${p.status === "verifying" ? "Проверка файла…" : `${mb(p.downloaded)} из ${mb(p.total)} · ${pct.toFixed(0)}%`}</div>`;
  } else if (p?.status === "error") {
    bar = `<div class="hint bad">${esc(p.error ?? "Ошибка загрузки")}</div>`;
  }
  const canSelect = selectable && m.downloaded;
  return `
    <div class="model ${canSelect ? "selectable" : ""} ${selected && m.downloaded ? "selected" : ""}" ${canSelect ? `data-action="select-model" data-id="${m.id}"` : ""}>
      <div class="radio ${m.downloaded ? "" : "off"}"></div>
      <div class="meta">
        <strong>${esc(m.label)}</strong>${m.recommended ? `<span class="badge" style="display:inline">Рекомендуем</span>` : ""}
        <span>${esc(m.description)} · ${mb(m.size)}</span>
        ${bar}
      </div>
      ${right}
    </div>`;
}

function modelsBlock(): string {
  return models.map((m) => modelRow(m, true)).join("");
}

function apiBlock(): string {
  const s = info.settings;
  return `
    <div class="stack">
      <label class="field"><span>Адрес API (OpenAI или совместимый)</span>
        <input type="url" data-text="apiBaseUrl" value="${esc(s.apiBaseUrl)}" spellcheck="false" placeholder="https://api.openai.com/v1"/></label>
      <label class="field"><span>Модель</span>
        <input type="text" data-text="apiModel" value="${esc(s.apiModel)}" spellcheck="false" placeholder="whisper-1"/></label>
      <label class="field"><span>API-ключ · хранится в ${isMac() ? "Связке ключей" : "Диспетчере учётных данных"}</span>
        <div class="inline">
          <input type="password" id="api-key" placeholder="${info.hasApiKey ? "•••••••••••• сохранён" : "sk-…"}" spellcheck="false" autocomplete="off"/>
          <button class="btn" data-action="save-key">Сохранить</button>
          ${info.hasApiKey ? `<button class="btn ghost danger" data-action="clear-key">Удалить</button>` : ""}
        </div></label>
      <div class="hint ${info.hasApiKey ? "ok" : ""}">${info.hasApiKey ? "Ключ сохранён" : "Аудио будет отправляться на указанный сервер"}</div>
    </div>`;
}

function engineBlock(): string {
  const s = info.settings;
  return `
    <div class="row">
      <div class="label"><strong>Движок</strong><span>${s.engine === "local" ? "Работает офлайн, аудио не покидает компьютер" : "Облачное распознавание через API"}</span></div>
      ${seg("engine", s.engine, [["local", "Локально"], ["api", "API"]])}
    </div>
    ${s.engine === "local" ? `<div id="models">${modelsBlock()}</div>${localOptionsBlock()}` : apiBlock()}`;
}

function localOptionsBlock(): string {
  const s = info.settings;
  return `
    <div class="row">
      <div class="label"><strong>Подбирать модель под компьютер</strong><span>${s.modelAuto ? "Pippo сам скачает и включит лучшую модель для этого железа" : "Выключено: используется выбранная вами модель"}</span></div>
      ${toggle("modelAuto", s.modelAuto)}
    </div>
    <div class="row">
      <div class="label"><strong>Ускорение на видеокарте</strong><span>${isMac() ? "Metal" : "Vulkan: NVIDIA, AMD, Intel. Без видеокарты Pippo работает на процессоре"}</span></div>
      ${toggle("useGpu", s.useGpu)}
    </div>`;
}

function languageBlock(): string {
  const s = info.settings;
  return `
    <div class="row">
      <div class="label"><strong>Язык речи</strong><span>Авто справляется со смесью русского и английского</span></div>
      <select data-select="language">${LANGUAGES.map(([v, l]) => `<option value="${v}" ${v === s.language ? "selected" : ""}>${l}</option>`).join("")}</select>
    </div>
    <div class="stack">
      <label class="field"><span>Словарь — имена, термины, бренды через запятую (подсказка для Whisper)</span>
        <textarea data-text="prompt" rows="2" placeholder="Pippo, Tauri, Kubernetes, Анна Сергеевна">${esc(s.prompt)}</textarea></label>
    </div>`;
}

function behaviourBlock(): string {
  const s = info.settings;
  return `
    <div class="row">
      <div class="label"><strong>Запускать при входе в систему</strong></div>
      ${toggle("autostart", s.autostart)}
    </div>
    <div class="row">
      <div class="label"><strong>Звуки старта и стопа</strong><span>Тихие, чтобы понимать, что запись идёт</span></div>
      ${toggle("sounds", s.sounds)}
    </div>
    <div class="row">
      <div class="label"><strong>Способ вставки</strong><span>${s.pasteMethod === "clipboard" ? "Мгновенно, буфер обмена восстанавливается" : "Посимвольный ввод — медленнее, но работает везде"}</span></div>
      ${seg("pasteMethod", s.pasteMethod, [["clipboard", "Вставка"], ["type", "Печать"]])}
    </div>
    <div class="row">
      <div class="label"><strong>Выгружать модель из памяти</strong><span>После простоя, чтобы не занимать RAM</span></div>
      <select data-select="unloadAfterMin">
        ${[[2, "через 2 мин"], [5, "через 5 мин"], [10, "через 10 мин"], [30, "через 30 мин"], [60, "через час"], [0, "никогда"]]
          .map(([v, l]) => `<option value="${v}" ${v === s.unloadAfterMin ? "selected" : ""}>${l}</option>`)
          .join("")}
      </select>
    </div>`;
}

function permsBlock(): string {
  const chip = (st: string) =>
    st === "granted" ? `<span class="chip ok">Разрешено</span>` : st === "denied" ? `<span class="chip bad">Нет доступа</span>` : `<span class="chip warn">Не запрошено</span>`;
  const mic = `
    <div class="row">
      <div class="label"><strong>Микрофон</strong><span>Чтобы слышать вас во время записи</span></div>
      ${chip(perms.microphone)}
      ${perms.microphone === "granted" ? "" : `<button class="btn primary" data-action="perm" data-kind="microphone">${perms.microphone === "notDetermined" && isMac() ? "Разрешить" : "Открыть настройки"}</button>`}
    </div>`;
  const ax = perms.needsAccessibility
    ? `
    <div class="row">
      <div class="label"><strong>Универсальный доступ</strong><span>Без него Pippo не сможет вставить текст в другое приложение</span></div>
      ${chip(perms.accessibility)}
      ${perms.accessibility === "granted" ? "" : `<button class="btn primary" data-action="perm" data-kind="accessibility">Открыть настройки</button>`}
    </div>`
    : "";
  return mic + ax;
}

// ---------------------------------------------------------------- views
function renderSettings() {
  stopPermPolling();
  const needsPerms = perms.microphone !== "granted" || (perms.needsAccessibility && perms.accessibility !== "granted");
  $app.innerHTML = `
    <div class="fade-in">
      ${needsPerms ? `<section class="section"><h2>Разрешения</h2><div class="card" id="perms">${permsBlock()}</div></section>` : ""}
      <section class="section"><h2>Управление</h2><div class="card" id="hotkey">${hotkeyBlock()}</div></section>
      <section class="section"><h2>Звук</h2><div class="card" id="mic">${micBlock()}</div></section>
      <section class="section"><h2>Распознавание</h2><div class="card" id="engine">${engineBlock()}</div></section>
      <section class="section"><h2>Язык</h2><div class="card">${languageBlock()}</div></section>
      <section class="section"><h2>Поведение</h2><div class="card" id="behaviour">${behaviourBlock()}</div></section>
      <div class="footer">
        <span>Pippo ${esc(info.version)}</span>
        <span class="inline">
          <button class="btn ghost" data-action="restart-onboarding">Онбординг</button>
          <button class="btn ghost" data-action="open-logs">Логи</button>
        </span>
      </div>
    </div>`;
  if (needsPerms) startPermPolling();
}

function renderOnboarding() {
  const total = 3;
  const dots = Array.from({ length: total }, (_, i) => `<i class="${i < step ? "done" : i === step ? "active" : ""}"></i>`).join("");
  let body = "";
  let next = "";
  if (step === 0) {
    const ok = perms.microphone === "granted" && (!perms.needsAccessibility || perms.accessibility === "granted");
    body = `
      <div class="hero"><h2>Пара разрешений</h2>
        <p>Pippo слушает микрофон только пока идёт запись${perms.needsAccessibility ? ", а «Универсальный доступ» нужен, чтобы вставить текст туда, где стоит курсор" : ""}.</p></div>
      <div class="card" id="perms" style="margin-top:18px">${permsBlock()}</div>
      ${perms.needsAccessibility ? `<p class="hint" style="margin:10px 4px 0">После включения переключателя статус обновится сам. Если Pippo нет в списке — нажмите «+» и выберите приложение.</p>` : ""}`;
    next = `<button class="btn ghost" data-action="skip">Пропустить</button>
      <button class="btn big primary" data-action="next" ${ok ? "" : "disabled"} id="next-btn">Дальше</button>`;
    startPermPolling();
  } else if (step === 1) {
    stopPermPolling();
    const s = info.settings;
    const ready = s.engine === "api" ? info.hasApiKey : models.some((m) => m.id === s.model && m.downloaded);
    body = `
      <div class="hero"><h2>Модель распознавания</h2>
        <p>Whisper работает прямо на вашем компьютере, без интернета. Скачайте модель один раз — дальше всё офлайн.</p></div>
      <div class="card" id="engine" style="margin-top:18px">${engineBlock()}</div>`;
    next = `<button class="btn ghost" data-action="back">Назад</button>
      <button class="btn big primary" data-action="next" ${ready ? "" : "disabled"} id="next-btn">Дальше</button>`;
  } else {
    body = `
      <div class="hero"><h2>Попробуйте</h2>
        <p>${info.settings.mode === "toggle" ? "Нажмите сочетание, скажите что-нибудь и нажмите его ещё раз." : "Удерживайте сочетание, пока говорите, и отпустите."} Текст появится там, где стоит курсор, — в любом приложении.</p></div>
      <div class="card" style="margin-top:18px"><div class="tryout">
        ${keycaps(info.settings.hotkey, true)}
        <textarea id="try" placeholder="Курсор здесь — говорите…"></textarea>
        <div class="success" id="success">Получилось! 🎉</div>
      </div></div>`;
    next = `<button class="btn ghost" data-action="back">Назад</button>
      <button class="btn big primary" data-action="finish">Готово</button>`;
  }
  $app.innerHTML = `<div class="steps">${dots}</div><div class="fade-in">${body}</div><div class="actions">${next}</div>`;
  if (step === 2) (document.getElementById("try") as HTMLTextAreaElement | null)?.focus();
}

function render() {
  if (view === "onboarding") renderOnboarding();
  else renderSettings();
}

function refreshBlock(id: string, html: string) {
  const el = document.getElementById(id);
  if (el) el.innerHTML = html;
}

function updateNextButton() {
  if (view !== "onboarding") return;
  const btn = document.getElementById("next-btn") as HTMLButtonElement | null;
  if (!btn) return;
  const s = info.settings;
  const ok =
    step === 0
      ? perms.microphone === "granted" && (!perms.needsAccessibility || perms.accessibility === "granted")
      : s.engine === "api"
        ? info.hasApiKey
        : models.some((m) => m.id === s.model && m.downloaded);
  btn.disabled = !ok;
}

// ---------------------------------------------------------------- permissions polling
function startPermPolling() {
  if (permTimer !== undefined) return;
  permTimer = window.setInterval(async () => {
    const p = await api.getPermissions();
    if (JSON.stringify(p) !== JSON.stringify(perms)) {
      perms = p;
      refreshBlock("perms", permsBlock());
      updateNextButton();
    }
  }, 1000);
}

function stopPermPolling() {
  if (permTimer !== undefined) clearInterval(permTimer);
  permTimer = undefined;
}

// ---------------------------------------------------------------- hotkey capture
function onCaptureKey(e: KeyboardEvent) {
  if (!capturing) return;
  e.preventDefault();
  e.stopPropagation();
  if (["Meta", "Control", "Alt", "Shift", "OS"].includes(e.key)) return;
  if (e.code === "Escape") return void endCapture(null);
  const parts: string[] = [];
  if (e.metaKey) parts.push("Super");
  if (e.ctrlKey) parts.push("Ctrl");
  if (e.altKey) parts.push("Alt");
  if (e.shiftKey) parts.push("Shift");
  const isFn = /^F\d{1,2}$/.test(e.code);
  if (!parts.length && !isFn) {
    toast("Добавьте модификатор: ⌘, ⌥, ⌃ или ⇧", true);
    return;
  }
  parts.push(e.code);
  void endCapture(parts.join("+"));
}

async function beginCapture() {
  capturing = true;
  await api.hotkeyCapture(true);
  refreshBlock("hotkey", hotkeyBlock());
  window.addEventListener("keydown", onCaptureKey, true);
}

async function endCapture(accel: string | null) {
  capturing = false;
  window.removeEventListener("keydown", onCaptureKey, true);
  if (accel && accel !== info.settings.hotkey) {
    if (await save({ hotkey: accel })) toast("Горячая клавиша сохранена");
  }
  await api.hotkeyCapture(false);
  refreshBlock("hotkey", hotkeyBlock());
}

// ---------------------------------------------------------------- events
document.addEventListener("click", async (e) => {
  const target = (e.target as HTMLElement).closest<HTMLElement>("[data-action],[data-seg]");
  if (!target) return;
  if (target.dataset.seg) {
    const key = target.dataset.seg as keyof Settings;
    if (await save({ [key]: target.dataset.value } as Partial<Settings>)) {
      if (key === "engine") {
        refreshBlock("engine", engineBlock());
        updateNextButton();
      } else if (key === "mode") refreshBlock("hotkey", hotkeyBlock());
      else if (key === "pasteMethod") refreshBlock("behaviour", behaviourBlock());
    }
    return;
  }
  const id = target.dataset.id ?? "";
  switch (target.dataset.action) {
    case "hotkey-capture":
      return beginCapture();
    case "hotkey-cancel":
      return endCapture(null);
    case "download":
      progress.set(id, { id, downloaded: 0, total: models.find((m) => m.id === id)?.size ?? 0, status: "downloading", error: null });
      info.downloading = id;
      if (!models.some((m) => m.id === info.settings.model && m.downloaded)) await save({ model: id });
      refreshBlock("models", modelsBlock());
      try {
        await api.downloadModel(id);
      } catch (err) {
        if (!String(err).includes("cancelled")) toast(String(err), true);
      }
      return;
    case "cancel-download":
      return api.cancelDownload();
    case "delete-model":
      if (!confirm("Удалить файл модели с диска?")) return;
      await api.deleteModel(id);
      models = await api.listModels();
      refreshBlock("models", modelsBlock());
      updateNextButton();
      return;
    case "select-model":
      if (await save({ model: id })) {
        refreshBlock("models", modelsBlock());
        updateNextButton();
      }
      return;
    case "save-key": {
      const input = document.getElementById("api-key") as HTMLInputElement;
      if (!input.value.trim()) return toast("Вставьте ключ", true);
      try {
        info.hasApiKey = await api.setApiKey(input.value.trim());
        toast("Ключ сохранён");
        refreshBlock("engine", engineBlock());
        updateNextButton();
      } catch (err) {
        toast(String(err), true);
      }
      return;
    }
    case "clear-key":
      info.hasApiKey = await api.setApiKey("");
      refreshBlock("engine", engineBlock());
      return;
    case "perm":
      return api.requestPermission(target.dataset.kind ?? "accessibility");
    case "open-logs":
      return api.openLogs();
    case "restart-onboarding":
      view = "onboarding";
      step = 0;
      return render();
    case "skip":
    case "next":
      step = Math.min(2, step + 1);
      return render();
    case "back":
      step = Math.max(0, step - 1);
      return render();
    case "finish":
      await save({ onboardingDone: true });
      view = "settings";
      toast("Готово! Pippo ждёт в строке меню");
      return render();
  }
});

document.addEventListener("change", async (e) => {
  const el = e.target as HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
  if (el.dataset.toggle) {
    await save({ [el.dataset.toggle]: (el as HTMLInputElement).checked } as Partial<Settings>);
  } else if (el.dataset.select) {
    const key = el.dataset.select as keyof Settings;
    let value: unknown = el.value;
    if (key === "microphone") value = el.value || null;
    if (key === "unloadAfterMin") value = Number(el.value);
    await save({ [key]: value } as Partial<Settings>);
  } else if (el.dataset.text) {
    if (await save({ [el.dataset.text]: el.value.trim() } as Partial<Settings>)) toast("Сохранено");
  }
});

// ---------------------------------------------------------------- boot
async function boot() {
  info = await api.getState();
  [models, mics, perms] = await Promise.all([api.listModels(), api.listMicrophones(), api.getPermissions()]);
  if (info.downloading) {
    progress.set(info.downloading, { id: info.downloading, downloaded: 0, total: 0, status: "downloading", error: null });
  }
  view = info.settings.onboardingDone ? "settings" : "onboarding";
  render();

  api.onDownload(async (p) => {
    progress.set(p.id, p);
    if (p.status === "done" || p.status === "error" || p.status === "cancelled") {
      info.downloading = null;
      models = await api.listModels();
      if (p.status === "done") toast("Модель готова");
      if (p.status !== "error") progress.delete(p.id);
    }
    refreshBlock("models", modelsBlock());
    updateNextButton();
  });
  api.onSettings(async (s) => {
    // Changed by the app itself (e.g. switched to the recommended model).
    info.settings = s;
    models = await api.listModels();
    if (view === "settings") refreshBlock("engine", engineBlock());
  });
  api.onTranscript(() => {
    document.getElementById("success")?.classList.add("show");
  });
  window.addEventListener("focus", async () => {
    perms = await api.getPermissions();
    mics = await api.listMicrophones();
    if (view === "settings") refreshBlock("mic", micBlock());
  });

  await api.showWindow();
}

boot().catch((e) => {
  console.error(e);
  $app.innerHTML = `<p class="hint bad" style="margin-top:30px">Не удалось загрузить настройки: ${esc(String(e))}</p>`;
  void api.showWindow();
});
