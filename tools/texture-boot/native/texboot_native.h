/* texboot_native.h -- GFX10 (RDNA2) 2-D swizzle model for the devicex-proxy
 * placed-at-VA texture detile callback.
 *
 * This is the native half of tools/texture-boot: it implements the same
 * addressing as tools/detile/gfx10.py (a clean-room port of AMD AddrLib's
 * MIT-licensed GFX10 rules) so that an in-process D3D12 proxy can un-swizzle a
 * console surface without a Python interpreter.  The pattern table in
 * texboot_native_patterns.h is generated from tools/detile/gfx10_patterns.json,
 * which is generated from AMD's gfx10SwizzlePattern.h.
 *
 * Supported: 2-D, single-sample, thin surfaces; SW_4KB_S / SW_4KB_D /
 * SW_64KB_S / SW_64KB_D; the AddrLib thin mip tail; contiguous array slices.
 * Refused with a name: 256 B modes (micro-tiling not modelled), the 4 KB Z
 * (depth) mode, 64 KB R, the MISCDEF codes and every XOR (_X) mode (those need
 * the console pipe/bank XOR configuration, which is not in our evidence).
 *
 * Provenance: tools/texture-boot / tools/detile / AMD AddrLib (MIT), NOT target title
 * evidence.  See ../../NOTICE.md and ../NOTICE.md.
 */
#ifndef TEXBOOT_NATIVE_H
#define TEXBOOT_NATIVE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* One swizzle mode resolved from an Xbox D3D12_TEXTURE_LAYOUT code. */
typedef struct tb_mode {
    uint32_t layout;          /* the Xbox layout code, e.g. 0x105 */
    uint32_t mode_index;      /* AddrSwizzleMode index (layout & 0xFF) */
    uint32_t tile_bytes;      /* 4096 or 65536 when supported, else 0 */
    uint32_t supported;       /* 1 = this model implements the mode */
    char     name[32];        /* AddrSwizzleMode name, e.g. "SW_4KB_S" */
    char     model[32];       /* model name used here, e.g. "SW_4K_S" */
    char     reason[96];      /* why it is refused, "" when supported */
} tb_mode;

/* One DXGI format's element shape. */
typedef struct tb_format {
    uint32_t dxgi_format;
    uint32_t bytes_per_element; /* a block's byte size for BC formats */
    uint32_t block_width;       /* 1 for uncompressed */
    uint32_t block_height;
    char     name[32];
} tb_format;

/* One PC upload subresource, i.e. a D3D12_PLACED_SUBRESOURCE_FOOTPRINT plus
 * its row count.  Mirrors devicex_texboot_subresource. */
typedef struct tb_upload_subresource {
    uint64_t offset;          /* byte offset in the linear upload buffer */
    uint32_t row_pitch;       /* bytes between rows */
    uint32_t rows;            /* block/texel rows */
    uint64_t row_size;        /* bytes used in each row */
} tb_upload_subresource;

/* Resolve an Xbox layout code (0x100..0x1FF) to a named mode.  Returns 1 when
 * the layout is a known Xbox code (supported or not), 0 when it is not. */
int tb_mode_from_layout(uint32_t layout, tb_mode* out);

/* Resolve a DXGI format.  Returns 1 when this model knows the element shape. */
int tb_format_from_dxgi(uint32_t dxgi_format, tb_format* out);

/* Exact tiled surface size for a 2-D thin surface (bytes, all slices).  Returns
 * 0 when the request is outside the model (caller refuses). */
uint64_t tb_tiled_size(uint32_t width, uint32_t height, uint32_t mip_levels,
                       uint32_t array_size, const tb_mode* mode,
                       const tb_format* format);

/* Un-swizzle `tiled` into the PC upload layout described by `subs`.
 * Returns 0 on success, 1 on a bounds/model failure (message in `why`). */
int tb_detile(uint32_t width, uint32_t height, uint32_t mip_levels,
              uint32_t array_size, const tb_mode* mode, const tb_format* format,
              const void* tiled, uint64_t tiled_size,
              const tb_upload_subresource* subs, uint32_t sub_count,
              void* linear, uint64_t linear_size, char* why, uint32_t why_size);

/* Inverse of tb_detile: swizzle a linear image into a tiled surface.  Used by
 * the acceptance witness and by any host that needs to build a fixture. */
int tb_tile(uint32_t width, uint32_t height, uint32_t mip_levels,
            uint32_t array_size, const tb_mode* mode, const tb_format* format,
            const void* linear, uint64_t linear_size,
            const tb_upload_subresource* subs, uint32_t sub_count,
            void* tiled, uint64_t tiled_size, char* why, uint32_t why_size);

/* 3D thick tiles (64 KB SW_64KB_S / SW_64KB_D).  `subs` is the mip-major
 * D3D12 GetCopyableFootprints table: sub_count == mip_levels, and each row's
 * `rows` is the mip height (depth slices are contiguous within a subresource).
 * Returns the exact tiled size, 0 when outside the model. */
uint64_t tb_tiled_size3d(uint32_t width, uint32_t height, uint32_t depth,
                         uint32_t mip_levels, const tb_mode* mode,
                         const tb_format* format);
int tb_detile3d(uint32_t width, uint32_t height, uint32_t depth,
                uint32_t mip_levels, const tb_mode* mode, const tb_format* format,
                const void* tiled, uint64_t tiled_size,
                const tb_upload_subresource* subs, uint32_t sub_count,
                void* linear, uint64_t linear_size, char* why, uint32_t why_size);
int tb_tile3d(uint32_t width, uint32_t height, uint32_t depth, uint32_t mip_levels,
              const tb_mode* mode, const tb_format* format, const void* linear,
              uint64_t linear_size, const tb_upload_subresource* subs,
              uint32_t sub_count, void* tiled, uint64_t tiled_size, char* why,
              uint32_t why_size);

#ifdef __cplusplus
}
#endif

#endif /* TEXBOOT_NATIVE_H */
