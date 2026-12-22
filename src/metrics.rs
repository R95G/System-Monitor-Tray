//! System metric sampling for the floating monitor.
//!
//! CPU busy% comes from a pair of `GetSystemTimes` samples, RAM and
//! swap-commit from `GlobalMemoryStatusEx`, and the GPU rows from NVML on
//! NVIDIA cards or from the PDH GPU counters on everything else.
//! Every reading is optional: a missing one hides its row instead of showing
//! a fake zero.

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{
    GetPerformanceInfo, PERFORMANCE_INFORMATION,
};
use windows::Win32::System::SystemInformation::{
    GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::gpu;
use crate::nvml::Nvml;

// --- PDH FFI: page-file swap "used" -------------------------------------
// Page-file mode = "\Paging File(_Total)\% Usage" (PDH) multiplied by
// (CommitLimit - PhysicalTotal) * PageSize from GetPerformanceInfo.
type Hnd = *mut core::ffi::c_void;

#[repr(C)]
#[derive(Default)]
struct PdhFmtCounterValue {
    c_status: u32,
    _pad: u32,
    double_value: f64,
}

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;

// The GNU toolchain ships no libpdh.a, so the PDH entry points are resolved
// at runtime from pdh.dll. If it is missing, the swap row falls back to the
// commit-based figures.
#[allow(non_camel_case_types)]
struct PdhFns {
    open: unsafe extern "system" fn(*mut core::ffi::c_void, usize, *mut Hnd) -> u32,
    add_english: unsafe extern "system" fn(Hnd, *const u16, usize, *mut Hnd) -> u32,
    collect: unsafe extern "system" fn(Hnd) -> u32,
    formatted: unsafe extern "system" fn(Hnd, u32, *mut u32, *mut PdhFmtCounterValue) -> u32,
    array: unsafe extern "system" fn(Hnd, u32, *mut u32, *mut u32, *mut core::ffi::c_void) -> u32,
    close: unsafe extern "system" fn(Hnd) -> u32,
}

/// One entry of a wildcard counter read.
#[repr(C)]
struct PdhFmtCounterValueItem {
    name: *const u16,
    c_status: u32,
    _pad: u32,
    double_value: f64,
}

static PDH_FNS: std::sync::OnceLock<&'static PdhFns> = std::sync::OnceLock::new();

fn pdh_fns() -> Option<&'static PdhFns> {
    if let Some(api) = PDH_FNS.get() {
        return Some(api);
    }
    let api = unsafe {
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        let lib = LoadLibraryW(windows::core::w!("pdh.dll")).ok()?;
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                // GetProcAddress hands back a generic FARPROC (an Option of
                // a bare extern fn); every signature here is one 8-byte
                // pointer, so a union field read reinterprets it safely.
                // The literal is 'static, so PCSTR::from_raw stays valid.
                let f = GetProcAddress(
                    lib,
                    windows::core::PCSTR::from_raw(concat!($name, "\0").as_ptr()),
                )?;
                #[repr(C)]
                union Cast<A: Copy, B: Copy> { a: A, b: B }
                let cast = Cast { a: f };
                cast.b
            }};
        }
        let api: &'static PdhFns = Box::leak(Box::new(PdhFns {
            open: sym!("PdhOpenQueryW", PdhFns::open),
            add_english: sym!("PdhAddEnglishCounterW", PdhFns::add_english),
            collect: sym!("PdhCollectQueryData", PdhFns::collect),
            formatted: sym!("PdhGetFormattedCounterValue", PdhFns::formatted),
            array: sym!("PdhGetFormattedCounterArrayW", PdhFns::array),
            close: sym!("PdhCloseQuery", PdhFns::close),
        }));
        Some(api)
    }?;
    PDH_FNS.set(api).ok();
    Some(api)
}

pub struct GpuSnapshot {
    pub name: String,
    pub util: Option<u32>,
    pub vram: Option<(u64, u64)>,
    pub temp_c: Option<u32>,
    pub power_w: Option<u32>,
    /// System memory the GPU is spilling into, in bytes.
    pub shared: Option<u64>,
    /// Highest VRAM usage seen since the process started, in bytes.
    pub peak_vram: Option<u64>,
    /// Temperature and power are only available through NVML.
    pub nvidia: bool,
}

/// Which reader backs the GPU rows.
enum Gpu {
    /// Every NVIDIA device NVML reports, plus the matching DXGI adapters for
    /// the shared-memory figure.
    Nvidia(Vec<Nvml>, Vec<gpu::Adapter>),
    Generic(GenericGpu),
}

/// Cross-vendor GPU reader: VRAM from DXGI, utilisation from the PDH GPU
/// engine counter. Without the counter the adapter and its memory are still
/// reported.
struct GenericGpu {
    adapter: gpu::Adapter,
    query: Hnd,
    util: Hnd,
    vram: Hnd,
}

/// Adapter LUID and a hash of the engine type out of a counter instance name
/// such as `pid_1234_luid_0x00000000_0x0001366C_phys_0_eng_0_engtype_3D`.
/// The LUID appears high part first.
fn instance_luid(name: &str) -> Option<(u32, i32, u64)> {
    let i = name.find("luid_")? + 5;
    let mut it = name[i..].split('_');
    let high = u32::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
    let low = u32::from_str_radix(it.next()?.trim_start_matches("0x"), 16).ok()?;
    let eng = name.find("engtype_").map(|j| &name[j + 8..]).unwrap_or("");
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in eng.as_bytes() {
        h = (h ^ *b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    Some((low, high as i32, h))
}

/// Reads a wildcard counter and returns the busiest engine of one adapter:
/// per engine type the values of all processes are summed, then the largest
/// engine is taken (the same view Task Manager gives).
fn counter_array_max(api: &PdhFns, query: Hnd, counter: Hnd, luid: (u32, i32)) -> Option<f64> {
    unsafe {
        for attempt in 0..3 {
            if attempt > 0 {
                // The first read after a counter is added can come back
                // PDH_CSTATUS_INVALID_DATA; a fresh collect clears it.
                (api.collect)(query);
            }
            let mut size = 0u32;
            let mut count = 0u32;
            let _ = (api.array)(counter, PDH_FMT_DOUBLE, &mut size, &mut count, core::ptr::null_mut());
            if size == 0 {
                continue;
            }
            // Vec<u64> keeps the buffer 8-byte aligned for the item structs.
            let mut buf: Vec<u64> = vec![0; (size as usize).div_ceil(8)];
            if (api.array)(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
            ) != 0
            {
                continue;
            }
            return aggregate(&buf, count, luid);
        }
        None
    }
}

/// Sums one adapter's instances per engine type and returns the busiest one.
fn aggregate(buf: &[u64], count: u32, luid: (u32, i32)) -> Option<f64> {
    unsafe {
        let items = buf.as_ptr() as *const PdhFmtCounterValueItem;
        let mut per_engine: Vec<(u64, f64)> = Vec::new();
        for i in 0..count as usize {
            let it = &*items.add(i);
            if it.c_status != 0 || it.name.is_null() {
                continue;
            }
            let mut len = 0usize;
            while *it.name.add(len) != 0 {
                len += 1;
            }
            let name = String::from_utf16_lossy(core::slice::from_raw_parts(it.name, len));
            let Some((low, high, eng)) = instance_luid(&name) else { continue };
            if low != luid.0 || high != luid.1 {
                continue;
            }
            match per_engine.iter_mut().find(|(e, _)| *e == eng) {
                Some((_, v)) => *v += it.double_value,
                None => per_engine.push((eng, it.double_value)),
            }
        }
        per_engine
            .iter()
            .map(|(_, v)| *v)
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
    }
}

impl GenericGpu {
    fn new(a: &gpu::Adapter) -> Self {
        let mut g = GenericGpu {
            adapter: a.clone(),
            query: core::ptr::null_mut(),
            util: core::ptr::null_mut(),
            vram: core::ptr::null_mut(),
        };
        if let Some(api) = pdh_fns() {
            unsafe {
                let mut query: Hnd = core::ptr::null_mut();
                if (api.open)(core::ptr::null_mut(), 0, &mut query) == 0 {
                    let path: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage"
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let mut c: Hnd = core::ptr::null_mut();
                    if (api.add_english)(query, path.as_ptr(), 0, &mut c) == 0 {
                        g.query = query;
                        g.util = c;
                    } else {
                        (api.close)(query);
                        return g;
                    }
                    let path: Vec<u16> = "\\GPU Adapter Memory(*)\\Dedicated Usage"
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let mut c: Hnd = core::ptr::null_mut();
                    if (api.add_english)(query, path.as_ptr(), 0, &mut c) == 0 {
                        g.vram = c;
                    }
                }
            }
        }
        g
    }

    fn sample(&mut self) -> GpuSnapshot {
        let mut util = None;
        let mut vram = None;
        if let Some(api) = pdh_fns() {
            if !self.util.is_null() || !self.vram.is_null() {
                unsafe {
                    if (api.collect)(self.query) == 0 {
                        if !self.util.is_null() {
                            util = counter_array_max(api, self.query, self.util, self.adapter.luid)
                                .map(|v| v.clamp(0.0, 100.0).round() as u32);
                        }
                        if !self.vram.is_null() {
                            vram = counter_array_max(api, self.query, self.vram, self.adapter.luid)
                                .map(|v| v.max(0.0) as u64);
                        }
                    }
                }
            }
        }
        // The WDDM counter is the better figure on integrated GPUs; fall back
        // to DXGI when it is unavailable.
        let vram_used = vram.or_else(|| self.adapter.vram_used());
        GpuSnapshot {
            name: self.adapter.name.clone(),
            util,
            vram: vram_used.map(|u| (u, self.adapter.vram_total)),
            temp_c: None,
            power_w: None,
            shared: self.adapter.shared_used(),
            peak_vram: None,
            nvidia: false,
        }
    }
}

/// Picks the GPU reader once: NVML when an NVIDIA adapter is present (its DLL
/// is only loaded then), the PDH counters otherwise.
fn init_gpu() -> Option<Gpu> {
    // The NVIDIA DLL is loaded only when an NVIDIA adapter is installed, and
    // that check reads the display class key, so DXGI is never touched on an
    // NVIDIA machine unless NVML comes up empty.
    if gpu::has_nvidia() {
        let devs = Nvml::init();
        if !devs.is_empty() {
            let adapters: Vec<gpu::Adapter> = gpu::adapters()
                .into_iter()
                .filter(|a| a.vendor == 0x10DE)
                .collect();
            return Some(Gpu::Nvidia(devs, adapters));
        }
    }
    let list = gpu::adapters();
    Some(Gpu::Generic(GenericGpu::new(gpu::primary(&list)?)))
}

pub struct Snapshot {
    pub cpu_pct: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub gpu: Option<GpuSnapshot>,
}

const GIB: u64 = 1024 * 1024 * 1024;

pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB as f64
}

fn ft_u64(f: &FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

pub struct Sampler {
    prev_idle: u64,
    prev_kern: u64,
    prev_user: u64,
    started: bool,
    gpu_tried: bool,
    gpu: Option<Gpu>,
    /// Peak VRAM usage across all GPUs since start.
    peak_vram: u64,
    /// true = page-file usage (PDH), false = commit-based
    swap_pagefile: bool,
    pdh_query: Hnd,
    pdh_counter: Hnd,
    pdh_fails: u32,
    /// (taken at, CommitLimit, PhysicalTotal, PageSize) from
    /// GetPerformanceInfo — cached because the call is very slow.
    perf_cache: Option<(std::time::Instant, i64, i64, u32)>,
}

impl Sampler {
    pub fn new() -> Sampler {
        Sampler {
            prev_idle: 0,
            prev_kern: 0,
            prev_user: 0,
            started: false,
            gpu_tried: false,
            gpu: None,
            peak_vram: 0,
            swap_pagefile: false,
            pdh_query: core::ptr::null_mut(),
            pdh_counter: core::ptr::null_mut(),
            pdh_fails: 0,
            perf_cache: None,
        }
    }

    /// Switch the swap row between the commit-based figure (default) and the
    /// page-file one.
    pub fn set_swap_mode(&mut self, pagefile: bool) {
        self.swap_pagefile = pagefile;
        if !pagefile {
            // Free the PDH query while the row is in commit mode instead of
            // letting it keep its shared-memory section resident.
            self.release_pdh();
        }
    }

    /// Close the PDH query (and its counter handle) in commit mode. The
    /// handles are rebuilt lazily when page-file mode is selected again, and
    /// the failure budget is reset.
    fn release_pdh(&mut self) {
        if self.pdh_query.is_null() {
            return;
        }
        if let Some(api) = pdh_fns() {
            unsafe {
                (api.close)(self.pdh_query);
            }
        }
        self.pdh_query = core::ptr::null_mut();
        self.pdh_counter = core::ptr::null_mut();
        self.pdh_fails = 0;
    }

    /// Page-file swap: percent from the PDH "Paging File(_Total)\%
    /// Usage" counter times the commit-limit page-file size. Returns
    /// (used, total) in bytes, or None when the data is unavailable.
    fn pagefile_swap(&mut self) -> Option<(u64, u64)> {
        let api = pdh_fns()?;
        unsafe {
            // GetPerformanceInfo walks every process in the system and costs
            // hundreds of milliseconds, while the page-file geometry it
            // reports only changes when Windows resizes the page file. Cache
            // it for half a minute.
            let now = std::time::Instant::now();
            let (commit_limit, phys_total, page_size) = match self.perf_cache {
                Some((t, cl, pt, ps)) if now.duration_since(t).as_secs() < 30 => (cl, pt, ps),
                _ => {
                    let mut pi = PERFORMANCE_INFORMATION::default();
                    pi.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
                    if GetPerformanceInfo(&mut pi, pi.cb).is_err() {
                        return None;
                    }
                    let v = (pi.CommitLimit as i64, pi.PhysicalTotal as i64, pi.PageSize as u32);
                    self.perf_cache = Some((now, v.0, v.1, v.2));
                    v
                }
            };
            let mut pct: f64 = 0.0;
            let mut ok = false;
            if self.pdh_query.is_null() && self.pdh_fails < 5 {
                let mut q: Hnd = core::ptr::null_mut();
                if (api.open)(core::ptr::null_mut(), 0, &mut q) == 0 {
                    self.pdh_query = q;
                } else {
                    self.pdh_fails += 1;
                }
            }
            if !self.pdh_query.is_null() {
                if self.pdh_counter.is_null() {
                    let path: Vec<u16> = "\\Paging File(_Total)\\% Usage"
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let mut c: Hnd = core::ptr::null_mut();
                    if (api.add_english)(self.pdh_query, path.as_ptr(), 0, &mut c) == 0 {
                        self.pdh_counter = c;
                    } else {
                        self.pdh_fails += 1;
                    }
                }
                if !self.pdh_counter.is_null() && (api.collect)(self.pdh_query) == 0 {
                    let mut val = PdhFmtCounterValue::default();
                    if (api.formatted)(
                        self.pdh_counter,
                        PDH_FMT_DOUBLE,
                        core::ptr::null_mut(),
                        &mut val,
                    ) == 0
                        && val.c_status == 0
                    {
                        pct = val.double_value;
                        ok = true;
                    }
                }
            }
            if !ok {
                self.pdh_fails += 1;
            }
            let total = ((commit_limit - phys_total).max(0) as f64 * page_size as f64) as u64;
            let used = ((pct / 100.0) * total as f64).clamp(0.0, total as f64) as u64;
            Some((used, total))
        }
    }

    /// Take one sample. `want_gpu` skips the (one-time) NVML init when the
    /// detailed view is off, keeping the idle cost at two API calls.
    pub fn sample(&mut self, want_gpu: bool) -> Snapshot {
        let mut idle = FILETIME::default();
        let mut kern = FILETIME::default();
        let mut user = FILETIME::default();
        let mut cpu_pct = 0.0f32;
        unsafe {
            if GetSystemTimes(Some(&mut idle), Some(&mut kern), Some(&mut user)).is_ok() {
                let i = ft_u64(&idle);
                let k = ft_u64(&kern);
                let u = ft_u64(&user);
                if self.started {
                    // GetSystemTimes reports kernel time that includes idle
                    // time: system = kernel - idle; busy = user + system;
                    // total = user + kernel (= busy + idle).
                    let du = u.wrapping_sub(self.prev_user);
                    let dk = k.wrapping_sub(self.prev_kern);
                    let di = i.wrapping_sub(self.prev_idle);
                    let dt = du + dk;
                    if dt > 0 {
                        let busy = du + dk.saturating_sub(di);
                        cpu_pct = (busy as f32 / dt as f32 * 100.0).clamp(0.0, 100.0);
                    }
                }
                self.prev_idle = i;
                self.prev_kern = k;
                self.prev_user = u;
                self.started = true;
            }
        }

        let mut ms = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let (ram_used, ram_total, swap_used, swap_total) = unsafe {
            if GlobalMemoryStatusEx(&mut ms).is_ok() {
                (
                    ms.ullTotalPhys - ms.ullAvailPhys,
                    ms.ullTotalPhys,
                    ms.ullTotalPageFile - ms.ullAvailPageFile,
                    ms.ullTotalPageFile,
                )
            } else {
                (0, 0, 0, 0)
            }
        };

        // Page-file mode: PDH "\Paging File(_Total)\% Usage" x commit-limit
        // page file.
        let mut swap_used = swap_used;
        let mut swap_total = swap_total;
        if self.swap_pagefile {
            if let Some((u, t)) = self.pagefile_swap() {
                swap_used = u;
                swap_total = t;
            }
        }

        let gpu = if want_gpu {
            if !self.gpu_tried {
                self.gpu_tried = true;
                self.gpu = init_gpu();
            }
            match self.gpu.as_mut() {
                Some(Gpu::Nvidia(devs, adapters)) => {
                    let mut name = String::new();
                    let (mut used, mut total) = (0u64, 0u64);
                    let mut have_mem = false;
                    let mut util: Option<u32> = None;
                    let mut temp: Option<u32> = None;
                    let mut power = 0u32;
                    for (i, d) in devs.iter().enumerate() {
                        if i == 0 {
                            name = d.name().to_string();
                        }
                        // Memory, temperature and power first: they wake a
                        // sleeping laptop GPU so the utilisation query answers.
                        if let Some((u, t)) = d.memory() {
                            used += u;
                            total += t;
                            have_mem = true;
                        }
                        if let Some(t) = d.temperature() {
                            temp = Some(temp.map_or(t, |m: u32| m.max(t)));
                        }
                        if let Some(p) = d.power_w() {
                            power += p;
                        }
                        if let Some(u) = d.utilization() {
                            util = Some(util.map_or(u, |m: u32| m.max(u)));
                        }
                    }
                    if devs.len() > 1 {
                        name = format!("{} \u{d7} {}", devs.len(), name);
                    }
                    let shared = adapters
                        .iter()
                        .filter_map(|a| a.shared_used())
                        .reduce(|a, b| a + b);
                    Some(GpuSnapshot {
                        name,
                        util,
                        vram: have_mem.then_some((used, total)),
                        temp_c: temp,
                        power_w: (power > 0).then_some(power),
                        shared,
                        peak_vram: None,
                        nvidia: true,
                    })
                }
                Some(Gpu::Generic(g)) => Some(g.sample()),
                None => None,
            }
        } else {
            None
        };
        // Peak VRAM across the whole session.
        let gpu = gpu.map(|mut g| {
            if let Some((used, _)) = g.vram {
                self.peak_vram = self.peak_vram.max(used);
            }
            g.peak_vram = Some(self.peak_vram);
            g
        });

        Snapshot { cpu_pct, ram_used, ram_total, swap_used, swap_total, gpu }
    }
}
