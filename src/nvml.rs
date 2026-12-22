//! Minimal NVIDIA Management Library bindings, loaded on demand.
//!
//! GPU utilisation, VRAM used/total, temperature and power draw come from
//! `nvml.dll`, which ships with the NVIDIA driver, so there is no build
//! dependency. Machines without NVIDIA hardware get no GPU section: a
//! missing reading hides its row instead of showing a zero.

use std::ffi::c_void;
use windows::core::{w, PCSTR};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const NVML_SUCCESS: u32 = 0;
/// `NVML_TEMPERATURE_GPU`.
const TEMP_GPU: u32 = 0;

#[repr(C)]
struct MemInfo {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
struct Util {
    gpu: u32,
    memory: u32,
}

pub struct Nvml {
    util: extern "system" fn(*mut c_void, *mut Util) -> u32,
    mem: extern "system" fn(*mut c_void, *mut MemInfo) -> u32,
    temp: extern "system" fn(*mut c_void, u32, *mut u32) -> u32,
    power: extern "system" fn(*mut c_void, *mut u32) -> u32,
    dev: *mut c_void,
    name_str: String,
}

/// Reinterpret a raw `GetProcAddress` result as the concrete fn-pointer type
/// `T`. `transmute` cannot compile for a generic `T` (its size is unknown
/// until monomorphisation), but a union field read can — every `T` used here
/// is an 8-byte fn pointer, the same size as the raw `FARPROC`.
#[repr(C)]
union FnCast<A: Copy, B: Copy> {
    a: A,
    b: B,
}

fn bind<T: Copy>(lib: windows::Win32::Foundation::HMODULE, name: &str) -> Option<T> {
    unsafe {
        // GetProcAddress needs a NUL-terminated name; a Rust `&str` is not
        // NUL-terminated, so copy it into a zeroed buffer that outlives the call.
        let mut z: Vec<u8> = name.bytes().collect();
        z.push(0);
        let f = GetProcAddress(lib, PCSTR(z.as_ptr()))?;
        let cast = FnCast { a: f };
        Some(cast.b)
    }
}

impl Nvml {
    /// Initialise NVML and open every GPU it reports. Empty when the driver
    /// is absent, NVML fails to start, or there is no device.
    pub fn init() -> Vec<Nvml> {
        let mut out = Vec::new();
        unsafe {
            let mut lib = LoadLibraryW(w!("nvml.dll")).unwrap_or_default();
            if lib.is_invalid() {
                lib = LoadLibraryW(w!("nvml64.dll")).unwrap_or_default();
            }
            if lib.is_invalid() {
                // Older drivers kept it next to nvidia-smi.
                let path = "C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll";
                let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
                lib = LoadLibraryW(windows::core::PCWSTR(wide.as_ptr())).unwrap_or_default();
            }
            if lib.is_invalid() {
                return out;
            }
            let Some(init) = bind::<extern "system" fn() -> u32>(lib, "nvmlInit_v2") else {
                return out;
            };
            if init() != NVML_SUCCESS {
                return out;
            }
            let Some(count) = bind::<extern "system" fn(*mut u32) -> u32>(lib, "nvmlDeviceGetCount_v2") else {
                return out;
            };
            let Some(handle) =
                bind::<extern "system" fn(u32, *mut *mut c_void) -> u32>(lib, "nvmlDeviceGetHandleByIndex_v2")
            else {
                return out;
            };
            let Some(name) = bind::<extern "system" fn(*mut c_void, *mut u8, u32) -> u32>(lib, "nvmlDeviceGetName") else {
                return out;
            };
            let Some(util) = bind(lib, "nvmlDeviceGetUtilizationRates") else { return out };
            let Some(mem) = bind(lib, "nvmlDeviceGetMemoryInfo") else { return out };
            let Some(temp) = bind(lib, "nvmlDeviceGetTemperature") else { return out };
            let Some(power) = bind(lib, "nvmlDeviceGetPowerUsage") else { return out };
            let mut n = 0u32;
            if count(&mut n) != NVML_SUCCESS || n == 0 {
                return out;
            }
            for i in 0..n {
                let mut dev = std::ptr::null_mut();
                if handle(i, &mut dev) != NVML_SUCCESS || dev.is_null() {
                    continue;
                }
                let mut buf = [0u8; 96];
                let name_str = if name(dev, buf.as_mut_ptr(), 96) == NVML_SUCCESS {
                    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                    String::from_utf8_lossy(&buf[..end]).into_owned()
                } else {
                    "GPU".to_string()
                };
                out.push(Nvml { util, mem, temp, power, dev, name_str });
            }
        }
        out
    }

    pub fn name(&self) -> &str {
        &self.name_str
    }

    /// GPU core utilisation in percent; `None` when the reading fails.
    ///
    /// A suspended laptop GPU answers `NVML_ERROR_UNKNOWN` for a moment until
    /// it wakes up, so a failed call is retried a few times before giving up.
    pub fn utilization(&self) -> Option<u32> {
        let mut u = Util { gpu: 0, memory: 0 };
        for attempt in 0..6 {
            if (self.util)(self.dev, &mut u).ok() {
                return Some(u.gpu);
            }
            if attempt < 5 {
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
        }
        None
    }

    /// (used, total) VRAM in bytes.
    pub fn memory(&self) -> Option<(u64, u64)> {
        let mut m = MemInfo { total: 0, free: 0, used: 0 };
        (self.mem)(self.dev, &mut m).ok().then_some((m.used, m.total))
    }

    /// GPU die temperature in °C.
    pub fn temperature(&self) -> Option<u32> {
        let mut t = 0u32;
        (self.temp)(self.dev, TEMP_GPU, &mut t).ok().then_some(t)
    }

    /// Power draw in watts (NVML reports milliwatts).
    pub fn power_w(&self) -> Option<u32> {
        let mut mw = 0u32;
        (self.power)(self.dev, &mut mw).ok().then_some(mw / 1000)
    }
}

/// Helper so the result codes above can be used with `.ok()`.
trait NvmlResult {
    fn ok(self) -> bool;
}

impl NvmlResult for u32 {
    fn ok(self) -> bool {
        self == NVML_SUCCESS
    }
}

