"""LLVM MC (AMDGPU/gfx1013) disassembler, via LLVM-C.dll.

The Windows LLVM 17.0.6 distribution does not ship ``llvm-mc.exe``, but it
ships ``LLVM-C.dll``, whose ``LLVMDisasmInstruction`` is the same MC
disassembler that ``llvm-mc -disassemble --triple=amdgcn --mcpu=gfx1013``
uses.  This wrapper drives it in-process, which keeps a full-corpus
cross-check tractable.

The DLL is located from, in order:

  * ``SHADER_DECODE_LLVM`` (full path to LLVM-C.dll or its bin directory),
  * ``.\\extract\\shader-decode-*/toolchain/llvm17/bin/LLVM-C.dll``,
  * ``C:\\Program Files\\LLVM\\bin\\LLVM-C.dll``.

Nothing here writes to the package.
"""
from __future__ import annotations

import ctypes
import glob
import os
from pathlib import Path

_REQUESTED_CPU = os.environ.get("SHADER_DECODE_CPU", "gfx1013")
_REQUESTED_FEATURES = os.environ.get("SHADER_DECODE_FEATURES", "+wavefrontsize32")


def _candidate_dlls():
    env = os.environ.get("SHADER_DECODE_LLVM")
    if env:
        p = Path(env)
        if p.is_dir():
            p = p / "LLVM-C.dll"
        yield p
    root = Path(__file__).resolve().parents[2]
    for p in sorted(root.glob("extract/shader-decode-*/toolchain/llvm17/bin/LLVM-C.dll")):
        yield p
    yield Path(r"C:\Program Files\LLVM\bin\LLVM-C.dll")


def find_dll() -> Path:
    for p in _candidate_dlls():
        if p.is_file():
            return p
    raise FileNotFoundError("LLVM-C.dll not found (set SHADER_DECODE_LLVM)")


def available() -> bool:
    """True if a loadable LLVM-C.dll exposes the AMDGPU (gfx1013) target.

    Tests use this to skip with a named reason instead of failing on a machine
    whose LLVM-C.dll was built without the AMDGPU backend.
    """
    try:
        LLVMDisassembler().close()
    except Exception:
        return False
    return True



class LLVMDisassembler:
    def __init__(self, dll: Path | None = None, cpu: str | None = None,
                 features: str | None = None):
        self.dll_path = Path(dll) if dll else find_dll()
        bin_dir = str(self.dll_path.parent)
        if hasattr(os, "add_dll_directory"):
            os.add_dll_directory(bin_dir)
        self.lib = ctypes.CDLL(str(self.dll_path))
        for component in ("TargetInfo", "Target", "TargetMC", "Disassembler"):
            init = getattr(self.lib, "LLVMInitializeAMDGPU" + component, None)
            if init is None:
                raise RuntimeError(f"{self.dll_path} does not expose AMDGPU {component}")
            init()
        self.cpu = cpu or _REQUESTED_CPU
        self.features = features or _REQUESTED_FEATURES
        create = self.lib.LLVMCreateDisasmCPUFeatures
        create.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p,
                           ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p,
                           ctypes.c_void_p)
        create.restype = ctypes.c_void_p
        self.context = create(b"amdgcn-amd-amdhsa", self.cpu.encode(),
                              self.features.encode(), None, 0, None, None)
        if not self.context:
            raise RuntimeError(f"LLVM cannot initialize {self.cpu} {self.features}")
        self._run = self.lib.LLVMDisasmInstruction
        self._run.argtypes = (ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint64,
                              ctypes.c_uint64, ctypes.c_char_p, ctypes.c_size_t)
        self._run.restype = ctypes.c_size_t
        self._dispose = self.lib.LLVMDisasmDispose
        self._dispose.argtypes = (ctypes.c_void_p,)

    def close(self):
        if self.context:
            self._dispose(self.context)
            self.context = None

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def disassemble(self, code: bytes):
        """Return [(offset, size, text)] for the whole byte span."""
        source = ctypes.create_string_buffer(code)
        output = ctypes.create_string_buffer(512)
        out = []
        offset = 0
        while offset < len(code):
            size = self._run(self.context, ctypes.byref(source, offset),
                             len(code) - offset, offset, output, len(output))
            if not size:
                # LLVM cannot decode this word.  Keep going one dword at a
                # time so the caller can report the exact address.
                out.append((offset, 4, "<unknown>"))
                offset += 4
                continue
            out.append((offset, size, output.value.decode("utf-8").strip()))
            offset += size
        return out
