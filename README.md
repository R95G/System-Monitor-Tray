<p align="center">
  <img src="assets/logo.png" width="128" alt="System Monitor Tray logo">
</p>

<h1 align="center">System Monitor Tray</h1>

<p align="center">
  A tiny floating system monitor for Windows, built for <b>local AI machines</b> —
  CPU, RAM, swap, VRAM, GPU load, temperature and power in one small always-on-top card,
  toggled from the tray or a global hotkey.
</p>

<p align="center">
  <img src="assets/screenshot.png" width="290" alt="System Monitor Tray floating card">
</p>

---

## Why

When you run local models (Ollama, llama.cpp, ComfyUI, vLLM, PyTorch training) the numbers that
matter are **VRAM used / total**, **RAM + commit**, and whether the GPU is **throttling**.
Task Manager buries them three clicks deep. System Monitor Tray keeps them one glance away, costs
essentially nothing to run (~0 % CPU, a few MB of RAM, no GPU polling while the card is hidden)
and gets out of the way: it never blocks sleep, needs no installer and no admin rights.

Gaming is the second use case — the card can sit above windowed apps and step aside by itself
when a game takes the display in exclusive full screen.

## Features

- **VRAM used / total** with a bar that only warns near full (95 % / 99 %), because a card at
  92 % with a model loaded is healthy, not a problem
- **Shared GPU memory** row that appears *only when the workload spills out of VRAM* — the
  moment inference gets several times slower
- **Peak VRAM** since start, in the VRAM row tooltip — tells you whether a bigger model will fit
- **GPU load, temperature, power** (NVIDIA via NVML); load + VRAM for AMD / Intel via the WDDM
  performance counters
- **Multi-GPU**: every NVIDIA device is read and aggregated (VRAM summed, load = busiest card,
  temperature = hottest, power = total)
- **CPU, RAM and swap** (commit or page-file metric, your choice)
- Tray tooltip with CPU / RAM / VRAM
- Layer priority: **desktop background**, **above windowed apps** (default) or **above
  full-screen apps too**
- Show/hide with a **global hotkey** (record it right in the settings)
- **Transparency slider** — only the background and header fade, the numbers stay opaque
- **Drag a bottom corner** to resize the card, drag the header to move it
- **Start with Windows** toggle
- Uses the **Windows accent colour** for its controls
- Single self-contained `.exe` (x64), no installer, no runtime, no admin

## Requirements

- Windows 10 1703+ or Windows 11 (x64)
- Nothing else. `nvml.dll` is loaded from the NVIDIA driver when an NVIDIA GPU is present;
  everything else ships with Windows.

## Run

Download `SystemMonitorTray.exe` and run it. It starts in the tray:

- **Left click** — show / hide the card
- **Right click** — Settings… / Exit
- **Ctrl + Alt + M** (default, changeable) — show / hide the card

### Settings

| Section | Control | What it does |
|---|---|---|
| Floating window | Show floating window | Show or hide the card |
| | Layer over | Desktop background / Windowed apps / Also full-screen apps |
| | Transparency | Opacity of the card background and header (30–100 %) |
| | Show/hide shortcut | Click, then press the key combination you want |
| GPU | Detailed GPU view | Turns the whole GPU block on or off |
| | VRAM · GPU load · GPU temp · GPU power | Which GPU rows to show |
| CPU & memory | CPU · RAM · Swap | Which system rows to show |
| | Swap source | *Unsloth* (page-file usage) or *Commit* |
| General | Update frequency | 1, 2, 5 or 10 seconds |
| | Start with Windows | Add / remove the Run entry |

Temperature and power are greyed out as **"NVIDIA only"** on non-NVIDIA GPUs — they are only
exposed through NVML.

## How it works

- One Win32 window (`WS_EX_LAYERED`, per-monitor DPI aware), drawn with a small SDF rasteriser
  into a premultiplied ARGB bitmap and handed to `UpdateLayeredWindow` — that is what makes
  per-pixel transparency (only the background/header fading) possible.
- Sampling runs on a **worker thread**, so a slow NVML call can never stall a drag or a repaint.
- GPU backend is chosen once at start:
  - **NVIDIA** (detected from the display class in the registry, so `nvml.dll` is only loaded
    when it is actually needed) → NVML: VRAM, load, temperature, power.
  - **AMD / Intel** → DXGI for the adapter and its memory, PDH `\GPU Engine(*)` /
    `\GPU Adapter Memory(*)` counters for load and VRAM.
- Nothing is sampled while the card is hidden, and the working set is trimmed when idle.
- Settings live in `HKCU\Software\System Monitor Tray` (DWORDs); no files are written next to the exe.

## Build

```powershell
.\build.ps1
```

Rust (stable). The script builds the release binary and copies it to
`dist\System Monitor Tray.exe` — Rust crate names cannot contain spaces, so cargo itself
produces `target\release\SystemMonitorTray.exe` and the rename happens there.
Pass `-Toolchain ""` to build with your default toolchain instead of the GNU one.

The only dependency is the `windows` crate. The application manifest and the icon are
assembled by `build.rs` and linked in as a resource object — no `rc.exe` or `windres` needed.

## Notes

- The exe is **unsigned**, so SmartScreen may ask for confirmation the first time you run a
  downloaded copy (*More info → Run anyway*).
- Tested on Windows 11 with an NVIDIA RTX 4070 Laptop + AMD Radeon 780M (hybrid) and on the
  AMD iGPU path; other configurations should work but are untested.

## License

MIT © 2026 [R95G](https://github.com/R95G)
