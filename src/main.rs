//! System Monitor Tray: a tray icon that toggles a floating system-monitor card.
//! Shows CPU, RAM and swap, plus VRAM, GPU load, temperature and power when
//! the detailed view is on and an NVIDIA GPU answers.
//!
//! Settings and the card's last position are stored as DWORDs under
//! `HKCU\Software\SystemMonitorTray`.

#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use gfx::Canvas;
use metrics::Sampler;
mod shortcuts;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_TOGGLE: u32 = WM_APP + 2;
const WM_OPEN_SETTINGS: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Posted by the sampling thread when a fresh reading is ready.
const WM_SNAPSHOT: u32 = WM_APP + 4;
/// Sent when the Windows accent colour changes.
const WM_DWM_ACCENT: u32 = 0x0320;
const ID_EXIT: usize = 2;
const ID_SETTINGS: usize = 3;
const ID_FREQ_BASE: usize = 100; // ID_FREQ_BASE + index into REFRESH_OPTIONS
const ID_LAYER_BASE: usize = 200; // ID_LAYER_BASE + index into LAYER_OPTIONS
const TIMER_TRAY: usize = 2;
/// Keeps the card in the right z-order while a game goes full screen.
const TIMER_ZORDER: usize = 3;
/// Trims the working set now and then so an idle card stays tiny.
const TIMER_TRIM: usize = 4;

/// Where the floating card sits in the z-order (`LayerOver` registry value).
/// 0: behind every app (desktop background), 1: above windowed apps but not
/// over an exclusive full-screen game, 2: above everything.
const LAYER_DESKTOP: u32 = 0;
const LAYER_WINDOWED: u32 = 1;
const LAYER_ALL: u32 = 2;

/// Opacity range of the floating card, in percent.
const OPACITY_MIN: u32 = 30;
/// Scale range of the floating card (drag a bottom corner to change it).
const SCALE_MIN: f32 = 0.7;
const SCALE_MAX: f32 = 2.0;

mod gfx;
mod gpu;
mod metrics;
mod nvml;

const OVERLAY_CLASS: PCWSTR = w!("SystemMonitorTray.Overlay");
const SETTINGS_CLASS: PCWSTR = w!("SystemMonitorTray.Settings");
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("System Monitor Tray");
const SETTINGS_KEY: PCWSTR = w!("Software\\SystemMonitorTray");
const SETTINGS_ARG: &str = "--settings";

// Overlay layout, in DIPs (card size; the window adds the shadow margin).
const CARD_W: f32 = 256.0;
const SHADOW: f32 = 0.0;
const PAD_X: f32 = 14.0;
const HEADER_H: f32 = 40.0;
const ROW_H: f32 = 34.0;
const BAR_H: f32 = 4.0;
const SEP_H: f32 = 26.0;
const POWER_H: f32 = 24.0;
const PAD_BOT: f32 = 12.0;

// Settings window layout, in DIPs.
const SET_W: f32 = 420.0;
const SET_H: f32 = 500.0;
/// Toggle order in the settings window (index into `App::s_toggle_hover`):
/// floating window, detailed GPU view, "Start with Windows".
const SETTINGS_TOGGLES: usize = 3;
/// Metric checkboxes, in the order of `SGeo::checks`:
/// VRAM, GPU load, GPU temperature, GPU power, CPU, RAM, Swap.
const SETTINGS_CHECKS: usize = 7;

/// Refresh interval choices in milliseconds.
const REFRESH_OPTIONS: [u32; 4] = [1000, 2000, 5000, 10000];
const DEFAULT_REFRESH: u32 = 1000;

// Usage-bar colours: accent below 70 %, amber below 90 %, red above.
const BAR_MID: u32 = 0xFFF59E0B;
const BAR_HIGH: u32 = 0xFFEF4444;
/// Fallback accent when Windows reports none.
const ACCENT_FALLBACK: u32 = 0xFF10B981;

static APP: AtomicPtr<App> = AtomicPtr::new(std::ptr::null_mut());

/// State shared with the sampling thread. Sampling (NVML, PDH) can take
/// hundreds of milliseconds, so it never runs on the UI thread.
struct Shared {
    /// Latest reading, handed over to the UI thread by `WM_SNAPSHOT`.
    snap: Mutex<Option<metrics::Snapshot>>,
    refresh_ms: AtomicU32,
    /// True while the GPU rows are wanted: detailed view on and the card
    /// visible. Nothing touches the GPU (NVML or the PDH counters) while it
    /// is false.
    want_gpu: AtomicBool,
    swap_pagefile: AtomicBool,
    /// Ask for a reading right now instead of waiting for the interval.
    wake: AtomicBool,
}

/// Delay before the first reading on a fresh launch.
const FIRST_SAMPLE_MS: u64 = 500;

/// Sampling loop. Runs for the life of the process. `hwnd` is passed as a
/// plain integer because `HWND` is not `Send`.
fn spawn_sampler(hwnd: isize, shared: Arc<Shared>) {
    std::thread::spawn(move || {
        let hwnd = HWND(hwnd as *mut c_void);
        let mut sampler = Sampler::new();
        // Prime: CPU% is a delta between two readings, so take one and
        // discard it (this also initialises NVML).
        let _ = sampler.sample(shared.want_gpu.load(Ordering::Relaxed));
        let mut next = std::time::Instant::now() + std::time::Duration::from_millis(FIRST_SAMPLE_MS);
        loop {
            loop {
                if shared.wake.swap(false, Ordering::Relaxed) {
                    break;
                }
                let now = std::time::Instant::now();
                if now >= next {
                    break;
                }
                std::thread::sleep((next - now).min(std::time::Duration::from_millis(20)));
            }
            sampler.set_swap_mode(shared.swap_pagefile.load(Ordering::Relaxed));
            let snap = sampler.sample(shared.want_gpu.load(Ordering::Relaxed));
            if let Ok(mut slot) = shared.snap.lock() {
                *slot = Some(snap);
            }
            unsafe {
                let _ = PostMessageW(hwnd, WM_SNAPSHOT, WPARAM(0), LPARAM(0));
            }
            let ms = shared.refresh_ms.load(Ordering::Relaxed).max(200) as u64;
            next = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        }
    });
}

struct Theme {
    dark: bool,
    card: u32,
    text: u32,
    sub: u32,
    track: u32,
    accent: u32,
}

impl Theme {
    fn load() -> Self {
        let personalize = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let dark = reg_dword(personalize, w!("SystemUsesLightTheme")) == Some(0);
        let accent = accent_color();
        if dark {
            Self { dark, card: 0xFF2B2B2B, text: 0xFFF2F2F2, sub: 0xFF9CA3AF, track: 0xFF484848, accent }
        } else {
            Self { dark, card: 0xFFFFFFFF, text: 0xFF1F2933, sub: 0xFF667085, track: 0xFFE4E7EB, accent }
        }
    }
}

/// Windows accent colour, used for the settings controls and the low-load bar.
/// Takes the light accent from the palette Explorer builds around the user's
/// accent colour (the tint Windows itself uses for highlights), falling back
/// to the DWM accent colour.
fn accent_color() -> u32 {
    // AccentPalette: eight 32-bit COLORREF entries, lightest first.
    unsafe {
        let mut buf = [0u8; 32];
        let mut n = buf.len() as u32;
        if RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr() as *mut c_void),
            Some(&mut n),
        )
        .is_ok()
            && n >= 16
        {
            for i in [1usize, 2, 0] {
                let (r, g, b) = (buf[i * 4] as u32, buf[i * 4 + 1] as u32, buf[i * 4 + 2] as u32);
                if r | g | b != 0 {
                    return 0xFF000000 | (r << 16) | (g << 8) | b;
                }
            }
        }
    }
    // DWM stores the picked colour as 0xAABBGGRR.
    if let Some(v) = reg_dword(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor")) {
        let (r, g, b) = (v & 0xFF, (v >> 8) & 0xFF, (v >> 16) & 0xFF);
        if r | g | b != 0 {
            return 0xFF000000 | (r << 16) | (g << 8) | b;
        }
    }
    // Otherwise fall back to the current colourisation colour.
    unsafe {
        let mut c = 0u32;
        let mut opaque = BOOL::from(false);
        if DwmGetColorizationColor(&mut c, &mut opaque).is_ok() {
            let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
            if r | g | b != 0 {
                return 0xFF000000 | (r << 16) | (g << 8) | b;
            }
        }
    }
    ACCENT_FALLBACK
}

fn bar_color(pct: f32, accent: u32, warn: f32, crit: f32) -> u32 {
    if pct < warn {
        accent
    } else if pct < crit {
        BAR_MID
    } else {
        BAR_HIGH
    }
}

/// One rendered overlay row: label + right-aligned value, optionally with a
/// usage bar underneath.
struct RenderRow {
    label: String,
    value: String,
    pct: Option<f32>,
    y: f32,
}

struct Model {
    rows: Vec<RenderRow>,
    /// (y, GPU name) of the divider + device title between system and GPU rows.
    sep: Option<(f32, String)>,
    h: f32,
}

struct App {
    overlay: HWND,
    settings: HWND, // null when the settings window is closed
    shared: Arc<Shared>,
    snap: metrics::Snapshot,
    theme: Theme,
    dpi: u32,
    fonts: Option<(u32, HFONT, HFONT, HFONT)>, // (dpi, small, value, title)
    /// Fonts for the floating card, keyed by the pixel sizes they were made at.
    ofonts: Option<((i32, i32, i32), HFONT, HFONT, HFONT)>,
    /// Off-screen bitmap the card is painted into; reused between frames so a
    /// drag or resize does not allocate and free it every time.
    frame: Option<Frame>,
    icon: HICON,
    // Persisted settings.
    show_overlay: bool,
    /// The card should open as soon as the first reading arrives.
    pending_show: bool,
    /// True when the GPU reader is NVML (temperature and power available).
    gpu_nvidia: bool,
    refresh_ms: u32,
    detailed: bool,
    /// LAYER_DESKTOP / LAYER_WINDOWED / LAYER_ALL.
    layer_mode: u32,
    /// Opacity of the floating card, 30..=100 percent.
    opacity: u32,
    /// User scale of the floating card (1.0 = the built-in size).
    ui_scale: f32,
    cb_vram: bool,
    cb_cpu: bool,
    cb_ram: bool,
    cb_gpu: bool,
    cb_temp: bool,
    cb_power: bool,
    cb_swap: bool,
    /// false = commit (GlobalMemoryStatusEx), true = page file usage (PDH).
    swap_pagefile: bool,
    hotkeys: shortcuts::Hotkeys,
    /// Time of the last processed toggle-hotkey press, for debouncing.
    last_hotkey: Option<std::time::Instant>,
    // Overlay interaction.
    dragging: bool,
    drag_off: (i32, i32),
    /// Corner-resize drag: which corner is held, and the opposite corner
    /// (screen pixels) that stays put while the card grows.
    resizing: bool,
    resize_left: bool,
    resize_anchor: (i32, i32),
    /// Paint statistics of the current resize drag, for the debug log.
    resize_frames: u32,
    resize_ms: f32,
    /// 0 = none, 1 = bottom-left, 2 = bottom-right resize grip under the mouse.
    corner_hover: u8,
    /// Z-order last applied to the card, so it is only touched on change.
    zorder: HWND,
    close_hover: bool,
    /// Label of the row under the cursor, for the info tooltip.
    hover_label: Option<String>,
    // Settings interaction (toggle indices as in SETTINGS_TOGGLES).
    s_close_hover: bool,
    s_toggle_hover: [bool; SETTINGS_TOGGLES],
    s_drop_hover: bool,
    s_seg_hover: [bool; 2],
    s_layer_hover: bool,
    s_key_hover: bool,
    s_slider_hover: bool,
    s_slider_drag: bool,
    s_check_hover: [bool; SETTINGS_CHECKS],
    /// The key-capture row is armed: the next key press becomes the shortcut.
    capturing: bool,
    tracking: bool,
    s_tracking: bool,
    // Tray.
    autostart_on: bool,
    taskbar_created: u32,
    tray_retries: u32,
    face: PCWSTR,
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // SetPreferredAppMode must run before uxtheme.dll loads (ordinal 135)
        // so the popup menus follow the system dark/light theme.
        menu_dark_mode(Theme::load().dark);

        // Second launch: ask the running instance to toggle the overlay (or
        // open the settings window) instead.
        let _mutex = CreateMutexW(None, BOOL::from(true), w!("Local\\SystemMonitorTray.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            match FindWindowW(OVERLAY_CLASS, None) {
                Ok(h) => {
                    let msg = if std::env::args().any(|a| a == SETTINGS_ARG) { WM_OPEN_SETTINGS } else { WM_TOGGLE };
                    let _ = PostMessageW(h, msg, WPARAM(0), LPARAM(0));
                }
                Err(_) => {}
            }
            return;
        }

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let proc: WNDPROC = Some(wndproc);
        for class in [OVERLAY_CLASS, SETTINGS_CLASS] {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: proc,
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        let Ok(overlay) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            OVERLAY_CLASS,
            w!("System Monitor Tray"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            HINSTANCE::from(hinst),
            None,
        ) else {
            return;
        };
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(overlay, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const c_void, 4);

        let mut dpi = 96u32;
        let _ = GetDpiForMonitor(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST), MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi);
        let app = Box::new(App {
            overlay,
            settings: HWND::default(),
            shared: Arc::new(Shared {
                snap: Mutex::new(None),
                refresh_ms: AtomicU32::new(reg_dword(SETTINGS_KEY, w!("RefreshMs")).filter(|v| REFRESH_OPTIONS.contains(v)).unwrap_or(DEFAULT_REFRESH)),
                want_gpu: AtomicBool::new(
                    reg_dword(SETTINGS_KEY, w!("Detailed")).unwrap_or(1) != 0
                        && reg_dword(SETTINGS_KEY, w!("ShowOverlay")).unwrap_or(1) != 0,
                ),
                swap_pagefile: AtomicBool::new(reg_dword(SETTINGS_KEY, w!("SwapMode")).unwrap_or(1) != 0),
                wake: AtomicBool::new(false),
            }),
            snap: metrics::Snapshot { cpu_pct: 0.0, ram_used: 0, ram_total: 0, swap_used: 0, swap_total: 0, gpu: None },
            theme: Theme::load(),
            dpi,
            fonts: None,
            ofonts: None,
            frame: None,
            icon: HICON::default(),
            show_overlay: reg_dword(SETTINGS_KEY, w!("ShowOverlay")).unwrap_or(1) != 0,
            pending_show: false,
            gpu_nvidia: true,
            refresh_ms: reg_dword(SETTINGS_KEY, w!("RefreshMs")).filter(|v| REFRESH_OPTIONS.contains(v)).unwrap_or(DEFAULT_REFRESH),
            detailed: reg_dword(SETTINGS_KEY, w!("Detailed")).unwrap_or(1) != 0,
            layer_mode: reg_dword(SETTINGS_KEY, w!("LayerOver")).filter(|v| *v <= LAYER_ALL).unwrap_or(LAYER_WINDOWED),
            opacity: reg_dword(SETTINGS_KEY, w!("Opacity")).map(|v| v.clamp(OPACITY_MIN, 100)).unwrap_or(100),
            ui_scale: reg_dword(SETTINGS_KEY, w!("UiScale"))
                .map(|v| (v as f32 / 100.0).clamp(SCALE_MIN, SCALE_MAX))
                .unwrap_or(1.0),
            cb_vram: reg_dword(SETTINGS_KEY, w!("CbVram")).unwrap_or(1) != 0,
            cb_cpu: reg_dword(SETTINGS_KEY, w!("CbCpu")).unwrap_or(1) != 0,
            cb_ram: reg_dword(SETTINGS_KEY, w!("CbRam")).unwrap_or(1) != 0,
            cb_gpu: reg_dword(SETTINGS_KEY, w!("CbGpu")).unwrap_or(1) != 0,
            cb_temp: reg_dword(SETTINGS_KEY, w!("CbTemp")).unwrap_or(1) != 0,
            cb_power: reg_dword(SETTINGS_KEY, w!("CbPower")).unwrap_or(1) != 0,
            cb_swap: reg_dword(SETTINGS_KEY, w!("CbSwap")).unwrap_or(1) != 0,
            swap_pagefile: reg_dword(SETTINGS_KEY, w!("SwapMode")).unwrap_or(1) != 0,
            hotkeys: shortcuts::Hotkeys::load(),
            last_hotkey: None,
            dragging: false,
            drag_off: (0, 0),
            resizing: false,
            resize_left: false,
            resize_anchor: (0, 0),
            resize_frames: 0,
            resize_ms: 0.0,
            corner_hover: 0,
            zorder: HWND::default(),
            close_hover: false,
            hover_label: None,
            s_close_hover: false,
            s_toggle_hover: [false; SETTINGS_TOGGLES],
            s_drop_hover: false,
            s_seg_hover: [false; 2],
            s_layer_hover: false,
            s_key_hover: false,
            s_slider_hover: false,
            s_slider_drag: false,
            s_check_hover: [false; SETTINGS_CHECKS],
            capturing: false,
            tracking: false,
            s_tracking: false,
            autostart_on: autostart_enabled(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            tray_retries: 0,
            face: pick_font_face(),
        });
        let app = Box::into_raw(app);
        APP.store(app, Ordering::Relaxed);
        let app = &mut *app;
        app.apply_opacity();
        app.update_icon();
        // At logon the taskbar may not exist yet; keep retrying for a while.
        if !app.tray(NIM_ADD) {
            SetTimer(app.overlay, TIMER_TRAY, 2000, None);
        }
        if autostart_enabled() {
            set_autostart(true); // keep the Run entry pointing at this exe
        }
        let _ = app.hotkeys.register(app.overlay);
        // Sampling runs on its own thread (see `spawn_sampler`) so a slow
        // NVML/PDH query cannot stall a drag or a repaint.
        spawn_sampler(app.overlay.0 as isize, app.shared.clone());
        // The card opens as soon as the first reading lands.
        if app.show_overlay {
            app.pending_show = true;
        }
        app.sync_gpu_want();
        // Release the pages touched during startup (NVML, GDI, the tray, the
        // first frame); they fault back in on demand.
        let _ = EmptyWorkingSet(GetCurrentProcess());
        let _ = SetTimer(app.overlay, TIMER_TRIM, 20_000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let p = APP.load(Ordering::Relaxed);
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let app = &mut *p;
    if hwnd == app.settings {
        return app.settings_handle(msg, w, l).unwrap_or_else(|| DefWindowProcW(hwnd, msg, w, l));
    }
    app.overlay_handle(msg, w, l).unwrap_or_else(|| DefWindowProcW(hwnd, msg, w, l))
}

fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

fn mouse_xy(l: LPARAM) -> (f32, f32) {
    ((l.0 & 0xFFFF) as i16 as f32, ((l.0 >> 16) & 0xFFFF) as i16 as f32)
}

impl App {
    fn overlay_handle(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_TRAY => match loword(l.0 as usize) {
                    WM_LBUTTONUP => self.toggle_overlay(),
                    WM_RBUTTONUP => self.menu(),
                    _ => {}
                },
                WM_TOGGLE => self.toggle_overlay(),
                WM_OPEN_SETTINGS => self.open_settings(),
                WM_NULL => {
                    // Re-read the shortcut store and register it.
                    self.hotkeys = shortcuts::Hotkeys::load();
                    if let Err(e) = self.hotkeys.register(self.overlay) {
                        let _ = MessageBoxW(self.overlay, &HSTRING::from(e), w!("System Monitor Tray"), MB_OK | MB_ICONWARNING);
                    }
                }
                shortcuts::WM_SHORTCUTS => {
                    // Re-read the store and (re)register the hotkey; a rejected
                    // binding keeps the previous one.
                    let old_toggle = self.hotkeys.toggle;
                    self.hotkeys = shortcuts::Hotkeys::load();
                    if let Err(e) = self.hotkeys.register(self.overlay) {
                        let _ = MessageBoxW(self.overlay, &HSTRING::from(e), w!("System Monitor Tray"), MB_OK | MB_ICONWARNING);
                        if w.0 == 1 {
                            // wParam 1 = Save: roll the binding back.
                            self.hotkeys.toggle = old_toggle;
                            self.hotkeys.save();
                            let _ = self.hotkeys.register(self.overlay);
                        }
                    }
                    // Show the binding that is in effect.
                    self.render_settings();
                }
                WM_HOTKEY if w.0 as u32 == shortcuts::HK_TOGGLE as u32 => {
                    // A single press can deliver WM_HOTKEY more than once
                    // (auto-repeat or vendor software re-firing it), which would
                    // toggle straight back. Ignore repeats within 500 ms.
                    let now = std::time::Instant::now();
                    if self
                        .last_hotkey
                        .is_some_and(|t| now.duration_since(t).as_millis() < 500)
                    {
                        // duplicate press within the debounce window: ignore
                    } else {
                        self.last_hotkey = Some(now);
                        if self.hotkeys.show_popup() {
                            self.toggle_overlay();
                        }
                    }
                }
                WM_TIMER if w.0 == TIMER_TRAY => {
                    self.tray_retries += 1;
                    if self.tray(NIM_ADD) || self.tray_retries >= 60 {
                        let _ = KillTimer(self.overlay, TIMER_TRAY);
                    }
                }
                WM_SNAPSHOT => {
                    if let Ok(mut slot) = self.shared.snap.lock() {
                        if let Some(s) = slot.take() {
                            self.snap = s;
                        }
                    }
                    if let Some(g) = &self.snap.gpu {
                        self.gpu_nvidia = g.nvidia;
                    }
                    if self.pending_show {
                        self.pending_show = false;
                        self.show_overlay_now();
                    } else if self.show_overlay && !self.dragging && !self.resizing {
                        // The row set can change between samples (GPU rows
                        // appearing, readings dropping out), so re-fit the
                        // window before repainting.
                        self.fit_overlay();
                        self.render_overlay();
                    }
                    self.update_tip();
                }
                WM_TIMER if w.0 == TIMER_ZORDER => self.sync_zorder(),
                WM_TIMER if w.0 == TIMER_TRIM => {
                    // Idle housekeeping: keep the resident set small; skipped
                    // while dragging.
                    if !self.dragging && !self.resizing {
                        let _ = EmptyWorkingSet(GetCurrentProcess());
                    }
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = mouse_xy(l);
                    let s = self.oscale();
                    // Card content is inset by the shadow margin.
                    let (cx, cy) = (x / s - SHADOW, y / s - SHADOW);
                    if self.close_hit(cx, cy) {
                        self.show_overlay = false;
                        set_dword(w!("ShowOverlay"), 0);
                        self.hide_overlay_now();
                        return None;
                    }
                    // Bottom corners resize the card, anchored at the opposite
                    // corner so the card grows in the direction dragged.
                    if let Some(left) = self.resize_corner(cx, cy) {
                        let mut pt = POINT::default();
                        let mut wr = RECT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = GetWindowRect(self.overlay, &mut wr);
                        self.resizing = true;
                        self.resize_left = left;
                        self.resize_anchor = if left { (wr.right, wr.top) } else { (wr.left, wr.top) };
                        let _ = SetCapture(self.overlay);
                        return None;
                    }
                    if cy <= HEADER_H {
                        // Drag the card by its header.
                        let mut pt = POINT::default();
                        let mut wr = RECT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = GetWindowRect(self.overlay, &mut wr);
                        self.dragging = true;
                        self.drag_off = (pt.x - wr.left, pt.y - wr.top);
                        let _ = SetCapture(self.overlay);
                    }
                }
                WM_MOUSEMOVE => {
                    let (x, y) = mouse_xy(l);
                    if self.resizing {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let base = CARD_W * self.scale();
                        let width = if self.resize_left {
                            (self.resize_anchor.0 - pt.x) as f32
                        } else {
                            (pt.x - self.resize_anchor.0) as f32
                        };
                        // Snap to 0.5 % steps: the card still follows the
                        // cursor pixel by pixel, but far fewer repaints.
                        let ns = ((width / base).clamp(SCALE_MIN, SCALE_MAX) * 200.0).round() / 200.0;
                        if (ns - self.ui_scale).abs() > 1e-4 {
                            self.ui_scale = ns;
                            let (w, h) = self.overlay_win_size();
                            let px0 = if self.resize_left {
                                self.resize_anchor.0 - w
                            } else {
                                self.resize_anchor.0
                            };
                            self.set_overlay_rect(px0, self.resize_anchor.1, w, h);
                            self.render_overlay();
                        }
                        return Some(LRESULT(0));
                    }
                    if self.dragging {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = SetWindowPos(
                            self.overlay, HWND_TOPMOST,
                            pt.x - self.drag_off.0, pt.y - self.drag_off.1, 0, 0,
                            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
                        );
                    } else {
                        let s = self.oscale();
                        let (cx, cy) = (x / s - SHADOW, y / s - SHADOW);
                        let h = self.close_hit(cx, cy);
                        if h != self.close_hover {
                            self.close_hover = h;
                            self.render_overlay();
                        }
                        // Resize grips light up under the cursor.
                        let ch = match self.resize_corner(cx, cy) {
                            Some(true) => 1,
                            Some(false) => 2,
                            None => 0,
                        };
                        if ch != self.corner_hover {
                            self.corner_hover = ch;
                            self.render_overlay();
                        }
                        // Info tooltip: hover a row to explain what it shows.
                        let mut hover: Option<String> = None;
                        {
                            let m = self.overlay_model();
                            if cx >= PAD_X - 4.0 && cx <= CARD_W - PAD_X + 4.0 {
                                for r in &m.rows {
                                    if cy >= r.y && cy <= r.y + ROW_H - 8.0 && row_tip(&r.label).is_some() {
                                        hover = Some(r.label.clone());
                                        break;
                                    }
                                }
                            }
                        }
                        if hover != self.hover_label {
                            self.hover_label = hover;
                            self.render_overlay();
                        }
                        if !self.tracking {
                            let mut t = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: self.overlay,
                                dwHoverTime: 0,
                            };
                            self.tracking = TrackMouseEvent(&mut t).is_ok();
                        }
                    }
                }
                WM_LBUTTONUP => {
                    let _ = ReleaseCapture();
                    self.end_pointer_gesture();
                }
                WM_CAPTURECHANGED => {
                    self.end_pointer_gesture();
                }
                WM_MOUSELEAVE => {
                    self.tracking = false;
                    let mut dirty = false;
                    if self.close_hover {
                        self.close_hover = false;
                        dirty = true;
                    }
                    if self.corner_hover != 0 {
                        self.corner_hover = 0;
                        dirty = true;
                    }
                    if self.hover_label.take().is_some() {
                        dirty = true;
                    }
                    if dirty {
                        self.render_overlay();
                    }
                }
                WM_SETCURSOR => {
                    // Diagonal resize cursor over the two bottom corners.
                    if loword(l.0 as usize) == HTCLIENT as u32 {
                        let mut pt = POINT::default();
                        let mut wr = RECT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = GetWindowRect(self.overlay, &mut wr);
                        let s = self.oscale();
                        let cx = (pt.x - wr.left) as f32 / s;
                        let cy = (pt.y - wr.top) as f32 / s;
                        if let Some(left) = self.resize_corner(cx, cy) {
                            let id = if left { IDC_SIZENESW } else { IDC_SIZENWSE };
                            if let Ok(c) = LoadCursorW(None, id) {
                                let _ = SetCursor(c);
                                return Some(LRESULT(1));
                            }
                        }
                    }
                }
                WM_WINDOWPOSCHANGING => {
                    // Desktop/game modes pin the card to an anchor: a raise
                    // request must not lift it over the desktop or a game.
                    let want = self.layer_after();
                    if want != HWND_TOPMOST {
                        let wp = l.0 as *mut WINDOWPOS;
                        if !wp.is_null() && ((*wp).flags.0 & SWP_NOZORDER.0) == 0 {
                            (*wp).hwndInsertAfter = want;
                        }
                    }
                }
                WM_DWM_ACCENT => {
                    self.theme = Theme::load();
                    self.update_icon();
                    self.tray(NIM_MODIFY);
                    self.render_overlay();
                    self.render_settings();
                }
                WM_PAINT => self.validate(),
                WM_ERASEBKGND => return Some(LRESULT(1)),
                WM_DPICHANGED => {
                    self.dpi = loword(w.0);
                    if self.dragging || self.resizing {
                        // Mid-drag the card must stay under the cursor:
                        // place_overlay would jump it to the last saved spot.
                        let (w, h) = self.overlay_win_size();
                        if self.resizing {
                            let px0 = if self.resize_left {
                                self.resize_anchor.0 - w
                            } else {
                                self.resize_anchor.0
                            };
                            self.set_overlay_rect(px0, self.resize_anchor.1, w, h);
                        } else {
                            let mut wr = RECT::default();
                            let _ = GetWindowRect(self.overlay, &mut wr);
                            let mut pt = POINT::default();
                            let _ = GetCursorPos(&mut pt);
                            self.set_overlay_rect(wr.left, wr.top, w, h);
                            self.drag_off = (pt.x - wr.left, pt.y - wr.top);
                        }
                    } else {
                        self.place_overlay();
                    }
                    self.render_overlay();
                }
                WM_DISPLAYCHANGE => {
                    self.place_overlay();
                    self.render_overlay();
                }
                WM_SETTINGCHANGE => {
                    if param_string(l) == Some("ImmersiveColorSet".to_string()) {
                        self.theme = Theme::load();
                        self.update_icon();
                        self.tray(NIM_MODIFY);
                        self.render_overlay();
                        self.render_settings();
                    }
                }
                WM_DESTROY => {
                    self.tray(NIM_DELETE);
                    PostQuitMessage(0);
                }
                m if m == self.taskbar_created && m != 0 => {
                    self.update_icon();
                    self.tray(NIM_ADD);
                }
                _ => return None,
            }
        }
        Some(LRESULT(0))
    }

    // ---- overlay show / hide / toggle --------------------------------------

    fn toggle_overlay(&mut self) {
        if self.show_overlay {
            self.show_overlay = false;
            set_dword(w!("ShowOverlay"), 0);
            self.hide_overlay_now();
        } else {
            self.show_overlay = true;
            set_dword(w!("ShowOverlay"), 1);
            self.show_overlay_now();
        }
    }

    /// Resizes the card to the current row set without moving it, so the
    /// window always matches what is drawn.
    fn fit_overlay(&mut self) {
        let (w, h) = self.overlay_win_size();
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.overlay, &mut wr);
        }
        if (wr.right - wr.left) != w || (wr.bottom - wr.top) != h {
            let (x, y) = self.clamp_pos((wr.left, wr.top), w, h);
            self.set_overlay_rect(x, y, w, h);
        }
    }

    /// Keeps the sampler's GPU switch in step with "detailed view on and card
    /// visible". Turning it off means no NVML or PDH calls at all; turning it
    /// on takes a reading right away so the GPU rows appear at once.
    fn sync_gpu_want(&mut self) {
        let want = self.detailed && (self.show_overlay || self.pending_show);
        let was = self.shared.want_gpu.swap(want, Ordering::Relaxed);
        if want != was {
            self.shared.wake.store(true, Ordering::Relaxed);
        }
    }

    fn show_overlay_now(&mut self) {
        unsafe {
            self.place_overlay();
            let _ = ShowWindow(self.overlay, SW_SHOWNOACTIVATE);
            // An invalid rectangle queued while the window was hidden is
            // dropped, so ask for the first frame now that it is on screen.
            self.render_overlay();
            let _ = SetTimer(self.overlay, TIMER_ZORDER, 800, None);
        }
        self.sync_gpu_want();
    }

    /// Finishes a drag or resize gesture: stores the new size/position and
    /// repaints the frame that was skipped while the mouse was down. Called
    /// from both WM_LBUTTONUP and WM_CAPTURECHANGED, because releasing the
    /// capture delivers the latter first.
    fn end_pointer_gesture(&mut self) {
        if self.resizing {
            self.resizing = false;
            set_dword(w!("UiScale"), (self.ui_scale * 100.0).round() as u32);
            self.save_position();
            self.resize_frames = 0;
            self.resize_ms = 0.0;
        }
        if self.dragging {
            self.dragging = false;
            self.save_position();
            self.render_overlay();
        }
    }

    fn hide_overlay_now(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
            let _ = KillTimer(self.overlay, TIMER_ZORDER);
            let _ = ShowWindow(self.overlay, SW_HIDE);
            // Trim the working set while hidden; the pages fault back in on
            // demand.
            let _ = EmptyWorkingSet(GetCurrentProcess());
        }
        self.dragging = false;
        self.resizing = false;
        self.corner_hover = 0;
        self.close_hover = false;
        self.hover_label = None;
        self.sync_gpu_want();
    }

    /// Re-render with the current reading and request a fresh one right away.
    fn refresh_now(&mut self) {
        self.shared.wake.store(true, Ordering::Relaxed);
        self.place_overlay();
        self.render_overlay();
        self.update_tip();
    }

    fn validate(&mut self) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(self.overlay, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(self.overlay, &mut rc);
            if rc.right > 0 && rc.bottom > 0 && !self.dragging {
                let (w, h) = (rc.right, rc.bottom);
                let mut f = self.frame.take();
                let stale = match &f {
                    Some(fr) => fr.w != w || fr.h != h,
                    None => true,
                };
                if stale {
                    if let Some(fr) = f.take() {
                        fr.dispose();
                    }
                    f = Frame::new(self.overlay);
                }
                if let Some(f) = f.as_mut() {
                    let t0 = std::time::Instant::now();
                    {
                        let mut cv = f.canvas();
                        self.draw_overlay(&mut cv);
                    }
                    let (small, value, title) = self.overlay_fonts();
                    self.draw_overlay_text(f.mdc, small, value, title);
                    // The card is handed to the compositor with per-pixel
                    // alpha: background and header fade with the transparency
                    // slider, the metric rows stay opaque.
                    {
                        let n = (f.w * f.h) as usize;
                        let px = std::slice::from_raw_parts_mut(f.bits, n);
                        self.apply_card_alpha(px, f.w, f.h);
                    }
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(self.overlay, &mut wr);
                    let dst = POINT { x: wr.left, y: wr.top };
                    let size = SIZE { cx: f.w, cy: f.h };
                    let src = POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let _ = UpdateLayeredWindow(
                        self.overlay,
                        hdc,
                        Some(&dst),
                        Some(&size),
                        f.mdc,
                        Some(&src),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                    if self.resizing {
                        self.resize_frames += 1;
                        self.resize_ms += t0.elapsed().as_secs_f32() * 1000.0;
                    }
                }
                self.frame = f;
            }
            let _ = EndPaint(self.overlay, &ps);
        }
    }

    /// Builds the alpha channel of the card: the background and the header
    /// row (icon, title, drag grip) fade with the transparency slider, while
    /// the metric rows and the close button stay fully opaque. Pixels are
    /// turned into premultiplied alpha, which is what UpdateLayeredWindow
    /// expects.
    fn apply_card_alpha(&self, px: &mut [u32], w: i32, h: i32) {
        let s = self.oscale();
        let m = self.overlay_model();
        let (cw, ch) = (CARD_W * s, m.h * s);
        let rad = 12.0 * self.scale();
        let head = HEADER_H * s;
        let (ccx, ccy) = self.close_geo();
        let (ccx, ccy) = (ccx * s, ccy * s);
        let close_r = 12.0 * s;
        let fade = (self.opacity.clamp(OPACITY_MIN, 100) as f32) / 100.0;
        let bg = self.theme.card & 0xFFFFFF;
        let chan = |c: u32, sh: u32| ((c >> sh) & 0xFF) as i32;
        for y in 0..h {
            let fy = y as f32 + 0.5;
            let in_head = fy < head;
            let mid_row = fy >= rad && fy <= ch - rad;
            for x in 0..w {
                let i = (y * w + x) as usize;
                let c = px[i];
                let fx = x as f32 + 0.5;
                // Fully covered unless the pixel sits in a rounded corner.
                let covered = (mid_row && fx >= 0.5 && fx <= cw - 0.5)
                    || (fx >= rad && fx <= cw - rad && fy >= 0.5 && fy <= ch - 0.5);
                let cover = if covered {
                    1.0
                } else {
                    gfx::rrect_cover(fx, fy, 0.0, 0.0, cw, ch, rad)
                };
                if cover <= 0.0 {
                    px[i] = 0;
                    continue;
                }
                // Anything that is not the plain card colour is content.
                let diff = (chan(c, 16) - chan(bg, 16)).abs()
                    .max((chan(c, 8) - chan(bg, 8)).abs())
                    .max((chan(c, 0) - chan(bg, 0)).abs());
                let content = diff > 3;
                let keep = (fy >= head && content)
                    || (in_head
                        && (fx - ccx).abs() <= close_r
                        && (fy - ccy).abs() <= close_r
                        && (fx - ccx).hypot(fy - ccy) <= close_r);
                let a = (if keep { 1.0 } else { fade }) * cover;
                let mut out = ((a * 255.0 + 0.5) as u32) << 24;
                for sh in [16, 8, 0] {
                    let v = ((chan(c, sh) as f32) * a + 0.5) as u32;
                    out |= v.min(255) << sh;
                }
                px[i] = out;
            }
        }
    }

    fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// True when the GPU reader can report temperature and power, which only
    /// the NVIDIA path can. Unknown (no reading yet) counts as NVIDIA so the
    /// controls are not greyed out before the first sample.
    fn nvidia(&self) -> bool {
        self.gpu_nvidia
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale()).round() as i32
    }

    /// Scale of the floating card: monitor DPI times the user scale.
    fn oscale(&self) -> f32 {
        self.scale() * self.ui_scale
    }

    /// The card's transparency is per-pixel (see `apply_card_alpha`), so a
    /// change only needs a repaint.
    fn apply_opacity(&mut self) {
        self.render_overlay();
    }

    /// Where the card belongs in the z-order right now.
    fn layer_after(&self) -> HWND {
        match self.layer_mode {
            // "Desktop background": just above the shell's desktop windows,
            // so the card sits over the wallpaper but under every app.
            LAYER_DESKTOP => desktop_anchor(self.overlay),
            // Above windowed apps, but step aside for a game that owns the
            // display in exclusive full screen (a topmost window appearing
            // over one would kick it out of full screen).
            LAYER_WINDOWED => {
                if shortcuts::fullscreen_game() { desktop_anchor(self.overlay) } else { HWND_TOPMOST }
            }
            _ => HWND_TOPMOST,
        }
    }

    /// Applies the z-order. Topmost only has to be set when it changes; a
    /// desktop/game anchor is re-asserted every tick because the shell can
    /// raise the desktop over the card at any time.
    fn sync_zorder(&mut self) {
        let want = self.layer_after();
        let changed = want != self.zorder;
        self.zorder = want;
        if !changed && want == HWND_TOPMOST {
            return;
        }
        unsafe {
            let _ = SetWindowPos(
                self.overlay, want, 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }

    }

    // ---- position memory ----------------------------------------------------

    fn overlay_win_size(&self) -> (i32, i32) {
        let s = self.oscale();
        let h = self.overlay_model().h;
        (
            ((CARD_W + 2.0 * SHADOW) * s).round() as i32,
            ((h + 2.0 * SHADOW) * s).round() as i32,
        )
    }

    fn place_overlay(&mut self) {
        let (w, h) = self.overlay_win_size();
        let saved = match (reg_dword(SETTINGS_KEY, w!("OverlayX")), reg_dword(SETTINGS_KEY, w!("OverlayY"))) {
            (Some(x), Some(y)) => Some((x as i32, y as i32)),
            _ => None,
        };
        let def = self.default_pos(w, h);
        let pos0 = saved.unwrap_or(def);
        let pos = self.clamp_pos(pos0, w, h);
        let top = self.layer_after();
        self.zorder = top;
        unsafe {
            let _ = SetWindowPos(self.overlay, top, pos.0, pos.1, w, h, SWP_NOACTIVATE);
        }
    }

    /// Top-right corner of the work area of the monitor under the cursor.
    fn default_pos(&self, w: i32, h: i32) -> (i32, i32) {
        unsafe {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let hm = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hm, &mut mi);
            let margin = self.px(16.0);
            let wa = mi.rcWork;
            self.clamp_pos((wa.right - w - margin, wa.top + margin), w, h)
        }
    }

    fn clamp_pos(&self, (x, y): (i32, i32), w: i32, h: i32) -> (i32, i32) {
        unsafe {
            let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
            let (vw, vh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
            (x.clamp(vx, vx + vw - w), y.clamp(vy, vy + vh - h))
        }
    }

    fn save_position(&self) {
        let mut wr = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.overlay, &mut wr);
        }
        set_dword(w!("OverlayX"), wr.left as u32);
        set_dword(w!("OverlayY"), wr.top as u32);
    }

    // ---- overlay data model -------------------------------------------------

    fn overlay_model(&self) -> Model {
        let s = &self.snap;
        let mut rows = Vec::new();
        let mut sep = None;
        let mut y = HEADER_H + 4.0;
        let pct = |used: u64, total: u64| if total > 0 { used as f32 / total as f32 * 100.0 } else { 0.0 };

        if self.cb_cpu {
            rows.push(RenderRow { label: "CPU".into(), value: format!("{:.0}%", s.cpu_pct), pct: Some(s.cpu_pct.clamp(0.0, 100.0)), y });
            y += ROW_H;
        }
        if self.cb_ram {
            rows.push(RenderRow {
                label: "RAM".into(),
                value: format!("{:.1} / {:.1} GiB", metrics::gib(s.ram_used), metrics::gib(s.ram_total)),
                pct: Some(pct(s.ram_used, s.ram_total)),
                y,
            });
            y += ROW_H;
        }
        if self.cb_swap {
            rows.push(RenderRow {
                label: "Swap".into(),
                value: format!("{:.2} / {:.1} GiB", metrics::gib(s.swap_used), metrics::gib(s.swap_total)),
                pct: Some(pct(s.swap_used, s.swap_total)),
                y,
            });
            y += ROW_H;
        }

        // "Detailed view" gates the whole GPU block (VRAM, load, temp, power).
        if self.detailed {
        if let Some(g) = &s.gpu {
            sep = Some((y, g.name.clone()));
            y += SEP_H;
            // A row stays visible while its checkbox is on even if a reading
            // is temporarily unavailable (NVML returns None in some idle
            // states); the value shows an em dash.
            let vram_val = match g.vram {
                Some((used, total)) => format!("{:.2} / {:.2} GiB", metrics::gib(used), metrics::gib(total)),
                None => "\u{2014}".into(),
            };
            if self.cb_vram {
                rows.push(RenderRow {
                    label: "VRAM".into(),
                    value: vram_val,
                    pct: g.vram.map(|(u, t)| pct(u, t)),
                    y,
                });
                y += ROW_H;
                // Only worth a row when the workload is actually spilling out
                // of VRAM into system memory.
                if let Some(shared) = g.shared.filter(|s| *s > 256 * 1024 * 1024) {
                    rows.push(RenderRow {
                        label: "Shared".into(),
                        value: format!("{:.2} GiB", metrics::gib(shared)),
                        pct: None,
                        y,
                    });
                    y += ROW_H;
                }
            }
            if self.cb_gpu {
                rows.push(RenderRow {
                    label: "GPU load".into(),
                    value: g
                        .util
                        .map(|u| format!("{u:.0}%"))
                        .unwrap_or_else(|| "\u{2014}".into()),
                    pct: g.util.map(|u| u as f32),
                    y,
                });
                y += ROW_H;
            }
            if self.cb_temp && g.nvidia {
                let t = g.temp_c.map(|t| format!("{:.0}\u{b0}C", t));
                rows.push(RenderRow {
                    label: "Temperature".into(),
                    value: t.unwrap_or_else(|| "\u{2014}".into()),
                    pct: g.temp_c.map(|t| t as f32),
                    y,
                });
                y += ROW_H;
            }
            if self.cb_power && g.nvidia {
                let p = g.power_w.map(|p| format!("{:.0} W", p));
                rows.push(RenderRow { label: "Power".into(), value: p.unwrap_or_else(|| "\u{2014}".into()), pct: None, y });
                y += POWER_H;
            }
        }
        }
        Model { rows, sep, h: y + PAD_BOT }
    }

    // ---- tray ---------------------------------------------------------------

    fn tray(&self, op: NOTIFY_ICON_MESSAGE) -> bool {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.overlay,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = self.tip();
        for (d, c) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
            *d = c;
        }
        unsafe { Shell_NotifyIconW(op, &nid).as_bool() }
    }

    fn tip(&self) -> String {
        let s = &self.snap;
        if s.ram_total == 0 {
            return "System Monitor".to_string();
        }
        let mut out = format!(
            "CPU {:.0}%  \u{b7}  RAM {:.1}/{:.1} GiB",
            s.cpu_pct,
            metrics::gib(s.ram_used),
            metrics::gib(s.ram_total)
        );
        if let Some((used, total)) = s.gpu.as_ref().and_then(|g| g.vram) {
            out.push_str(&format!("  \u{b7}  VRAM {:.1}/{:.1} GiB", metrics::gib(used), metrics::gib(total)));
        }
        out
    }

    /// Tooltip text for a row. The VRAM one also carries the session peak.
    fn row_tip(&self, label: &str) -> Option<String> {
        if label == "VRAM" {
            if let Some(peak) = self.snap.gpu.as_ref().and_then(|g| g.peak_vram).filter(|p| *p > 0) {
                return Some(format!(
                    "GPU memory in use, out of total. Peak since start: {:.1} GiB.",
                    metrics::gib(peak)
                ));
            }
        }
        row_tip(label).map(|s| s.to_string())
    }

    fn update_tip(&self) {
        let _ = self.tray(NIM_MODIFY);
    }

    fn update_icon(&mut self) {
        unsafe {
            let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
            let rgb = if self.theme.dark { 0xFFFFFF } else { 0x1F2933 };
            let old = std::mem::replace(&mut self.icon, make_icon(size, rgb));
            if !old.is_invalid() {
                let _ = DestroyIcon(old);
            }
        }
    }

    fn menu(&mut self) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(m, MF_STRING, ID_SETTINGS, w!("Settings…"));
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(m, MF_STRING, ID_EXIT, w!("Exit"));
            menu_dark_mode(self.theme.dark);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.overlay);
            let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, self.overlay, None);
            let _ = PostMessageW(self.overlay, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(m);
            match cmd.0 as usize {
                ID_SETTINGS => self.open_settings(),
                ID_EXIT => {
                    let _ = DestroyWindow(self.overlay);
                }
                _ => {}
            }
        }
    }
}

// ======================= part 2: settings window + rendering =======================

struct SGeo {
    close: (f32, f32),
    /// Section header positions: floating window, GPU, CPU & memory, general.
    sec: [(f32, f32); 4],
    t_show: (f32, f32, f32, f32),
    /// Layer-priority dropdown.
    layer: (f32, f32, f32, f32),
    /// Transparency slider track.
    slider: (f32, f32, f32, f32),
    /// Key-capture row for the show/hide shortcut.
    key: (f32, f32, f32, f32),
    t_detailed: (f32, f32, f32, f32),
    /// VRAM, GPU load, GPU temp, GPU power, CPU, RAM, Swap.
    checks: [(f32, f32, f32, f32); SETTINGS_CHECKS],
    segs: (f32, f32, f32, f32),
    dropdown: (f32, f32, f32, f32),
    t_auto: (f32, f32, f32, f32),
}

/// Off-screen DIB the card is painted into, then handed to the window with
/// per-pixel alpha via UpdateLayeredWindow.
struct Frame {
    mdc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
    bits: *mut u32,
}

impl Frame {
    fn new(hwnd: HWND) -> Option<Self> {
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let (w, h) = (rc.right, rc.bottom);
            if w <= 0 || h <= 0 {
                return None;
            }
            let mdc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(mdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(mdc);
                return None;
            };
            let old = SelectObject(mdc, HGDIOBJ(bmp.0));
            Some(Frame { mdc, bmp, old, w, h, bits: bits as *mut u32 })
        }
    }

    fn canvas(&mut self) -> Canvas<'_> {
        let n = (self.w * self.h) as usize;
        Canvas {
            w: self.w,
            h: self.h,
            px: unsafe { std::slice::from_raw_parts_mut(self.bits, n) },
        }
    }

    fn dispose(self) {
        unsafe {
            let _ = SelectObject(self.mdc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.bmp.0));
            let _ = DeleteDC(self.mdc);
        }
    }
}

impl App {
    fn close_geo(&self) -> (f32, f32) {
        (CARD_W - PAD_X - 8.0, 20.0)
    }

    fn close_hit(&self, x: f32, y: f32) -> bool {
        let (cx, cy) = self.close_geo();
        (x - cx).hypot(y - cy) <= 9.5
    }

    /// Which bottom corner (if any) a card-space point is on: `Some(true)` for
    /// the bottom-left one, `Some(false)` for the bottom-right one.
    fn resize_corner(&self, x: f32, y: f32) -> Option<bool> {
        let h = self.overlay_model().h;
        const GRIP: f32 = 20.0;
        if y < h - GRIP {
            return None;
        }
        if x <= GRIP {
            Some(true)
        } else if x >= CARD_W - GRIP {
            Some(false)
        } else {
            None
        }
    }

    /// Moves and resizes the card directly (no saved-position lookup), used
    /// while a corner is being dragged.
    fn set_overlay_rect(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let top = self.layer_after();
        self.zorder = top;
        unsafe {
            let _ = SetWindowPos(self.overlay, top, x, y, w, h, SWP_NOACTIVATE);
        }
    }

    /// Fonts for the floating card, scaled by the monitor DPI * user scale.
    /// Keyed by the resulting pixel sizes, so a corner drag only recreates
    /// them when a size really changes instead of on every mouse move.
    fn overlay_fonts(&mut self) -> (HFONT, HFONT, HFONT) {
        let s = self.oscale();
        let px = |v: f32| (v * s).round().max(6.0) as i32;
        let key = (px(11.0), px(12.0), px(13.0));
        if let Some((k, a, b, c)) = self.ofonts {
            if k == key {
                return (a, b, c);
            }
            unsafe {
                let _ = DeleteObject(HGDIOBJ(a.0));
                let _ = DeleteObject(HGDIOBJ(b.0));
                let _ = DeleteObject(HGDIOBJ(c.0));
            }
        }
        let f = (
            ui_font(key.0, 400, self.face),
            ui_font(key.1, 400, self.face),
            ui_font(key.2, 600, self.face),
        );
        self.ofonts = Some((key, f.0, f.1, f.2));
        f
    }

    fn fonts(&mut self) -> (HFONT, HFONT, HFONT) {
        if let Some((dpi, a, b, c)) = self.fonts {
            if dpi == self.dpi {
                return (a, b, c);
            }
            unsafe {
                let _ = DeleteObject(HGDIOBJ(a.0));
                let _ = DeleteObject(HGDIOBJ(b.0));
                let _ = DeleteObject(HGDIOBJ(c.0));
            }
        }
        let mk = |size: f32, weight: i32| ui_font((size * self.scale()).round() as i32, weight, self.face);
        let f = (mk(11.0, 400), mk(12.0, 400), mk(13.0, 600));
        self.fonts = Some((self.dpi, f.0, f.1, f.2));
        f
    }

    // ---- overlay rendering ---------------------------------------------------

    fn render_overlay(&mut self) {
        unsafe {
            let _ = InvalidateRect(self.overlay, None, false);
        }
    }

    fn draw_overlay(&self, cv: &mut Canvas) {
        let t = &self.theme;
        let s = self.oscale();
        let m = self.overlay_model();
        let m0 = SHADOW * s;
        let (cw, ch) = (CARD_W * s, m.h * s);
        cv.clear(t.card);
        // The corner radius follows the monitor DPI only, so it stays the same
        // at every card size.
        cv.rrect(m0, m0, m0 + cw, m0 + ch, 12.0 * self.scale(), t.card);

        // Header: pulse glyph, drag grip, close button.
        cv.pulse(m0 + (PAD_X + 8.0) * s, m0 + 20.0 * s, 15.0 * s, t.text);
        let gx = m0 + (CARD_W - PAD_X - 27.0) * s;
        for dx in [0.0f32, 6.0] {
            for dy in [0.0f32, 6.0, 12.0] {
                cv.circle(gx + dx * s, m0 + (14.0 + dy) * s, 1.3 * s, t.track);
            }
        }
        let (ccx, ccy) = self.close_geo();
        if self.close_hover {
            cv.circle(m0 + ccx * s, m0 + ccy * s, 8.5 * s, t.track);
        }
        cv.line(m0 + (ccx - 3.6) * s, m0 + (ccy - 3.6) * s, m0 + (ccx + 3.6) * s, m0 + (ccy + 3.6) * s, 1.1 * s, t.sub);
        cv.line(m0 + (ccx - 3.6) * s, m0 + (ccy + 3.6) * s, m0 + (ccx + 3.6) * s, m0 + (ccy - 3.6) * s, 1.1 * s, t.sub);

        let bx0 = m0 + PAD_X * s;
        let bx1 = m0 + (CARD_W - PAD_X) * s;
        if let Some((sy, _)) = &m.sep {
            cv.rrect(bx0, m0 + (sy + 8.0) * s, bx1, m0 + (sy + 9.0) * s, 0.5 * s, t.track);
        }
        for r in &m.rows {
            let Some(p) = r.pct else { continue };
            let ry = m0 + r.y * s;
            let by = ry + 19.0 * s;
            cv.rrect(bx0, by, bx1, by + BAR_H * s, 2.0 * s, t.track);
            let fx = bx0 + (bx1 - bx0) * (p / 100.0).clamp(0.0, 1.0);
            // VRAM sits high on an AI box by design, so it only warns near
            // the point where the model stops fitting.
            let (warn, crit) = if r.label == "VRAM" { (95.0, 99.0) } else { (70.0, 90.0) };
            if fx > bx0 + 3.0 * s {
                cv.rrect(bx0, by, fx, by + BAR_H * s, 2.0 * s, bar_color(p, t.accent, warn, crit));
            }
        }

        // Resize grips in the two bottom corners: a small L in the corner
        // that brightens under the cursor.
        let (gx0, gx1) = (m0 + 4.0 * s, m0 + (CARD_W - 4.0) * s);
        let (gy0, gy1) = (m0 + (m.h - 11.0) * s, m0 + (m.h - 4.0) * s);
        for (left, on) in [(true, self.corner_hover == 1), (false, self.corner_hover == 2)] {
            let c = if on { t.sub } else { t.track };
            let (ax, ay, bx, by) = if left {
                (gx0, gy1, gx0, gy0)
            } else {
                (gx1, gy1, gx1, gy0)
            };
            cv.line(ax, ay, ax, by, 0.6 * s, c);
            cv.line(ax, ay, bx + if left { 5.0 * s } else { -5.0 * s }, ay, 0.6 * s, c);
        }
    }

    fn draw_overlay_text(&self, dc: HDC, small: HFONT, value: HFONT, title: HFONT) {
        let t = &self.theme;
        let s = self.oscale();
        let m0 = SHADOW * s;
        let m = self.overlay_model();
        unsafe {
            SetBkMode(dc, TRANSPARENT);
            let mut text: Vec<u16> = "System Monitor".encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + (PAD_X + 24.0) * s) as i32,
                top: (m0 + 8.0 * s) as i32,
                right: (m0 + (CARD_W - PAD_X - 20.0) * s) as i32,
                bottom: (m0 + 32.0 * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(title.0));
            SetTextColor(dc, colorref(t.text));
            DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

            for r in &m.rows {
                let ry = m0 + r.y * s;
                let mut name: Vec<u16> = r.label.encode_utf16().collect();
                let mut rc = RECT {
                    left: (m0 + PAD_X * s) as i32,
                    top: ry as i32,
                    right: (m0 + (CARD_W - PAD_X - 105.0) * s) as i32,
                    bottom: (ry + 16.0 * s) as i32,
                };
                SelectObject(dc, HGDIOBJ(small.0));
                SetTextColor(dc, colorref(t.text));
                DrawTextW(dc, &mut name, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);

                let mut val: Vec<u16> = r.value.encode_utf16().collect();
                let mut rc = RECT {
                    left: (m0 + (CARD_W - PAD_X - 120.0) * s) as i32,
                    top: ry as i32,
                    right: (m0 + (CARD_W - PAD_X) * s) as i32,
                    bottom: (ry + 16.0 * s) as i32,
                };
                SelectObject(dc, HGDIOBJ(value.0));
                SetTextColor(dc, colorref(t.sub));
                DrawTextW(dc, &mut val, &mut rc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }

            if let Some((sy, name)) = &m.sep {
                let mut text: Vec<u16> = name.encode_utf16().collect();
                let mut rc = RECT {
                    left: (m0 + PAD_X * s) as i32,
                    top: (m0 + (sy + 11.0) * s) as i32,
                    right: (m0 + (CARD_W - PAD_X) * s) as i32,
                    bottom: (m0 + (sy + 25.0) * s) as i32,
                };
                SelectObject(dc, HGDIOBJ(small.0));
                SetTextColor(dc, colorref(t.sub));
                DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            }

            // Info tooltip for the row under the cursor.
            if let Some(tip_label) = self.hover_label.as_deref() {
                if let Some(tip) = self.row_tip(tip_label) {
                    if let Some(r) = m.rows.iter().find(|r| r.label == tip_label) {
                        let pad = 8.0 * s;
                        let bx0 = m0 + (PAD_X + 2.0) * s;
                        let bx1 = m0 + (CARD_W - PAD_X - 24.0) * s;
                        let mut text: Vec<u16> = tip.encode_utf16().collect();
                        let mut rc = RECT {
                            left: bx0 as i32,
                            top: (m0 + (r.y + 24.0) * s) as i32,
                            right: bx1 as i32,
                            bottom: 0,
                        };
                        // Measure the wrapped text first.
                        let _ = DrawTextW(dc, &mut text, &mut rc, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
                        let bh = (rc.bottom - rc.top) as f32;
                        let mut btop = (m0 + (r.y + 24.0) * s) as i32;
                        let card_bottom = m0 + m.h * s;
                        if (btop as f32) + bh + 2.0 * pad > card_bottom {
                            // No room below: flip above the row.
                            btop = (m0 + r.y * s - bh - 2.0 * pad) as i32;
                        }
                        let rgn = CreateRoundRectRgn(
                            (bx0 - pad) as i32, btop - (pad as i32),
                            bx1 as i32 + (pad as i32), btop + bh as i32 + (pad as i32),
                            (10.0 * s) as i32, (10.0 * s) as i32,
                        );
                        let brush = CreateSolidBrush(colorref(0x17191E));
                        let _ = FillRgn(dc, rgn, brush);
                        let _ = DeleteObject(HGDIOBJ(brush.0));
                        let _ = DeleteObject(HGDIOBJ(rgn.0));
                        let mut rc = RECT {
                            left: bx0 as i32,
                            top: btop,
                            right: bx1 as i32,
                            bottom: btop + bh as i32,
                        };
                        SelectObject(dc, HGDIOBJ(small.0));
                        SetTextColor(dc, colorref(t.text));
                        let _ = DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_TOP | DT_WORDBREAK | DT_NOPREFIX);
                    }
                }
            }
        }
    }

    // ---- settings window -----------------------------------------------------

    fn settings_geo(&self) -> SGeo {
        let r = SET_W - 20.0; // right edge of every control
        SGeo {
            close: (SET_W - 28.0, 20.0),
            // Section headers: floating window, GPU, CPU & memory, general.
            sec: [(20.0, 46.0), (20.0, 220.0), (20.0, 308.0), (20.0, 400.0)],
            t_show: (r - 34.0, 61.0, r, 79.0),
            layer: (r - 190.0, 96.0, r, 120.0),
            slider: (r - 190.0, 134.0, r - 52.0, 158.0),
            key: (r - 190.0, 172.0, r, 196.0),
            t_detailed: (r - 34.0, 235.0, r, 253.0),
            checks: [
                (20.0, 276.0, 92.0, 298.0),
                (102.0, 276.0, 182.0, 298.0),
                (192.0, 276.0, 274.0, 298.0),
                (284.0, 276.0, 396.0, 298.0),
                (20.0, 324.0, 88.0, 346.0),
                (100.0, 324.0, 168.0, 346.0),
                (180.0, 324.0, 260.0, 346.0),
            ],
            segs: (r - 190.0, 352.0, r, 376.0),
            dropdown: (r - 150.0, 412.0, r, 436.0),
            t_auto: (r - 34.0, 453.0, r, 471.0),
        }
    }

    /// Sets the card opacity from a horizontal position on the slider.
    fn set_opacity_from(&mut self, x: f32, r: (f32, f32, f32, f32)) {
        let f = ((x - r.0) / (r.2 - r.0)).clamp(0.0, 1.0);
        let v = (OPACITY_MIN as f32 + f * (100 - OPACITY_MIN) as f32).round() as u32;
        if v != self.opacity {
            self.opacity = v;
            set_dword(w!("Opacity"), v);
            self.apply_opacity();
            self.render_settings();
        }
    }

    fn open_settings(&mut self) {
        unsafe {
            if self.settings != HWND::default() {
                self.render_settings();
                // Activate first so the window's own title bar buttons are visible.
                let _ = SetForegroundWindow(self.settings);
                let _ = ShowWindow(self.settings, SW_SHOW);
                return;
            }
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                SETTINGS_CLASS,
                w!("System Monitor Tray Settings"),
                WS_POPUP,
                0, 0, 0, 0,
                None, None,
                hinst,
                None,
            ) else {
                return;
            };
            self.settings = hwnd;
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const c_void, 4);
            let dark: i32 = if self.theme.dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const c_void, 4);
            let (w, h) = (self.px(SET_W + 2.0 * SHADOW), self.px(SET_H + 2.0 * SHADOW));
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let hm = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hm, &mut mi);
            let wa = mi.rcWork;
            let x = wa.left + (wa.right - wa.left - w) / 2;
            let y = wa.top + self.px(48.0);
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            self.render_settings();
            let _ = SetForegroundWindow(hwnd);
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
    }

    fn close_settings(&mut self) {
        if self.settings == HWND::default() {
            return;
        }
        unsafe {
            let _ = DestroyWindow(self.settings);
            // If no UI window is left on screen, give the memory back.
            if !self.show_overlay {
                let _ = EmptyWorkingSet(GetCurrentProcess());
            }
        }
    }

    fn settings_handle(&mut self, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        unsafe {
            match msg {
                WM_LBUTTONDOWN => {
                    let (x, y) = mouse_xy(l);
                    let s = self.scale();
                    let (dx, dy) = (x / s - SHADOW, y / s - SHADOW);
                    let g = self.settings_geo();
                    if (dx - g.close.0).hypot(dy - g.close.1) <= 9.5 {
                        self.close_settings();
                        return None;
                    }
                    if self.capturing {
                        // Recording a shortcut: a click anywhere but the row
                        // itself cancels it.
                        if !in_rect(dx, dy, g.key) {
                            self.capturing = false;
                            self.render_settings();
                        }
                        return None;
                    }
                    if in_rect(dx, dy, g.t_show) {
                        self.show_overlay = !self.show_overlay;
                        set_dword(w!("ShowOverlay"), self.show_overlay as u32);
                        if self.show_overlay {
                            self.show_overlay_now();
                        } else {
                            self.hide_overlay_now();
                        }
                        self.render_settings();
                        return None;
                    }
                    if in_rect(dx, dy, g.layer) {
                        self.layer_menu();
                        return None;
                    }
                    if in_rect(dx, dy, g.slider) {
                        self.s_slider_drag = true;
                        let _ = SetCapture(self.settings);
                        self.set_opacity_from(dx, g.slider);
                        return None;
                    }
                    if in_rect(dx, dy, g.key) {
                        // Arm the row: the next key press becomes the shortcut.
                        self.capturing = true;
                        let _ = SetForegroundWindow(self.settings);
                        let _ = SetFocus(self.settings);
                        self.render_settings();
                        return None;
                    }
                    if in_rect(dx, dy, g.dropdown) {
                        self.freq_menu();
                        return None;
                    }
                    if in_rect(dx, dy, g.t_detailed) {
                        self.detailed = !self.detailed;
                        set_dword(w!("Detailed"), self.detailed as u32);
                        self.sync_gpu_want();
                        if self.show_overlay {
                            self.refresh_now();
                        }
                        self.render_settings();
                        return None;
                    }
                    if in_rect(dx, dy, g.t_auto) {
                        set_autostart(!self.autostart_on);
                        self.autostart_on = autostart_enabled();
                        self.render_settings();
                        return None;
                    }
                    if in_rect(dx, dy, g.segs) {
                        let mid = (g.segs.0 + g.segs.2) / 2.0;
                        let pagefile = dx < mid;
                        if pagefile != self.swap_pagefile {
                            self.swap_pagefile = pagefile;
                            set_dword(w!("SwapMode"), pagefile as u32);
                            self.shared.swap_pagefile.store(pagefile, Ordering::Relaxed);
                            if self.show_overlay {
                                self.refresh_now();
                            }
                            self.render_settings();
                        }
                        return None;
                    }
                    // Metric checkboxes. The four GPU ones only do something
                    // while the detailed view is on, so they are inert then.
                    let checked = [
                        self.cb_vram, self.cb_gpu, self.cb_temp, self.cb_power,
                        self.cb_cpu, self.cb_ram, self.cb_swap,
                    ];
                    for (i, r) in g.checks.iter().enumerate() {
                        if in_rect(dx, dy, *r) {
                            if (i < 4 && !self.detailed) || ((i == 2 || i == 3) && !self.nvidia()) {
                                return None;
                            }
                            let nv = !checked[i];
                            match i {
                                0 => { self.cb_vram = nv; set_dword(w!("CbVram"), nv as u32); }
                                1 => { self.cb_gpu = nv; set_dword(w!("CbGpu"), nv as u32); }
                                2 => { self.cb_temp = nv; set_dword(w!("CbTemp"), nv as u32); }
                                3 => { self.cb_power = nv; set_dword(w!("CbPower"), nv as u32); }
                                4 => { self.cb_cpu = nv; set_dword(w!("CbCpu"), nv as u32); }
                                5 => { self.cb_ram = nv; set_dword(w!("CbRam"), nv as u32); }
                                _ => { self.cb_swap = nv; set_dword(w!("CbSwap"), nv as u32); }
                            }
                            if self.show_overlay {
                                self.refresh_now();
                            }
                            self.render_settings();
                            return None;
                        }
                    }
                    if dy <= HEADER_H {
                        // Drag the window by its header.
                        let mut pt = POINT::default();
                        let mut wr = RECT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = GetWindowRect(self.settings, &mut wr);
                        self.dragging = true;
                        self.drag_off = (pt.x - wr.left, pt.y - wr.top);
                        let _ = SetCapture(self.settings);
                    }
                }
                WM_MOUSEMOVE => {
                    if self.dragging {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = SetWindowPos(
                            self.settings, HWND_TOPMOST,
                            pt.x - self.drag_off.0, pt.y - self.drag_off.1,
                            0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                        return Some(LRESULT(0));
                    }
                    let (x, y) = mouse_xy(l);
                    let s = self.scale();
                    let (dx, dy) = (x / s - SHADOW, y / s - SHADOW);
                    let g = self.settings_geo();
                    if self.s_slider_drag {
                        self.set_opacity_from(dx, g.slider);
                        return Some(LRESULT(0));
                    }
                    let mut dirty = false;
                    let c = (dx - g.close.0).hypot(dy - g.close.1) <= 9.5;
                    if c != self.s_close_hover { self.s_close_hover = c; dirty = true; }
                    let t1 = in_rect(dx, dy, g.t_show);
                    if t1 != self.s_toggle_hover[0] { self.s_toggle_hover[0] = t1; dirty = true; }
                    let t2 = in_rect(dx, dy, g.t_detailed);
                    if t2 != self.s_toggle_hover[1] { self.s_toggle_hover[1] = t2; dirty = true; }
                    let t3 = in_rect(dx, dy, g.t_auto);
                    if t3 != self.s_toggle_hover[2] { self.s_toggle_hover[2] = t3; dirty = true; }
                    let lay = in_rect(dx, dy, g.layer);
                    if lay != self.s_layer_hover { self.s_layer_hover = lay; dirty = true; }
                    let sl = in_rect(dx, dy, g.slider);
                    if sl != self.s_slider_hover { self.s_slider_hover = sl; dirty = true; }
                    let ky = in_rect(dx, dy, g.key);
                    if ky != self.s_key_hover { self.s_key_hover = ky; dirty = true; }
                    let mid = (g.segs.0 + g.segs.2) / 2.0;
                    let h0 = in_rect(dx, dy, (g.segs.0, g.segs.1, mid, g.segs.3));
                    let h1 = in_rect(dx, dy, (mid, g.segs.1, g.segs.2, g.segs.3));
                    if h0 != self.s_seg_hover[0] { self.s_seg_hover[0] = h0; dirty = true; }
                    if h1 != self.s_seg_hover[1] { self.s_seg_hover[1] = h1; dirty = true; }
                    let d = in_rect(dx, dy, g.dropdown);
                    if d != self.s_drop_hover { self.s_drop_hover = d; dirty = true; }
                    for (i, r) in g.checks.iter().enumerate() {
                        let h = in_rect(dx, dy, *r);
                        if h != self.s_check_hover[i] { self.s_check_hover[i] = h; dirty = true; }
                    }
                    if dirty {
                        self.render_settings();
                    }
                    if !self.s_tracking {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.settings,
                            dwHoverTime: 0,
                        };
                        self.s_tracking = TrackMouseEvent(&mut t).is_ok();
                    }
                }
                WM_KEYDOWN | WM_SYSKEYDOWN if self.capturing => {
                    self.capture_key(w.0 as u32);
                    return Some(LRESULT(0));
                }
                WM_KEYUP | WM_SYSKEYUP | WM_SYSCHAR | WM_CHAR if self.capturing => {
                    return Some(LRESULT(0));
                }
                WM_LBUTTONUP => {
                    let _ = ReleaseCapture();
                    self.dragging = false;
                    self.s_slider_drag = false;
                }
                WM_CAPTURECHANGED => {
                    self.dragging = false;
                    self.s_slider_drag = false;
                }
                WM_MOUSELEAVE => {
                    self.s_tracking = false;
                    if self.s_close_hover || self.s_toggle_hover.iter().any(|&h| h)
                        || self.s_drop_hover || self.s_layer_hover || self.s_key_hover
                        || self.s_slider_hover || self.s_slider_drag
                        || self.s_seg_hover != [false; 2]
                        || self.s_check_hover != [false; SETTINGS_CHECKS]
                    {
                        self.s_close_hover = false;
                        self.s_toggle_hover = [false; SETTINGS_TOGGLES];
                        self.s_drop_hover = false;
                        self.s_layer_hover = false;
                        self.s_key_hover = false;
                        self.s_slider_hover = false;
                        self.s_seg_hover = [false; 2];
                        self.s_check_hover = [false; SETTINGS_CHECKS];
                        self.render_settings();
                    }
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(self.settings, &mut ps);
                    let mut rc = RECT::default();
                    let _ = GetClientRect(self.settings, &mut rc);
                    if rc.right > 0 && rc.bottom > 0 {
                        if let Some(mut f) = Frame::new(self.settings) {
                            {
                                let mut cv = f.canvas();
                                self.draw_settings(&mut cv);
                            }
                            let (small, value, title) = self.fonts();
                            self.draw_settings_text(f.mdc, small, value, title);
                            let _ = BitBlt(hdc, 0, 0, f.w, f.h, f.mdc, 0, 0, SRCCOPY);
                            f.dispose();
                        }
                    }
                    let _ = EndPaint(self.settings, &ps);
                }
                WM_ERASEBKGND => return Some(LRESULT(1)),
                WM_DPICHANGED => {
                    self.dpi = loword(w.0);
                    let (w2, h2) = (self.px(SET_W + 2.0 * SHADOW), self.px(SET_H + 2.0 * SHADOW));
                    let mut wr = RECT::default();
                    let _ = GetWindowRect(self.settings, &mut wr);
                    let _ = SetWindowPos(self.settings, HWND_TOPMOST, wr.left, wr.top, w2, h2, SWP_NOACTIVATE);
                    self.render_settings();
                }
                WM_DESTROY => {
                    self.settings = HWND::default();
                    self.capturing = false;
                    self.s_tracking = false;
                    self.s_slider_drag = false;
                }
                _ => return None,
            }
        }
        Some(LRESULT(0))
    }

    fn freq_menu(&mut self) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let labels: [PCWSTR; 4] = [w!("Every 1 s"), w!("Every 2 s"), w!("Every 5 s"), w!("Every 10 s")];
            let checked = REFRESH_OPTIONS.iter().position(|v| *v == self.refresh_ms);
            for (i, lab) in labels.iter().enumerate() {
                let _ = AppendMenuW(
                    m,
                    MF_STRING | if checked == Some(i) { MF_CHECKED } else { MF_UNCHECKED },
                    ID_FREQ_BASE + i,
                    *lab,
                );
            }
            menu_dark_mode(self.theme.dark);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.settings);
            let cmd = TrackPopupMenu(
                m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x, pt.y, 0, self.settings, None,
            );
            let _ = PostMessageW(self.settings, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(m);
            let id = cmd.0 as usize;
            if id >= ID_FREQ_BASE && id - ID_FREQ_BASE < REFRESH_OPTIONS.len() {
                self.refresh_ms = REFRESH_OPTIONS[id - ID_FREQ_BASE];
                set_dword(w!("RefreshMs"), self.refresh_ms);
                self.shared.refresh_ms.store(self.refresh_ms, Ordering::Relaxed);
                self.shared.wake.store(true, Ordering::Relaxed);
                self.render_settings();
            }
        }
    }

    /// Layer priority: behind everything, above windowed apps, or above
    /// full-screen apps too.
    fn layer_menu(&mut self) {
        unsafe {
            let Ok(m) = CreatePopupMenu() else { return };
            let labels: [PCWSTR; 3] = [
                w!("Desktop background"),
                w!("Windowed apps"),
                w!("Also full-screen apps"),
            ];
            for (i, lab) in labels.iter().enumerate() {
                let on = self.layer_mode == i as u32;
                let _ = AppendMenuW(
                    m,
                    MF_STRING | if on { MF_CHECKED } else { MF_UNCHECKED },
                    ID_LAYER_BASE + i,
                    *lab,
                );
            }
            menu_dark_mode(self.theme.dark);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.settings);
            let cmd = TrackPopupMenu(
                m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x, pt.y, 0, self.settings, None,
            );
            let _ = PostMessageW(self.settings, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(m);
            let id = cmd.0 as usize;
            if id >= ID_LAYER_BASE && id - ID_LAYER_BASE < labels.len() {
                let mode = (id - ID_LAYER_BASE) as u32;
                if mode != self.layer_mode {
                    self.layer_mode = mode;
                    set_dword(w!("LayerOver"), mode);
                    // Force the new z-order even if the cached one matches.
                    self.zorder = HWND::default();
                    if self.show_overlay {
                        self.sync_zorder();
                    }
                    self.render_settings();
                }
            }
        }
    }

    /// One key press while the shortcut row is armed.
    fn capture_key(&mut self, vk: u32) {
        unsafe {
            if vk == VK_ESCAPE.0 as u32 {
                self.capturing = false;
                self.render_settings();
                return;
            }
            if is_modifier_vk(vk) {
                return; // wait for the real key
            }
            let down = |k: u16| GetKeyState(k as i32) < 0;
            let hk = shortcuts::pack(vk, down(VK_CONTROL.0), down(VK_MENU.0), down(VK_SHIFT.0));
            let mut h = self.hotkeys;
            h.toggle = hk;
            if let Err(e) = h.validate() {
                let _ = MessageBoxW(self.settings, &HSTRING::from(e), w!("System Monitor Tray"), MB_OK | MB_ICONWARNING);
                return; // stay armed so another combination can be tried
            }
            h.save();
            self.capturing = false;
            // The overlay re-reads the store, re-registers the shortcut and
            // repaints this window (see shortcuts::WM_SHORTCUTS).
            let _ = PostMessageW(self.overlay, shortcuts::WM_SHORTCUTS, WPARAM(1), LPARAM(0));
        }
    }

    fn render_settings(&mut self) {
        if self.settings == HWND::default() {
            return;
        }
        unsafe {
            let _ = InvalidateRect(self.settings, None, false);
        }
    }

    fn draw_settings(&self, cv: &mut Canvas) {
        let t = &self.theme;
        let s = self.scale();
        let m0 = SHADOW * s;
        let (cw, ch) = (SET_W * s, SET_H * s);
        cv.clear(t.card);
        cv.rrect(m0, m0, m0 + cw, m0 + ch, 12.0 * s, t.card);

        // Close button.
        let (ccx, ccy) = (SET_W - 28.0, 20.0);
        if self.s_close_hover {
            cv.circle(m0 + ccx * s, m0 + ccy * s, 8.5 * s, t.track);
        }
        cv.line(m0 + (ccx - 3.6) * s, m0 + (ccy - 3.6) * s, m0 + (ccx + 3.6) * s, m0 + (ccy + 3.6) * s, 1.1 * s, t.sub);
        cv.line(m0 + (ccx - 3.6) * s, m0 + (ccy + 3.6) * s, m0 + (ccx + 3.6) * s, m0 + (ccy - 3.6) * s, 1.1 * s, t.sub);

        let g = self.settings_geo();

        // FLOATING WINDOW
        self.draw_toggle(cv, g.t_show, self.show_overlay);
        self.draw_pill(cv, g.layer, self.s_layer_hover, true);
        self.draw_slider(cv, g.slider);
        self.draw_pill(cv, g.key, self.s_key_hover || self.capturing, false);

        // GPU
        self.draw_toggle(cv, g.t_detailed, self.detailed);
        self.draw_checks(cv, &g.checks);

        // CPU & MEMORY
        // Swap source segmented control.
        let (x0, y0, x1, y1) = scale_rect(g.segs, m0, s);
        let rad = (y1 - y0) / 2.0;
        let mid = (x0 + x1) / 2.0;
        cv.rrect(x0, y0, x1, y1, rad, t.track);
        let (hx0, hx1, hover) = if self.swap_pagefile {
            (x0, mid, self.s_seg_hover[1])
        } else {
            (mid, x1, self.s_seg_hover[0])
        };
        if hover {
            cv.rrect(hx0 + 1.5 * s, y0 + 1.5 * s, hx1 - 1.5 * s, y1 - 1.5 * s, rad - 1.5 * s,
                     mix(t.track, t.text, 0.10));
        }
        let (ax0, ax1) = if self.swap_pagefile { (x0, mid) } else { (mid, x1) };
        cv.rrect(ax0 + 1.5 * s, y0 + 1.5 * s, ax1 - 1.5 * s, y1 - 1.5 * s, rad - 1.5 * s, t.accent);

        // GENERAL
        self.draw_pill(cv, g.dropdown, self.s_drop_hover, true);
        self.draw_toggle(cv, g.t_auto, self.autostart_on);
    }

    /// The seven metric checkboxes; the four GPU ones are dimmed and inert
    /// while the detailed view is off.
    fn draw_checks(&self, cv: &mut Canvas, checks: &[(f32, f32, f32, f32); SETTINGS_CHECKS]) {
        let t = &self.theme;
        let s = self.scale();
        let m0 = SHADOW * s;
        let checked = [
            self.cb_vram, self.cb_gpu, self.cb_temp, self.cb_power,
            self.cb_cpu, self.cb_ram, self.cb_swap,
        ];
        for (i, r) in checks.iter().enumerate() {
            let bx = m0 + r.0 * s;
            let by = m0 + (r.1 + 2.0) * s;
            let bs = 15.0 * s;
            let nv_only = (i == 2 || i == 3) && !self.nvidia();
            let inert = (i < 4 && !self.detailed) || nv_only;
            let accent = if inert { mix(t.accent, t.card, 0.55) } else { t.accent };
            if checked[i] {
                cv.rrect(bx, by, bx + bs, by + bs, 4.0 * s, accent);
                cv.line(bx + 3.6 * s, by + 7.6 * s, bx + 6.4 * s, by + 10.4 * s, 1.2 * s, 0xFFFFFFFF);
                cv.line(bx + 6.4 * s, by + 10.4 * s, bx + 11.4 * s, by + 4.6 * s, 1.2 * s, 0xFFFFFFFF);
            } else {
                let edge = if self.s_check_hover[i] && !inert {
                    mix(t.track, t.text, 0.25)
                } else {
                    t.track
                };
                cv.rrect(bx, by, bx + bs, by + bs, 4.0 * s, edge);
                cv.rrect(bx + 1.2 * s, by + 1.2 * s, bx + bs - 1.2 * s, by + bs - 1.2 * s, 2.8 * s, t.card);
            }
        }
    }

    /// Transparency slider: track, accent fill and knob.
    fn draw_slider(&self, cv: &mut Canvas, r: (f32, f32, f32, f32)) {
        let t = &self.theme;
        let s = self.scale();
        let m0 = SHADOW * s;
        let (x0, y0, x1, y1) = scale_rect(r, m0, s);
        let cy = (y0 + y1) / 2.0;
        let pad = 7.0 * s;
        let (tx0, tx1) = (x0 + pad, x1 - pad);
        let th = 2.0 * s;
        let frac = ((self.opacity.clamp(OPACITY_MIN, 100) - OPACITY_MIN) as f32)
            / ((100 - OPACITY_MIN) as f32);
        let kx = tx0 + (tx1 - tx0) * frac;
        cv.rrect(tx0, cy - th, tx1, cy + th, th, t.track);
        if kx > tx0 + 1.0 {
            cv.rrect(tx0, cy - th, kx, cy + th, th, t.accent);
        }
        let kr = if self.s_slider_drag || self.s_slider_hover { 8.0 } else { 7.0 } * s;
        cv.circle(kx, cy, kr, t.accent);
        cv.circle(kx, cy, kr - 2.4 * s, t.card);
    }

    /// Outlined pill used by the dropdowns (with a chevron) and the
    /// key-capture row.
    fn draw_pill(&self, cv: &mut Canvas, r: (f32, f32, f32, f32), hot: bool, chevron: bool) {
        let t = &self.theme;
        let s = self.scale();
        let m0 = SHADOW * s;
        let (x0, y0, x1, y1) = scale_rect(r, m0, s);
        let rad = (y1 - y0) / 2.0;
        let edge = if hot { mix(t.track, t.text, 0.35) } else { t.track };
        cv.rrect(x0, y0, x1, y1, rad, edge);
        cv.rrect(x0 + 1.2 * s, y0 + 1.2 * s, x1 - 1.2 * s, y1 - 1.2 * s, rad - 1.2 * s, t.card);
        if chevron {
            let chx = x1 - 14.0 * s;
            let chy = (y0 + y1) / 2.0;
            cv.line(chx - 3.0 * s, chy - 1.5 * s, chx, chy + 1.5 * s, 0.9 * s, t.sub);
            cv.line(chx, chy + 1.5 * s, chx + 3.0 * s, chy - 1.5 * s, 0.9 * s, t.sub);
        }
    }

    fn draw_toggle(&self, cv: &mut Canvas, r: (f32, f32, f32, f32), on: bool) {
        let t = &self.theme;
        let s = self.scale();
        let m0 = SHADOW * s;
        let (x0, y0, x1, y1) = scale_rect(r, m0, s);
        let rad = (y1 - y0) / 2.0;
        cv.rrect(x0, y0, x1, y1, rad, if on { t.accent } else { t.track });
        let kx = if on { x1 - rad } else { x0 + rad };
        cv.circle(kx, (y0 + y1) / 2.0, rad - 2.0 * s, 0xFFFFFFFF);
    }

    fn draw_settings_text(&self, dc: HDC, small: HFONT, value: HFONT, title: HFONT) {
        let t = &self.theme;
        let s = self.scale();
        let m0 = SHADOW * s;
        let g = self.settings_geo();
        unsafe {
            SetBkMode(dc, TRANSPARENT);

            let mut text: Vec<u16> = "System Monitor Tray Settings".encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + 20.0 * s) as i32,
                top: (m0 + 8.0 * s) as i32,
                right: (m0 + (g.close.0 - 14.0) * s) as i32,
                bottom: (m0 + 32.0 * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(title.0));
            SetTextColor(dc, colorref(t.text));
            DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

            // Section headers.
            for (i, name) in ["FLOATING WINDOW", "GPU", "CPU & MEMORY", "GENERAL"].iter().enumerate() {
                let mut text: Vec<u16> = (*name).encode_utf16().collect();
                let mut rc = RECT {
                    left: (m0 + g.sec[i].0 * s) as i32,
                    top: (m0 + g.sec[i].1 * s) as i32,
                    right: (m0 + (SET_W - 20.0) * s) as i32,
                    bottom: (m0 + (g.sec[i].1 + 14.0) * s) as i32,
                };
                SelectObject(dc, HGDIOBJ(small.0));
                SetTextColor(dc, colorref(t.sub));
                DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }

            // FLOATING WINDOW
            self.setting_text(dc, small, value, t, s, m0, 62.0,
                "Show floating window", "Keep CPU, RAM and GPU usage visible on screen.");
            self.setting_text(dc, small, value, t, s, m0, 100.0,
                "Layer over", "Desktop background, windowed apps, or also full-screen apps.");
            self.setting_text(dc, small, value, t, s, m0, 138.0,
                "Transparency", "How see-through the floating card is.");
            if self.capturing {
                self.setting_text(dc, small, value, t, s, m0, 176.0,
                    "Show/hide shortcut", "Press the keys to use now, or Esc to cancel.");
            } else {
                self.setting_text(dc, small, value, t, s, m0, 176.0,
                    "Show/hide shortcut", "Click to record a new key combination.");
            }

            // Transparency percentage, right of the slider.
            let mut text: Vec<u16> = format!("{}%", self.opacity).encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + (g.slider.2 + 6.0) * s) as i32,
                top: (m0 + g.slider.1 * s) as i32,
                right: (m0 + (SET_W - 20.0) * s) as i32,
                bottom: (m0 + g.slider.3 * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(small.0));
            SetTextColor(dc, colorref(t.sub));
            DrawTextW(dc, &mut text, &mut rc, DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

            let key_label = if self.capturing {
                "Press keys…".to_string()
            } else if self.hotkeys.toggle == 0 {
                "Click to record".to_string()
            } else {
                shortcuts::describe(self.hotkeys.toggle)
            };
            let mut text: Vec<u16> = key_label.encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + (g.key.0 + 10.0) * s) as i32,
                top: (m0 + g.key.1 * s) as i32,
                right: (m0 + (g.key.2 - 10.0) * s) as i32,
                bottom: (m0 + g.key.3 * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(value.0));
            SetTextColor(dc, colorref(if self.capturing {
                t.accent
            } else if self.hotkeys.toggle == 0 {
                t.sub
            } else {
                t.text
            }));
            DrawTextW(dc, &mut text, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);

            // Layer-priority dropdown value.
            let layer_label = match self.layer_mode {
                LAYER_DESKTOP => "Desktop background",
                LAYER_ALL => "Also full-screen apps",
                _ => "Windowed apps",
            };
            let mut text: Vec<u16> = layer_label.encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + (g.layer.0 + 12.0) * s) as i32,
                top: (m0 + g.layer.1 * s) as i32,
                right: (m0 + (g.layer.2 - 26.0) * s) as i32,
                bottom: (m0 + g.layer.3 * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(value.0));
            SetTextColor(dc, colorref(t.text));
            DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);

            // GPU
            self.setting_text(dc, small, value, t, s, m0, 236.0, "Detailed GPU view",
                if self.nvidia() {
                    "Show VRAM, GPU load, temperature and power."
                } else {
                    "Show VRAM and GPU load. Temperature and power: NVIDIA only."
                });

            let labels = ["VRAM", "GPU load", "GPU temp", "GPU power", "CPU", "RAM", "Swap"];
            let checked = [
                self.cb_vram, self.cb_gpu, self.cb_temp, self.cb_power,
                self.cb_cpu, self.cb_ram, self.cb_swap,
            ];
            for (i, r) in g.checks.iter().enumerate() {
                let mut text: Vec<u16> = labels[i].encode_utf16().collect();
                let mut rc = RECT {
                    left: (m0 + (r.0 + 21.0) * s) as i32,
                    top: (m0 + r.1 * s) as i32,
                    right: (m0 + r.2 * s) as i32,
                    bottom: (m0 + (r.1 + 20.0) * s) as i32,
                };
                SelectObject(dc, HGDIOBJ(small.0));
                let inert = (i < 4 && !self.detailed) || ((i == 2 || i == 3) && !self.nvidia());
                SetTextColor(dc, colorref(if inert {
                    mix(t.sub, t.card, 0.45)
                } else if checked[i] {
                    t.text
                } else {
                    t.sub
                }));
                DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            }

            // CPU & MEMORY
            self.setting_text(dc, small, value, t, s, m0, 356.0,
                "Swap source", "Unsloth reads the page file, Commit reads committed memory.");

            // Labels inside the segmented control.
            let half_w = (g.segs.2 - g.segs.0) / 2.0;
            for (i, name) in ["Unsloth", "Commit"].iter().enumerate() {
                let mut text: Vec<u16> = (*name).encode_utf16().collect();
                let mut rc = RECT {
                    left: (m0 + (g.segs.0 + half_w * i as f32) * s) as i32,
                    top: (m0 + g.segs.1 * s) as i32,
                    right: (m0 + (g.segs.0 + half_w * (i as f32 + 1.0)) * s) as i32,
                    bottom: (m0 + g.segs.3 * s) as i32,
                };
                SelectObject(dc, HGDIOBJ(small.0));
                let active = (i == 0) == self.swap_pagefile;
                SetTextColor(dc, colorref(if active {
                    0xFFFFFFFF
                } else if self.s_seg_hover[i] {
                    t.text
                } else {
                    t.sub
                }));
                DrawTextW(dc, &mut text, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }

            // GENERAL
            self.setting_text(dc, small, value, t, s, m0, 416.0,
                "Update frequency", "How often the monitor reads usage while it is open.");

            let mut text: Vec<u16> = format!("Every {} s", self.refresh_ms / 1000).encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + (g.dropdown.0 + 12.0) * s) as i32,
                top: (m0 + g.dropdown.1 * s) as i32,
                right: (m0 + (g.dropdown.2 - 26.0) * s) as i32,
                bottom: (m0 + g.dropdown.3 * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(value.0));
            SetTextColor(dc, colorref(t.text));
            DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);

            self.setting_text(dc, small, value, t, s, m0, 454.0,
                "Start with Windows", "Launch System Monitor Tray when you sign in.");
        }
    }

    fn setting_text(&self, dc: HDC, small: HFONT, value: HFONT, t: &Theme, s: f32, m0: f32,
                    y: f32, title: &str, sub: &str) {
        unsafe {
            let mut text: Vec<u16> = title.encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + 20.0 * s) as i32,
                top: (m0 + y * s) as i32,
                right: (m0 + (SET_W - 20.0) * s) as i32,
                bottom: (m0 + (y + 16.0) * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(value.0));
            SetTextColor(dc, colorref(t.text));
            DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);

            let mut text: Vec<u16> = sub.encode_utf16().collect();
            let mut rc = RECT {
                left: (m0 + 20.0 * s) as i32,
                top: (m0 + (y + 21.0) * s) as i32,
                right: (m0 + (SET_W - 20.0) * s) as i32,
                bottom: (m0 + (y + 35.0) * s) as i32,
            };
            SelectObject(dc, HGDIOBJ(small.0));
            SetTextColor(dc, colorref(t.sub));
            DrawTextW(dc, &mut text, &mut rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
    }
}

// ======================= helpers =======================

fn in_rect(x: f32, y: f32, r: (f32, f32, f32, f32)) -> bool {
    x >= r.0 - 4.0 && x <= r.2 + 4.0 && y >= r.1 - 4.0 && y <= r.3 + 4.0
}

/// `hwndInsertAfter` that puts the card directly above the desktop: the window
/// that precedes the shell's wallpaper window in the z-order. Windows places a
/// window *below* the handle it is given, so passing the wallpaper itself
/// would hide the card behind the desktop.
fn desktop_anchor(me: HWND) -> HWND {
    unsafe {
        let desk = match FindWindowW(w!("Progman"), None) {
            Ok(h) if !h.is_invalid() => h,
            _ => match FindWindowW(w!("WorkerW"), None) {
                Ok(h) if !h.is_invalid() => h,
                _ => return HWND_BOTTOM,
            },
        };
        let mut prev = GetWindow(desk, GW_HWNDPREV).unwrap_or_default();
        if prev == me {
            // Already the first window above the desktop: hold the slot.
            prev = GetWindow(me, GW_HWNDPREV).unwrap_or_default();
        }
        if prev.is_invalid() { HWND_TOP } else { prev }
    }
}

/// Modifier keys alone never complete a shortcut.
fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// Linear blend between two 0xRRGGBB colors, f = 0 gives a, f = 1 gives b.
fn mix(a: u32, b: u32, f: f32) -> u32 {
    let ch = |x: u32| ((x >> 16) & 0xFF) as f32;
    let cg = |x: u32| ((x >> 8) & 0xFF) as f32;
    let cb = |x: u32| (x & 0xFF) as f32;
    let c = |v: f32| (v.round() as u32) & 0xFF;
    let r = c(ch(a) + (ch(b) - ch(a)) * f);
    let g = c(cg(a) + (cg(b) - cg(a)) * f);
    let bl = c(cb(a) + (cb(b) - cb(a)) * f);
    (r << 16) | (g << 8) | bl
}

fn scale_rect(r: (f32, f32, f32, f32), m0: f32, s: f32) -> (f32, f32, f32, f32) {
    (m0 + r.0 * s, m0 + r.1 * s, m0 + r.2 * s, m0 + r.3 * s)
}

fn ui_font(px: i32, weight: i32, face: PCWSTR) -> HFONT {
    unsafe {
        CreateFontW(
            -px, 0, 0, 0, weight, 0, 0, 0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            0,
            face,
        )
    }
}

fn pick_font_face() -> PCWSTR {
    let want = w!("Segoe UI Variable Text");
    unsafe {
        let font = ui_font(12, 400, want);
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut buf = [0u16; 64];
        let n = (GetTextFaceW(dc, Some(&mut buf)) as usize).min(buf.len());
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(HGDIOBJ(font.0));
        if String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0') == "Segoe UI Variable Text" {
            want
        } else {
            w!("Segoe UI")
        }
    }
}

/// Short explanation shown in the floating window when the cursor hovers a row.
fn row_tip(label: &str) -> Option<&'static str> {
    Some(match label {
        "CPU" => "Processor load across all cores.",
        "RAM" => "System memory in use, out of total.",
        "Shared" => "System memory the GPU had to borrow because VRAM ran out.",
        "Swap" => "Memory moved to disk because RAM ran out. High usage makes models slower.",
        "VRAM" => "GPU memory in use, out of total.",
        "GPU load" => "How busy the GPU is.",
        "Temperature" => "GPU temperature. A card that gets too hot will slow down.",
        "Power" => "Power the GPU draws, compared to its limit.",
        _ => return None,
    })
}

fn colorref(rgb: u32) -> COLORREF {
    COLORREF((rgb & 0xFF) << 16 | (rgb & 0xFF00) | (rgb >> 16) & 0xFF)
}

fn make_icon(size: i32, rgb: u32) -> HICON {
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        let px = gfx::pulse_icon(size, rgb);
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}

fn menu_dark_mode(dark: bool) {
    unsafe {
        let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        // Ordinal 135 = SetPreferredAppMode: dark menus on dark Windows.
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let set_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set_mode(if dark { 1 } else { 0 }); // AllowDark / AllowLight
        }
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

unsafe fn param_string(l: LPARAM) -> Option<String> {
    if l.0 == 0 {
        return None;
    }
    let p = l.0 as *const u16;
    let mut len = 0usize;
    while len < 512 {
        if *p.add(len) == 0 {
            break;
        }
        len += 1;
    }
    String::from_utf16(std::slice::from_raw_parts(p, len)).ok()
}

fn reg_dword(sub: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut v = 0u32;
    let mut n = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER, sub, name,
            RRF_RT_REG_DWORD, None,
            Some(&mut v as *mut _ as *mut c_void),
            Some(&mut n),
        )
        .ok()
        .ok()?;
    }
    Some(v)
}

fn set_dword(name: PCWSTR, v: u32) {
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER, SETTINGS_KEY, name, REG_DWORD.0,
            Some(std::ptr::addr_of!(v) as *const c_void),
            size_of::<u32>() as u32,
        );
    }
}

fn autostart_enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

fn set_autostart(on: bool) {
    unsafe {
        if !on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
            return;
        }
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(None, &mut buf) as usize;
        let cmd = format!("\"{}\"", String::from_utf16_lossy(&buf[..n]));
        let wide: Vec<u16> = cmd.encode_utf16().chain(Some(0)).collect();
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0,
            Some(wide.as_ptr() as *const c_void),
            (wide.len() * 2) as u32,
        );
    }
}
