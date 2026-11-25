#!/usr/bin/env python3
"""Persistent, hot-swappable SHA-256 DXIL cache for pso-xlate / devicex-proxy.

The cache is a plain directory.  One translated DXIL container per shipped
native code span:

    <cache>/<code_sha256>.dxil     the DXIL container (DXBC with a DXIL part)
    <cache>/<code_sha256>.meta     96-byte binary sidecar (container hash, stage)
    <cache>/index.json             audit manifest, never read at runtime

`<code_sha256>` is the SHA-256 of the *native* RDNA2 code span - the same key
`translate.py` / `mesh_gs_lower.py` already record in `translation.json` and
`code.bin`, so a runtime that has the shipped container can key the lookup
without a rebuild.  The `.meta` sidecar carries the FNV-1a 64 hash of the
shipped DXBC container and its MD5, so `devicex-proxy` (whose
`devicex_dxil_cache_entry` is keyed by `devicex_shader_hash`) can map a
captured container to the replacement blob by data alone.

Hot swap
--------
Nothing here is compiled into a host.  `shader_cache.c` (next to this file) is
a standalone C loader that scans the directory, validates every container with
the same rules, and re-reads files whose mtime/size changed on `sc_refresh()`.
A host can therefore add, replace or delete `<sha256>.dxil` while it runs;
there is no C rebuild and no process restart.  `pso_cache.py watch` is the
Python equivalent and is used by the tests to prove the live path.

Validation
----------
`validate_dxil()` is strict and never guesses: DXBC header, part table, DXIL
program header, LLVM bitcode magic, optional DXBC MD5 checksum, and the
"blocking opcode" scan (Xbox-only `xbox.*` intrinsics, stage/profile
mismatches, unknown `dx.op.*` names reported separately from blocking ones).
A file that fails validation is a *miss with a reason*, never a hit.

Commands
--------
    python pso_cache.py build    --cache <dir> --shader-dir <dir> [...] [--dxc <dxc>]
    python pso_cache.py build    --cache <dir> --cso <out.cso> --code <code.bin> \
                                 [--container <shipped.dxbc>] [--profile ms_6_6]
    python pso_cache.py validate --cache <dir> [--strict]
    python pso_cache.py lookup   --cache <dir> --sha256 <hex>
    python pso_cache.py lookup   --cache <dir> --container <shipped.dxbc>
    python pso_cache.py report   --cache <dir> --requests <requests.json>
    python pso_cache.py watch    --cache <dir> --seconds 5 [--json]
    python pso_cache.py stats    --cache <dir>
    python pso_cache.py layout

This module only reads shipped data and writes local cache files.  It does not
create a PSO and does not claim a translation; the container it stores is the
one it was given, validated.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

SCHEMA = "vice.shader-cache/1"
CACHE_SUFFIX = ".dxil"
META_SUFFIX = ".meta"
META_MAGIC = b"SHDXC01\0"
META_VERSION = 1
META_STRUCT = struct.Struct("<8sIIQ16sIIII32sQ")
# magic, version, flags, container_fnv1a64, container_md5[16], stage,
# profile_code, dxil_bytes, reserved, code_sha256[32], container_size
META_SIZE = META_STRUCT.size          # 96 bytes, mirrored by shader_cache.h
assert META_SIZE == 96, META_SIZE
META_FLAG_CONTAINER_HASH = 0x1
META_FLAG_VALIDATED = 0x2
# The entry was produced by the NGG shape fallback (ngg_ms.py).  It carries
# NGG_SHAPE_V1 and semantic_equivalence=false: a shape/PSO stub, not a semantic
# translation.  The runtime gates these behind --allow-shape-stub.
META_FLAG_SHAPE_STUB = 0x4
# The entry was produced by `leonida_hlsl.py --logical-hlsl`.  Its container
# declares the space-7 %va_map / %va_heap / %user_data / %desc_map ABI (see
# external-translator-HLSL.md), so a host must create the PSO with the unified logical root
# signature instead of the guest's.  Mirrored by SC_META_FLAG_LOGICAL_HLSL.
META_FLAG_LOGICAL_HLSL = 0x8
NGG_SHAPE_MARKER = "NGG_SHAPE_V1"
NGG_SHAPE_GATE = "ngg-shape-v1"

# DXIL program-kind numbering (DxilConstants::ProgramKind): 0 pixel,
# 1 vertex, 2 geometry, 3 hull, 4 domain, 5 compute, 13 mesh, 14 amplification.
STAGES = {0: "ps", 1: "vs", 2: "gs", 3: "hs", 4: "ds", 5: "cs",
          13: "ms", 14: "as"}
STAGE_NUMBERS = {name: number for number, name in STAGES.items()}
# DXIL program header version field: stage in bits 16+, major in 4..7,
# minor in 0..3.  The translator's profile strings use the same numbering.
PROFILE_RE = re.compile(r"^(as|vs|hs|ds|gs|ps|cs|ms)_(\d+)_(\d+)$")

# Intrinsics that exist only in the Xbox DXIL dialect.  A PC driver refuses
# them; they are the primary "blocking opcode" the cache must report.
XBOX_PREFIX = "xbox."
# dx.op.* names that are valid only in a stage other than the container's.
STAGE_ONLY_OPS = {
    "dx.op.setMeshOutputCounts": "ms",
    "dx.op.emitIndices": "ms",
    "dx.op.dispatchMesh": "as",
    "dx.op.setMeshOutputCounts1": "ms",
}
# dx.op.* names this tool knows to be PC-supported (non-blocking).  Anything
# else is reported as `unknown_intrinsic` (a warning, not a block), because an
# unrecognised name is not proof of incompatibility.
KNOWN_DX_OPS = {
    "dx.op.acos.f32", "dx.op.asin.f32", "dx.op.atan.f32", "dx.op.hcos.f32",
    "dx.op.hsin.f32", "dx.op.htan.f32", "dx.op.atan2.f32", "dx.op.ceil.f32",
    "dx.op.cos.f32", "dx.op.sin.f32", "dx.op.tan.f32", "dx.op.floor.f32",
    "dx.op.round.f32", "dx.op.round.z.f32", "dx.op.round.ne.f32",
    "dx.op.round.ni.f32", "dx.op.round.pi.f32", "dx.op.trunc.f32",
    "dx.op.sqrt.f32", "dx.op.rsqrt.f32", "dx.op.frac.f32", "dx.op.isnan.f32",
    "dx.op.isinf.f32", "dx.op.isfinite.f32", "dx.op.exp.f32", "dx.op.exp2.f32",
    "dx.op.log.f32", "dx.op.log2.f32", "dx.op.log10.f32", "dx.op.fmod.f32",
    "dx.op.pow.f32", "dx.op.saturate.f32", "dx.op.clamp.f32", "dx.op.ldexp.f32",
    "dx.op.cmp.f32", "dx.op.cmp2.f32", "dx.op.min.f32", "dx.op.max.f32",
    "dx.op.fma.f32", "dx.op.mad.f32", "dx.op.rcp.f32", "dx.op.frc.f32",
    "dx.op.dot2.f32", "dx.op.dot3.f32", "dx.op.dot4.f32", "dx.op.dot2add.f32",
    "dx.op.dot3add.f32", "dx.op.dot4add.f32", "dx.op.lerp.f32", "dx.op.degrees.f32",
    "dx.op.radians.f32", "dx.op.step.f32", "dx.op.smoothstep.f32",
    "dx.op.barrier", "dx.op.discard", "dx.op.threadId", "dx.op.groupId",
    "dx.op.threadIdInGroup", "dx.op.flattenedThreadIdInGroup",
    "dx.op.groupId.x", "dx.op.threadId.x", "dx.op.threadIdInGroup.x",
    "dx.op.emitStream", "dx.op.cutStream", "dx.op.emitThenCutStream",
    "dx.op.covered", "dx.op.sample", "dx.op.sampleBias", "dx.op.sampleLevel",
    "dx.op.sampleGrad", "dx.op.sampleCmp", "dx.op.sampleCmpLevelZero",
    "dx.op.sampleGrad.clamp", "dx.op.sampleCmp.clamp", "dx.op.textureGather",
    "dx.op.textureGatherCmp", "dx.op.textureSize", "dx.op.textureStore",
    "dx.op.textureLoad", "dx.op.bufferLoad", "dx.op.bufferStore",
    "dx.op.bufferUpdateCounter", "dx.op.bufferLoad.typed", "dx.op.bufferStore.typed",
    "dx.op.bufferUpdateCounter.typed", "dx.op.rawBufferLoad", "dx.op.rawBufferStore",
    "dx.op.rawBufferVectorLoad", "dx.op.rawBufferVectorStore",
    "dx.op.calculateLOD", "dx.op.ddx.f32", "dx.op.ddy.f32",
    "dx.op.ddx.coarse.f32", "dx.op.ddy.coarse.f32", "dx.op.ddx.fine.f32",
    "dx.op.ddy.fine.f32", "dx.op.derivCoarseX", "dx.op.derivCoarseY",
    "dx.op.derivFineX", "dx.op.derivFineY", "dx.op.makeDouble.f32",
    "dx.op.splitDouble.f32", "dx.op.legacyF32ToF16", "dx.op.legacyF16ToF32",
    "dx.op.f32ToF16", "dx.op.f16ToF32", "dx.op.barrier.legacy", "dx.op.waveBarrier",
    "dx.op.waveActive", "dx.op.waveIsFirstLane", "dx.op.waveGetLaneIndex",
    "dx.op.waveAll", "dx.op.waveAny", "dx.op.waveReadLaneAt",
    "dx.op.waveReadLaneFirst", "dx.op.waveActiveAllEqual",
    "dx.op.waveActiveBallot", "dx.op.wavePrefixCountBits", "dx.op.wavePrefixProduct",
    "dx.op.wavePrefixSum", "dx.op.waveMatch", "dx.op.quadReadLaneAt",
    "dx.op.quadOp", "dx.op.checkAccessFullyMapped",
    "dx.op.setMeshOutputCounts", "dx.op.emitIndices", "dx.op.dispatchMesh",
    "dx.op.objectToWorld", "dx.op.worldToObject", "dx.op.traceRay",
    "dx.op.reportHit", "dx.op.ignoreHit", "dx.op.acceptHitAndEndSearch",
    "dx.op.dispatchRays", "dx.op.rayQuery", "dx.op.rayQueryAllocate",
    "dx.op.rayQueryAnytime", "dx.op.rayQueryProceed", "dx.op.rayQueryAbort",
    "dx.op.rayQueryCommit", "dx.op.rayQueryCandidate",
    "dx.op.rayQueryCommitted", "dx.op.rayQueryWorld",
    "dx.op.rayQueryObject", "dx.op.rayQueryGetIntersection",
    "dx.op.rayQueryGetCandidate", "dx.op.rayQueryGetCommitted",
    "dx.op.attributeAtVertex", "dx.op.derivCoarseX",
}


# --------------------------------------------------------------------- hashes
def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def fnv1a64(data: bytes) -> int:
    """The devicex-proxy container hash (`devicex_shader_hash`)."""
    value = 0xCBF29CE484222325
    for byte in data:
        value ^= byte
        value = (value * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return value


def md5_bytes(data: bytes) -> bytes:
    return hashlib.md5(data).digest()


# -------------------------------------------------------------- DXIL container
def _printable_strings(data: bytes, minimum: int = 4):
    """ASCII runs of `minimum`+ printable bytes (LLVM bitcode name strings)."""
    out, run = [], bytearray()
    for byte in data:
        if 0x20 <= byte < 0x7F:
            run.append(byte)
            continue
        if len(run) >= minimum:
            out.append(run.decode("ascii"))
        run.clear()
    if len(run) >= minimum:
        out.append(run.decode("ascii"))
    return out


# LLVM bitstream walker.  DXIL function names are not byte-aligned: they live
# in VALUE_SYMTAB (block 14) as VST_ENTRY/FNENTRY records, bit-packed as
# char6/fixed arrays, so a byte search cannot see them.  This is a minimal
# reader for the public bitcode format (llvm.org/docs/BitCodeFormat.html),
# modelled on the same walk devicex-proxy uses for its xbox.* scan.
CHAR6 = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._"
BITCODE_MAGIC = b"BC\xc0\xde"
BLOCKINFO_ID = 0
MODULE_ID = 8
VALUE_SYMTAB_ID = 14
MAX_SYMTAB_NAMES = 8192


class _Bits:
    __slots__ = ("data", "bits", "pos", "bad")

    def __init__(self, data: bytes, pos: int = 32):
        self.data = data
        self.bits = len(data) * 8
        self.pos = pos
        self.bad = False

    def read(self, count: int) -> int:
        if count > 64 or self.pos + count > self.bits:
            self.bad = True
            self.pos = self.bits
            return 0
        value = 0
        for index in range(count):
            byte = self.data[self.pos >> 3]
            if byte & (1 << (self.pos & 7)):
                value |= 1 << index
            self.pos += 1
        return value

    def vbr(self, width: int) -> int:
        value, shift = 0, 0
        high = 1 << (width - 1)
        while True:
            piece = self.read(width)
            if self.bad:
                return 0
            value |= (piece & (high - 1)) << shift
            if not piece & high:
                return value
            shift += width - 1
            if shift > 63:
                self.bad = True
                return 0

    def align32(self):
        self.pos = (self.pos + 31) & ~31
        if self.pos > self.bits:
            self.pos = self.bits
            self.bad = True


def _scalar(reader: _Bits, op):
    kind, value = op
    if kind == 0:
        return value
    if kind == 1:
        return reader.read(value)
    if kind == 2:
        return reader.vbr(value)
    if kind == 4:
        return ord(CHAR6[reader.read(6) & 63])
    reader.bad = True
    return 0


def _define_abbrev(reader: _Bits):
    count = reader.vbr(5)
    ops = []
    for _ in range(count):
        if reader.bad:
            return None
        if reader.read(1):
            ops.append((0, reader.vbr(8)))
            continue
        encoding = reader.read(3)
        if encoding in (1, 2):
            width = reader.vbr(5)
            if width == 0 or width > 64:
                if encoding == 1 and width == 0:
                    ops.append((0, 0))
                    continue
                reader.bad = True
                return None
            ops.append((encoding, width))
        elif encoding == 3:
            ops.append((3, 0))
        elif encoding == 4:
            ops.append((4, 0))
        elif encoding == 5:
            ops.append((5, 0))
        else:
            reader.bad = True
            return None
    return ops


def _read_record(reader: _Bits, abbrev_id: int, scope):
    if abbrev_id == 3:
        code = reader.vbr(6)
        count = reader.vbr(6)
        values = [code]
        for _ in range(count):
            values.append(reader.vbr(6))
            if reader.bad:
                return None
        return values
    abbrevs = scope["abbrevs"]
    if abbrev_id < 4 or abbrev_id - 4 >= len(abbrevs):
        reader.bad = True
        return None
    values = []
    ops = abbrevs[abbrev_id - 4]
    index = 0
    while index < len(ops):
        kind, value = ops[index]
        if kind == 3:
            length = reader.vbr(6)
            if index + 1 >= len(ops):
                reader.bad = True
                return None
            for _ in range(length):
                values.append(_scalar(reader, ops[index + 1]))
                if reader.bad:
                    return None
            index += 2
            continue
        if kind == 5:
            length = reader.vbr(6)
            reader.align32()
            reader.pos += length * 8
            if reader.pos > reader.bits:
                reader.bad = True
                return None
            reader.align32()
            index += 1
            continue
        values.append(_scalar(reader, ops[index]))
        if reader.bad:
            return None
        index += 1
    return values


def bitcode_symbol_names(bitcode: bytes):
    """Names from the LLVM module VALUE_SYMTAB (block 14), or None if unparsed."""
    if len(bitcode) < 8 or bitcode[:4] != BITCODE_MAGIC:
        return None
    reader = _Bits(bitcode)
    stack = [{"bid": None, "width": 2, "end": reader.bits, "abbrevs": []}]
    blockinfo = {}
    info_bid = None
    names = []
    while not reader.bad and reader.pos + stack[-1]["width"] <= stack[-1]["end"]:
        scope = stack[-1]
        abbrev_id = reader.read(scope["width"])
        if reader.bad:
            break
        if abbrev_id == 0:                      # END_BLOCK
            reader.align32()
            stack.pop()
            if not stack:
                break
            continue
        if abbrev_id == 1:                      # ENTER_SUBBLOCK
            block_id = reader.vbr(8)
            width = reader.vbr(4)
            reader.align32()
            words = reader.read(32)
            if reader.bad or not 1 <= width <= 32:
                break
            end = reader.pos + words * 32
            if block_id not in (BLOCKINFO_ID, MODULE_ID, VALUE_SYMTAB_ID):
                reader.pos = end
                if reader.pos > reader.bits:
                    reader.bad = True
                continue
            stack.append({"bid": block_id, "width": width, "end": end,
                          "abbrevs": list(blockinfo.get(block_id, ()))})
            continue
        if abbrev_id == 2:                      # DEFINE_ABBREV
            abbrev = _define_abbrev(reader)
            if abbrev is None:
                break
            if scope["bid"] == BLOCKINFO_ID:
                if info_bid is not None:
                    blockinfo.setdefault(info_bid, []).append(abbrev)
            else:
                scope["abbrevs"].append(abbrev)
            continue
        values = _read_record(reader, abbrev_id, scope)
        if values is None:
            break
        if scope["bid"] == BLOCKINFO_ID and len(values) >= 2 and values[0] == 1:
            info_bid = values[1]
        elif scope["bid"] == VALUE_SYMTAB_ID and len(values) >= 3 and \
                values[0] in (1, 3):
            start = 2 if values[0] == 1 else 3
            name = "".join(chr(v) for v in values[start:] if 0x20 <= v < 0x7F)
            if name and len(names) < MAX_SYMTAB_NAMES:
                names.append(name)
    if reader.bad and not names:
        return None
    if not names:
        return None          # let the caller fall back to a byte scan
    return names



def parse_container(data: bytes):
    """Strict DXBC/DXIL container decode.  Returns facts plus `errors`."""
    facts = {
        "magic": data[:4].decode("latin-1") if len(data) >= 4 else None,
        "bytes": len(data),
        "checksum_ok": None,
        "version": None,
        "declared_size": None,
        "part_count": None,
        "parts": {},
        "part_order": [],
        "dxil": None,
        "profile": None,
        "stage": None,
        "program_kind": None,
        "bitcode_bytes": 0,
        "errors": [],
    }
    errors = facts["errors"]

    def fail(code, detail):
        errors.append({"code": code, "detail": detail})

    if len(data) < 32:
        fail("container.truncated", f"{len(data)} bytes is below the 32-byte header")
        return facts
    if data[:4] != b"DXBC":
        fail("container.magic", f"expected DXBC magic, found {data[:4]!r}")
        return facts
    major, minor, size, count = struct.unpack_from("<HHII", data, 20)
    facts.update(version=f"{major}.{minor}", declared_size=size, part_count=count)
    if (major, minor) != (1, 0):
        fail("container.version", f"DXBC version {major}.{minor} is not 1.0")
    if size != len(data):
        fail("container.size", f"header declares {size} bytes, file has {len(data)}")
    if not 1 <= count <= 64:
        fail("container.part_count", f"part count {count} is outside 1..64")
    table_end = 32 + 4 * count
    if table_end > len(data):
        fail("container.part_table", f"part table ends at {table_end} beyond {len(data)}")
        return facts

    # DXBC checksum: MD5 over the whole container with bytes 4..20 zeroed.
    zeroed = bytearray(data)
    zeroed[4:20] = b"\0" * 16
    facts["checksum_ok"] = md5_bytes(bytes(zeroed)) == data[4:20]

    seen = {}
    cursor = table_end
    for index in range(count):
        offset, = struct.unpack_from("<I", data, 32 + index * 4)
        if not table_end <= offset <= len(data) - 8:
            fail("part.offset", f"part {index} offset 0x{offset:x} is out of bounds")
            continue
        if offset < cursor:
            fail("part.overlap", f"part {index} at 0x{offset:x} overlaps the previous part")
            continue
        tag, length = struct.unpack_from("<4sI", data, offset)
        end = offset + 8 + length
        if end > len(data):
            fail("part.length", f"part {tag!r} at 0x{offset:x} ends at {end} beyond {len(data)}")
            continue
        try:
            name = tag.decode("ascii")
        except UnicodeDecodeError:
            fail("part.tag", f"part {index} tag {tag!r} is not ASCII")
            continue
        if name in seen:
            fail("part.duplicate", f"part {name!r} appears twice")
            continue
        seen[name] = (offset + 8, length)
        facts["part_order"].append(name)
        cursor = end
    facts["parts"] = {name: {"offset": start, "length": length}
                      for name, (start, length) in seen.items()}
    if "DXIL" not in seen:
        fail("dxil.absent", "container has no DXIL part")
        return facts

    start, length = seen["DXIL"]
    if length < 24:
        fail("dxil.header", f"DXIL part is {length} bytes, below the 24-byte header")
        return facts
    version, program_words, magic, _reserved, bitcode_offset, bitcode_size = \
        struct.unpack_from("<II4sIII", data, start)
    stage_number = version >> 16
    profile_major, profile_minor = (version >> 4) & 15, version & 15
    stage = STAGES.get(stage_number)
    facts.update(
        version=version,
        stage=stage,
        profile=(f"{stage}_{profile_major}_{profile_minor}" if stage
                 else f"stage{stage_number}_{profile_major}_{profile_minor}"),
        bitcode_bytes=bitcode_size,
    )
    if magic != b"DXIL":
        fail("dxil.magic", f"DXIL program magic is {magic!r}, expected b'DXIL'")
        return facts
    if program_words * 4 != length:
        fail("dxil.program_words",
             f"program_words {program_words} * 4 != DXIL part length {length}")
    if bitcode_offset < 16:
        fail("dxil.bitcode_offset", f"bitcode offset {bitcode_offset} is below 16")
    if bitcode_size < 4:
        fail("dxil.bitcode_size", f"bitcode size {bitcode_size} is below 4")
    bitcode = start + 8 + bitcode_offset
    if bitcode + bitcode_size > start + length:
        fail("dxil.bitcode_span",
             f"bitcode span 0x{bitcode:x}+{bitcode_size} exceeds the DXIL part")
        return facts
    facts["bitcode_offset"] = bitcode
    facts["bitcode"] = bitcode
    program_magic = data[bitcode:bitcode + 4]
    if program_magic == b"BC\xc0\xde":
        facts["program_kind"] = "llvm_bitcode"
    elif program_magic == b"NOBC":
        facts["program_kind"] = "xdat_nobc"
        fail("dxil.not_bitcode",
             "the DXIL part carries NOBC (no DXIL bitcode); this is a shipped "
             "container, not a translated one")
    else:
        facts["program_kind"] = "unknown"
        fail("dxil.bitcode_magic",
             f"bitcode starts with {program_magic!r}, expected b'BC\\xc0\\xde'")
    return facts


def scan_intrinsics(data: bytes, facts=None):
    """`xbox.*` / `dx.op.*` names found in the DXIL part, plus blocking rules."""
    facts = facts or parse_container(data)
    span = data
    if facts.get("bitcode"):
        span = data[facts["bitcode"]:facts["bitcode"] + facts["bitcode_bytes"]]
    names = bitcode_symbol_names(span)
    method = "llvm-bitstream"
    if names is None:
        names = _printable_strings(span)
        method = "plain-strings"
    # Exact bitstream names are already whole symbols; the plain-string
    # fallback yields whole ASCII runs, so tokenise both the same way.
    xbox = sorted({match.rstrip(".") for name in names
                   for match in re.findall(r"xbox\.[A-Za-z0-9_.]+", name)})
    ops = sorted({match.rstrip(".") for name in names
                  for match in re.findall(r"dx\.op\.[A-Za-z0-9_.]+", name)})
    unknown = [name for name in ops if name not in KNOWN_DX_OPS]
    stage = facts.get("stage")
    wrong_stage = [{"op": name, "needs": STAGE_ONLY_OPS[name], "container": stage}
                   for name in ops
                   if name in STAGE_ONLY_OPS and STAGE_ONLY_OPS[name] != stage]
    blocking = []
    for name in xbox:
        blocking.append({"code": "xbox_only_intrinsic", "op": name,
                         "detail": f"{name} is an Xbox-only DXIL intrinsic; a PC "
                                   "driver cannot resolve it"})
    for row in wrong_stage:
        blocking.append({"code": "stage_mismatch", "op": row["op"],
                         "detail": f"{row['op']} requires a {row['needs']} container, "
                                   f"this container is {row['container']}"})
    return {"xbox_intrinsics": xbox, "dxil_ops": ops,
            "unknown_intrinsics": unknown, "blocking": blocking,
            "scan": method, "symbol_names": len(names)}


def validate_dxil(data: bytes, expect_profile: str | None = None,
                  check_checksum: bool = False, expect_stage: str | None = None):
    """Strict container + blocking-opcode validation of one DXIL container.

    `check_checksum` is *report-only*: the DXBC offset-4 field does not match
    MD5(container with bytes 4..20 zeroed) on any measured container - dxc
    output (ms/ps/cs) and the shipped Xbox containers all differ - so it is
    recorded as `checksum_ok` and never used as a validity gate.
    """
    facts = parse_container(data)
    errors = list(facts["errors"])
    warnings = []
    if facts["checksum_ok"] is False:
        warnings.append({"code": "container.checksum_unverified",
                         "detail": "the DXBC offset-4 field is not MD5(container "
                                   "with 4..20 zeroed); recorded, not gated"})
    if expect_profile:
        match = PROFILE_RE.match(expect_profile)
        if not match:
            errors.append({"code": "expect.profile",
                           "detail": f"expected profile {expect_profile!r} is not a "
                                     "shader profile string"})
        elif facts.get("profile") != expect_profile:
            errors.append({"code": "container.profile",
                           "detail": f"container is {facts.get('profile')!r}, "
                                     f"expected {expect_profile!r}"})
    if expect_stage and facts.get("stage") != expect_stage:
        errors.append({"code": "container.stage",
                       "detail": f"container stage is {facts.get('stage')!r}, "
                                 f"expected {expect_stage!r}"})
    intrinsics = scan_intrinsics(data, facts)
    errors.extend(intrinsics["blocking"])
    result = {
        "valid": not errors,
        "errors": errors,
        "warnings": warnings,
        "profile": facts.get("profile"),
        "stage": facts.get("stage"),
        "program_kind": facts.get("program_kind"),
        "parts": facts["part_order"],
        "bytes": len(data),
        "sha256": sha256_bytes(data),
        "checksum_ok": facts["checksum_ok"],
        "bitcode_bytes": facts["bitcode_bytes"],
        "xbox_intrinsics": intrinsics["xbox_intrinsics"],
        "dxil_ops": intrinsics["dxil_ops"],
        "unknown_intrinsics": intrinsics["unknown_intrinsics"],
        "blocking": intrinsics["blocking"],
        "blocking_opcodes": [row["op"] for row in intrinsics["blocking"]],
        "scan": intrinsics["scan"],
        "symbol_names": intrinsics["symbol_names"],
    }
    return result


# ------------------------------------------------------------- meta sidecar
def pack_meta(code_sha256: str, profile: str | None, dxil_bytes: int,
              container_fnv1a64: int | None = None,
              container_md5: bytes | None = None,
              container_size: int | None = None,
              validated: bool = True,
              shape_stub: bool = False,
              logical_hlsl: bool = False) -> bytes:
    match = PROFILE_RE.match(profile or "")
    stage = STAGE_NUMBERS.get(match.group(1), 0) if match else 0
    profile_code = ((int(match.group(2)) << 4) | int(match.group(3))) if match else 0
    flags = (META_FLAG_VALIDATED if validated else 0)
    if container_fnv1a64 is not None:
        flags |= META_FLAG_CONTAINER_HASH
    if shape_stub:
        flags |= META_FLAG_SHAPE_STUB
    if logical_hlsl:
        flags |= META_FLAG_LOGICAL_HLSL
    return META_STRUCT.pack(
        META_MAGIC, META_VERSION, flags, container_fnv1a64 or 0,
        container_md5 or b"\0" * 16, stage, profile_code, dxil_bytes, 0,
        bytes.fromhex(code_sha256), container_size or 0)


def unpack_meta(data: bytes):
    if len(data) != META_SIZE:
        return {"error": f"meta is {len(data)} bytes, expected {META_SIZE}"}
    (magic, version, flags, container_hash, container_md5, stage, profile_code,
     dxil_bytes, _reserved, code_sha256, container_size) = META_STRUCT.unpack(data)
    if magic != META_MAGIC:
        return {"error": f"meta magic {magic!r} is not {META_MAGIC!r}"}
    if version != META_VERSION:
        return {"error": f"meta version {version} is not {META_VERSION}"}
    stage_name = STAGES.get(stage)
    return {
        "magic": magic.decode("latin-1"),
        "version": version,
        "flags": flags,
        "validated": bool(flags & META_FLAG_VALIDATED),
        "has_container_hash": bool(flags & META_FLAG_CONTAINER_HASH),
        "shape_stub": bool(flags & META_FLAG_SHAPE_STUB),
        "logical_hlsl": bool(flags & META_FLAG_LOGICAL_HLSL),
        "container_fnv1a64": container_hash,
        "container_fnv1a64_hex": f"{container_hash:016x}",
        "container_md5": container_md5.hex(),
        "stage": stage_name,
        "profile": (f"{stage_name}_{(profile_code >> 4) & 15}_{profile_code & 15}"
                    if stage_name else None),
        "dxil_bytes": dxil_bytes,
        "code_sha256": code_sha256.hex(),
        "container_size": container_size,
    }


# ------------------------------------------------------------------ cache I/O
def cache_paths(directory: Path):
    return sorted(p for p in directory.iterdir()
                  if p.is_file() and p.name.endswith(CACHE_SUFFIX)) if directory.is_dir() else []


def load_entry(path: Path, check_checksum: bool = False):
    sha = path.name[:-len(CACHE_SUFFIX)]
    record = {"code_sha256": sha, "path": str(path), "status": "miss",
              "reason": None, "meta": None, "validation": None}
    if not re.fullmatch(r"[0-9a-f]{64}", sha):
        record.update(reason="file name is not a 64-hex SHA-256", status="invalid")
        return record
    try:
        data = path.read_bytes()
    except OSError as err:
        record.update(reason=f"unreadable: {err}", status="invalid")
        return record
    meta_path = path.with_name(sha + META_SUFFIX)
    if meta_path.is_file():
        try:
            record["meta"] = unpack_meta(meta_path.read_bytes())
        except OSError as err:
            record["meta"] = {"error": f"unreadable: {err}"}
        if record["meta"] and record["meta"].get("code_sha256") not in (None, sha):
            record.update(status="invalid",
                          reason="meta code_sha256 does not match the file name")
            return record
    record["shape_stub"] = bool((record["meta"] or {}).get("shape_stub"))
    record["logical_hlsl"] = bool((record["meta"] or {}).get("logical_hlsl"))
    validation = validate_dxil(data, check_checksum=check_checksum)
    record["validation"] = validation
    record["dxil_sha256"] = validation["sha256"]
    record["profile"] = validation["profile"]
    if not validation["valid"]:
        record.update(status="invalid",
                      reason=validation["errors"][0]["detail"] if validation["errors"]
                      else "validation failed")
        return record
    record["status"] = "hit"
    record["blocking_opcodes"] = validation["blocking_opcodes"]
    return record


def scan_cache(directory: Path, check_checksum: bool = False):
    entries = [load_entry(path, check_checksum) for path in cache_paths(directory)]
    # Index only valid entries: an invalid file is a miss with a reason.
    by_hash, by_container = {}, {}
    for entry in entries:
        if entry["status"] != "hit":
            continue
        by_hash[entry["code_sha256"]] = entry
        meta = entry.get("meta") or {}
        if meta.get("has_container_hash"):
            by_container[meta["container_fnv1a64"]] = entry
    return {"entries": entries, "by_hash": by_hash, "by_container": by_container}


def write_entry(directory: Path, code_sha256: str, dxil: bytes,
                profile: str | None, container: bytes | None = None,
                check_checksum: bool = False, replace: bool = False,
                shape_stub: bool = False, logical_hlsl: bool = False):
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / (code_sha256 + CACHE_SUFFIX)
    if path.exists() and not replace:
        return {"written": False, "reason": f"{path.name} already exists "
                                           "(pass --replace to overwrite)",
                "path": str(path)}
    validation = validate_dxil(dxil, expect_profile=profile,
                               check_checksum=check_checksum)
    if not validation["valid"]:
        return {"written": False, "reason": validation["errors"][0]["detail"],
                "path": None, "validation": validation}
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_bytes(dxil)
    os.replace(tmp, path)
    meta = pack_meta(code_sha256, validation["profile"], len(dxil),
                     fnv1a64(container) if container else None,
                     md5_bytes(container) if container else None,
                     len(container) if container else None,
                     validated=True, shape_stub=shape_stub,
                     logical_hlsl=logical_hlsl)
    meta_path = directory / (code_sha256 + META_SUFFIX)
    meta_tmp = meta_path.with_suffix(meta_path.suffix + ".tmp")
    meta_tmp.write_bytes(meta)
    os.replace(meta_tmp, meta_path)
    return {"written": True, "path": str(path), "meta": str(meta_path),
            "validation": validation, "shape_stub": bool(shape_stub),
            "logical_hlsl": bool(logical_hlsl),
            "container_fnv1a64": f"{fnv1a64(container):016x}" if container else None}


def write_manifest(directory: Path):
    scan = scan_cache(directory)
    entries = []
    for entry in scan["entries"]:
        validation = entry.get("validation") or {}
        entries.append({
            "code_sha256": entry["code_sha256"],
            "status": entry["status"],
            "reason": entry.get("reason"),
            "profile": entry.get("profile"),
            "dxil_sha256": entry.get("dxil_sha256"),
            "dxil_bytes": validation.get("bytes"),
            "valid": validation.get("valid"),
            "blocking_opcodes": validation.get("blocking_opcodes") or [],
            "xbox_intrinsics": validation.get("xbox_intrinsics") or [],
            "container_fnv1a64": (entry.get("meta") or {}).get("container_fnv1a64_hex"),
            "container_md5": (entry.get("meta") or {}).get("container_md5"),
            "shape_stub": bool(entry.get("shape_stub")),
            "logical_hlsl": bool(entry.get("logical_hlsl")),
        })
    manifest = {
        "schema": SCHEMA,
        "kind": "persistent hot-swappable SHA-256 DXIL cache",
        "directory": str(directory),
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "entries": entries,
        "counts": {
            "entries": len(entries),
            "hits": sum(1 for e in entries if e["status"] == "hit"),
            "invalid": sum(1 for e in entries if e["status"] != "hit"),
            "blocking": sum(1 for e in entries if e["blocking_opcodes"]),
            "shape_stubs": sum(1 for e in entries if e.get("shape_stub")),
            "logical_hlsl": sum(1 for e in entries if e.get("logical_hlsl")),
        },
        "runtime_contract": {
            "key": "SHA-256 of the native RDNA2 code span (lowercase hex)",
            "file": "<code_sha256>.dxil",
            "meta": "<code_sha256>.meta (96 bytes, SHDXC01)",
            "container_lookup": "FNV-1a 64 of the shipped DXBC container in .meta",
            "hot_swap": "add/replace/delete files; the C loader re-scans on refresh",
            "shape_stub": "meta flags bit 0x4 = NGG_SHAPE_V1 shape stub; a runtime "
                          "only substitutes it with --allow-shape-stub",
        },
        "not_claimed": [
            "no PSO is created or cached by this manifest",
            "a cache hit is a validated container, not a translation claim",
            "the DXIL body's semantics are whatever the producing tool emitted",
        ],
    }
    path = directory / "index.json"
    path.write_text(json.dumps(manifest, indent=1) + "\n", encoding="utf-8")
    return path, manifest


# ---------------------------------------------------------------- build inputs
def find_dxc(explicit: str | None):
    if explicit:
        return explicit if Path(explicit).is_file() else None
    try:
        import translate as tr
        return tr.find_dxc(None)
    except Exception:                              # noqa: BLE001
        pass
    for candidate in (r"C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe",):
        if Path(candidate).is_file():
            return candidate
    return None


def compile_hlsl(dxc: str, hlsl: str, profile: str, out_cso: Path):
    argv = [str(dxc), "-nologo", "-T", profile, "-E", "main", "-Fo", str(out_cso)]
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "module.hlsl"
        source.write_text(hlsl, encoding="utf-8")
        argv.append(str(source))
        proc = subprocess.run(argv, capture_output=True, text=True,
                              encoding="utf-8", errors="replace", timeout=180)
    if proc.returncode != 0 or not out_cso.is_file():
        lines = (proc.stdout + proc.stderr).strip().splitlines()
        errors = [line for line in lines if "error:" in line]
        return {"compiled": False, "detail": (errors or lines or ["?"])[0],
                "exit": proc.returncode}
    return {"compiled": True, "path": str(out_cso), "bytes": out_cso.stat().st_size}


def looks_like_shape_stub(proof: dict, hlsl: str | None) -> bool:
    """True when the translated module is the NGG shape fallback.

    `ngg_ms.py` stamps every module with ``NGG_SHAPE_V1`` and
    ``gate=ngg-shape-v1`` and records ``semantic_equivalence: false``.  Such a
    module is a shape/PSO stub, so the cache marks it and a runtime only
    substitutes it when it opted in (--allow-shape-stub).
    """
    if not isinstance(proof, dict):
        proof = {}
    gate = str(proof.get("gate") or "")
    if gate == NGG_SHAPE_GATE or gate.startswith(NGG_SHAPE_GATE):
        return True
    if proof.get("semantic_equivalence") is False:
        return True
    for key in ("marker", "markers", "tags", "flags"):
        value = proof.get(key)
        if isinstance(value, str) and NGG_SHAPE_MARKER in value:
            return True
        if isinstance(value, (list, tuple)) and any(
                isinstance(v, str) and NGG_SHAPE_MARKER in v for v in value):
            return True
    return bool(hlsl and NGG_SHAPE_MARKER in hlsl)


def build_from_shader_dir(directory: Path, shader_dir: Path, dxc: str | None,
                          replace: bool, check_checksum: bool,
                          shape_stub: bool = False):
    code_path = shader_dir / "code.bin"
    if not code_path.is_file():
        return {"written": False, "reason": f"{shader_dir} has no code.bin"}
    code = code_path.read_bytes()
    sha = sha256_bytes(code)
    proof = {}
    proof_path = shader_dir / "translation.json"
    if proof_path.is_file():
        try:
            proof = json.loads(proof_path.read_text(encoding="utf-8"))
        except ValueError as err:
            return {"written": False, "reason": f"translation.json unreadable: {err}"}
    cso = shader_dir / "out.cso"
    hlsl_text = None
    hlsl_path = shader_dir / "out.hlsl"
    if hlsl_path.is_file():
        hlsl_text = hlsl_path.read_text(encoding="utf-8")
    if not shape_stub:
        shape_stub = looks_like_shape_stub(proof, hlsl_text)
    compiled = {"compiled": True, "path": str(cso)} if cso.is_file() else None
    if compiled is None:
        if hlsl_text is None:
            return {"written": False, "reason": f"{shader_dir} has neither out.cso nor out.hlsl"}
        profile = (proof.get("profile") or proof.get("target_profile")
                   or proof.get("dxc_profile"))
        if not profile:
            program = proof.get("program") or ""
            match = re.match(r"^(as|vs|hs|ds|gs|ps|cs|ms)_\d+_\d+", program)
            profile = match.group(0) if match else None
        if not profile:
            return {"written": False, "reason": "translation.json has no profile for dxc"}
        if not dxc:
            return {"written": False, "reason": "dxc not found; cannot compile out.hlsl"}
        compiled = compile_hlsl(dxc, hlsl_text, profile, shader_dir / "out.cso")
        if not compiled["compiled"]:
            return {"written": False, "reason": f"dxc: {compiled['detail']}"}
    dxil = Path(compiled["path"]).read_bytes()
    container = None
    container_path = shader_dir / "container.dxbc"
    if container_path.is_file():
        container = container_path.read_bytes()
    result = write_entry(directory, sha, dxil, None, container, check_checksum,
                         replace, shape_stub=shape_stub)
    result["shader_dir"] = str(shader_dir)
    return result


# ------------------------------------------------------------------ commands
def cmd_build(args) -> int:
    directory = args.cache
    dxc = find_dxc(args.dxc)
    results = []
    for shader_dir in args.shader_dir or ():
        results.append(build_from_shader_dir(directory, shader_dir, dxc,
                                             args.replace, args.checksum,
                                             shape_stub=args.shape_stub))
    if args.cso:
        if not args.code:
            print("--cso needs --code (the native code span)", file=sys.stderr)
            return 2
        code = Path(args.code).read_bytes()
        dxil = Path(args.cso).read_bytes()
        container = Path(args.container).read_bytes() if args.container else None
        results.append(write_entry(directory, sha256_bytes(code), dxil,
                                   args.profile, container,
                                   args.checksum, args.replace,
                                   shape_stub=args.shape_stub))
    if not results:
        print("nothing to build: pass --shader-dir or --cso/--code", file=sys.stderr)
        return 2
    for row in results:
        status = "ok" if row.get("written") else "skip"
        print(f"{status}: {row.get('path') or row.get('reason')}")
    path, manifest = write_manifest(directory)
    print(f"-> {path} ({manifest['counts']['hits']} valid, "
          f"{manifest['counts']['invalid']} invalid)")
    return 0 if all(row.get("written") for row in results) else 1


def cmd_validate(args) -> int:
    scan = scan_cache(args.cache, check_checksum=args.checksum)
    bad = [entry for entry in scan["entries"] if entry["status"] != "hit"]
    for entry in scan["entries"]:
        validation = entry.get("validation") or {}
        marker = "ok" if entry["status"] == "hit" else "INVALID"
        blocking = ",".join(validation.get("blocking_opcodes") or []) or "-"
        shape = " shape-stub" if entry.get("shape_stub") else ""
        print(f"{marker:7} {entry['code_sha256'][:16]} {validation.get('profile') or '?':8} "
              f"{validation.get('bytes') or 0:>7}B blocking={blocking}{shape} "
              f"{entry.get('reason') or ''}".rstrip())
    print(f"{len(scan['entries'])} entries, {len(bad)} invalid")
    if args.strict and bad:
        return 1
    return 0


def _print_lookup(result):
    validation = result.get("validation") or {}
    print(f"{result['status'].upper()} {result['code_sha256']}")
    print(f"  profile: {validation.get('profile')}")
    print(f"  dxil: {validation.get('sha256')} ({validation.get('bytes')} bytes)")
    print(f"  blocking opcodes: {validation.get('blocking_opcodes') or 'none'}")
    print(f"  xbox intrinsics: {validation.get('xbox_intrinsics') or 'none'}")
    print(f"  unknown intrinsics: {validation.get('unknown_intrinsics') or 'none'}")
    if result.get("reason"):
        print(f"  reason: {result['reason']}")


def cmd_lookup(args) -> int:
    scan = scan_cache(args.cache, check_checksum=args.checksum)
    if args.container:
        container = Path(args.container).read_bytes()
        fnv = fnv1a64(container)
        result = scan["by_container"].get(fnv)
        if result is None:
            print(f"MISS container fnv1a64={fnv:016x} "
                  f"md5={md5_bytes(container).hex()} (no .meta entry carries this hash)")
            return 1
        _print_lookup(result)
        return 0 if result["status"] == "hit" else 1
    sha = (args.sha256 or "").lower()
    if not re.fullmatch(r"[0-9a-f]{64}", sha):
        print("--sha256 must be 64 lowercase hex characters", file=sys.stderr)
        return 2
    result = scan["by_hash"].get(sha)
    if result is None:
        print(f"MISS {sha} (no {sha}{CACHE_SUFFIX})")
        return 1
    _print_lookup(result)
    return 0 if result["status"] == "hit" else 1


def cmd_report(args) -> int:
    scan = scan_cache(args.cache, check_checksum=args.checksum)
    requests = []
    if args.requests:
        payload = json.loads(Path(args.requests).read_text(encoding="utf-8"))
        if isinstance(payload, dict):
            payload = payload.get("requests") or []
        for row in payload:
            if isinstance(row, str):
                requests.append({"code_sha256": row.lower()})
            else:
                requests.append({"code_sha256": (row.get("code_sha256") or "").lower(),
                                 "stage": row.get("stage")})
    hits, misses, blocking = [], [], []
    for request in requests:
        entry = scan["by_hash"].get(request["code_sha256"])
        if entry is None:
            misses.append({**request, "reason": "no cache file"})
            continue
        if entry["status"] != "hit":
            misses.append({**request, "reason": entry.get("reason")})
            continue
        if entry.get("shape_stub") and not getattr(args, "allow_shape_stub", False):
            misses.append({**request,
                           "reason": "shape stub (NGG_SHAPE_V1); pass "
                                     "--allow-shape-stub to substitute it"})
            continue
        if request.get("stage") and entry.get("profile") and \
                not entry["profile"].startswith(request["stage"] + "_"):
            misses.append({**request, "reason": f"stage {request['stage']} != "
                                                f"cache profile {entry['profile']}"})
            continue
        ops = (entry.get("validation") or {}).get("blocking_opcodes") or []
        if ops:
            blocking.append({**request, "profile": entry["profile"], "opcodes": ops})
            continue
        hits.append({**request, "profile": entry["profile"],
                     "shape_stub": bool(entry.get("shape_stub")),
                     "dxil_sha256": entry.get("dxil_sha256")})
    report = {
        "schema": SCHEMA + "/report",
        "cache": str(args.cache),
        "requested": len(requests),
        "hits": len(hits),
        "misses": len(misses),
        "blocking": len(blocking),
        "hit_rows": hits,
        "miss_rows": misses,
        "blocking_rows": blocking,
        "entries": scan["entries"] and len(scan["entries"]),
    }
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
        print(f"-> {args.out}")
    print(json.dumps({k: report[k] for k in ("requested", "hits", "misses", "blocking")},
                     indent=1))
    return 0 if not misses and not blocking else 1


def cmd_watch(args) -> int:
    """Poll the directory and print live add/change/remove events."""
    directory = args.cache
    seen = {}
    deadline = time.monotonic() + args.seconds
    events = []
    if args.ready:
        # Tests use this to wait for the process (imports + argparse) to start
        # polling instead of guessing a sleep; it never enters the JSON stream.
        print("ready", file=sys.stderr, flush=True)
    while True:
        current = {}
        for path in cache_paths(directory):
            try:
                stat = path.stat()
            except OSError:
                continue
            current[path.name] = (stat.st_mtime_ns, stat.st_size)
        for name, stamp in current.items():
            if name not in seen:
                events.append({"event": "added", "file": name, "stamp": stamp[0]})
            elif seen[name] != stamp:
                events.append({"event": "changed", "file": name, "stamp": stamp[0]})
        for name in seen:
            if name not in current:
                events.append({"event": "removed", "file": name})
        seen = current
        if time.monotonic() >= deadline:
            break
        time.sleep(args.interval)
    if args.json:
        print(json.dumps(events, indent=1))
    else:
        for event in events:
            print(f"{event['event']:8} {event['file']}")
        print(f"{len(events)} events in {args.seconds}s")
    return 0


def cmd_stats(args) -> int:
    scan = scan_cache(args.cache, check_checksum=args.checksum)
    profiles, blocking, reasons = {}, {}, {}
    for entry in scan["entries"]:
        profile = (entry.get("validation") or {}).get("profile") or "invalid"
        profiles[profile] = profiles.get(profile, 0) + 1
        for op in (entry.get("validation") or {}).get("blocking_opcodes") or []:
            blocking[op] = blocking.get(op, 0) + 1
        if entry["status"] != "hit":
            code = ((entry.get("validation") or {}).get("errors") or [{}])[0].get("code")
            reasons[code or "unknown"] = reasons.get(code or "unknown", 0) + 1
    stats = {"entries": len(scan["entries"]),
             "valid": sum(1 for e in scan["entries"] if e["status"] == "hit"),
             "shape_stubs": sum(1 for e in scan["entries"] if e.get("shape_stub")),
             "profiles": profiles, "blocking_opcodes": blocking,
             "invalid_reasons": reasons}
    print(json.dumps(stats, indent=1))
    return 0


def cmd_layout(args) -> int:
    print(json.dumps({
        "directory": "<cache>",
        "files": {
            "<code_sha256>.dxil": "DXIL container, key = SHA-256 of the native code span",
            "<code_sha256>.meta": f"{META_SIZE}-byte sidecar: SHDXC01, version 1, "
                                  "container FNV-1a 64 + MD5, stage, profile, dxil size",
            "index.json": "audit manifest (never read at runtime)",
        },
        "meta_fields": [
            "magic[8] = SHDXC01\\0", "version u32 = 1", "flags u32",
            "container_fnv1a64 u64", "container_md5[16]", "stage u32",
            "profile_code u32 = (major << 4) | minor", "dxil_bytes u32",
            "reserved u32", "code_sha256[32]", "container_size u64",
        ],
        "meta_flags": {
            "0x1": "container_fnv1a64/md5 are valid (container lookup)",
            "0x2": "the producer validated the DXIL",
            "0x4": "NGG_SHAPE_V1 shape stub; a runtime substitutes it only "
                   "with --allow-shape-stub (SC_FLAG_ALLOW_SHAPE_STUB)",
        },
        "hot_swap": "add/replace/delete <sha>.dxil; call sc_refresh() in shader_cache.c",
    }, indent=1))
    return 0


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    build = sub.add_parser("build", help="compile/validate and store cache entries")
    build.add_argument("--cache", type=Path, required=True)
    build.add_argument("--shader-dir", type=Path, action="append", default=[])
    build.add_argument("--cso", type=Path)
    build.add_argument("--code", type=Path)
    build.add_argument("--container", type=Path,
                       help="shipped DXBC container for the FNV-1a/MD5 sidecar")
    build.add_argument("--profile", default=None)
    build.add_argument("--dxc", default=None)
    build.add_argument("--replace", action="store_true")
    build.add_argument("--checksum", action="store_true",
                       help="record the DXBC offset-4 field (report only)")
    build.add_argument("--shape-stub", action="store_true",
                       help="mark the entry as the NGG_SHAPE_V1 shape fallback "
                            "(a runtime only substitutes it with --allow-shape-stub)")
    build.set_defaults(func=cmd_build)

    validate = sub.add_parser("validate", help="validate every cache entry")
    validate.add_argument("--cache", type=Path, required=True)
    validate.add_argument("--strict", action="store_true")
    validate.add_argument("--checksum", action="store_true",
                          help="record the DXBC offset-4 field (report only)")
    validate.set_defaults(func=cmd_validate)

    lookup = sub.add_parser("lookup", help="look up one entry by code SHA or container")
    lookup.add_argument("--cache", type=Path, required=True)
    lookup.add_argument("--sha256", default=None)
    lookup.add_argument("--container", type=Path, default=None)
    lookup.add_argument("--checksum", action="store_true")
    lookup.set_defaults(func=cmd_lookup)

    report = sub.add_parser("report", help="hit/miss/blocking report for requests")
    report.add_argument("--cache", type=Path, required=True)
    report.add_argument("--requests", type=Path)
    report.add_argument("--out", type=Path)
    report.add_argument("--checksum", action="store_true")
    report.add_argument("--allow-shape-stub", action="store_true",
                        help="count an NGG_SHAPE_V1 shape stub as a hit")
    report.set_defaults(func=cmd_report)

    watch = sub.add_parser("watch", help="print live add/change/remove events")
    watch.add_argument("--cache", type=Path, required=True)
    watch.add_argument("--seconds", type=float, default=5.0)
    watch.add_argument("--interval", type=float, default=0.05)
    watch.add_argument("--json", action="store_true")
    watch.add_argument("--ready", action="store_true",
                       help="print 'ready' on stderr once polling has started")
    watch.set_defaults(func=cmd_watch)

    stats = sub.add_parser("stats", help="cache statistics")
    stats.add_argument("--cache", type=Path, required=True)
    stats.add_argument("--checksum", action="store_true")
    stats.set_defaults(func=cmd_stats)

    layout = sub.add_parser("layout", help="print the on-disk layout")
    layout.set_defaults(func=cmd_layout)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
