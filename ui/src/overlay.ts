// Recording overlay: live neon sound-wave bars driven by the mic level that Rust
// emits ~60×/s. Everything runs on one requestAnimationFrame loop, which is
// stopped whenever the overlay is hidden (zero idle CPU).

type Phase = "recording" | "transcribing" | "done" | "error" | "hidden";

interface StatePayload {
  phase: Phase;
  message: string | null;
}

const BARS = 36;
const BAR_W = 3;
const GAP = 3.55;
const MAX_H = 44;
const MIN_H = 3;
const COLORS = ["#a855f7", "#ff3dbb", "#ff8a3d", "#22e5d4", "#3b82f6"];
const EXIT_MS = 340; // keep in sync with overlay/mod.rs

const stage = document.getElementById("stage") as HTMLDivElement;
const canvas = document.getElementById("waves") as HTMLCanvasElement;
const messageEl = document.getElementById("message") as HTMLDivElement;
const root = document.documentElement;
const ctx = canvas.getContext("2d")!;

let phase: Phase = "hidden";
let targetLevel = 0; // latest value from Rust
let level = 0; // smoothed (fast attack, slow release)
let lastLevelAt = 0;
let collapse = 0; // 0 = live waves, 1 = transcribing shimmer
let phaseSince = 0;
const heights = new Float32Array(BARS).fill(MIN_H);
let running = false;
let last = 0;
let exitTimer: number | undefined;
const W = 280;
const H = 64;
let dpr = 1;

function resize() {
  // Fixed capsule size (see overlay.css). Measuring layout here is unreliable: the
  // module can run before the stylesheet applies, and the capsule is scaled
  // during its entrance animation.
  dpr = Math.max(1, window.devicePixelRatio || 1);
  canvas.width = Math.round(W * dpr);
  canvas.height = Math.round(H * dpr);
}

function roundedBar(x: number, y: number, w: number, h: number) {
  const r = Math.min(w / 2, h / 2);
  if (typeof ctx.roundRect === "function") {
    ctx.roundRect(x, y, w, h, r);
  } else {
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }
}

function neonGradient(t: number): CanvasGradient {
  // Two colour cycles laid out over 2·W, scrolled by `shift` → seamless motion.
  const shift = (t * 38) % W;
  const g = ctx.createLinearGradient(-shift, 0, 2 * W - shift, 0);
  for (let j = 0; j <= 10; j++) g.addColorStop(j / 10, COLORS[j % COLORS.length]);
  return g;
}

function frame(now: number) {
  if (!running) return;
  const dt = Math.min(0.05, last ? (now - last) / 1000 : 0.016);
  last = now;
  const t = now / 1000;

  // Level envelope: attack ~35 ms, release ~300 ms (frame-rate independent).
  if (now - lastLevelAt > 250) targetLevel *= 0.9; // events stopped → fall back
  const k = targetLevel > level ? 1 - Math.exp(-dt / 0.035) : 1 - Math.exp(-dt / 0.3);
  level += (targetLevel - level) * k;

  const wantCollapse = phase === "transcribing" || phase === "done" ? 1 : 0;
  collapse += (wantCollapse - collapse) * (1 - Math.exp(-dt / 0.12));

  // Glow follows the voice; while transcribing it breathes on its own.
  let glow = level;
  if (phase === "transcribing") glow = 0.22 + 0.14 * (0.5 + 0.5 * Math.sin(t * 4));
  if (phase === "done") glow = 1;
  root.style.setProperty("--lvl", glow.toFixed(3));

  draw(t, dt);
  requestAnimationFrame(frame);
}

function draw(t: number, dt: number) {
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, W, H);

  const total = BARS * BAR_W + (BARS - 1) * GAP;
  const x0 = (W - total) / 2;
  const mid = H / 2;
  // Shimmer head travelling across while transcribing.
  const sweep = ((t - phaseSince) * 0.95) % 1.5 - 0.25;

  ctx.fillStyle = neonGradient(t);
  ctx.shadowColor = "rgba(196, 120, 255, 0.55)";
  ctx.shadowBlur = 8;

  const kRise = 1 - Math.exp(-dt / 0.03);
  const kFall = 1 - Math.exp(-dt / 0.11);

  for (let i = 0; i < BARS; i++) {
    const u = (i + 0.5) / BARS;
    // Live waves: centre-weighted bell × two interfering oscillations.
    const env = 0.3 + 0.7 * Math.pow(Math.sin(Math.PI * u), 1.4);
    const wobble = 0.62 + 0.38 * Math.sin(t * 6.3 + i * 0.77) * Math.cos(t * 2.1 - i * 0.43);
    const breath = (1 - level) * 1.8 * (0.5 + 0.5 * Math.sin(t * 2.4 - i * 0.32));
    const live = MIN_H + breath + (MAX_H - MIN_H) * Math.pow(level, 0.8) * env * wobble;

    // Transcribing: flat line with a bright travelling bump.
    const d = u - sweep;
    const bump = Math.exp(-(d * d) / (2 * 0.075 * 0.075));
    const shimmer = 4 + 13 * bump;

    const target = live * (1 - collapse) + shimmer * collapse;
    heights[i] += (target - heights[i]) * (target > heights[i] ? kRise : kFall);

    const h = Math.max(MIN_H, heights[i]);
    ctx.globalAlpha = 1 - collapse * (0.62 - 0.62 * bump);
    ctx.beginPath();
    roundedBar(x0 + i * (BAR_W + GAP), mid - h / 2, BAR_W, h);
    ctx.fill();
  }
  ctx.globalAlpha = 1;
}

function start() {
  if (running) return;
  running = true;
  last = 0;
  requestAnimationFrame(frame);
}

function setPhase(next: Phase, message: string | null) {
  if (exitTimer !== undefined) {
    clearTimeout(exitTimer);
    exitTimer = undefined;
  }
  if (next === "hidden") {
    stage.classList.remove("enter");
    stage.classList.add("exit");
    exitTimer = window.setTimeout(() => {
      stage.dataset.phase = "hidden";
      stage.classList.remove("exit");
      phase = "hidden";
      running = false;
      root.style.setProperty("--lvl", "0");
    }, EXIT_MS);
    return;
  }

  const appearing = !stage.classList.contains("enter");
  if (appearing) {
    // Fresh entrance: reset the waves and replay the spring.
    heights.fill(MIN_H);
    level = targetLevel = 0;
    collapse = next === "transcribing" ? 1 : 0;
    stage.classList.remove("exit");
    resize();
    void stage.offsetWidth; // commit the start state before transitioning
    stage.classList.add("enter");
  }
  if (next !== phase) phaseSince = performance.now() / 1000;
  phase = next;
  stage.dataset.phase = next;
  messageEl.textContent = message ?? "";
  start();
}

window.addEventListener("resize", resize);
resize();

const inTauri = "__TAURI_INTERNALS__" in window;
if (inTauri) {
  void (async () => {
    const { listen } = await import("@tauri-apps/api/event");
    await listen<StatePayload>("overlay://state", (e) => setPhase(e.payload.phase, e.payload.message));
    await listen<number>("overlay://level", (e) => {
      targetLevel = Math.max(0, Math.min(1, e.payload));
      lastLevelAt = performance.now();
    });
  })();
} else {
  // Browser preview: overlay.html?demo=recording|transcribing|done|error|sequence
  // (`sequence` loops the whole flow — used to record assets/demo.gif). `bg=` sets the page colour.
  const q = new URLSearchParams(location.search);
  const demo = q.get("demo") ?? "recording";
  document.body.style.background = `#${q.get("bg") ?? "1a1a1f"}`;
  if (demo === "sequence") {
    const steps: [Phase, number][] = [["recording", 2800], ["transcribing", 1100], ["done", 700], ["hidden", 900]];
    let i = 0;
    const next = () => {
      const [p, ms] = steps[i++ % steps.length];
      setPhase(p, null);
      setTimeout(next, ms);
    };
    next();
  } else {
    setPhase(demo as Phase, demo === "error" ? "Нет доступа к микрофону" : null);
  }
  setInterval(() => {
    const t = performance.now() / 1000;
    const syllables = Math.max(0, Math.sin(t * 5.1)) * (0.55 + 0.45 * Math.sin(t * 0.9));
    targetLevel = 0.15 + 0.75 * syllables;
    lastLevelAt = performance.now();
  }, 16);
}
