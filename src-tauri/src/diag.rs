//! Runtime diagnostics shared by the app (log) and the `bench` tool: hardware
//! (CPU cores, RAM, GPU), which whisper.cpp backend is used, which CPU features
//! ggml was compiled with (vs. what the CPU supports), threads and process memory.
//!
//! [`Hardware::detect`] is cheap and does not touch ggml (no GPU driver is loaded
//! into an idle process); [`ggml_devices`] initialises ggml's backends and is
//! only called when a model is being loaded anyway.

use std::{ffi::CStr, sync::OnceLock};

use whisper_rs_sys as sys;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuKind {
    /// Apple Silicon (Metal, unified memory).
    AppleSilicon,
    /// Discrete card with its own VRAM.
    Discrete,
    /// Integrated graphics (Intel/AMD iGPU, Intel Mac).
    Integrated,
}

#[derive(Debug, Clone)]
pub struct Gpu {
    pub name: String,
    pub kind: GpuKind,
    /// Dedicated VRAM in bytes (0 for unified / unknown).
    pub vram: u64,
}

/// What the model choice depends on.
#[derive(Debug, Clone)]
pub struct Hardware {
    pub cpu: String,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub ram: u64,
    /// Best GPU in the machine, whether or not this build can use it.
    pub gpu: Option<Gpu>,
    /// This build has a GPU backend for whisper.cpp (Metal / Vulkan / CUDA).
    pub gpu_backend: bool,
}

impl Hardware {
    pub fn detect() -> Self {
        Self {
            cpu: cpu_name(),
            physical_cores: physical_cores(),
            logical_cores: logical_cores(),
            ram: total_ram_bytes(),
            gpu: detect_gpu(),
            gpu_backend: cfg!(target_os = "macos") || cfg!(any(feature = "vulkan", feature = "cuda")),
        }
    }

    /// GPU whisper.cpp can actually run on.
    pub fn usable_gpu(&self) -> Option<&Gpu> {
        self.gpu.as_ref().filter(|_| self.gpu_backend)
    }

    pub fn log(&self, threads: usize) {
        let gpu = match &self.gpu {
            Some(g) => format!(
                "{} ({:?}{}){}",
                g.name,
                g.kind,
                if g.vram > 0 { format!(", {:.1} GB VRAM", g.vram as f64 / GB) } else { String::new() },
                if self.gpu_backend { "" } else { " [no GPU backend in this build]" }
            ),
            None => "none".into(),
        };
        tracing::info!(
            "hardware: {} | {} physical / {} logical cores, whisper threads {} | RAM {:.1} GB | GPU {gpu}",
            self.cpu,
            self.physical_cores,
            self.logical_cores,
            threads,
            self.ram as f64 / GB,
        );
        let built = ggml_cpu_features();
        let has = cpu_supports();
        tracing::info!("ggml CPU backend built with [{}] | CPU supports [{}]", built.join(" "), has.join(" "));
        let missing: Vec<_> = has.iter().filter(|f| !built.contains(f)).collect();
        if !missing.is_empty() {
            tracing::info!("ggml not built with {missing:?} (supported by this CPU)");
        }
    }
}

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// ggml's view after a model load: the device whisper.cpp runs on and all devices.
#[derive(Debug, Clone)]
pub struct GgmlDevices {
    /// First GPU ggml knows about (what whisper.cpp picks), else "CPU".
    pub backend: String,
    pub devices: Vec<String>,
    /// ggml has a GPU device (whether or not it is used).
    pub has_gpu: bool,
}

/// Enumerates ggml devices. Initialises every compiled-in backend (Metal device,
/// Vulkan instance): call it only when a model is being loaded anyway.
pub fn ggml_devices(use_gpu: bool) -> GgmlDevices {
    let mut devices = Vec::new();
    let mut gpu = None;
    // SAFETY: plain C getters; returned strings live as long as the device, and
    // ggml's device registry is never torn down.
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
    let has_gpu = gpu.is_some();
    let backend = match gpu {
        Some(g) if use_gpu => g,
        Some(_) => "CPU (GPU off)".into(),
        None => "CPU".into(),
    };
    GgmlDevices { backend, devices, has_gpu }
}

/// The full report printed by `bench`.
#[derive(Debug, Clone)]
pub struct SystemReport {
    pub backend: String,
    pub devices: Vec<String>,
    pub ggml_cpu_features: Vec<&'static str>,
    pub cpu_supports: Vec<&'static str>,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub threads: usize,
    pub whisper_system_info: &'static str,
}

impl SystemReport {
    pub fn collect(threads: usize, use_gpu: bool) -> Self {
        let d = ggml_devices(use_gpu);
        Self {
            backend: d.backend,
            devices: d.devices,
            ggml_cpu_features: ggml_cpu_features(),
            cpu_supports: cpu_supports(),
            physical_cores: physical_cores(),
            logical_cores: logical_cores(),
            threads,
            whisper_system_info: whisper_rs::print_system_info(),
        }
    }

    /// x86 SIMD the CPU has but ggml was built without.
    pub fn missing_simd(&self) -> Vec<&'static str> {
        self.cpu_supports
            .iter()
            .copied()
            .filter(|f| !self.ggml_cpu_features.contains(f))
            .collect()
    }
}

pub fn logical_cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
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

/// Physical CPU cores (performance cores on Apple Silicon), cached.
pub fn physical_cores() -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    *CORES.get_or_init(|| physical_cores_uncached().max(1))
}

#[cfg(target_os = "macos")]
fn physical_cores_uncached() -> usize {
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
        .unwrap_or_else(logical_cores)
}

#[cfg(windows)]
fn physical_cores_uncached() -> usize {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformation, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
    };
    let fallback = logical_cores;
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
fn physical_cores_uncached() -> usize {
    logical_cores()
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

// ---------------------------------------------------------------------------
// RAM, CPU name, GPU
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn sysctl_string(name: &CStr) -> Option<String> {
    let mut len = 0usize;
    // SAFETY: size query, then a buffer of exactly that size.
    unsafe {
        if libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) != 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        Some(CStr::from_bytes_until_nul(&buf).ok()?.to_string_lossy().trim().to_string())
    }
}

#[cfg(target_os = "macos")]
pub fn total_ram_bytes() -> u64 {
    let mut value: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: valid NUL-terminated name, output buffer sized for u64.
    let rc = unsafe {
        libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut value as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0)
    };
    if rc == 0 && value > 0 {
        value
    } else {
        8 << 30
    }
}

#[cfg(windows)]
pub fn total_ram_bytes() -> u64 {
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
pub fn total_ram_bytes() -> u64 {
    8 << 30
}

#[cfg(target_os = "macos")]
fn cpu_name() -> String {
    sysctl_string(c"machdep.cpu.brand_string").unwrap_or_else(|| std::env::consts::ARCH.into())
}

#[cfg(windows)]
fn cpu_name() -> String {
    use windows::{
        core::w,
        Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ},
    };
    let mut buf = [0u16; 256];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: buffer and its byte length are passed together.
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"),
            w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if rc.is_ok() {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n]).trim().to_string()
    } else {
        std::env::consts::ARCH.into()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn cpu_name() -> String {
    std::env::consts::ARCH.into()
}

#[cfg(target_os = "macos")]
fn detect_gpu() -> Option<Gpu> {
    if cfg!(target_arch = "aarch64") {
        Some(Gpu { name: cpu_name(), kind: GpuKind::AppleSilicon, vram: 0 })
    } else {
        // Intel Macs: Metal on an iGPU / older Radeon — treat as integrated.
        Some(Gpu { name: "Metal GPU".into(), kind: GpuKind::Integrated, vram: 0 })
    }
}

/// Best hardware adapter via DXGI (no GPU driver is initialised for this).
#[cfg(windows)]
fn detect_gpu() -> Option<Gpu> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    // SAFETY: COM calls on a factory we own; descriptors are plain data.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<Gpu> = None;
        let mut i = 0;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let n = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..n]).trim().to_string();
            if name.contains("Microsoft Basic Render") {
                continue;
            }
            let vram = desc.DedicatedVideoMemory as u64;
            // iGPUs report a small BIOS carve-out (≤ 512 MB) as "dedicated".
            let kind = if vram >= 1 << 30 { GpuKind::Discrete } else { GpuKind::Integrated };
            let better = match &best {
                None => true,
                Some(b) => (kind == GpuKind::Discrete && b.kind != GpuKind::Discrete) || (kind == b.kind && vram > b.vram),
            };
            if better {
                best = Some(Gpu { name, kind, vram });
            }
        }
        best
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn detect_gpu() -> Option<Gpu> {
    None
}

/// Hands memory that was freed but is still held by the allocator back to the OS
/// (after a dictation, once Pippo is idle again). macOS keeps freed malloc pages
/// dirty until memory pressure; Windows keeps them in the working set.
pub fn trim_memory() {
    let before = memory().current;
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        // SAFETY: null zone = all zones, goal 0 = as much as possible.
        unsafe {
            malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::{
            Memory::{GetProcessHeap, HeapCompact, HEAP_FLAGS},
            Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
        };
        // SAFETY: plain calls on our own process / heap.
        unsafe {
            if let Ok(heap) = GetProcessHeap() {
                HeapCompact(heap, HEAP_FLAGS(0));
            }
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
    tracing::debug!("memory trimmed: {:.0} → {:.0} MB", mb(before), mb(memory().current));
}
