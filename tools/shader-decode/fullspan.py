"""Full-span native decode gate for indexed gfx1013 shader containers.

    python fullspan.py --archive <shaders.rpf> --programs <programs.tsv>
                       --out-dir <extract/shader-decode-YYYY-MM-DD/full-span>
                       [--jobs N] [--limit N] [--no-llvm] [--spans DIR]

The existing census stops at the first ``s_endpgm``.  This gate asks a
different question for **every indexed container**:

  * what is the stage and the wave size (with the evidence used),
  * where are the span boundaries (FSSM region -> declared span end),
  * how many entries does the container carry, and do any entries duplicate a
    span inside the same container,
  * where is the first ``s_endpgm``,
  * does the decoder consume the **whole** declared native span, or exactly
    which trailing bytes stop it,
  * does LLVM's gfx1013 MC disassembler agree over that whole span.

A span is the instruction region of one XBCH program inside an XDAT container:
``FSSM[region + 40 : region + region_bytes]`` (16-byte region header plus a
24-byte console prefix precede the first instruction).  The extractor trims
trailing ``s_code_end`` padding words from the declared end; those words are
reported as ``span_padding_bytes`` and are not part of the hashed code span.

A refusal is named exactly, and its remainder is classified against LLVM:

``illegal-word``  the word has no gfx1013 instruction (LLVM prints ``<unknown>``
                  for the same word at the same offset)
``decode-gap``    LLVM decodes the word but this decoder does not model it
``truncated``     the span ends inside an instruction, or between dwords
``unterminated``  the bytes decode but the run never reaches an ``s_endpgm``

The remainder after the refusal (or after the last ``s_endpgm`` for an
unterminated run) is then reported as ``data`` (LLVM cannot decode its first
word either, so it is not an instruction stream), ``code`` (LLVM decodes it),
``padding`` (only ``s_code_end`` words) or ``truncated``.

Nothing here executes retail code, and no shader bytes are written under
``tools/``: generated spans, summaries and per-container records live under
``--out-dir`` (inside ``extract/``).
"""
from __future__ import annotations

import argparse
import collections
import csv
import hashlib
import json
import mmap
import multiprocessing as mp
import os
import struct
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2_full as dec  # noqa: E402
from xdat_audit import TAG, parse_record  # noqa: E402

STAGES = ("vs", "ps", "cs", "gs", "hs", "ds", "ms")
STAGE_NAMES = {"vs": "vertex", "ps": "pixel", "cs": "compute", "gs": "geometry",
               "hs": "hull", "ds": "domain", "ms": "mesh"}
DATE = "2026-11-23"

# FSSM: 16-byte region header + 24-byte console prefix before the first word.
SPAN_PREFIX_BYTES = 40
ENDPGM_WORD = 0xBF810000
CODE_END_WORD = 0xBF9F0000

# Public GFX10 wave64 evidence.  A 64-lane wave needs the high EXEC/VCC half, so
# these instructions are only emitted by wave64 code; ``v_mbcnt_hi_u32_b32``
# counts lanes 32..63.  Mesh (``ms``) is wave64 by stage on this target.
WAVE64_EXEC_DST = ("s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
                   "s_and_b64", "s_or_b64", "s_xor_b64", "s_mov_b64")
WAVE64_EXEC_HI = 127
WAVE64_VCC_EXEC = (106, 126)


# --------------------------------------------------------------- span decode
@dataclass
class Segment:
    """One contiguous instruction run that ends with ``s_endpgm``."""
    start: int
    end: int
    instructions: list

    def as_dict(self) -> dict:
        return {"start": hex(self.start), "end": hex(self.end),
                "bytes": self.end - self.start,
                "instructions": len(self.instructions),
                "terminator": self.instructions[-1].name if self.instructions else None}


@dataclass
class SpanDecode:
    code_bytes: int
    declared_span_bytes: int
    padding_bytes: int
    segments: list = field(default_factory=list)
    partial: Segment | None = None
    first_endpgm_offset: int | None = None
    consumed: int = 0
    status: str = "refused"
    reason: str | None = None
    refusal: dict | None = None
    tail_class: str = "none"
    entry_instructions: int = 0

    @property
    def instructions(self) -> int:
        return sum(len(s.instructions) for s in self.segments)

    @property
    def partial_instructions(self) -> int:
        return len(self.partial.instructions) if self.partial else 0

    @property
    def trailing_bytes(self) -> int:
        if self.first_endpgm_offset is None:
            return 0
        first = self.segments[0].end if self.segments else 0
        return self.code_bytes - first

    def iter_instructions(self):
        for seg in self.segments:
            for ins in seg.instructions:
                yield seg.start + ins.offset, ins
        if self.partial is not None:
            for ins in self.partial.instructions:
                yield self.partial.start + ins.offset, ins

    def as_dict(self) -> dict:
        return {
            "status": self.status,
            "code_bytes": self.code_bytes,
            "declared_span_bytes": self.declared_span_bytes,
            "span_padding_bytes": self.padding_bytes,
            "consumed_bytes": self.consumed,
            "instructions": self.instructions,
            "partial_instructions": self.partial_instructions,
            "entry_instructions": self.entry_instructions,
            "first_endpgm_offset": (hex(self.first_endpgm_offset)
                                    if self.first_endpgm_offset is not None else None),
            "segments": [s.as_dict() for s in self.segments],
            "partial_segment": self.partial.as_dict() if self.partial else None,
            "trailing_bytes_after_first_endpgm": self.trailing_bytes,
            "tail_class": self.tail_class,
            "reason": self.reason,
            "refusal": self.refusal,
        }


def _word_bytes(code, offset):
    return (int.from_bytes(code[offset:offset + 4], "little")
            if offset + 4 <= len(code) else None)


# A refusal is named by what stopped the decode, not by "unsupported":
#   illegal-word  the word has no gfx1013 instruction (LLVM prints <unknown>)
#   decode-gap    the word decodes in LLVM but this decoder does not model it
#   truncated     the span ends inside an instruction (or between dwords)
#   unterminated  the bytes decode but the run never reaches an s_endpgm
#   span-boundary the declared span itself is inconsistent (padding/alignment)
REFUSAL_ILLEGAL = "illegal-word"
REFUSAL_GAP = "decode-gap"
REFUSAL_TRUNCATED = "truncated"
REFUSAL_UNTERMINATED = "unterminated"
REFUSAL_BOUNDARY = "span-boundary"


def _refusal_reason(offset: int, code: bytes, kind: str, shape: str,
                    detail: str = "") -> str:
    remaining = len(code) - offset
    word = _word_bytes(code, offset)
    if kind == REFUSAL_UNTERMINATED:
        return (f"no s_endpgm in the remaining {remaining} byte(s) from +0x{offset:x}"
                f"{' ' + detail if detail else ''}")
    if kind == REFUSAL_TRUNCATED:
        return (f"truncated instruction at +0x{offset:x}; {remaining} byte(s)"
                " not decoded")
    if kind == REFUSAL_BOUNDARY:
        return detail or f"declared span is inconsistent at +0x{offset:x}"
    head = (f"word 0x{word:08x} at +0x{offset:x} has no gfx1013 instruction"
            f" ({shape})" if word is not None
            else f"truncated word at +0x{offset:x} ({shape})")
    return f"{head}{'; ' + detail if detail else ''}; {remaining} byte(s) not decoded"


def _refusal_from(exc, offset: int, code: bytes) -> tuple:
    """Name one ``Unsupported``/``Illegal`` as a refusal (kind, shape, detail)."""
    if exc.enc == "stream":
        return REFUSAL_UNTERMINATED, "no s_endpgm", ""
    if exc.enc == "truncated" or "truncated" in str(exc).lower():
        # The span ends inside the instruction (a missing literal, address or
        # control word); the encoding itself is fine.
        shape = ("truncated instruction" if exc.enc == "truncated"
                 else f"{exc.enc} op 0x{exc.op:x}")
        return REFUSAL_TRUNCATED, shape, str(exc).split(":", 1)[-1].strip()
    shape = getattr(exc, "shape", None) or f"{exc.enc} op 0x{exc.op:x}"
    detail = getattr(exc, "detail", "") or str(exc).split(":", 1)[-1].strip()
    if isinstance(exc, dec.Illegal):
        return REFUSAL_ILLEGAL, shape, detail
    return REFUSAL_GAP, shape, detail


def _decoded_prefix(code: bytes, start: int, end: int) -> Segment | None:
    """Re-decode an already accepted prefix so a refusal can report it."""
    if end <= start:
        return None
    try:
        insts = dec.decode(code[start:end], require_endpgm=False)
    except dec.Unsupported:
        return None
    return Segment(start, end, insts) if insts else None


def decode_full_span(code: bytes, padding_bytes: int = 0) -> SpanDecode:
    """Decode ``code`` segment by segment until the span end or a refusal.

    A segment is decoded from the current offset up to and including its
    ``s_endpgm``; the next segment starts immediately after that word.  The
    span is ``complete`` only when every byte was consumed, every segment ends
    with ``s_endpgm`` and the last segment ends exactly at ``len(code)``.
    """
    declared = len(code) + padding_bytes
    span = SpanDecode(code_bytes=len(code), declared_span_bytes=declared,
                      padding_bytes=padding_bytes)
    if padding_bytes < 0 or padding_bytes % 4:
        span.reason = (f"declared span is {padding_bytes} byte(s) larger than the code span;"
                       " not a whole number of s_code_end dwords")
        span.refusal = {"offset": hex(len(code)), "remaining_bytes": padding_bytes,
                        "kind": REFUSAL_BOUNDARY,
                        "decoder": "boundary",
                        "detail": span.reason}
        span.tail_class = "boundary-invalid"
        return span
    if len(code) % 4:
        off = len(code) - len(code) % 4
        span.reason = (f"code span is {len(code)} bytes, not a whole number of dwords"
                       f" ({len(code) % 4} trailing byte(s) from +0x{off:x})")
        span.refusal = {"offset": hex(off), "remaining_bytes": len(code) % 4,
                        "kind": REFUSAL_TRUNCATED, "decoder": "truncated",
                        "detail": "span is not a whole number of dwords",
                        "tail": "truncated"}
        span.consumed = off
        span.tail_class = "truncated"
        return span

    pos = 0
    while pos < len(code):
        try:
            insts = dec.decode(code[pos:], require_endpgm=False)
        except dec.Unsupported as exc:
            off = pos + exc.offset
            kind, shape, detail = _refusal_from(exc, off, code)
            span.partial = _decoded_prefix(code, pos, off)
            span.reason = _refusal_reason(off, code, kind, shape, detail)
            span.refusal = {
                "offset": hex(off),
                "word": (hex(_word_bytes(code, off))
                         if _word_bytes(code, off) is not None else None),
                "enc": exc.enc,
                "op": hex(exc.op),
                "shape": shape,
                "kind": kind,
                "decoder": ("illegal" if isinstance(exc, dec.Illegal)
                            else "truncated" if kind == REFUSAL_TRUNCATED
                            else "unterminated" if kind == REFUSAL_UNTERMINATED
                            else "unmodelled"),
                "detail": detail,
                "remaining_bytes": len(code) - off,
                "instructions_before": span.partial_instructions,
                "llvm": None,
                "tail": ("truncated" if kind in (REFUSAL_TRUNCATED,
                                                 REFUSAL_BOUNDARY) else None),
            }
            span.consumed = off
            span.tail_class = ("refused-after-entry" if span.first_endpgm_offset is not None
                               else "entry-refused")
            return span
        except struct.error as exc:  # pragma: no cover - defensive
            span.partial = _decoded_prefix(code, pos, pos)
            span.reason = f"truncated instruction at +0x{pos:x}: {exc}"
            span.refusal = {"offset": hex(pos), "remaining_bytes": len(code) - pos,
                            "kind": REFUSAL_TRUNCATED, "decoder": "truncated",
                            "detail": str(exc), "tail": "truncated"}
            span.consumed = pos
            span.tail_class = "truncated"
            return span

        if not insts or insts[-1].name != "s_endpgm":
            end = pos + (insts[-1].offset + insts[-1].size if insts else 0)
            span.partial = Segment(pos, end, insts)
            span.reason = (f"no terminating s_endpgm in {end - pos} byte(s) from +0x{pos:x}"
                           f" ({len(insts)} instruction(s) decoded)")
            span.refusal = {"offset": hex(end), "remaining_bytes": len(code) - end,
                            "instructions_before": len(insts),
                            "kind": REFUSAL_UNTERMINATED, "decoder": "unterminated",
                            "shape": "no s_endpgm", "detail": "",
                            "tail_start": hex(pos), "llvm": None, "tail": None}
            span.consumed = end
            span.tail_class = ("refused-after-entry" if span.first_endpgm_offset is not None
                               else "entry-refused")
            return span

        end = pos + insts[-1].offset + insts[-1].size
        seg = Segment(pos, end, insts)
        span.segments.append(seg)
        if span.first_endpgm_offset is None:
            span.first_endpgm_offset = pos + insts[-1].offset
            span.entry_instructions = len(insts)
        pos = end

    span.consumed = pos
    span.status = "complete"
    span.tail_class = "none" if len(span.segments) == 1 else "trailing-segment"
    return span



# ------------------------------------------------------------------ wave size
def wave_markers(instructions) -> list:
    """GFX10 wave64 evidence in one instruction stream (deduplicated)."""
    found = []
    for ins in instructions:
        if ins.name in WAVE64_EXEC_DST and ins.dst and ins.dst[0] == "special" \
                and ins.dst[1] in WAVE64_VCC_EXEC:
            found.append(ins.name)
        elif ins.name == "v_mbcnt_hi_u32_b32":
            found.append(ins.name)
        elif ins.name == "s_mov_b32" and ins.dst and ins.dst[0] == "special" \
                and ins.dst[1] == WAVE64_EXEC_HI:
            found.append("s_mov_b32 exec_hi")
    return sorted(set(found))


def wave_size(markers: list, stage: str) -> dict:
    """Container wave size from markers, with the stage rule as a fallback."""
    if markers:
        return {"wave_size": 64, "wave64": True, "source": "marker",
                "markers": markers}
    if stage == "ms":
        return {"wave_size": 64, "wave64": True, "source": "stage",
                "markers": [], "note": "mesh stage is wave64 on gfx1013"}
    return {"wave_size": 32, "wave64": False, "source": "default", "markers": []}


# ------------------------------------------------------------ LLVM agreement
def normalize(text: str) -> str:
    """Instruction text without LLVM's trailing annotations.

    LLVM appends diagnostics to some lines (``; Warning: ...`` or an inline
    ``/*Invalid register, ...*/``); those annotate the decode, they are not
    part of it, so both forms are dropped before comparing.
    """
    text = " ".join(text.split(" ;")[0].split())
    while "/*" in text and "*/" in text:
        head, _, rest = text.partition("/*")
        text = (head + rest.partition("*/")[2]).strip()
    return text


def _word_at(code, offset: int):
    return hex(int.from_bytes(code[offset:offset + 4], "little"))         if code is not None and offset + 4 <= len(code) else None


def compare_llvm(span: SpanDecode, listing, code: bytes | None = None) -> dict:
    """Compare a full-span decode with an LLVM listing that carries offsets.

    ``listing`` is ``[(offset, size, text)]`` over the whole code span, as
    produced by ``llvm_mc.LLVMDisassembler.disassemble``.  The comparison is
    exact for every instruction we decoded, and for a refusal it also checks
    that LLVM cannot decode the same word (``<unknown>``).
    """
    by_offset = {pos: (size, text) for pos, size, text in listing}
    out = {"status": "agreed", "instructions": 0, "llvm_instructions": len(listing),
           "llvm_unknown": sum(1 for _, _, t in listing if t == "<unknown>"),
           "first_mismatch": None, "boundary": None}
    for off, ins in span.iter_instructions():
        out["instructions"] += 1
        hit = by_offset.get(off)
        if hit is None:
            out["status"] = "mismatch"
            out["first_mismatch"] = {"offset": hex(off), "word": _word_at(code, off),
                                     "ours": ins.text(), "llvm": None,
                                     "kind": "missing-llvm-instruction"}
            return out
        if normalize(hit[1]) != normalize(ins.text()):
            out["status"] = "mismatch"
            out["first_mismatch"] = {"offset": hex(off), "word": _word_at(code, off),
                                     "ours": ins.text(), "llvm": hit[1],
                                     "kind": "text"}
            return out
    if span.status != "complete":
        off = int(span.refusal["offset"], 16)
        hit = by_offset.get(off)
        if hit is None or hit[1] == "<unknown>":
            out["boundary"] = {"offset": hex(off), "llvm": hit[1] if hit else None,
                               "kind": "llvm-cannot-decode"}
        else:
            out["status"] = "mismatch"
            out["first_mismatch"] = {"offset": hex(off), "word": _word_at(code, off),
                                     "ours": None, "llvm": hit[1],
                                     "kind": "llvm-decodes-refused-word"}
        return out
    # complete: the two instruction streams must cover the same byte span
    covered = sum(size for _, size, _ in listing)
    if covered != span.code_bytes:
        out["status"] = "mismatch"
        out["first_mismatch"] = {"offset": hex(span.code_bytes),
                                 "ours": f"{span.code_bytes} bytes",
                                 "llvm": f"{covered} bytes", "kind": "span-length"}
    return out


# ------------------------------------------------------------ tail evidence
def _listing_at(listing, offset):
    """LLVM's text for the instruction starting at ``offset`` (None if absent)."""
    if listing is None:
        return None
    for pos, _size, text in listing:
        if pos == offset:
            return text
        if pos > offset:
            break
    return None


def _is_padding(code: bytes, start: int) -> bool:
    """True when every dword from ``start`` is an ``s_code_end`` padding word."""
    if start >= len(code):
        return False
    for off in range(start, len(code), 4):
        if _word_bytes(code, off) != CODE_END_WORD:
            return False
    return True


def classify_tail(span: SpanDecode, listing, code: bytes) -> str:
    """Decide what the undecoded remainder of a refused span is.

    ``data``      LLVM cannot decode the first tail word either, so the bytes
                  after the last ``s_endpgm`` are not an instruction stream
    ``code``      LLVM decodes the first tail word: the tail is instruction
                  shaped, so the refusal is a decode gap or a cut instruction
    ``padding``   every remaining dword is an ``s_code_end`` word
    ``truncated`` the span itself stops inside an instruction (or a dword)
    ``unknown``   no LLVM listing to decide with

    The refusal's ``kind`` is confirmed at the same time: a word LLVM also
    rejects is ``illegal-word``; a word LLVM decodes is a ``decode-gap`` (the
    only refusals that are this decoder's own blind spot).
    """
    refusal = span.refusal or {}
    kind = refusal.get("kind")
    if span.status == "complete":
        return "none"
    if kind in (REFUSAL_TRUNCATED, REFUSAL_BOUNDARY):
        refusal["tail"] = "truncated"
        return "truncated"
    off = int(refusal["offset"], 16)
    probe = off
    if kind == REFUSAL_UNTERMINATED:
        probe = int(refusal.get("tail_start") or refusal["offset"], 16)
    if _is_padding(code, probe):
        refusal["tail"] = "padding"
        return "padding"
    verdict = _listing_at(listing, probe)
    refusal["llvm"] = verdict
    refusal["llvm_offset"] = hex(probe)
    if verdict is None:
        tail = "unknown"
    elif verdict == "<unknown>":
        tail = "data"
        if kind in (REFUSAL_ILLEGAL, REFUSAL_GAP):
            refusal["kind"] = REFUSAL_ILLEGAL
    else:
        tail = "code"
        if kind in (REFUSAL_ILLEGAL, REFUSAL_GAP):
            refusal["kind"] = REFUSAL_GAP
    refusal["tail"] = tail
    return tail


TAIL_SCAN_DWORDS = 512


def tail_word_shapes(span: SpanDecode, listing, code: bytes) -> dict:
    """Shape histogram of the words in a data tail that LLVM cannot decode.

    This keeps the inventory of *every* non-instruction shape inside the tail,
    not just the first one that stopped the decode, so the exact names
    (``SOPC op 0x1c``, ``operand 0xd5``, ...) stay visible even when an
    earlier word is what refused the span.  Dword granularity, first
    ``TAIL_SCAN_DWORDS`` words only.
    """
    refusal = span.refusal or {}
    if refusal.get("tail") != "data":
        return {}
    start = int(refusal.get("llvm_offset") or refusal["offset"], 16)
    unknown = {pos for pos, _size, text in (listing or []) if text == "<unknown>"}
    shapes = collections.Counter()
    for n, off in enumerate(range(start, len(code) - 3, 4)):
        if n >= TAIL_SCAN_DWORDS:
            break
        if off not in unknown:
            continue
        shapes[dec.shape_of(code[off:off + 12]) or "decodes here, LLVM <unknown>"] += 1
    return dict(shapes)


# ------------------------------------------------------------ container facts
@dataclass
class Entry:
    variant_index: int
    sha: str
    code_offset: int
    code_bytes: int
    region_offset: int
    region_bytes: int

    @property
    def padding_bytes(self) -> int:
        return self.region_bytes - SPAN_PREFIX_BYTES - self.code_bytes


@dataclass
class Container:
    offset: int
    profile: str
    descriptor_count: int
    fingerprint: str
    region_offset: int
    region_bytes: int
    entries: list = field(default_factory=list)
    index_verified: bool = True
    problems: list = field(default_factory=list)

    @property
    def stage(self) -> str:
        return self.profile.split("_")[0]


def _index_rows(programs: Path):
    """Group ``programs.tsv`` rows by container offset, in index order."""
    grouped = collections.OrderedDict()
    with programs.open(encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            grouped.setdefault(row["payload_offset"], []).append(row)
    return grouped


def read_containers(archive: Path, programs: Path, spans: Path | None = None,
                    limit: int = 0):
    """Parse every indexed container and (optionally) cache unique code spans.

    The archive is opened read-only.  Each container's FSSM region/size and
    entry spans are read from the container itself, then checked against the
    index rows; a disagreement is recorded on the container instead of being
    silently accepted.
    """
    grouped = _index_rows(programs)
    offsets = list(grouped)
    if limit:
        offsets = offsets[:limit]
    containers = []
    unique = {}
    with archive.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for payload in offsets:
            rows = grouped[payload]
            off = int(payload, 16)
            tag = off - 16 - len(TAG)
            try:
                _, (profile, count, fingerprint, progs) = parse_record(data, tag)
            except Exception as exc:  # noqa: BLE001 - recorded, not swallowed
                containers.append(Container(
                    offset=off, profile=rows[0]["profile"], descriptor_count=0,
                    fingerprint="", region_offset=0, region_bytes=0,
                    index_verified=False,
                    problems=[f"container parse failed: {type(exc).__name__}: {exc}"]))
                continue
            first = progs[0]
            container = Container(offset=off, profile=profile,
                                  descriptor_count=count, fingerprint=fingerprint,
                                  region_offset=first.region_offset,
                                  region_bytes=first.region_bytes)
            by_variant = {int(r["variant_index"]): r for r in rows}
            if len(by_variant) != len(rows):
                container.index_verified = False
                container.problems.append("duplicate variant_index in index rows")
            if len(rows) != len(progs):
                container.index_verified = False
                container.problems.append(
                    f"index has {len(rows)} row(s), container has {len(progs)} program(s)")
            if count != int(rows[0]["xdat_descriptor_count"]):
                container.index_verified = False
                container.problems.append(
                    f"descriptor count {count} != index {rows[0]['xdat_descriptor_count']}")
            if fingerprint != rows[0]["xdat_fingerprint"]:
                container.index_verified = False
                container.problems.append("fingerprint differs from index")
            for i, prog in enumerate(progs):
                sha = hashlib.sha256(prog.code).hexdigest()
                entry = Entry(variant_index=i, sha=sha,
                              code_offset=prog.region_offset + SPAN_PREFIX_BYTES,
                              code_bytes=len(prog.code),
                              region_offset=prog.region_offset,
                              region_bytes=prog.region_bytes)
                container.entries.append(entry)
                unique.setdefault(sha, prog.code)
                row = by_variant.get(i)
                if row is None:
                    container.index_verified = False
                    container.problems.append(f"variant {i} missing from index")
                    continue
                # programs.tsv stores offsets in hex and byte counts in decimal.
                checks = (
                    ("code_sha256", sha, row["code_sha256"], str, str),
                    ("code_bytes", len(prog.code), row["code_bytes"], int, str),
                    ("fssm_region_offset", prog.region_offset,
                     row["fssm_region_offset"], lambda s: int(s, 16), hex),
                    ("fssm_region_bytes", prog.region_bytes,
                     row["fssm_region_bytes"], lambda s: int(s, 0), str),
                    ("fssm_code_offset", prog.region_offset + SPAN_PREFIX_BYTES,
                     row["fssm_code_offset"], lambda s: int(s, 16), hex),
                )
                for key, have, want, parse_want, fmt_have in checks:
                    try:
                        same = parse_want(want) == have
                    except (TypeError, ValueError):
                        same = False
                    if not same:
                        container.index_verified = False
                        container.problems.append(
                            f"variant {i} {key}: index {want} != container {fmt_have(have)}")
            containers.append(container)
    if spans is not None:
        spans.mkdir(parents=True, exist_ok=True)
        for sha, code in unique.items():
            target = spans / f"{sha}.bin"
            if not target.exists():
                target.write_bytes(code)
    return containers, unique


# ------------------------------------------------------------------- workers
_LLVM = None
_SPANS = None


def _init_worker(spans: str, use_llvm: bool):
    global _LLVM, _SPANS
    _SPANS = Path(spans)
    _LLVM = None
    if use_llvm:
        try:
            from llvm_mc import LLVMDisassembler
            _LLVM = LLVMDisassembler()
        except Exception:  # noqa: BLE001 - reported per program as unavailable
            _LLVM = None


def _analyze(sha: str) -> dict:
    code = (_SPANS / f"{sha}.bin").read_bytes()
    span = decode_full_span(code)
    markers = wave_markers(span.segments[0].instructions) if span.segments else []
    rec = span.as_dict()
    rec["sha"] = sha
    rec["wave_markers"] = markers
    listing = None
    if _LLVM is None:
        rec["llvm"] = {"status": "unavailable"}
    else:
        try:
            listing = _LLVM.disassemble(code)
        except Exception as exc:  # noqa: BLE001
            rec["llvm"] = {"status": "unavailable",
                           "reason": f"{type(exc).__name__}: {exc}"}
        else:
            rec["llvm"] = compare_llvm(span, listing, code)
    if span.status != "complete":
        # Data / code / padding evidence for the undecoded remainder.  This
        # also confirms the refusal kind against LLVM and fills in the
        # tail verdict, so the refusal dict in ``rec`` is final.
        classify_tail(span, listing, code)
        refusal = span.refusal
        span.reason = _refusal_reason(int(refusal["offset"], 16), code,
                                      refusal.get("kind", ""),
                                      refusal.get("shape") or "",
                                      refusal.get("detail") or "")
        rec["refusal"] = refusal
        rec["reason"] = span.reason
        rec["tail_word_shapes"] = tail_word_shapes(span, listing, code)
    return rec


# -------------------------------------------------------------------- report
def _bucket_reason(rec: dict) -> str:
    refusal = rec.get("refusal") or {}
    kind = refusal.get("kind", "unknown")
    shape = refusal.get("shape") or (f"{refusal.get('enc')} op {refusal.get('op')}"
                                     if refusal.get("enc") else "word")
    if kind == REFUSAL_ILLEGAL:
        return f"{shape}: no gfx1013 instruction (LLVM <unknown>)"
    if kind == REFUSAL_GAP:
        return f"{shape}: decodes in LLVM, not modelled here"
    if kind == REFUSAL_UNTERMINATED:
        return f"no s_endpgm before the span end ({refusal.get('tail')} tail)"
    if kind == REFUSAL_TRUNCATED:
        return "span ends inside an instruction"
    if kind == REFUSAL_BOUNDARY:
        return "declared span boundary is inconsistent"
    return kind


def summarize(containers, analyses, meta) -> dict:
    stage = {s: {"containers": 0, "entries": 0, "wave64": 0, "wave32": 0,
                 "span_bytes": 0, "declared_span_bytes": 0, "padding_bytes": 0,
                 "trailing_containers": 0, "trailing_bytes": 0,
                 "full_span_complete": 0, "full_span_refused": 0,
                 "llvm_agreed": 0, "llvm_mismatch": 0, "llvm_unavailable": 0,
                 "entries_complete": 0, "entries_refused": 0}
             for s in STAGES}
    refusals = collections.Counter()
    refusal_example = {}
    refusal_kinds = collections.Counter()
    refusal_tails = collections.Counter()
    illegal_shapes = collections.Counter()
    tail_word_shapes = collections.Counter()
    residual_offsets = []
    mismatches = collections.Counter()
    mismatch_tails = collections.Counter()
    mismatch_example = {}
    wave_evidence = collections.Counter()
    tails = collections.Counter()
    duplicate_containers = 0
    two_entry_containers = 0
    unverified = 0
    entries_total = 0
    partial_instructions = 0
    entry_decoded = 0
    agreed_no_tail = 0
    seen_span = collections.Counter()

    for container in containers:
        st = container.stage
        bucket = stage.setdefault(st, {"containers": 0, "entries": 0, "wave64": 0,
                                       "wave32": 0, "span_bytes": 0,
                                       "declared_span_bytes": 0, "padding_bytes": 0,
                                       "trailing_containers": 0, "trailing_bytes": 0,
                                       "full_span_complete": 0, "full_span_refused": 0,
                                       "llvm_agreed": 0, "llvm_mismatch": 0,
                                       "llvm_unavailable": 0, "entries_complete": 0,
                                       "entries_refused": 0})
        bucket["containers"] += 1
        if not container.index_verified:
            unverified += 1
        shas = [e.sha for e in container.entries]
        distinct = len(set(shas))
        if len(shas) == 2:
            two_entry_containers += 1
        if distinct < len(shas):
            duplicate_containers += 1
        for sha in shas:
            seen_span[sha] += 1
        markers = []
        container_complete = bool(container.entries)
        container_refused = False
        for entry in container.entries:
            entries_total += 1
            bucket["entries"] += 1
            rec = analyses.get(entry.sha)
            if rec is None:
                bucket["entries_refused"] += 1
                refusals["span file missing"] += 1
                refusal_example.setdefault("span file missing", container.offset)
                container_complete = False
                continue
            if rec.get("first_endpgm_offset"):
                entry_decoded += 1
            markers = sorted(set(markers) | set(rec.get("wave_markers") or []))
            bucket["span_bytes"] += rec["code_bytes"]
            bucket["declared_span_bytes"] += rec["code_bytes"] + entry.padding_bytes
            bucket["padding_bytes"] += entry.padding_bytes
            tails[rec["tail_class"]] += 1
            if rec["trailing_bytes_after_first_endpgm"]:
                bucket["trailing_bytes"] += rec["trailing_bytes_after_first_endpgm"]
            if rec["status"] == "complete":
                bucket["entries_complete"] += 1
            else:
                bucket["entries_refused"] += 1
                partial_instructions += rec.get("partial_instructions") or 0
                container_complete = False
                container_refused = True
                why = _bucket_reason(rec)
                refusals[why] += 1
                refusal_example.setdefault(why, {
                    "container": hex(container.offset), "stage": st,
                    "sha": entry.sha, "reason": rec["reason"],
                    "refusal": rec["refusal"]})
                refusal = rec.get("refusal") or {}
                refusal_kinds[refusal.get("kind", "unknown")] += 1
                refusal_tails[refusal.get("tail") or "unknown"] += 1
                if refusal.get("kind") == REFUSAL_ILLEGAL:
                    illegal_shapes[refusal.get("shape", "unknown")] += 1
                tail_word_shapes.update(rec.get("tail_word_shapes") or {})
                if len(residual_offsets) < 64:
                    residual_offsets.append({
                        "container": hex(container.offset),
                        "stage": st,
                        "sha": entry.sha,
                        "code_offset": hex(entry.code_offset),
                        "offset": refusal.get("offset"),
                        "word": refusal.get("word"),
                        "shape": refusal.get("shape"),
                        "enc": refusal.get("enc"),
                        "op": refusal.get("op"),
                        "kind": refusal.get("kind"),
                        "tail": refusal.get("tail"),
                        "llvm": refusal.get("llvm"),
                        "remaining_bytes": refusal.get("remaining_bytes"),
                        "detail": refusal.get("detail"),
                    })
            llvm = rec.get("llvm") or {}
            status = llvm.get("status")
            if status == "agreed":
                bucket["llvm_agreed"] += 1
                if rec["tail_class"] == "none":
                    agreed_no_tail += 1
            elif status == "mismatch":
                bucket["llvm_mismatch"] += 1
                kind = (llvm.get("first_mismatch") or {}).get("kind", "text")
                mismatches[kind] += 1
                mismatch_tails[rec["tail_class"]] += 1
                mismatch_example.setdefault(kind, {
                    "container": hex(container.offset), "stage": st,
                    "sha": entry.sha, "first_mismatch": llvm.get("first_mismatch")})
            else:
                bucket["llvm_unavailable"] += 1
        wave = wave_size(markers, st)
        wave_evidence[wave["source"]] += 1
        bucket["wave64" if wave["wave64"] else "wave32"] += 1
        if container.entries and any(
                (analyses.get(e.sha) or {}).get("trailing_bytes_after_first_endpgm")
                for e in container.entries):
            bucket["trailing_containers"] += 1
        if container_complete and container.entries:
            bucket["full_span_complete"] += 1
        elif container_refused:
            bucket["full_span_refused"] += 1

    totals = {k: sum(v[k] for v in stage.values()) for k in
              ("containers", "entries", "wave64", "wave32", "span_bytes",
               "declared_span_bytes", "padding_bytes", "trailing_containers",
               "trailing_bytes", "full_span_complete", "full_span_refused",
               "llvm_agreed", "llvm_mismatch", "llvm_unavailable",
               "entries_complete", "entries_refused")}
    return {
        "date": DATE,
        "kind": "full-span decode/inventory only; not a translation claim",
        "gate": "full-span native decode and wave metadata",
        "inputs": meta,
        "program_definition":
            "entry instruction through the declared FSSM span end; every segment "
            "must end with s_endpgm and trailing s_code_end padding is reported "
            "separately",
        "containers": len(containers),
        "entries": entries_total,
        "unique_spans": len(seen_span),
        "spans_shared_by_multiple_containers": sum(1 for n in seen_span.values() if n > 1),
        "containers_with_two_entries": two_entry_containers,
        "containers_with_duplicate_spans": duplicate_containers,
        "containers_index_unverified": unverified,
        "wave_size": {
            "wave64": totals["wave64"],
            "wave32": totals["wave32"],
            "evidence": dict(wave_evidence),
            "by_stage": {s: {"wave64": v["wave64"], "wave32": v["wave32"]}
                         for s, v in stage.items() if v["containers"]},
        },
        "span_boundaries": {
            "span_bytes": totals["span_bytes"],
            "declared_span_bytes": totals["declared_span_bytes"],
            "s_code_end_padding_bytes": totals["padding_bytes"],
            "entries_with_padding": sum(1 for c in containers for e in c.entries
                                        if e.padding_bytes),
            "containers_with_trailing_bytes_after_first_endpgm":
                totals["trailing_containers"],
            "trailing_bytes_after_first_endpgm": totals["trailing_bytes"],
        },
        "full_span": {
            "complete_entries": totals["entries_complete"],
            "refused_entries": totals["entries_refused"],
            "complete_containers": totals["full_span_complete"],
            "refused_containers": totals["full_span_refused"],
            "tail_classes": dict(tails),
            "partial_instructions_decoded": partial_instructions,
            "entry_programs_decoded": entry_decoded,
            "refusals": dict(refusals.most_common(20)),
            "refusal_examples": {k: v for k, v in list(refusal_example.items())[:20]},
            "refusal_kinds": dict(refusal_kinds.most_common()),
            "refusal_tails": dict(refusal_tails.most_common()),
            "illegal_shapes": dict(illegal_shapes.most_common()),
        },
        "residual": {
            "definition":
                "every refused entry with the exact word and offset that stopped "
                "it, and whether the remainder is data, code, padding or a cut "
                "instruction; decode_gap_entries are the only refusals where "
                "LLVM decodes a word this decoder does not model",
            "refused_entries": totals["entries_refused"],
            "refused_containers": totals["full_span_refused"],
            "by_kind": dict(refusal_kinds.most_common()),
            "by_tail": dict(refusal_tails.most_common()),
            "illegal_entries": sum(n for k, n in refusal_kinds.items()
                                   if k == REFUSAL_ILLEGAL),
            "decode_gap_entries": sum(n for k, n in refusal_kinds.items()
                                      if k == REFUSAL_GAP),
            "unterminated_entries": sum(n for k, n in refusal_kinds.items()
                                        if k == REFUSAL_UNTERMINATED),
            "truncated_entries": sum(n for k, n in refusal_kinds.items()
                                     if k == REFUSAL_TRUNCATED),
            "data_tail_entries": sum(n for k, n in refusal_tails.items()
                                     if k == "data"),
            "code_tail_entries": sum(n for k, n in refusal_tails.items()
                                     if k == "code"),
            "illegal_shapes": dict(illegal_shapes.most_common()),
            "tail_word_shapes": dict(tail_word_shapes.most_common()),
            "offsets": residual_offsets,
        },
        "llvm": {
            "implementation": "LLVM-C.dll LLVMDisasmInstruction (AMDGPU MC, "
                              "gfx1013, +wavefrontsize32)",
            "agreed_entries": totals["llvm_agreed"],
            "mismatch_entries": totals["llvm_mismatch"],
            "unavailable_entries": totals["llvm_unavailable"],
            "agreed_entries_without_trailing_bytes": agreed_no_tail,
            "mismatch_kinds": dict(mismatches.most_common()),
            "mismatch_by_tail_class": dict(mismatch_tails.most_common()),
            "mismatch_examples": {k: v for k, v in list(mismatch_example.items())[:20]},
        },
        "stages": {s: {**v, "stage_name": STAGE_NAMES.get(s, s)}
                   for s, v in stage.items() if v["containers"] or v["entries"]},
        "totals": totals,
    }


def write_outputs(out_dir: Path, containers, analyses, summary):
    out_dir.mkdir(parents=True, exist_ok=True)
    json_path = out_dir / "full-span-census.json"
    json_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    jsonl = out_dir / "containers.jsonl"
    with jsonl.open("w", encoding="utf-8", newline="\n") as f:
        for container in containers:
            markers = []
            programs = []
            for entry in container.entries:
                rec = analyses.get(entry.sha) or {}
                markers = sorted(set(markers) | set(rec.get("wave_markers") or []))
                programs.append({
                    "variant_index": entry.variant_index,
                    "code_sha256": entry.sha,
                    "code_offset": hex(entry.code_offset),
                    "code_bytes": entry.code_bytes,
                    "span_padding_bytes": entry.padding_bytes,
                    "first_endpgm_offset": rec.get("first_endpgm_offset"),
                    "entry_instructions": rec.get("entry_instructions"),
                    "instructions": rec.get("instructions"),
                    "partial_instructions": rec.get("partial_instructions"),
                    "segments": rec.get("segments"),
                    "partial_segment": rec.get("partial_segment"),
                    "trailing_bytes_after_first_endpgm":
                        rec.get("trailing_bytes_after_first_endpgm"),
                    "full_span": {
                        "status": rec.get("status", "missing"),
                        "tail_class": rec.get("tail_class"),
                        "reason": rec.get("reason"),
                        "refusal": rec.get("refusal"),
                    },
                    "llvm": rec.get("llvm"),
                    "wave_markers": rec.get("wave_markers"),
                    "tail_word_shapes": rec.get("tail_word_shapes"),
                })
            wave = wave_size(markers, container.stage)
            f.write(json.dumps({
                "container_offset": hex(container.offset),
                "profile": container.profile,
                "stage": container.stage,
                "stage_name": STAGE_NAMES.get(container.stage, container.stage),
                "xdat_descriptor_count": container.descriptor_count,
                "xdat_fingerprint": container.fingerprint,
                "entries": len(container.entries),
                "distinct_spans": len({e.sha for e in container.entries}),
                "duplicate_spans": len(container.entries) - len({e.sha for e in container.entries}),
                "span_region_offset": hex(container.region_offset),
                "span_region_bytes": container.region_bytes,
                "wave_size": wave["wave_size"],
                "wave64": wave["wave64"],
                "wave_evidence": wave,
                "index_verified": container.index_verified,
                "index_problems": container.problems,
                "programs": programs,
            }) + "\n")
    return json_path, jsonl


# ----------------------------------------------------------------------- CLI
def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--archive", default=str(ROOT / "package"
                                             / "shaders.rpf"))
    ap.add_argument("--programs", default=str(ROOT / "extract" / "shader-xdat"
                                              / "programs.tsv"))
    ap.add_argument("--out-dir", default=str(ROOT / "extract"
                                             / f"shader-decode-{DATE}" / "full-span"))
    ap.add_argument("--spans", default="", help="cache of unique code spans "
                                               "(default <out-dir>/spans)")
    ap.add_argument("--jobs", type=int, default=max(1, min(8, (os.cpu_count() or 4) - 1)))
    ap.add_argument("--limit", type=int, default=0, help="limit containers (smoke)")
    ap.add_argument("--no-llvm", action="store_true", help="skip the LLVM cross-check")
    a = ap.parse_args(argv)

    started = time.time()
    out_dir = Path(a.out_dir)
    spans = Path(a.spans) if a.spans else out_dir / "spans"
    archive = Path(a.archive)
    programs = Path(a.programs)
    if not archive.is_file():
        raise SystemExit(f"blocked: archive not found: {archive}")
    if not programs.is_file():
        raise SystemExit(f"blocked: programs index not found: {programs}")

    containers, unique = read_containers(archive, programs, spans, a.limit)
    print(f"  {len(containers)} container(s), {len(unique)} unique span(s)",
          file=sys.stderr)

    shas = sorted(unique)
    analyses = {}
    if a.jobs <= 1:
        _init_worker(str(spans), not a.no_llvm)
        for n, sha in enumerate(shas, 1):
            analyses[sha] = _analyze(sha)
            if n % 1000 == 0:
                print(f"  {n}/{len(shas)}", file=sys.stderr)
    else:
        ctx = mp.get_context("spawn")
        with ctx.Pool(a.jobs, initializer=_init_worker,
                      initargs=(str(spans), not a.no_llvm)) as pool:
            for n, rec in enumerate(pool.imap_unordered(_analyze, shas, chunksize=16), 1):
                analyses[rec["sha"]] = rec
                if n % 1000 == 0:
                    print(f"  {n}/{len(shas)}", file=sys.stderr)

    meta = {
        "archive": str(archive),
        "programs_tsv": str(programs),
        "spans_dir": str(spans),
        "decoder": "tools/shader-decode/rdna2_full.py",
        "span_definition": "FSSM[region + 40 : region + region_bytes]",
        "limit": a.limit or None,
    }
    summary = summarize(containers, analyses, meta)
    summary["elapsed_s"] = round(time.time() - started, 1)
    json_path, jsonl = write_outputs(out_dir, containers, analyses, summary)
    print(json.dumps({k: summary[k] for k in
                      ("containers", "entries", "unique_spans",
                       "containers_with_two_entries",
                       "containers_with_duplicate_spans")}, indent=1))
    print(json.dumps(summary["wave_size"], indent=1))
    print(json.dumps(summary["full_span"]["tail_classes"], indent=1))
    print(json.dumps({k: summary["full_span"][k] for k in
                      ("complete_entries", "refused_entries")}, indent=1))
    print(json.dumps({k: summary["llvm"][k] for k in
                      ("agreed_entries", "mismatch_entries",
                       "unavailable_entries")}, indent=1))
    print(json.dumps({k: summary["residual"][k] for k in
                      ("refused_entries", "by_kind", "by_tail",
                       "illegal_entries", "decode_gap_entries",
                       "unterminated_entries", "truncated_entries")}, indent=1))
    print(f"-> {json_path}\n-> {jsonl}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
