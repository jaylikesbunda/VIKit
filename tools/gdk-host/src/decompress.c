/* decompress.c -- clean-room zlib/DEFLATE decoder and a tiny BCPK container.
 *
 * The DEFLATE decoder follows RFC 1951 (stored, fixed-Huffman and dynamic-
 * Huffman blocks) and RFC 1950 (zlib wrapper).  It is written from the format
 * documents; no third-party decompressor source is copied or linked.
 *
 * BCPack: the shipped Xbox BCPack chunk is an rANS-coded format whose index,
 * lane and plane tables are still open in tools/bcpack.  This file therefore
 * does not pretend to decode one.  It recognises only a small host container
 * ("BCPK") used by the synthetic tests and refuses anything else.
 */
#include "decompress.h"

#include <stdlib.h>

/* ------------------------------------------------------------------ */
/* bit reader (LSB first, RFC 1951 3.1.1)                             */
/* ------------------------------------------------------------------ */
typedef struct bit_reader {
    const uint8_t* input;
    size_t length;
    size_t position;
    uint32_t bits;
    int count;
} bit_reader;

static void br_init(bit_reader* reader, const uint8_t* input, size_t length)
{
    reader->input = input;
    reader->length = length;
    reader->position = 0;
    reader->bits = 0;
    reader->count = 0;
}

static int br_bit(bit_reader* reader)
{
    int value;

    if (reader->count == 0) {
        if (reader->position >= reader->length) return -1;
        reader->bits = reader->input[reader->position++];
        reader->count = 8;
    }
    value = (int)(reader->bits & 1u);
    reader->bits >>= 1;
    reader->count--;
    return value;
}

static int br_bits(bit_reader* reader, int count, uint32_t* out)
{
    uint32_t value = 0;
    int i;

    for (i = 0; i < count; ++i) {
        int bit = br_bit(reader);
        if (bit < 0) return -1;
        value |= (uint32_t)bit << i;
    }
    *out = value;
    return 0;
}

/* Discard bits up to the next byte boundary. */
static void br_align(bit_reader* reader)
{
    reader->count = 0;
    reader->bits = 0;
}

/* ------------------------------------------------------------------ */
/* canonical Huffman decoder (RFC 1951 3.2.2)                          */
/* ------------------------------------------------------------------ */
#define GDKHOST_HUFF_MAX_BITS 15
#define GDKHOST_HUFF_MAX_SYMS 288

typedef struct huffman {
    uint16_t count[GDKHOST_HUFF_MAX_BITS + 1];
    uint16_t symbol[GDKHOST_HUFF_MAX_SYMS];
} huffman;

/* Returns 0 for a complete code, >0 for an incomplete one (which RFC 1951
 * permits for a single-symbol code), <0 for an over-subscribed code. */
static int huffman_build(huffman* table, const uint8_t* lengths, int symbols)
{
    uint16_t offsets[GDKHOST_HUFF_MAX_BITS + 1];
    int left = 1;
    int length;
    int symbol;

    memset(table->count, 0, sizeof table->count);
    for (symbol = 0; symbol < symbols; ++symbol) {
        if (lengths[symbol] > GDKHOST_HUFF_MAX_BITS) return -1;
        table->count[lengths[symbol]]++;
    }
    if (table->count[0] == symbols) return 0;

    for (length = 1; length <= GDKHOST_HUFF_MAX_BITS; ++length) {
        left <<= 1;
        left -= table->count[length];
        if (left < 0) return -1;
    }

    offsets[1] = 0;
    for (length = 1; length < GDKHOST_HUFF_MAX_BITS; ++length) {
        offsets[length + 1] =
            (uint16_t)(offsets[length] + table->count[length]);
    }
    for (symbol = 0; symbol < symbols; ++symbol) {
        if (lengths[symbol] != 0) {
            table->symbol[offsets[lengths[symbol]]++] = (uint16_t)symbol;
        }
    }
    return left;
}

static int huffman_decode(bit_reader* reader, const huffman* table)
{
    int code = 0;
    int first = 0;
    int index = 0;
    int length;

    for (length = 1; length <= GDKHOST_HUFF_MAX_BITS; ++length) {
        int bit = br_bit(reader);
        int count;

        if (bit < 0) return -1;
        code |= bit;
        count = table->count[length];
        if (code - first < count) return table->symbol[index + (code - first)];
        index += count;
        first += count;
        first <<= 1;
        code <<= 1;
    }
    return -1;
}

/* ------------------------------------------------------------------ */
/* DEFLATE tables (RFC 1951 3.2.5)                                    */
/* ------------------------------------------------------------------ */
static const uint16_t k_length_base[29] = {
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43,
    51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258
};
static const uint8_t k_length_extra[29] = {
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4,
    4, 4, 5, 5, 5, 5, 0
};
static const uint16_t k_distance_base[30] = {
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257,
    385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289,
    16385, 24577
};
static const uint8_t k_distance_extra[30] = {
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9,
    10, 10, 11, 11, 12, 12, 13, 13
};
static const uint8_t k_code_length_order[19] = {
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15
};

static int build_fixed_tables(huffman* literal, huffman* distance)
{
    uint8_t lengths[GDKHOST_HUFF_MAX_SYMS];
    int i;

    for (i = 0; i < 144; ++i) lengths[i] = 8;
    for (; i < 256; ++i) lengths[i] = 9;
    for (; i < 280; ++i) lengths[i] = 7;
    for (; i < 288; ++i) lengths[i] = 8;
    if (huffman_build(literal, lengths, 288) < 0) return -1;

    for (i = 0; i < 30; ++i) lengths[i] = 5;
    if (huffman_build(distance, lengths, 30) < 0) return -1;
    return 0;
}

/* ------------------------------------------------------------------ */
/* block decoders                                                     */
/* ------------------------------------------------------------------ */
typedef struct output_cursor {
    uint8_t* buffer;
    size_t capacity;
    size_t used;
} output_cursor;

static gdkhost_hresult copy_match(output_cursor* out, size_t distance,
                                  size_t length)
{
    size_t i;

    if (distance == 0 || distance > out->used) {
        return GDKHOST_E_INVALID_DATA;
    }
    if (length > out->capacity - out->used) {
        return GDKHOST_E_OUTOFMEMORY;
    }
    for (i = 0; i < length; ++i) {
        out->buffer[out->used] = out->buffer[out->used - distance];
        out->used++;
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult decode_huffman_block(bit_reader* reader,
                                            const huffman* literal,
                                            const huffman* distance,
                                            output_cursor* out)
{
    for (;;) {
        int symbol = huffman_decode(reader, literal);
        uint32_t extra = 0;
        size_t length;
        size_t copy_distance;
        int distance_symbol;
        gdkhost_hresult hr;

        if (symbol < 0) return GDKHOST_E_INVALID_DATA;
        if (symbol < 256) {
            if (out->used >= out->capacity) return GDKHOST_E_OUTOFMEMORY;
            out->buffer[out->used++] = (uint8_t)symbol;
            continue;
        }
        if (symbol == 256) return GDKHOST_S_OK;
        symbol -= 257;
        if (symbol >= 29) return GDKHOST_E_INVALID_DATA;
        if (br_bits(reader, k_length_extra[symbol], &extra) < 0) {
            return GDKHOST_E_INVALID_DATA;
        }
        length = (size_t)k_length_base[symbol] + extra;

        distance_symbol = huffman_decode(reader, distance);
        if (distance_symbol < 0 || distance_symbol >= 30) {
            return GDKHOST_E_INVALID_DATA;
        }
        if (br_bits(reader, k_distance_extra[distance_symbol], &extra) < 0) {
            return GDKHOST_E_INVALID_DATA;
        }
        copy_distance = (size_t)k_distance_base[distance_symbol] + extra;
        hr = copy_match(out, copy_distance, length);
        if (hr < 0) return hr;
    }
}

static gdkhost_hresult decode_stored_block(bit_reader* reader,
                                           output_cursor* out)
{
    uint32_t length;
    uint32_t complement;
    uint32_t i;

    br_align(reader);
    if (br_bits(reader, 16, &length) < 0) return GDKHOST_E_INVALID_DATA;
    if (br_bits(reader, 16, &complement) < 0) return GDKHOST_E_INVALID_DATA;
    if ((length ^ 0xFFFFu) != complement) return GDKHOST_E_INVALID_DATA;
    if ((size_t)length > out->capacity - out->used) {
        return GDKHOST_E_OUTOFMEMORY;
    }
    for (i = 0; i < length; ++i) {
        uint32_t byte;
        if (br_bits(reader, 8, &byte) < 0) return GDKHOST_E_INVALID_DATA;
        out->buffer[out->used++] = (uint8_t)byte;
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult decode_dynamic_block(bit_reader* reader,
                                            output_cursor* out)
{
    uint8_t code_lengths[19];
    uint8_t lengths[288 + 32];
    huffman code_length_table;
    huffman literal_table;
    huffman distance_table;
    uint32_t hlit;
    uint32_t hdist;
    uint32_t hclen;
    uint32_t value;
    int index;
    int total;
    int i;

    if (br_bits(reader, 5, &hlit) < 0) return GDKHOST_E_INVALID_DATA;
    if (br_bits(reader, 5, &hdist) < 0) return GDKHOST_E_INVALID_DATA;
    if (br_bits(reader, 4, &hclen) < 0) return GDKHOST_E_INVALID_DATA;
    hlit += 257;
    hdist += 1;
    hclen += 4;
    if (hlit > 286 || hdist > 30) return GDKHOST_E_INVALID_DATA;

    memset(code_lengths, 0, sizeof code_lengths);
    for (i = 0; i < (int)hclen; ++i) {
        if (br_bits(reader, 3, &value) < 0) return GDKHOST_E_INVALID_DATA;
        code_lengths[k_code_length_order[i]] = (uint8_t)value;
    }
    if (huffman_build(&code_length_table, code_lengths, 19) < 0) {
        return GDKHOST_E_INVALID_DATA;
    }

    total = (int)(hlit + hdist);
    memset(lengths, 0, sizeof lengths);
    index = 0;
    while (index < total) {
        int symbol = huffman_decode(reader, &code_length_table);
        uint32_t repeat;

        if (symbol < 0) return GDKHOST_E_INVALID_DATA;
        if (symbol < 16) {
            lengths[index++] = (uint8_t)symbol;
            continue;
        }
        if (symbol == 16) {
            uint8_t previous;
            if (index == 0) return GDKHOST_E_INVALID_DATA;
            if (br_bits(reader, 2, &repeat) < 0) return GDKHOST_E_INVALID_DATA;
            repeat += 3;
            previous = lengths[index - 1];
            if ((size_t)index + repeat > (size_t)total) {
                return GDKHOST_E_INVALID_DATA;
            }
            while (repeat-- != 0) lengths[index++] = previous;
            continue;
        }
        if (symbol == 17) {
            if (br_bits(reader, 3, &repeat) < 0) return GDKHOST_E_INVALID_DATA;
            repeat += 3;
        } else { /* 18 */
            if (br_bits(reader, 7, &repeat) < 0) return GDKHOST_E_INVALID_DATA;
            repeat += 11;
        }
        if ((size_t)index + repeat > (size_t)total) {
            return GDKHOST_E_INVALID_DATA;
        }
        while (repeat-- != 0) lengths[index++] = 0;
    }

    if (lengths[256] == 0) return GDKHOST_E_INVALID_DATA;
    if (huffman_build(&literal_table, lengths, (int)hlit) < 0) {
        return GDKHOST_E_INVALID_DATA;
    }
    if (huffman_build(&distance_table, lengths + hlit, (int)hdist) < 0) {
        return GDKHOST_E_INVALID_DATA;
    }
    return decode_huffman_block(reader, &literal_table, &distance_table, out);
}

/* ------------------------------------------------------------------ */
/* zlib wrapper                                                       */
/* ------------------------------------------------------------------ */
gdkhost_hresult gdkhost__zlib_inflate(const void* source, size_t source_size,
                                      void* destination,
                                      size_t destination_capacity,
                                      size_t* out_size)
{
    const uint8_t* input = (const uint8_t*)source;
    bit_reader reader;
    output_cursor out;
    uint8_t cmf;
    uint8_t flg;
    uint32_t last;
    uint32_t type;
    gdkhost_hresult hr;

    if (out_size) *out_size = 0;
    if (!source || !destination || !out_size) return GDKHOST_E_POINTER;
    if (source_size < 2) return GDKHOST_E_INVALIDARG;

    cmf = input[0];
    flg = input[1];
    if ((cmf & 0x0Fu) != 8u) return GDKHOST_E_INVALIDARG; /* deflate only */
    if ((((uint32_t)cmf << 8) + flg) % 31u != 0u) return GDKHOST_E_INVALIDARG;
    if ((flg & 0x20u) != 0u) return GDKHOST_E_NOTIMPL;     /* preset dict */

    br_init(&reader, input + 2, source_size - 2);
    out.buffer = (uint8_t*)destination;
    out.capacity = destination_capacity;
    out.used = 0;

    do {
        if (br_bits(&reader, 1, &last) < 0) return GDKHOST_E_INVALID_DATA;
        if (br_bits(&reader, 2, &type) < 0) return GDKHOST_E_INVALID_DATA;
        if (type == 0) {
            hr = decode_stored_block(&reader, &out);
        } else if (type == 1) {
            huffman literal;
            huffman distance;
            if (build_fixed_tables(&literal, &distance) < 0) {
                return GDKHOST_E_INVALID_DATA;
            }
            hr = decode_huffman_block(&reader, &literal, &distance, &out);
        } else if (type == 2) {
            hr = decode_dynamic_block(&reader, &out);
        } else {
            return GDKHOST_E_INVALID_DATA;
        }
        if (hr < 0) return hr;
    } while (last == 0u);

    *out_size = out.used;
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* BCPK host container                                                */
/* ------------------------------------------------------------------ */
/* 32-byte header: "BCPK", u32 version (1), u32 block_size, u32 block_count,
 * u32 reserved0, u32 reserved1, u64 uncompressed_size.  Payload is
 * block_count * block_size bytes of already block-compressed data.  This
 * container exists only so the synthetic DStorage test can exercise the
 * BCPack dispatch path; it is not a claim about the shipped BCPack chunk. */
#define GDKHOST_BCPK_HEADER_SIZE 32u

/* ------------------------------------------------------------------ */
/* BCPack: the layers tools/bcpack proves                             */
/* ------------------------------------------------------------------ */
/* The constants and recurrences below are a C port of tools/bcpack:
 *   bcpack/rans.py            constant model, encoder series, decode
 *   bcpack/records.py         column-interleaved 8x6 main header
 *   bcpack/trace.py           effective states, lookahead / 7th-byte lanes
 *   bcpack/prefix_records.py  four 0x9a index records, two-interval model
 *   bcpack/geometry.py        S = min(N, 65536), N = decoded / bytes_per_block
 *   bcpack/successor.py       fragment-mode selector byte shape
 * Those modules are original work of this repository; their docstrings cite
 * the public community description of the format.  Every rule ported here is
 * one of the layers the tools mark "verified"; the successor symbol model is
 * deliberately absent, so a real chunk always ends in a named refusal. */

static const char* const k_bcpack_layer_names[GDKHOST_BCPACK_LAYER_COUNT] = {
    "container_exact",
    "header_read",
    "main_states_in_range",
    "lane1_exact_S",
    "lookahead_round",
    "index_group_0x9a",
    "successor_selectors"
};

const char* gdkhost__bcpack_layer_name(uint32_t layer)
{
    if (layer >= GDKHOST_BCPACK_LAYER_COUNT) return "unknown";
    return k_bcpack_layer_names[layer];
}

/* Mode byte -> K for the constant lanes (bcpack/records.py K_BY_MODE). */
static uint32_t bcpack_k_from_mode(uint8_t mode)
{
    switch (mode) {
    case 0xDCu: return 4u;
    case 0xDDu: return 8u;
    case 0xDEu: return 32u;
    default: return 0u;
    }
}

/* Extension-plane record: type 0x10, parameter != 1 (records.py is_extension). */
static int bcpack_is_extension_mode(uint8_t mode)
{
    return (mode & 0x1Fu) == 0x10u && (mode >> 5) != 1u;
}

/* Fragment header byte: bit 4 set and low five bits in 0x10..0x1e
 * (bcpack/successor.py is_fragment_mode). */
static int bcpack_is_fragment_mode(uint8_t byte)
{
    return ((byte >> 4) & 1u) == 1u &&
           (byte & 0x1Fu) >= 0x10u && (byte & 0x1Fu) <= 0x1Eu;
}

static uint32_t bcpack_be32(const uint8_t* p)
{
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) |
           ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

gdkhost_hresult gdkhost__rans_constant_series(uint32_t symbols, uint32_t k,
                                             uint32_t* out_state,
                                             uint32_t* out_bytes)
{
    uint32_t frequency;
    uint64_t limit;
    uint32_t state;
    uint32_t emitted = 0u;
    uint32_t i;

    if (!out_state || !out_bytes) return GDKHOST_E_POINTER;
    if (k != 4u && k != 8u && k != 32u) return GDKHOST_E_INVALIDARG;
    frequency = GDKHOST_RANS_M - k;
    limit = (uint64_t)GDKHOST_RANS_RENORM_LIMIT * (uint64_t)frequency;
    state = GDKHOST_RANS_L;
    for (i = 0u; i < symbols; ++i) {
        while ((uint64_t)state >= limit) {
            state >>= 8;
            emitted++;
        }
        /* ConstantSeries.extend: x = (x // f << 16) + x % f + 1, masked to
         * 32 bits (the shipped series wraps and continues). */
        state = (uint32_t)((((uint64_t)state / frequency) << 16) +
                           (uint64_t)(state % frequency) + 1u);
    }
    *out_state = state;
    *out_bytes = emitted;
    return GDKHOST_S_OK;
}

gdkhost_hresult gdkhost__rans_decode_constant(uint32_t state, uint32_t k,
                                             const uint8_t* bytes,
                                             size_t byte_count,
                                             uint32_t symbols,
                                             uint32_t* out_final_state,
                                             size_t* out_consumed)
{
    uint32_t frequency;
    uint32_t x;
    size_t cursor = 0u;
    uint32_t i;

    if (!out_final_state || !out_consumed) return GDKHOST_E_POINTER;
    if (k != 4u && k != 8u && k != 32u) return GDKHOST_E_INVALIDARG;
    if (byte_count != 0u && !bytes) return GDKHOST_E_POINTER;

    /* StaticModel.constant(k) slot map: the repeated symbol owns slots
     * [1, 1+f), slot 0 and slots [1+f, M) are singletons.  Every singleton
     * decode is x >> 16 because its start equals its slot. */
    frequency = GDKHOST_RANS_M - k;
    x = state;
    for (i = 0u; i < symbols; ++i) {
        uint32_t slot = x & (GDKHOST_RANS_M - 1u);
        uint64_t next;

        if (slot == 0u) {
            next = (uint64_t)(x >> 16);
        } else if (slot < 1u + frequency) {
            next = (uint64_t)frequency * (uint64_t)(x >> 16) + slot - 1u;
        } else {
            next = (uint64_t)(x >> 16);
        }
        if (next > 0xFFFFFFFFu) return GDKHOST_E_INVALID_DATA;
        x = (uint32_t)next;
        while (x < GDKHOST_RANS_L) {
            if (cursor >= byte_count) return GDKHOST_E_INVALID_DATA;
            x = (x << 8) | (uint32_t)bytes[cursor];
            cursor++;
        }
    }
    *out_final_state = x;
    *out_consumed = cursor;
    return GDKHOST_S_OK;
}

typedef struct bcpack_lane {
    uint8_t raw[GDKHOST_BCPACK_RECORD_BYTES];
    uint8_t mode;
    uint32_t k;             /* non-zero for a constant (dc/dd/de) lane */
    uint32_t renorm_bytes;  /* constant lanes: declared payload bytes */
    uint32_t state;         /* effective state under H-MODE-1 */
    uint32_t record_bytes;  /* 6 or 7 */
} bcpack_lane;

/* Read the fixed 8x6 header and resolve each lane's effective state.  Byte
 * `r` of lane `l` is stream byte `r*8 + l`; a length-coded lane takes a 7th
 * byte at 48 + rank (bcpack/trace.py effective_states). */
static gdkhost_hresult bcpack_read_header(const uint8_t* data, size_t size,
                                          bcpack_lane lanes[GDKHOST_BCPACK_LANES])
{
    uint32_t seventh_count = 0u;
    uint32_t rank[GDKHOST_BCPACK_LANES];
    uint32_t lane;
    uint32_t r;

    if (size < GDKHOST_BCPACK_HEADER_BYTES) return GDKHOST_E_NOTIMPL;

    memset(rank, 0xFF, sizeof rank);
    for (lane = 0u; lane < GDKHOST_BCPACK_LANES; ++lane) {
        uint8_t mode = data[lane]; /* round 0 */
        if (bcpack_k_from_mode(mode) == 0u && !bcpack_is_extension_mode(mode)) {
            rank[lane] = seventh_count;
            seventh_count++;
        }
    }

    for (lane = 0u; lane < GDKHOST_BCPACK_LANES; ++lane) {
        bcpack_lane* rec = &lanes[lane];
        uint8_t mode;

        for (r = 0u; r < GDKHOST_BCPACK_RECORD_BYTES; ++r) {
            rec->raw[r] = data[r * GDKHOST_BCPACK_LANES + lane];
        }
        mode = rec->raw[0];
        rec->mode = mode;
        rec->k = bcpack_k_from_mode(mode);
        rec->record_bytes = GDKHOST_BCPACK_RECORD_BYTES;
        if (rec->k != 0u) {
            rec->renorm_bytes = (uint32_t)rec->raw[1] + 1u - 4u;
            rec->state = bcpack_be32(rec->raw + 2);
        } else if (bcpack_is_extension_mode(mode)) {
            rec->renorm_bytes = 0u;
            rec->state = bcpack_be32(rec->raw + 2);
        } else if (rank[lane] != 0xFFFFFFFFu &&
                   GDKHOST_BCPACK_HEADER_BYTES + rank[lane] < size) {
            uint8_t word[4];
            word[0] = rec->raw[3];
            word[1] = rec->raw[4];
            word[2] = rec->raw[5];
            word[3] = data[GDKHOST_BCPACK_HEADER_BYTES + rank[lane]];
            rec->state = bcpack_be32(word);
            rec->record_bytes = 7u;
        } else {
            rec->state = bcpack_be32(rec->raw + 2);
        }
    }
    return GDKHOST_S_OK;
}

/* The two-interval model of bcpack/prefix_records.py (fitted to
 * terrain_0_7 entry 71, lane 0 and checked exactly on the isolated cohort). */
#define GDKHOST_BCPACK_INDEX_FREQ  8164u
#define GDKHOST_BCPACK_INDEX_START 30840u

typedef struct bcpack_index_record {
    uint32_t state;
    const uint8_t* payload;
    size_t payload_size;
} bcpack_index_record;

/* Decode one 0x9a record exactly: every symbol must land in one of the two
 * known intervals, the payload must be consumed fully and the terminal state
 * must be exactly L.  Returns S_OK only in that case. */
static gdkhost_hresult bcpack_decode_index_record(const bcpack_index_record* rec)
{
    uint32_t state = rec->state;
    size_t cursor = 0u;
    size_t guard = 0u;
    size_t limit = rec->payload_size * 2u + 65536u;

    while (state >= GDKHOST_RANS_L &&
           (state != GDKHOST_RANS_L || cursor < rec->payload_size)) {
        uint32_t slot = state & (GDKHOST_RANS_M - 1u);
        uint32_t frequency;
        uint32_t start;

        if (++guard > limit) return GDKHOST_E_INVALID_DATA;
        if (slot >= GDKHOST_BCPACK_INDEX_START &&
            slot < GDKHOST_BCPACK_INDEX_START + GDKHOST_BCPACK_INDEX_FREQ) {
            frequency = GDKHOST_BCPACK_INDEX_FREQ;
            start = GDKHOST_BCPACK_INDEX_START;
        } else if (slot >= GDKHOST_BCPACK_INDEX_START + GDKHOST_BCPACK_INDEX_FREQ &&
                   slot < GDKHOST_BCPACK_INDEX_START +
                              2u * GDKHOST_BCPACK_INDEX_FREQ) {
            frequency = GDKHOST_BCPACK_INDEX_FREQ;
            start = GDKHOST_BCPACK_INDEX_START + GDKHOST_BCPACK_INDEX_FREQ;
        } else {
            return GDKHOST_E_INVALID_DATA; /* unknown slot: refuse, do not guess */
        }
        state = frequency * (state >> 16) + slot - start;
        while (state < GDKHOST_RANS_L && cursor < rec->payload_size) {
            state = (state << 8) | (uint32_t)rec->payload[cursor];
            cursor++;
        }
    }
    if (state != GDKHOST_RANS_L) return GDKHOST_E_INVALID_DATA;
    if (cursor != rec->payload_size) return GDKHOST_E_INVALID_DATA;
    return GDKHOST_S_OK;
}

/* Parse and decode the four column-interleaved 0x9a records at `offset`.
 * `*out_boundary` is the offset of the first byte after the group. */
static gdkhost_hresult bcpack_read_index_group(const uint8_t* data, size_t size,
                                               size_t offset,
                                               uint32_t* out_records,
                                               size_t* out_boundary)
{
    uint8_t columns[4][258];
    uint32_t lengths[4];
    uint32_t max_length = 0u;
    uint32_t sum = 0u;
    uint32_t lane;
    uint32_t column;
    size_t cursor;
    size_t body;

    if (size < offset + 8u) return GDKHOST_E_INVALID_DATA;
    if (data[offset] != 0x9Au || data[offset + 1] != 0x9Au ||
        data[offset + 2] != 0x9Au || data[offset + 3] != 0x9Au) {
        return GDKHOST_E_NOTIMPL; /* not the four-selector group */
    }
    body = size - offset;
    for (lane = 0u; lane < 4u; ++lane) {
        lengths[lane] = (uint32_t)data[offset + 4u + lane] + 3u;
        if (lengths[lane] < 6u) return GDKHOST_E_INVALID_DATA;
        if (lengths[lane] > sizeof columns[lane]) return GDKHOST_E_INVALID_DATA;
        sum += lengths[lane];
        if (lengths[lane] > max_length) max_length = lengths[lane];
        columns[lane][0] = data[offset + lane];
        columns[lane][1] = data[offset + 4u + lane];
    }
    if ((size_t)sum > body) return GDKHOST_E_INVALID_DATA;

    cursor = offset + 8u;
    for (column = 2u; column < max_length; ++column) {
        for (lane = 0u; lane < 4u; ++lane) {
            if (column < lengths[lane]) {
                if (cursor >= size) return GDKHOST_E_INVALID_DATA;
                columns[lane][column] = data[cursor++];
            }
        }
    }
    for (lane = 0u; lane < 4u; ++lane) {
        bcpack_index_record rec;
        gdkhost_hresult hr;

        rec.state = bcpack_be32(columns[lane] + 2);
        rec.payload = columns[lane] + 6;
        rec.payload_size = (size_t)lengths[lane] - 6u;
        hr = bcpack_decode_index_record(&rec);
        if (hr < 0) return hr;
    }
    *out_records = 4u;
    *out_boundary = cursor;
    return GDKHOST_S_OK;
}

static void bcpack_report_init(gdkhost_bcpack_report* report)
{
    uint32_t i;

    if (!report) return;
    memset(report, 0, sizeof *report);
    report->struct_size = (uint32_t)sizeof *report;
    report->version = 1u;
    for (i = 0u; i < GDKHOST_BCPACK_LAYER_COUNT; ++i) {
        report->layer_state[i] = GDKHOST_BCPACK_LAYER_NOT_REACHED;
    }
    report->refusal = GDKHOST_E_NOTIMPL;
    (void)snprintf(report->reason, sizeof report->reason, "%s",
                   "no layer reached");
}

static void bcpack_layer(gdkhost_bcpack_report* report, uint32_t layer,
                         uint32_t state, uint32_t value)
{
    if (!report || layer >= GDKHOST_BCPACK_LAYER_COUNT) return;
    report->layer_state[layer] = state;
    report->layer_value[layer] = value;
}

gdkhost_hresult gdkhost__bcpack_verify(const void* source, size_t source_size,
                                       uint32_t decoded_size,
                                       uint32_t bytes_per_block,
                                       gdkhost_bcpack_report* report)
{
    const uint8_t* data = (const uint8_t*)source;
    bcpack_lane lanes[GDKHOST_BCPACK_LANES];
    size_t seventh_count = 0u;
    size_t data_start;
    size_t consumed;
    size_t boundary = 0u;
    uint32_t lane;
    gdkhost_hresult hr;

    bcpack_report_init(report);
    if (!source || source_size == 0u) return GDKHOST_E_POINTER;

    if (source_size < GDKHOST_BCPACK_HEADER_BYTES) {
        if (report) {
            (void)snprintf(report->reason, sizeof report->reason,
                           "container_exact: %lu bytes is shorter than the "
                           "48-byte BCPack main header",
                           (unsigned long)source_size);
            report->refusal = GDKHOST_E_NOTIMPL;
        }
        gdkhost_log(1, "BCPack: stream is shorter than the main header; "
                       "refusing");
        return GDKHOST_E_NOTIMPL;
    }
    bcpack_layer(report, GDKHOST_BCPACK_LAYER_CONTAINER,
                 GDKHOST_BCPACK_LAYER_VERIFIED, (uint32_t)source_size);

    hr = bcpack_read_header(data, source_size, lanes);
    if (hr < 0) {
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_HEADER,
                     GDKHOST_BCPACK_LAYER_FAILED, 0u);
        if (report) {
            (void)snprintf(report->reason, sizeof report->reason,
                           "header_read: the 48-byte main header could not be "
                           "read");
            report->refusal = hr;
        }
        return hr;
    }
    bcpack_layer(report, GDKHOST_BCPACK_LAYER_HEADER,
                 GDKHOST_BCPACK_LAYER_VERIFIED, GDKHOST_BCPACK_HEADER_BYTES);

    /* main_states_in_range: every effective state must be a live rANS state. */
    for (lane = 0u; lane < GDKHOST_BCPACK_LANES; ++lane) {
        if (lanes[lane].state < GDKHOST_RANS_L) {
            bcpack_layer(report, GDKHOST_BCPACK_LAYER_MAIN_STATES,
                         GDKHOST_BCPACK_LAYER_FAILED, lane);
            if (report) {
                (void)snprintf(report->reason, sizeof report->reason,
                               "main_states_in_range: lane %lu state 0x%08lX "
                               "is below L=0x%08lX",
                               (unsigned long)lane,
                               (unsigned long)lanes[lane].state,
                               (unsigned long)GDKHOST_RANS_L);
                report->refusal = GDKHOST_E_INVALID_DATA;
            }
            gdkhost_log(1, "BCPack: a main lane state is outside [L, 2^32); "
                           "refusing instead of decoding garbage");
            return GDKHOST_E_INVALID_DATA;
        }
    }
    bcpack_layer(report, GDKHOST_BCPACK_LAYER_MAIN_STATES,
                 GDKHOST_BCPACK_LAYER_VERIFIED, GDKHOST_BCPACK_LANES);

    /* lane1_exact_S: lane 1 is the constant DC lane for BC1/BC3/BC4/BC5.
     * S = min(N, 65536), N = decoded_size / bytes_per_block. */
    if (report) {
        report->lane1_mode = lanes[1].mode;
        report->lane1_budget = lanes[1].k != 0u ? lanes[1].renorm_bytes : 0u;
    }
    if (lanes[1].k == 0u) {
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_LANE1,
                     GDKHOST_BCPACK_LAYER_ABSENT, lanes[1].mode);
    } else if (decoded_size == 0u || bytes_per_block == 0u) {
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_LANE1,
                     GDKHOST_BCPACK_LAYER_NOT_REACHED, lanes[1].mode);
    } else {
        uint32_t blocks = decoded_size / bytes_per_block;
        uint32_t substream = blocks < GDKHOST_BCPACK_SUBSTREAM_BLOCKS
                                 ? blocks
                                 : GDKHOST_BCPACK_SUBSTREAM_BLOCKS;
        uint32_t model_state = 0u;
        uint32_t model_bytes = 0u;

        hr = gdkhost__rans_constant_series(substream, lanes[1].k,
                                           &model_state, &model_bytes);
        if (hr < 0) return hr;
        if (report) {
            report->lane1_symbols = substream;
            report->lane1_model_bytes = model_bytes;
        }
        if (model_state != lanes[1].state ||
            model_bytes != lanes[1].renorm_bytes) {
            bcpack_layer(report, GDKHOST_BCPACK_LAYER_LANE1,
                         GDKHOST_BCPACK_LAYER_FAILED, substream);
            if (report) {
                (void)snprintf(report->reason, sizeof report->reason,
                               "lane1_exact_S: state 0x%08lX / budget %lu does "
                               "not match the pure constant series for S=%lu "
                               "(state 0x%08lX / budget %lu, k=%lu, bpb=%lu)",
                               (unsigned long)lanes[1].state,
                               (unsigned long)lanes[1].renorm_bytes,
                               (unsigned long)substream,
                               (unsigned long)model_state,
                               (unsigned long)model_bytes,
                               (unsigned long)lanes[1].k,
                               (unsigned long)bytes_per_block);
                report->refusal = GDKHOST_E_INVALID_DATA;
            }
            gdkhost_log(1, "BCPack: lane 1 does not match the verified "
                           "constant-lane model for S; refusing");
            return GDKHOST_E_INVALID_DATA;
        }
        /* When no other lane can consume a stream byte, lane 1's payload is
         * contiguous from the end of the header, so the real rANS decoder can
         * run over it.  Otherwise the byte positions depend on the unmodelled
         * lane schedules and only the state/budget check above is exact. */
        {
            int contiguous = 1;
            uint32_t other;

            for (other = 0u; other < GDKHOST_BCPACK_LANES; ++other) {
                if (other == 1u) continue;
                if (lanes[other].k == 0u) {
                    contiguous = 0; /* length-coded lane: budget unmodelled */
                } else if (lanes[other].renorm_bytes != 0u) {
                    contiguous = 0;
                }
            }
            if (contiguous && lanes[1].renorm_bytes != 0u &&
                GDKHOST_BCPACK_HEADER_BYTES + lanes[1].renorm_bytes <=
                    source_size) {
                uint32_t final_state = 0u;
                size_t used = 0u;

                hr = gdkhost__rans_decode_constant(
                    lanes[1].state, lanes[1].k,
                    data + GDKHOST_BCPACK_HEADER_BYTES,
                    lanes[1].renorm_bytes, substream, &final_state, &used);
                if (hr < 0 || final_state != GDKHOST_RANS_L ||
                    used != lanes[1].renorm_bytes) {
                    bcpack_layer(report, GDKHOST_BCPACK_LAYER_LANE1,
                                 GDKHOST_BCPACK_LAYER_FAILED, substream);
                    if (report) {
                        (void)snprintf(report->reason, sizeof report->reason,
                                       "lane1_exact_S: the rANS decode ended at "
                                       "state 0x%08lX after %lu of %lu bytes "
                                       "(want L and the whole budget)",
                                       (unsigned long)final_state,
                                       (unsigned long)used,
                                       (unsigned long)lanes[1].renorm_bytes);
                        report->refusal = GDKHOST_E_INVALID_DATA;
                    }
                    gdkhost_log(1, "BCPack: lane 1 rANS decode did not close "
                                   "on L; refusing");
                    return GDKHOST_E_INVALID_DATA;
                }
                if (report) report->lane1_symbols = substream;
            }
            bcpack_layer(report, GDKHOST_BCPACK_LAYER_LANE1,
                         GDKHOST_BCPACK_LAYER_VERIFIED, substream);
        }
    }

    /* lookahead_round: the 7th record byte of every length-coded lane sits
     * immediately after the 48-byte header, in lane order. */
    for (lane = 0u; lane < GDKHOST_BCPACK_LANES; ++lane) {
        if (lanes[lane].record_bytes == 7u) seventh_count++;
    }
    data_start = GDKHOST_BCPACK_HEADER_BYTES + seventh_count;
    if (data_start > source_size) {
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_LOOKAHEAD,
                     GDKHOST_BCPACK_LAYER_FAILED, (uint32_t)seventh_count);
        if (report) {
            (void)snprintf(report->reason, sizeof report->reason,
                           "lookahead_round: %lu seventh record bytes do not "
                           "fit in %lu stream bytes",
                           (unsigned long)seventh_count,
                           (unsigned long)source_size);
            report->refusal = GDKHOST_E_INVALID_DATA;
        }
        return GDKHOST_E_INVALID_DATA;
    }
    bcpack_layer(report, GDKHOST_BCPACK_LAYER_LOOKAHEAD,
                 GDKHOST_BCPACK_LAYER_VERIFIED, (uint32_t)data_start);

    /* The main-lane region is only fully accounted for when every main lane
     * declares a zero byte budget; otherwise the interleaved positions depend
     * on the unmodelled lane schedules (bcpack/trace.py h_mode1_plans). */
    {
        int all_zero = 1;

        for (lane = 0u; lane < GDKHOST_BCPACK_LANES; ++lane) {
            if (lanes[lane].k != 0u) {
                if (lanes[lane].renorm_bytes != 0u) all_zero = 0;
            } else if (!bcpack_is_extension_mode(lanes[lane].mode)) {
                all_zero = 0;
            }
        }
        consumed = data_start;
        if (!all_zero) {
            int contiguous = 1;
            uint32_t other;

            for (other = 0u; other < GDKHOST_BCPACK_LANES; ++other) {
                if (other == 1u) continue;
                if (lanes[other].k == 0u) contiguous = 0;
                else if (lanes[other].renorm_bytes != 0u) contiguous = 0;
            }
            if (contiguous && lanes[1].k != 0u &&
                lanes[1].renorm_bytes != 0u &&
                data_start + lanes[1].renorm_bytes <= source_size) {
                consumed = data_start + lanes[1].renorm_bytes;
            }
        }
    }

    /* index_group_0x9a: the four column-interleaved index records.  They sit
     * at the end of the main-lane region, which is only known when every main
     * lane declares zero bytes. */
    if (consumed == data_start && source_size >= data_start + 8u &&
        data[data_start] == 0x9Au && data[data_start + 1] == 0x9Au &&
        data[data_start + 2] == 0x9Au && data[data_start + 3] == 0x9Au) {
        uint32_t records = 0u;

        hr = bcpack_read_index_group(data, source_size, data_start, &records,
                                     &boundary);
        if (hr < 0) {
            bcpack_layer(report, GDKHOST_BCPACK_LAYER_INDEX_GROUP,
                         GDKHOST_BCPACK_LAYER_FAILED, 0u);
            if (report) {
                (void)snprintf(report->reason, sizeof report->reason,
                               "index_group_0x9a: a record did not consume its "
                               "payload exactly or ended away from L");
                report->refusal = hr;
            }
            gdkhost_log(1, "BCPack: the 0x9a index group did not decode "
                           "exactly; refusing");
            return hr;
        }
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_INDEX_GROUP,
                     GDKHOST_BCPACK_LAYER_VERIFIED, records);
        if (report) report->index_records = records;
        consumed = boundary;
    } else {
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_INDEX_GROUP,
                     GDKHOST_BCPACK_LAYER_ABSENT, 0u);
    }

    /* successor_selectors: the eight fragment header bytes after the group. */
    if (consumed + 8u <= source_size) {
        uint32_t seen = 0u;
        while (seen < 8u && bcpack_is_fragment_mode(data[consumed + seen])) {
            seen++;
        }
        if (seen == 8u) {
            bcpack_layer(report, GDKHOST_BCPACK_LAYER_SUCCESSOR,
                         GDKHOST_BCPACK_LAYER_VERIFIED, 8u);
            if (report) report->successor_selectors = 8u;
        } else {
            bcpack_layer(report, GDKHOST_BCPACK_LAYER_SUCCESSOR,
                         GDKHOST_BCPACK_LAYER_ABSENT, seen);
        }
    } else {
        bcpack_layer(report, GDKHOST_BCPACK_LAYER_SUCCESSOR,
                     GDKHOST_BCPACK_LAYER_ABSENT, 0u);
    }

    if (report) {
        report->bytes_consumed = (uint64_t)consumed;
        report->bytes_unmodelled = (uint64_t)(source_size - consumed);
        report->refusal = GDKHOST_E_NOTIMPL;
        (void)snprintf(report->reason, sizeof report->reason,
                       "successor_symbol_model: first unmodelled byte %lu of "
                       "%lu; the eight fragment headers are visible but their "
                       "state/length fields and symbol models are unmodelled",
                       (unsigned long)consumed, (unsigned long)source_size);
    }
    gdkhost_log(1, "BCPack: verified container/header/main-state/lane-1/"
                   "lookahead/index-group/successor-selector layers; refusing "
                   "at successor_symbol_model instead of guessing");
    return GDKHOST_S_OK;
}

gdkhost_hresult gdkhost__bcpack_unpack_report(const void* source,
                                              size_t source_size,
                                              uint32_t decoded_size,
                                              uint32_t bytes_per_block,
                                              void* destination,
                                              size_t destination_capacity,
                                              size_t* out_size,
                                              gdkhost_bcpack_report* report)
{
    const uint8_t* input = (const uint8_t*)source;
    uint32_t version;
    uint32_t block_size;
    uint32_t block_count;
    uint64_t uncompressed;
    size_t payload;
    gdkhost_hresult hr;

    if (out_size) *out_size = 0;
    if (!source || !destination || !out_size) return GDKHOST_E_POINTER;
    if (source_size >= 4u && memcmp(input, "BCPK", 4) == 0) {
        if (source_size < GDKHOST_BCPK_HEADER_SIZE) return GDKHOST_E_NOTIMPL;
        memcpy(&version, input + 4, 4);
        memcpy(&block_size, input + 8, 4);
        memcpy(&block_count, input + 12, 4);
        memcpy(&uncompressed, input + 24, 8);
        if (version != 1u || block_size == 0u) return GDKHOST_E_INVALIDARG;

        payload = (size_t)block_size * (size_t)block_count;
        if (payload > source_size - GDKHOST_BCPK_HEADER_SIZE) {
            return GDKHOST_E_INVALIDARG;
        }
        if (uncompressed > destination_capacity) return GDKHOST_E_OUTOFMEMORY;
        if (uncompressed > payload) return GDKHOST_E_INVALIDARG;

        memcpy(destination, input + GDKHOST_BCPK_HEADER_SIZE,
               (size_t)uncompressed);
        *out_size = (size_t)uncompressed;
        return GDKHOST_S_OK;
    }

    /* A real BCPack chunk: verify every layer tools/bcpack proves, then fail
     * closed with the named reason.  Nothing is written to `destination`. */
    hr = gdkhost__bcpack_verify(source, source_size, decoded_size,
                                bytes_per_block, report);
    if (hr < 0) return hr;
    return GDKHOST_E_NOTIMPL;
}

gdkhost_hresult gdkhost__bcpack_unpack(const void* source, size_t source_size,
                                       void* destination,
                                       size_t destination_capacity,
                                       size_t* out_size)
{
    return gdkhost__bcpack_unpack_report(source, source_size, 0u, 0u,
                                         destination, destination_capacity,
                                         out_size, NULL);
}
