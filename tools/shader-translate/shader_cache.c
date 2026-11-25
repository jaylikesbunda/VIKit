/* shader_cache.c - see shader_cache.h for the contract. */
#include "shader_cache.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#  include <windows.h>
#else
#  include <dirent.h>
#  include <sys/stat.h>
#endif

#define SC_MAX_NAMES 64
#define SC_DXIL_SUFFIX ".dxil"
#define SC_META_SUFFIX ".meta"

/* ------------------------------------------------------------------ helpers */
static void sc_copy(char* dst, size_t cap, const char* src) {
    size_t n;
    if (!cap) return;
    n = src ? strlen(src) : 0;
    if (n >= cap) n = cap - 1;
    if (n) memcpy(dst, src, n);
    dst[n] = 0;
}

static int sc_hex_value(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static int sc_is_sha256_hex(const char* text) {
    size_t i;
    if (!text || strlen(text) != SC_SHA256_HEX) return 0;
    for (i = 0; i < SC_SHA256_HEX; i++)
        if (sc_hex_value(text[i]) < 0) return 0;
    return 1;
}

uint64_t sc_fnv1a64(const void* data, size_t size) {
    const unsigned char* p = (const unsigned char*)data;
    uint64_t value = 0xCBF29CE484222325ULL;
    size_t i;
    for (i = 0; i < size; i++) {
        value ^= (uint64_t)p[i];
        value *= 0x100000001B3ULL;
    }
    return value;
}

/* --------------------------------------------------------------------- MD5 */
typedef struct sc_md5 {
    uint32_t state[4];
    uint64_t bits;
    unsigned char block[64];
    size_t used;
} sc_md5;

static uint32_t sc_rotl32(uint32_t v, int n) {
    return (v << n) | (v >> (32 - n));
}

static void sc_md5_transform(sc_md5* m, const unsigned char* block) {
    static const uint32_t K[64] = {
        0xd76aa478u, 0xe8c7b756u, 0x242070dbu, 0xc1bdceeeu,
        0xf57c0fafu, 0x4787c62au, 0xa8304613u, 0xfd469501u,
        0x698098d8u, 0x8b44f7afu, 0xffff5bb1u, 0x895cd7beu,
        0x6b901122u, 0xfd987193u, 0xa679438eu, 0x49b40821u,
        0xf61e2562u, 0xc040b340u, 0x265e5a51u, 0xe9b6c7aau,
        0xd62f105du, 0x02441453u, 0xd8a1e681u, 0xe7d3fbc8u,
        0x21e1cde6u, 0xc33707d6u, 0xf4d50d87u, 0x455a14edu,
        0xa9e3e905u, 0xfcefa3f8u, 0x676f02d9u, 0x8d2a4c8au,
        0xfffa3942u, 0x8771f681u, 0x6d9d6122u, 0xfde5380cu,
        0xa4beea44u, 0x4bdecfa9u, 0xf6bb4b60u, 0xbebfbc70u,
        0x289b7ec6u, 0xeaa127fau, 0xd4ef3085u, 0x04881d05u,
        0xd9d4d039u, 0xe6db99e5u, 0x1fa27cf8u, 0xc4ac5665u,
        0xf4292244u, 0x432aff97u, 0xab9423a7u, 0xfc93a039u,
        0x655b59c3u, 0x8f0ccc92u, 0xffeff47du, 0x85845dd1u,
        0x6fa87e4fu, 0xfe2ce6e0u, 0xa3014314u, 0x4e0811a1u,
        0xf7537e82u, 0xbd3af235u, 0x2ad7d2bbu, 0xeb86d391u,
    };
    static const int S[64] = {
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    };
    uint32_t M[16], a, b, c, d;
    int i;
    for (i = 0; i < 16; i++)
        M[i] = (uint32_t)block[i * 4] | ((uint32_t)block[i * 4 + 1] << 8) |
               ((uint32_t)block[i * 4 + 2] << 16) |
               ((uint32_t)block[i * 4 + 3] << 24);
    a = m->state[0]; b = m->state[1]; c = m->state[2]; d = m->state[3];
    for (i = 0; i < 64; i++) {
        uint32_t f, tmp;
        int g;
        if (i < 16)      { f = (b & c) | (~b & d);        g = i; }
        else if (i < 32) { f = (d & b) | (~d & c);        g = (5 * i + 1) & 15; }
        else if (i < 48) { f = b ^ c ^ d;                 g = (3 * i + 5) & 15; }
        else             { f = c ^ (b | ~d);              g = (7 * i) & 15; }
        tmp = d;
        d = c;
        c = b;
        b = b + sc_rotl32(a + f + K[i] + M[g], S[i]);
        a = tmp;
    }
    m->state[0] += a; m->state[1] += b; m->state[2] += c; m->state[3] += d;
}

static void sc_md5_init(sc_md5* m) {
    m->state[0] = 0x67452301u; m->state[1] = 0xefcdab89u;
    m->state[2] = 0x98badcfeu; m->state[3] = 0x10325476u;
    m->bits = 0; m->used = 0;
}

static void sc_md5_update(sc_md5* m, const void* data, size_t size) {
    const unsigned char* p = (const unsigned char*)data;
    m->bits += (uint64_t)size * 8u;
    while (size) {
        size_t take = 64 - m->used;
        if (take > size) take = size;
        memcpy(m->block + m->used, p, take);
        m->used += take; p += take; size -= take;
        if (m->used == 64) { sc_md5_transform(m, m->block); m->used = 0; }
    }
}

static void sc_md5_final(sc_md5* m, unsigned char out[16]) {
    unsigned char pad[72];
    size_t padlen;
    uint64_t bits = m->bits;
    int i;
    memset(pad, 0, sizeof(pad));
    pad[0] = 0x80;
    padlen = (m->used < 56) ? (56 - m->used) : (120 - m->used);
    sc_md5_update(m, pad, padlen);
    for (i = 0; i < 8; i++) pad[i] = (unsigned char)(bits >> (8 * i));
    sc_md5_update(m, pad, 8);
    for (i = 0; i < 4; i++) {
        out[i * 4] = (unsigned char)(m->state[i]);
        out[i * 4 + 1] = (unsigned char)(m->state[i] >> 8);
        out[i * 4 + 2] = (unsigned char)(m->state[i] >> 16);
        out[i * 4 + 3] = (unsigned char)(m->state[i] >> 24);
    }
}

/* ------------------------------------------------------------- validation */
static uint32_t sc_rd32(const unsigned char* p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

static uint16_t sc_rd16(const unsigned char* p) {
    return (uint16_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8));
}

static void sc_error(sc_validation* out, const char* code, const char* detail) {
    if (!out->first_error[0]) {
        sc_copy(out->first_error_code, sizeof(out->first_error_code), code);
        sc_copy(out->first_error, sizeof(out->first_error), detail);
    }
}

static void sc_block(sc_validation* out, const char* name) {
    uint32_t i;
    for (i = 0; i < out->blocking_count; i++)
        if (!strcmp(out->blocking[i], name)) return;
    if (out->blocking_count < SC_MAX_BLOCKING)
        sc_copy(out->blocking[out->blocking_count], SC_MAX_NAME, name);
    if (!out->first_blocking[0]) sc_copy(out->first_blocking, SC_MAX_NAME, name);
    out->blocking_count++;
    out->valid = 0;
}

static int sc_name_char(unsigned char c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
           (c >= '0' && c <= '9') || c == '_' || c == '.' || c == '-';
}

static int sc_name_seen(const char* name, char seen[][SC_MAX_NAME],
                        uint32_t count) {
    uint32_t i;
    for (i = 0; i < count; i++)
        if (!strcmp(seen[i], name)) return 1;
    return 0;
}

/* LLVM bitstream walker (public format, llvm.org/docs/BitCodeFormat.html).
 * DXIL names live in VALUE_SYMTAB (block 14) as bit-packed VST_ENTRY/FNENTRY
 * records, so a byte search cannot see them.  The same walk is implemented in
 * pso_cache.bitcode_symbol_names and in devicex-proxy's xbox.* scan. */
#define SC_BS_MAX_OPS 24
#define SC_BS_MAX_ABBREVS 96
#define SC_BS_MAX_DEPTH 16
#define SC_BS_MAX_NAMES 64

typedef struct sc_bs_op { uint8_t kind; uint64_t value; } sc_bs_op;
typedef struct sc_bs_abbrev { uint32_t count; sc_bs_op ops[SC_BS_MAX_OPS]; } sc_bs_abbrev;
typedef struct sc_bs_reader {
    const unsigned char* data;
    uint64_t bits, pos;
    int bad;
} sc_bs_reader;
typedef struct sc_bs_scope {
    uint32_t block_id;
    uint32_t width;
    uint64_t end_bit;
    uint32_t abbrev_count;
    sc_bs_abbrev* abbrevs;
} sc_bs_scope;

static uint64_t sc_bs_read(sc_bs_reader* r, uint32_t n) {
    uint64_t v = 0;
    uint32_t i;
    if (n > 64 || r->pos + n > r->bits) { r->bad = 1; r->pos = r->bits; return 0; }
    for (i = 0; i < n; i++, r->pos++)
        if (r->data[r->pos >> 3] & (1u << (r->pos & 7))) v |= (uint64_t)1 << i;
    return v;
}

static uint64_t sc_bs_vbr(sc_bs_reader* r, uint32_t n) {
    uint64_t v = 0, hi = (uint64_t)1 << (n - 1);
    uint32_t shift = 0;
    for (;;) {
        uint64_t piece = sc_bs_read(r, n);
        if (r->bad) return 0;
        v |= (piece & (hi - 1)) << shift;
        if (!(piece & hi)) return v;
        shift += n - 1;
        if (shift > 63) { r->bad = 1; return 0; }
    }
}

static void sc_bs_align32(sc_bs_reader* r) {
    r->pos = (r->pos + 31) & ~(uint64_t)31;
    if (r->pos > r->bits) { r->pos = r->bits; r->bad = 1; }
}

static uint64_t sc_bs_scalar(sc_bs_reader* r, const sc_bs_op* op) {
    static const char table[] =
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
    switch (op->kind) {
    case 0: return op->value;
    case 1: return sc_bs_read(r, (uint32_t)op->value);
    case 2: return sc_bs_vbr(r, (uint32_t)op->value);
    case 4: return (uint64_t)(unsigned char)table[sc_bs_read(r, 6) & 63];
    }
    r->bad = 1;
    return 0;
}

static uint32_t sc_bs_record(sc_bs_reader* r, uint32_t id,
                             const sc_bs_scope* scope, uint64_t* values,
                             uint32_t cap) {
    uint32_t n = 0, i, k;
    if (id == 3) {
        uint64_t code = sc_bs_vbr(r, 6), ops = sc_bs_vbr(r, 6);
        if (cap) values[n++] = code;
        for (k = 0; k < ops && !r->bad; k++) {
            uint64_t v = sc_bs_vbr(r, 6);
            if (n < cap) values[n++] = v;
        }
        return n;
    }
    if (id < 4 || id - 4 >= scope->abbrev_count) { r->bad = 1; return 0; }
    {
        const sc_bs_abbrev* a = &scope->abbrevs[id - 4];
        for (i = 0; i < a->count && !r->bad; i++) {
            const sc_bs_op* op = &a->ops[i];
            if (op->kind == 3) {
                uint64_t len = sc_bs_vbr(r, 6);
                if (i + 1 >= a->count) { r->bad = 1; break; }
                for (k = 0; k < len && !r->bad; k++) {
                    uint64_t v = sc_bs_scalar(r, &a->ops[i + 1]);
                    if (n < cap) values[n++] = v;
                }
                i++;
            } else if (op->kind == 5) {
                uint64_t len = sc_bs_vbr(r, 6);
                sc_bs_align32(r);
                r->pos += len * 8;
                if (r->pos > r->bits) { r->bad = 1; break; }
                sc_bs_align32(r);
            } else {
                uint64_t v = sc_bs_scalar(r, op);
                if (n < cap) values[n++] = v;
            }
        }
    }
    return n;
}

static int sc_bs_define(sc_bs_reader* r, sc_bs_abbrev* a) {
    uint64_t ops = sc_bs_vbr(r, 5), k;
    memset(a, 0, sizeof(*a));
    for (k = 0; k < ops && !r->bad; k++) {
        sc_bs_op op;
        memset(&op, 0, sizeof(op));
        if (sc_bs_read(r, 1)) {
            op.kind = 0;
            op.value = sc_bs_vbr(r, 8);
        } else {
            uint64_t e = sc_bs_read(r, 3);
            if (e == 1 || e == 2) { op.kind = (uint8_t)e; op.value = sc_bs_vbr(r, 5); }
            else if (e == 3) op.kind = 3;
            else if (e == 4) op.kind = 4;
            else if (e == 5) op.kind = 5;
            else { r->bad = 1; return 0; }
            if ((op.kind == 1 || op.kind == 2) && (op.value == 0 || op.value > 64)) {
                if (op.value == 0 && op.kind == 1) { op.kind = 0; op.value = 0; }
                else { r->bad = 1; return 0; }
            }
        }
        if (a->count < SC_BS_MAX_OPS) a->ops[a->count++] = op;
        else { r->bad = 1; return 0; }
    }
    return !r->bad;
}

static void sc_name_record(const char* name, sc_validation* out) {
    if (!strncmp(name, "xbox.", 5)) {
        out->xbox_count++;
        sc_block(out, name);
    } else if (!strncmp(name, "dx.op.", 6)) {
        out->dxil_op_count++;
        if (out->stage != 13 &&
            (!strcmp(name, "dx.op.setMeshOutputCounts") ||
             !strcmp(name, "dx.op.emitIndices"))) {
            char detail[SC_MAX_NAME];
            sc_copy(detail, sizeof(detail), "stage_mismatch:");
            sc_copy(detail + strlen(detail), sizeof(detail) - strlen(detail), name);
            sc_block(out, detail);
        }
        if (out->stage != 14 && !strcmp(name, "dx.op.dispatchMesh")) {
            char detail[SC_MAX_NAME];
            sc_copy(detail, sizeof(detail), "stage_mismatch:");
            sc_copy(detail + strlen(detail), sizeof(detail) - strlen(detail), name);
            sc_block(out, detail);
        }
    }
}

static int sc_walk_names(const unsigned char* bc, size_t size,
                         sc_validation* out) {
    sc_bs_reader r;
    sc_bs_scope stack[SC_BS_MAX_DEPTH];
    sc_bs_abbrev* info[32];
    uint32_t info_count[32];
    uint32_t depth = 0, info_bid = 0xFFFFFFFFu, names = 0;
    uint64_t* values;
    int parsed = 1;
    uint32_t i;
    if (!bc || size < 8 || memcmp(bc, "BC\xc0\xde", 4)) return 0;
    memset(info, 0, sizeof(info));
    memset(info_count, 0, sizeof(info_count));
    values = (uint64_t*)malloc(512 * sizeof(uint64_t));
    if (!values) return 0;
    r.data = bc; r.bits = (uint64_t)size * 8u; r.pos = 32; r.bad = 0;
    memset(stack, 0, sizeof(stack));
    stack[0].block_id = 0xFFFFFFFFu;
    stack[0].width = 2;
    stack[0].end_bit = r.bits;
    stack[0].abbrevs = (sc_bs_abbrev*)calloc(SC_BS_MAX_ABBREVS, sizeof(sc_bs_abbrev));
    if (!stack[0].abbrevs) { free(values); return 0; }
    while (!r.bad && r.pos + stack[depth].width <= stack[depth].end_bit) {
        sc_bs_scope* scope = &stack[depth];
        uint32_t id = (uint32_t)sc_bs_read(&r, scope->width);
        if (r.bad) break;
        if (id == 0) {
            sc_bs_align32(&r);
            free(scope->abbrevs);
            scope->abbrevs = NULL;
            if (depth == 0) break;
            depth--;
            continue;
        }
        if (id == 1) {
            uint32_t block_id = (uint32_t)sc_bs_vbr(&r, 8);
            uint32_t width = (uint32_t)sc_bs_vbr(&r, 4);
            uint64_t words;
            sc_bs_align32(&r);
            words = sc_bs_read(&r, 32);
            if (r.bad || width == 0 || width > 32) { r.bad = 1; break; }
            if (block_id != 0 && block_id != 8 && block_id != 14) {
                r.pos += words * 32;
                if (r.pos > r.bits) r.bad = 1;
                continue;
            }
            if (depth + 1 >= SC_BS_MAX_DEPTH) { r.bad = 1; break; }
            depth++;
            memset(&stack[depth], 0, sizeof(stack[depth]));
            stack[depth].block_id = block_id;
            stack[depth].width = width;
            stack[depth].end_bit = r.pos + words * 32;
            stack[depth].abbrevs =
                (sc_bs_abbrev*)calloc(SC_BS_MAX_ABBREVS, sizeof(sc_bs_abbrev));
            if (!stack[depth].abbrevs) { r.bad = 1; break; }
            if (block_id < 32 && info[block_id]) {
                memcpy(stack[depth].abbrevs, info[block_id],
                       info_count[block_id] * sizeof(sc_bs_abbrev));
                stack[depth].abbrev_count = info_count[block_id];
            }
            continue;
        }
        if (id == 2) {
            sc_bs_abbrev a;
            if (!sc_bs_define(&r, &a)) break;
            if (scope->block_id == 0) {
                if (info_bid < 32) {
                    if (!info[info_bid])
                        info[info_bid] = (sc_bs_abbrev*)calloc(
                            SC_BS_MAX_ABBREVS, sizeof(sc_bs_abbrev));
                    if (info[info_bid] && info_count[info_bid] < SC_BS_MAX_ABBREVS)
                        info[info_bid][info_count[info_bid]++] = a;
                }
            } else if (scope->abbrev_count < SC_BS_MAX_ABBREVS) {
                scope->abbrevs[scope->abbrev_count++] = a;
            } else {
                r.bad = 1;
            }
            continue;
        }
        {
            uint32_t n = sc_bs_record(&r, id, scope, values, 512);
            if (r.bad) break;
            if (scope->block_id == 0 && n >= 2 && values[0] == 1) {
                info_bid = (uint32_t)values[1];
            } else if (scope->block_id == 14 && n >= 3 &&
                       (values[0] == 1 || values[0] == 3)) {
                char name[SC_MAX_NAME];
                uint32_t start = values[0] == 1 ? 2 : 3;
                uint32_t len = 0;
                for (i = start; i < n && len + 1 < sizeof(name); i++)
                    if (values[i] >= 0x20 && values[i] < 0x7F)
                        name[len++] = (char)values[i];
                name[len] = 0;
                if (len) { names++; sc_name_record(name, out); }
            }
        }
    }
    for (i = 0; i <= depth && i < SC_BS_MAX_DEPTH; i++) free(stack[i].abbrevs);
    for (i = 0; i < 32; i++) free(info[i]);
    free(values);
    if (r.bad && names == 0) parsed = 0;
    return parsed && names > 0;
}

/* Fallback byte scan for synthetic/opaque bitcode that the walker cannot
 * parse.  Real DXIL names are bit-packed, so this is only a safety net. */
static void sc_scan_names(const unsigned char* data, size_t size,
                          sc_validation* out) {
    char seen_xbox[SC_MAX_BLOCKING][SC_MAX_NAME];
    char seen_ops[SC_MAX_NAMES][SC_MAX_NAME];
    uint32_t xbox = 0, ops = 0;
    size_t i;
    for (i = 0; i + 4 <= size; i++) {
        size_t start, end;
        int is_xbox = 0;
        if (i + 5 <= size && !memcmp(data + i, "xbox.", 5)) is_xbox = 1;
        else if (!(i + 6 <= size && !memcmp(data + i, "dx.op.", 6))) continue;
        start = i;
        end = i + (is_xbox ? 5 : 6);
        while (end < size && sc_name_char(data[end]) && end - start < SC_MAX_NAME - 1)
            end++;
        if (end >= size || !sc_name_char(data[end])) {
            char name[SC_MAX_NAME];
            size_t n = end - start;
            memcpy(name, data + start, n);
            name[n] = 0;
            if (is_xbox) {
                if (!sc_name_seen(name, seen_xbox, xbox) && xbox < SC_MAX_BLOCKING) {
                    sc_copy(seen_xbox[xbox], SC_MAX_NAME, name);
                    xbox++;
                    sc_block(out, name);
                }
                out->xbox_count = xbox;
            } else {
                if (!sc_name_seen(name, seen_ops, ops) && ops < SC_MAX_NAMES) {
                    sc_copy(seen_ops[ops], SC_MAX_NAME, name);
                    ops++;
                }
                out->dxil_op_count = ops;
                sc_name_record(name, out);
            }
        }
        i = end ? end - 1 : i;
    }
}

int sc_validate_dxil(const void* data_in, size_t size, sc_validation* out,
                     uint32_t flags) {
    const unsigned char* data = (const unsigned char*)data_in;
    uint16_t major, minor;
    uint32_t declared, count, table_end, index, cursor;
    uint32_t dxil_offset = 0, dxil_length = 0;
    uint32_t bitcode = 0, bitcode_size = 0;
    char tags[64][5];
    memset(out, 0, sizeof(*out));
    out->valid = 1;
    out->checksum_ok = -1;
    if (!data || size < 32) {
        sc_error(out, "container.truncated",
                 "fewer than the 32-byte DXBC header");
        out->valid = 0;
        return 0;
    }
    if (memcmp(data, "DXBC", 4)) {
        sc_error(out, "container.magic", "expected DXBC magic");
        out->valid = 0;
        return 0;
    }
    major = sc_rd16(data + 20);
    minor = sc_rd16(data + 22);
    declared = sc_rd32(data + 24);
    count = sc_rd32(data + 28);
    out->profile_major = 0;
    out->profile_minor = 0;
    out->part_count = count;
    if (major != 1 || minor != 0)
        sc_error(out, "container.version", "DXBC version is not 1.0");
    if (declared != size)
        sc_error(out, "container.size", "header size does not match the file");
    if (count == 0 || count > 64) {
        sc_error(out, "container.part_count", "part count is outside 1..64");
        out->valid = 0;
        return 0;
    }
    table_end = 32 + 4 * count;
    if (table_end > size) {
        sc_error(out, "container.part_table", "part table runs past the file");
        out->valid = 0;
        return 0;
    }
    if (flags & SC_FLAG_CHECK_CHECKSUM) {
        sc_md5 md5;
        unsigned char digest[16];
        unsigned char* copy = (unsigned char*)malloc(size);
        if (copy) {
            memcpy(copy, data, size);
            memset(copy + 4, 0, 16);
            sc_md5_init(&md5);
            sc_md5_update(&md5, copy, size);
            sc_md5_final(&md5, digest);
            free(copy);
            out->checksum_ok = !memcmp(digest, data + 4, 16);
            /* Report-only: no measured container (dxc output or shipped)
             * stores MD5(container with 4..20 zeroed) in the field. */
        }
    }
    cursor = table_end;
    for (index = 0; index < count; index++) {
        uint32_t offset = sc_rd32(data + 32 + index * 4);
        uint32_t length, i;
        int duplicate = 0;
        if (offset < table_end || offset > size - 8) {
            sc_error(out, "part.offset", "part offset is out of bounds");
            continue;
        }
        if (offset < cursor) {
            sc_error(out, "part.overlap", "part overlaps the previous part");
            continue;
        }
        length = sc_rd32(data + offset + 4);
        if (offset + 8 + length > size) {
            sc_error(out, "part.length", "part runs past the file");
            continue;
        }
        for (i = 0; i < index; i++) {
            if (!memcmp(tags[i], data + offset, 4)) duplicate = 1;
        }
        if (duplicate) {
            sc_error(out, "part.duplicate", "duplicate part tag");
            continue;
        }
        memcpy(tags[index], data + offset, 4);
        tags[index][4] = 0;
        if (!memcmp(data + offset, "DXIL", 4)) {
            dxil_offset = offset + 8;
            dxil_length = length;
        }
        cursor = offset + 8 + length;
    }
    if (!dxil_offset) {
        sc_error(out, "dxil.absent", "container has no DXIL part");
        out->valid = 0;
        return 0;
    }
    if (dxil_length < 24) {
        sc_error(out, "dxil.header", "DXIL part is below the 24-byte header");
        out->valid = 0;
        return 0;
    }
    {
        uint32_t version = sc_rd32(data + dxil_offset);
        uint32_t program_words = sc_rd32(data + dxil_offset + 4);
        uint32_t bitcode_offset = sc_rd32(data + dxil_offset + 16);
        out->stage = version >> 16;
        out->profile_major = (version >> 4) & 15;
        out->profile_minor = version & 15;
        bitcode_size = sc_rd32(data + dxil_offset + 20);
        out->bitcode_bytes = bitcode_size;
        if (memcmp(data + dxil_offset + 8, "DXIL", 4))
            sc_error(out, "dxil.magic", "DXIL program magic is not DXIL");
        if (program_words * 4 != dxil_length)
            sc_error(out, "dxil.program_words",
                     "program_words * 4 != DXIL part length");
        if (bitcode_offset < 16)
            sc_error(out, "dxil.bitcode_offset", "bitcode offset is below 16");
        if (bitcode_size < 4)
            sc_error(out, "dxil.bitcode_size", "bitcode size is below 4");
        bitcode = dxil_offset + 8 + bitcode_offset;
        if (bitcode + bitcode_size > dxil_offset + dxil_length) {
            sc_error(out, "dxil.bitcode_span",
                     "bitcode span exceeds the DXIL part");
            out->valid = 0;
            return 0;
        }
        if (memcmp(data + bitcode, "BC\xc0\xde", 4)) {
            if (!memcmp(data + bitcode, "NOBC", 4))
                sc_error(out, "dxil.not_bitcode",
                         "the DXIL part carries NOBC (shipped, not translated)");
            else
                sc_error(out, "dxil.bitcode_magic",
                         "bitcode does not start with the LLVM magic");
        }
    }
    if (!sc_walk_names(data + bitcode, bitcode_size, out))
        sc_scan_names(data + bitcode, bitcode_size, out);
    out->valid = out->valid && !out->first_error[0];
    return out->valid;
}

/* ---------------------------------------------------------------- entries */
const char* sc_entry_status(const sc_entry* entry) {
    if (!entry) return "miss";
    return entry->validation.valid ? "hit" : "invalid";
}

static void sc_entry_free(sc_entry* entry) {
    if (entry->data) free(entry->data);
    entry->data = NULL;
    entry->size = 0;
}

static int sc_read_file(const char* path, void** out, size_t* out_size) {
    FILE* file = fopen(path, "rb");
    long length;
    void* data;
    *out = NULL;
    *out_size = 0;
    if (!file) return -1;
    if (fseek(file, 0, SEEK_END) != 0) { fclose(file); return -1; }
    length = ftell(file);
    if (length < 0 || length > (long)(256u * 1024u * 1024u)) {
        fclose(file);
        return -1;
    }
    if (fseek(file, 0, SEEK_SET) != 0) { fclose(file); return -1; }
    data = malloc((size_t)length ? (size_t)length : 1u);
    if (!data) { fclose(file); return -1; }
    if ((size_t)length && fread(data, 1, (size_t)length, file) != (size_t)length) {
        free(data);
        fclose(file);
        return -1;
    }
    fclose(file);
    *out = data;
    *out_size = (size_t)length;
    return 0;
}

static int sc_read_meta(const char* path, sc_meta* meta) {
    unsigned char raw[SC_META_SIZE];
    FILE* file = fopen(path, "rb");
    size_t got;
    if (!file) return -1;
    got = fread(raw, 1, sizeof(raw), file);
    fclose(file);
    if (got != sizeof(raw)) return -1;
    if (memcmp(raw, SC_META_MAGIC, 8)) return -1;
    meta->version = sc_rd32(raw + 8);
    if (meta->version != 1) return -1;
    meta->flags = sc_rd32(raw + 12);
    meta->container_fnv1a64 = (uint64_t)sc_rd32(raw + 16) |
                              ((uint64_t)sc_rd32(raw + 20) << 32);
    memcpy(meta->container_md5, raw + 24, 16);
    meta->stage = sc_rd32(raw + 40);
    meta->profile_code = sc_rd32(raw + 44);
    meta->dxil_bytes = sc_rd32(raw + 48);
    meta->reserved = sc_rd32(raw + 52);
    memcpy(meta->code_sha256, raw + 56, 32);
    meta->container_size = (uint64_t)sc_rd32(raw + 88) |
                           ((uint64_t)sc_rd32(raw + 92) << 32);
    return 0;
}

/* --------------------------------------------------------------- directory */
typedef struct sc_dir_file {
    char name[SC_PATH_MAX];
    uint64_t mtime_ns;
    uint64_t size;
    uint64_t meta_mtime_ns;
    uint64_t meta_size;
} sc_dir_file;

static void sc_stat_file(const char* path, uint64_t* mtime_ns, uint64_t* size) {
    *mtime_ns = 0;
    *size = 0;
#if defined(_WIN32)
    WIN32_FILE_ATTRIBUTE_DATA data;
    if (GetFileAttributesExA(path, GetFileExInfoStandard, &data)) {
        ULARGE_INTEGER stamp;
        stamp.LowPart = data.ftLastWriteTime.dwLowDateTime;
        stamp.HighPart = data.ftLastWriteTime.dwHighDateTime;
        *mtime_ns = stamp.QuadPart * 100ULL;
        *size = ((uint64_t)data.nFileSizeHigh << 32) | data.nFileSizeLow;
    }
#else
    struct stat st;
    if (stat(path, &st) == 0) {
        *mtime_ns = (uint64_t)st.st_mtime * 1000000000ULL;
        *size = (uint64_t)st.st_size;
    }
#endif
}

static int sc_list_dir(const char* directory, sc_dir_file** out, uint32_t* count) {
    sc_dir_file* rows = NULL;
    uint32_t used = 0, capacity = 0;
    *out = NULL;
    *count = 0;
#if defined(_WIN32)
    {
        char pattern[SC_PATH_MAX];
        WIN32_FIND_DATAA found;
        HANDLE handle;
        sc_copy(pattern, sizeof(pattern), directory);
        sc_copy(pattern + strlen(pattern), sizeof(pattern) - strlen(pattern), "\\*");
        handle = FindFirstFileA(pattern, &found);
        if (handle == INVALID_HANDLE_VALUE) return -1;
        do {
            ULARGE_INTEGER stamp;
            size_t n;
            if (found.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) continue;
            n = strlen(found.cFileName);
            if (n <= 5 || strcmp(found.cFileName + n - 5, SC_DXIL_SUFFIX)) continue;
            if (used == capacity) {
                uint32_t next = capacity ? capacity * 2 : 8;
                sc_dir_file* grown = (sc_dir_file*)realloc(rows, next * sizeof(*rows));
                if (!grown) { free(rows); FindClose(handle); return -1; }
                rows = grown; capacity = next;
            }
            sc_copy(rows[used].name, SC_PATH_MAX, found.cFileName);
            stamp.LowPart = found.ftLastWriteTime.dwLowDateTime;
            stamp.HighPart = found.ftLastWriteTime.dwHighDateTime;
            rows[used].mtime_ns = stamp.QuadPart * 100ULL;
            rows[used].size = ((uint64_t)found.nFileSizeHigh << 32) | found.nFileSizeLow;
            {
                char meta[SC_PATH_MAX];
                sc_copy(meta, sizeof(meta), directory);
                sc_copy(meta + strlen(meta), sizeof(meta) - strlen(meta), "\\");
                sc_copy(meta + strlen(meta), sizeof(meta) - strlen(meta), found.cFileName);
                {
                    size_t n = strlen(meta);
                    if (n > 5) meta[n - 5] = 0;
                    sc_copy(meta + strlen(meta), sizeof(meta) - strlen(meta), SC_META_SUFFIX);
                }
                sc_stat_file(meta, &rows[used].meta_mtime_ns, &rows[used].meta_size);
            }
            used++;
        } while (FindNextFileA(handle, &found));
        FindClose(handle);
    }
#else
    {
        DIR* dir = opendir(directory);
        struct dirent* item;
        if (!dir) return -1;
        while ((item = readdir(dir)) != NULL) {
            struct stat st;
            char path[SC_PATH_MAX];
            size_t n = strlen(item->d_name);
            if (n <= 5 || strcmp(item->d_name + n - 5, SC_DXIL_SUFFIX)) continue;
            sc_copy(path, sizeof(path), directory);
            sc_copy(path + strlen(path), sizeof(path) - strlen(path), "/");
            sc_copy(path + strlen(path), sizeof(path) - strlen(path), item->d_name);
            if (stat(path, &st) != 0) continue;
            if (used == capacity) {
                uint32_t next = capacity ? capacity * 2 : 8;
                sc_dir_file* grown = (sc_dir_file*)realloc(rows, next * sizeof(*rows));
                if (!grown) { free(rows); closedir(dir); return -1; }
                rows = grown; capacity = next;
            }
            sc_copy(rows[used].name, SC_PATH_MAX, item->d_name);
            rows[used].mtime_ns = (uint64_t)st.st_mtime * 1000000000ULL;
            rows[used].size = (uint64_t)st.st_size;
            {
                char meta[SC_PATH_MAX];
                sc_copy(meta, sizeof(meta), path);
                {
                    size_t n = strlen(meta);
                    if (n > 5) meta[n - 5] = 0;
                    sc_copy(meta + strlen(meta), sizeof(meta) - strlen(meta), SC_META_SUFFIX);
                }
                sc_stat_file(meta, &rows[used].meta_mtime_ns, &rows[used].meta_size);
            }
            used++;
        }
        closedir(dir);
    }
#endif
    *out = rows;
    *count = used;
    return 0;
}

static sc_entry* sc_find(sc_cache* cache, const char* sha256) {
    uint32_t i;
    for (i = 0; i < cache->count; i++)
        if (!strcmp(cache->entries[i].sha256, sha256)) return &cache->entries[i];
    return NULL;
}

static int sc_load_entry(sc_cache* cache, sc_entry* entry, const char* name) {
    char path[SC_PATH_MAX], meta_path[SC_PATH_MAX];
    void* data = NULL;
    size_t size = 0;
    sc_copy(path, sizeof(path), cache->dir);
    sc_copy(path + strlen(path), sizeof(path) - strlen(path), "/");
    sc_copy(path + strlen(path), sizeof(path) - strlen(path), name);
    if (sc_read_file(path, &data, &size) != 0) return -1;
    sc_copy(meta_path, sizeof(meta_path), cache->dir);
    sc_copy(meta_path + strlen(meta_path),
            sizeof(meta_path) - strlen(meta_path), "/");
    sc_copy(meta_path + strlen(meta_path),
            sizeof(meta_path) - strlen(meta_path), name);
    {
        size_t n = strlen(meta_path);
        if (n > 5) meta_path[n - 5] = 0;   /* ".dxil" -> ".meta" */
        sc_copy(meta_path + strlen(meta_path),
                sizeof(meta_path) - strlen(meta_path), SC_META_SUFFIX);
    }
    if (entry->data) free(entry->data);
    entry->data = data;
    entry->size = size;
    entry->has_meta = (sc_read_meta(meta_path, &entry->meta) == 0);
    sc_validate_dxil(data, size, &entry->validation, cache->flags);
    return 0;
}

int sc_cache_open(sc_cache* cache, const char* directory, uint32_t flags) {
    if (!cache || !directory) return -1;
    memset(cache, 0, sizeof(*cache));
    sc_copy(cache->dir, sizeof(cache->dir), directory);
    cache->flags = flags;
    return sc_cache_refresh(cache) < 0 ? -1 : 0;
}

int sc_cache_refresh(sc_cache* cache) {
    sc_dir_file* files = NULL;
    uint32_t count = 0, i, events = 0;
    sc_entry* rebuilt;
    uint32_t used = 0;
    if (!cache || !cache->dir[0]) return -1;
    if (sc_list_dir(cache->dir, &files, &count) != 0) return -1;
    rebuilt = (sc_entry*)calloc(count ? count : 1, sizeof(*rebuilt));
    if (!rebuilt) { free(files); return -1; }
    cache->last_added = cache->last_changed = cache->last_removed = 0;
    for (i = 0; i < count; i++) {
        char sha[SC_SHA256_HEX + 1];
        size_t n = strlen(files[i].name) - 5;
        sc_entry* old;
        sc_entry* row = &rebuilt[used];
        if (n != SC_SHA256_HEX) continue;
        memcpy(sha, files[i].name, n);
        sha[n] = 0;
        if (!sc_is_sha256_hex(sha)) continue;
        old = sc_find(cache, sha);
        sc_copy(row->sha256, sizeof(row->sha256), sha);
        if (old && old->mtime_ns == files[i].mtime_ns &&
            old->stamp_size == files[i].size && old->data &&
            old->meta_mtime_ns == files[i].meta_mtime_ns &&
            old->meta_size == files[i].meta_size) {
            /* unchanged: move the loaded blob across */
            *row = *old;
            old->data = NULL;
            row->mtime_ns = files[i].mtime_ns;
            row->stamp_size = files[i].size;
            row->meta_mtime_ns = files[i].meta_mtime_ns;
            row->meta_size = files[i].meta_size;
        } else {
            if (sc_load_entry(cache, row, files[i].name) != 0) {
                memset(row, 0, sizeof(*row));
                continue;
            }
            row->mtime_ns = files[i].mtime_ns;
            row->stamp_size = files[i].size;
            row->meta_mtime_ns = files[i].meta_mtime_ns;
            row->meta_size = files[i].meta_size;
            if (old) cache->last_changed++;
            else cache->last_added++;
        }
        used++;
    }
    for (i = 0; i < cache->count; i++) {
        int still = 0;
        uint32_t j;
        for (j = 0; j < used; j++)
            if (!strcmp(cache->entries[i].sha256, rebuilt[j].sha256)) still = 1;
        if (!still) { sc_entry_free(&cache->entries[i]); cache->last_removed++; }
    }
    free(cache->entries);
    cache->entries = rebuilt;
    cache->count = used;
    cache->capacity = count;
    /* Count the shape stubs once per refresh so fill_devicex/lookup agree. */
    cache->shape_stubs = 0;
    for (i = 0; i < used; i++) {
        if (rebuilt[i].validation.valid && rebuilt[i].has_meta &&
            (rebuilt[i].meta.flags & SC_META_FLAG_SHAPE_STUB))
            cache->shape_stubs++;
    }
    events = cache->last_added + cache->last_changed + cache->last_removed;
    if (events) cache->generation++;
    free(files);
    return (int)events;
}

void sc_cache_close(sc_cache* cache) {
    uint32_t i;
    if (!cache) return;
    for (i = 0; i < cache->count; i++) sc_entry_free(&cache->entries[i]);
    free(cache->entries);
    memset(cache, 0, sizeof(*cache));
}

const sc_entry* sc_cache_lookup_sha(sc_cache* cache, const char* sha256_hex) {
    sc_entry* entry;
    if (!cache || !sc_is_sha256_hex(sha256_hex)) return NULL;
    entry = sc_find(cache, sha256_hex);
    if (!entry || !entry->validation.valid) return NULL;
    /* A shape stub is only visible to a host that opted in. */
    if (entry->has_meta && (entry->meta.flags & SC_META_FLAG_SHAPE_STUB) &&
        !(cache->flags & SC_FLAG_ALLOW_SHAPE_STUB))
        return NULL;
    return entry;
}

const sc_entry* sc_cache_lookup_fnv(sc_cache* cache, uint64_t fnv1a64) {
    uint32_t i;
    if (!cache) return NULL;
    for (i = 0; i < cache->count; i++) {
        const sc_entry* entry = &cache->entries[i];
        if (!entry->validation.valid || !entry->has_meta) continue;
        if (!(entry->meta.flags & SC_META_FLAG_CONTAINER_HASH)) continue;
        if ((entry->meta.flags & SC_META_FLAG_SHAPE_STUB) &&
            !(cache->flags & SC_FLAG_ALLOW_SHAPE_STUB))
            continue;
        if (entry->meta.container_fnv1a64 == fnv1a64) return entry;
    }
    return NULL;
}

const sc_entry* sc_cache_lookup_container(sc_cache* cache, const void* data,
                                          size_t size) {
    return sc_cache_lookup_fnv(cache, sc_fnv1a64(data, size));
}

uint32_t sc_cache_fill_devicex(sc_cache* cache, sc_devicex_entry* rows,
                               uint32_t capacity) {
    uint32_t i, used = 0;
    if (!cache || !rows) return 0;
    for (i = 0; i < cache->count && used < capacity; i++) {
        sc_entry* entry = &cache->entries[i];
        if (!entry->validation.valid || !entry->has_meta) continue;
        if (!(entry->meta.flags & SC_META_FLAG_CONTAINER_HASH)) continue;
        /* A shape stub is a PSO/shape path, not a semantic translation; only a
         * host that opened the cache with SC_FLAG_ALLOW_SHAPE_STUB gets it. */
        if ((entry->meta.flags & SC_META_FLAG_SHAPE_STUB) &&
            !(cache->flags & SC_FLAG_ALLOW_SHAPE_STUB))
            continue;
        rows[used].shader_hash = entry->meta.container_fnv1a64;
        rows[used].replacement = entry->data;
        rows[used].replacement_size = entry->size;
        rows[used].label = entry->path;
        rows[used].flags = (entry->meta.flags & SC_META_FLAG_LOGICAL_HLSL)
                               ? SC_DEVICEX_FLAG_LOGICAL_HLSL
                               : 0u;
        rows[used].reserved = 0u;
        used++;
    }
    return used;
}

uint32_t sc_cache_skipped_shape_stubs(const sc_cache* cache) {
    if (!cache) return 0;
    if (cache->flags & SC_FLAG_ALLOW_SHAPE_STUB) return 0;
    return cache->shape_stubs;
}
