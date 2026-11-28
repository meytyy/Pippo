// "Update available" window. Talks to src-tauri/src/updater.rs.
// Outside Tauri a mock is used: update.html?state=available|downloading|latest|error|checking

interface Status {
  state: "checking" | "available" | "latest" | "downloading" | "installing" | "error";
  current: string;
  version: string | null;
  notes: string | null;
  downloaded: number;
  total: number | null;
  error: string | null;
}

const inTauri = "__TAURI_INTERNALS__" in window;
const app = document.getElementById("app")!;
let status: Status = { state: "checking", current: "", version: null, notes: null, downloaded: 0, total: null, error: null };

async function call<T>(cmd: string): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd);
}

function mock(): Status {
  const state = (new URLSearchParams(location.search).get("state") as Status["state"]) ?? "available";
  return {
    state,
    current: "0.1.0",
    version: "0.2.0",
    notes: "### Changed\n- Faster recognition of short phrases\n- More reliable `ru`/`en` detection\n\n### Added\n- **Update** window",
    downloaded: 3_400_000,
    total: 7_900_000,
    error: state === "error" ? "нет соединения с сервером обновлений" : null,
  };
}

const esc = (s: string) =>
  s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
/** Minimal Markdown for CHANGELOG sections: headings, bullets, `code`, **bold**. */
function notesHtml(md: string): string {
  const inline = (t: string) =>
    esc(t)
      .replace(/`([^`]+)`/g, "<code>$1</code>")
      .replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>");
  const out: string[] = [];
  let list = false;
  for (const raw of md.split("\n")) {
    const line = raw.trimEnd();
    const bullet = /^\s*[-*•]\s+(.*)$/.exec(line);
    if (!bullet && list) {
      out.push("</ul>");
      list = false;
    }
    if (bullet) {
      if (!list) out.push("<ul>");
      list = true;
      out.push(`<li>${inline(bullet[1])}</li>`);
    } else if (/^#{1,6}\s+/.test(line)) {
      out.push(`<h3>${inline(line.replace(/^#{1,6}\s+/, ""))}</h3>`);
    } else if (line.trim()) {
      out.push(`<p>${inline(line)}</p>`);
    }
  }
  if (list) out.push("</ul>");
  return out.join("");
}

const mb = (b: number) => `${(b / 1_048_576).toFixed(1)} МБ`;

function render() {
  const s = status;
  let title = "";
  let sub = "";
  let body = "";
  let actions = "";
  switch (s.state) {
    case "checking":
      title = "Проверяем обновления";
      sub = `<span class="spinner"></span>Связываемся с GitHub…`;
      actions = `<button class="btn" data-a="close">Закрыть</button>`;
      break;
    case "latest":
      title = "У вас последняя версия";
      sub = `Pippo ${esc(s.current)}`;
      actions = `<button class="btn primary" data-a="close">Готово</button>`;
      break;
    case "available":
      title = "Доступно обновление";
      sub = `<span class="ver">Pippo ${esc(s.version ?? "")}</span> · сейчас ${esc(s.current)}`;
      body = s.notes ? `<div class="notes">${notesHtml(s.notes)}</div>` : "";
      actions = `<button class="btn" data-a="later">Позже</button>
        <button class="btn primary" data-a="install">Обновить</button>`;
      break;
    case "downloading": {
      const pct = s.total ? Math.min(100, (s.downloaded / s.total) * 100) : 0;
      title = "Загружаем обновление";
      sub = `Pippo ${esc(s.version ?? "")}`;
      body = `<div class="progress"><div style="width:${s.total ? pct.toFixed(1) : 8}%"></div></div>
        <div class="progress-label">${s.total ? `${mb(s.downloaded)} из ${mb(s.total)} · ${pct.toFixed(0)}%` : mb(s.downloaded)}</div>`;
      break;
    }
    case "installing":
      title = "Устанавливаем…";
      sub = `<span class="spinner"></span>Pippo перезапустится само`;
      break;
    case "error":
      title = "Не получилось";
      sub = esc(s.error ?? "неизвестная ошибка");
      actions = `<button class="btn" data-a="close">Закрыть</button>
        <button class="btn primary" data-a="retry">Повторить</button>`;
      break;
  }
  app.innerHTML = `
    <div class="head">
      <img src="/logo.png" alt="" draggable="false" />
      <div><h1>${title}</h1><div class="sub">${sub}</div></div>
    </div>
    <div class="body">${body}</div>
    <div class="actions">${actions}</div>`;
}

app.addEventListener("click", async (e) => {
  const a = (e.target as HTMLElement).closest<HTMLElement>("[data-a]")?.dataset.a;
  if (!a) return;
  if (!inTauri) return;
  if (a === "close" || a === "later") await call("close_update_window");
  else if (a === "install") {
    status = { ...status, state: "downloading", downloaded: 0, total: null };
    render();
    await call("install_update").catch(() => {});
  } else if (a === "retry") await call("check_updates");
});

async function main() {
  if (!inTauri) {
    status = mock();
    render();
    return;
  }
  const { listen } = await import("@tauri-apps/api/event");
  await listen<Status>("pippo://update", (e) => {
    status = e.payload;
    render();
  });
  status = await call<Status>("get_update_status");
  render();
  const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
  const w = getCurrentWebviewWindow();
  await w.show();
  await w.setFocus();
}

void main();
export {};
