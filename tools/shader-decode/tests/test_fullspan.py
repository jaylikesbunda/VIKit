"""Tests for the full-span decode gate (``tools/shader-decode/fullspan.py``).

Everything here is synthetic: the containers are built in memory from the
format facts in ``tests/synth_container.py``.  No game data, no binaries and no
retail archive is required, so the gate stays testable on a clean checkout.

    python tools/shader-decode/tests/test_fullspan.py
"""
from __future__ import annotations

import contextlib
import csv
import hashlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOL = HERE.parent
ROOT = TOOL.parents[1]
sys.path.insert(0, str(TOOL))
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(TOOL.parent / "shader-audit"))

# The public tree intentionally excludes the locally generated opcode table.
# Keep the source-only tests honest: skip with a named reason instead of
# pretending the gate ran without its required decoder facts.
if not (TOOL / "opcodes-gfx1013.json").is_file():
    _why = "local opcodes-gfx1013.json is required (not published)"
    print("SKIP: " + _why)
    if __name__ == "__main__":
        raise SystemExit(0)
    # Under pytest, skip this module instead of aborting the whole session.
    import pytest

    pytest.skip(_why, allow_module_level=True)

import fullspan  # noqa: E402
import rdna2_full as dec  # noqa: E402
import synth_container as synth  # noqa: E402
from xdat_audit import TAG, parse_container, parse_record  # noqa: E402


def _codes(container: bytes):
    _profile, _count, _fingerprint, programs = parse_container(container)
    return [p.code for p in programs]


# --------------------------------------------------------------------- spans
class DecodeFullSpanTest(unittest.TestCase):
    def test_normal_entry(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "complete")
        self.assertEqual(len(span.segments), 1)
        self.assertEqual(span.first_endpgm_offset, 8)
        self.assertEqual(span.entry_instructions, 3)
        self.assertEqual(span.trailing_bytes, 0)
        self.assertEqual(span.tail_class, "none")
        self.assertEqual(span.consumed, len(code))

    def test_trailing_code_span(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, synth.S_NOP0,
                               synth.S_ENDPGM)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "complete")
        self.assertEqual(len(span.segments), 2)
        self.assertEqual(span.first_endpgm_offset, 8)
        self.assertEqual(span.trailing_bytes, 8)
        self.assertEqual(span.tail_class, "trailing-segment")
        self.assertEqual(span.instructions, 5)

    def test_truncated_span_negative_control(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM) + b"\x00\x00"
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "refused")
        self.assertEqual(span.refusal["kind"], "truncated")
        self.assertEqual(span.refusal["remaining_bytes"], 2)
        self.assertIn("not a whole number of dwords", span.reason)

    def test_unterminated_span_negative_control(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, synth.S_NOP0)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "refused")
        self.assertEqual(span.refusal["kind"], "unterminated")
        self.assertEqual(span.first_endpgm_offset, 8)
        self.assertIn("no terminating s_endpgm", span.reason)
        self.assertEqual(span.refusal["instructions_before"], 1)
        self.assertEqual(span.partial_instructions, 1)
        # where the unterminated run starts, so the tail can be classified
        self.assertEqual(span.refusal["tail_start"], "0xc")

    def test_undecodable_word_reports_exact_offset(self):
        # 0xffffffff has no gfx1013 encoding class (LLVM prints <unknown>).
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, synth.S_UNKNOWN_WORD)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "refused")
        self.assertEqual(span.refusal["kind"], "illegal-word")
        self.assertEqual(span.refusal["decoder"], "illegal")
        self.assertEqual(span.refusal["enc"], "UNKNOWN")
        self.assertEqual(span.refusal["shape"], "word 0xffffffff")
        self.assertEqual(span.refusal["offset"], "0xc")
        self.assertEqual(span.refusal["word"], "0xffffffff")
        self.assertEqual(span.refusal["remaining_bytes"], 4)
        self.assertIn("has no gfx1013 instruction", span.reason)
        self.assertIn("+0xc", span.reason)

    def test_padding_is_part_of_the_declared_span(self):
        # s_code_end words sit after the code span, at the declared span end.
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        span = fullspan.decode_full_span(code, padding_bytes=12)
        self.assertEqual(span.status, "complete")
        self.assertEqual(span.code_bytes, len(code))
        self.assertEqual(span.declared_span_bytes, len(code) + 12)
        self.assertEqual(span.padding_bytes, 12)


# -------------------------------------------------- illegal / unknown words
class IllegalWordTest(unittest.TestCase):
    """The four shapes that stopped the 2026-11-22 gate, named exactly."""

    def _refused(self, *body):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, *body)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "refused")
        return span

    def test_sopc_opcode_1c_is_an_illegal_slot(self):
        span = self._refused(synth.S_SOPC_OP1C)
        refusal = span.refusal
        self.assertEqual(refusal["kind"], "illegal-word")
        self.assertEqual(refusal["decoder"], "illegal")
        self.assertEqual(refusal["enc"], "SOPC")
        self.assertEqual(refusal["op"], "0x1c")
        self.assertEqual(refusal["shape"], "SOPC op 0x1c")
        self.assertEqual(refusal["offset"], "0xc")
        self.assertEqual(refusal["word"], "0xbf1c5b29")
        self.assertEqual(refusal["detail"], "not a gfx1013 opcode slot")
        # the refusal is in the segment after s_endpgm, so nothing of that
        # segment decodes; the entry segment before it is still reported
        self.assertEqual(refusal["instructions_before"], 0)
        self.assertEqual(span.partial_instructions, 0)
        self.assertEqual(span.segments[0].as_dict()["instructions"], 3)

    def test_unknown_encoding_class_is_named_by_word(self):
        span = self._refused(synth.S_UNKNOWN_WORD)
        self.assertEqual(span.refusal["kind"], "illegal-word")
        self.assertEqual(span.refusal["shape"], "word 0xffffffff")
        self.assertEqual(span.refusal["detail"],
                         "the word has no gfx1013 encoding class")

    def test_illegal_operand_code_is_named(self):
        span = self._refused(synth.S_VOP2_BAD_OPERAND)
        refusal = span.refusal
        self.assertEqual(refusal["kind"], "illegal-word")
        self.assertEqual(refusal["enc"], "operand")
        self.assertEqual(refusal["op"], "0xd5")
        self.assertEqual(refusal["shape"], "operand 0xd5")
        self.assertIn("not a gfx10 operand encoding", refusal["detail"])

    def test_vop2_opcode_zero_with_operands_is_illegal(self):
        span = self._refused(synth.S_VOP2_ILLEGAL_OPERANDS)
        self.assertEqual(span.refusal["kind"], "illegal-word")
        self.assertEqual(span.refusal["shape"], "v_illegal")
        self.assertEqual(span.refusal["enc"], "VOP2")
        self.assertEqual(span.refusal["op"], "0x0")
        self.assertIn("illegal unless the whole word is zero",
                      span.refusal["detail"])

    def test_vop2_opcode_zero_word_is_the_llvm_v_illegal(self):
        # LLVM prints exactly ``v_illegal`` for the all-zero VOP2 op-0 word and
        # <unknown> for every other one, so only this word decodes.
        code = synth.words(synth.S_INST_PREFETCH, synth.S_VOP2_ILLEGAL_ZERO,
                           synth.S_ENDPGM)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "complete")
        inst = span.segments[0].instructions[1]
        self.assertEqual(inst.name, "v_illegal")
        self.assertEqual(inst.size, 4)
        self.assertEqual(inst.text(), "v_illegal")

    def test_illegal_is_a_unsupported_so_old_callers_still_catch_it(self):
        self.assertTrue(issubclass(dec.Illegal, dec.Unsupported))
        with self.assertRaises(dec.Unsupported):
            dec.decode(synth.words(synth.S_SOPC_OP1C), require_endpgm=False)

    def test_literal_source_without_a_word_is_truncation(self):
        # v_add_f32_e32 v0, <literal>, v1 at the very end of the span: the
        # literal dword is missing, so the span is truncated, not illegal.
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM,
                               synth.S_VOP2_LITERAL_SRC)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.status, "refused")
        self.assertEqual(span.refusal["kind"], "truncated")
        self.assertEqual(span.refusal["tail"], "truncated")
        self.assertIn("truncated instruction at +0xc", span.reason)


class OperandShapeTest(unittest.TestCase):
    """Legal gfx10 operand encodings that the compute subset never needed."""

    def _text(self, word):
        return dec.decode(synth.words(word), require_endpgm=False)[0].text()

    def test_special_sources(self):
        self.assertEqual(self._text(synth.S_VOP2_SHARED_BASE),
                         "v_mac_f32_e32 v78, src_shared_base, v29")
        self.assertEqual(self._text(synth.S_VOP2_SHARED_LIMIT),
                         "v_mac_f32_e32 v191, src_shared_limit, v80")
        self.assertEqual(self._text(synth.S_SOP1_LDS_DIRECT),
                         "s_andn2_wrexec_b32 exec_lo, src_lds_direct")

    def test_ttmp_registers_are_not_sgprs(self):
        self.assertEqual(self._text(synth.S_SOP1_TTMP0), "s_mov_b32 s0, ttmp0")
        self.assertEqual(fullspan.normalize("s_mov_b32 s0, ttmp0"), "s_mov_b32 s0, ttmp0")

    def test_dpp_control_shapes(self):
        legal = dec.decode(synth.words(*synth.S_VOP2_DPP_LEGAL),
                           require_endpgm=False)
        self.assertEqual(legal[0].text(),
                         "v_xnor_b32_dpp v1, v5, v2 quad_perm:[3,2,0,2]"
                         " row_mask:0x0 bank_mask:0x0")
        # DPP16 control bits 23:20 are reserved: LLVM cannot decode the word
        with self.assertRaises(dec.Illegal) as reserved:
            dec.decode(synth.words(*synth.S_VOP2_DPP_RESERVED),
                       require_endpgm=False)
        self.assertEqual(reserved.exception.shape, "v_xnor_b32_dpp")
        self.assertIn("reserved DPP16 bits", reserved.exception.detail)
        # an immediate form has no DPP encoding at all
        with self.assertRaises(dec.Illegal) as immediate:
            dec.decode(synth.words(*synth.S_VOP2_DPP_IMMEDIATE),
                       require_endpgm=False)
        self.assertEqual(immediate.exception.shape, "v_madmk_f32_dpp")

    def test_accumulate_ops_have_no_sdwa_form(self):
        with self.assertRaises(dec.Illegal) as caught:
            dec.decode(synth.words(synth.S_VOP2_SDWA_NO_FORM, 0),
                       require_endpgm=False)
        self.assertEqual(caught.exception.shape, "v_mac_f32_sdwa")
        self.assertIn("no SDWA form", caught.exception.detail)


# --------------------------------------------------------- tail evidence
class TailClassificationTest(unittest.TestCase):
    """data tail vs truncated code vs padding, decided against LLVM."""

    def test_data_tail_when_llvm_cannot_decode_the_first_word(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM,
                               synth.S_VOP2_ILLEGAL_OPERANDS, synth.S_NOP0)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.refusal["kind"], "illegal-word")
        # our decoder says "illegal"; LLVM agrees the word is not an instruction
        listing = _listing(code) + [(12, 4, "<unknown>")]
        tail = fullspan.classify_tail(span, listing, code)
        self.assertEqual(tail, "data")
        self.assertEqual(span.refusal["tail"], "data")
        self.assertEqual(span.refusal["kind"], "illegal-word")
        self.assertEqual(span.refusal["llvm"], "<unknown>")
        self.assertEqual(span.refusal["llvm_offset"], "0xc")

    def test_code_tail_when_llvm_decodes_the_refused_word(self):
        # A word this decoder does not model but LLVM does: a decode gap, and
        # the remainder is instruction shaped, not data.
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, 0xFFFFFFFF)
        span = fullspan.decode_full_span(code)
        listing = _listing(code) + [(12, 4, "v_mov_b32_e32 v0, 0")]
        tail = fullspan.classify_tail(span, listing, code)
        self.assertEqual(tail, "code")
        self.assertEqual(span.refusal["tail"], "code")
        self.assertEqual(span.refusal["kind"], "decode-gap")

    def test_unterminated_code_is_not_reported_as_data(self):
        # s_nop 0 after s_endpgm with no terminator: LLVM decodes it, so this
        # is a cut instruction stream, not a data tail.
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, synth.S_NOP0)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.refusal["kind"], "unterminated")
        listing = _listing(code) + [(12, 4, "s_nop 0")]
        tail = fullspan.classify_tail(span, listing, code)
        self.assertEqual(tail, "code")
        self.assertEqual(span.refusal["kind"], "unterminated")

    def test_unterminated_data_tail(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, synth.S_NOP0)
        span = fullspan.decode_full_span(code)
        listing = _listing(code) + [(12, 4, "<unknown>")]
        self.assertEqual(fullspan.classify_tail(span, listing, code), "data")
        self.assertEqual(span.refusal["kind"], "unterminated")
        self.assertEqual(span.refusal["tail"], "data")

    def test_padding_tail(self):
        # s_code_end words left inside the code span are padding, not code.
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM) + \
            synth.words(synth.S_CODE_END, synth.S_CODE_END)
        span = fullspan.decode_full_span(code)
        self.assertEqual(span.refusal["kind"], "unterminated")
        self.assertEqual(fullspan.classify_tail(span, [], code), "padding")
        self.assertEqual(span.refusal["tail"], "padding")

    def test_unknown_tail_without_llvm(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, 0xFFFFFFFF)
        span = fullspan.decode_full_span(code)
        self.assertEqual(fullspan.classify_tail(span, None, code), "unknown")
        self.assertEqual(span.refusal["tail"], "unknown")

    def test_negative_control_llvm_rejecting_a_word_is_not_a_decode_gap(self):
        exc = dec.Unsupported(0, "VOP3", 0x123, "(not modelled)")
        kind, shape, detail = fullspan._refusal_from(exc, 0, b"\0\0\0\0")
        self.assertEqual(kind, "decode-gap")
        self.assertEqual(shape, "VOP3 op 0x123")
        self.assertIn("not modelled", detail)

    def test_tail_word_shapes_keep_every_shape_in_the_tail(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM,
                               synth.S_VOP2_ILLEGAL_OPERANDS, synth.S_SOPC_OP1C,
                               synth.S_UNKNOWN_WORD)
        span = fullspan.decode_full_span(code)
        listing = _listing(code) + [(12, 4, "<unknown>"), (16, 4, "<unknown>"),
                                    (20, 4, "<unknown>")]
        self.assertEqual(fullspan.classify_tail(span, listing, code), "data")
        self.assertEqual(fullspan.tail_word_shapes(span, listing, code),
                         {"v_illegal": 1, "SOPC op 0x1c": 1, "word 0xffffffff": 1})

    def test_tail_word_shapes_are_empty_for_a_complete_span(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        span = fullspan.decode_full_span(code)
        self.assertEqual(fullspan.tail_word_shapes(span, _listing(code), code), {})


class ShapeOfTest(unittest.TestCase):
    """``rdna2_full.shape_of``: the exact name of a word with no instruction."""

    def test_illegal_shapes(self):
        self.assertEqual(dec.shape_of(synth.words(synth.S_SOPC_OP1C)),
                         "SOPC op 0x1c")
        self.assertEqual(dec.shape_of(synth.words(synth.S_UNKNOWN_WORD)),
                         "word 0xffffffff")
        self.assertEqual(dec.shape_of(synth.words(synth.S_VOP2_BAD_OPERAND)),
                         "operand 0xd5")
        self.assertEqual(dec.shape_of(synth.words(synth.S_VOP2_ILLEGAL_OPERANDS)),
                         "v_illegal")

    def test_decodable_words_have_no_shape(self):
        self.assertIsNone(dec.shape_of(synth.words(synth.S_NOP0)))
        self.assertIsNone(dec.shape_of(synth.words(synth.S_ENDPGM)))
        # a literal-bearing instruction is not "truncated" once the literal
        # word is there
        self.assertIsNone(dec.shape_of(synth.words(synth.S_VOP2_LITERAL_SRC,
                                                  0x3F800000)))
        self.assertEqual(dec.shape_of(synth.words(synth.S_VOP2_LITERAL_SRC)),
                         "truncated op 0xff")


# ------------------------------------------------ full-span analysis with LLVM
class _StubLLVM:
    """Stand-in for LLVMDisassembler with a fixed offset-bearing listing."""

    def __init__(self, listing):
        self.listing = listing

    def disassemble(self, code):  # noqa: ARG002 - same contract as llvm_mc
        return self.listing


class AnalyzeWithLLVMTest(unittest.TestCase):
    """``_analyze`` end to end over a span cache, with LLVM stubbed out."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.spans = Path(self.tmp.name) / "spans"
        self.spans.mkdir()
        self._saved = (fullspan._SPANS, fullspan._LLVM)

    def tearDown(self):
        fullspan._SPANS, fullspan._LLVM = self._saved
        self.tmp.cleanup()

    def _analyze(self, code, listing):
        sha = hashlib.sha256(code).hexdigest()
        (self.spans / f"{sha}.bin").write_bytes(code)
        fullspan._SPANS = self.spans
        fullspan._LLVM = _StubLLVM(listing)
        return fullspan._analyze(sha)

    def test_illegal_word_is_agreed_with_llvm_and_tail_is_data(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM,
                               synth.S_SOPC_OP1C, synth.S_NOP0)
        listing = _listing(code) + [(12, 4, "<unknown>"), (16, 4, "<unknown>")]
        rec = self._analyze(code, listing)
        self.assertEqual(rec["status"], "refused")
        self.assertEqual(rec["llvm"]["status"], "agreed")
        self.assertEqual(rec["llvm"]["boundary"]["kind"], "llvm-cannot-decode")
        self.assertEqual(rec["refusal"]["kind"], "illegal-word")
        self.assertEqual(rec["refusal"]["tail"], "data")
        self.assertEqual(rec["refusal"]["shape"], "SOPC op 0x1c")
        self.assertIn("no gfx1013 instruction", rec["reason"])

    def test_decode_gap_is_reported_as_a_mismatch(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, 0xFFFFFFFF)
        listing = _listing(code) + [(12, 4, "v_mov_b32_e32 v0, 0")]
        rec = self._analyze(code, listing)
        self.assertEqual(rec["status"], "refused")
        self.assertEqual(rec["llvm"]["status"], "mismatch")
        self.assertEqual(rec["llvm"]["first_mismatch"]["kind"],
                         "llvm-decodes-refused-word")
        self.assertEqual(rec["refusal"]["kind"], "decode-gap")
        self.assertEqual(rec["refusal"]["tail"], "code")

    def test_annotation_only_difference_is_not_a_mismatch(self):
        # LLVM annotates some legal sources with an inline /*...*/ comment.
        code = synth.code_span(synth.S_NOP0, synth.S_SOP1_LDS_DIRECT,
                               synth.S_ENDPGM)
        ours = fullspan.decode_full_span(code).segments[0].instructions
        listing = [(i.offset, i.size,
                    i.text() + "/*Invalid register, operand has 'SReg_32'"
                               " register class*/")
                   for i in ours]
        rec = self._analyze(code, listing)
        self.assertEqual(rec["llvm"]["status"], "agreed")
        self.assertEqual(rec["status"], "complete")


# ---------------------------------------------------------------- wave size
class WaveSizeTest(unittest.TestCase):
    def _entry(self, *body):
        code = synth.code_span(*body, synth.S_ENDPGM)
        return fullspan.decode_full_span(code).segments[0].instructions

    def test_wave32_default(self):
        markers = fullspan.wave_markers(self._entry(synth.S_NOP0))
        wave = fullspan.wave_size(markers, "vs")
        self.assertEqual(wave["wave_size"], 32)
        self.assertFalse(wave["wave64"])
        self.assertEqual(wave["source"], "default")

    def test_wave64_marker(self):
        markers = fullspan.wave_markers(
            self._entry(synth.S_AND_SAVEEXEC_B64_EXEC))
        self.assertEqual(markers, ["s_and_saveexec_b64"])
        wave = fullspan.wave_size(markers, "ps")
        self.assertEqual(wave["wave_size"], 64)
        self.assertTrue(wave["wave64"])
        self.assertEqual(wave["source"], "marker")

    def test_mesh_stage_is_wave64(self):
        wave = fullspan.wave_size([], "ms")
        self.assertTrue(wave["wave64"])
        self.assertEqual(wave["source"], "stage")


# ------------------------------------------------------------ LLVM agreement
def _listing(code: bytes):
    """Offset-bearing listing from our own decoder (stand-in for LLVM text)."""
    span = fullspan.decode_full_span(code)
    out = []
    for seg in span.segments:
        for ins in seg.instructions:
            out.append((seg.start + ins.offset, ins.size, ins.text()))
    return out


class CompareLLVMTest(unittest.TestCase):
    def test_agreed(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        span = fullspan.decode_full_span(code)
        out = fullspan.compare_llvm(span, _listing(code))
        self.assertEqual(out["status"], "agreed")
        self.assertIsNone(out["first_mismatch"])

    def test_text_mismatch(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        span = fullspan.decode_full_span(code)
        listing = _listing(code)
        listing[0] = (listing[0][0], listing[0][1], "s_nop 0")
        out = fullspan.compare_llvm(span, listing)
        self.assertEqual(out["status"], "mismatch")
        self.assertEqual(out["first_mismatch"]["kind"], "text")
        self.assertEqual(out["first_mismatch"]["llvm"], "s_nop 0")

    def test_refusal_boundary_agrees_when_llvm_is_unknown(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, 0xFFFFFFFF)
        span = fullspan.decode_full_span(code)
        listing = _listing(code)
        listing.append((span.consumed, 4, "<unknown>"))
        out = fullspan.compare_llvm(span, listing)
        self.assertEqual(out["status"], "agreed")
        self.assertEqual(out["boundary"]["kind"], "llvm-cannot-decode")

    def test_refusal_boundary_mismatch_when_llvm_decodes(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM, 0xFFFFFFFF)
        span = fullspan.decode_full_span(code)
        listing = _listing(code)
        listing.append((span.consumed, 4, "v_mov_b32_e32 v0, 0"))
        out = fullspan.compare_llvm(span, listing)
        self.assertEqual(out["status"], "mismatch")
        self.assertEqual(out["first_mismatch"]["kind"], "llvm-decodes-refused-word")


# ------------------------------------------------------------- containers
class ContainerTest(unittest.TestCase):
    def test_span_boundaries_come_from_the_container(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        padded = code + synth.words(*([synth.S_CODE_END] * 4))
        raw = synth.build_container([padded])
        profile, count, _fingerprint, programs = parse_container(raw)
        self.assertEqual(profile, "vs_6_6")
        self.assertEqual(count, 3)
        self.assertEqual(len(programs), 1)
        prog = programs[0]
        # The four s_code_end words are the declared span tail, not code.
        self.assertEqual(prog.code, code)
        self.assertEqual(prog.region_bytes - fullspan.SPAN_PREFIX_BYTES - len(prog.code),
                         16)

    def test_duplicate_span_container(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        raw = synth.build_container([code, code])
        _profile, count, _fp, programs = parse_container(raw)
        self.assertEqual(count, 4)
        self.assertEqual(len(programs), 2)
        self.assertEqual(programs[0].code, programs[1].code)

    def test_two_distinct_spans(self):
        a = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        b = synth.code_span(synth.S_NOP0, synth.S_NOP0, synth.S_ENDPGM)
        raw = synth.build_container([a, b])
        self.assertEqual(len(parse_container(raw)[3]), 2)
        self.assertNotEqual(_codes(raw)[0], _codes(raw)[1])

    def test_boundary_negative_control(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        raw = synth.build_container([code], following=0x1234)
        with self.assertRaises(ValueError) as caught:
            parse_container(raw)
        self.assertIn("invalid FSSM code region", str(caught.exception))

    def test_truncated_final_descriptor(self):
        code = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        raw = synth.build_container([code], final_length=24)
        with self.assertRaises(ValueError) as caught:
            parse_container(raw)
        self.assertIn("invalid final XDAT descriptor", str(caught.exception))


# ------------------------------------------------------------------- the gate
def _write_index(archive: Path, programs: Path):
    """Build ``programs.tsv`` rows from the synthetic archive, like the extractor."""
    import mmap
    rows = []
    with archive.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        at = data.find(TAG)
        while at >= 0:
            payload = at + len(TAG) + 16
            _offset, (profile, count, fingerprint, progs) = parse_record(data, at)
            for i, prog in enumerate(progs):
                rows.append({
                    "payload_offset": hex(payload), "name": f"synth_{i}",
                    "marker": "2", "profile": profile,
                    "xdat_descriptor_count": str(count),
                    "xdat_fingerprint": fingerprint, "variant_index": str(i),
                    "xbch_offset_in_dxbc": hex(prog.xbch_offset),
                    "xbch_stored_bytes": str(prog.compressed_bytes),
                    "fssm_bytes": str(prog.fssm_bytes),
                    "fssm_region_offset": hex(prog.region_offset),
                    "fssm_region_bytes": hex(prog.region_bytes),
                    "fssm_code_offset": hex(prog.region_offset
                                            + fullspan.SPAN_PREFIX_BYTES),
                    "code_bytes": str(len(prog.code)),
                    "code_sha256": hashlib.sha256(prog.code).hexdigest(),
                })
            at = data.find(TAG, at + len(TAG))
    with programs.open("w", encoding="utf-8", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]), delimiter="\t")
        writer.writeheader()
        writer.writerows(rows)
    return rows


class GateTest(unittest.TestCase):
    """End-to-end run over a synthetic archive: the six required fixtures."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        tmp = Path(cls.tmp.name)
        normal = synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
        trailing = synth.code_span(synth.S_NOP0, synth.S_ENDPGM,
                                   synth.S_NOP0, synth.S_ENDPGM)
        # dword-aligned span whose last instruction (a VOP3 pair) is cut in half
        truncated = (synth.code_span(synth.S_NOP0, synth.S_ENDPGM)
                     + synth.words(0xD4C50000))
        wave64 = synth.code_span(synth.S_AND_SAVEEXEC_B64_EXEC, synth.S_ENDPGM)
        # an illegal SOPC opcode after s_endpgm: refused by name, not modelled
        illegal = synth.code_span(synth.S_NOP0, synth.S_ENDPGM,
                                  synth.S_SOPC_OP1C, synth.S_NOP0)
        cls.containers = [
            synth.build_container([normal]),               # normal entry
            synth.build_container([trailing]),             # trailing code span
            synth.build_container([normal, normal]),       # duplicate spans
            synth.build_container([truncated]),            # truncated span
            synth.build_container([wave64], stage=0),      # wave64 pixel shader
            synth.build_container([illegal]),              # illegal tail word
        ]
        blob, _offsets = synth.build_archive(cls.containers)
        cls.archive = tmp / "synthetic-shaders.bin"
        cls.archive.write_bytes(blob)
        cls.programs = tmp / "programs.tsv"
        cls.rows = _write_index(cls.archive, cls.programs)
        cls.out = tmp / "full-span"
        with contextlib.redirect_stdout(io.StringIO()):
            cls.rc = fullspan.main(["--archive", str(cls.archive),
                                    "--programs", str(cls.programs),
                                    "--out-dir", str(cls.out),
                                    "--jobs", "1", "--no-llvm"])
        cls.summary = json.loads((cls.out / "full-span-census.json").read_text("utf-8"))
        cls.records = [json.loads(line) for line in
                       (cls.out / "containers.jsonl").read_text("utf-8").splitlines()]

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def test_exit_status(self):
        self.assertEqual(self.rc, 0)

    def test_container_and_entry_counts(self):
        self.assertEqual(self.summary["containers"], 6)
        self.assertEqual(self.summary["entries"], 7)     # one container has two
        self.assertEqual(self.summary["containers_with_two_entries"], 1)
        self.assertEqual(self.summary["containers_with_duplicate_spans"], 1)
        self.assertEqual(self.summary["containers_index_unverified"], 0)

    def test_normal_entry_record(self):
        rec = self.records[0]
        self.assertEqual(rec["stage"], "vs")
        self.assertEqual(rec["entries"], 1)
        self.assertEqual(rec["distinct_spans"], 1)
        self.assertEqual(rec["duplicate_spans"], 0)
        self.assertTrue(rec["index_verified"])
        prog = rec["programs"][0]
        self.assertEqual(prog["full_span"]["status"], "complete")
        self.assertEqual(prog["first_endpgm_offset"], "0x8")
        self.assertEqual(prog["wave_size"] if "wave_size" in prog else rec["wave_size"], 32)
        self.assertFalse(rec["wave64"])
        self.assertEqual(rec["wave_evidence"]["source"], "default")
        self.assertEqual(rec["span_region_bytes"],
                         fullspan.SPAN_PREFIX_BYTES + prog["code_bytes"])

    def test_trailing_code_record(self):
        rec = self.records[1]
        prog = rec["programs"][0]
        self.assertEqual(prog["full_span"]["status"], "complete")
        self.assertEqual(prog["full_span"]["tail_class"], "trailing-segment")
        self.assertEqual(len(prog["segments"]), 2)
        self.assertEqual(prog["trailing_bytes_after_first_endpgm"], 8)
        # this container, the truncated one and the illegal-tail one all carry
        # bytes after s_endpgm
        self.assertEqual(self.summary["span_boundaries"]
                         ["containers_with_trailing_bytes_after_first_endpgm"], 3)

    def test_duplicate_span_record(self):
        rec = self.records[2]
        self.assertEqual(rec["entries"], 2)
        self.assertEqual(rec["distinct_spans"], 1)
        self.assertEqual(rec["duplicate_spans"], 1)
        self.assertEqual(rec["programs"][0]["code_sha256"],
                         rec["programs"][1]["code_sha256"])

    def test_truncated_span_record(self):
        rec = self.records[3]
        prog = rec["programs"][0]
        self.assertEqual(prog["full_span"]["status"], "refused")
        self.assertEqual(prog["full_span"]["refusal"]["kind"], "truncated")
        self.assertEqual(prog["full_span"]["refusal"]["remaining_bytes"], 4)
        self.assertIn("truncated instruction at +0xc", prog["full_span"]["reason"])
        self.assertEqual(self.summary["full_span"]["refused_entries"], 2)
        self.assertEqual(self.summary["full_span"]["complete_entries"], 5)

    def test_wave64_record(self):
        rec = self.records[4]
        self.assertEqual(rec["stage"], "ps")
        self.assertEqual(rec["wave_size"], 64)
        self.assertTrue(rec["wave64"])
        self.assertEqual(rec["wave_evidence"]["source"], "marker")
        self.assertIn("s_and_saveexec_b64", rec["wave_evidence"]["markers"])
        self.assertEqual(self.summary["wave_size"]["wave64"], 1)
        self.assertEqual(self.summary["wave_size"]["wave32"], 5)

    def test_illegal_tail_record(self):
        rec = self.records[5]
        prog = rec["programs"][0]
        refusal = prog["full_span"]["refusal"]
        self.assertEqual(prog["full_span"]["status"], "refused")
        self.assertEqual(refusal["kind"], "illegal-word")
        self.assertEqual(refusal["shape"], "SOPC op 0x1c")
        self.assertEqual(refusal["offset"], "0xc")
        self.assertEqual(refusal["word"], "0xbf1c5b29")
        self.assertEqual(refusal["enc"], "SOPC")
        self.assertEqual(refusal["op"], "0x1c")
        self.assertEqual(refusal["decoder"], "illegal")
        # no LLVM in this run, so the tail cannot be classified either way
        self.assertEqual(refusal["tail"], "unknown")
        self.assertIn("has no gfx1013 instruction", prog["full_span"]["reason"])

    def test_residual_block_names_every_refusal(self):
        residual = self.summary["residual"]
        self.assertEqual(residual["refused_entries"], 2)
        self.assertEqual(residual["by_kind"], {"illegal-word": 1, "truncated": 1})
        self.assertEqual(residual["illegal_entries"], 1)
        self.assertEqual(residual["truncated_entries"], 1)
        self.assertEqual(residual["decode_gap_entries"], 0)
        self.assertEqual(residual["illegal_shapes"], {"SOPC op 0x1c": 1})
        offsets = {entry["shape"]: entry for entry in residual["offsets"]}
        self.assertEqual(offsets["SOPC op 0x1c"]["offset"], "0xc")
        self.assertEqual(offsets["SOPC op 0x1c"]["word"], "0xbf1c5b29")
        self.assertEqual(offsets["SOPC op 0x1c"]["remaining_bytes"], 8)

    def test_llvm_reported_unavailable(self):
        self.assertEqual(self.summary["llvm"]["unavailable_entries"], 7)
        self.assertEqual(self.summary["llvm"]["agreed_entries"], 0)

    def test_per_stage_counts(self):
        self.assertEqual(self.summary["stages"]["vs"]["containers"], 5)
        self.assertEqual(self.summary["stages"]["ps"]["containers"], 1)

    def test_no_game_data_written_under_tools(self):
        for path in TOOL.rglob("*"):
            if path.is_file():
                self.assertNotIn(path.suffix.lower(), (".bin", ".rpf", ".sco"),
                                 f"generated binary under tools/: {path}")


if __name__ == "__main__":
    unittest.main(verbosity=2)
