"""Synthetic XDAT/FSSM containers for the full-span gate tests.

No game data and no binary fixtures are stored: every container is built in
memory from the format facts already used by the read-only extractor
(``tools/shader-audit/xdat_audit.py``) and by the local opcode table.  The
builder exists so the span-boundary, duplicate-span and truncation cases can be
tested without the retail archive.
"""
from __future__ import annotations

import struct
import zlib

# Instruction words used by the fixtures (public gfx1013 encodings).
S_INST_PREFETCH = 0xBFA00003          # required first word of an FSSM code span
S_NOP0 = 0xBF800000
S_ENDPGM = 0xBF810000
S_CODE_END = 0xBF9F0000
S_AND_SAVEEXEC_B64_EXEC = (0x17D << 23) | (126 << 16) | (0x24 << 8) | 126
S_MOV_B32_EXEC_HI = (0x17D << 23) | (127 << 16) | (0x03 << 8) | 0   # s_mov_b32 exec_hi, s0

# Words that stop a full-span decode.  Each one was checked against LLVM 17
# gfx1013 (``llvm-mc --disassemble``): LLVM prints <unknown> for all of them.
S_SOPC_OP1C = 0xBF1C5B29              # SOPC opcode 0x1c: no gfx1013 instruction
S_UNKNOWN_WORD = 0xFFFFFFFF           # no encoding class at all
S_VOP2_BAD_OPERAND = 0x3F2978D5       # v_mac_f32 with source code 0xd5 (illegal)
S_VOP2_ILLEGAL_ZERO = 0x00000000      # VOP2 opcode 0, all operands zero: v_illegal
S_VOP2_ILLEGAL_OPERANDS = 0x00000020  # VOP2 opcode 0 with operands: <unknown>
# Legal gfx10 special sources the compute subset never needed.
S_VOP2_SHARED_BASE = 0x3E9C3AEB       # v_mac_f32_e32 v78, src_shared_base, v29
S_VOP2_SHARED_LIMIT = 0x3F7EA0EC      # v_mac_f32_e32 v191, src_shared_limit, v80
S_SOP1_LDS_DIRECT = 0xBEFE47FE        # s_andn2_wrexec_b32 exec_lo, src_lds_direct
S_SOP1_TTMP0 = (0x17D << 23) | (0x03 << 8) | 108   # s_mov_b32 s0, ttmp0
S_VOP2_LITERAL_SRC = 0x060002FF       # v_add_f32_e32 with a literal source (0xff)
# DPP shapes: legal DPP16, reserved control bits, and DPP on an immediate form.
# LLVM prints <unknown> for the last two.
S_VOP2_DPP_LEGAL = (0x3C0204FA, 0x00008B05)      # v_xnor_b32_dpp v1, v5, v2 ...
S_VOP2_DPP_RESERVED = (0x3D02A0FA, 0x3F2E8B5D)   # DPP16 w1 bits 23:20 set
S_VOP2_DPP_IMMEDIATE = (0x40EF8AE9, 0xBDD5FC3B)  # v_madmk_f32 has no DPP form
# v_mac_f32_sdwa: the accumulate ops have no SDWA form on gfx10 (<unknown>).
S_VOP2_SDWA_NO_FORM = 0x3F6EF6F9

FINGERPRINT = bytes(range(16))
REGION_OFFSET = 0x100
REGION_HEADER_BYTES = 16
SPAN_PREFIX = bytes(b"\x00\x00\x80\xd5" + b"\x00" * 8) * 2
TRAILER_BYTES = 16
PART_HEADER_BYTES = 24          # DXIL program header before the XDAT payload
XDAT_HEADER_BYTES = 12          # 'XDAT', count, reserved
DESCRIPTOR_BYTES = 12
DXBC_HEADER_BYTES = 32
ABSENT_OFFSET = 0xDEADBEEFDEADBEEF


def words(*values: int) -> bytes:
    return b"".join(struct.pack("<I", v) for v in values)


def code_span(*body: int, padding_words: int = 0, first: int = S_INST_PREFETCH) -> bytes:
    """One native code span: required first word, body, s_code_end padding."""
    return (words(first, *body)
            + words(*([S_CODE_END] * padding_words)))


def _fssm(span: bytes, following: int | None = None) -> bytes:
    region = REGION_OFFSET
    # 16-byte region header, 24-byte console prefix, then the instructions.
    size = REGION_HEADER_BYTES + len(SPAN_PREFIX) + len(span)
    if size % 4:
        raise ValueError("span must be a whole number of dwords")
    declared = region + size
    buf = bytearray(region)
    buf[0:4] = b"FSSM"
    struct.pack_into("<I", buf, 4, 0x101)
    struct.pack_into("<I", buf, 8, declared)
    struct.pack_into("<QQ", buf, 0xC0, region, size)
    struct.pack_into("<Q", buf, 0xE8,
                     declared if following is None else following)
    body = b"\x00" * REGION_HEADER_BYTES + SPAN_PREFIX + span
    out = bytes(buf) + body + b"\x00" * TRAILER_BYTES
    if len(out) != declared + TRAILER_BYTES:
        raise AssertionError("synthetic FSSM length mismatch")
    return out


def _xbch(span: bytes, following: int | None = None) -> bytes:
    fssm = _fssm(span, following)
    packed = zlib.compress(fssm, 9)
    return b"XBCH" + struct.pack("<IQQ", 3, len(packed), len(fssm)) + packed


def build_container(spans, *, stage: int = 1, following: int | None = None,
                    final_length: int = 28) -> bytes:
    """Build a raw DXBC/XDAT container holding one or two XBCH programs.

    ``stage`` is the DXBC program version stage nibble (1 = vertex).
    ``following`` overrides the FSSM ``following`` pointer (span-boundary
    negative control).  ``final_length`` overrides the trailing descriptor
    length (boundary negative control).
    """
    if not 1 <= len(spans) <= 2:
        raise ValueError("an XDAT container carries one or two programs")
    count = 2 + len(spans)                    # fingerprint + programs + final
    if count not in (3, 4):
        raise ValueError("unsupported descriptor count")

    items = [(0x12, FINGERPRINT)]
    items += [(0x0D, _xbch(span, following)) for span in spans]
    # The trailing descriptor's last four bytes are the container's NOBC marker.
    items += [(0x07, b"\x00" * (final_length - 4) + b"NOBC")]

    # A descriptor table first, then the payloads back to back, dword aligned.
    # Offsets are relative to the start of the DXIL part data.
    table_at = PART_HEADER_BYTES + XDAT_HEADER_BYTES
    payload_at = table_at + len(items) * DESCRIPTOR_BYTES
    table = bytearray()
    payload = bytearray()
    for tag, blob in items:
        table += struct.pack("<III", tag, payload_at, len(blob))
        payload += blob
        pad = (-len(payload)) % 4
        payload += b"\x00" * pad
        payload_at += len(blob) + pad

    part = bytearray()
    part += struct.pack("<II", (stage << 16) | (6 << 4) | 6, 0)  # version, words
    part += b"DXIL" + struct.pack("<I", 0)
    part += struct.pack("<II", 0, 4)  # bitcode_offset, bitcode_size
    part += b"XDAT" + struct.pack("<II", count, 0)
    part += table
    part += payload
    length = len(part)
    if length % 4:
        raise ValueError("DXIL part must be dword aligned")
    struct.pack_into("<I", part, 4, length // 4)
    struct.pack_into("<I", part, 16, length - 12)

    part_offset = DXBC_HEADER_BYTES + 4
    size = part_offset + 8 + length
    out = bytearray(DXBC_HEADER_BYTES + 4)
    out[0:4] = b"DXBC"
    struct.pack_into("<HHII", out, 20, 1, 0, size, 1)
    struct.pack_into("<I", out, 32, part_offset)
    out += b"DXIL" + struct.pack("<I", length) + part
    if len(out) != size:
        raise AssertionError("synthetic DXBC length mismatch")
    return bytes(out)


TAG = b"_Wrapped\0\x32"
WRAPPER_WORD = 0x000DDCE7
FOOTER_BYTES = 12


def wrap_record(container: bytes) -> bytes:
    """Wrap a raw DXBC container the way the package archive stores it.

    ``stored`` counts the raw DEFLATE stream plus the 12-byte footer, which is
    what the extractor's ``inflate`` expects to find in ``unused_data``.
    """
    stream = zlib.compressobj(9, zlib.DEFLATED, -15)
    packed = stream.compress(container) + stream.flush()
    stored = len(packed) + FOOTER_BYTES
    header = TAG + struct.pack("<4I", stored, WRAPPER_WORD, stored,
                               len(container))
    return header + packed + b"\x00" * FOOTER_BYTES


def build_archive(containers) -> tuple[bytes, list]:
    """Concatenate wrapped containers; return the blob and payload offsets."""
    blob = bytearray()
    offsets = []
    for container in containers:
        while len(blob) % 4:
            blob += b"\x00"
        record = wrap_record(container)
        offsets.append(len(blob) + len(TAG) + 16)
        blob += record
    return bytes(blob), offsets

