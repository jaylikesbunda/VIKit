#!/usr/bin/env bash
# run-title.sh -- build the runtime proxy (if needed) and launch an Xbox Series
# PE32+ executable on Windows D3D12 via guest-loader + gdkhost_proxy.dll.
#
# Usage:
#   XBOX_PACKAGE=/path/to/package XBOX_EXE=title.exe bash tools/guest-loader/run-title.sh
#   bash tools/guest-loader/run-title.sh /path/to/package/title.exe [package_root]
#
# Optional environment variables:
#   DEVICEX_DXIL_CACHE_MMAP   Path to a local translated DXIL cache directory
#   DEVICEX_PRESENTX_MONITOR  Monitor EDID vendor code (e.g. DEL, SAM, MEI)
#   DEVICEX_HIDE_WINDOW       Auxiliary window title to hide on startup
#   DEVICEX_LOGICAL_POOL_MB   Shared logical VA heap pool size in MiB (default: 256)
#   DEVICEX_FRAMETIME_DUMP    1 = write frames/frametimes.csv (default: 1)
#   GDKHOST_D3D12_DEBUG       1 = enable D3D12 debug layer (default: 0)
set -u
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

if [ $# -ge 1 ]; then
  EXE_PATH="$1"
  PKG_ROOT="${2:-$(dirname "$EXE_PATH")}"
elif [ -n "${XBOX_PACKAGE:-}" ] && [ -n "${XBOX_EXE:-}" ]; then
  PKG_ROOT="$XBOX_PACKAGE"
  EXE_PATH="$XBOX_PACKAGE/$XBOX_EXE"
else
  echo "Usage: $0 <path/to/title.exe> [package_root]" >&2
  echo "   or: XBOX_PACKAGE=<dir> XBOX_EXE=<exe> $0" >&2
  exit 2
fi

if [ ! -f "$EXE_PATH" ]; then
  echo "error: executable not found: $EXE_PATH" >&2
  exit 2
fi

cd "$SCRIPT_DIR"
if [ ! -f "build/guest-loader.exe" ]; then
  echo "Building guest-loader + gdkhost_proxy.dll..."
  powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1 -NoFixtures || exit 1
else
  bash build-fast-proxy.sh || exit 1
fi

export GL_ALLOW_PACKAGE_TREE=1
export DEVICEX_AUTOLOAD_HOST=1
export DEVICEX_PROBE=1
export DEVICEX_CPU_UPLOAD=1
export DEVICEX_TILED_TEXTURES=1
export DEVICEX_DESC_SHADOW=1
export DEVICEX_DXGI_FACADE=1
export DEVICEX_SAFE_FEATURES=0
export DEVICEX_LOGICAL_HLSL=1
export DEVICEX_LOGICAL_DRAW_SNAPSHOTS="${DEVICEX_LOGICAL_DRAW_SNAPSHOTS:-1}"
export DEVICEX_LOGICAL_POOL_MB="${DEVICEX_LOGICAL_POOL_MB:-256}"
export DEVICEX_LOGICAL_RECTLIST="${DEVICEX_LOGICAL_RECTLIST:-1}"
export DEVICEX_LOGICAL_OFFSCREEN_READBACK="${DEVICEX_LOGICAL_OFFSCREEN_READBACK:-0}"
export DEVICEX_DIAG_FALLBACK="${DEVICEX_DIAG_FALLBACK:-1}"
export DEVICEX_SKIP_DIAG_DRAW="${DEVICEX_SKIP_DIAG_DRAW:-1}"
export DEVICEX_PRESENTX_NO_RECEIPTS="${DEVICEX_PRESENTX_NO_RECEIPTS:-1}"
export DEVICEX_PRESENTX_READBACK="${DEVICEX_PRESENTX_READBACK:-0}"
export DEVICEX_WARP_LIGHT_COMPUTE="${DEVICEX_WARP_LIGHT_COMPUTE:-1}"
export DEVICEX_BATCH_SUBMIT="${DEVICEX_BATCH_SUBMIT:-1}"
export DEVICEX_TRACE_LIST_STATE="${DEVICEX_TRACE_LIST_STATE:-0}"
export DEVICEX_FRAMETIME_DUMP="${DEVICEX_FRAMETIME_DUMP:-1}"
export GDKHOST_D3D12_DEBUG="${GDKHOST_D3D12_DEBUG:-0}"

OUT="build/run-$(date +%s)"
mkdir -p "$OUT/drive_d" "$OUT/drive_t" "$OUT/frames"
HERE="$(pwd -W)"
export DEVICEX_PRESENTX_FRAME_DIR="$HERE/$OUT/frames"

MSYS2_ARG_CONV_EXCL='*' "build/guest-loader.exe" run "$EXE_PATH" \
  --out "$OUT" \
  --map-drive "G=$PKG_ROOT" \
  --map-drive "D=$HERE/$OUT/drive_d" \
  --map-drive "T=$HERE/$OUT/drive_t" \
  --content-root "$PKG_ROOT" \
  --trace "$OUT/trace.jsonl" >"$OUT/stdout.txt" 2>&1
code=$?
echo "exit=$code out=$OUT"
echo "frametimes: $OUT/frames/frametimes.csv"
exit $code
