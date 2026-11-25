#!/usr/bin/env bash
# build-fast.sh -- incremental guest-loader build (one gcc per changed TU).
set -e
cd "$(dirname "$0")"
CFLAGS=(-std=c11 -O2 -Wall -Wextra -Wno-unused-parameter -DGL_HAVE_RUNTIME_TRACE=1
        -I src -I ../runtime-trace/include)
SRC=(src/main.c src/pe.c src/bind.c src/run.c src/report.c src/sha256.c
     src/hooks.c src/tlshost.c src/gltrace.c ../runtime-trace/src/runtime_trace.c)
OBJS=()
for f in "${SRC[@]}"; do
  o="build/loader_$(basename "${f%.*}").o"
  OBJS+=("$o")
  if [ ! -f "$o" ] || [ "$f" -nt "$o" ] || [ src/gl.h -nt "$o" ] || [ src/bind_tables.h -nt "$o" ]; then
    gcc "${CFLAGS[@]}" -c "$f" -o "$o"
  fi
done
gcc "${CFLAGS[@]}" -c src/stub.S -o build/loader_stub.o
gcc "${OBJS[@]}" build/loader_stub.o -o build/guest-loader.exe -Wl,--dynamicbase
echo "loader ok"
