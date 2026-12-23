# Builds the release binary and writes it out under its shipping name.
# (Rust crate names cannot contain spaces, so cargo produces
#  target\release\SystemMonitorTray.exe and this copies it to
#  dist\System Monitor Tray.exe.)
param([string]$Toolchain = "stable-x86_64-pc-windows-gnu")

if ($Toolchain) { $env:RUSTUP_TOOLCHAIN = $Toolchain }
$ErrorActionPreference = "Stop"
cargo build --release
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item "target\release\SystemMonitorTray.exe" "dist\System Monitor Tray.exe" -Force
Write-Host "Built dist\System Monitor Tray.exe"
