/* decompress.h -- private, clean-room decompression helpers for xcrdapi.c.
 *
 * Three formats are recognised:
 *
 *   zlib / DEFLATE   RFC 1950 (wrapper) and RFC 1951 (blocks).  The decoder
 *                    below is written from the RFC text only; no third-party
 *                    source is included.
 *   BCPK             a deliberately small host container used by the synthetic
 *                    tests.  It is NOT the shipped Xbox BCPack rANS stream.
 *   BCPack           the shipped Xbox chunk layout.  The layers that are
 *                    *verified* by tools/bcpack are implemented here (48-byte
 *                    main header, main states, lane-1 constant rANS state for
 *                    S = min(N, 65536), lookahead round, the four 0x9a index
 *                    records).  The successor symbol model is NOT recovered,
 *                    so a real chunk still ends in a named E_NOTIMPL refusal
 *                    and never writes a byte of output.
 *
 * The BCPack constants and recurrences in decompress.c are ported from
 * tools/bcpack (bcpack/rans.py, records.py, trace.py, prefix_records.py,
 * geometry.py) which are MIT-licensed original work of this repository; the
 * module docstrings there cite the public community description the coder was
 * recovered from.  No vendor SDK, header, binary or NDA material is involved.
 */
#ifndef GDKHOST_DECOMPRESS_H
#define GDKHOST_DECOMPRESS_H

#include "internal.h"

/* ERROR_INVALID_DATA: a layer the format fixes was contradicted, so the
 * stream is not a BCPack chunk this host understands. */
#define GDKHOST_E_INVALID_DATA ((gdkhost_hresult)0x8007000D)

/* Inflate a zlib-wrapped DEFLATE stream.  Returns S_OK and sets *out_size on
 * success.  Returns GDKHOST_E_INVALIDARG for a malformed stream or a bad
 * header, GDKHOST_E_OUTOFMEMORY when the output does not fit, and
 * GDKHOST_E_NOTIMPL for a zlib preset-dictionary stream. */
gdkhost_hresult gdkhost__zlib_inflate(const void* source, size_t source_size,
                                      void* destination,
                                      size_t destination_capacity,
                                      size_t* out_size);

/* ------------------------------------------------------------------ */
/* BCPack                                                             */
/* ------------------------------------------------------------------ */

/* rANS coder constants (bcpack/rans.py).  M is the probability precision,
 * L the state lower bound, RENORM_LIMIT the encoder's flush threshold. */
#define GDKHOST_RANS_M            ((uint32_t)1u << 16)
#define GDKHOST_RANS_L            ((uint32_t)1u << 24)
#define GDKHOST_RANS_RENORM_LIMIT ((uint32_t)1u << 16)

/* Fixed main header: 8 lanes x 6 column-interleaved bytes. */
#define GDKHOST_BCPACK_LANES       8u
#define GDKHOST_BCPACK_RECORD_BYTES 6u
#define GDKHOST_BCPACK_HEADER_BYTES 48u
/* Blocks per BCPack sub-stream: the 16-bit lane counter caps at 65536. */
#define GDKHOST_BCPACK_SUBSTREAM_BLOCKS 65536u

/* Verified-layer trace.  Every entry is a layer tools/bcpack has checked
 * against shipped bytes; a layer is only marked verified when the implemented
 * check passed exactly.  Nothing here is a decode of BC blocks. */
#define GDKHOST_BCPACK_LAYER_COUNT 7u

#define GDKHOST_BCPACK_LAYER_CONTAINER   0u
#define GDKHOST_BCPACK_LAYER_HEADER      1u
#define GDKHOST_BCPACK_LAYER_MAIN_STATES 2u
#define GDKHOST_BCPACK_LAYER_LANE1       3u
#define GDKHOST_BCPACK_LAYER_LOOKAHEAD   4u
#define GDKHOST_BCPACK_LAYER_INDEX_GROUP 5u
#define GDKHOST_BCPACK_LAYER_SUCCESSOR   6u

/* Per-layer state.  "Absent" is not a failure: a chunk outside the isolated
 * cohort simply has no four-0x9a group or no successor selector block. */
#define GDKHOST_BCPACK_LAYER_NOT_REACHED 0u
#define GDKHOST_BCPACK_LAYER_VERIFIED    1u
#define GDKHOST_BCPACK_LAYER_FAILED      2u
#define GDKHOST_BCPACK_LAYER_ABSENT      3u

typedef struct gdkhost_bcpack_report {
    uint32_t struct_size;
    uint32_t version;
    uint32_t layer_state[GDKHOST_BCPACK_LAYER_COUNT];
    uint32_t layer_value[GDKHOST_BCPACK_LAYER_COUNT];
    uint32_t lane1_mode;         /* record mode byte of lane 1 */
    uint32_t lane1_symbols;      /* S = min(N, 65536), 0 when not computed */
    uint32_t lane1_budget;       /* record's declared renormalisation bytes */
    uint32_t lane1_model_bytes;  /* bytes the pure constant encoder emits */
    uint32_t index_records;      /* 0x9a records that decoded exactly */
    uint32_t successor_selectors;/* fragment-mode selector bytes seen */
    uint64_t bytes_consumed;     /* bytes covered by verified layers */
    uint64_t bytes_unmodelled;   /* bytes from the first unmodelled layer on */
    gdkhost_hresult refusal;     /* the HRESULT the caller should return */
    char reason[224];            /* named first-unmodelled layer / failure */
} gdkhost_bcpack_report;

/* Static, never-NULL layer name ("container", "lane1_exact_S", ...). */
const char* gdkhost__bcpack_layer_name(uint32_t layer);

/* Constant-lane rANS encoder series: state and renormalisation-byte count for
 * `symbols` copies of the repeated symbol under mode k (4 / 8 / 32).  This is
 * ConstantSeries.state()/byte_count() from bcpack/rans.py. */
gdkhost_hresult gdkhost__rans_constant_series(uint32_t symbols, uint32_t k,
                                             uint32_t* out_state,
                                             uint32_t* out_bytes);

/* Decode `symbols` copies of the repeated symbol from a constant-lane rANS
 * stream.  `bytes`/`byte_count` is the record's declared budget.  On success
 * *out_final_state is GDKHOST_RANS_L and *out_consumed is byte_count. */
gdkhost_hresult gdkhost__rans_decode_constant(uint32_t state, uint32_t k,
                                             const uint8_t* bytes,
                                             size_t byte_count,
                                             uint32_t symbols,
                                             uint32_t* out_final_state,
                                             size_t* out_consumed);

/* Verify the BCPack layers tools/bcpack proves on a real (non-BCPK) chunk.
 *
 * `decoded_size` is the request's uncompressed size and `bytes_per_block` the
 * BC block size of the destination format (8 for BC1/BC4, 16 for BC3/BC5/
 * BC6H/BC7, 0 when the destination does not declare one).  A zero
 * `bytes_per_block` leaves the lane-1 layer not-reached rather than guessing.
 *
 * Returns:
 *   S_OK           every implemented layer verified; the chunk is well formed
 *                  but the successor symbol model is unmodelled, so
 *                  report->refusal is E_NOTIMPL and report->reason names it.
 *   E_INVALID_DATA a verified layer was contradicted (the stream is not a
 *                  BCPack chunk this host understands); reason names it.
 *   E_NOTIMPL      the stream is shorter than the 48-byte main header.
 *   E_POINTER      NULL source or a source_size of 0.
 * `report` may be NULL.  No output buffer is ever written. */
gdkhost_hresult gdkhost__bcpack_verify(const void* source, size_t source_size,
                                       uint32_t decoded_size,
                                       uint32_t bytes_per_block,
                                       gdkhost_bcpack_report* report);

/* Unpack the host BCPK container (see decompress.c).  A real BCPack chunk is
 * verified layer by layer and then refused with a named E_NOTIMPL; nothing is
 * ever written on failure. */
gdkhost_hresult gdkhost__bcpack_unpack(const void* source, size_t source_size,
                                       void* destination,
                                       size_t destination_capacity,
                                       size_t* out_size);

/* Same as gdkhost__bcpack_unpack but records the verified-layer trace for a
 * real chunk.  The host container path leaves `report` zeroed. */
gdkhost_hresult gdkhost__bcpack_unpack_report(const void* source,
                                              size_t source_size,
                                              uint32_t decoded_size,
                                              uint32_t bytes_per_block,
                                              void* destination,
                                              size_t destination_capacity,
                                              size_t* out_size,
                                              gdkhost_bcpack_report* report);

#endif /* GDKHOST_DECOMPRESS_H */
