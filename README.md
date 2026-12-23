<p align="center">
  <img src="assets/marketing/hero-dark.png" width="900" alt="System Monitor Tray">
</p>

<h1 align="center">System Monitor Tray</h1>

<p align="center">
  A <b>tiny</b> floating system monitor for Windows, built for <b>local AI machines</b> —
  CPU, RAM, swap, VRAM, GPU load, temperature and power in one small card that
  sits on top of everything and costs almost nothing to run and is fully offline!
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-0078D4?style=flat-square&logo=windows11&logoColor=white" alt="Windows 10 / 11 x64">
  <img src="https://img.shields.io/badge/exe-412%20KB-4CC2FF?style=flat-square" alt="412 KB">
  <img src="https://img.shields.io/badge/RAM-~1.8%20MB-4CC2FF?style=flat-square" alt="~1.8 MB RAM">
  <img src="https://img.shields.io/badge/CPU-~0%25-4CC2FF?style=flat-square" alt="~0 % CPU">
  <img src="https://img.shields.io/badge/Rust-stable-DEA584?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/github/license/R95G/System-Monitor-Tray?style=flat-square&color=4CC2FF" alt="MIT licence">
</p>

<p align="center">
  <a href="../../releases/latest"><img src="https://img.shields.io/badge/download-latest%20release-2EA043?style=flat-square&logo=github&logoColor=white" alt="Download the latest release"></a>
</p>

---

## Tiny by design

<p align="center">
  <img src="assets/marketing/stats.png" width="900" alt="412 KB exe, ~1.8 MB RAM, ~0 % CPU">
</p>

| | |
|:--|:--|
| **412 KB** | one self-contained `.exe` — no installer, no runtime, no DLLs to ship, no admin rights |
| **~1.8 MB RAM** | while hidden (~4 MB with the card on screen); the working set is trimmed when idle |
| **~0 % CPU** | sampling runs on a worker thread and never touches the UI thread |
| **Rust** | single binary, one dependency (`windows`), no external tools needed to build |

Nothing is sampled from the GPU while the card is hidden, and nothing is written next to the
exe — settings live in `HKCU\Software\SystemMonitorTray`.

## Screenshots

<p align="center">
  <img src="assets/screenshot.png" width="250" alt="Card, dark theme">
  <img src="assets/screenshot-light.png" width="250" alt="Card, light theme">
  <img src="assets/tray-menu.png" width="250" alt="Tray menu">
</p>
<p align="center"><sub><b>Card — dark</b> &nbsp;·&nbsp; <b>Card — light</b> &nbsp;·&nbsp; <b>Tray menu</b></sub></p>

<p align="center">
  <img src="assets/settings.png" width="250" alt="Settings, dark theme">
  <img src="assets/settings-light.png" width="250" alt="Settings, light theme">
</p>
<p align="center"><sub><b>Settings — dark</b> &nbsp;·&nbsp; <b>Settings — light</b></sub></p>

<p align="center">
  <img src="assets/marketing/themes.png" width="900" alt="Follows Windows light and dark themes">
</p>
<p align="center"><sub>The app follows the Windows light/dark setting and paints its controls in the Windows accent colour.</sub></p>

## What each row tells you

<p align="center">
  <img src="assets/marketing/anatomy.png" width="900" alt="What each row tells you">
</p>

## Why

When you run local models (Ollama, llama.cpp, ComfyUI, vLLM, PyTorch training) the numbers that
matter are **VRAM used / total**, **RAM + commit**, and whether the GPU is **throttling**.
Task Manager buries them three clicks deep. System Monitor Tray keeps them one glance away.

Gaming is the second use case: the card can sit above windowed apps and steps aside by itself
when a game takes the display in exclusive full screen.

## Every feature

### The card

| | |
|:--|:--|
| **CPU** | system-wide processor load in percent, across all cores |
| **RAM** | memory in use out of total |
| **Swap** | committed memory (default) or the Windows page-file metric — switchable in settings |
| **GPU name** | header of the GPU block; shows `2 × <name>` when several NVIDIA GPUs are present |
| **VRAM** | dedicated video memory used / total, with a bar. On multi-GPU machines the values are summed across all cards. The bar only warns near the limit (amber 95 %, red 99 %) — a card at 92 % with a model loaded is healthy |
| **Shared** | appears **only when the workload spills out of VRAM** into system memory (> 256 MB) — the point where inference gets several times slower |
| **GPU load** | the busiest engine of the GPU (the same view Task Manager gives) |
| **Temperature** | the hottest GPU die (NVIDIA only) |
| **Power** | total board power draw (NVIDIA only) |
| **Peak VRAM** | hover the VRAM row: the tooltip shows the highest VRAM usage since the app started, so you know whether a bigger model will fit next time |
| **Row tooltips** | hover any row for a one-line explanation of what it means |
| **Usage bars** | accent colour while healthy, amber and red as a metric gets critical |
| **Tray tooltip** | `CPU 8% · RAM 12.5/39.2 GiB · VRAM 0.23/8.00 GiB` |

### The window

| | |
|:--|:--|
| **Move** | drag the header; the position is remembered across restarts |
| **Resize** | drag either bottom corner (70 %–200 %); the size is remembered and the corner radius stays constant |
| **Close (✕)** | hides the card and leaves the app running in the tray |
| **Transparency** | 30–100 %: only the card background and header fade — numbers and bars always stay fully opaque |
| **Layer priority** | *Desktop background* (above the wallpaper, under every app) · *Windowed apps* (default — always above normal windows, steps aside for exclusive-full-screen games) · *Also full-screen apps* (on top of everything) |
| **Global hotkey** | show/hide the card from anywhere; click the row in settings and press the combination you want (Esc cancels) |
| **Displays** | multi-monitor and per-monitor DPI aware — the card scales correctly on every screen |

### The tray icon

- **Left click** toggles the card.
- **Right click** opens the menu: *Settings…* and *Exit*.
- The icon is the app logo — the pulse glyph, drawn from the same vector shape as the exe icon.

### Settings

| | |
|:--|:--|
| **Show floating window** | same as the hotkey / tray click |
| **Layer over** | the three priority modes above |
| **Transparency** | opacity of the background and header |
| **Show/hide shortcut** | click to record a key combination; it is validated (needs Ctrl or Alt) and a rejected combination rolls back to the previous one |
| **Detailed GPU view** | master switch for the whole GPU block |
| **VRAM · GPU load · GPU temp · GPU power** | pick which GPU rows to show — temperature and power are greyed out as *NVIDIA only* on AMD/Intel GPUs |
| **CPU · RAM · Swap** | pick which system rows to show |
| **Swap source** | *Unsloth* (page-file usage) or *Commit* |
| **Update frequency** | 1, 2, 5 or 10 seconds (default 1 s) |
| **Start with Windows** | adds / removes the `HKCU\…\Run` entry |

<p align="center">
  <img src="assets/marketing/features.png" width="900" alt="Settings at a glance">
</p>

### Under the hood

<p align="center">
  <img src="assets/marketing/backends.png" width="900" alt="GPU backends: NVML for NVIDIA, DXGI + WDDM counters for AMD and Intel">
</p>

- **GPU backend is picked automatically**: NVIDIA → NVML (VRAM, load, temperature, power);
  AMD or Intel → DXGI + the WDDM performance counters (VRAM, load). `nvml.dll` is only loaded when
  an NVIDIA adapter is actually present, and DXGI only when it is needed.
- **Discrete GPU first** — a laptop's integrated GPU is only shown when there is no discrete GPU
  in the machine.
- **Sampling on a worker thread** — a slow driver call can never stall a drag or a repaint.
- **Zero GPU polling while hidden** — the GPU rows are only sampled while the card is visible and
  the detailed view is on.
- **Single instance** — starting the exe again toggles the running one (or opens its settings).
- **Light footprint** — the working set is trimmed when idle, so a backgrounded tray app holds
  only its live sampling state.

## Marketing images

Ready-made banners live in [`assets/marketing/`](assets/marketing) and are generated from the
screenshots by [`tools/marketing.py`](tools/marketing.py):

| file | size | use |
|:--|:--|:--|
| `hero-dark.png` / `hero-light.png` | 1280×640 | README / project page banners |
| `social-preview.png` | 1280×640 | GitHub *Settings → Social preview* |
| `stats.png` | 1280×420 | the "tiny by design" numbers |
| `themes.png` | 1280×640 | light & dark theme support |
| `anatomy.png` | 1280×640 | what each row means |
| `backends.png` | 1280×420 | how the GPU numbers are read |
| `features.png` | 1280×720 | settings at a glance |
| `square.png` | 1080×1080 | square posts |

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
