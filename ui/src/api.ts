// Typed bridge to the Rust commands. Outside Tauri (plain `vite` in a browser)
// a mock is used so the UI can be developed and screenshotted without the app.

export type Mode = "toggle" | "pushToTalk";
export type Engine = "local" | "api";
export type PermStatus = "granted" | "denied" | "notDetermined";

export interface Settings {
  hotkey: string;
  mode: Mode;
  microphone: string | null;
  engine: Engine;
  model: string;
  modelAuto: boolean;
  useGpu: boolean;
  language: string;
  prompt: string;
  apiBaseUrl: string;
  apiModel: string;
  autostart: boolean;
  sounds: boolean;
  unloadAfterMin: number;
  pasteMethod: "clipboard" | "type";
  onboardingDone: boolean;
}

export interface AppInfo {
  settings: Settings;
  platform: "macos" | "windows" | "linux";
  version: string;
  defaultHotkey: string;
  hasApiKey: boolean;
  phase: "idle" | "recording" | "processing";
  downloading: string | null;
}

export interface ModelInfo {
  id: string;
  label: string;
  description: string;
  size: number;
  downloaded: boolean;
  recommended: boolean;
}

export interface Mic {
  id: string;
  name: string;
  isDefault: boolean;
}

export interface Perms {
  microphone: PermStatus;
  accessibility: PermStatus;
  needsAccessibility: boolean;
}

export interface Progress {
  id: string;
  downloaded: number;
  total: number;
  status: "downloading" | "verifying" | "done" | "error" | "cancelled";
  error: string | null;
}

interface Api {
  getState(): Promise<AppInfo>;
  updateSettings(patch: Partial<Settings>): Promise<Settings>;
  listMicrophones(): Promise<Mic[]>;
  listModels(): Promise<ModelInfo[]>;
  downloadModel(id: string): Promise<void>;
  cancelDownload(): Promise<void>;
  deleteModel(id: string): Promise<void>;
  setApiKey(key: string): Promise<boolean>;
  getPermissions(): Promise<Perms>;
  requestPermission(kind: string): Promise<void>;
  hotkeyCapture(active: boolean): Promise<void>;
  openLogs(): Promise<void>;
  showWindow(): Promise<void>;
  onDownload(cb: (p: Progress) => void): void;
  onTranscript(cb: (text: string) => void): void;
  onSettings(cb: (s: Settings) => void): void;
}

function tauriApi(): Api {
  const core = import("@tauri-apps/api/core");
  const event = import("@tauri-apps/api/event");
  const call = async <T>(cmd: string, args?: Record<string, unknown>) => (await core).invoke<T>(cmd, args);
  return {
    getState: () => call("get_state"),
    updateSettings: (patch) => call("update_settings", { patch }),
    listMicrophones: () => call("list_microphones"),
    listModels: () => call("list_models"),
    downloadModel: (id) => call("download_model", { id }),
    cancelDownload: () => call("cancel_download"),
    deleteModel: (id) => call("delete_model", { id }),
    setApiKey: (key) => call("set_api_key", { key }),
    getPermissions: () => call("get_permissions"),
    requestPermission: (kind) => call("request_permission", { kind }),
    hotkeyCapture: (active) => call("hotkey_capture", { active }),
    openLogs: () => call("open_logs"),
    showWindow: async () => {
      const { getCurrentWebviewWindow } = await import("@tauri-apps/api/webviewWindow");
      const w = getCurrentWebviewWindow();
      await w.show();
      await w.setFocus();
    },
    onDownload: (cb) => void event.then((m) => m.listen<Progress>("pippo://download", (e) => cb(e.payload))),
    onTranscript: (cb) => void event.then((m) => m.listen<string>("pippo://transcript", (e) => cb(e.payload))),
    onSettings: (cb) => void event.then((m) => m.listen<Settings>("pippo://settings", (e) => cb(e.payload))),
  };
}

function mockApi(): Api {
  const q = new URLSearchParams(location.search);
  const platform = (q.get("platform") as AppInfo["platform"]) ?? "macos";
  const settings: Settings = {
    hotkey: platform === "macos" ? "Alt+Space" : "Ctrl+Shift+Space",
    mode: "toggle",
    microphone: null,
    engine: "local",
    model: "large-v3-turbo",
    modelAuto: true,
    useGpu: true,
    language: "auto",
    prompt: "",
    apiBaseUrl: "https://api.openai.com/v1",
    apiModel: "whisper-1",
    autostart: true,
    sounds: true,
    unloadAfterMin: 2,
    pasteMethod: "clipboard",
    onboardingDone: q.get("view") !== "onboarding",
  };
  const models: ModelInfo[] = [
    { id: "base", label: "Base", description: "Самая быстрая, подходит для слабых машин", size: 147951465, downloaded: false, recommended: false },
    { id: "small", label: "Small", description: "Баланс скорости и качества", size: 487601967, downloaded: true, recommended: false },
    { id: "large-v3-turbo", label: "Large v3 Turbo", description: "Лучшее качество, русский и английский вперемешку", size: 574041195, downloaded: true, recommended: true },
  ];
  let dl: ((p: Progress) => void) | null = null;
  const ok = <T>(v: T) => Promise.resolve(v);
  return {
    getState: () => ok({ settings, platform, version: "0.1.0", defaultHotkey: settings.hotkey, hasApiKey: false, phase: "idle", downloading: null }),
    updateSettings: (patch) => ok(Object.assign(settings, patch)),
    listMicrophones: () => ok([{ id: "a", name: "MacBook Pro Microphone", isDefault: true }, { id: "b", name: "AirPods Pro", isDefault: false }]),
    listModels: () => ok(models),
    downloadModel: async (id) => {
      const m = models.find((x) => x.id === id)!;
      for (let i = 0; i <= 20; i++) {
        await new Promise((r) => setTimeout(r, 120));
        dl?.({ id, downloaded: (m.size * i) / 20, total: m.size, status: "downloading", error: null });
      }
      m.downloaded = true;
      dl?.({ id, downloaded: m.size, total: m.size, status: "done", error: null });
    },
    cancelDownload: () => ok(undefined),
    deleteModel: (id) => ok(void (models.find((x) => x.id === id)!.downloaded = false)),
    setApiKey: (key) => ok(key.length > 0),
    getPermissions: () =>
      ok({
        microphone: q.get("perm") === "none" ? "notDetermined" : "granted",
        accessibility: q.get("perm") === "none" ? "denied" : "granted",
        needsAccessibility: platform === "macos",
      }),
    requestPermission: () => ok(undefined),
    hotkeyCapture: () => ok(undefined),
    openLogs: () => ok(undefined),
    showWindow: () => ok(undefined),
    onDownload: (cb) => void (dl = cb),
    onTranscript: () => {},
    onSettings: () => {},
  };
}

export const api: Api = "__TAURI_INTERNALS__" in window ? tauriApi() : mockApi();
