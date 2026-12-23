<p align="center">
  <img src="assets/marketing/hero-dark.png" alt="System Monitor Tray">
</p>

<h1 align="center">System Monitor Tray</h1>

<p align="center">
  A <b>tiny</b> floating system monitor for Windows, built for <b>local AI machines</b> —
  CPU, RAM, swap, VRAM, GPU load, temperature and power in one small card that
  sits on top of everything and costs almost nothing to run and is fully offline!
</p>

<p align="center">
  <img src="assets/screenshot.png" width="260" alt="System Monitor Tray, dark theme">
  <img src="assets/screenshot-light.png" width="260" alt="System Monitor Tray, light theme">
</p>

---

## Tiny by design

| | |
|---|---|
| **412 KB** | one self-contained `.exe` — no installer, no runtime, no DLLs to ship, no admin rights |
| **~1.8 MB RAM** | while hidden (~4 MB with the card on screen); the working set is trimmed when idle |
| **~0 % CPU** | sampling runs on a worker thread and never touches the UI thread |
| **Rust** | single binary, one dependency (`windows`), no external tools needed to build |

Nothing is sampled from the GPU while the card is hidden, and nothing is written next to the
exe — settings live in `HKCU\Software\SystemMonitorTray`.

## Screenshots

| | |
|---|---|
| ![card, dark](assets/screenshot.png) | ![card, light](assets/screenshot-light.png) |
| Card — dark theme | Card — light theme |
| ![settings, dark](assets/settings.png) | ![settings, light](assets/settings-light.png) |
| Settings — dark theme | Settings — light theme |
| ![tray menu](assets/screenshot-menu.png) | ![features](assets/marketing/features.png) |
| Tray menu (right click) | Settings at a glance |

The app follows the Windows light/dark setting and paints its controls in the Windows accent
colour, so it always looks like part of the OS.

## Marketing images

Ready-made banners for posts and store listings live in [`assets/marketing/`](assets/marketing):
`hero-dark.png`, `hero-light.png`, `social-preview.png` (1280×640, for the GitHub
*Settings → Social preview*), `features.png` and `square.png` (1080×1080).

## Why

When you run local models (Ollama, llama.cpp, ComfyUI, vLLM, PyTorch training) the numbers that
matter are **VRAM used / total**, **RAM + commit**, and whether the GPU is **throttling**.
Task Manager buries them three clicks deep. System Monitor Tray keeps them one glance away.

Gaming is the second use case: the card can sit above windowed apps and steps aside by itself
when a game takes the display in exclusive full screen.

## Every feature

### The card

- **CPU** — system-wide processor load in percent, across all cores.
- **RAM** — memory in use out of total.
- **Swap** — either committed memory (default) or the Windows page-file metric, switchable in
  settings.
- **GPU name** — the card header of the GPU block; shows `2 × <name>` when several NVIDIA GPUs
  are present.
- **VRAM** — dedicated video memory in use / total, with a usage bar. On multi-GPU machines the
  values are summed across all cards. The bar only warns near the limit (amber at 95 %, red at
  99 %), because a card at 92 % with a model loaded is healthy.
- **Shared** — appears **only when the workload spills out of VRAM** into system memory
  (> 256 MB), which is the point where inference gets several times slower.
- **GPU load** — the busiest engine of the GPU (the same view Task Manager gives).
- **Temperature** — the hottest GPU die (NVIDIA only).
- **Power** — total board power draw (NVIDIA only).
- **Peak VRAM** — hover the VRAM row: the tooltip shows the highest VRAM usage since the app
  started, so you know whether a bigger model will fit next time.
- **Row tooltips** — hover any row for a one-line explanation of what it means.
- **Usage bars** — accent colour while healthy, amber and red as a metric gets critical.
- **Tray tooltip** — `CPU 8% · RAM 12.5/39.2 GiB · VRAM 0.23/8.00 GiB`.

### The window

- **Drag the header** to move the card; the position is remembered across restarts.
- **Drag either bottom corner** to resize the card (70 %–200 %); the size is remembered and the
  corner radius stays constant.
- **Close button (✕)** hides the card and leaves the app running in the tray.
- **Transparency slider** (30–100 %): only the card background and header fade — the numbers and
  bars always stay fully opaque.
- **Layer priority** — three modes:
  - *Desktop background*: sits above the wallpaper, under every app;
  - *Windowed apps* (default): always above normal windows, and steps aside automatically when a
    game owns the display in exclusive full screen;
  - *Also full-screen apps*: stays on top of everything.
- **Global hotkey** — show/hide the card from anywhere; click the row in settings and press the
  combination you want (Esc cancels).
- **Multi-monitor and per-monitor DPI aware** — the card scales correctly on every display.

### The tray icon

- **Left click** toggles the card.
- **Right click** opens the menu: *Settings…* and *Exit*.
- The icon is the app logo (the pulse glyph), drawn from the same vector shape.

### Settings

- **Show floating window** — same as the hotkey/tray click.
- **Layer over** — the three priority modes above.
- **Transparency** — opacity of the background and header.
- **Show/hide shortcut** — click to record a key combination; it is validated (needs Ctrl or Alt)
  and rejected combinations roll back to the previous one.
- **Detailed GPU view** — master switch for the whole GPU block.
- **VRAM · GPU load · GPU temp · GPU power** — pick which GPU rows to show. Temperature and
  power are greyed out as *NVIDIA only* on AMD/Intel GPUs.
- **CPU · RAM · Swap** — pick which system rows to show.
- **Swap source** — *Unsloth* (page-file usage) or *Commit*.
- **Update frequency** — 1, 2, 5 or 10 seconds (default 1 s).
- **Start with Windows** — adds/removes the `HKCU\…\Run` entry.

### Under the hood

- **GPU backend is picked automatically**: NVIDIA → NVML (VRAM, load, temperature, power); AMD or
  Intel → DXGI + the WDDM performance counters (VRAM, load). `nvml.dll` is only loaded when an
  NVIDIA adapter is actually present, and DXGI only when it is needed.
- **Discrete GPU first**: a laptop's integrated GPU is only shown when there is no discrete GPU
  in the machine.
- **Sampling on a worker thread** — a slow driver call can never stall a drag or a repaint.
- **Zero GPU polling while hidden** — the GPU rows are only sampled while the card is visible and
  the detailed view is on.
- **Single instance** — starting the exe again toggles the running one (or opens its settings).
- **Light footprint** — the working set is trimmed when idle, so a backgrounded tray app holds
  only its live sampling state.

## Requirements

- Windows 10 1703+ or Windows 11 (x64)
- Nothing else. `nvml.dll` comes from the NVIDIA driver; everything else ships with Windows.

## Download and run

Grab **`System-Monitor-Tray.exe`** from the [latest release](../../releases/latest) and run it —
it starts in the tray.

The exe is unsigned, so SmartScreen may show *"Unknown publisher"* the first time: click
**More info → Run anyway**.

## Build

```powershell
.\build.ps1
```

Rust (stable). The script builds the release binary and copies it to
`dist\System Monitor Tray.exe` — Rust crate names cannot contain spaces, so cargo itself produces
`target\release\SystemMonitorTray.exe` and the rename happens there. Pass `-Toolchain ""` to build
with your default toolchain instead of the GNU one.

The only dependency is the `windows` crate. The application manifest and the icon are assembled
by `build.rs` and linked in as a resource object — no `rc.exe` or `windres` needed.

## Licence

MIT © 2026 [R95G](https://github.com/R95G)
