# BCPack in the DStorage path

`DSTORAGE_COMPRESSION_FORMAT_BCPK` (host value `0xE1`) used to be a single
`E_NOTIMPL` for anything that was not the synthetic `BCPK` container. It now
runs the layers `tools/bcpack` proves, and then refuses with a **named reason**
at the first layer that is still open.

Code: `src/decompress.c` (BCPack section), `src/decompress.h`. Reference:
`tools/bcpack` (`bcpack/rans.py`, `records.py`, `trace.py`,
`prefix_records.py`, `geometry.py`, `successor.py`). Tests:
`tests/bcpack_decode_test.c` (89 checks) and the BCPack cases in
`tests/dstorage_gpu_test.c`.

## What is implemented (verified layers)

| layer | check in C | reference |
|---|---|---|
| `container_exact` | at least the 48-byte main header | `trace_replay.trace_chunk` |
| `header_read` | 8 lanes × 6 column-interleaved bytes; byte `r` of lane `l` is stream byte `r*8 + l` | `records.parse_header` |
| `main_states_in_range` | every effective state in `[2^24, 2^32)`; a length-coded lane takes its 7th byte at `48 + rank` | `trace.effective_states` |
| `lane1_exact_S` | lane 1 is `dc`/`dd`/`de`; `S = min(N, 65536)`, `N = decoded / bytes_per_block`; the stored state and declared budget equal the pure constant encoder series; when no other lane can consume a byte, the real rANS decoder runs and must close on `L` | `rans.ConstantSeries`, `geometry.substream_blocks` |
| `lookahead_round` | the 7th record byte of every length-coded lane sits at `48 + rank` | `trace.seventh_byte_lanes` |
| `index_group_0x9a` | the four column-interleaved index records decode exactly: every symbol in the fitted two-interval model (`frequency 8164`, `start 30840`), payload fully consumed, terminal state exactly `L` | `prefix_records.parse` / `decode_record` |
| `successor_selectors` | eight fragment-mode bytes (bit 4 set, low five bits `0x10..0x1e`) after the group | `successor.is_fragment_mode` |

The constant-lane rANS coder is ported exactly: `M = 2^16`, `L = 2^24`, byte
renormalisation, `x` starts at `L`, the repeated symbol owns slots `[1, 1+f)`
with `f = M - K` and `K ∈ {4, 8, 32}` for `dc`/`dd`/`de`. The encoder series
`x' = (x / f << 16) + x % f + 1`, masked to 32 bits, reproduces
`bcpack/rans.py` on all 18 samples in `tests/bcpack_fixture.h` (k = 4/8/32,
`S` up to 65536, including the 32-bit wrap).

## What is still open (the named refusal)

`successor_symbol_model`. The eight fragment header bytes are visible but their
state/length fields and symbol models are not recovered, and the read-only
package contains no independent reference BC output. `tools/bcpack` already
falsified the obvious candidates (eight `[mode][len16][state:4]` records: 2.65 %
state validity against a 96.9 % random null; every simple declared-length
tiling: 0 / 2526 chunks). Guessing there would emit garbage texture data, so the
host refuses.

The refusal is `E_NOTIMPL` and `gdkhost_bcpack_report.reason` names the layer,
the first unmodelled byte and the total stream size, for example:

```
successor_symbol_model: first unmodelled byte 360 of 368; the eight fragment
headers are visible but their state/length fields and symbol models are
unmodelled
```

`gdkhost__bcpack_unpack` never writes a byte on a real chunk; the test fills the
destination with `0xAA` and asserts it is untouched.

## Failure policy

| condition | HRESULT |
|---|---|
| shorter than the 48-byte main header | `E_NOTIMPL` (not a BCPack chunk) |
| a main lane state below `L` | `E_INVALID_DATA` |
| lane 1 is not a constant record (BC6H/BC7 control lane) | layer absent, not an error |
| lane 1 state/budget does not match `S` | `E_INVALID_DATA` |
| lane 1 rANS decode does not close on `L` | `E_INVALID_DATA` |
| an `0x9a` record does not consume its payload exactly | `E_INVALID_DATA` |
| no block size supplied | lane 1 not reached; the other layers still verify |
| every implemented layer verified | `S_OK` from the verifier, then `E_NOTIMPL` from `unpack` |

`E_INVALID_DATA` means a layer the format *fixes* was contradicted, so the
stream is not a BCPack chunk this host understands. `E_NOTIMPL` means the stream
is understood as far as it goes and the rest is unmodelled.

## DStorage wiring

`queue_materialize` calls `gdkhost__bcpack_unpack_report` with the destination's
tight byte count as `decoded_size` and the destination subresource's
`bytes_per_block`. The report's reason is logged as
`DStorage: BCPack refused: <reason>`. `DSTORAGE_COMPRESSION_GDEFLATE` remains a
plain `E_NOTIMPL` and no EXE requests it; the message now says so.

## The `BCPK` host container is unchanged

`BCPK` (32-byte header, `version 1`, `block_size`, `block_count`,
`uncompressed_size`) still unpacks. It exists only so the synthetic tests can
exercise the dispatch path; it is not a claim about the shipped BCPack chunk.

## Reproducing the fixture

`tests/bcpack_fixture.h` is generated, not hand-written:

```powershell
python tools/bcpack/make_gdkhost_fixture.py `
    --out tools/gdk-host/tests/bcpack_fixture.h
```

It builds a synthetic chunk with `bcpack.prefix_records.repeated_record` and
`bcpack.rans.constant_series`: eight constant lanes, lane 1 = `0xde`, a zero
budget (chunk A, `S = 4096`) or a five-byte contiguous rANS payload (chunk B,
`S = 65536`), the four `0x9a` records and eight successor selector bytes. It
also carries 18 encoder-series samples for the differential check. No shipped
package byte and no game data is involved; the generator is deterministic.

## Licensing

The C port is original work of this repository, derived from `tools/bcpack`,
which is MIT-licensed original work whose docstrings cite the public community
description of the format. No vendor SDK, header, binary or NDA material is
used, and no target title package byte is read by the host or the tests.
