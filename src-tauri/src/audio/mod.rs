//! Microphone capture with cpal.
//!
//! The input stream only exists while recording: `start()` spawns a dedicated
//! thread that owns the (non-`Send`) cpal stream, `stop()` tears it down and
//! returns the captured mono samples. While idle there are no audio threads and
//! the OS microphone indicator is off.

pub mod dsp;

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc, Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

use anyhow::{anyhow, Context};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    FromSample, Sample, SampleFormat, SizedSample,
};
use parking_lot::Mutex;
use serde::Serialize;

/// Hard cap so a forgotten recording cannot eat all RAM (10 minutes @ 48 kHz).
const MAX_SECONDS: usize = 600;
/// Level updates sent to the overlay (~60 fps).
const LEVEL_INTERVAL: Duration = Duration::from_millis(16);

pub struct Captured {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct MicInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

struct Active {
    stop_tx: mpsc::Sender<()>,
    join: JoinHandle<anyhow::Result<Captured>>,
    buffer: Arc<Mutex<Vec<f32>>>,
    sample_rate: u32,
}

#[derive(Default)]
pub struct Recorder {
    active: Mutex<Option<Active>>,
}

impl Recorder {
    pub fn is_recording(&self) -> bool {
        self.active.lock().is_some()
    }

    /// Opens the input device and starts capturing. `on_level` is called from the
    /// recorder thread ~60×/s with a perceptual 0..1 loudness value.
    pub fn start<F>(&self, device_id: Option<String>, on_level: F) -> anyhow::Result<()>
    where
        F: Fn(f32) + Send + 'static,
    {
        let mut slot = self.active.lock();
        if slot.is_some() {
            return Err(anyhow!("already recording"));
        }
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<anyhow::Result<u32>>(1);
        let buffer: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
        let thread_buffer = buffer.clone();

        let join = std::thread::Builder::new()
            .name("pippo-audio".into())
            .spawn(move || capture_thread(device_id, thread_buffer, stop_rx, ready_tx, on_level))
            .context("spawn audio thread")?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(sample_rate)) => {
                *slot = Some(Active {
                    stop_tx,
                    join,
                    buffer,
                    sample_rate,
                });
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                let _ = stop_tx.send(());
                Err(anyhow!("микрофон не отвечает"))
            }
        }
    }

    /// Copy of the first `max_seconds` recorded so far (for the language probe).
    pub fn snapshot(&self, max_seconds: f32) -> Option<Captured> {
        let slot = self.active.lock();
        let active = slot.as_ref()?;
        let buf = active.buffer.lock();
        let n = buf.len().min((max_seconds * active.sample_rate as f32) as usize);
        Some(Captured {
            samples: buf[..n].to_vec(),
            sample_rate: active.sample_rate,
        })
    }

    /// Stops capture and returns everything recorded so far.
    pub fn stop(&self) -> anyhow::Result<Captured> {
        let active = self.active.lock().take().ok_or_else(|| anyhow!("not recording"))?;
        let _ = active.stop_tx.send(());
        active
            .join
            .join()
            .map_err(|_| anyhow!("audio thread panicked"))?
    }
}

fn find_device(host: &cpal::Host, id: Option<&str>) -> anyhow::Result<cpal::Device> {
    if let Some(id) = id {
        match id.parse::<cpal::DeviceId>() {
            Ok(parsed) => {
                if let Some(dev) = host.device_by_id(&parsed) {
                    return Ok(dev);
                }
                tracing::warn!("microphone {id} not found, falling back to default");
            }
            Err(e) => tracing::warn!("bad microphone id {id}: {e:?}"),
        }
    }
    host.default_input_device()
        .ok_or_else(|| anyhow!("микрофон не найден"))
}

fn capture_thread<F>(
    device_id: Option<String>,
    buffer: Arc<Mutex<Vec<f32>>>,
    stop_rx: mpsc::Receiver<()>,
    ready_tx: mpsc::SyncSender<anyhow::Result<u32>>,
    on_level: F,
) -> anyhow::Result<Captured>
where
    F: Fn(f32) + Send + 'static,
{
    // Peak RMS since the last level tick, stored as f32 bits.
    let level_bits = Arc::new(AtomicU32::new(0));

    let opened = open_stream(device_id.as_deref(), buffer.clone(), level_bits.clone());
    let (stream, sample_rate) = match opened {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = ready_tx.send(Err(e));
            return Err(anyhow!(msg));
        }
    };
    if let Err(e) = stream.play() {
        let err = anyhow!("не удалось запустить микрофон: {e}");
        let _ = ready_tx.send(Err(anyhow!("{err}")));
        return Err(err);
    }
    let _ = ready_tx.send(Ok(sample_rate));
    tracing::info!("recording started at {sample_rate} Hz");

    // Until stop is requested (or the controller goes away), tick the level meter.
    while let Err(mpsc::RecvTimeoutError::Timeout) = stop_rx.recv_timeout(LEVEL_INTERVAL) {
        let rms = f32::from_bits(level_bits.swap(0, Ordering::Relaxed));
        on_level(perceptual_level(rms));
    }
    drop(stream);
    let samples = std::mem::take(&mut *buffer.lock());
    tracing::info!(
        "recording stopped: {:.2}s",
        samples.len() as f32 / sample_rate.max(1) as f32
    );
    Ok(Captured {
        samples,
        sample_rate,
    })
}

/// RMS → 0..1 on a dB scale (-55 dBFS = silent, -10 dBFS = full).
fn perceptual_level(rms: f32) -> f32 {
    if rms <= 1e-7 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db + 55.0) / 45.0).clamp(0.0, 1.0)
}

fn open_stream(
    device_id: Option<&str>,
    buffer: Arc<Mutex<Vec<f32>>>,
    level_bits: Arc<AtomicU32>,
) -> anyhow::Result<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let device = find_device(&host, device_id)?;
    if let Ok(desc) = device.description() {
        tracing::info!("input device: {}", desc.name());
    }
    let supported = device
        .default_input_config()
        .map_err(|e| anyhow!("микрофон недоступен: {e}"))?;
    let sample_rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.config();
    let max_samples = sample_rate as usize * MAX_SECONDS;
    buffer.lock().reserve(sample_rate as usize * 30);

    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &config, channels, max_samples, buffer, level_bits),
        SampleFormat::I16 => build::<i16>(&device, &config, channels, max_samples, buffer, level_bits),
        SampleFormat::U16 => build::<u16>(&device, &config, channels, max_samples, buffer, level_bits),
        SampleFormat::I32 => build::<i32>(&device, &config, channels, max_samples, buffer, level_bits),
        SampleFormat::I8 => build::<i8>(&device, &config, channels, max_samples, buffer, level_bits),
        SampleFormat::U8 => build::<u8>(&device, &config, channels, max_samples, buffer, level_bits),
        SampleFormat::F64 => build::<f64>(&device, &config, channels, max_samples, buffer, level_bits),
        other => return Err(anyhow!("неподдерживаемый формат микрофона: {other}")),
    }?;
    Ok((stream, sample_rate))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    max_samples: usize,
    buffer: Arc<Mutex<Vec<f32>>>,
    level_bits: Arc<AtomicU32>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = channels.max(1);
    let err_fn = |e: cpal::Error| tracing::warn!("audio stream error: {e}");
    let stream = device
        .build_input_stream(
            *config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mut sum_sq = 0.0f32;
                let mut frames = 0usize;
                {
                    let mut buf = buffer.lock();
                    for frame in data.chunks(channels) {
                        // Downmix to mono.
                        let mut acc = 0.0f32;
                        for s in frame {
                            acc += f32::from_sample(*s);
                        }
                        let m = acc / frame.len() as f32;
                        sum_sq += m * m;
                        frames += 1;
                        if buf.len() < max_samples {
                            buf.push(m);
                        }
                    }
                }
                if frames > 0 {
                    let rms = (sum_sq / frames as f32).sqrt();
                    // For non-negative floats the bit patterns order like the values.
                    level_bits.fetch_max(rms.to_bits(), Ordering::Relaxed);
                }
            },
            err_fn,
            None,
        )
        .map_err(map_build_error)?;
    Ok(stream)
}

fn map_build_error(e: cpal::Error) -> anyhow::Error {
    match e.kind() {
        cpal::ErrorKind::PermissionDenied => anyhow!(if cfg!(windows) {
            "Нет доступа к микрофону. Откройте Параметры → Конфиденциальность → Микрофон"
        } else {
            "Нет доступа к микрофону. Разрешите его в Системных настройках"
        }),
        cpal::ErrorKind::DeviceBusy => anyhow!("микрофон занят другим приложением"),
        cpal::ErrorKind::DeviceNotAvailable => anyhow!("микрофон отключён"),
        _ => anyhow!("не удалось открыть микрофон: {e}"),
    }
}

pub fn list_microphones() -> Vec<MicInfo> {
    let host = cpal::default_host();
    let default_id = host
        .default_input_device()
        .and_then(|d| d.id().ok())
        .map(|id| id.to_string());
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let name = d
                .description()
                .map(|desc| desc.name().to_string())
                .unwrap_or_else(|_| id.clone());
            Some(MicInfo {
                is_default: default_id.as_deref() == Some(id.as_str()),
                id,
                name,
            })
        })
        .collect()
}
