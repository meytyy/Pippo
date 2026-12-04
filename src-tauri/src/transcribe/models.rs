//! Local Whisper model catalogue + resumable, verified downloads.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context};
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::diag::{GpuKind, Hardware};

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
    /// File an older Pippo downloaded for this id (unquantised). Still used if it
    /// is all that is on disk, until [`file`](Self::file) has been downloaded.
    pub legacy_file: Option<&'static str>,
    pub label: &'static str,
    pub description: &'static str,
}

pub const MODELS: &[ModelSpec] = &[
    ModelSpec {
        id: ModelId::Base,
        file: "ggml-base-q5_1.bin",
        size: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
        legacy_file: Some("ggml-base.bin"),
        label: "Base",
        description: "Самая быстрая и лёгкая, для слабых машин",
    },
    ModelSpec {
        id: ModelId::Small,
        file: "ggml-small-q5_1.bin",
        size: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        legacy_file: Some("ggml-small.bin"),
        label: "Small",
        description: "Баланс скорости и качества, лучший выбор без видеокарты",
    },
    ModelSpec {
        id: ModelId::LargeV3Turbo,
        file: "ggml-large-v3-turbo-q5_0.bin",
        size: 574_041_195,
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        legacy_file: None,
        label: "Large v3 Turbo",
        description: "Лучшее качество, русский и английский вперемешку. Нужна видеокарта",
    },
];

impl ModelId {
    pub fn spec(self) -> &'static ModelSpec {
        // MODELS covers every variant; the fallback is unreachable but avoids a panic path.
        MODELS.iter().find(|m| m.id == self).unwrap_or(&MODELS[0])
    }

    /// Best model for this machine:
    /// - a GPU whisper.cpp can use (Apple Silicon with 8 GB+, or a discrete card
    ///   with 3 GB+ VRAM) → large-v3-turbo;
    /// - an integrated GPU, or a CPU with 4+ physical cores and 8 GB+ RAM → small q5;
    /// - otherwise base q5.
    ///
    /// large-v3-turbo on a CPU takes several seconds per phrase even when ggml is
    /// built right, so it is never recommended without a GPU.
    pub fn recommended_for(hw: &Hardware) -> Self {
        let ram_gb = hw.ram / (1 << 30);
        match hw.usable_gpu().map(|g| (g.kind, g.vram)) {
            Some((GpuKind::AppleSilicon, _)) if ram_gb >= 8 => ModelId::LargeV3Turbo,
            Some((GpuKind::Discrete, vram)) if vram >= 3 << 30 => ModelId::LargeV3Turbo,
            Some(_) => ModelId::Small,
            None if hw.physical_cores >= 4 && ram_gb >= 8 => ModelId::Small,
            None => ModelId::Base,
        }
    }

    /// [`recommended_for`](Self::recommended_for) this machine (detected once).
    pub fn recommended() -> Self {
        static REC: OnceLock<ModelId> = OnceLock::new();
        *REC.get_or_init(|| Self::recommended_for(&Hardware::detect()))
    }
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

    /// File to load for `id`: the current one, else a legacy download.
    pub fn path(&self, id: ModelId) -> PathBuf {
        if !self.has_current(id) {
            if let Some(legacy) = self.legacy_path(id) {
                return legacy;
            }
        }
        self.current_path(id)
    }

    fn current_path(&self, id: ModelId) -> PathBuf {
        self.dir.join(id.spec().file)
    }

    fn has_current(&self, id: ModelId) -> bool {
        std::fs::metadata(self.current_path(id))
            .map(|m| m.len() == id.spec().size)
            .unwrap_or(false)
    }

    /// An older, unquantised download of `id` that is still on disk.
    pub fn legacy_path(&self, id: ModelId) -> Option<PathBuf> {
        let p = self.dir.join(id.spec().legacy_file?);
        std::fs::metadata(&p).is_ok_and(|m| m.len() > 0).then_some(p)
    }

    /// Only the legacy file of `id` is on disk: the current one should be fetched.
    pub fn needs_upgrade(&self, id: ModelId) -> bool {
        !self.has_current(id) && self.legacy_path(id).is_some()
    }

    /// Deletes the legacy file of `id` once the current one is in place.
    pub fn remove_legacy(&self, id: ModelId) {
        if self.has_current(id) {
            if let Some(p) = self.legacy_path(id) {
                match std::fs::remove_file(&p) {
                    Ok(()) => tracing::info!("removed legacy model {}", p.display()),
                    Err(e) => tracing::warn!("remove legacy model: {e}"),
                }
            }
        }
    }

    pub fn is_downloaded(&self, id: ModelId) -> bool {
        self.has_current(id) || self.legacy_path(id).is_some()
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
        let p = self.current_path(id);
        if p.exists() {
            std::fs::remove_file(&p).context("delete model")?;
        }
        let _ = std::fs::remove_file(part_path(&p));
        if let Some(legacy) = self.legacy_path(id) {
            std::fs::remove_file(&legacy).context("delete model")?;
        }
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
        let final_path = self.current_path(id);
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
