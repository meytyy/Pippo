//! Local Whisper model catalogue + resumable, verified downloads.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context};
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HF_BASE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModelId {
    #[serde(rename = "base")]
    Base,
    #[serde(rename = "small")]
    Small,
    #[serde(rename = "large-v3-turbo")]
    LargeV3Turbo,
}

pub struct ModelSpec {
    pub id: ModelId,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: ModelId::Base,
        file: "ggml-base.bin",
        size: 147_951_465,
        sha256: "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe",
        label: "Base",
        description: "Самая быстрая, подходит для слабых машин",
    },
    ModelSpec {
        id: ModelId::Small,
        file: "ggml-small.bin",
        size: 487_601_967,
        sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
        label: "Small",
        description: "Баланс скорости и качества",
    },
    ModelSpec {
        id: ModelId::LargeV3Turbo,
        file: "ggml-large-v3-turbo-q5_0.bin",
        size: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        label: "Large v3 Turbo",
        description: "Лучшее качество, русский и английский вперемешку",
    },
];

impl ModelId {
    pub fn spec(self) -> &'static ModelSpec {
        // MODELS covers every variant; the fallback is unreachable but avoids a panic path.
        MODELS.iter().find(|m| m.id == self).unwrap_or(&MODELS[0])
    }

    /// `large-v3-turbo` when the machine can run it fast, otherwise `small`.
    pub fn recommended() -> Self {
        let ram_gb = total_ram_bytes() / (1024 * 1024 * 1024);
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let fast_gpu = cfg!(all(target_os = "macos", target_arch = "aarch64"))
            || cfg!(any(feature = "cuda", feature = "vulkan"));
        // GPU with 8 GB+, or a strong CPU (turbo on CPU needs many cores to feel fast).
        if (fast_gpu && ram_gb >= 8) || (ram_gb >= 16 && cores >= 12) {
            ModelId::LargeV3Turbo
        } else {
            ModelId::Small
        }
    }
}

#[cfg(target_os = "macos")]
fn total_ram_bytes() -> u64 {
    extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            oldp: *mut std::ffi::c_void,
            oldlenp: *mut usize,
            newp: *mut std::ffi::c_void,
            newlen: usize,
        ) -> std::ffi::c_int;
    }
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: valid NUL-terminated name, output buffer sized for u64.
    let rc = unsafe {
        sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut value as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 {
        value
    } else {
        8 << 30
    }
}

#[cfg(windows)]
fn total_ram_bytes() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: struct initialised with the correct dwLength.
    if unsafe { GlobalMemoryStatusEx(&mut st) }.is_ok() {
        st.ullTotalPhys
    } else {
        8 << 30
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn total_ram_bytes() -> u64 {
    8 << 30
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: ModelId,
    pub label: &'static str,
    pub description: &'static str,
    pub size: u64,
    pub downloaded: bool,
    pub recommended: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub id: ModelId,
    pub downloaded: u64,
    pub total: u64,
    /// "downloading" | "verifying" | "done" | "error" | "cancelled"
    pub status: &'static str,
    pub error: Option<String>,
}

pub struct ModelManager {
    dir: PathBuf,
    active: Mutex<Option<ModelId>>,
    cancel: AtomicBool,
}

impl ModelManager {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            active: Mutex::new(None),
            cancel: AtomicBool::new(false),
        }
    }

    pub fn path(&self, id: ModelId) -> PathBuf {
        self.dir.join(id.spec().file)
    }

    pub fn is_downloaded(&self, id: ModelId) -> bool {
        std::fs::metadata(self.path(id))
            .map(|m| m.len() == id.spec().size)
            .unwrap_or(false)
    }

    pub fn list(&self) -> Vec<ModelInfo> {
        let rec = ModelId::recommended();
        MODELS
            .iter()
            .map(|m| ModelInfo {
                id: m.id,
                label: m.label,
                description: m.description,
                size: m.size,
                downloaded: self.is_downloaded(m.id),
                recommended: m.id == rec,
            })
            .collect()
    }

    pub fn downloading(&self) -> Option<ModelId> {
        *self.active.lock()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn delete(&self, id: ModelId) -> anyhow::Result<()> {
        let p = self.path(id);
        if p.exists() {
            std::fs::remove_file(&p).context("delete model")?;
        }
        let _ = std::fs::remove_file(part_path(&p));
        Ok(())
    }

    /// Downloads (resuming a previous partial file if present) and verifies SHA-256.
    pub async fn download<F>(&self, id: ModelId, mut progress: F) -> anyhow::Result<()>
    where
        F: FnMut(DownloadProgress),
    {
        {
            let mut active = self.active.lock();
            if let Some(cur) = *active {
                return Err(anyhow!("уже скачивается {}", cur.spec().label));
            }
            *active = Some(id);
        }
        self.cancel.store(false, Ordering::SeqCst);
        let result = self.download_inner(id, &mut progress).await;
        *self.active.lock() = None;

        let spec = id.spec();
        match &result {
            Ok(()) => progress(DownloadProgress {
                id,
                downloaded: spec.size,
                total: spec.size,
                status: "done",
                error: None,
            }),
            Err(e) => {
                let cancelled = self.cancel.load(Ordering::SeqCst);
                progress(DownloadProgress {
                    id,
                    downloaded: 0,
                    total: spec.size,
                    status: if cancelled { "cancelled" } else { "error" },
                    error: (!cancelled).then(|| format!("{e:#}")),
                })
            }
        }
        result
    }

    async fn download_inner<F>(&self, id: ModelId, progress: &mut F) -> anyhow::Result<()>
    where
        F: FnMut(DownloadProgress),
    {
        let spec = id.spec();
        tokio::fs::create_dir_all(&self.dir).await.context("create models dir")?;
        let final_path = self.path(id);
        let part = part_path(&final_path);

        // Resume: hash what we already have so the final digest covers the whole file.
        let mut hasher = Sha256::new();
        let mut have: u64 = 0;
        if let Ok(mut existing) = tokio::fs::File::open(&part).await {
            let len = existing.metadata().await.map(|m| m.len()).unwrap_or(0);
            if len > 0 && len < spec.size {
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    let n = existing.read(&mut buf).await.context("read partial model")?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                    have += n as u64;
                }
            }
        }
        if have == 0 {
            let _ = tokio::fs::remove_file(&part).await;
        }

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .user_agent(concat!("Pippo/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let url = format!("{HF_BASE}/{}", spec.file);
        let mut req = client.get(&url);
        if have > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={have}-"));
        }
        let resp = req.send().await.context("нет соединения с сервером моделей")?;
        let status = resp.status();
        if have > 0 && status != reqwest::StatusCode::PARTIAL_CONTENT {
            // Server ignored the range: start over.
            hasher = Sha256::new();
            have = 0;
        }
        if !status.is_success() {
            return Err(anyhow!("сервер моделей ответил {status}"));
        }

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(have > 0)
            .truncate(have == 0)
            .open(&part)
            .await
            .context("open model file")?;

        let mut stream = resp.bytes_stream();
        let mut downloaded = have;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        while let Some(chunk) = stream.next().await {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(anyhow!("cancelled"));
            }
            let chunk = chunk.context("обрыв загрузки")?;
            file.write_all(&chunk).await.context("запись на диск")?;
            hasher.update(&chunk);
            downloaded += chunk.len() as u64;
            if last_emit.elapsed() >= Duration::from_millis(100) {
                last_emit = Instant::now();
                progress(DownloadProgress {
                    id,
                    downloaded,
                    total: spec.size,
                    status: "downloading",
                    error: None,
                });
            }
        }
        file.flush().await?;
        drop(file);

        progress(DownloadProgress {
            id,
            downloaded,
            total: spec.size,
            status: "verifying",
            error: None,
        });
        let digest = hex(&hasher.finalize());
        if downloaded != spec.size || digest != spec.sha256 {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(anyhow!("файл модели повреждён, попробуйте ещё раз"));
        }
        tokio::fs::rename(&part, &final_path).await.context("finalise model")?;
        tracing::info!("model {} downloaded", spec.file);
        Ok(())
    }
}

fn part_path(p: &Path) -> PathBuf {
    p.with_extension("bin.part")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
