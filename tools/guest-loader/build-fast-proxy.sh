#!/usr/bin/env bash
# build-fast-proxy.sh -- incremental gdk-host proxy rebuild (one gcc per
# changed TU, then one link).  Mirrors build.ps1's flags for the proxy only;
# the loader is handled by build-fast.sh.
set -e
cd "$(dirname "$0")"
REPO="$(cd ../.. && pwd)"
GDK="$REPO/tools/gdk-host"
DXS="$REPO/tools/devicex-proxy"
TEX="$REPO/tools/texture-boot/native"
RT="$REPO/tools/runtime-trace"
OUT=build
CFLAGS=(-std=c11 -O1 -I "$GDK/include" -I "$DXS/include" -I "$RT/include"
        -DGDKHOST_ENABLE_HOST_BACKENDS=1 -DGDKHOST_BUILD_DLL
        -DDEVICEX_HAVE_LOGICAL=1 -DDEVICEX_HAVE_RUNTIME_TRACE=1
        -Wno-error=incompatible-pointer-types -Wno-error=int-conversion)
CXXFLAGS=(-std=c++17 -O2 -I "$DXS/include" -I "$TEX")

# A header edit invalidates every object; a source edit invalidates its own.
newer() { [ "$1" -nt "$2" ]; }

hdr_stale() {
  local o="$1"
  for h in "$DXS/include/"*.h "$DXS/include/devicex/"*.h "$RT/include/"*.h; do
    newer "$h" "$o" && return 0
  done
  return 1
}

OBJS=()
for f in "$GDK/src/"*.c; do
  name="$(basename "${f%.c}")"
  case "$name" in gdk_names|selftest) continue ;; esac
  o="$OUT/proxy_$name.o"
  OBJS+=("$o")
  if [ ! -f "$o" ] || newer "$f" "$o" || hdr_stale "$o"; then
    # devicex_bridge.c #includes devicex-proxy/src/devicex_proxy.c
    opt="-O1"
    case "$name" in decompress|xcrdapi) opt="-O3" ;; esac
    gcc "${CFLAGS[@]}" "$opt" -c "$f" -o "$o"
  fi
done

o="$OUT/proxy_runtime_trace.o"
OBJS+=("$o")
if [ ! -f "$o" ] || newer "$RT/src/runtime_trace.c" "$o" || hdr_stale "$o"; then
  gcc "${CFLAGS[@]}" -c "$RT/src/runtime_trace.c" -o "$o"
fi

# devicex_bridge.c pulls devicex_proxy.c in; treat both as its source.
BRIDGE="$OUT/proxy_devicex_bridge.o"
if [ -f "$BRIDGE" ] && newer "$DXS/src/devicex_proxy.c" "$BRIDGE"; then
  touch "$BRIDGE".stale
  gcc "${CFLAGS[@]}" -c "$GDK/src/devicex_bridge.c" -o "$BRIDGE"
  rm -f "$BRIDGE".stale
fi

for f in devicex_xdesc devicex_cpuup devicex_dxgi devicex_texboot devicex_logical; do
  o="$OUT/proxy_$f.o"
  OBJS+=("$o")
  if [ ! -f "$o" ] || newer "$DXS/src/$f.cpp" "$o" || hdr_stale "$o" \
     || { [ "$f" = devicex_texboot ] && newer "$TEX/texboot_native.cpp" "$o"; }; then
    g++ "${CXXFLAGS[@]}" -c "$DXS/src/$f.cpp" -o "$o"
  fi
done

o="$OUT/proxy_texboot_native.o"
OBJS+=("$o")
if [ ! -f "$o" ] || newer "$TEX/texboot_native.cpp" "$o" || hdr_stale "$o"; then
  g++ "${CXXFLAGS[@]}" -c "$TEX/texboot_native.cpp" -o "$o"
fi

g++ -shared -static -o "$OUT/gdkhost_proxy.dll" "${OBJS[@]}" \
    -Wl,--export-all-symbols -ld3d12 -ldxgi -lole32 -lmincore \
    -static-libgcc -static-libstdc++
echo "proxy ok"
