/* texboot_native.cpp -- GFX10 (RDNA2) 2-D swizzle model.
 *
 * A C++ port of tools/detile/gfx10.py's AddrLib subset (see texboot_native.h
 * for provenance and the exact supported set).  The in-tile equations come
 * from the generated table in texboot_native_patterns.h.
 *
 * This file is deliberately small and dependency-free: no Windows headers, no
 * allocation beyond the caller's buffers, so it can be compiled into a D3D12
 * proxy and into a standalone self-test.
 */
#include "texboot_native.h"
#include "texboot_native_patterns.h"

#include <string.h>

/* AddrLib Gfx10Lib::Block256_2d, indexed by elemLog2 (1,2,4,8,16 bpe). */
static const struct { uint16_t w, h; } k_block256_2d[5] = {
    {16, 16}, {16, 8}, {8, 8}, {8, 4}, {4, 4}
};

#define TB_MAX_MIPS 32u

typedef struct tb_mip {
    uint32_t width;      /* elements (texels, or compression blocks) */
    uint32_t height;
    uint32_t pitch;      /* elements, tile-aligned */
    uint64_t offset;     /* byte offset of the level's tile block in a slice */
    uint32_t in_tail;
    uint32_t tail_x;
    uint32_t tail_y;
} tb_mip;

typedef struct tb_surface {
    uint32_t tile_width;
    uint32_t tile_height;
    uint32_t tile_bytes;
    uint32_t bpe;
    uint32_t elem_log2;
    uint32_t num_mips;
    uint32_t num_slices;
    uint32_t first_tail;
    uint64_t slice_size;
    uint64_t size;
    const tb_pattern* pattern;
    tb_mip mips[TB_MAX_MIPS];
} tb_surface;

static const tb_pattern* pattern_base(const tb_mode* mode)
{
    if (!mode) return 0;
    if (strcmp(mode->model, "SW_256_S") == 0) return tb_pattern_SW_256_S;
    if (strcmp(mode->model, "SW_256_D") == 0) return tb_pattern_SW_256_D;
    if (strcmp(mode->model, "SW_4K_S") == 0) return tb_pattern_SW_4K_S;
    if (strcmp(mode->model, "SW_4K_D") == 0) return tb_pattern_SW_4K_D;
    if (strcmp(mode->model, "SW_64K_S") == 0) return tb_pattern_SW_64K_S;
    if (strcmp(mode->model, "SW_64K_D") == 0) return tb_pattern_SW_64K_D;
    return 0;
}

int tb_mode_from_layout(uint32_t layout, tb_mode* out)
{
    uint32_t index;
    if (!out) return 0;
    memset(out, 0, sizeof(*out));
    out->layout = layout;
    if (layout < 0x100u || layout > 0x1FFu) return 0;
    index = layout & 0xFFu;
    out->mode_index = index;
    /* Names follow AMD's public AddrSwizzleMode order (addrtypes.h), which is
     * also what SPEC.md section 4.2 uses for 0x101/0x105/0x108/0x10D/0x114/
     * 0x115/0x118-0x11B. */
    switch (index) {
    case 1:  strcpy(out->name, "SW_256B_S"); out->tile_bytes = 256u; break;
    case 2:  strcpy(out->name, "SW_256B_D"); out->tile_bytes = 256u; break;
    case 3:  strcpy(out->name, "SW_256B_R"); out->tile_bytes = 256u; break;
    case 4:  strcpy(out->name, "SW_4KB_Z");  out->tile_bytes = 4096u; break;
    case 5:  strcpy(out->name, "SW_4KB_S");  out->tile_bytes = 4096u; break;
    case 6:  strcpy(out->name, "SW_4KB_D");  out->tile_bytes = 4096u; break;
    case 7:  strcpy(out->name, "SW_4KB_R");  out->tile_bytes = 4096u; break;
    case 8:  strcpy(out->name, "SW_64KB_Z"); out->tile_bytes = 65536u; break;
    case 9:  strcpy(out->name, "SW_64KB_S"); out->tile_bytes = 65536u; break;
    case 10: strcpy(out->name, "SW_64KB_D"); out->tile_bytes = 65536u; break;
    case 11: strcpy(out->name, "SW_64KB_R"); out->tile_bytes = 65536u; break;
    case 13: strcpy(out->name, "SW_MISCDEF13"); break;
    case 17: strcpy(out->name, "SW_64KB_S_T"); out->tile_bytes = 65536u; break;
    case 18: strcpy(out->name, "SW_64KB_D_T"); out->tile_bytes = 65536u; break;
    case 20: strcpy(out->name, "SW_4KB_Z_X");  out->tile_bytes = 4096u; break;
    case 21: strcpy(out->name, "SW_4KB_S_X");  out->tile_bytes = 4096u; break;
    case 22: strcpy(out->name, "SW_4KB_D_X");  out->tile_bytes = 4096u; break;
    case 23: strcpy(out->name, "SW_4KB_R_X");  out->tile_bytes = 4096u; break;
    case 24: strcpy(out->name, "SW_64KB_Z_X"); out->tile_bytes = 65536u; break;
    case 25: strcpy(out->name, "SW_64KB_S_X"); out->tile_bytes = 65536u; break;
    case 26: strcpy(out->name, "SW_64KB_D_X"); out->tile_bytes = 65536u; break;
    case 27: strcpy(out->name, "SW_64KB_R_X"); out->tile_bytes = 65536u; break;
    default:
        strcpy(out->name, "unknown");
        strcpy(out->reason, "not an AddrSwizzleMode index with a name in our evidence");
        return 1;
    }
    /* The modelled subset: the standard/display 4 KB and 64 KB modes.  SPEC
     * section 4.2 calls 0x108 the depth ("Z") mode; texture-boot maps that row
     * to AddrLib's _D model, which is what this table follows. */
    if (index == 1u) { strcpy(out->model, "SW_256_S"); out->supported = 1; return 1; }
    if (index == 2u) { strcpy(out->model, "SW_256_D"); out->supported = 1; return 1; }
    if (index == 5u) { strcpy(out->model, "SW_4K_S"); out->supported = 1; return 1; }
    if (index == 6u) { strcpy(out->model, "SW_4K_D"); out->supported = 1; return 1; }
    if (index == 8u) { strcpy(out->model, "SW_64K_D"); out->supported = 1; return 1; }
    if (index == 9u) { strcpy(out->model, "SW_64K_S"); out->supported = 1; return 1; }
    if (index == 10u) { strcpy(out->model, "SW_64K_D"); out->supported = 1; return 1; }
    if (index == 3u) {
        strcpy(out->reason, "the 256 B rotated (R) swizzle has no pattern in the public table");
    } else if (index == 4u) {
        strcpy(out->reason, "the 4 KB depth/Z swizzle is not a colour-texture upload mode");
    } else if (index == 7u || index == 11u) {
        strcpy(out->reason, "the rotated (R) swizzle is not a colour-texture upload mode");
    } else if (index == 13u) {
        strcpy(out->reason, "MISCDEF13 is the opaque layout in our evidence");
    } else if (index >= 17u && index <= 27u) {
        strcpy(out->reason, "XOR (_T/_X) modes need the console pipe/bank XOR configuration, which is not in our evidence");
    } else if (out->reason[0] == 0) {
        strcpy(out->reason, "the mode is named but has no addressing model here");
    }
    return 1;
}

int tb_format_from_dxgi(uint32_t dxgi_format, tb_format* out)
{
    if (!out) return 0;
    memset(out, 0, sizeof(*out));
    out->dxgi_format = dxgi_format;
    out->block_width = 1;
    out->block_height = 1;
    switch (dxgi_format) {
    case 1: case 2: case 3: case 4:              /* R32G32B32A32_* */
        out->bytes_per_element = 16; strcpy(out->name, "R32G32B32A32"); return 1;
    case 9: case 10: case 11: case 12: case 13: case 14:  /* R16G16B16A16_* */
        out->bytes_per_element = 8; strcpy(out->name, "R16G16B16A16"); return 1;
    case 16: case 17: case 18: case 19:  /* R32G32_* */
        out->bytes_per_element = 8; strcpy(out->name, "R32G32"); return 1;
    case 24: case 25:                    /* R10G10B10A2_UNORM / _UINT */
        out->bytes_per_element = 4; strcpy(out->name, "R10G10B10A2"); return 1;
    case 26:                             /* R11G11B10_FLOAT */
        out->bytes_per_element = 4; strcpy(out->name, "R11G11B10"); return 1;
    case 27: case 28: case 29: case 30: case 31: case 32:  /* R8G8B8A8_* */
        out->bytes_per_element = 4; strcpy(out->name, "R8G8B8A8"); return 1;
    case 33: case 34: case 35: case 36: case 37: case 38:  /* R16G16_* */
        out->bytes_per_element = 4; strcpy(out->name, "R16G16"); return 1;
    case 39: case 40: case 41: case 42: case 43:  /* R32_* */
        out->bytes_per_element = 4; strcpy(out->name, "R32"); return 1;
    case 48: case 49: case 50: case 51: case 52:  /* R8G8_* */
        out->bytes_per_element = 2; strcpy(out->name, "R8G8"); return 1;
    case 53: case 54: case 55: case 56: case 57: case 58: case 59:  /* R16_* */
        out->bytes_per_element = 2; strcpy(out->name, "R16"); return 1;
    case 60: case 61: case 62: case 63: case 64:  /* R8_* */
        out->bytes_per_element = 1; strcpy(out->name, "R8"); return 1;
    case 65:                             /* A8_UNORM */
        out->bytes_per_element = 1; strcpy(out->name, "A8"); return 1;
    case 67:                             /* R9G9B9E5_SHAREDEXP */
        out->bytes_per_element = 4; strcpy(out->name, "R9G9B9E5"); return 1;
    case 70: case 71: case 72:           /* BC1 */
        out->bytes_per_element = 8; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC1"); return 1;
    case 73: case 74: case 75:           /* BC2 */
        out->bytes_per_element = 16; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC2"); return 1;
    case 76: case 77: case 78:           /* BC3 */
        out->bytes_per_element = 16; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC3"); return 1;
    case 79: case 80: case 81:           /* BC4 */
        out->bytes_per_element = 8; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC4"); return 1;
    case 82: case 83: case 84:           /* BC5 */
        out->bytes_per_element = 16; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC5"); return 1;
    case 85:                             /* B5G6R5_UNORM */
        out->bytes_per_element = 2; strcpy(out->name, "B5G6R5"); return 1;
    case 86:                             /* B5G5R5A1_UNORM */
        out->bytes_per_element = 2; strcpy(out->name, "B5G5R5A1"); return 1;
    case 87: case 90: case 91: case 92: case 93:  /* B8G8R8A8/B8G8R8X8_* */
        out->bytes_per_element = 4; strcpy(out->name, "B8G8R8A8"); return 1;
    case 88:                             /* B8G8R8X8_UNORM */
        out->bytes_per_element = 4; strcpy(out->name, "B8G8R8X8"); return 1;
    case 94: case 95: case 96:           /* BC6H */
        out->bytes_per_element = 16; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC6H"); return 1;
    case 97: case 98: case 99:           /* BC7 */
        out->bytes_per_element = 16; out->block_width = 4; out->block_height = 4;
        strcpy(out->name, "BC7"); return 1;
    default:
        return 0;
    }
}

static uint32_t shift_ceil(uint32_t value, uint32_t shift)
{
    return (value + (1u << shift) - 1u) >> shift;
}

static uint32_t align_up_u32(uint32_t value, uint32_t boundary)
{
    return (value + boundary - 1u) / boundary * boundary;
}

static uint32_t local_index(const tb_pattern* p, uint32_t x, uint32_t y)
{
    uint32_t local = 0;
    uint32_t bit;
    for (bit = 0; bit < p->bit_count; bit++) {
        uint32_t term = p->bits[bit];
        uint32_t v = term < 8u ? ((x >> term) & 1u) : ((y >> (term - 8u)) & 1u);
        local |= v << bit;
    }
    return local;
}

static uint32_t max_mips_in_tail(uint32_t tile_log2)
{
    /* AddrLib GetMaxNumMipsInTail: 256 B micro tiles have no mip tail; 4 KB and
     * 8 KB tiles hold 1 + 2^(log2-9); anything larger holds log2-4.  The old
     * form shifted by (8-9) for a 256 B tile, which is undefined. */
    if (tile_log2 <= 8u) return 0u;
    if (tile_log2 <= 11u) return 1u + (1u << (tile_log2 - 9u));
    return tile_log2 - 4u;
}

/* Build the AddrLib thin-surface layout.  Returns 0 on success. */
static int build_surface(uint32_t width, uint32_t height, uint32_t mip_levels,
                         uint32_t array_size, const tb_mode* mode,
                         const tb_format* format, tb_surface* s, char* why,
                         uint32_t why_size)
{
    uint32_t elem_w, elem_h, tile_log2, max_tail, tail_w, tail_h, i, j;
    uint64_t offset;
    if (!s || !mode || !format) return 1;
    memset(s, 0, sizeof(*s));
    if (!mode->supported) {
        if (why) strncpy(why, mode->reason[0] ? mode->reason : "unsupported mode", why_size - 1);
        return 1;
    }
    if (!format->bytes_per_element || (format->block_width != 1 && format->block_width != 4)) {
        if (why) strncpy(why, "unsupported format element shape", why_size - 1);
        return 1;
    }
    if (width == 0 || height == 0 || mip_levels == 0 || array_size == 0) {
        if (why) strncpy(why, "non-positive surface dimensions", why_size - 1);
        return 1;
    }
    if (mip_levels > TB_MAX_MIPS) {
        if (why) strncpy(why, "too many mip levels", why_size - 1);
        return 1;
    }
    switch (format->bytes_per_element) {
    case 1: s->elem_log2 = 0; break;
    case 2: s->elem_log2 = 1; break;
    case 4: s->elem_log2 = 2; break;
    case 8: s->elem_log2 = 3; break;
    case 16: s->elem_log2 = 4; break;
    default:
        if (why) strncpy(why, "unsupported bytes per element", why_size - 1);
        return 1;
    }
    {
        const tb_pattern* base = pattern_base(mode);
        if (!base) {
            if (why) strncpy(why, "no pattern table for the mode", why_size - 1);
            return 1;
        }
        s->pattern = &base[s->elem_log2];
    }
    s->bpe = format->bytes_per_element;
    s->tile_width = s->pattern->tile_width;
    s->tile_height = s->pattern->tile_height;
    s->tile_bytes = s->tile_width * s->tile_height * s->bpe;
    s->num_mips = mip_levels;
    s->num_slices = array_size;
    tile_log2 = s->tile_bytes == 256u ? 8u : (s->tile_bytes == 4096u ? 12u : 16u);
    /* AddrLib's 256 B micro-tiling has no mip tail: every level is a plain
     * tile-aligned block, so multi-mip 256 B surfaces are modelled too. */
    elem_w = format->block_width == 4 ? shift_ceil(width, 2) : width;
    elem_h = format->block_height == 4 ? shift_ceil(height, 2) : height;
    max_tail = max_mips_in_tail(tile_log2);
    tail_w = s->tile_width / 2u;
    tail_h = s->tile_height;

    s->first_tail = mip_levels;
    for (i = 0; i < mip_levels; i++) {
        uint32_t mw = shift_ceil(elem_w, i);
        uint32_t mh = shift_ceil(elem_h, i);
        if (mw == 0) mw = 1;
        if (mh == 0) mh = 1;
        if (mw <= tail_w && mh <= tail_h && (mip_levels - i) <= max_tail) {
            s->first_tail = i;
            break;
        }
    }

    offset = s->first_tail != mip_levels ? s->tile_bytes : 0u;
    for (i = s->first_tail; i-- > 0;) {
        uint32_t mw = shift_ceil(elem_w, i);
        uint32_t mh = shift_ceil(elem_h, i);
        uint32_t pitch, rows;
        uint64_t size;
        if (mw == 0) mw = 1;
        if (mh == 0) mh = 1;
        pitch = align_up_u32(mw, s->tile_width);
        rows = align_up_u32(mh, s->tile_height);
        size = (uint64_t)pitch * rows * s->bpe;
        s->mips[i].width = mw;
        s->mips[i].height = mh;
        s->mips[i].pitch = pitch;
        s->mips[i].offset = offset;
        s->mips[i].in_tail = 0;
        offset += size;
    }
    s->slice_size = offset;

    {
        uint32_t tail_pitch = tail_w;
        uint32_t tail_height = tail_h;
        for (j = 0, i = s->first_tail; i < mip_levels; i++, j++) {
            uint32_t m = max_tail - 1u - j;
            uint32_t mip_offset = m > 6u ? (16u << m) : (m << 8);
            uint32_t mx = (((mip_offset >> 9) & 1u) | ((mip_offset >> 10) & 2u) |
                           ((mip_offset >> 11) & 4u) | ((mip_offset >> 12) & 8u) |
                           ((mip_offset >> 13) & 16u) | ((mip_offset >> 14) & 32u));
            uint32_t my = (((mip_offset >> 8) & 1u) | ((mip_offset >> 9) & 2u) |
                           ((mip_offset >> 10) & 4u) | ((mip_offset >> 11) & 8u) |
                           ((mip_offset >> 12) & 16u) | ((mip_offset >> 13) & 32u));
            uint32_t mw = shift_ceil(elem_w, i);
            uint32_t mh = shift_ceil(elem_h, i);
            if (tile_log2 & 1u) {
                uint32_t t = mx;
                mx = my;
                my = t;
                if (s->elem_log2 & 1u) {
                    my = (my << 1) | (mx & 1u);
                    mx >>= 1;
                }
            }
            s->mips[i].width = mw ? mw : 1u;
            s->mips[i].height = mh ? mh : 1u;
            s->mips[i].pitch = tail_pitch;
            s->mips[i].offset = 0;
            s->mips[i].in_tail = 1;
            s->mips[i].tail_x = mx * k_block256_2d[s->elem_log2].w;
            s->mips[i].tail_y = my * k_block256_2d[s->elem_log2].h;
            tail_pitch = tail_pitch >> 1;
            if (tail_pitch < k_block256_2d[s->elem_log2].w)
                tail_pitch = k_block256_2d[s->elem_log2].w;
            tail_height = tail_height >> 1;
            if (tail_height < k_block256_2d[s->elem_log2].h)
                tail_height = k_block256_2d[s->elem_log2].h;
        }
    }
    s->size = s->slice_size * s->num_slices;
    return 0;
}

static uint64_t element_offset(const tb_surface* s, const tb_mip* mip,
                               uint32_t slice, uint32_t x, uint32_t y)
{
    uint64_t base = s->slice_size * slice;
    uint32_t local;
    if (mip->in_tail) {
        local = local_index(s->pattern, x + mip->tail_x, y + mip->tail_y);
        return base + (uint64_t)local * s->bpe;
    }
    {
        uint32_t tile_x = x / s->tile_width;
        uint32_t tile_y = y / s->tile_height;
        uint32_t tiles_per_row = mip->pitch / s->tile_width;
        uint32_t tile_index = tile_y * tiles_per_row + tile_x;
        local = local_index(s->pattern, x % s->tile_width, y % s->tile_height);
        return base + mip->offset + (uint64_t)tile_index * s->tile_bytes +
               (uint64_t)local * s->bpe;
    }
}

/* ---- 3D thick tiles (64 KB SW_64KB_S / SW_64KB_D) -----------------------
 *
 * Additive to the 2-D model above.  A 3D standard/display tile is "thick":
 * addrlib picks a 3-D block from BLOCK_1K_3D, stores block[2] depth slabs per
 * slice, and the micro/macro equations carry a Z coordinate.  The formulas
 * mirror victory-formats/src/texture.rs (ComputeThickBlockDimension,
 * GetMipTailDim, GetMaxNumMipsInTail and the thick tail placement).  Only the
 * 64 KB modes are modelled here; the 4 KB 3D shape is left to the 2-D/array
 * path.  Existing 2-D, array and BC5 behaviour is untouched.
 */
typedef struct tb_axes3d {
    uint8_t bit[3][12];   /* per axis: coordinate bit -> element-index bit */
    uint8_t n[3];
} tb_axes3d;

typedef struct tb_mip3d {
    uint32_t width, height, depth;
    uint32_t pitch;       /* elements, tile-aligned (non-tail) */
    uint64_t offset;
    uint32_t in_tail;
    uint32_t tail_x, tail_y;   /* element coords inside the shared tail tile */
} tb_mip3d;

typedef struct tb_surface3d {
    uint32_t block[3];
    uint32_t bpe;
    uint32_t elem_log2;
    uint32_t num_mips;
    uint32_t slices;
    uint32_t first_tail;
    uint64_t slice_size;
    uint64_t size;
    tb_axes3d axes;
    tb_mip3d mips[TB_MAX_MIPS];
} tb_surface3d;

static const uint16_t k_block1k_3d[5][3] = {
    {16, 8, 8}, {8, 8, 8}, {8, 8, 4}, {8, 4, 4}, {4, 4, 4}
};
static const uint16_t k_block256_3d[5][3] = {
    {8, 4, 8}, {4, 4, 8}, {4, 4, 4}, {4, 2, 4}, {2, 2, 4}
};
/* AddrLib GFX10 thick S micro patterns (the 3D D modes share them). */
static const char* k_micro_thick[5] = {
    "x0x1z0y0z1y1x2z2",
    "--x0z0y0z1y1x1z2",
    "----x0y0z0y1x1z1",
    "------x0z0y0x1z1",
    "--------z0y0x0z1"
};

static void build_axes3d(uint32_t elem_log2, uint32_t block_log2, tb_axes3d* a)
{
    uint32_t idx[3] = {0u, 0u, 0u};
    uint8_t elem_bit = 0u;
    uint32_t p;
    memset(a, 0, sizeof(*a));
    if (elem_log2 > 4u) elem_log2 = 4u;
    for (p = 0; p < 8u; p++) {
        char axis = k_micro_thick[elem_log2][2u * p];
        uint32_t ai;
        if (axis == '-') continue;      /* element-internal byte bit */
        ai = (axis == 'x') ? 0u : ((axis == 'y') ? 1u : 2u);
        if (idx[ai] < 12u) a->bit[ai][idx[ai]++] = elem_bit;
        elem_bit++;
    }
    /* Bits 8..block_log2-1 cycle Y, X, Z (ComputeSurfaceInfoMacroTiled). */
    for (p = 8u; p < block_log2; p++) {
        uint32_t ai = (p - 8u) % 3u;
        ai = (ai == 0u) ? 1u : ((ai == 1u) ? 0u : 2u);
        if (idx[ai] < 12u) a->bit[ai][idx[ai]++] = elem_bit;
        elem_bit++;
    }
    a->n[0] = (uint8_t)idx[0];
    a->n[1] = (uint8_t)idx[1];
    a->n[2] = (uint8_t)idx[2];
}

static uint32_t local_index3d(const tb_axes3d* a, uint32_t x, uint32_t y, uint32_t z)
{
    uint32_t local = 0u, ai, i;
    for (ai = 0u; ai < 3u; ai++) {
        uint32_t c = (ai == 0u) ? x : ((ai == 1u) ? y : z);
        for (i = 0u; i < a->n[ai]; i++)
            local |= ((c >> i) & 1u) << a->bit[ai][i];
    }
    return local;
}

static int build_surface3d(uint32_t width, uint32_t height, uint32_t depth,
                           uint32_t mip_levels, const tb_mode* mode,
                           const tb_format* format, tb_surface3d* s, char* why,
                           uint32_t why_size)
{
    uint32_t e, i, tail_max[2], max_tail, first_tail;
    uint64_t sizes[TB_MAX_MIPS];
    uint64_t offset, slice_size = 0u;
    uint32_t elem_w, elem_h, elem_d;
    if (!s || !mode || !format) return 1;
    memset(s, 0, sizeof(*s));
    if (!mode->supported) {
        if (why) strncpy(why, mode->reason[0] ? mode->reason : "unsupported mode", why_size - 1);
        return 1;
    }
    if (mode->tile_bytes != 65536u ||
        !(mode->mode_index == 8u || mode->mode_index == 9u || mode->mode_index == 10u)) {
        if (why) strncpy(why, "the 3D thick model covers SW_64KB_S/D only", why_size - 1);
        return 1;
    }
    if (!format->bytes_per_element || (format->block_width != 1 && format->block_width != 4)) {
        if (why) strncpy(why, "unsupported format element shape", why_size - 1);
        return 1;
    }
    if (!width || !height || !depth || !mip_levels || mip_levels > TB_MAX_MIPS) {
        if (why) strncpy(why, "non-positive 3D dimensions or too many mips", why_size - 1);
        return 1;
    }
    switch (format->bytes_per_element) {
    case 1: s->elem_log2 = 0; break;
    case 2: s->elem_log2 = 1; break;
    case 4: s->elem_log2 = 2; break;
    case 8: s->elem_log2 = 3; break;
    case 16: s->elem_log2 = 4; break;
    default:
        if (why) strncpy(why, "unsupported bytes per element", why_size - 1);
        return 1;
    }
    e = s->elem_log2;
    s->bpe = format->bytes_per_element;
    /* 64 KB: amp = (16-10)/3 = 2, rest = 0 -> every component << 2. */
    s->block[0] = (uint32_t)k_block1k_3d[e][0] << 2;
    s->block[1] = (uint32_t)k_block1k_3d[e][1] << 2;
    s->block[2] = (uint32_t)k_block1k_3d[e][2] << 2;
    build_axes3d(e, 16u, &s->axes);
    s->num_mips = mip_levels;
    elem_w = (format->block_width == 4u) ? shift_ceil(width, 2) : width;
    elem_h = (format->block_height == 4u) ? shift_ceil(height, 2) : height;
    elem_d = depth;
    s->slices = (elem_d + s->block[2] - 1u) / s->block[2];
    if (!s->slices) s->slices = 1u;
    /* GetMipTailDim for a thick 64 KB block: block_log2 % 3 == 1 -> halve X. */
    tail_max[0] = s->block[0] >> 1;
    tail_max[1] = s->block[1];
    max_tail = 10u;   /* effective = 16 - (16-8)/3 = 14; 14 - 4 */
    first_tail = mip_levels;
    memset(sizes, 0, sizeof(sizes));
    for (i = 0; i < mip_levels; i++) {
        uint32_t mw = shift_ceil(elem_w, i), mh = shift_ceil(elem_h, i);
        uint32_t md = shift_ceil(elem_d, i);
        uint32_t pitch, rows;
        uint64_t one;
        if (!mw) mw = 1u;
        if (!mh) mh = 1u;
        if (!md) md = 1u;
        if (mw <= tail_max[0] && mh <= tail_max[1] && (mip_levels - i) <= max_tail) {
            first_tail = i;
            slice_size += 65536ull / s->block[2];
            break;
        }
        pitch = align_up_u32(mw, s->block[0]);
        rows = align_up_u32(mh, s->block[1]);
        one = (uint64_t)pitch * rows * s->bpe;
        slice_size += one;
        sizes[i] = one * s->block[2];
        s->mips[i].width = mw;
        s->mips[i].height = mh;
        s->mips[i].depth = md;
        s->mips[i].pitch = pitch;
        s->mips[i].in_tail = 0;
    }
    offset = (first_tail < mip_levels) ? 65536ull : 0ull;
    for (i = first_tail; i-- > 0u;) {
        s->mips[i].offset = offset;
        offset += sizes[i];
    }
    slice_size *= s->block[2];
    s->first_tail = first_tail;
    /* Thick tail placement (addrlib GetMipTailDim/offset bits). */
    {
        uint32_t pitch = tail_max[0], rows = tail_max[1];
        uint32_t j;
        for (j = 0u, i = first_tail; i < mip_levels; i++, j++) {
            uint32_t m = max_tail - 1u - j;
            uint32_t mip_offset = (m > 6u) ? (16u << m) : (m << 8);
            uint32_t mx = (((mip_offset >> 9) & 1u) | ((mip_offset >> 10) & 2u) |
                           ((mip_offset >> 11) & 4u) | ((mip_offset >> 12) & 8u) |
                           ((mip_offset >> 13) & 16u) | ((mip_offset >> 14) & 32u));
            uint32_t my = (((mip_offset >> 8) & 1u) | ((mip_offset >> 9) & 2u) |
                           ((mip_offset >> 10) & 4u) | ((mip_offset >> 11) & 8u) |
                           ((mip_offset >> 12) & 16u) | ((mip_offset >> 13) & 32u));
            uint32_t mw = shift_ceil(elem_w, i), mh = shift_ceil(elem_h, i);
            uint32_t md = shift_ceil(elem_d, i);
            if (!mw) mw = 1u;
            if (!mh) mh = 1u;
            if (!md) md = 1u;
            s->mips[i].width = mw;
            s->mips[i].height = mh;
            s->mips[i].depth = md;
            s->mips[i].pitch = pitch;
            s->mips[i].offset = 0u;
            s->mips[i].in_tail = 1u;
            s->mips[i].tail_x = mx * (uint32_t)k_block256_3d[e][0];
            s->mips[i].tail_y = my * (uint32_t)k_block256_3d[e][1];
            pitch = pitch >> 1;
            if (pitch < k_block256_3d[e][0]) pitch = k_block256_3d[e][0];
            rows = rows >> 1;
            if (rows < k_block256_3d[e][1]) rows = k_block256_3d[e][1];
        }
    }
    s->slice_size = slice_size;
    s->size = slice_size * s->slices;
    return 0;
}

static uint64_t element_offset3d(const tb_surface3d* s, const tb_mip3d* m,
                                 uint32_t x, uint32_t y, uint32_t z)
{
    uint32_t slab = z / s->block[2];
    uint32_t zi = z % s->block[2];
    uint64_t base = (uint64_t)slab * s->slice_size + m->offset;
    uint32_t local;
    if (m->in_tail) {
        local = local_index3d(&s->axes, x + m->tail_x, y + m->tail_y, zi);
        return base + (uint64_t)local * s->bpe;
    }
    {
        uint32_t tile_x = x / s->block[0];
        uint32_t tile_y = y / s->block[1];
        uint32_t tiles_per_row = m->pitch / s->block[0];
        uint32_t tile_index = tile_y * tiles_per_row + tile_x;
        local = local_index3d(&s->axes, x % s->block[0], y % s->block[1], zi);
        return base + (uint64_t)tile_index * 65536ull + (uint64_t)local * s->bpe;
    }
}

uint64_t tb_tiled_size3d(uint32_t width, uint32_t height, uint32_t depth,
                         uint32_t mip_levels, const tb_mode* mode,
                         const tb_format* format)
{
    tb_surface3d s;
    char why[96];
    why[0] = 0;
    if (build_surface3d(width, height, depth, mip_levels, mode, format, &s, why,
                        sizeof(why)) != 0)
        return 0;
    return s.size;
}

int tb_detile3d(uint32_t width, uint32_t height, uint32_t depth,
                uint32_t mip_levels, const tb_mode* mode, const tb_format* format,
                const void* tiled, uint64_t tiled_size,
                const tb_upload_subresource* subs, uint32_t sub_count,
                void* linear, uint64_t linear_size, char* why, uint32_t why_size)
{
    tb_surface3d s;
    uint32_t level;
    if (why && why_size) why[0] = 0;
    if (!tiled || !linear || !subs) {
        if (why) strncpy(why, "NULL buffer or subresource table", why_size - 1);
        return 1;
    }
    if (build_surface3d(width, height, depth, mip_levels, mode, format, &s, why,
                        why_size) != 0)
        return 1;
    if (tiled_size < s.size) {
        if (why) strncpy(why, "the tiled payload is smaller than the modelled 3D surface",
                         why_size - 1);
        return 1;
    }
    if (sub_count != mip_levels) {
        if (why) strncpy(why, "3D subresource count must equal the mip count", why_size - 1);
        return 1;
    }
    for (level = 0; level < mip_levels; level++) {
        const tb_mip3d* m = &s.mips[level];
        const tb_upload_subresource* u = &subs[level];
        uint32_t z, y, x;
        for (z = 0; z < m->depth; z++) {
            for (y = 0; y < m->height; y++) {
                for (x = 0; x < m->width; x++) {
                    uint64_t src = element_offset3d(&s, m, x, y, z);
                    uint64_t dst = u->offset +
                                   ((uint64_t)z * u->rows + y) * u->row_pitch +
                                   (uint64_t)x * s.bpe;
                    uint64_t row_left = (uint64_t)x * s.bpe < u->row_size
                                            ? u->row_size - (uint64_t)x * s.bpe
                                            : 0;
                    uint64_t n = row_left < s.bpe ? row_left : s.bpe;
                    if (!n) continue;
                    if (src + n > tiled_size || dst + n > linear_size) {
                        if (why) strncpy(why, "a 3D element maps outside the supplied buffers",
                                         why_size - 1);
                        return 1;
                    }
                    memcpy((unsigned char*)linear + dst, (const unsigned char*)tiled + src,
                           (size_t)n);
                }
            }
        }
    }
    return 0;
}

int tb_tile3d(uint32_t width, uint32_t height, uint32_t depth, uint32_t mip_levels,
              const tb_mode* mode, const tb_format* format, const void* linear,
              uint64_t linear_size, const tb_upload_subresource* subs,
              uint32_t sub_count, void* tiled, uint64_t tiled_size, char* why,
              uint32_t why_size)
{
    tb_surface3d s;
    uint32_t level;
    if (why && why_size) why[0] = 0;
    if (!tiled || !linear || !subs) {
        if (why) strncpy(why, "NULL buffer or subresource table", why_size - 1);
        return 1;
    }
    if (build_surface3d(width, height, depth, mip_levels, mode, format, &s, why,
                        why_size) != 0)
        return 1;
    if (tiled_size < s.size) {
        if (why) strncpy(why, "the tiled buffer is smaller than the modelled 3D surface",
                         why_size - 1);
        return 1;
    }
    if (sub_count != mip_levels) {
        if (why) strncpy(why, "3D subresource count must equal the mip count", why_size - 1);
        return 1;
    }
    memset(tiled, 0, (size_t)s.size);
    for (level = 0; level < mip_levels; level++) {
        const tb_mip3d* m = &s.mips[level];
        const tb_upload_subresource* u = &subs[level];
        uint32_t z, y, x;
        for (z = 0; z < m->depth; z++) {
            for (y = 0; y < m->height; y++) {
                for (x = 0; x < m->width; x++) {
                    uint64_t dst = element_offset3d(&s, m, x, y, z);
                    uint64_t src = u->offset +
                                   ((uint64_t)z * u->rows + y) * u->row_pitch +
                                   (uint64_t)x * s.bpe;
                    uint64_t row_left = (uint64_t)x * s.bpe < u->row_size
                                            ? u->row_size - (uint64_t)x * s.bpe
                                            : 0;
                    uint64_t n = row_left < s.bpe ? row_left : s.bpe;
                    if (!n) continue;
                    if (dst + n > tiled_size || src + n > linear_size) {
                        if (why) strncpy(why, "a 3D element maps outside the supplied buffers",
                                         why_size - 1);
                        return 1;
                    }
                    memcpy((unsigned char*)tiled + dst, (const unsigned char*)linear + src,
                           (size_t)n);
                }
            }
        }
    }
    return 0;
}

uint64_t tb_tiled_size(uint32_t width, uint32_t height, uint32_t mip_levels,
                       uint32_t array_size, const tb_mode* mode,
                       const tb_format* format)
{
    tb_surface s;
    char why[96];
    why[0] = 0;
    if (build_surface(width, height, mip_levels, array_size, mode, format, &s, why,
                      sizeof(why)) != 0)
        return 0;
    return s.size;
}

static int check_subresources(uint32_t mip_levels, uint32_t array_size,
                              uint32_t sub_count, char* why, uint32_t why_size)
{
    if (sub_count != mip_levels * array_size) {
        if (why) strncpy(why, "subresource count does not match mip_levels*array_size",
                         why_size - 1);
        return 1;
    }
    return 0;
}

int tb_detile(uint32_t width, uint32_t height, uint32_t mip_levels,
              uint32_t array_size, const tb_mode* mode, const tb_format* format,
              const void* tiled, uint64_t tiled_size,
              const tb_upload_subresource* subs, uint32_t sub_count,
              void* linear, uint64_t linear_size, char* why, uint32_t why_size)
{
    tb_surface s;
    uint32_t sub;
    if (why && why_size) why[0] = 0;
    if (!tiled || !linear || !subs) {
        if (why) strncpy(why, "NULL buffer or subresource table", why_size - 1);
        return 1;
    }
    if (build_surface(width, height, mip_levels, array_size, mode, format, &s, why,
                      why_size) != 0)
        return 1;
    if (tiled_size < s.size) {
        if (why) strncpy(why, "the tiled payload is smaller than the modelled surface",
                         why_size - 1);
        return 1;
    }
    if (check_subresources(mip_levels, array_size, sub_count, why, why_size) != 0)
        return 1;
    for (sub = 0; sub < sub_count; sub++) {
        uint32_t level = sub % mip_levels;
        uint32_t slice = sub / mip_levels;
        const tb_mip* mip = &s.mips[level];
        const tb_upload_subresource* u = &subs[sub];
        uint32_t y, x;
        for (y = 0; y < mip->height; y++) {
            for (x = 0; x < mip->width; x++) {
                uint64_t src = element_offset(&s, mip, slice, x, y);
                uint64_t dst = u->offset + (uint64_t)y * u->row_pitch + (uint64_t)x * s.bpe;
                uint64_t row_left = (uint64_t)x * s.bpe < u->row_size
                                        ? u->row_size - (uint64_t)x * s.bpe
                                        : 0;
                uint64_t n = row_left < s.bpe ? row_left : s.bpe;
                if (!n) continue;
                if (src + n > tiled_size || dst + n > linear_size) {
                    if (why) strncpy(why, "an element maps outside the supplied buffers",
                                     why_size - 1);
                    return 1;
                }
                memcpy((unsigned char*)linear + dst, (const unsigned char*)tiled + src,
                       (size_t)n);
            }
        }
    }
    return 0;
}

int tb_tile(uint32_t width, uint32_t height, uint32_t mip_levels,
            uint32_t array_size, const tb_mode* mode, const tb_format* format,
            const void* linear, uint64_t linear_size,
            const tb_upload_subresource* subs, uint32_t sub_count,
            void* tiled, uint64_t tiled_size, char* why, uint32_t why_size)
{
    tb_surface s;
    uint32_t sub;
    if (why && why_size) why[0] = 0;
    if (!tiled || !linear || !subs) {
        if (why) strncpy(why, "NULL buffer or subresource table", why_size - 1);
        return 1;
    }
    if (build_surface(width, height, mip_levels, array_size, mode, format, &s, why,
                      why_size) != 0)
        return 1;
    if (tiled_size < s.size) {
        if (why) strncpy(why, "the tiled buffer is smaller than the modelled surface",
                         why_size - 1);
        return 1;
    }
    if (check_subresources(mip_levels, array_size, sub_count, why, why_size) != 0)
        return 1;
    memset(tiled, 0, (size_t)s.size);
    for (sub = 0; sub < sub_count; sub++) {
        uint32_t level = sub % mip_levels;
        uint32_t slice = sub / mip_levels;
        const tb_mip* mip = &s.mips[level];
        const tb_upload_subresource* u = &subs[sub];
        uint32_t y, x;
        for (y = 0; y < mip->height; y++) {
            for (x = 0; x < mip->width; x++) {
                uint64_t dst = element_offset(&s, mip, slice, x, y);
                uint64_t src = u->offset + (uint64_t)y * u->row_pitch + (uint64_t)x * s.bpe;
                uint64_t row_left = (uint64_t)x * s.bpe < u->row_size
                                        ? u->row_size - (uint64_t)x * s.bpe
                                        : 0;
                uint64_t n = row_left < s.bpe ? row_left : s.bpe;
                if (!n) continue;
                if (dst + n > tiled_size || src + n > linear_size) {
                    if (why) strncpy(why, "an element maps outside the supplied buffers",
                                     why_size - 1);
                    return 1;
                }
                memcpy((unsigned char*)tiled + dst, (const unsigned char*)linear + src,
                       (size_t)n);
            }
        }
    }
    return 0;
}
