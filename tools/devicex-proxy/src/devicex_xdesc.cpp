/*
 * devicex_xdesc.cpp -- console (Xbox Series) descriptor heaps for devicex-proxy.
 *
 * Adapted from <testbed>/psychonauts2/graphics-prep/xdesc/xdesc.cpp, which is
 * derived from xvalkyrie src/runtime/modules/d3d12x/device.cpp.  xvalkyrie is
 * licensed under the GNU General Public License v3.0 (see LICENSES/GPL-3.0.txt
 * in this tree); this file is therefore distributed under GPL-3.0 as well.
 *
 * MODIFIED for devicex-proxy:
 *   - devicex_ symbol prefix and an extern "C" API (devicex_xdesc.h);
 *   - SRW-free std::mutex kept, but the registry is process-wide (single device)
 *     exactly as the source module;
 *   - devicex_xdesc_register_buffer takes an explicit PC GPU base so a placed
 *     allocation at xmem_offset decodes to backing VA + offset;
 *   - non-buffer T# and sampler S# slots are decoded from the PUBLIC GFX10
 *     SQ_IMG_RSRC_WORD0..7 / SQ_IMG_SAMP_WORD0..3 layout (devicex_xdesc_decode_*).
 *     A descriptor the decoder refuses is traced (raw words recorded) and a null
 *     view is written.  devicex_xdesc_set_decode_image/_sampler(0) restores the
 *     old trace-only behaviour; the assume_image/assume_sampler names remain as
 *     aliases;
 *   - devicex_xdesc_bind_table deserializes a PC root signature to find the
 *     descriptor ranges of a table, so the proxy need not assume them.
 *
 * Provenance: xvalkyrie / psychonauts2 graphics-prep.  This is NOT target title
 * evidence; the target title proxy keeps its own evidence separate.
 *
 * Build: g++ -std=c++17 -O2 -c devicex_xdesc.cpp
 */
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <d3d12.h>
#include <memoryapi.h>

#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <map>
#include <mutex>
#include <memory>
#include <unordered_map>
#include <vector>

#include "devicex/devicex_xdesc.h"

namespace {

// Slot kinds, as the root signature's range says what the title expects there.
enum : std::uint8_t { KIND_NONE = 0, KIND_CBV = 1, KIND_SRV = 2, KIND_UAV = 3, KIND_SAMPLER = 4 };
// Slot states. NATIVE: the module made the view (or the title's copy went native); the
// shadow bytes are zero and only raw writes after that matter. RAW: the view was decoded
// from the title's bytes.
enum : std::uint8_t { STATE_EMPTY = 0, STATE_NATIVE = 1, STATE_RAW = 2 };

struct Slot {
    std::uint8_t kind = KIND_NONE;
    std::uint8_t state = STATE_EMPTY;
    bool last_valid = false;          // `last` holds the bytes the native view was made from
    std::uint8_t last[32] = {};       // console stride is at most 32 for these heap types
};

struct Registry {
    UINT64 va;
    UINT64 size;
    ID3D12Resource *resource;
    D3D12_GPU_VIRTUAL_ADDRESS gpu;
    D3D12_RESOURCE_DESC desc;
    bool texture;
};

std::mutex g_mutex;
ID3D12Device *g_device = nullptr;
std::vector<devicex_xdesc_heap *> g_heaps;
std::unordered_map<UINT64, Registry> g_tex_regs;
std::map<UINT64, Registry> g_buf_regs;
devicex_xdesc_stats g_stats{};
unsigned g_logged = 0; // one line per reason
/* The public GFX10 T#/S# layout is decoded by default.  Setting either to 0
 * turns the decoder off (trace-only), which is what the pre-decode module did. */
int g_decode_image = 1;
int g_decode_sampler = 1;
int g_log_stderr = 0;  /* devicex-proxy change: silent unless the proxy asks */

constexpr UINT64 k_below_4g = 0x1'0000'0000ull;
constexpr std::size_t k_trace_ring = 256;

devicex_xdesc_trace g_trace[k_trace_ring];
unsigned g_trace_head = 0;
unsigned g_trace_count = 0;

} // namespace

struct devicex_xdesc_heap {
    D3D12_DESCRIPTOR_HEAP_TYPE type;
    UINT count;
    UINT console_stride;
    UINT native_inc;
    bool shader_visible;
    bool from_guest_hook;
    std::uintptr_t base;                    // shadow memory, below 4 GiB
    std::uintptr_t bytes;                   // reserved size, rounded to 64 KiB
    ID3D12DescriptorHeap *native;
    D3D12_CPU_DESCRIPTOR_HANDLE native_cpu;
    D3D12_GPU_DESCRIPTOR_HANDLE native_gpu;
    /* CPU-only mirror of `native`, created for shader-visible heaps so native
     * descriptors can be written and read back by CopyDescriptorsSimple
     * (id=654 fix).  publish_native() pushes a mirrored slot into `native`. */
    ID3D12DescriptorHeap *cpu_mirror;
    D3D12_CPU_DESCRIPTOR_HANDLE mirror_cpu;
    ~devicex_xdesc_heap() { if (cpu_mirror) cpu_mirror->Release(); }
    std::vector<Slot> slots;
};

namespace {

void log_once(unsigned bit, const char *what) {
    if (!(g_logged & bit)) {
        g_logged |= bit;
        if (g_log_stderr) {
            std::fprintf(stderr, "[xdesc] %s\n", what);
            std::fflush(stderr);
        }
    }
}

UINT stride_of(D3D12_DESCRIPTOR_HEAP_TYPE type) {
    return type == D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV ? 32u : 16u;
}

std::uint8_t kind_of(D3D12_DESCRIPTOR_RANGE_TYPE type) {
    switch (type) {
    case D3D12_DESCRIPTOR_RANGE_TYPE_SRV: return KIND_SRV;
    case D3D12_DESCRIPTOR_RANGE_TYPE_UAV: return KIND_UAV;
    case D3D12_DESCRIPTOR_RANGE_TYPE_CBV: return KIND_CBV;
    case D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER: return KIND_SAMPLER;
    }
    return KIND_NONE;
}

// The heap whose shadow holds `address` at a slot boundary, and that slot's index.
devicex_xdesc_heap *heap_at(UINT64 address, UINT *index) {
    for (devicex_xdesc_heap *heap : g_heaps) {
        const UINT64 at = heap->base;
        const UINT64 end = at + std::uint64_t{heap->count} * heap->console_stride;
        if (address < at || address >= end)
            continue;
        const UINT64 offset = address - at;
        if (offset % heap->console_stride != 0)
            return nullptr;
        if (index)
            *index = static_cast<UINT>(offset / heap->console_stride);
        return heap;
    }
    return nullptr;
}

D3D12_CPU_DESCRIPTOR_HANDLE native_slot(const devicex_xdesc_heap *heap, UINT index) {
    return {heap->native_cpu.ptr + std::size_t{index} * heap->native_inc};
}

/* CPU-readable write/copy target: the mirror slot when present, else native. */
D3D12_CPU_DESCRIPTOR_HANDLE copy_slot(const devicex_xdesc_heap *heap, UINT index) {
    return heap->cpu_mirror
        ? D3D12_CPU_DESCRIPTOR_HANDLE{heap->mirror_cpu.ptr + std::size_t{index} * heap->native_inc}
        : native_slot(heap, index);
}

/* Copy the mirrored descriptor into the real heap slot. */
void publish_native(devicex_xdesc_heap *heap, UINT index) {
    if (heap->cpu_mirror)
        g_device->CopyDescriptorsSimple(1, native_slot(heap, index),
                                        copy_slot(heap, index), heap->type);
}

Registry *find_buffer(UINT64 address) {
    auto it = g_buf_regs.upper_bound(address);
    if (it != g_buf_regs.begin()) {
        --it;
        if (address >= it->second.va && address < it->second.va + it->second.size)
            return &it->second;
    }
    return nullptr;
}

Registry *find_texture(UINT64 address) {
    auto it = g_tex_regs.find(address);
    return (it != g_tex_regs.end()) ? &it->second : nullptr;
}

void trace_slot(devicex_xdesc_heap *heap, UINT index, std::uint32_t kind,
                const std::uint32_t *w, UINT words) {
    devicex_xdesc_trace &t = g_trace[g_trace_head];
    std::memset(&t, 0, sizeof(t));
    t.kind = kind;
    t.heap_type = static_cast<std::uint32_t>(heap->type);
    t.index = index;
    t.word_count = words > 8u ? 8u : words;
    for (UINT i = 0; i < t.word_count; ++i)
        t.words[i] = w[i];
    t.console_address = heap->base + std::uint64_t{index} * heap->console_stride;
    g_trace_head = (g_trace_head + 1) % k_trace_ring;
    if (g_trace_count < k_trace_ring)
        ++g_trace_count;
    if (kind == 1)
        ++g_stats.traced_image;
    else
        ++g_stats.traced_sampler;
    log_once(1u << 4, "T#/S# descriptor words traced (decoder off or refused); "
                      "layout not assumed");
}

// Writes the native view for a slot from its raw bytes, or a null view of its kind.
void make_null(devicex_xdesc_heap *heap, UINT index, std::uint8_t kind) {
    const auto dst = native_slot(heap, index);
    ID3D12Device *device = g_device;
    if (kind == KIND_CBV) {
        device->CreateConstantBufferView(nullptr, dst);
    } else if (kind == KIND_SRV) {
        D3D12_SHADER_RESOURCE_VIEW_DESC view{};
        view.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
        view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        view.Texture2D.MipLevels = 1;
        device->CreateShaderResourceView(nullptr, &view, dst);
    } else if (kind == KIND_UAV) {
        D3D12_UNORDERED_ACCESS_VIEW_DESC view{};
        view.Format = DXGI_FORMAT_R32_UINT;
        view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
        device->CreateUnorderedAccessView(nullptr, nullptr, &view, dst);
    } else if (kind == KIND_SAMPLER) {
        D3D12_SAMPLER_DESC desc{};
        desc.Filter = D3D12_FILTER_MIN_MAG_MIP_POINT;
        desc.AddressU = desc.AddressV = desc.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        desc.MaxAnisotropy = 1;
        desc.MaxLOD = D3D12_FLOAT32_MAX;
        device->CreateSampler(&desc, dst);
    } else {
        return;
    }
    ++g_stats.native_writes;
    ++g_stats.nulls;
}

// ---- public GFX10 descriptor decode (SQ_IMG_RSRC_WORD0..7 / SAMP_WORD0..3) --

// SQ_RSRC_IMG_* (public GFX10 image resource TYPE, WORD3[31:28]).
enum : std::uint32_t {
    IMG_TYPE_1D = 8,
    IMG_TYPE_2D = 9,
    IMG_TYPE_3D = 10,
    IMG_TYPE_CUBE = 11,
    IMG_TYPE_1D_ARRAY = 12,
    IMG_TYPE_2D_ARRAY = 13,
    IMG_TYPE_2D_MSAA = 14,
    IMG_TYPE_2D_ARRAY_MSAA = 15,
};

const char *image_type_name(std::uint32_t type) {
    switch (type) {
    case IMG_TYPE_1D: return "1D";
    case IMG_TYPE_2D: return "2D";
    case IMG_TYPE_3D: return "3D";
    case IMG_TYPE_CUBE: return "CUBE";
    case IMG_TYPE_1D_ARRAY: return "1D_ARRAY";
    case IMG_TYPE_2D_ARRAY: return "2D_ARRAY";
    case IMG_TYPE_2D_MSAA: return "2D_MSAA";
    case IMG_TYPE_2D_ARRAY_MSAA: return "2D_ARRAY_MSAA";
    default: return "BUFFER_OR_UNKNOWN";
    }
}

// SW_MODE is the AddrLib AddrSwizzleMode index (Mesa stores surf->tile_swizzle
// in the field).  Names are the public AddrLib ones; an unnamed index keeps its
// number so nothing is invented.
const char *swizzle_mode_name(std::uint32_t mode) {
    switch (mode) {
    case 0: return "SW_LINEAR";
    case 1: return "SW_256B_S";
    case 2: return "SW_256B_D";
    case 3: return "SW_256B_R";
    case 4: return "SW_4KB_Z";
    case 5: return "SW_4KB_S";
    case 6: return "SW_4KB_D";
    case 7: return "SW_4KB_R";
    case 8: return "SW_64KB_Z";
    case 9: return "SW_64KB_S";
    case 10: return "SW_64KB_D";
    case 11: return "SW_64KB_R";
    case 13: return "SW_MISCDEF13";
    case 20: return "SW_4KB_Z_X";
    case 21: return "SW_4KB_S_X";
    case 22: return "SW_4KB_D_X";
    case 23: return "SW_4KB_R_X";
    case 24: return "SW_64KB_Z_X";
    case 25: return "SW_64KB_S_X";
    case 26: return "SW_64KB_D_X";
    case 27: return "SW_64KB_R_X";
    default: return nullptr;
    }
}

const char *swizzle_mode_label(std::uint32_t mode) {
    const char *name = swizzle_mode_name(mode);
    if (name) return name;
    static thread_local char buffer[24];
    std::snprintf(buffer, sizeof(buffer), "SW_MODE_%u", mode);
    return buffer;
}

// IMG_FORMAT (public GFX10 unified resource format code, WORD1[28:20]) ->
// DXGI_FORMAT.  Only formats with a real PC equivalent are mapped; everything
// else keeps -1 and the descriptor is refused by number.  The numbering is the
// public enum in gfx10-rsrc.json (MIT), which gfx10_formats.py mirrors.
DXGI_FORMAT dxgi_from_gfx10_format(std::uint32_t code) {
    switch (code) {
    case 1: return DXGI_FORMAT_R8_UNORM;
    case 2: return DXGI_FORMAT_R8_SNORM;
    case 5: return DXGI_FORMAT_R8_UINT;
    case 6: return DXGI_FORMAT_R8_SINT;
    case 7: return DXGI_FORMAT_R16_UNORM;
    case 8: return DXGI_FORMAT_R16_SNORM;
    case 11: return DXGI_FORMAT_R16_UINT;
    case 12: return DXGI_FORMAT_R16_SINT;
    case 13: return DXGI_FORMAT_R16_FLOAT;
    case 14: return DXGI_FORMAT_R8G8_UNORM;
    case 15: return DXGI_FORMAT_R8G8_SNORM;
    case 18: return DXGI_FORMAT_R8G8_UINT;
    case 19: return DXGI_FORMAT_R8G8_SINT;
    case 20: return DXGI_FORMAT_R32_UINT;
    case 21: return DXGI_FORMAT_R32_SINT;
    case 22: return DXGI_FORMAT_R32_FLOAT;
    case 23: return DXGI_FORMAT_R16G16_UNORM;
    case 24: return DXGI_FORMAT_R16G16_SNORM;
    case 27: return DXGI_FORMAT_R16G16_UINT;
    case 28: return DXGI_FORMAT_R16G16_SINT;
    case 29: return DXGI_FORMAT_R16G16_FLOAT;
    case 43: return DXGI_FORMAT_R11G11B10_FLOAT;      /* 11_11_10_FLOAT */
    case 44: return DXGI_FORMAT_R10G10B10A2_UNORM;    /* 10_10_10_2_UNORM */
    case 48: return DXGI_FORMAT_R10G10B10A2_UINT;
    case 56: return DXGI_FORMAT_R8G8B8A8_UNORM;
    case 57: return DXGI_FORMAT_R8G8B8A8_SNORM;
    case 60: return DXGI_FORMAT_R8G8B8A8_UINT;
    case 61: return DXGI_FORMAT_R8G8B8A8_SINT;
    case 62: return DXGI_FORMAT_R32G32_UINT;
    case 63: return DXGI_FORMAT_R32G32_SINT;
    case 64: return DXGI_FORMAT_R32G32_FLOAT;
    case 65: return DXGI_FORMAT_R16G16B16A16_UNORM;
    case 66: return DXGI_FORMAT_R16G16B16A16_SNORM;
    case 69: return DXGI_FORMAT_R16G16B16A16_UINT;
    case 70: return DXGI_FORMAT_R16G16B16A16_SINT;
    case 71: return DXGI_FORMAT_R16G16B16A16_FLOAT;
    case 72: return DXGI_FORMAT_R32G32B32_UINT;
    case 73: return DXGI_FORMAT_R32G32B32_SINT;
    case 74: return DXGI_FORMAT_R32G32B32_FLOAT;
    case 75: return DXGI_FORMAT_R32G32B32A32_UINT;
    case 76: return DXGI_FORMAT_R32G32B32A32_SINT;
    case 77: return DXGI_FORMAT_R32G32B32A32_FLOAT;
    case 130: return DXGI_FORMAT_R8G8B8A8_UNORM_SRGB; /* 8_8_8_8_SRGB */
    case 133: return DXGI_FORMAT_B5G6R5_UNORM;        /* 5_6_5_UNORM */
    case 134: return DXGI_FORMAT_B5G5R5A1_UNORM;      /* 1_5_5_5_UNORM */
    case 135: return DXGI_FORMAT_B5G5R5A1_UNORM;      /* 5_5_5_1_UNORM */
    case 136: return DXGI_FORMAT_B4G4R4A4_UNORM;      /* 4_4_4_4_UNORM */
    case 140: return DXGI_FORMAT_R32_FLOAT;           /* 32_FLOAT_CLAMP */
    case 169: return DXGI_FORMAT_BC1_UNORM;
    case 170: return DXGI_FORMAT_BC1_UNORM_SRGB;
    case 171: return DXGI_FORMAT_BC2_UNORM;
    case 172: return DXGI_FORMAT_BC2_UNORM_SRGB;
    case 173: return DXGI_FORMAT_BC3_UNORM;
    case 174: return DXGI_FORMAT_BC3_UNORM_SRGB;
    case 175: return DXGI_FORMAT_BC4_UNORM;
    case 176: return DXGI_FORMAT_BC4_SNORM;
    case 177: return DXGI_FORMAT_BC5_UNORM;
    case 178: return DXGI_FORMAT_BC5_SNORM;
    case 179: return DXGI_FORMAT_BC6H_UF16;
    case 180: return DXGI_FORMAT_BC6H_SF16;
    case 181: return DXGI_FORMAT_BC7_UNORM;
    case 182: return DXGI_FORMAT_BC7_UNORM_SRGB;
    default: return DXGI_FORMAT_UNKNOWN;
    }
}

bool is_typeless_format(DXGI_FORMAT format) {
    switch (format) {
    case DXGI_FORMAT_R32G32B32A32_TYPELESS:
    case DXGI_FORMAT_R32G32B32_TYPELESS:
    case DXGI_FORMAT_R16G16B16A16_TYPELESS:
    case DXGI_FORMAT_R32G32_TYPELESS:
    case DXGI_FORMAT_R32G8X24_TYPELESS:
    case DXGI_FORMAT_R10G10B10A2_TYPELESS:
    case DXGI_FORMAT_R8G8B8A8_TYPELESS:
    case DXGI_FORMAT_R16G16_TYPELESS:
    case DXGI_FORMAT_R32_TYPELESS:
    case DXGI_FORMAT_R24G8_TYPELESS:
    case DXGI_FORMAT_R8G8_TYPELESS:
    case DXGI_FORMAT_R16_TYPELESS:
    case DXGI_FORMAT_R8_TYPELESS:
    case DXGI_FORMAT_BC1_TYPELESS:
    case DXGI_FORMAT_BC2_TYPELESS:
    case DXGI_FORMAT_BC3_TYPELESS:
    case DXGI_FORMAT_BC4_TYPELESS:
    case DXGI_FORMAT_BC5_TYPELESS:
    case DXGI_FORMAT_BC6H_TYPELESS:
    case DXGI_FORMAT_BC7_TYPELESS:
    case DXGI_FORMAT_B8G8R8A8_TYPELESS:
    case DXGI_FORMAT_B8G8R8X8_TYPELESS:
        return true;
    default:
        return false;
    }
}

bool is_bc_format(DXGI_FORMAT format) {
    return format >= DXGI_FORMAT_BC1_TYPELESS && format <= DXGI_FORMAT_BC7_UNORM_SRGB;
}

// DST_SEL -> D3D12 component mapping.  SQ_SEL_X/Y/Z/W = 0..3 and SQ_SEL_0/1 =
// 4/5, which is exactly the D3D12_SHADER_COMPONENT_MAPPING numbering.
std::uint32_t encode_component_mapping(const std::uint32_t sel[4]) {
    const std::uint32_t always = 1u << 12; // D3D12 ... ALWAYS_SET_BIT ...
    return always | (sel[0] & 7u) | ((sel[1] & 7u) << 3) |
           ((sel[2] & 7u) << 6) | ((sel[3] & 7u) << 9);
}

} // namespace

int devicex_xdesc_decode_tdesc(const std::uint32_t *words, devicex_xdesc_tdesc *out) {
    if (!out) return 0;
    std::memset(out, 0, sizeof(*out));
    out->dxgi_format = -1;
    {
        const std::uint32_t identity[4] = {0, 1, 2, 3};
        out->component_mapping = encode_component_mapping(identity);
    }
    if (!words) {
        std::snprintf(out->why, sizeof(out->why), "no descriptor words");
        return 0;
    }
    const std::uint32_t w0 = words[0], w1 = words[1], w2 = words[2], w3 = words[3];
    const std::uint32_t w4 = words[4];
    const std::uint32_t width_m1 = ((w1 >> 30) & 3u) | ((w2 & 0xFFFu) << 2);
    const std::uint32_t height_m1 = (w2 >> 14) & 0x3FFFu;
    const std::uint32_t last_level = (w3 >> 16) & 0xFu;
    out->base_va = ((std::uint64_t)w0 | ((std::uint64_t)(w1 & 0xFFu) << 32)) &
                   0xFFFF'FFFF'FFFFull;
    out->min_lod = (w1 >> 8) & 0xFFFu;
    out->format = (w1 >> 20) & 0x1FFu;
    out->width = width_m1 + 1;
    out->height = height_m1 + 1;
    out->depth = w4 & 0x1FFFu;
    out->base_array = (w4 >> 16) & 0x1FFFu;
    out->dst_sel[0] = w3 & 7u;
    out->dst_sel[1] = (w3 >> 3) & 7u;
    out->dst_sel[2] = (w3 >> 6) & 7u;
    out->dst_sel[3] = (w3 >> 9) & 7u;
    out->base_level = (w3 >> 12) & 0xFu;
    out->last_level = last_level;
    out->swizzle_mode = (w3 >> 20) & 0x1Fu;
    out->type = (w3 >> 28) & 0xFu;
    out->type_name = image_type_name(out->type);
    out->swizzle_name = swizzle_mode_label(out->swizzle_mode);
    out->dxgi_format = (std::int32_t)dxgi_from_gfx10_format(out->format);
    out->component_mapping = encode_component_mapping(out->dst_sel);

    const bool msaa = out->type == IMG_TYPE_2D_MSAA || out->type == IMG_TYPE_2D_ARRAY_MSAA;
    out->sample_count = msaa ? (1u << last_level) : 1u;
    out->mip_levels = msaa ? 1u
                           : (last_level >= out->base_level
                                  ? last_level - out->base_level + 1u
                                  : 1u);
    switch (out->type) {
    case IMG_TYPE_1D:
    case IMG_TYPE_2D:
    case IMG_TYPE_3D:
    case IMG_TYPE_CUBE:
    case IMG_TYPE_2D_MSAA:
        out->array_size = 1;
        break;
    case IMG_TYPE_1D_ARRAY:
    case IMG_TYPE_2D_ARRAY:
    case IMG_TYPE_2D_ARRAY_MSAA:
        out->array_size = out->depth >= out->base_array
                              ? out->depth - out->base_array + 1u
                              : 1u;
        break;
    default:
        out->array_size = 1;
        break;
    }
    if (out->type == IMG_TYPE_CUBE) out->array_size = 6;

    if (out->type < IMG_TYPE_1D || out->type > IMG_TYPE_2D_ARRAY_MSAA) {
        std::snprintf(out->why, sizeof(out->why),
                      "TYPE %u is not an image type (buffer descriptors use TYPE 0)",
                      out->type);
        return 0;
    }
    if (out->dxgi_format == (std::int32_t)DXGI_FORMAT_UNKNOWN) {
        std::snprintf(out->why, sizeof(out->why),
                      "IMG_FORMAT %u has no DXGI_FORMAT equivalent", out->format);
        return 0;
    }
    for (int c = 0; c < 4; ++c) {
        if (out->dst_sel[c] > 5) {
            std::snprintf(out->why, sizeof(out->why),
                          "DST_SEL_%c %u is reserved (valid 0..5)", "XYZW"[c],
                          out->dst_sel[c]);
            return 0;
        }
    }
    if (out->type == IMG_TYPE_CUBE && out->depth != out->base_array + 5u) {
        std::snprintf(out->why, sizeof(out->why),
                      "CUBE needs DEPTH == BASE_ARRAY+5 (DEPTH %u, BASE_ARRAY %u)",
                      out->depth, out->base_array);
        return 0;
    }
    if (msaa && (out->sample_count < 2 || out->sample_count > 16)) {
        std::snprintf(out->why, sizeof(out->why),
                      "%s LAST_LEVEL %u gives %u samples (expected 2..16)",
                      out->type_name, last_level, out->sample_count);
        return 0;
    }
    if (out->mip_levels > 15) {
        std::snprintf(out->why, sizeof(out->why), "mip count %u exceeds 15",
                      out->mip_levels);
        return 0;
    }
    out->valid = 1;
    return 1;
}

int devicex_xdesc_decode_sdesc(const std::uint32_t *words, devicex_xdesc_sdesc *out) {
    if (!out) return 0;
    std::memset(out, 0, sizeof(*out));
    out->comparison_func = D3D12_COMPARISON_FUNC_NEVER;
    out->max_anisotropy = 1;
    if (!words) {
        std::snprintf(out->why, sizeof(out->why), "no descriptor words");
        return 0;
    }
    // SQ_TEX_CLAMP_* -> D3D12_TEXTURE_ADDRESS_MODE (0 WRAP, 1 MIRROR,
    // 2 CLAMP_LAST_TEXEL, 3 MIRROR_ONCE_LAST_TEXEL, 4 CLAMP_HALF_BORDER,
    // 5 MIRROR_ONCE_HALF_BORDER, 6 CLAMP_BORDER, 7 MIRROR_ONCE_BORDER).
    static constexpr D3D12_TEXTURE_ADDRESS_MODE k_address_modes[8] = {
        D3D12_TEXTURE_ADDRESS_MODE_WRAP,
        D3D12_TEXTURE_ADDRESS_MODE_MIRROR,
        D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
        D3D12_TEXTURE_ADDRESS_MODE_BORDER,
        D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
        D3D12_TEXTURE_ADDRESS_MODE_BORDER,
        D3D12_TEXTURE_ADDRESS_MODE_MIRROR_ONCE,
    };
    const std::uint32_t s0 = words[0], s1 = words[1], s2 = words[2], s3 = words[3];
    out->address_u = (std::uint32_t)k_address_modes[s0 & 7u];
    out->address_v = (std::uint32_t)k_address_modes[(s0 >> 3) & 7u];
    out->address_w = (std::uint32_t)k_address_modes[(s0 >> 6) & 7u];
    out->max_aniso_ratio = (s0 >> 9) & 7u;
    const std::uint32_t compare = (s0 >> 12) & 7u;
    const std::uint32_t filter_mode = (s0 >> 29) & 3u;
    out->mag_filter = (s2 >> 20) & 3u;
    out->min_filter = (s2 >> 22) & 3u;
    out->z_filter = (s2 >> 24) & 3u;
    out->mip_filter = (s2 >> 26) & 3u;
    out->border_color_type = (s3 >> 30) & 3u;
    const bool anisotropic = out->mag_filter >= 2 || out->min_filter >= 2;
    std::uint32_t filter = anisotropic
                               ? (std::uint32_t)D3D12_FILTER_ANISOTROPIC
                               : (((out->min_filter & 1u) << 4) |
                                  ((out->mag_filter & 1u) << 2) |
                                  (out->mip_filter & 1u));
    // D3D12 filter reduction type occupies bits 7-8: comparison (0x80),
    // minimum (0x100), maximum (0x180).
    if (compare != 0) {
        filter |= 0x80u;
        out->comparison_func = compare + 1u; // GFX 1..7 -> D3D12 2..8
    } else if (filter_mode == 1) {
        filter |= 0x100u; // MINIMUM
    } else if (filter_mode == 2) {
        filter |= 0x180u; // MAXIMUM
    }
    out->filter = filter;
    out->max_anisotropy =
        anisotropic ? std::min<std::uint32_t>(1u << out->max_aniso_ratio, 16u) : 1u;
    out->min_lod = static_cast<float>(s1 & 0xFFFu) / 256.0f;
    out->max_lod = static_cast<float>((s1 >> 12) & 0xFFFu) / 256.0f;
    out->mip_lod_bias =
        static_cast<float>(static_cast<std::int32_t>(s2 << 18) >> 18) / 256.0f;
    switch (out->border_color_type) {
    case 0: // SQ_TEX_BORDER_COLOR_TRANS_BLACK
        out->border_color[0] = out->border_color[1] = out->border_color[2] =
            out->border_color[3] = 0.0f;
        break;
    case 1: // OPAQUE_BLACK
        out->border_color[0] = out->border_color[1] = out->border_color[2] = 0.0f;
        out->border_color[3] = 1.0f;
        break;
    case 2: // OPAQUE_WHITE
        out->border_color[0] = out->border_color[1] = out->border_color[2] =
            out->border_color[3] = 1.0f;
        break;
    default:
        std::snprintf(out->why, sizeof(out->why),
                      "BORDER_COLOR_TYPE REGISTER (3): the colour lives in the "
                      "border-colour table, not in the S#");
        return 0;
    }
    if (s0 & (1u << 15)) {
        std::snprintf(out->why, sizeof(out->why),
                      "FORCE_UNNORMALIZED has no D3D12 sampler equivalent");
        return 0;
    }
    if (out->max_lod < out->min_lod) {
        std::snprintf(out->why, sizeof(out->why),
                      "MAX_LOD %.4f < MIN_LOD %.4f", out->max_lod, out->min_lod);
        return 0;
    }
    out->valid = 1;
    return 1;
}

namespace {

// Buffer V#: 48-bit address (words 0 and low 16 bits of word 1), stride in bits 16-29 of
// word 1, record count in word 2, type 0 in the top nibble of word 3.
void decode_buffer(devicex_xdesc_heap *heap, UINT index, std::uint8_t kind, std::uint64_t address,
                   std::uint32_t stride, std::uint64_t bytes) {
    const auto dst = native_slot(heap, index);
    Registry *reg = find_buffer(address);
    if (!reg) {
        ++g_stats.unknown;
        log_once(1u << 0, "buffer descriptor names an address no registered buffer covers (null written)");
        make_null(heap, index, kind);
        return;
    }
    const std::uint64_t offset = address - reg->va;
    const std::uint64_t room = reg->size - offset;
    if (kind == KIND_CBV) {
        const std::uint64_t wanted = std::max<std::uint64_t>((bytes + 255) & ~255ull, 256);
        const std::uint64_t size = std::min<std::uint64_t>({wanted, 65536, room & ~255ull});
        if (size < 256) {
            ++g_stats.unknown;
            make_null(heap, index, kind);
            return;
        }
        D3D12_CONSTANT_BUFFER_VIEW_DESC view{reg->gpu + offset, static_cast<UINT>(size)};
        g_device->CreateConstantBufferView(&view, dst);
        ++g_stats.decoded_cbv;
    } else {
        const std::uint64_t size = std::min<std::uint64_t>(bytes ? bytes : room, room);
        // structured when the stride is not a format's and the offset is on it, raw otherwise
        const bool structured = stride > 4 && offset % stride == 0;
        const std::uint64_t element = structured ? stride : 4;
        if (offset % element || size < element) {
            ++g_stats.unknown;
            make_null(heap, index, kind);
            return;
        }
        if (kind == KIND_SRV) {
            D3D12_SHADER_RESOURCE_VIEW_DESC view{};
            view.Format = structured ? DXGI_FORMAT_UNKNOWN : DXGI_FORMAT_R32_TYPELESS;
            view.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
            view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            view.Buffer.FirstElement = offset / element;
            view.Buffer.NumElements = static_cast<UINT>(size / element);
            view.Buffer.StructureByteStride = structured ? stride : 0;
            view.Buffer.Flags = structured ? D3D12_BUFFER_SRV_FLAG_NONE : D3D12_BUFFER_SRV_FLAG_RAW;
            g_device->CreateShaderResourceView(reg->resource, &view, dst);
            ++g_stats.decoded_srv;
        } else {
            D3D12_UNORDERED_ACCESS_VIEW_DESC view{};
            view.Format = structured ? DXGI_FORMAT_UNKNOWN : DXGI_FORMAT_R32_TYPELESS;
            view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
            view.Buffer.FirstElement = offset / element;
            view.Buffer.NumElements = static_cast<UINT>(size / element);
            view.Buffer.StructureByteStride = structured ? stride : 0;
            view.Buffer.CounterOffsetInBytes = 0;
            view.Buffer.Flags = structured ? D3D12_BUFFER_UAV_FLAG_NONE : D3D12_BUFFER_UAV_FLAG_RAW;
            g_device->CreateUnorderedAccessView(reg->resource, nullptr, &view, dst);
            ++g_stats.decoded_uav;
        }
    }
    ++g_stats.native_writes;
}

// Sampler S#: the public GFX10 SQ_IMG_SAMP_WORD0..3 decode.
void decode_sampler(devicex_xdesc_heap *heap, UINT index, const std::uint32_t *w) {
    devicex_xdesc_sdesc s{};
    if (!devicex_xdesc_decode_sdesc(w, &s)) {
        ++g_stats.decode_refused;
        trace_slot(heap, index, 2, w, 4);
        make_null(heap, index, KIND_SAMPLER);
        if (g_log_stderr)
            std::fprintf(stderr, "[xdesc] S# refused: %s (words %08x %08x %08x %08x)\n",
                         s.why, w[0], w[1], w[2], w[3]);
        return;
    }
    D3D12_SAMPLER_DESC desc{};
    desc.Filter = static_cast<D3D12_FILTER>(s.filter);
    desc.AddressU = static_cast<D3D12_TEXTURE_ADDRESS_MODE>(s.address_u);
    desc.AddressV = static_cast<D3D12_TEXTURE_ADDRESS_MODE>(s.address_v);
    desc.AddressW = static_cast<D3D12_TEXTURE_ADDRESS_MODE>(s.address_w);
    desc.MipLODBias = s.mip_lod_bias;
    desc.MaxAnisotropy = s.max_anisotropy;
    desc.ComparisonFunc = static_cast<D3D12_COMPARISON_FUNC>(s.comparison_func);
    std::memcpy(desc.BorderColor, s.border_color, sizeof(desc.BorderColor));
    desc.MinLOD = s.min_lod;
    desc.MaxLOD = s.max_lod;
    g_device->CreateSampler(&desc, native_slot(heap, index));
    ++g_stats.native_writes;
    ++g_stats.decoded_sampler;
}

// Image T#: the public GFX10 SQ_IMG_RSRC_WORD0..7 decode.  The descriptor names
// the shape; the console VA names the registered texture that backs it.  A
// descriptor whose shape the resource cannot serve is refused (null view), so
// the debug layer never sees an inconsistent view.
void decode_image(devicex_xdesc_heap *heap, UINT index, std::uint8_t kind,
                  const std::uint32_t *w) {
    devicex_xdesc_tdesc t{};
    const auto refuse = [&](const char *why) {
        ++g_stats.decode_refused;
        trace_slot(heap, index, 1, w, 8);
        make_null(heap, index, kind);
        if (g_log_stderr) std::fprintf(stderr, "[xdesc] T# refused: %s\n", why);
    };
    if (kind == KIND_CBV) {
        refuse("a T# cannot make a CBV");
        return;
    }
    if (!devicex_xdesc_decode_tdesc(w, &t)) {
        refuse(t.why);
        return;
    }
    Registry *reg = find_texture(t.base_va);
    if (!reg) {
        ++g_stats.unknown;
        refuse("no registered texture at the T# base address");
        return;
    }
    const D3D12_RESOURCE_DESC &d = reg->desc;
    const bool wants_1d = t.type == IMG_TYPE_1D || t.type == IMG_TYPE_1D_ARRAY;
    const bool wants_3d = t.type == IMG_TYPE_3D;
    const D3D12_RESOURCE_DIMENSION need =
        wants_1d ? D3D12_RESOURCE_DIMENSION_TEXTURE1D
                 : (wants_3d ? D3D12_RESOURCE_DIMENSION_TEXTURE3D
                             : D3D12_RESOURCE_DIMENSION_TEXTURE2D);
    if (d.Dimension != need) {
        refuse("the T# dimension does not match the registered resource");
        return;
    }
    if (d.Format != static_cast<DXGI_FORMAT>(t.dxgi_format) && !is_typeless_format(d.Format)) {
        refuse("the T# format does not match the (non-typeless) resource");
        return;
    }
    if (d.MipLevels < t.base_level + t.mip_levels) {
        refuse("the T# mip range exceeds the resource's MipLevels");
        return;
    }
    if (t.type == IMG_TYPE_CUBE) {
        if (d.DepthOrArraySize != 6) {
            refuse("a CUBE T# needs a 6-slice resource");
            return;
        }
    } else if (t.type == IMG_TYPE_2D_ARRAY || t.type == IMG_TYPE_1D_ARRAY ||
               t.type == IMG_TYPE_2D_ARRAY_MSAA) {
        if (d.DepthOrArraySize < t.base_array + t.array_size) {
            refuse("the T# array range exceeds the resource's DepthOrArraySize");
            return;
        }
    } else if (wants_3d) {
        if (d.DepthOrArraySize < t.depth + 1u) {
            refuse("the T# depth exceeds the resource's DepthOrArraySize");
            return;
        }
    }
    if (t.type == IMG_TYPE_2D_MSAA || t.type == IMG_TYPE_2D_ARRAY_MSAA) {
        if (d.SampleDesc.Count != t.sample_count) {
            refuse("the T# sample count does not match the resource");
            return;
        }
    } else if (d.SampleDesc.Count != 1) {
        refuse("a non-MSAA T# names a multisampled resource");
        return;
    }

    const auto dst = native_slot(heap, index);
    if (kind == KIND_SRV) {
        D3D12_SHADER_RESOURCE_VIEW_DESC view{};
        view.Format = static_cast<DXGI_FORMAT>(t.dxgi_format);
        view.Shader4ComponentMapping = t.component_mapping;
        switch (t.type) {
        case IMG_TYPE_1D:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
            view.Texture1D.MostDetailedMip = t.base_level;
            view.Texture1D.MipLevels = t.mip_levels;
            break;
        case IMG_TYPE_1D_ARRAY:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1DARRAY;
            view.Texture1DArray.MostDetailedMip = t.base_level;
            view.Texture1DArray.MipLevels = t.mip_levels;
            view.Texture1DArray.FirstArraySlice = t.base_array;
            view.Texture1DArray.ArraySize = t.array_size;
            break;
        case IMG_TYPE_2D:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            view.Texture2D.MostDetailedMip = t.base_level;
            view.Texture2D.MipLevels = t.mip_levels;
            break;
        case IMG_TYPE_2D_ARRAY:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
            view.Texture2DArray.MostDetailedMip = t.base_level;
            view.Texture2DArray.MipLevels = t.mip_levels;
            view.Texture2DArray.FirstArraySlice = t.base_array;
            view.Texture2DArray.ArraySize = t.array_size;
            break;
        case IMG_TYPE_3D:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
            view.Texture3D.MostDetailedMip = t.base_level;
            view.Texture3D.MipLevels = t.mip_levels;
            break;
        case IMG_TYPE_CUBE:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURECUBE;
            view.TextureCube.MostDetailedMip = t.base_level;
            view.TextureCube.MipLevels = t.mip_levels;
            break;
        case IMG_TYPE_2D_MSAA:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DMS;
            break;
        case IMG_TYPE_2D_ARRAY_MSAA:
            view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DMSARRAY;
            view.Texture2DMSArray.FirstArraySlice = t.base_array;
            view.Texture2DMSArray.ArraySize = t.array_size;
            break;
        default:
            refuse("unsupported T# type for an SRV");
            return;
        }
        g_device->CreateShaderResourceView(reg->resource, &view, dst);
        ++g_stats.decoded_srv;
    } else {
        if (t.type == IMG_TYPE_CUBE || t.type == IMG_TYPE_2D_MSAA ||
            t.type == IMG_TYPE_2D_ARRAY_MSAA) {
            refuse("a cube/MSAA T# cannot make a UAV");
            return;
        }
        if (is_bc_format(static_cast<DXGI_FORMAT>(t.dxgi_format))) {
            refuse("a BC format cannot make a UAV");
            return;
        }
        D3D12_UNORDERED_ACCESS_VIEW_DESC view{};
        view.Format = static_cast<DXGI_FORMAT>(t.dxgi_format);
        switch (t.type) {
        case IMG_TYPE_1D:
            view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1D;
            view.Texture1D.MipSlice = t.base_level;
            break;
        case IMG_TYPE_1D_ARRAY:
            view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1DARRAY;
            view.Texture1DArray.MipSlice = t.base_level;
            view.Texture1DArray.FirstArraySlice = t.base_array;
            view.Texture1DArray.ArraySize = t.array_size;
            break;
        case IMG_TYPE_2D:
            view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
            view.Texture2D.MipSlice = t.base_level;
            break;
        case IMG_TYPE_2D_ARRAY:
            view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
            view.Texture2DArray.MipSlice = t.base_level;
            view.Texture2DArray.FirstArraySlice = t.base_array;
            view.Texture2DArray.ArraySize = t.array_size;
            break;
        case IMG_TYPE_3D:
            view.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
            view.Texture3D.MipSlice = t.base_level;
            view.Texture3D.FirstWSlice = 0;
            view.Texture3D.WSize = t.depth + 1u;
            break;
        default:
            refuse("unsupported T# type for a UAV");
            return;
        }
        g_device->CreateUnorderedAccessView(reg->resource, nullptr, &view, dst);
        ++g_stats.decoded_uav;
    }
    ++g_stats.decoded_image;
    ++g_stats.native_writes;
}

// Decodes the 32 (or 16) raw bytes of one slot into its native view. Reads twice; a slot
// that changes between the reads is left for the next flush.
void decode_slot(devicex_xdesc_heap *heap, UINT index) {
    Slot &slot = heap->slots[index];
    if (slot.kind == KIND_NONE)
        return; // not bound yet: decoded when it is
    const std::size_t n = heap->console_stride;
    const auto *raw = reinterpret_cast<const volatile std::uint8_t *>(heap->base + std::size_t{index} * n);
    std::uint8_t first[32]{}, second[32]{};
    for (std::size_t i = 0; i < n; ++i)
        first[i] = raw[i];
    for (std::size_t i = 0; i < n; ++i)
        second[i] = raw[i];
    if (std::memcmp(first, second, n) != 0) {
        ++g_stats.torn;
        return;
    }
    if (slot.last_valid && std::memcmp(first, slot.last, n) == 0)
        return; // unchanged since the view was made

    std::memcpy(slot.last, first, n);
    slot.last_valid = true;
    slot.state = STATE_RAW;

    std::uint32_t w[8]{};
    std::memcpy(w, first, n);
    const std::uint64_t word01 = std::uint64_t{w[0]} | (std::uint64_t{w[1]} << 32);

    if (heap->type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) {
        if (word01 == 0 && w[2] == 0 && w[3] == 0) {
            make_null(heap, index, KIND_SAMPLER);
        } else if (g_decode_sampler) {
            decode_sampler(heap, index, w);
        } else {
            // decoder off: trace the S# words, do not assume the layout.
            trace_slot(heap, index, 2, w, static_cast<UINT>(n / 4));
            make_null(heap, index, KIND_SAMPLER);
        }
        return;
    }

    // null: zeros, or the console's null buffer pattern
    const bool null = (word01 == 0 && w[2] == 0 && w[3] == 0) || (w[2] == 1 && w[3] == 0x0002403c);
    if (null) {
        make_null(heap, index, slot.kind);
        return;
    }
    const std::uint32_t type = (w[3] >> 28) & 0xFu; // 0..7 buffer, 8..15 image
    if (type < 8u) {
        const std::uint64_t address = word01 & 0xffff'ffff'ffffull;
        const std::uint32_t stride = (w[1] >> 16) & 0x3fff;
        const std::uint64_t bytes = std::uint64_t{w[2]} * (stride ? stride : 1);
        decode_buffer(heap, index, slot.kind, address, stride, bytes);
    } else if (g_decode_image) {
        decode_image(heap, index, slot.kind, w);
    } else {
        // decoder off: trace the T# words, do not assume the layout.
        trace_slot(heap, index, 1, w, static_cast<UINT>(n / 4));
        make_null(heap, index, slot.kind);
    }
}

// Marks a slot as module-owned: its shadow bytes are zeroed, so a later raw write differs.
void mark_native(devicex_xdesc_heap *heap, UINT index) {
    Slot &slot = heap->slots[index];
    const std::size_t n = heap->console_stride;
    std::memset(reinterpret_cast<void *>(heap->base + std::size_t{index} * n), 0, n);
    std::memset(slot.last, 0, sizeof slot.last);
    slot.last_valid = true;
    slot.state = STATE_NATIVE;
}

} // namespace

// ---- lifecycle ------------------------------------------------------------

HRESULT devicex_xdesc_init(void *device) {
    if (!device)
        return E_POINTER;
    std::lock_guard<std::mutex> lock(g_mutex);
    g_device = static_cast<ID3D12Device *>(device);
    return S_OK;
}

void devicex_xdesc_shutdown(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    for (devicex_xdesc_heap *heap : g_heaps) {
        if (heap->from_guest_hook) {
        using fn_free_t = void(__stdcall *)(void *);
        HMODULE mod = GetModuleHandleA("gdkhost_proxy.dll");
        if (!mod) mod = GetModuleHandleA("gdkhost.dll");
        if (mod) {
            auto free_fn = reinterpret_cast<fn_free_t>(
                reinterpret_cast<void *>(GetProcAddress(mod, "gdkhost_xmem_hook_free")));
            if (free_fn) free_fn(reinterpret_cast<void *>(heap->base));
        }
    } else {
        VirtualFree(reinterpret_cast<void *>(heap->base), 0, MEM_RELEASE);
    }
        delete heap;
    }
    g_heaps.clear();
    for (auto &kv : g_tex_regs)
        if (kv.second.resource)
            kv.second.resource->Release();
    g_tex_regs.clear();
    for (auto &kv : g_buf_regs)
        if (kv.second.resource)
            kv.second.resource->Release();
    g_buf_regs.clear();
    g_device = nullptr;
    g_trace_head = 0;
    g_trace_count = 0;
}

devicex_xdesc_heap *devicex_xdesc_create_heap(const void *desc_raw, void *native_raw,
                                              void **shadow_cpu_base, uint32_t *console_stride) {
    const auto *desc = static_cast<const D3D12_DESCRIPTOR_HEAP_DESC *>(desc_raw);
    auto *native = static_cast<ID3D12DescriptorHeap *>(native_raw);
    if (!desc || !native || !shadow_cpu_base || !console_stride)
        return nullptr;
    if (desc->Type != D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV &&
        desc->Type != D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER)
        return nullptr;
    std::lock_guard<std::mutex> lock(g_mutex);
    if (!g_device)
        return nullptr;

    const UINT stride = stride_of(desc->Type);
    const std::uintptr_t exact_bytes = std::uintptr_t{desc->NumDescriptors} * stride;
    const std::uintptr_t bytes = (exact_bytes + 0xffff) & ~std::uintptr_t{0xffff};
    if (bytes == 0)
        return nullptr;

    /* Shader-visible heaps get a CPU-only mirror so native descriptors are
     * written to (and copied from) a CPU-readable heap; publish_native()
     * forwards each committed slot into the real heap. */
    std::unique_ptr<ID3D12DescriptorHeap, void (*)(ID3D12DescriptorHeap *)> mirror(
        nullptr, +[](ID3D12DescriptorHeap *p) { p->Release(); });
    if (desc->Flags & D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE) {
        D3D12_DESCRIPTOR_HEAP_DESC cpu_desc = *desc;
        cpu_desc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_NONE;
        cpu_desc.NodeMask = 0;
        ID3D12DescriptorHeap *raw = nullptr;
        if (FAILED(g_device->CreateDescriptorHeap(&cpu_desc, IID_PPV_ARGS(&raw))))
            return nullptr;
        mirror.reset(raw);
    }

    void *memory = nullptr;
    bool from_guest_hook = false;
    {
        using fn_have_t = int(__stdcall *)();
        using fn_alloc_t = void *(__stdcall *)(std::uint64_t, std::uint32_t);
        HMODULE mod = GetModuleHandleA("gdkhost_proxy.dll");
        if (!mod) mod = GetModuleHandleA("gdkhost.dll");
        if (mod) {
            auto have_fn = reinterpret_cast<fn_have_t>(
                reinterpret_cast<void *>(GetProcAddress(mod, "gdkhost_xmem_have_allocation_hooks")));
            auto alloc_fn = reinterpret_cast<fn_alloc_t>(
                reinterpret_cast<void *>(GetProcAddress(mod, "gdkhost_xmem_hook_alloc")));
            if (have_fn && alloc_fn && have_fn()) {
                memory = alloc_fn(static_cast<std::uint64_t>(exact_bytes), 0x00800004u);
                if (memory) {
                    from_guest_hook = true;
                    MEMORY_BASIC_INFORMATION mbi{};
                    SIZE_T vq = VirtualQuery(memory, &mbi, sizeof(mbi));
                    using fn_log_t = void(__stdcall *)(int, const char *);
                    auto log_fn = reinterpret_cast<fn_log_t>(
                        reinterpret_cast<void *>(GetProcAddress(mod, "gdkhost_log")));
                    if (log_fn) {
                        char msg[256];
                        std::snprintf(msg, sizeof(msg),
                                      "xdesc hook_alloc=%p bytes=0x%llX vq=%llu state=0x%lX prot=0x%lX type=0x%lX rsize=0x%llX",
                                      memory, (unsigned long long)exact_bytes, (unsigned long long)vq,
                                      (unsigned long)mbi.State, (unsigned long)mbi.Protect,
                                      (unsigned long)mbi.Type, (unsigned long long)mbi.RegionSize);
                        log_fn(1, msg);
                    }
                    const bool writable = (vq == sizeof(mbi)) && (mbi.State == MEM_COMMIT) &&
                        ((mbi.Protect & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)) != 0) &&
                        ((mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) == 0);
                    if (!writable) {
                        using fn_va_t = void *(__stdcall *)(void *, std::size_t, std::uint32_t,
                                                            std::uint64_t, std::uint32_t);
                        auto va_fn = reinterpret_cast<fn_va_t>(
                            reinterpret_cast<void *>(GetProcAddress(mod, "gdkhost_xmem_virtual_alloc")));
                        void *committed = va_fn
                            ? va_fn(memory, exact_bytes, MEM_COMMIT, 0, PAGE_READWRITE)
                            : VirtualAlloc(memory, exact_bytes, MEM_COMMIT, PAGE_READWRITE);
                        DWORD err = GetLastError();
                        if (!committed) {
                            DWORD old_prot = 0;
                            VirtualProtect(memory, exact_bytes, PAGE_READWRITE, &old_prot);
                        }
                        if (log_fn) {
                            MEMORY_BASIC_INFORMATION mbi2{};
                            VirtualQuery(memory, &mbi2, sizeof(mbi2));
                            char msg[256];
                            std::snprintf(msg, sizeof(msg),
                                          "xdesc commit va_fn=%p committed=%p err=%lu after state=0x%lX prot=0x%lX",
                                          (void *)va_fn, committed, (unsigned long)err,
                                          (unsigned long)mbi2.State, (unsigned long)mbi2.Protect);
                            log_fn(1, msg);
                        }
                    }
                }
            }
        }
    }

    if (!memory) {
        // Below 4 GiB, with write watch so the flush can find what the title wrote.
        MEM_ADDRESS_REQUIREMENTS requirements{};
        requirements.HighestEndingAddress = reinterpret_cast<void *>(0xffff'ffffull);
        MEM_EXTENDED_PARAMETER parameter{};
        parameter.Type = MemExtendedParameterAddressRequirements;
        parameter.Pointer = &requirements;
        memory = VirtualAlloc2(nullptr, nullptr, bytes, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH,
                               PAGE_READWRITE, &parameter, 1);
        if (!memory) {
            log_once(1u << 2, "no shadow memory below 4 GiB for a descriptor heap");
            return nullptr;
        }
        const auto base_chk = reinterpret_cast<std::uintptr_t>(memory);
        if (base_chk + bytes > k_below_4g) {
            VirtualFree(memory, 0, MEM_RELEASE);
            log_once(1u << 2, "shadow memory for a descriptor heap is not below 4 GiB");
            return nullptr;
        }
    }
    const auto base = reinterpret_cast<std::uintptr_t>(memory);

    auto *heap = new devicex_xdesc_heap{};
    heap->type = desc->Type;
    heap->count = desc->NumDescriptors;
    heap->console_stride = stride;
    heap->native_inc = g_device->GetDescriptorHandleIncrementSize(desc->Type);
    heap->shader_visible = (desc->Flags & D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE) != 0;
    heap->from_guest_hook = from_guest_hook;
    heap->base = base;
    heap->bytes = from_guest_hook ? exact_bytes : bytes;
    heap->native = native;
    heap->native_cpu = native->GetCPUDescriptorHandleForHeapStart();
    heap->native_gpu = heap->shader_visible ? native->GetGPUDescriptorHandleForHeapStart()
                                            : D3D12_GPU_DESCRIPTOR_HANDLE{0};
    heap->slots.resize(desc->NumDescriptors);
    heap->cpu_mirror = mirror.release();
    heap->mirror_cpu = heap->cpu_mirror
        ? heap->cpu_mirror->GetCPUDescriptorHandleForHeapStart()
        : D3D12_CPU_DESCRIPTOR_HANDLE{0};
    g_heaps.push_back(heap);

    *shadow_cpu_base = memory;
    *console_stride = stride;
    return heap;
}

void devicex_xdesc_destroy_heap(devicex_xdesc_heap *heap) {
    if (!heap)
        return;
    std::lock_guard<std::mutex> lock(g_mutex);
    auto found = std::find(g_heaps.begin(), g_heaps.end(), heap);
    if (found == g_heaps.end())
        return;
    g_heaps.erase(found);
    if (heap->from_guest_hook) {
        using fn_free_t = void(__stdcall *)(void *);
        HMODULE mod = GetModuleHandleA("gdkhost_proxy.dll");
        if (!mod) mod = GetModuleHandleA("gdkhost.dll");
        if (mod) {
            auto free_fn = reinterpret_cast<fn_free_t>(
                reinterpret_cast<void *>(GetProcAddress(mod, "gdkhost_xmem_hook_free")));
            if (free_fn) free_fn(reinterpret_cast<void *>(heap->base));
        }
    } else {
        VirtualFree(reinterpret_cast<void *>(heap->base), 0, MEM_RELEASE);
    }
    delete heap;
}

uint32_t devicex_xdesc_increment(uint32_t type) { return stride_of(static_cast<D3D12_DESCRIPTOR_HEAP_TYPE>(type)); }

uint64_t devicex_xdesc_cpu_start(devicex_xdesc_heap *heap) { return heap ? heap->base : 0; }

uint64_t devicex_xdesc_gpu_start(devicex_xdesc_heap *heap) {
    return heap && heap->shader_visible ? heap->base : 0;
}

int devicex_xdesc_is_shadow(uint64_t console_handle) {
    std::lock_guard<std::mutex> lock(g_mutex);
    return heap_at(console_handle, nullptr) != nullptr;
}

// ---- handle mapping -------------------------------------------------------

int devicex_xdesc_native_cpu_write(uint64_t console_cpu, size_t *native_out) {
    std::lock_guard<std::mutex> lock(g_mutex);
    UINT index = 0;
    devicex_xdesc_heap *heap = heap_at(console_cpu, &index);
    if (!heap)
        return 0;
    mark_native(heap, index);
    if (native_out)
        *native_out = copy_slot(heap, index).ptr;
    return 1;
}

/* Pair to devicex_xdesc_native_cpu_write: after the host wrote the descriptor
 * into the mirror slot, push it into the real heap. */
void devicex_xdesc_native_cpu_commit(uint64_t console_cpu) {
    std::lock_guard<std::mutex> lock(g_mutex);
    UINT index = 0;
    devicex_xdesc_heap *heap = heap_at(console_cpu, &index);
    if (!heap)
        return;
    publish_native(heap, index);
}

int devicex_xdesc_native_cpu(uint64_t console_cpu, size_t *native_out) {
    std::lock_guard<std::mutex> lock(g_mutex);
    UINT index = 0;
    devicex_xdesc_heap *heap = heap_at(console_cpu, &index);
    if (!heap)
        return 0;
    if (native_out)
        *native_out = native_slot(heap, index).ptr;
    return 1;
}

int devicex_xdesc_native_gpu(uint64_t console_gpu, uint64_t *native_gpu_out) {
    std::lock_guard<std::mutex> lock(g_mutex);
    UINT index = 0;
    devicex_xdesc_heap *heap = heap_at(console_gpu, &index);
    if (!heap || !heap->shader_visible)
        return 0;
    if (native_gpu_out)
        *native_gpu_out = heap->native_gpu.ptr + std::size_t{index} * heap->native_inc;
    return 1;
}

// ---- copies and bindings --------------------------------------------------

void devicex_xdesc_copy(uint64_t dst_console, uint64_t src_console, uint32_t count, uint32_t type_raw) {
    const auto type = static_cast<D3D12_DESCRIPTOR_HEAP_TYPE>(type_raw);
    std::lock_guard<std::mutex> lock(g_mutex);
    const UINT stride = stride_of(type);
    for (UINT k = 0; k < count; ++k) {
        const UINT64 d = dst_console + std::uint64_t{k} * stride;
        const UINT64 s = src_console + std::uint64_t{k} * stride;
        UINT di = 0, si = 0;
        devicex_xdesc_heap *dheap = heap_at(d, &di);
        devicex_xdesc_heap *sheap = heap_at(s, &si);
        if (d == s)
            continue;
        if (!dheap) {
            // not a shadow destination: the host's copy of the one descriptor
            if (sheap) {
                if (sheap->slots[si].state != STATE_NATIVE)
                    continue; // raw shadow source keeps prior byte-copy behavior
                // native shadow source into a host slot: read the readable slot
                D3D12_CPU_DESCRIPTOR_HANDLE src = copy_slot(sheap, si);
                D3D12_CPU_DESCRIPTOR_HANDLE dst{d};
                g_device->CopyDescriptorsSimple(1, dst, src, type);
                ++g_stats.native_writes;
                continue;
            }
            D3D12_CPU_DESCRIPTOR_HANDLE dst{d}, src{s};
            g_device->CopyDescriptorsSimple(1, dst, src, type);
            ++g_stats.native_writes;
            continue;
        }
        if (sheap && sheap->slots[si].state != STATE_NATIVE) {
            // raw source: copy the bytes; the destination decodes them when it is used
            std::memcpy(reinterpret_cast<void *>(dheap->base + std::size_t{di} * stride),
                        reinterpret_cast<const void *>(sheap->base + std::size_t{si} * stride), stride);
            Slot &slot = dheap->slots[di];
            slot.state = STATE_RAW;
            slot.last_valid = false;
            continue;
        }
        // native source (or a host handle): copy the host's descriptor
        D3D12_CPU_DESCRIPTOR_HANDLE src = sheap ? copy_slot(sheap, si) : D3D12_CPU_DESCRIPTOR_HANDLE{s};
        mark_native(dheap, di);
        D3D12_CPU_DESCRIPTOR_HANDLE dst = copy_slot(dheap, di);
        g_device->CopyDescriptorsSimple(1, dst, src, type);
        publish_native(dheap, di);
        ++g_stats.native_writes;
    }
}

void devicex_xdesc_bind_range(uint64_t console_first, uint32_t count, uint32_t range_type_raw) {
    const auto range_type = static_cast<D3D12_DESCRIPTOR_RANGE_TYPE>(range_type_raw);
    std::lock_guard<std::mutex> lock(g_mutex);
    const std::uint8_t kind = kind_of(range_type);
    for (UINT k = 0; k < count; ++k) {
        UINT index = 0;
        devicex_xdesc_heap *heap = heap_at(console_first + std::uint64_t{k} * stride_of(
                                       range_type == D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER
                                           ? D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
                                           : D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
                                   &index);
        if (!heap)
            continue;
        if ((kind == KIND_SAMPLER) != (heap->type == D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER)) {
            log_once(1u << 3, "a table range's type does not match its heap; slots left alone");
            continue;
        }
        Slot &slot = heap->slots[index];
        if (slot.kind != kind) {
            slot.kind = kind;
            if (slot.state == STATE_RAW)
                slot.last_valid = false; // same bytes may need another view now
        }
        decode_slot(heap, index);
    }
}

HRESULT devicex_xdesc_bind_table(const void *blob, size_t blob_size,
                                 uint32_t param_index, uint64_t console_first) {
    ID3D12RootSignatureDeserializer *deser = nullptr;
    const D3D12_ROOT_SIGNATURE_DESC *desc = nullptr;
    HRESULT hr;
    if (!blob || blob_size < 8 || !g_device)
        return E_INVALIDARG;
    hr = D3D12CreateRootSignatureDeserializer(blob, blob_size,
                                              __uuidof(ID3D12RootSignatureDeserializer),
                                              reinterpret_cast<void **>(&deser));
    if (FAILED(hr) || !deser) {
        std::lock_guard<std::mutex> lock(g_mutex);
        ++g_stats.bind_tables_failed;
        log_once(1u << 5, "root signature blob did not deserialize; table slots left undecoded");
        return E_INVALIDARG;
    }
    desc = deser->GetRootSignatureDesc();
    if (!desc || param_index >= desc->NumParameters ||
        desc->pParameters[param_index].ParameterType != D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE) {
        deser->Release();
        std::lock_guard<std::mutex> lock(g_mutex);
        ++g_stats.bind_tables_failed;
        return E_INVALIDARG;
    }
    const auto &table = desc->pParameters[param_index].DescriptorTable;
    for (UINT i = 0; i < table.NumDescriptorRanges; ++i) {
        const D3D12_DESCRIPTOR_RANGE &range = table.pDescriptorRanges[i];
        UINT count = range.NumDescriptors;
        if (count == UINT_MAX)
            count = 64; // xvalkyrie convention for an unbounded range
        const UINT stride = stride_of(range.RangeType == D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER
                                          ? D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
                                          : D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        const uint64_t first = console_first +
                               std::uint64_t{range.OffsetInDescriptorsFromTableStart} * stride;
        devicex_xdesc_bind_range(first, count, static_cast<uint32_t>(range.RangeType));
    }
    deser->Release();
    std::lock_guard<std::mutex> lock(g_mutex);
    ++g_stats.bind_tables;
    return S_OK;
}

void devicex_xdesc_flush(void *const *heaps, uint32_t n) {
    std::lock_guard<std::mutex> lock(g_mutex);
    ++g_stats.flushes;
    std::vector<devicex_xdesc_heap *> set;
    if (!heaps || n == 0) {
        set = g_heaps;
    } else {
        for (UINT j = 0; j < n; ++j)
            for (devicex_xdesc_heap *heap : g_heaps)
                if (heap->native == static_cast<ID3D12DescriptorHeap *>(heaps[j]) &&
                    std::find(set.begin(), set.end(), heap) == set.end())
                    set.push_back(heap);
    }
    for (devicex_xdesc_heap *heap : set) {
        const std::uintptr_t size = heap->bytes;
        const std::size_t stride = heap->console_stride;
        const std::uintptr_t used = std::uintptr_t{heap->count} * stride;
        std::vector<void *> pages(1024);
        bool watched = true;
        for (;;) {
            ULONG_PTR count = pages.size();
            ULONG granularity = 0;
            const DWORD rc = GetWriteWatch(WRITE_WATCH_FLAG_RESET, reinterpret_cast<void *>(heap->base),
                                           size, pages.data(), &count, &granularity);
            if (rc != 0) {
                watched = false;
                break;
            }
            const std::uintptr_t page_size = granularity ? granularity : 4096;
            for (ULONG_PTR k = 0; k < count; ++k) {
                const auto page = reinterpret_cast<std::uintptr_t>(pages[k]);
                const std::uintptr_t first = std::max(page, heap->base) - heap->base;
                const std::uintptr_t end = std::min(page + page_size, heap->base + used) - heap->base;
                if (end <= first)
                    continue;
                const UINT from = static_cast<UINT>(first / stride);
                const UINT to = static_cast<UINT>((end + stride - 1) / stride);
                for (UINT i = from; i < to && i < heap->count; ++i)
                    decode_slot(heap, i);
            }
            if (count < pages.size())
                break;
        }
        if (!watched)
            for (UINT i = 0; i < heap->count; ++i)
                decode_slot(heap, i);
    }
}

// ---- registry -------------------------------------------------------------

namespace {
void add_entry(UINT64 address, UINT64 size, ID3D12Resource *resource, bool texture,
               UINT64 gpu_base) {
    if (!resource)
        return;
    resource->AddRef();
    Registry reg{};
    reg.va = address;
    reg.size = size;
    reg.resource = resource;
    reg.gpu = gpu_base ? gpu_base : resource->GetGPUVirtualAddress();
    reg.desc = resource->GetDesc();
    reg.texture = texture;
    if (texture) {
        auto it = g_tex_regs.find(address);
        if (it != g_tex_regs.end()) {
            it->second.resource->Release();
            it->second = reg;
        } else {
            g_tex_regs.emplace(address, reg);
        }
    } else {
        auto it = g_buf_regs.find(address);
        if (it != g_buf_regs.end()) {
            it->second.resource->Release();
            it->second = reg;
        } else {
            g_buf_regs.emplace(address, reg);
        }
    }
}
} // namespace

void devicex_xdesc_register_buffer(uint64_t console_va, uint64_t size, void *resource,
                                   uint64_t gpu_base) {
    std::lock_guard<std::mutex> lock(g_mutex);
    add_entry(console_va, size, static_cast<ID3D12Resource *>(resource), false, gpu_base);
}

void devicex_xdesc_register_texture(uint64_t console_addr, void *resource) {
    std::lock_guard<std::mutex> lock(g_mutex);
    add_entry(console_addr, 0, static_cast<ID3D12Resource *>(resource), true, 0);
}

void devicex_xdesc_unregister(uint64_t console_addr) {
    std::lock_guard<std::mutex> lock(g_mutex);
    auto tit = g_tex_regs.find(console_addr);
    if (tit != g_tex_regs.end()) {
        tit->second.resource->Release();
        g_tex_regs.erase(tit);
    }
    auto bit = g_buf_regs.find(console_addr);
    if (bit != g_buf_regs.end()) {
        bit->second.resource->Release();
        g_buf_regs.erase(bit);
    }
}

int devicex_xdesc_lookup_texture(uint64_t console_addr, void **resource) {
    if (resource)
        *resource = nullptr;
    std::lock_guard<std::mutex> lock(g_mutex);
    Registry *reg = find_texture(console_addr);
    if (!reg)
        return 0;
    if (resource)
        *resource = reg->resource;
    return 1;
}

void devicex_xdesc_get_stats(devicex_xdesc_stats *out) {
    if (!out)
        return;
    std::lock_guard<std::mutex> lock(g_mutex);
    *out = g_stats;
}

void devicex_xdesc_set_decode_image(int enabled) {
    std::lock_guard<std::mutex> lock(g_mutex);
    g_decode_image = enabled != 0;
}

void devicex_xdesc_set_decode_sampler(int enabled) {
    std::lock_guard<std::mutex> lock(g_mutex);
    g_decode_sampler = enabled != 0;
}

/* Retained names: "assume" now means "decode the public GFX10 layout". */
void devicex_xdesc_set_assume_image(int enabled) {
    devicex_xdesc_set_decode_image(enabled);
}

void devicex_xdesc_set_assume_sampler(int enabled) {
    devicex_xdesc_set_decode_sampler(enabled);
}

void devicex_xdesc_set_log(int enabled) {
    std::lock_guard<std::mutex> lock(g_mutex);
    g_log_stderr = enabled != 0;
}

uint32_t devicex_xdesc_trace_count(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    return g_trace_count;
}

int devicex_xdesc_trace_get(uint32_t index, devicex_xdesc_trace *out) {
    if (!out)
        return 0;
    std::lock_guard<std::mutex> lock(g_mutex);
    if (index >= g_trace_count)
        return 0;
    // Oldest entry first.
    const unsigned start = (g_trace_head + k_trace_ring - g_trace_count) % k_trace_ring;
    *out = g_trace[(start + index) % k_trace_ring];
    return 1;
}

void devicex_xdesc_trace_clear(void) {
    std::lock_guard<std::mutex> lock(g_mutex);
    g_trace_head = 0;
    g_trace_count = 0;
}
