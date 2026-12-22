//! GPU adapter probe through DXGI, so the app knows which vendor it is on
//! before deciding how to read the GPU.

use windows::core::{Interface, GUID};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::*;

/// "Microsoft Basic Render Driver": the software adapter, never a real GPU.
const VENDOR_MICROSOFT: u32 = 0x1414;

/// DXGI factory, loaded on demand so dxgi.dll is never mapped on a machine
/// that does not need it.
fn factory() -> Option<IDXGIFactory1> {
    unsafe {
        let lib = LoadLibraryW(windows::core::w!("dxgi.dll")).ok()?;
        let f = GetProcAddress(lib, windows::core::PCSTR::from_raw(b"CreateDXGIFactory1\0".as_ptr()))?;
        let create: unsafe extern "system" fn(*const GUID, *mut *mut core::ffi::c_void) -> i32 =
            std::mem::transmute(f);
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        if create(&IDXGIFactory1::IID, &mut ptr) < 0 || ptr.is_null() {
            return None;
        }
        Some(IDXGIFactory1::from_raw(ptr))
    }
}

#[derive(Clone)]
pub struct Adapter {
    pub name: String,
    pub vendor: u32,
    /// Dedicated video memory in bytes.
    pub vram_total: u64,
    /// Adapter LUID, which PDH instance names also carry.
    pub luid: (u32, i32),
    /// DXGI 1.4 interface for the live memory usage, absent on old runtimes.
    dxgi: Option<IDXGIAdapter3>,
}

impl Adapter {
    /// Dedicated VRAM currently in use, in bytes.
    pub fn vram_used(&self) -> Option<u64> {
        self.segment_usage(DXGI_MEMORY_SEGMENT_GROUP_LOCAL)
    }

    /// System memory the GPU is spilling into, in bytes. Non-zero means the
    /// workload did not fit in VRAM.
    pub fn shared_used(&self) -> Option<u64> {
        self.segment_usage(DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL)
    }

    fn segment_usage(&self, group: DXGI_MEMORY_SEGMENT_GROUP) -> Option<u64> {
        let a = self.dxgi.as_ref()?;
        unsafe {
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            a.QueryVideoMemoryInfo(0, group, &mut info).ok()?;
            Some(info.CurrentUsage)
        }
    }
}

/// Every adapter DXGI reports, in enumeration order.
pub fn adapters() -> Vec<Adapter> {
    let mut out = Vec::new();
    unsafe {
        let Some(factory) = factory() else {
            return out;
        };
        let mut i = 0u32;
        while let Ok(a) = factory.EnumAdapters1(i) {
            if let Ok(d) = a.GetDesc1() {
                let name = String::from_utf16_lossy(&d.Description);
                out.push(Adapter {
                    name: name.trim_end_matches('\0').to_string(),
                    vendor: d.VendorId,
                    vram_total: d.DedicatedVideoMemory as u64,
                    luid: (d.AdapterLuid.LowPart, d.AdapterLuid.HighPart),
                    dxgi: a.cast::<IDXGIAdapter3>().ok(),
                });
            }
            i += 1;
        }
    }
    out
}

/// True when an NVIDIA display adapter is installed, read from the display
/// class key so DXGI does not have to be loaded to find out.
pub fn has_nvidia() -> bool {
    const CLASS: &str = "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}";
    for i in 0..64 {
        let path: Vec<u16> = format!("{CLASS}\\{i:04}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut key = HKEY::default();
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                windows::core::PCWSTR(path.as_ptr()),
                0,
                KEY_READ,
                &mut key,
            )
        };
        if opened.is_err() {
            continue;
        }
        let mut found = false;
        for value in [windows::core::w!("MatchingDeviceId"), windows::core::w!("HardwareID")] {
            let mut buf = [0u16; 256];
            let mut size = (buf.len() * 2) as u32;
            let st = unsafe {
                RegQueryValueExW(
                    key,
                    value,
                    None,
                    None,
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut size),
                )
            };
            if st.is_ok() {
                let n = (size as usize / 2).min(buf.len());
                if String::from_utf16_lossy(&buf[..n])
                    .to_ascii_uppercase()
                    .contains("VEN_10DE")
                {
                    found = true;
                    break;
                }
            }
        }
        unsafe {
            let _ = RegCloseKey(key);
        }
        if found {
            return true;
        }
    }
    false
}

/// Dedicated memory above which an adapter counts as a discrete GPU; an
/// integrated one reports only its small carve-out (a few hundred MB).
const DISCRETE_MIN_VRAM: u64 = 1024 * 1024 * 1024;

/// The adapter worth reporting: a discrete GPU whenever there is one (the
/// biggest one if several), and an integrated one only when the machine has
/// no discrete GPU at all. The software renderer is never reported.
pub fn primary(list: &[Adapter]) -> Option<&Adapter> {
    let hw = || list.iter().filter(|a| a.vendor != VENDOR_MICROSOFT);
    if let Some(discrete) = hw()
        .filter(|a| a.vram_total >= DISCRETE_MIN_VRAM)
        .max_by_key(|a| a.vram_total)
    {
        return Some(discrete);
    }
    hw().max_by_key(|a| a.vram_total)
}
