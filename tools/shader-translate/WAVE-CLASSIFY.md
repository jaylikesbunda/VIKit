# Wave32/Wave64 classifier and compact shader-hash index

`wave_classify.py` answers one question per native code span: **does this span
depend on more than 32 active lanes?**  `shader_index.py` turns the same
classification into a fixed-size, C-loadable index keyed by a 64-bit code hash.

Both are **static** tools.  They walk the shipped gfx1013 instruction bytes and
read opcode fields.  They do not execute, emulate or translate a shader, and
they do not claim a Wave64 lowering exists.  No external code, disassembler,
game data or generated table is used; the only inputs are this repository's own
encoding facts (`rdna2.py`) and the archive named on the command line.

## Commands

```powershell
# Classify every unique span (measured run, all stages)
python tools\shader-translate\wave_classify.py scan `
  --archive ".\package\shaders.rpf" `
  --programs ".\extract\shader-xdat\programs.tsv" `
  --out ".\extract\shader-translate\wave-classify-run\wave-classes.json" `
  --crosscheck 2000

# Build the compact index (JSON + packed binary)
python tools\shader-translate\shader_index.py build `
  --archive ".\package\shaders.rpf" `
  --programs ".\extract\shader-xdat\programs.tsv" `
  --out-dir ".\extract\shader-translate\wave-classify-run"

python tools\shader-translate\shader_index.py stats  --index <dir>\shader-index.json
python tools\shader-translate\shader_index.py lookup --index <dir>\shader-index.json --hash <hex>
python tools\shader-translate\shader_index.py layout
python tools\shader-translate\wave_classify.py classify --code <code.bin>
python tools\shader-translate\wave_classify.py rules

# Tests (synthetic listings + bounded read-only corpus smoke; no archive needed
# for the synthetic set)
python -m pytest tools\shader-translate\test_wave_classify.py -q
python -m pytest tools\shader-translate\test_shader_index.py -q
```

`--limit N` bounds unique spans per stage (0 = all).  `--stages vs,ps,...`
restricts the stage set.  `--crosscheck N` runs the strict subset decoder on at
most N examined spans and records agreement.

## Why a word walker, not the strict decoder

The strict subset decoder (`rdna2.decode`) models a small translation surface and
refuses **13,261 of the 15,110** unique spans.  A classifier that only looked at
decodable spans would miss the 4,756 mesh spans, all of which carry
`v_mbcnt_hi_u32_b32`.

`walk()` therefore advances through the stream using only the RDNA2
encoding-class size rules (which do not depend on opcode support), then reads the
opcode and operand fields directly.  The size rules mirror `rdna2.decode`
exactly, including SOP1/SOP2/SOPC literals, SOPK `s_setreg_imm32_b32`, VOP2
`madmk/madak/fmaak`, VOP1/VOP2/VOPC literals and SDWA/DPP, VOP3/VOP3P literals
(with the VOP3 interpolation `ATTR/CHAN/HIGH` src0 exception), and MIMG NSA
address words.

Validation (measured):

* `walk()` reached `s_endpgm` for **15,110 / 15,110** spans with **0** unknown
  encoding classes.
* On the **1,849** spans the strict decoder accepts, the walker's dependent and
  weak rule sets match the decoder's exactly: **1,849 / 1,849 agree, 0
  disagreements**.
* The full scan's bounded cross-check (`--crosscheck 2000`) decoded 795 spans and
  agreed on all 795.

## Classes

| class | meaning |
| --- | --- |
| `wave64_dependent` | a positive marker proves the shipped result needs lanes 32..63 |
| `wave32_safe` | a 64-bit EXEC/VCC/mask form or an intra-row lane feature is present, but no marker; only the low 32 mask bits can matter, so running it as Wave32 is self-consistent |
| `undetermined` | a lane feature whose bound is not statically proven (dynamic `v_readlane`/`v_writelane` lane, or a 64-bit ballot reduction), or the stream did not walk; **absence of a marker is not proof of safety**, so it is not upgraded |
| `not_wave64` | no 64-bit EXEC/VCC/mask form and no lane feature: plain Wave32-shaped code |

A **wave64 entry** is a span with a 64-bit EXEC/VCC/mask form or a lane-index /
permute feature.  The split of those entries is the headline number.

## Exact rules

`wave_classify.py rules` prints this table.  A span is `wave64_dependent` if any
`dependent` rule fires; `wave32_safe` if it is an entry with no
`dependent`/`weak` rule; `undetermined` if a `weak` rule fires (and no
`dependent`); otherwise `not_wave64`.

| rule | class | exact reason |
| --- | --- | --- |
| `mbcnt_hi` | dependent | `v_mbcnt_hi_u32_b32` adds 32 to the lane id; the result is only correct when lanes 32..63 exist |
| `permlanex16` | dependent | `v_permlanex16_b32` exchanges data across the 16-lane group boundary; the shipped use assumes the 64-lane wave model |
| `readlane_lane_ge32` | dependent | `v_readlane`/`v_writelane` names a constant lane index >= 32, which does not exist in a 32-lane wave |
| `ds_swizzle_cross_half` | dependent | `ds_swizzle_b32` pattern maps a lane in 0..31 to a source >= 32 (or the reverse) under a flat 64-lane interpretation |
| `exec_hi_write` | dependent | direct write to `exec_hi`: the high EXEC half only exists for lanes 32..63 |
| `exec_hi_read` | dependent | `exec_hi` is read as a value: a scalar data dependency on lanes 32..63 |
| `vcc_hi_read` | dependent | `vcc_hi` is read as a value: the high half of a ballot, a data dependency on lanes 32..63 |
| `readlane_dynamic_lane` | weak | `v_readlane`/`v_writelane` lane index is dynamic; the 0..63 bound is not statically proven |
| `ballot_b64_reduce` | weak | `s_bcnt1_i32_b64`/`s_ff1_i32_b64` over vcc/exec consumes both 32-bit halves; in Wave32 `vcc_hi` is always 0 so the low result is self-consistent, but the shipped 64-lane intent is not proven |
| `exec64_mask` | safe | 64-bit EXEC mask save/restore/boolean; only the low 32 bits can matter in Wave32 |
| `vcc64_mask` | safe | 64-bit VCC mask boolean; `vcc_hi` is always 0 in Wave32 |
| `b64_pair_other` | safe | 64-bit scalar pair operation that does not touch EXEC/VCC lane masks |
| `dpp_intra_row` | safe | DPP16/DPP8 permutes within a 16-lane row and never crosses lane 31/32 |
| `ds_swizzle_intra32` | safe | `ds_swizzle_b32` pattern stays within 32-lane groups |
| `mbcnt_lo` | safe | `v_mbcnt_lo_u32_b32` produces the low-half lane id and is correct in both wave widths when no `v_mbcnt_hi` follows |
| `readlane_lane_lt32` | safe | `v_readlane`/`v_writelane` constant lane index < 32 exists in Wave32 |
| `cndmask_mask` | info | `v_cndmask` selects per lane from vcc; mask use, no cross-half flow |
| `vcmpx_exec` | info | `v_cmpx` writes EXEC; a lane mask, no cross-half data flow |

Notes on two conservative choices:

* **DPP is not cross-half.**  In gfx10 every DPP16/DPP8 control (`quad_perm`,
  `row_shl/shr/ror`, `row_mirror`, `row_half_mirror`, `row_share`, `row_xmask`)
  is a 16-lane-row operation, so it never crosses lane 31/32.  It is recorded as
  safe evidence.
* **DS swizzle is flagged conservatively.**  The swizzle pattern is a 5-bit lane
  permutation, which in the documented 32-lane-group model never crosses lane
  31/32.  We still flag a pattern whose *flat 64-lane* source map reaches across
  31/32 (`SWAP` and wider `BITMASK_PERM`) as dependent, because a false "safe" is
  worse than a false "dependent" here.  `QUAD_PERM`, `BROADCAST(<=32)`,
  `SWAP(<=31)`, `REVERSE(<=32)` and low-5-bit `BITMASK_PERM` are intra-32.

## Measured run (this archive, 2026-11-23)

Archive: `package/shaders.rpf`
Program table: `extract/shader-xdat/programs.tsv`
Native program instances: **26,698** across **26,503 distinct containers**
(195 containers carry a second program variant, `variant_index = 1`).
Unique code spans (deduplicated by `(stage, code_sha256)`): **15,110**.

| stage | native | unique | `wave64_dependent` | `wave32_safe` | `undetermined` | `not_wave64` | wave64 entries |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| vertex (`vs_6_6`) | 2,431 | 1,219 | 15 | 1,058 | 0 | 146 | 1,073 |
| pixel (`ps_6_6`) | 12,101 | 6,572 | 1,065 | 5,065 | 191 | 251 | 6,321 |
| compute (`cs_6_6`) | 2,689 | 2,559 | 705 | 842 | 359 | 653 | 1,906 |
| geometry (`gs_6_6`) | 195 | 4 | 4 | 0 | 0 | 0 | 4 |
| mesh (`ms_6_6`) | 9,282 | 4,756 | 4,756 | 0 | 0 | 0 | 4,756 |
| **total** | **26,698** | **15,110** | **6,545** | **6,965** | **550** | **1,050** | **14,060** |

Wave64 entries split: **6,545 dependent / 6,965 safe / 550 undetermined** of
14,060 entries.  The 1,050 `not_wave64` spans carry no 64-bit mask form and no
lane feature.

Dependent evidence (spans with each rule; a span can have several):

| strong-rule set | spans |
| --- | ---: |
| `mbcnt_hi` only | 4,795 |
| `permlanex16` only | 1,204 |
| `permlanex16` + `readlane_lane_ge32` | 242 |
| `mbcnt_hi` + `permlanex16` + `readlane_lane_ge32` | 111 |
| `ds_swizzle_cross_half` + `mbcnt_hi` | 45 |
| `exec_hi_write` + `mbcnt_hi` + `permlanex16` + `readlane_lane_ge32` | 31 |
| `exec_hi_read` + `mbcnt_hi` | 25 |
| `ds_swizzle_cross_half` + `readlane_lane_ge32` | 22 |
| `ds_swizzle_cross_half` + `mbcnt_hi` + `readlane_lane_ge32` | 20 |
| `ds_swizzle_cross_half` only | 18 |
| `readlane_lane_ge32` only | 13 |
| other combinations | 19 |

Undetermined: 509 spans with a dynamic `v_readlane`/`v_writelane` lane index,
41 spans with only a 64-bit ballot reduction.

Per-rule span counts: `mbcnt_hi` 5,040, `permlanex16` 1,605,
`readlane_lane_ge32` 457, `ds_swizzle_cross_half` 107, `exec_hi_read` 35,
`exec_hi_write` 34, `vcc_hi_read` 4 (dependent); `readlane_dynamic_lane` 935,
`ballot_b64_reduce` 166 (weak); `exec64_mask` 11,616, `b64_pair_other` 10,575,
`vcc64_mask` 9,668, `mbcnt_lo` 5,143, `ds_swizzle_intra32` 3,887,
`dpp_intra_row` 2,732, `readlane_lane_lt32` 2,117 (safe); `vcmpx_exec` 13,621,
`cndmask_mask` 13,554 (info).

## Runtime

Both tools are single-process.  Container inflate is cheap; walking the
instruction stream dominates.

| run | spans | elapsed | load | classify | rate |
| --- | ---: | ---: | ---: | ---: | ---: |
| `wave_classify.py scan` (all stages) | 15,110 | **141 s** (182 s cold) | 15.7 s | 124.5 s | 107 spans/s |
| `shader_index.py build` (all stages) | 15,110 | **144 s** (199 s cold) | 16.5 s | 125.7 s | 105 spans/s |

Wall time varies with machine load (the scan was measured at 141 s and 182 s on
two runs).  The per-span classification is a pure function of the code bytes; the
only I/O is a read-only `mmap` of the archive.  `--limit` scales linearly.

## Compact index

`shader_index.py build` writes `shader-index.json` (audit form) and
`shader-index.bin` (packed records).  One record per unique span, keyed by
`hash = first 8 bytes of sha256(code)`, little-endian.  Measured:
15,110 records, 1,208,832 bytes (32-byte header + 15,110 x 80-byte record),
**0** 64-bit hash collisions.

Header (32 bytes):

| offset | size | field |
| ---: | ---: | --- |
| 0 | 8 | magic `W64IDX01` |
| 8 | 4 | version (1) |
| 12 | 4 | record_count |
| 16 | 4 | record_size (80) |
| 20 | 4 | header_size (32) |
| 24 | 4 | flags (bit0 = sorted by hash) |
| 28 | 4 | reserved |

Record (80 bytes):

| offset | size | field |
| ---: | ---: | --- |
| 0 | 8 | `hash` (u64, first 8 bytes of sha256(code), little-endian) |
| 8 | 4 | `payload_offset` (archive byte offset of the representative container) |
| 12 | 4 | `container_id` (0-based row index in `programs.tsv`, i.e. the program instance) |
| 16 | 4 | `unique_span_id` (stable ordinal over spans sorted by `(stage, sha256)`) |
| 20 | 4 | `code_len` |
| 24 | 4 | `isg1_digest` (first 4 bytes of sha256(ISG1 part), 0 if absent) |
| 28 | 4 | `osg1_digest` |
| 32 | 4 | `psv0_digest` |
| 36 | 4 | `native_count` (containers sharing this span) |
| 40 | 1 | `stage` (1=vs 2=ps 3=cs 4=gs 5=hs 6=ds 7=ms) |
| 41 | 1 | `wave_class` (0=undetermined 1=wave32_safe 2=wave64_dependent 3=not_wave64) |
| 42 | 1 | `flags` (bit0 ISG1, bit1 OSG1, bit2 PSV0, bit3 container_ok, bit4 walked to `s_endpgm`, bit5 64-bit mask use, bit6 wave64 entry) |
| 43 | 1 | reserved |
| 44 | 4 | reserved2 |
| 48 | 32 | `code_sha256` |

A C reader needs only this (little-endian, packed):

```c
#include <stdint.h>
#pragma pack(push, 1)
typedef struct {
    uint64_t hash;
    uint32_t payload_offset, container_id, unique_span_id, code_len;
    uint32_t isg1_digest, osg1_digest, psv0_digest, native_count;
    uint8_t  stage, wave_class, flags, reserved;
    uint32_t reserved2;
    uint8_t  code_sha256[32];
} w64_index_record;             /* 80 bytes */
typedef struct {
    char     magic[8];          /* "W64IDX01" */
    uint32_t version, record_count, record_size, header_size, flags, reserved;
} w64_index_header;             /* 32 bytes */
#pragma pack(pop)
```

The packed binary is sorted ascending by `hash` (header flag bit0), so a C
loader can binary-search by `hash` without a side table; the JSON `entries` stay
in `unique_span_id` order (sorted by `(stage, sha256)`) for audit.  The JSON
entries carry the same fields plus the per-span `strong_rules`,
`weak_rules`, `safe_rules`, `refusal_reasons`, `has_64bit_mask_use`,
`has_lane_feature`, `is_wave64_entry`, `walked_instructions` and
`instruction_count`.  The JSON and binary are cross-checked in
`test_shader_index.py` (equal count, equal hash/stage/class/sha per record).

## Files

- `tools/shader-translate/wave_classify.py` - walker, rule table, classifier, CLI.
- `tools/shader-translate/shader_index.py` - index builder, packed binary, CLI.
- `tools/shader-translate/test_wave_classify.py` - 30 synthetic + bounded
  read-only corpus controls.
- `tools/shader-translate/test_shader_index.py` - 10 layout/round-trip/bounded
  build controls.
- `extract/shader-translate/wave-classify-run/wave-classes.json` - full scan.
- `extract/shader-translate/wave-classify-run/shader-index.json` - full index.
- `extract/shader-translate/wave-classify-run/shader-index.bin` - packed index.

## Not claimed

- No shader is translated, validated with DXC, compared on a GPU or admitted.
- No Wave64 execution, interpretation, emulation or lowering is implemented.
- The classifier is a static heuristic over opcode fields; it does not prove the
  absence of cross-half dataflow that no modelled instruction can express.
- `wave32_safe` means "no cross-half marker found and the stream walked"; it is
  not a semantic-equivalence proof against a Wave64 run.
- The counts describe this archive and this walker, not RDNA2 hardware.
