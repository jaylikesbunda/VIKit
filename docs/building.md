# Building and Running VIKit

## Prerequisites

- **OS:** Windows 10 or 11 (x64)
- **GPU:** Any Direct3D 12-capable GPU
- **Toolchain:** MinGW-w64 UCRT (`gcc`, `g++`, `ar`) on `PATH`
- **Python:** Python 3.10+
- **Optional:** Git Bash (if using `.sh` scripts)

## Build

From the repository root:

```powershell
powershell -ExecutionPolicy Bypass -File tools\guest-loader\build.ps1 -NoFixtures
```

This compiles:
- `tools\guest-loader\build\guest-loader.exe` — native PE32+ Xbox Series loader
- `tools\guest-loader\build\gdkhost_proxy.dll` — GDK host + D3D12.X proxy DLL

For fast incremental proxy-only rebuilds under Git Bash:

```bash
bash tools/guest-loader/build-fast-proxy.sh
```

## Running an Executable

Use the provided launcher scripts and point them at your own Xbox Series
executable and package root:

**PowerShell:**
```powershell
.\tools\guest-loader\run-title.ps1 -Exe "D:\MyPackage\title.exe"
```

**Git Bash:**
```bash
bash tools/guest-loader/run-title.sh /d/MyPackage/title.exe
```

Each run writes its output to `tools/guest-loader/build/run-<timestamp>/`:
- `stdout.txt` — runtime log
- `trace.jsonl` — structured JSONL trace
- `frames/frametimes.csv` — per-frame timing breakdown (`frame_ms`, `fps`, `draws`, `exec_ms`, `prep_ms`, `draw_ms`, `pres_ms`)

## Environment Variables

| Variable | Default | Description |
|---|---|---|
| `DEVICEX_DXIL_CACHE_MMAP` | unset | Path to a local pre-translated DXIL cache directory |
| `DEVICEX_PRESENTX_MONITOR` | unset | Target monitor EDID vendor code (e.g. `DEL`, `SAM`, `MEI`) |
| `DEVICEX_LOGICAL_POOL_MB` | `256` | Shared logical VA heap pool size (MiB) |
| `DEVICEX_FRAMETIME_DUMP` | `1` | Write per-frame CSV breakdown to `frames/frametimes.csv` (`0` to disable) |
| `DEVICEX_HIDE_WINDOW` | unset | Optional auxiliary window title to hide on startup |
| `GDKHOST_D3D12_DEBUG` | `0` | Enable the D3D12 debug layer (`1` to enable) |
