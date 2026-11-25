#!/usr/bin/env bash
# verify_no_devicex.sh -- build and run the gdk-host tests that do not depend
# on tools/devicex-proxy.
#
# tools/devicex-proxy is a separate tree with its own owner.  gdk-host compiles
# src/devicex_bridge.c (which #includes devicex_proxy.c) into the library, so
# while that tree is mid-change its warnings and its unresolved devicex_*
# symbols break `tests/build.ps1` for every target, not just the GPU one.
# This script builds the same library *without* devicex_bridge.c so the
# DStorage, BCPack, host, platform, runtime, audio and task-queue tests can be
# verified in isolation.  It is a verification aid, not a replacement for
# run_all.ps1.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
build="$root/build/verify"
inc="$root/include"
src="$root/src"
tests="$root/tests"
devicex_inc="$(cd "$root/../devicex-proxy" && pwd)/include"

mkdir -p "$build"
rm -f "$build"/*.o "$build"/libgdkhost.a "$build"/*.exe "$build"/*.out

for f in "$src"/*.c; do
    base="$(basename "$f")"
    case "$base" in
        devicex_bridge.c|gdk_names.c) continue ;;
    esac
    gcc -std=c11 -Wall -Wextra -Werror -O2 -I "$inc" -I "$devicex_inc" \
        -DGDKHOST_ENABLE_HOST_BACKENDS=1 -c "$f" -o "$build/$base.o"
done
ar rcs "$build/libgdkhost.a" "$build"/*.o

status=0
for t in dstorage_test dstorage_gpu_test bcpack_decode_test hosttest \
         platform_test xgameruntime_test audio_voice_test xtaskqueue_test; do
    extra=()
    if [ "$t" = "bcpack_decode_test" ]; then extra=(-I "$src"); fi
    gcc -std=c11 -Wall -Wextra -Werror -O2 -I "$inc" "${extra[@]}" \
        "$tests/$t.c" "$build/libgdkhost.a" -o "$build/$t.exe"
    if "$build/$t.exe" >"$build/$t.out" 2>&1; then
        printf '%-22s PASS  %s\n' "$t" \
            "$(grep -E '^(checks:|[a-z_]+: [0-9]+ checks)' "$build/$t.out" | tr '\n' ' ')"
    else
        printf '%-22s FAIL\n' "$t"
        tail -20 "$build/$t.out"
        status=1
    fi
done

g++ -std=c++17 -Wall -Wextra -Werror -O2 -I "$inc" \
    "$tests/cpp_consumer.cpp" "$build/libgdkhost.a" -o "$build/cpp_consumer.exe"
if "$build/cpp_consumer.exe" >"$build/cpp_consumer.out" 2>&1; then
    printf '%-22s PASS\n' cpp_consumer
else
    printf '%-22s FAIL\n' cpp_consumer
    tail -20 "$build/cpp_consumer.out"
    status=1
fi

exit "$status"
