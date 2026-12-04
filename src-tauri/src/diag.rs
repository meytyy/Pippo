//! Runtime diagnostics shared by the app (startup log) and the `bench` tool:
//! which whisper.cpp backend is used, which CPU features ggml was compiled with
//! (vs. what the CPU supports), thread counts and process memory.

use std::ffi::CStr;

use whisper_rs_sys as sys;

/// Everything worth knowing when transcription is unexpectedly slow.
#[derive(Debug, Clone)]
pub struct SystemReport {
    /// Device whisper.cpp runs on: the first GPU ggml knows about, else "CPU".
    pub backend: String,
    /// All ggml devices, "name (description)".
    pub devices: Vec<String>,
    /// SIMD features compiled into ggml's CPU backend.
    pub ggml_cpu_features: Vec<&'static str>,
    /// SIMD features this CPU supports (x86 only; empty elsewhere).
    pub cpu_supports: Vec<&'static str>,
    pub physical_cores: usize,
    pub logical_cores: usize,
    /// Threads Pippo gives whisper.cpp.
    pub threads: usize,
    pub whisper_system_info: &'static str,
}

impl SystemReport {
    pub fn collect(threads: usize) -> Self {
        let mut devices = Vec::new();
        let mut gpu = None;
        // SAFETY: plain C getters; returned strings are static for the device's lifetime
        // (devices live as long as the process: ggml's registry is never torn down).
        unsafe {
            for i in 0..sys::ggml_backend_dev_count() {
                let dev = sys::ggml_backend_dev_get(i);
                if dev.is_null() {
                    continue;
                }
                let name = cstr(sys::ggml_backend_dev_name(dev));
                let desc = cstr(sys::ggml_backend_dev_description(dev));
                let kind = sys::ggml_backend_dev_type(dev) as u32;
                let kind_str = match kind {
                    0 => "CPU",
                    1 => "GPU",
                    2 => "iGPU",
                    _ => "ACCEL",
                };
                if gpu.is_none() && (kind == 1 || kind == 2) {
                    gpu = Some(format!("{} ({desc})", backend_family(&name)));
                }
                devices.push(format!("{kind_str}: {name} ({desc})"));
            }
        }
        Self {
            backend: match gpu {
                Some(_) if std::env::var_os("PIPPO_FORCE_CPU").is_some() => "CPU (PIPPO_FORCE_CPU)".into(),
                Some(g) => g,
                None => "CPU".into(),
            },
            devices,
            ggml_cpu_features: ggml_cpu_features(),
            cpu_supports: cpu_supports(),
            physical_cores: physical_cores(),
            logical_cores: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            threads,
            whisper_system_info: whisper_rs::print_system_info(),
        }
    }

    /// x86 SIMD the CPU has but ggml was built without (the "10× slower" case).
    pub fn missing_simd(&self) -> Vec<&'static str> {
        self.cpu_supports
            .iter()
            .copied()
            .filter(|f| !self.ggml_cpu_features.contains(f))
            .collect()
    }

    pub fn log(&self) {
        tracing::info!(
            "whisper backend: {} | devices: [{}]",
            self.backend,
            self.devices.join("; ")
        );
        tracing::info!(
            "cpu: {} physical / {} logical cores, whisper threads {} | ggml built with [{}] | cpu supports [{}]",
            self.physical_cores,
            self.logical_cores,
            self.threads,
            self.ggml_cpu_features.join(" "),
            self.cpu_supports.join(" ")
        );
        let missing = self.missing_simd();
        if !missing.is_empty() {
            tracing::warn!("ggml was built WITHOUT {missing:?} although this CPU supports it: CPU inference will be slow");
        }
        tracing::info!("whisper.cpp: {}", self.whisper_system_info.trim());
    }
}

unsafe fn cstr(p: *const std::os::raw::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

fn backend_family(dev_name: &str) -> &'static str {
    let n = dev_name.to_ascii_lowercase();
    if n.starts_with("metal") || n.starts_with("mtl") {
        "Metal"
    } else if n.starts_with("vulkan") {
        "Vulkan"
    } else if n.starts_with("cuda") {
        "CUDA"
    } else {
        "GPU"
    }
}

fn ggml_cpu_features() -> Vec<&'static str> {
    let mut out = Vec::new();
    // SAFETY: argument-less C getters.
    unsafe {
        let checks: &[(&'static str, unsafe extern "C" fn() -> std::os::raw::c_int)] = &[
            ("SSE3", sys::ggml_cpu_has_sse3),
            ("AVX", sys::ggml_cpu_has_avx),
            ("AVX2", sys::ggml_cpu_has_avx2),
            ("FMA", sys::ggml_cpu_has_fma),
            ("F16C", sys::ggml_cpu_has_f16c),
            ("AVX512", sys::ggml_cpu_has_avx512),
            ("AVX_VNNI", sys::ggml_cpu_has_avx_vnni),
            ("NEON", sys::ggml_cpu_has_neon),
            ("ARM_FMA", sys::ggml_cpu_has_arm_fma),
            ("FP16_VA", sys::ggml_cpu_has_fp16_va),
            ("DOTPROD", sys::ggml_cpu_has_dotprod),
        ];
        for (name, f) in checks {
            if f() != 0 {
                out.push(*name);
            }
        }
    }
    out
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
fn cpu_supports() -> Vec<&'static str> {
    let mut out = Vec::new();
    macro_rules! check {
        ($($feat:tt => $name:expr),*) => {
            $( if std::arch::is_x86_feature_detected!($feat) { out.push($name); } )*
        };
    }
    check!("sse3" => "SSE3", "avx" => "AVX", "avx2" => "AVX2", "fma" => "FMA", "f16c" => "F16C", "avx512f" => "AVX512");
    out
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
fn cpu_supports() -> Vec<&'static str> {
    Vec::new()
}

/// Physical CPU cores (performance cores on Apple Silicon).
#[cfg(target_os = "macos")]
pub fn physical_cores() -> usize {
    fn sysctl_u32(name: &CStr) -> Option<u32> {
        let mut v: u32 = 0;
        let mut len = std::mem::size_of::<u32>();
        // SAFETY: valid NUL-terminated name and an output buffer of the stated size.
        let rc = unsafe { libc::sysctlbyname(name.as_ptr(), (&mut v as *mut u32).cast(), &mut len, std::ptr::null_mut(), 0) };
        (rc == 0 && v > 0).then_some(v)
    }
    sysctl_u32(c"hw.perflevel0.physicalcpu")
        .or_else(|| sysctl_u32(c"hw.physicalcpu"))
        .map(|v| v as usize)
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4))
}

#[cfg(windows)]
pub fn physical_cores() -> usize {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformation, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
    };
    let fallback = || std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut len: u32 = 0;
    // SAFETY: first call only queries the needed buffer size.
    let _ = unsafe { GetLogicalProcessorInformation(None, &mut len) };
    let n = len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
    if n == 0 {
        return fallback();
    }
    let mut buf = vec![SYSTEM_LOGICAL_PROCESSOR_INFORMATION::default(); n];
    // SAFETY: buffer holds `len` bytes.
    if unsafe { GetLogicalProcessorInformation(Some(buf.as_mut_ptr()), &mut len) }.is_err() {
        return fallback();
    }
    let cores = buf.iter().filter(|i| i.Relationship == RelationProcessorCore).count();
    if cores == 0 {
        fallback()
    } else {
        cores
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn physical_cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

/// Memory of this process, in bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct MemUsage {
    /// What the OS task manager shows: phys_footprint on macOS (includes Metal
    /// buffers), working set on Windows.
    pub current: u64,
    /// Peak of `current` over the process lifetime.
    pub peak: u64,
}

#[cfg(target_os = "macos")]
pub fn memory() -> MemUsage {
    // SAFETY: rusage_info_v4 is plain data; proc_pid_rusage fills it for our own pid.
    unsafe {
        let mut info: libc::rusage_info_v4 = std::mem::zeroed();
        let rc = libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            (&mut info as *mut libc::rusage_info_v4).cast(),
        );
        if rc != 0 {
            return MemUsage::default();
        }
        MemUsage {
            current: info.ri_phys_footprint,
            peak: info.ri_lifetime_max_phys_footprint,
        }
    }
}

#[cfg(windows)]
pub fn memory() -> MemUsage {
    use windows::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut c = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: the EX struct starts with PROCESS_MEMORY_COUNTERS and cb says its size.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            c.cb,
        )
    }
    .is_ok();
    if !ok {
        return MemUsage::default();
    }
    MemUsage {
        current: c.WorkingSetSize as u64,
        peak: c.PeakWorkingSetSize as u64,
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn memory() -> MemUsage {
    MemUsage::default()
}

pub fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
