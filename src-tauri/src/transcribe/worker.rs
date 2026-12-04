//! whisper.cpp in a separate, short-lived process.
//!
//! ggml keeps global state for the life of a process: the backend registry, the
//! Metal device with its compiled shaders, the Vulkan instance and driver DLLs,
//! whisper.cpp's caches. Dropping a model frees the weights but not that (~35-90 MB
//! measured). So the model lives in a worker — the same executable started with
//! [`WORKER_ARG`] — that is spawned when a recording starts and simply exits when
//! the model is unloaded: the OS takes back every byte, GPU driver memory
//! included. A GPU driver crash takes down the worker, not Pippo.
//!
//! Protocol over the worker's stdin/stdout, one frame per message:
//! `u32 LE header length · JSON header · u32 LE payload length · payload`
//! where the payload is 16 kHz mono f32 LE audio (requests) or empty.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Instant,
};

use anyhow::{anyhow, bail, Context};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::{local::LocalWhisper, TranscribeOptions};

/// Command-line flag that turns the executable into a worker.
pub const WORKER_ARG: &str = "--whisper-worker";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Request {
    Load { model: PathBuf, gpu: bool },
    Detect,
    Transcribe { language: Option<String>, prompt: Option<String> },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Response {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prob: Option<f32>,
}

fn write_frame(w: &mut impl Write, header: &impl Serialize, audio: &[f32]) -> std::io::Result<()> {
    let h = serde_json::to_vec(header).map_err(std::io::Error::other)?;
    w.write_all(&(h.len() as u32).to_le_bytes())?;
    w.write_all(&h)?;
    w.write_all(&((audio.len() * 4) as u32).to_le_bytes())?;
    // f32 → LE bytes in chunks (no 2 MB temporary for a 30 s clip).
    let mut buf = Vec::with_capacity(16 * 1024);
    for chunk in audio.chunks(4096) {
        buf.clear();
        for s in chunk {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        w.write_all(&buf)?;
    }
    w.flush()
}

fn read_frame<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> std::io::Result<(T, Vec<f32>)> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let mut h = vec![0u8; u32::from_le_bytes(len) as usize];
    r.read_exact(&mut h)?;
    let header = serde_json::from_slice(&h).map_err(std::io::Error::other)?;
    r.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n % 4 != 0 || n > 64 << 20 {
        return Err(std::io::Error::other("bad audio payload"));
    }
    let mut bytes = vec![0u8; n];
    r.read_exact(&mut bytes)?;
    let audio = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    Ok((header, audio))
}

// ---------------------------------------------------------------------------
// Worker side
// ---------------------------------------------------------------------------

/// If this process was started as a worker, serves requests until stdin closes
/// and exits. Call first thing in `main` (before any UI is created).
pub fn run_if_worker() {
    if !std::env::args().any(|a| a == WORKER_ARG) {
        return;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("PIPPO_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,whisper_rs=warn,ggml=warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .init();
    whisper_rs::install_logging_hooks();
    let code = match serve() {
        Ok(()) => 0,
        Err(e) => {
            tracing::error!("worker: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn serve() -> anyhow::Result<()> {
    let whisper = LocalWhisper::default();
    let mut model: Option<PathBuf> = None;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    loop {
        let (req, audio): (Request, Vec<f32>) = match read_frame(&mut stdin) {
            Ok(v) => v,
            // The app closed our stdin (unload / quit): done.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e).context("read request"),
        };
        let resp = match handle(&whisper, &mut model, req, &audio) {
            Ok(r) => r,
            Err(e) => Response {
                ok: false,
                error: Some(format!("{e:#}")),
                ..Default::default()
            },
        };
        write_frame(&mut stdout, &resp, &[]).context("write response")?;
    }
}

fn handle(whisper: &LocalWhisper, model: &mut Option<PathBuf>, req: Request, audio: &[f32]) -> anyhow::Result<Response> {
    let ok = Response { ok: true, ..Default::default() };
    match req {
        Request::Load { model: path, gpu } => {
            whisper.set_use_gpu(gpu);
            whisper.ensure_loaded(&path)?;
            *model = Some(path);
            Ok(ok)
        }
        Request::Detect => {
            let path = model.as_deref().ok_or_else(|| anyhow!("no model loaded"))?;
            let found = whisper.detect_language(path, audio)?;
            Ok(Response {
                lang: found.map(|(l, _)| l.to_string()),
                prob: found.map(|(_, p)| p),
                ..ok
            })
        }
        Request::Transcribe { language, prompt } => {
            let path = model.as_deref().ok_or_else(|| anyhow!("no model loaded"))?;
            let text = whisper.transcribe_with(path, audio, &TranscribeOptions { language, prompt })?;
            Ok(Response { text: Some(text), ..ok })
        }
    }
}

// ---------------------------------------------------------------------------
// App side
// ---------------------------------------------------------------------------

struct Running {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    model: Option<PathBuf>,
    gpu: bool,
}

impl Running {
    fn call(&mut self, req: &Request, audio: &[f32]) -> anyhow::Result<Response> {
        write_frame(&mut self.stdin, req, audio)
            .and_then(|()| read_frame::<Response>(&mut self.stdout).map(|(r, _)| r))
            .map_err(|e| anyhow!(WorkerDied(format!("{e}"))))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Closing stdin ends the worker; make sure it is gone either way.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The worker process exited or the pipe broke (as opposed to a whisper error).
#[derive(Debug)]
struct WorkerDied(String);

impl std::fmt::Display for WorkerDied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "процесс распознавания завершился ({})", self.0)
    }
}

impl std::error::Error for WorkerDied {}

/// Client for the worker process; same surface as [`LocalWhisper`].
#[derive(Default)]
pub struct WhisperWorker {
    running: Mutex<Option<Running>>,
    /// Bumped on every use; the idle-unload timer only fires if it is unchanged.
    generation: AtomicU64,
    cpu_only: AtomicBool,
    /// The GPU crashed the worker once: stay on the CPU for this session.
    gpu_failed: AtomicBool,
}

impl WhisperWorker {
    pub fn touch(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn set_use_gpu(&self, on: bool) {
        self.cpu_only.store(!on, Ordering::SeqCst);
    }

    fn gpu(&self) -> bool {
        !self.cpu_only.load(Ordering::SeqCst) && !self.gpu_failed.load(Ordering::SeqCst)
    }

    pub fn is_loaded(&self) -> bool {
        self.running.try_lock().map(|g| g.is_some()).unwrap_or(true)
    }

    /// Ends the worker process: all of its memory goes back to the OS.
    pub fn unload(&self) {
        if let Some(mut guard) = self.running.try_lock() {
            if guard.take().is_some() {
                tracing::info!("whisper worker stopped, model unloaded");
            }
        }
    }

    /// Starts the worker and loads `path` (if not already). Blocks; call off the UI thread.
    pub fn ensure_loaded(&self, path: &Path) -> anyhow::Result<()> {
        let mut guard = self.running.lock();
        self.with_retry(&mut guard, path, |_| Ok(Response { ok: true, ..Default::default() }))
            .map(|_| ())
    }

    pub fn detect_language(&self, path: &Path, audio: &[f32]) -> anyhow::Result<Option<(&'static str, f32)>> {
        let clip = &audio[..audio.len().min(super::local::PROBE_SAMPLES)];
        let mut guard = self.running.lock();
        let resp = self.with_retry(&mut guard, path, |w| w.call(&Request::Detect, clip))?;
        // Map back to whisper's static language table.
        Ok(resp
            .lang
            .filter(|l| !l.contains('\0'))
            .and_then(|l| whisper_rs::get_lang_id(&l))
            .and_then(whisper_rs::get_lang_str)
            .map(|l| (l, resp.prob.unwrap_or(0.0))))
    }

    pub fn transcribe_with(&self, path: &Path, audio: &[f32], opts: &TranscribeOptions) -> anyhow::Result<String> {
        let req = Request::Transcribe {
            language: opts.language.clone(),
            prompt: opts.prompt.clone(),
        };
        let mut guard = self.running.lock();
        let resp = self.with_retry(&mut guard, path, |w| w.call(&req, audio))?;
        Ok(resp.text.unwrap_or_default())
    }

    /// Runs `f` on a worker with `path` loaded. If the worker dies (not a mere
    /// whisper error), it is restarted once — on the CPU if it was using the GPU.
    fn with_retry(
        &self,
        slot: &mut Option<Running>,
        path: &Path,
        f: impl Fn(&mut Running) -> anyhow::Result<Response>,
    ) -> anyhow::Result<Response> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = self.ready(slot, path).and_then(&f);
            let result = result.and_then(|r| if r.ok { Ok(r) } else { Err(anyhow!(r.error.unwrap_or_default())) });
            match result {
                Err(e) if attempt == 1 && e.downcast_ref::<WorkerDied>().is_some() => {
                    let was_gpu = slot.as_ref().map(|w| w.gpu).unwrap_or(false);
                    *slot = None;
                    if was_gpu {
                        self.gpu_failed.store(true, Ordering::SeqCst);
                        tracing::warn!("{e:#}; restarting it on the CPU");
                    } else {
                        tracing::warn!("{e:#}; restarting it");
                    }
                }
                other => return other,
            }
        }
    }

    /// A running worker with `path` loaded (spawning / loading as needed).
    fn ready<'a>(&self, slot: &'a mut Option<Running>, path: &Path) -> anyhow::Result<&'a mut Running> {
        let gpu = self.gpu();
        if slot.as_ref().is_some_and(|w| w.gpu != gpu) {
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(spawn(gpu)?);
        }
        let w = slot.as_mut().ok_or_else(|| anyhow!("worker not running"))?;
        if w.model.as_deref() != Some(path) {
            let started = Instant::now();
            let resp = w.call(&Request::Load { model: path.to_path_buf(), gpu }, &[])?;
            if !resp.ok {
                bail!(resp.error.unwrap_or_else(|| "не удалось загрузить модель".into()));
            }
            w.model = Some(path.to_path_buf());
            tracing::info!(
                "worker loaded {} in {:?}",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("?"),
                started.elapsed()
            );
        }
        Ok(w)
    }
}

fn spawn(gpu: bool) -> anyhow::Result<Running> {
    let exe = std::env::current_exe().context("current exe")?;
    let started = Instant::now();
    let mut cmd = Command::new(exe);
    cmd.arg(WORKER_ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().context("не удалось запустить процесс распознавания")?;
    let stdin = child.stdin.take().ok_or_else(|| anyhow!("worker stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("worker stdout"))?;
    if let Some(stderr) = child.stderr.take() {
        // Worker log lines → our log.
        let _ = std::thread::Builder::new().name("whisper-worker-log".into()).spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let line = line.trim();
                let (level, msg) = line.split_once(' ').unwrap_or(("", line));
                match level {
                    "WARN" | "ERROR" => tracing::warn!("[worker] {}", msg.trim_start()),
                    "INFO" | "DEBUG" | "TRACE" => tracing::info!("[worker] {}", msg.trim_start()),
                    _ if !line.is_empty() => tracing::info!("[worker] {line}"),
                    _ => {}
                }
            }
        });
    }
    tracing::info!("whisper worker started (pid {}, gpu {gpu}) in {:?}", child.id(), started.elapsed());
    Ok(Running {
        child,
        stdin,
        stdout,
        model: None,
        gpu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip() {
        let audio: Vec<f32> = (0..10_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut buf = Vec::new();
        let req = Request::Transcribe {
            language: Some("ru".into()),
            prompt: None,
        };
        write_frame(&mut buf, &req, &audio).unwrap();
        let (back, got): (Request, Vec<f32>) = read_frame(&mut buf.as_slice()).unwrap();
        assert!(matches!(back, Request::Transcribe { language: Some(ref l), .. } if l == "ru"));
        assert_eq!(got, audio);
    }
}
