/* Day-1 boot imports observed in the authorized target title EXE preflight.
 * These are deliberately small, fail-safe host surfaces: no game data, no
 * package access, and no guessed Xbox pointer dereference. */
#include "internal.h"
#include <stdlib.h>

HRESULT gdkhost_d3d12_configure_virtual_memory_x(void) { return S_OK; }

BOOL gdkhost_xmem_is_tools_mem_available(void) { return FALSE; }

BOOL gdkhost_apu_is_virtual_address_valid(uint64_t address)
{
    return address != 0;
}

/* ---------------------------------------------------------------- */
/* chad.dll (Xbox audio DSP)                                        */
/* ---------------------------------------------------------------- */
static uint32_t g_xdsp_token;

static void write_handle_if_null(void* p)
{
    uintptr_t v = (uintptr_t)p;
    if (v <= 0x10000u) return;
    if (!gdkhost__writable_range(p, sizeof(void*))) return;
    if (*(void**)p == NULL) *(void**)p = (void*)&g_xdsp_token;
}

HRESULT gdkhost_xdsp_activate(void* a, void* b, void* c, void* d)
{
    (void)a;
    write_handle_if_null(b);
    write_handle_if_null(c);
    write_handle_if_null(d);
    return S_OK;
}

HRESULT gdkhost_xdsp_connect_with_maximum_stream_limit(void* a, void* b,
                                                        void* c, void* d,
                                                        void* e, void* f)
{
    (void)a; (void)b; (void)c; (void)d; (void)e;
    write_handle_if_null(f);
    return S_OK;
}

HRESULT gdkhost_xdsp_deactivate(void* a) { (void)a; return S_OK; }
HRESULT gdkhost_xdsp_disconnect(void* a) { (void)a; return S_OK; }
HRESULT gdkhost_xdsp_submit_command(void* a, void* b, void* c)
{
    (void)a; (void)b; (void)c;
    return S_OK;
}

/* ---------------------------------------------------------------- */
/* xg_xs.dll (Xbox Scarlett texture layout / tiling library)        */
/* ---------------------------------------------------------------- */
/* Exact Xbox Scarlett IXGTextureAddressComputer ABI:
 *   +0x00 AddRef() -> ULONG
 *   +0x08 Release() -> ULONG
 *   +0x10 GetResourceLayout(XG_RESOURCE_LAYOUT* out) -> HRESULT  (0x1B40 bytes)
 *   +0x30 GetTexelElementOffsetBytes(plane, mip, x, y, z, sample, *bit) -> UINT64
 *   +0x40 CopyIntoSubresource(tiled, plane, sub, linear, row_pitch, depth_pitch) -> HRESULT
 *   +0x48 CopyFromSubresource(linear, plane, sub, sample, tiled, row_pitch, depth_pitch) -> HRESULT
 *   +0x50 GetResourceTiling(*tiles, *packed, *shape, *count, first, *out) -> HRESULT
 *
 * GFX10 (RDNA2) addressing follows AMD AddrLib (MIT). */

#define XG_DESC_BYTES     0x38u
#define XG_MAX_MIPS       15u
#define XG_MAX_SLICES     2048u
#define XG_MAX_DIM        16384u
#define XG_DIM_TEXTURE1D  2u
#define XG_DIM_TEXTURE2D  3u
#define XG_DIM_TEXTURE3D  4u
#define XG_SWIZZLED       0x100u
#define XG_ROW_MAJOR      1u
#define XG_FLAG_RT        1u
#define XG_FLAG_DS        2u

typedef struct xg_texture_desc {
    uint32_t dimension;       /* +0x00 */
    uint32_t reserved0;       /* +0x04 */
    uint64_t alignment;       /* +0x08 */
    uint64_t width;           /* +0x10 */
    uint32_t height;          /* +0x18 */
    uint16_t depth_or_slices; /* +0x1c */
    uint16_t mip_levels;      /* +0x1e */
    uint32_t format;          /* +0x20 DXGI_FORMAT */
    uint32_t sample_count;    /* +0x24 */
    uint32_t sample_quality;  /* +0x28 */
    uint32_t layout;          /* +0x2c 0=suggest, 1=ROW_MAJOR, 0x100|swizzle */
    uint32_t flags;           /* +0x30 */
    uint32_t reserved2;       /* +0x34 */
} xg_texture_desc;

_Static_assert(sizeof(xg_texture_desc) == XG_DESC_BYTES,
               "D3D12_RESOURCE_DESC / XG desc is 56 bytes");

typedef struct xg_format_info {
    uint32_t bytes_per_block;
    uint32_t block_width;
    uint32_t block_height;
    uint32_t has_stencil;
} xg_format_info;

/* Standard DXGI_FORMAT -> element/block geometry. */
static int xg_dxgi_format_info(uint32_t fmt, xg_format_info* info)
{
    memset(info, 0, sizeof *info);
    info->block_width = 1u;
    info->block_height = 1u;
    switch (fmt) {
    /* 128-bit (16 bytes) */
    case 1u: case 2u: case 3u: case 4u:
        info->bytes_per_block = 16u;
        return 1;
    /* 64-bit (8 bytes) */
    case 9u: case 10u: case 11u: case 12u: case 13u: case 14u:
    case 15u: case 16u: case 17u: case 18u:
        info->bytes_per_block = 8u;
        return 1;
    /* Depth32 + Stencil8 (dual plane: 4B depth + 1B stencil) */
    case 19u: case 20u:
        info->bytes_per_block = 4u;
        info->has_stencil = 1u;
        return 1;
    /* 32-bit (4 bytes) */
    case 21u: case 22u: case 23u: case 24u: case 25u: case 26u:
    case 27u: case 28u: case 29u: case 30u: case 31u: case 32u:
    case 33u: case 34u: case 35u: case 36u: case 37u: case 38u:
    case 39u: case 40u: case 41u: case 42u: case 43u:
    case 46u: case 47u:
    case 67u: case 87u: case 88u: case 90u: case 91u: case 92u: case 93u:
        info->bytes_per_block = 4u;
        return 1;
    /* Depth24 + Stencil8 (dual plane: 4B depth + 1B stencil) */
    case 44u: case 45u:
        info->bytes_per_block = 4u;
        info->has_stencil = 1u;
        return 1;
    /* 16-bit (2 bytes) */
    case 48u: case 49u: case 50u: case 51u: case 52u:
    case 53u: case 54u: case 55u: case 56u: case 57u: case 58u: case 59u:
    case 85u: case 86u: case 115u:
        info->bytes_per_block = 2u;
        return 1;
    /* 8-bit (1 byte) */
    case 60u: case 61u: case 62u: case 63u: case 64u: case 65u:
        info->bytes_per_block = 1u;
        return 1;
    /* BC1 / BC4: 8-byte 4x4 blocks */
    case 70u: case 71u: case 72u:
    case 79u: case 80u: case 81u:
        info->bytes_per_block = 8u;
        info->block_width = 4u;
        info->block_height = 4u;
        return 1;
    /* BC2 / BC3 / BC5 / BC6H / BC7: 16-byte 4x4 blocks */
    case 73u: case 74u: case 75u:
    case 76u: case 77u: case 78u:
    case 82u: case 83u: case 84u:
    case 94u: case 95u: case 96u:
    case 97u: case 98u: case 99u:
        info->bytes_per_block = 16u;
        info->block_width = 4u;
        info->block_height = 4u;
        return 1;
    default:
        return 0;
    }
}

typedef struct xg_mode_info {
    uint32_t tile_width;
    uint32_t tile_height;
    uint32_t bits;
    const uint8_t* equation;
} xg_mode_info;

static const uint8_t k_xg_eq_4ks_0[12] = { 0, 1, 2, 3, 8, 9, 10, 11, 12, 4, 13, 5 };
static const uint8_t k_xg_eq_4ks_1[11] = { 0, 1, 2, 8, 9, 10, 3, 11, 4, 12, 5 };
static const uint8_t k_xg_eq_4ks_2[10] = { 0, 1, 8, 9, 10, 2, 11, 3, 12, 4 };
static const uint8_t k_xg_eq_4ks_3[9]  = { 0, 8, 9, 1, 2, 10, 3, 11, 4 };
static const uint8_t k_xg_eq_4ks_4[8]  = { 8, 9, 0, 1, 10, 2, 11, 3 };
static const uint8_t k_xg_eq_4kd_0[12] = { 0, 1, 2, 9, 8, 10, 3, 11, 12, 4, 13, 5 };
static const uint8_t k_xg_eq_4kd_1[11] = { 0, 1, 2, 8, 9, 10, 3, 11, 4, 12, 5 };
static const uint8_t k_xg_eq_4kd_2[10] = { 0, 1, 8, 9, 10, 2, 11, 3, 12, 4 };
static const uint8_t k_xg_eq_4kd_3[9]  = { 0, 8, 1, 2, 9, 10, 3, 11, 4 };
static const uint8_t k_xg_eq_4kd_4[8]  = { 0, 8, 1, 9, 10, 2, 11, 3 };
static const uint8_t k_xg_eq_64ks_0[16] = { 0, 1, 2, 3, 8, 9, 10, 11, 12, 4, 13, 5, 14, 6, 15, 7 };
static const uint8_t k_xg_eq_64ks_1[15] = { 0, 1, 2, 8, 9, 10, 3, 11, 4, 12, 5, 13, 6, 14, 7 };
static const uint8_t k_xg_eq_64ks_2[14] = { 0, 1, 8, 9, 10, 2, 11, 3, 12, 4, 13, 5, 14, 6 };
static const uint8_t k_xg_eq_64ks_3[13] = { 0, 8, 9, 1, 2, 10, 3, 11, 4, 12, 5, 13, 6 };
static const uint8_t k_xg_eq_64ks_4[12] = { 8, 9, 0, 1, 10, 2, 11, 3, 12, 4, 13, 5 };
static const uint8_t k_xg_eq_64kd_0[16] = { 0, 1, 2, 9, 8, 10, 3, 11, 12, 4, 13, 5, 14, 6, 15, 7 };
static const uint8_t k_xg_eq_64kd_1[15] = { 0, 1, 2, 8, 9, 10, 3, 11, 4, 12, 5, 13, 6, 14, 7 };
static const uint8_t k_xg_eq_64kd_2[14] = { 0, 1, 8, 9, 10, 2, 11, 3, 12, 4, 13, 5, 14, 6 };
static const uint8_t k_xg_eq_64kd_3[13] = { 0, 8, 1, 2, 9, 10, 3, 11, 4, 12, 5, 13, 6 };
static const uint8_t k_xg_eq_64kd_4[12] = { 0, 8, 1, 9, 10, 2, 11, 3, 12, 4, 13, 5 };

static const xg_mode_info k_xg_modes[2][2][5] = {
    {
        {
            { 64u, 64u, 12u, k_xg_eq_4ks_0 },
            { 64u, 32u, 11u, k_xg_eq_4ks_1 },
            { 32u, 32u, 10u, k_xg_eq_4ks_2 },
            { 32u, 16u,  9u, k_xg_eq_4ks_3 },
            { 16u, 16u,  8u, k_xg_eq_4ks_4 }
        },
        {
            { 64u, 64u, 12u, k_xg_eq_4kd_0 },
            { 64u, 32u, 11u, k_xg_eq_4kd_1 },
            { 32u, 32u, 10u, k_xg_eq_4kd_2 },
            { 32u, 16u,  9u, k_xg_eq_4kd_3 },
            { 16u, 16u,  8u, k_xg_eq_4kd_4 }
        }
    },
    {
        {
            { 256u, 256u, 16u, k_xg_eq_64ks_0 },
            { 256u, 128u, 15u, k_xg_eq_64ks_1 },
            { 128u, 128u, 14u, k_xg_eq_64ks_2 },
            { 128u,  64u, 13u, k_xg_eq_64ks_3 },
            {  64u,  64u, 12u, k_xg_eq_64ks_4 }
        },
        {
            { 256u, 256u, 16u, k_xg_eq_64kd_0 },
            { 256u, 128u, 15u, k_xg_eq_64kd_1 },
            { 128u, 128u, 14u, k_xg_eq_64kd_2 },
            { 128u,  64u, 13u, k_xg_eq_64kd_3 },
            {  64u,  64u, 12u, k_xg_eq_64kd_4 }
        }
    }
};

static const uint8_t k_xg_block256[5][2] = {
    { 16u, 16u }, { 16u, 8u }, { 8u, 8u }, { 8u, 4u }, { 4u, 4u }
};

static uint32_t xg_suggested_swizzle(const xg_texture_desc* desc)
{
    if (!desc) return 5u;
    if (desc->dimension == XG_DIM_TEXTURE1D) return 0u; /* LINEAR */
    if (desc->flags & XG_FLAG_DS) return 24u;           /* SW_64KB_Z_X */
    if (desc->flags & XG_FLAG_RT) return 27u;           /* SW_64KB_R_X */
    return 5u;                                          /* SW_4KB_S */
}

static uint32_t xg_resolve_swizzle(const xg_texture_desc* desc)
{
    if (desc->layout == 0u) return xg_suggested_swizzle(desc);
    if (desc->layout == XG_ROW_MAJOR) return 0u;
    if ((desc->layout & ~0xFFu) == XG_SWIZZLED) return desc->layout & 0xFFu;
    return 0xFFFFFFFFu;
}

static const xg_mode_info* xg_mode_lookup(uint32_t swizzle,
                                          uint32_t elem_log2,
                                          uint32_t* tile_index,
                                          uint32_t* depth_index)
{
    switch (swizzle) {
    case 1u: case 5u: case 21u: case 23u: /* 256B_S, 4KB_S, 4KB_S_X, 4KB_R_X */
        *tile_index = 0u;
        *depth_index = 0u;
        break;
    case 2u: case 6u: case 22u:           /* 256B_D, 4KB_D, 4KB_D_X */
        *tile_index = 0u;
        *depth_index = 1u;
        break;
    case 9u: case 17u: case 24u: case 25u: case 27u: /* 64KB_S/S_T/Z_X/S_X/R_X */
        *tile_index = 1u;
        *depth_index = 0u;
        break;
    case 10u: case 18u: case 26u:         /* 64KB_D/D_T/D_X */
        *tile_index = 1u;
        *depth_index = 1u;
        break;
    default:
        return NULL;
    }
    return &k_xg_modes[*tile_index][*depth_index][elem_log2];
}

typedef struct xg_mip {
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint32_t pitch;
    uint32_t rows;
    uint64_t offset;
    uint64_t size;
    uint64_t slice_size;
    uint32_t in_tail;
    uint32_t tail_offset;
    uint32_t tail_x;
    uint32_t tail_y;
} xg_mip;

typedef struct xg_plane_plan {
    uint32_t usage;       /* 1=data, 7=depth, 8=stencil */
    uint32_t bpe;
    uint32_t block_w;
    uint32_t block_h;
    uint32_t elem_log2;
    uint32_t swizzle;
    uint32_t tiling;      /* 0 linear, 1 tiled */
    uint32_t tile_width;
    uint32_t tile_height;
    uint32_t tile_bytes;
    uint32_t tile_log2;
    uint64_t alignment;
    uint32_t mip_levels;
    uint32_t slices;
    uint32_t first_tail;
    const uint8_t* equation;
    uint32_t eq_bits;
    uint64_t plane_offset;
    uint64_t slice_pitch;
    uint64_t total_bytes;
    xg_mip mips[XG_MAX_MIPS];
} xg_plane_plan;

typedef struct xg_plan {
    xg_texture_desc desc;
    uint32_t mip_levels;
    uint32_t num_planes;
    uint64_t alignment;
    uint64_t total_bytes;
    xg_plane_plan planes[2];
} xg_plan;

static uint64_t xg_align(uint64_t value, uint64_t boundary)
{
    return ((value + boundary - 1u) / boundary) * boundary;
}

static uint32_t xg_elem_log2(uint32_t bpe)
{
    switch (bpe) {
    case 1u:  return 0u;
    case 2u:  return 1u;
    case 4u:  return 2u;
    case 8u:  return 3u;
    case 16u: return 4u;
    default:  return 0xFFu;
    }
}

static gdkhost_hresult xg_build_plane(const xg_texture_desc* desc,
                                      uint32_t bpe, uint32_t block_w, uint32_t block_h,
                                      uint32_t swizzle, uint32_t usage,
                                      xg_plane_plan* p)
{
    uint64_t elem_w, elem_h;
    uint32_t i, max_tail, samples, three_d;

    memset(p, 0, sizeof *p);
    p->usage = usage;
    p->bpe = bpe;
    p->block_w = block_w;
    p->block_h = block_h;
    p->elem_log2 = xg_elem_log2(bpe);
    if (p->elem_log2 == 0xFFu) return GDKHOST_E_NOTIMPL;
    p->swizzle = swizzle;
    p->mip_levels = desc->mip_levels ? desc->mip_levels : 1u;
    three_d = (desc->dimension == XG_DIM_TEXTURE3D) ? 1u : 0u;
    p->slices = desc->depth_or_slices ? desc->depth_or_slices : 1u;
    samples = desc->sample_count ? desc->sample_count : 1u;

    elem_w = (block_w == 4u) ? (desc->width + 3u) / 4u : desc->width;
    elem_h = (block_h == 4u) ? ((uint64_t)desc->height + 3u) / 4u : (uint64_t)desc->height;
    if (elem_w == 0u || elem_h == 0u) return GDKHOST_E_INVALIDARG;

    if (swizzle == 0u) {
        /* Linear: rows aligned to 256 bytes, mips packed smallest first. */
        uint32_t align_elems = 256u / bpe;
        uint64_t offset = 0u;
        p->tiling = 0u;
        p->alignment = 256u;
        p->first_tail = p->mip_levels;
        for (i = p->mip_levels; i-- > 0u; ) {
            xg_mip* mip = &p->mips[i];
            uint32_t mw = (uint32_t)(elem_w >> i);
            uint32_t mh = (uint32_t)(elem_h >> i);
            uint32_t md = three_d ? (p->slices >> i) : 1u;
            uint32_t pitch;
            if (mw == 0u) mw = 1u;
            if (mh == 0u) mh = 1u;
            if (md == 0u) md = 1u;
            pitch = (uint32_t)xg_align(mw, align_elems);
            mip->width = mw;
            mip->height = mh;
            mip->depth = md;
            mip->pitch = pitch;
            mip->rows = mh;
            mip->offset = offset;
            mip->slice_size = (uint64_t)pitch * mh * bpe;
            mip->size = mip->slice_size;
            offset += mip->size;
        }
        p->slice_pitch = offset;
        p->total_bytes = offset * p->slices;
        return GDKHOST_S_OK;
    }

    {
        uint32_t tile_index = 0u, depth_index = 0u;
        const xg_mode_info* mode = xg_mode_lookup(swizzle, p->elem_log2,
                                                  &tile_index, &depth_index);
        if (!mode) return GDKHOST_E_NOTIMPL;
        p->tiling = 1u;
        p->tile_width = mode->tile_width;
        p->tile_height = mode->tile_height;
        p->tile_bytes = mode->tile_width * mode->tile_height * bpe;
        p->tile_log2 = (tile_index == 0u) ? 12u : 16u;
        p->alignment = (uint64_t)1u << p->tile_log2;
        p->equation = mode->equation;
        p->eq_bits = mode->bits;
    }

    if (p->mip_levels == 1u) {
        xg_mip* mip = &p->mips[0];
        uint32_t pitch = (uint32_t)xg_align(elem_w, p->tile_width);
        uint32_t rows = (uint32_t)xg_align(elem_h, p->tile_height);
        p->first_tail = 1u;
        mip->width = (uint32_t)elem_w;
        mip->height = (uint32_t)elem_h;
        mip->depth = three_d ? p->slices : 1u;
        mip->pitch = pitch;
        mip->rows = rows;
        mip->offset = 0u;
        mip->slice_size = (uint64_t)pitch * rows * bpe * samples;
        mip->size = mip->slice_size;
        p->slice_pitch = mip->slice_size;
        p->total_bytes = p->slice_pitch * p->slices;
        return GDKHOST_S_OK;
    }

    max_tail = p->tile_log2 <= 11u ? 1u + (1u << (p->tile_log2 - 9u)) : p->tile_log2 - 4u;
    p->first_tail = p->mip_levels;
    for (i = 0u; i < p->mip_levels; ++i) {
        uint32_t mw = (uint32_t)(elem_w >> i);
        uint32_t mh = (uint32_t)(elem_h >> i);
        if (mw == 0u) mw = 1u;
        if (mh == 0u) mh = 1u;
        if (mw <= p->tile_width / 2u && mh <= p->tile_height &&
            p->mip_levels - i <= max_tail) {
            p->first_tail = i;
            break;
        }
    }

    {
        uint64_t offset = (p->first_tail != p->mip_levels) ? p->tile_bytes : 0u;
        for (i = p->first_tail; i-- > 0u; ) {
            xg_mip* mip = &p->mips[i];
            uint32_t mw = (uint32_t)(elem_w >> i);
            uint32_t mh = (uint32_t)(elem_h >> i);
            uint32_t md = three_d ? (p->slices >> i) : 1u;
            uint32_t pitch, rows;
            if (mw == 0u) mw = 1u;
            if (mh == 0u) mh = 1u;
            if (md == 0u) md = 1u;
            pitch = (uint32_t)xg_align(mw, p->tile_width);
            rows = (uint32_t)xg_align(mh, p->tile_height);
            mip->width = mw;
            mip->height = mh;
            mip->depth = md;
            mip->pitch = pitch;
            mip->rows = rows;
            mip->offset = offset;
            mip->slice_size = (uint64_t)pitch * rows * bpe * samples;
            mip->size = mip->slice_size;
            offset += mip->size;
        }
        p->slice_pitch = offset;
    }

    {
        uint32_t tail_pitch = p->tile_width / 2u;
        uint32_t tail_rows = p->tile_height;
        uint32_t j = 0u;
        for (i = p->first_tail; i < p->mip_levels; ++i, ++j) {
            xg_mip* mip = &p->mips[i];
            uint32_t m = max_tail - 1u - j;
            uint32_t mip_offset = m > 6u ? (16u << m) : (m << 8);
            uint32_t mx = ((mip_offset >> 9) & 1u) | ((mip_offset >> 10) & 2u) |
                          ((mip_offset >> 11) & 4u) | ((mip_offset >> 12) & 8u) |
                          ((mip_offset >> 13) & 16u) | ((mip_offset >> 14) & 32u);
            uint32_t my = ((mip_offset >> 8) & 1u) | ((mip_offset >> 9) & 2u) |
                          ((mip_offset >> 10) & 4u) | ((mip_offset >> 11) & 8u) |
                          ((mip_offset >> 12) & 16u) | ((mip_offset >> 13) & 32u);
            uint32_t mw = (uint32_t)(elem_w >> i);
            uint32_t mh = (uint32_t)(elem_h >> i);
            uint32_t md = three_d ? (p->slices >> i) : 1u;
            if (mw == 0u) mw = 1u;
            if (mh == 0u) mh = 1u;
            if (md == 0u) md = 1u;
            if (p->tile_log2 & 1u) {
                uint32_t swap = mx;
                mx = my;
                my = swap;
                if (p->elem_log2 & 1u) {
                    my = (my << 1) | (mx & 1u);
                    mx >>= 1;
                }
            }
            mip->width = mw;
            mip->height = mh;
            mip->depth = md;
            mip->pitch = tail_pitch;
            mip->rows = tail_rows;
            mip->offset = 0u;
            mip->tail_offset = mip_offset;
            mip->slice_size = (uint64_t)tail_pitch * tail_rows * bpe;
            mip->size = mip->slice_size;
            mip->in_tail = 1u;
            mip->tail_x = mx * k_xg_block256[p->elem_log2][0];
            mip->tail_y = my * k_xg_block256[p->elem_log2][1];
            tail_pitch >>= 1;
            tail_rows >>= 1;
            if (tail_pitch < k_xg_block256[p->elem_log2][0])
                tail_pitch = k_xg_block256[p->elem_log2][0];
            if (tail_rows < k_xg_block256[p->elem_log2][1])
                tail_rows = k_xg_block256[p->elem_log2][1];
        }
    }

    p->total_bytes = p->slice_pitch * p->slices;
    return GDKHOST_S_OK;
}

static gdkhost_hresult xg_plan_build(const xg_texture_desc* desc, xg_plan* plan)
{
    xg_format_info fmt;
    uint32_t swizzle, mips, slices, depth_usage;
    gdkhost_hresult hr;

    if (!desc || !plan) return GDKHOST_E_POINTER;
    memset(plan, 0, sizeof *plan);
    plan->desc = *desc;

    if (desc->dimension != XG_DIM_TEXTURE1D &&
        desc->dimension != XG_DIM_TEXTURE2D &&
        desc->dimension != XG_DIM_TEXTURE3D) {
        return GDKHOST_E_INVALIDARG;
    }
    if (desc->width == 0u || desc->height == 0u ||
        desc->width > XG_MAX_DIM || desc->height > XG_MAX_DIM) {
        return GDKHOST_E_INVALIDARG;
    }
    mips = desc->mip_levels ? desc->mip_levels : 1u;
    slices = desc->depth_or_slices ? desc->depth_or_slices : 1u;
    if (mips > XG_MAX_MIPS || slices > XG_MAX_SLICES) return GDKHOST_E_INVALIDARG;
    if (!xg_dxgi_format_info(desc->format, &fmt)) {
        char line[96];
        (void)snprintf(line, sizeof line, "xg: unsupported DXGI_FORMAT %lu",
                       (unsigned long)desc->format);
        gdkhost_log(1, line);
        return GDKHOST_E_INVALIDARG;
    }
    swizzle = xg_resolve_swizzle(desc);
    if (swizzle == 0xFFFFFFFFu) return GDKHOST_E_INVALIDARG;

    plan->mip_levels = mips;
    depth_usage = ((desc->flags & XG_FLAG_DS) && (fmt.has_stencil || mips == 1u)) ? 7u : 1u;
    hr = xg_build_plane(desc, fmt.bytes_per_block, fmt.block_width, fmt.block_height,
                        swizzle, depth_usage, &plan->planes[0]);
    if (hr < 0) return hr;
    plan->num_planes = 1u;
    plan->alignment = plan->planes[0].alignment;
    plan->total_bytes = plan->planes[0].total_bytes;

    if (fmt.has_stencil) {
        hr = xg_build_plane(desc, 1u, 1u, 1u, swizzle, 8u, &plan->planes[1]);
        if (hr < 0) return hr;
        plan->planes[1].plane_offset = xg_align(plan->total_bytes, plan->planes[1].alignment);
        plan->total_bytes = plan->planes[1].plane_offset + plan->planes[1].total_bytes;
        if (plan->planes[1].alignment > plan->alignment)
            plan->alignment = plan->planes[1].alignment;
        plan->num_planes = 2u;
    }
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* Exact Xbox Scarlett XG_RESOURCE_LAYOUT structs                     */
/* ------------------------------------------------------------------ */
typedef struct xg_mip_out {
    uint64_t size;            /* +0x00 */
    uint64_t offset;          /* +0x08 */
    uint64_t slice_size;      /* +0x10 */
    uint32_t pitch_texels;    /* +0x18 */
    uint32_t pitch_bytes;     /* +0x1c */
    uint32_t alignment;       /* +0x20 */
    uint32_t padded[3];       /* +0x24 */
    uint32_t elements[2];     /* +0x30 */
    uint32_t texels[2];       /* +0x38 */
    uint32_t depth_or_array;  /* +0x40 */
    uint32_t samples;         /* +0x44 */
    uint32_t swizzle;         /* +0x48 */
    uint32_t pad0;            /* +0x4c */
    uint64_t bank_rotation[2];/* +0x50 */
    uint32_t slice_depth;     /* +0x60 */
    uint32_t in_tail;         /* +0x64 */
    uint32_t tail_position;   /* +0x68 */
    uint32_t pad1;            /* +0x6c */
} xg_mip_out;

typedef struct xg_plane_out {
    uint32_t usage;           /* +0x00 */
    uint32_t pad0;            /* +0x04 */
    uint64_t size;            /* +0x08 */
    uint64_t slice_size;      /* +0x10 */
    uint64_t offset;          /* +0x18 */
    uint64_t alignment;       /* +0x20 */
    uint32_t element_bytes;   /* +0x28 */
    uint32_t standard_mips;   /* +0x2c */
    uint32_t tail_mips;       /* +0x30 */
    uint32_t pad1;            /* +0x34 */
    xg_mip_out mips[XG_MAX_MIPS]; /* +0x38 */
} xg_plane_out;

typedef struct xg_layout_out {
    uint64_t size;            /* +0x00 */
    uint64_t alignment;       /* +0x08 */
    uint32_t mips;            /* +0x10 */
    uint32_t planes;          /* +0x14 */
    xg_plane_out plane[4];    /* +0x18 */
    uint32_t dimension;       /* +0x1b38 */
    uint32_t pad0;            /* +0x1b3c */
} xg_layout_out;

_Static_assert(sizeof(xg_mip_out) == 0x70u, "XG_MIPLEVEL_LAYOUT is 0x70 bytes");
_Static_assert(sizeof(xg_plane_out) == 0x6C8u, "XG_PLANE_LAYOUT is 0x6C8 bytes");
_Static_assert(sizeof(xg_layout_out) == 0x1B40u, "XG_RESOURCE_LAYOUT is 0x1B40 bytes");

typedef struct xg_packed_mips {
    uint8_t standard;
    uint8_t packed;
    uint16_t pad;
    uint32_t tiles;
    uint32_t start;
} xg_packed_mips;

typedef struct xg_subresource_tiling {
    uint32_t width;
    uint16_t height;
    uint16_t depth;
    uint32_t start;
} xg_subresource_tiling;

static uint32_t xg_tail_swizzle(uint32_t sw)
{
    switch (sw) {
    case 2u: case 6u: case 10u: case 18u: case 22u: case 26u: return 2u;
    case 23u: case 27u: return 3u;
    case 24u: return 24u;
    default: return 1u;
    }
}

static uint64_t xg_tile_local(const xg_plane_plan* p, uint32_t lx, uint32_t ly)
{
    uint64_t local = 0u;
    uint32_t bit;
    for (bit = 0u; bit < p->eq_bits; ++bit) {
        uint8_t e = p->equation[bit];
        uint32_t v = (e < 8u) ? ((lx >> e) & 1u) : ((ly >> (e - 8u)) & 1u);
        local |= (uint64_t)v << bit;
    }
    return local;
}

static uint64_t xg_element_offset(const xg_plane_plan* p, const xg_mip* mip,
                                  uint32_t x, uint32_t y)
{
    uint64_t bpe = p->bpe;
    if (!p->tiling) {
        return mip->offset + ((uint64_t)y * mip->pitch + x) * bpe;
    }
    if (mip->in_tail) {
        return xg_tile_local(p, x + mip->tail_x, y + mip->tail_y) * bpe;
    }
    {
        uint32_t tx = x / p->tile_width;
        uint32_t ty = y / p->tile_height;
        uint32_t tiles_per_row = mip->pitch / p->tile_width;
        uint64_t tile_index = (uint64_t)ty * tiles_per_row + tx;
        uint64_t local = xg_tile_local(p, x % p->tile_width, y % p->tile_height);
        return mip->offset + tile_index * p->tile_bytes + local * bpe;
    }
}

typedef struct xg_computer {
    const void* const* vtbl;
    volatile LONG refs;
    xg_plan plan;
} xg_computer;

static ULONG GDKHOST_CALL xg_add_ref(void* self)
{
    xg_computer* c = (xg_computer*)self;
    if (!c) return 0u;
    return (ULONG)InterlockedIncrement(&c->refs);
}

static ULONG GDKHOST_CALL xg_release(void* self)
{
    xg_computer* c = (xg_computer*)self;
    LONG r;
    if (!c) return 0u;
    r = InterlockedDecrement(&c->refs);
    if (r <= 0) free(c);
    return r > 0 ? (ULONG)r : 0u;
}

static gdkhost_hresult GDKHOST_CALL xg_get_resource_layout(void* self, void* out_ptr)
{
    xg_computer* c = (xg_computer*)self;
    xg_layout_out* out = (xg_layout_out*)out_ptr;
    uint32_t pi, i, samples, array_sz, three_d;

    if (!c || !out || !gdkhost__writable_range(out, sizeof *out)) {
        return GDKHOST_E_INVALIDARG;
    }
    memset(out, 0, sizeof *out);
    out->size = c->plan.total_bytes;
    out->alignment = c->plan.alignment;
    out->mips = c->plan.mip_levels;
    out->planes = c->plan.num_planes;
    out->dimension = c->plan.desc.dimension;
    samples = c->plan.desc.sample_count ? c->plan.desc.sample_count : 1u;
    array_sz = c->plan.desc.depth_or_slices ? c->plan.desc.depth_or_slices : 1u;
    three_d = (c->plan.desc.dimension == XG_DIM_TEXTURE3D) ? 1u : 0u;

    for (pi = 0u; pi < c->plan.num_planes; ++pi) {
        const xg_plane_plan* p = &c->plan.planes[pi];
        xg_plane_out* po = &out->plane[pi];
        po->usage = p->usage;
        po->size = p->total_bytes;
        po->slice_size = p->slice_pitch;
        po->offset = p->plane_offset;
        po->alignment = p->alignment;
        po->element_bytes = p->bpe;
        po->standard_mips = p->first_tail;
        po->tail_mips = p->mip_levels - p->first_tail;
        for (i = 0u; i < p->mip_levels; ++i) {
            const xg_mip* m = &p->mips[i];
            xg_mip_out* mo = &po->mips[i];
            uint32_t tw = (uint32_t)(c->plan.desc.width >> i);
            uint32_t th = c->plan.desc.height >> i;
            if (!tw) tw = 1u;
            if (!th) th = 1u;
            mo->size = m->size;
            mo->offset = m->in_tail ? (uint64_t)m->tail_offset : m->offset;
            mo->slice_size = m->slice_size;
            mo->pitch_texels = m->pitch * p->block_w;
            mo->pitch_bytes = m->pitch * p->bpe;
            mo->alignment = m->in_tail ? 256u : (uint32_t)p->alignment;
            mo->padded[0] = m->pitch;
            mo->padded[1] = m->rows;
            mo->padded[2] = three_d ? m->depth : array_sz;
            mo->elements[0] = m->width;
            mo->elements[1] = m->height;
            mo->texels[0] = tw;
            mo->texels[1] = th;
            mo->depth_or_array = three_d ? m->depth : array_sz;
            mo->samples = samples;
            mo->swizzle = m->in_tail ? xg_tail_swizzle(p->swizzle) : p->swizzle;
            mo->slice_depth = 1u;
            mo->in_tail = m->in_tail;
            mo->tail_position = 0u;
        }
    }
    return GDKHOST_S_OK;
}

static uint64_t GDKHOST_CALL xg_element_offset_bytes(
    void* self, uint32_t plane, uint32_t mip_level,
    uint64_t x, uint32_t y, uint32_t z, uint32_t sample, uint32_t* bit_out)
{
    xg_computer* c = (xg_computer*)self;
    const xg_plane_plan* p;
    const xg_mip* mip;
    (void)sample;
    if (bit_out && gdkhost__writable_range(bit_out, sizeof(uint32_t))) *bit_out = 0u;
    if (!c || plane >= c->plan.num_planes) return 0u;
    p = &c->plan.planes[plane];
    if (mip_level >= p->mip_levels || z >= p->slices) return 0u;
    mip = &p->mips[mip_level];
    if (x >= mip->width || y >= mip->height) return 0u;
    return p->plane_offset + (uint64_t)z * p->slice_pitch +
           xg_element_offset(p, mip, (uint32_t)x, y);
}

static gdkhost_hresult GDKHOST_CALL xg_copy_into_subresource(
    void* self, void* tiled, uint32_t plane, uint32_t subresource,
    const void* linear, uint32_t row_pitch, uint32_t depth_pitch)
{
    xg_computer* c = (xg_computer*)self;
    const xg_plane_plan* p;
    const xg_mip* mip;
    uint32_t mip_level, slice, y, x;
    uint8_t* dst_base;
    const uint8_t* src_base = (const uint8_t*)linear;
    (void)depth_pitch;

    if (!c || !tiled || !linear || plane >= c->plan.num_planes) return GDKHOST_E_INVALIDARG;
    p = &c->plan.planes[plane];
    mip_level = subresource % p->mip_levels;
    slice = subresource / p->mip_levels;
    if (slice >= p->slices) return GDKHOST_E_INVALIDARG;
    mip = &p->mips[mip_level];
    dst_base = (uint8_t*)tiled + p->plane_offset + (uint64_t)slice * p->slice_pitch;

    if (!p->tiling) {
        size_t row_bytes = (size_t)mip->width * p->bpe;
        size_t dst_pitch = (size_t)mip->pitch * p->bpe;
        for (y = 0u; y < mip->height; ++y) {
            memcpy(dst_base + mip->offset + (size_t)y * dst_pitch,
                   src_base + (size_t)y * row_pitch, row_bytes);
        }
    } else {
        size_t bpe = p->bpe;
        for (y = 0u; y < mip->height; ++y) {
            for (x = 0u; x < mip->width; ++x) {
                uint64_t off = xg_element_offset(p, mip, x, y);
                memcpy(dst_base + off,
                       src_base + (size_t)y * row_pitch + (size_t)x * bpe, bpe);
            }
        }
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL xg_copy_from_subresource(
    void* self, void* linear, uint32_t plane, uint32_t subresource,
    uint32_t sample, const void* tiled, uint32_t row_pitch, uint32_t depth_pitch)
{
    xg_computer* c = (xg_computer*)self;
    const xg_plane_plan* p;
    const xg_mip* mip;
    uint32_t mip_level, slice, y, x;
    const uint8_t* src_base;
    uint8_t* dst_base = (uint8_t*)linear;
    (void)sample; (void)depth_pitch;

    if (!c || !tiled || !linear || plane >= c->plan.num_planes) return GDKHOST_E_INVALIDARG;
    p = &c->plan.planes[plane];
    mip_level = subresource % p->mip_levels;
    slice = subresource / p->mip_levels;
    if (slice >= p->slices) return GDKHOST_E_INVALIDARG;
    mip = &p->mips[mip_level];
    src_base = (const uint8_t*)tiled + p->plane_offset + (uint64_t)slice * p->slice_pitch;

    if (!p->tiling) {
        size_t row_bytes = (size_t)mip->width * p->bpe;
        size_t src_pitch = (size_t)mip->pitch * p->bpe;
        for (y = 0u; y < mip->height; ++y) {
            memcpy(dst_base + (size_t)y * row_pitch,
                   src_base + mip->offset + (size_t)y * src_pitch, row_bytes);
        }
    } else {
        size_t bpe = p->bpe;
        for (y = 0u; y < mip->height; ++y) {
            for (x = 0u; x < mip->width; ++x) {
                uint64_t off = xg_element_offset(p, mip, x, y);
                memcpy(dst_base + (size_t)y * row_pitch + (size_t)x * bpe,
                       src_base + off, bpe);
            }
        }
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL xg_get_resource_tiling(
    void* self, uint32_t* tiles_out, xg_packed_mips* packed_out,
    uint32_t* shape_out, uint32_t* count_io, uint32_t first,
    xg_subresource_tiling* out)
{
    xg_computer* c = (xg_computer*)self;
    const xg_plane_plan* p;
    const uint64_t TILE = 65536ull;
    uint32_t standard, tail;
    uint64_t tail_tiles;

    if (!c) return GDKHOST_E_INVALIDARG;
    p = &c->plan.planes[0];
    if (p->alignment != TILE) return (gdkhost_hresult)0x80004005u; /* E_FAIL */
    standard = p->first_tail;
    tail = (standard < p->mip_levels) ? 1u : 0u;
    if (standard == 0u) tail_tiles = p->slice_pitch / TILE;
    else if (standard < p->mip_levels) tail_tiles = p->mips[standard - 1u].offset / TILE;
    else tail_tiles = 0u;

    if (tiles_out) *tiles_out = (uint32_t)(p->total_bytes / TILE);
    if (packed_out) {
        packed_out->standard = (uint8_t)standard;
        packed_out->packed = (uint8_t)(p->mip_levels - standard);
        packed_out->pad = 0u;
        packed_out->tiles = (uint32_t)tail_tiles;
        packed_out->start = 0u;
    }
    if (shape_out) {
        shape_out[0] = p->tile_width * p->block_w;
        shape_out[1] = p->tile_height * p->block_h;
        shape_out[2] = 1u;
    }
    if (count_io) {
        uint32_t slices = (tail && p->slices > 2u) ? 2u : p->slices;
        uint32_t total = standard * slices;
        uint32_t avail = (total > first) ? (total - first) : 0u;
        uint32_t wanted = (*count_io < avail) ? *count_io : avail;
        uint32_t i;
        if (out) {
            for (i = 0u; i < wanted; ++i) {
                uint32_t slice = (first + i) / standard;
                uint32_t mip_i = (first + i) % standard;
                const xg_mip* m = &p->mips[mip_i];
                if (tail && slice > 0u) {
                    memset(&out[i], 0, sizeof out[i]);
                } else {
                    out[i].width = m->pitch / p->tile_width;
                    out[i].height = (uint16_t)(m->rows / p->tile_height);
                    out[i].depth = 1u;
                    out[i].start = (uint32_t)(((uint64_t)slice * p->slice_pitch + m->offset) / TILE);
                }
            }
        }
        *count_io = wanted;
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL xg_slot_unimpl(void* self)
{
    (void)self;
    return GDKHOST_E_NOTIMPL;
}

static const void* const g_xg_vtbl[16] = {
    (const void*)xg_add_ref,               /* +0x00 AddRef */
    (const void*)xg_release,               /* +0x08 Release */
    (const void*)xg_get_resource_layout,   /* +0x10 GetResourceLayout */
    (const void*)xg_slot_unimpl,           /* +0x18 */
    (const void*)xg_slot_unimpl,           /* +0x20 */
    (const void*)xg_slot_unimpl,           /* +0x28 */
    (const void*)xg_element_offset_bytes,  /* +0x30 GetTexelElementOffsetBytes */
    (const void*)xg_slot_unimpl,           /* +0x38 */
    (const void*)xg_copy_into_subresource, /* +0x40 CopyIntoSubresource */
    (const void*)xg_copy_from_subresource, /* +0x48 CopyFromSubresource */
    (const void*)xg_get_resource_tiling,   /* +0x50 GetResourceTiling */
    (const void*)xg_slot_unimpl,           /* +0x58 */
    (const void*)xg_slot_unimpl,           /* +0x60 */
    (const void*)xg_slot_unimpl,           /* +0x68 */
    (const void*)xg_slot_unimpl,           /* +0x70 */
    (const void*)xg_slot_unimpl            /* +0x78 */
};

HRESULT gdkhost_xg_create_texture_computer(void* desc_ptr, void* out_ptr, void* c, void* d)
{
    xg_computer* comp;
    gdkhost_hresult hr;
    (void)c; (void)d;
    if (!desc_ptr || !out_ptr ||
        !gdkhost__readable_range(desc_ptr, sizeof(xg_texture_desc)) ||
        !gdkhost__writable_range(out_ptr, sizeof(void*))) {
        return E_INVALIDARG;
    }
    comp = (xg_computer*)calloc(1, sizeof *comp);
    if (!comp) return E_OUTOFMEMORY;
    comp->vtbl = g_xg_vtbl;
    comp->refs = 1;
    hr = xg_plan_build((const xg_texture_desc*)desc_ptr, &comp->plan);
    if (hr < 0) {
        free(comp);
        *(void**)out_ptr = NULL;
        return (HRESULT)hr;
    }
    *(void**)out_ptr = comp;
    return S_OK;
}

uint32_t gdkhost_xg_suggest_swizzle_mode(void* desc_ptr, void* flags_ptr, void* out_ptr, void* d)
{
    (void)flags_ptr; (void)d;
    if (!desc_ptr || !out_ptr ||
        !gdkhost__readable_range(desc_ptr, sizeof(xg_texture_desc)) ||
        !gdkhost__writable_range(out_ptr, sizeof(uint32_t))) {
        return (uint32_t)E_INVALIDARG;
    }
    *(uint32_t*)out_ptr = XG_SWIZZLED | xg_suggested_swizzle((const xg_texture_desc*)desc_ptr);
    return 0u; /* S_OK */
}
