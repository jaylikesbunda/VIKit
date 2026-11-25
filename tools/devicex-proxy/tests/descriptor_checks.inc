/* descriptor_checks.inc -- synthetic public GFX10 T#/S# decode checks
 * (included by test_devicex_proxy.cpp; shares its helpers).
 *
 * Covers:
 *   - the pure decoders devicex_xdesc_decode_tdesc/_sdesc on hand-built
 *     SQ_IMG_RSRC_WORD0..7 / SQ_IMG_SAMP_WORD0..3 words for 2D, 2D_ARRAY, CUBE
 *     (plus 1D/3D/2D_MSAA and the refusal paths);
 *   - end-to-end views: a shadow descriptor heap whose raw slots hold the same
 *     synthetic T# for a 2D, a 2D_ARRAY and a CUBE texture, and an S# in a
 *     sampler heap, decoded into native views with **zero debug-layer errors**.
 *
 * The layout is the public gfx10-rsrc.json / Mesa field order (MIT); no shipped
 * descriptor is used.
 */

#include "devicex/devicex_xdesc.h"

static int g_descriptor_checks_count = 0;

/* Public GFX10 image resource TYPE values (SQ_RSRC_IMG_*). */
enum {
    T_1D = 8,
    T_2D = 9,
    T_3D = 10,
    T_CUBE = 11,
    T_1D_ARRAY = 12,
    T_2D_ARRAY = 13,
    T_2D_MSAA = 14,
    T_2D_ARRAY_MSAA = 15
};

/* Encode SQ_IMG_RSRC_WORD0..7 from the public field positions. */
static void encode_tdesc(uint32_t w[8], uint64_t va, uint32_t format, uint32_t type,
                         uint32_t width, uint32_t height, uint32_t base_level,
                         uint32_t last_level, uint32_t base_array, uint32_t depth,
                         uint32_t sw_mode, const uint32_t sel[4])
{
    const uint32_t width_m1 = width ? width - 1u : 0u;
    const uint32_t height_m1 = height ? height - 1u : 0u;
    std::memset(w, 0, 8 * sizeof(uint32_t));
    w[0] = (uint32_t)va;
    w[1] = (uint32_t)((va >> 32) & 0xFFu) | ((0u & 0xFFFu) << 8) |
           ((format & 0x1FFu) << 20) | ((width_m1 & 3u) << 30);
    w[2] = ((width_m1 >> 2) & 0xFFFu) | ((height_m1 & 0x3FFFu) << 14) | (1u << 31);
    w[3] = (sel[0] & 7u) | ((sel[1] & 7u) << 3) | ((sel[2] & 7u) << 6) |
           ((sel[3] & 7u) << 9) | ((base_level & 0xFu) << 12) |
           ((last_level & 0xFu) << 16) | ((sw_mode & 0x1Fu) << 20) |
           ((type & 0xFu) << 28);
    w[4] = (depth & 0x1FFFu) | ((base_array & 0x1FFFu) << 16);
}

/* Encode SQ_IMG_SAMP_WORD0..3. */
static void encode_sdesc(uint32_t s[4], uint32_t clamp, uint32_t mag, uint32_t min,
                         uint32_t mip, uint32_t max_aniso, uint32_t compare,
                         uint32_t min_lod, uint32_t max_lod, int32_t bias,
                         uint32_t border_type)
{
    s[0] = (clamp & 7u) | ((clamp & 7u) << 3) | ((clamp & 7u) << 6) |
           ((max_aniso & 7u) << 9) | ((compare & 7u) << 12);
    s[1] = (min_lod & 0xFFFu) | ((max_lod & 0xFFFu) << 12);
    s[2] = ((uint32_t)bias & 0x3FFFu) | ((mag & 3u) << 20) | ((min & 3u) << 22) |
           ((0u & 3u) << 24) | ((mip & 3u) << 26);
    s[3] = (border_type & 3u) << 30;
}

static void descriptor_decode_checks(void)
{
    const uint32_t identity[4] = {0, 1, 2, 3};
    const uint64_t va2d = 0x0000000100000000ull;      /* 4 GiB, inside 40 bits */
    const uint64_t vaarr = 0x0000000180000000ull;
    const uint64_t vacube = 0x00000001C0000000ull;

    /* ---- T# 2D ---------------------------------------------------------- */
    {
        uint32_t w[8];
        devicex_xdesc_tdesc t = {};
        encode_tdesc(w, va2d, 56 /* 8_8_8_8_UNORM */, T_2D, 256, 128, 1, 3, 0, 0,
                     5 /* SW_4KB_S */, identity);
        check("tdesc 2D: decode succeeds", devicex_xdesc_decode_tdesc(w, &t) == 1, t.why);
        check("tdesc 2D: base VA is the 40-bit console address", t.base_va == va2d,
              std::to_string((unsigned long long)t.base_va));
        check("tdesc 2D: IMG_FORMAT -> DXGI_FORMAT_R8G8B8A8_UNORM",
              t.dxgi_format == (int)DXGI_FORMAT_R8G8B8A8_UNORM,
              std::to_string(t.dxgi_format));
        check("tdesc 2D: 256x128", t.width == 256 && t.height == 128,
              std::to_string(t.width) + "x" + std::to_string(t.height));
        check("tdesc 2D: type 2D", t.type == T_2D && std::strcmp(t.type_name, "2D") == 0,
              t.type_name);
        check("tdesc 2D: base/last level -> 2 mips", t.base_level == 1 &&
                  t.last_level == 3 && t.mip_levels == 3,
              std::to_string(t.base_level) + ".." + std::to_string(t.last_level) +
                  " = " + std::to_string(t.mip_levels));
        check("tdesc 2D: SW_MODE 5 is SW_4KB_S",
              t.swizzle_mode == 5 && std::strcmp(t.swizzle_name, "SW_4KB_S") == 0,
              t.swizzle_name);
        check("tdesc 2D: DST_SEL identity is the D3D12 default mapping",
              t.component_mapping == D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
              std::to_string(t.component_mapping));
    }

    /* ---- T# 2D_ARRAY ---------------------------------------------------- */
    {
        uint32_t w[8];
        devicex_xdesc_tdesc t = {};
        const uint32_t sel[4] = {2, 1, 0, 4};   /* Z, Y, X, 0 */
        encode_tdesc(w, vaarr, 60 /* 8_8_8_8_UINT */, T_2D_ARRAY, 64, 64, 0, 2, 1, 3,
                     0, sel);
        check("tdesc 2D_ARRAY: decode succeeds", devicex_xdesc_decode_tdesc(w, &t) == 1, t.why);
        check("tdesc 2D_ARRAY: type", t.type == T_2D_ARRAY &&
                  std::strcmp(t.type_name, "2D_ARRAY") == 0, t.type_name);
        check("tdesc 2D_ARRAY: BASE_ARRAY 1 / DEPTH 3 -> 3 slices",
              t.base_array == 1 && t.depth == 3 && t.array_size == 3,
              std::to_string(t.base_array) + ".." + std::to_string(t.depth) +
                  " = " + std::to_string(t.array_size));
        check("tdesc 2D_ARRAY: DXGI_FORMAT_R8G8B8A8_UINT",
              t.dxgi_format == (int)DXGI_FORMAT_R8G8B8A8_UINT, std::to_string(t.dxgi_format));
        check("tdesc 2D_ARRAY: DST_SEL Z,Y,X,0 encoded",
              (t.component_mapping & 7u) == 2 &&
                  ((t.component_mapping >> 3) & 7u) == 1 &&
                  ((t.component_mapping >> 6) & 7u) == 0 &&
                  ((t.component_mapping >> 9) & 7u) == 4,
              std::to_string(t.component_mapping));
    }

    /* ---- T# BC5 / SNORM normal maps ------------------------------------ */
    {
        uint32_t w[8];
        devicex_xdesc_tdesc t = {};
        const uint32_t nsel[4] = {0, 1, 2, 5};   /* X, Y, Z, 1 (alpha = 1) */
        encode_tdesc(w, va2d, 177 /* BC5_UNORM */, T_2D, 128, 128, 0, 0, 0, 0,
                     5 /* SW_4KB_S */, nsel);
        check("tdesc BC5_UNORM: decode succeeds", devicex_xdesc_decode_tdesc(w, &t) == 1,
              t.why);
        check("tdesc BC5_UNORM: DXGI_FORMAT_BC5_UNORM",
              t.dxgi_format == (int)DXGI_FORMAT_BC5_UNORM, std::to_string(t.dxgi_format));
        check("tdesc BC5: DST_SEL alpha=1 (constant) encoded",
              ((t.component_mapping >> 9) & 7u) == 5,
              std::to_string(t.component_mapping));
        encode_tdesc(w, va2d, 178 /* BC5_SNORM */, T_2D, 128, 128, 0, 0, 0, 0,
                     5, identity);
        check("tdesc BC5_SNORM: decode succeeds", devicex_xdesc_decode_tdesc(w, &t) == 1,
              t.why);
        check("tdesc BC5_SNORM: DXGI_FORMAT_BC5_SNORM",
              t.dxgi_format == (int)DXGI_FORMAT_BC5_SNORM, std::to_string(t.dxgi_format));
        encode_tdesc(w, va2d, 15 /* 8_8_SNORM */, T_2D, 512, 256, 0, 0, 0, 0,
                     9 /* SW_64KB_S */, identity);
        check("tdesc R8G8_SNORM: decode succeeds", devicex_xdesc_decode_tdesc(w, &t) == 1,
              t.why);
        check("tdesc R8G8_SNORM: DXGI_FORMAT_R8G8_SNORM",
              t.dxgi_format == (int)DXGI_FORMAT_R8G8_SNORM, std::to_string(t.dxgi_format));
    }

    /* ---- T# CUBE -------------------------------------------------------- */
    {
        uint32_t w[8];
        devicex_xdesc_tdesc t = {};
        encode_tdesc(w, vacube, 71 /* 16_16_16_16_FLOAT */, T_CUBE, 128, 128, 0, 2, 0, 5,
                     9 /* SW_64KB_S */, identity);
        check("tdesc CUBE: decode succeeds", devicex_xdesc_decode_tdesc(w, &t) == 1, t.why);
        check("tdesc CUBE: type", t.type == T_CUBE &&
                  std::strcmp(t.type_name, "CUBE") == 0, t.type_name);
        check("tdesc CUBE: six faces", t.array_size == 6, std::to_string(t.array_size));
        check("tdesc CUBE: DXGI_FORMAT_R16G16B16A16_FLOAT",
              t.dxgi_format == (int)DXGI_FORMAT_R16G16B16A16_FLOAT,
              std::to_string(t.dxgi_format));
        check("tdesc CUBE: SW_64KB_S", std::strcmp(t.swizzle_name, "SW_64KB_S") == 0,
              t.swizzle_name);
        /* A cube whose DEPTH is not BASE_ARRAY+5 is refused by name. */
        encode_tdesc(w, vacube, 71, T_CUBE, 128, 128, 0, 2, 0, 3, 9, identity);
        check("tdesc CUBE: DEPTH != BASE_ARRAY+5 is refused",
              devicex_xdesc_decode_tdesc(w, &t) == 0 && t.valid == 0 &&
                  std::strstr(t.why, "CUBE") != nullptr,
              t.why);
    }

    /* ---- 1D / 3D / 2D_MSAA (required dims, pure decode) ------------------ */
    {
        uint32_t w[8];
        devicex_xdesc_tdesc t = {};
        encode_tdesc(w, va2d, 1 /* 8_UNORM */, T_1D, 1024, 1, 0, 0, 0, 0, 0, identity);
        check("tdesc 1D: decode", devicex_xdesc_decode_tdesc(w, &t) == 1 &&
                  t.type == T_1D && t.dxgi_format == (int)DXGI_FORMAT_R8_UNORM, t.why);
        encode_tdesc(w, va2d, 22 /* 32_FLOAT */, T_3D, 32, 32, 0, 0, 0, 31, 0, identity);
        check("tdesc 3D: decode 32 slices", devicex_xdesc_decode_tdesc(w, &t) == 1 &&
                  t.type == T_3D && t.depth == 31 &&
                  t.dxgi_format == (int)DXGI_FORMAT_R32_FLOAT, t.why);
        encode_tdesc(w, va2d, 56, T_2D_MSAA, 64, 64, 0, 2 /* 4x */, 0, 0, 0, identity);
        check("tdesc 2D_MSAA: 4 samples from LAST_LEVEL", devicex_xdesc_decode_tdesc(w, &t) == 1 &&
                  t.type == T_2D_MSAA && t.sample_count == 4 && t.mip_levels == 1, t.why);
        encode_tdesc(w, va2d, 56, T_2D_ARRAY_MSAA, 64, 64, 0, 1 /* 2x */, 2, 4, 0, identity);
        check("tdesc 2D_ARRAY_MSAA: 2 samples, 3 slices",
              devicex_xdesc_decode_tdesc(w, &t) == 1 && t.sample_count == 2 &&
                  t.base_array == 2 && t.array_size == 3, t.why);
    }

    /* ---- refusal paths --------------------------------------------------- */
    {
        uint32_t w[8];
        devicex_xdesc_tdesc t = {};
        encode_tdesc(w, va2d, 3 /* 8_USCALED: no DXGI */, T_2D, 8, 8, 0, 0, 0, 0, 0,
                     identity);
        check("tdesc: IMG_FORMAT without a DXGI equivalent is refused",
              devicex_xdesc_decode_tdesc(w, &t) == 0 && t.valid == 0 &&
                  std::strstr(t.why, "DXGI_FORMAT") != nullptr, t.why);
        encode_tdesc(w, va2d, 56, 0 /* buffer TYPE */, 8, 8, 0, 0, 0, 0, 0, identity);
        check("tdesc: TYPE 0 is not an image", devicex_xdesc_decode_tdesc(w, &t) == 0 &&
                  std::strstr(t.why, "not an image") != nullptr, t.why);
        const uint32_t bad_sel[4] = {0, 1, 2, 7};
        encode_tdesc(w, va2d, 56, T_2D, 8, 8, 0, 0, 0, 0, 0, bad_sel);
        check("tdesc: reserved DST_SEL is refused",
              devicex_xdesc_decode_tdesc(w, &t) == 0 && std::strstr(t.why, "DST_SEL") != nullptr,
              t.why);
    }

    /* ---- S# -------------------------------------------------------------- */
    {
        uint32_t s[4];
        devicex_xdesc_sdesc d = {};
        encode_sdesc(s, 2 /* clamp */, 1 /* linear */, 1, 1, 0, 0, 0, 0xC00 /* 12.0 */,
                     0, 2 /* opaque white */);
        bool ok = devicex_xdesc_decode_sdesc(s, &d) == 1;
        check("sdesc: decode succeeds", ok, d.why);
        check("sdesc: filter MIN_MAG_MIP_LINEAR",
              d.filter == (uint32_t)D3D12_FILTER_MIN_MAG_MIP_LINEAR,
              std::to_string(d.filter));
        check("sdesc: clamp U/V/W",
              d.address_u == (uint32_t)D3D12_TEXTURE_ADDRESS_MODE_CLAMP &&
                  d.address_v == (uint32_t)D3D12_TEXTURE_ADDRESS_MODE_CLAMP &&
                  d.address_w == (uint32_t)D3D12_TEXTURE_ADDRESS_MODE_CLAMP);
        check("sdesc: LOD 0..12", d.min_lod == 0.0f && d.max_lod == 12.0f,
              std::to_string(d.min_lod) + ".." + std::to_string(d.max_lod));
        check("sdesc: opaque-white border", d.border_color[0] == 1.0f &&
                  d.border_color[3] == 1.0f && d.border_color_type == 2);
        /* anisotropy + comparison + border black */
        encode_sdesc(s, 6 /* border */, 3 /* aniso linear */, 3, 1, 4 /* 16x */,
                     1 /* LESS */, 0, 0x800, 0, 1 /* opaque black */);
        ok = devicex_xdesc_decode_sdesc(s, &d) == 1 &&
             d.filter == (uint32_t)D3D12_FILTER_COMPARISON_ANISOTROPIC &&
             d.max_anisotropy == 16 &&
             d.comparison_func == (uint32_t)D3D12_COMPARISON_FUNC_LESS &&
             d.border_color[3] == 1.0f && d.border_color[0] == 0.0f;
        check("sdesc: anisotropic comparison filter", ok,
              std::to_string(d.filter) + " aniso=" + std::to_string(d.max_anisotropy) +
                  " cmp=" + std::to_string(d.comparison_func));
        /* LOD bias is a signed 14-bit 1/256 fixed point. */
        encode_sdesc(s, 2, 0, 0, 0, 0, 0, 0, 0x400, -256 /* -1.0 */, 0);
        ok = devicex_xdesc_decode_sdesc(s, &d) == 1 && d.mip_lod_bias == -1.0f;
        check("sdesc: signed LOD bias -1.0", ok, std::to_string(d.mip_lod_bias));
        /* MAX_LOD < MIN_LOD and border REGISTER are refused by name. */
        encode_sdesc(s, 2, 0, 0, 0, 0, 0, 0x800, 0x400, 0, 0);
        ok = devicex_xdesc_decode_sdesc(s, &d) == 0 && std::strstr(d.why, "MAX_LOD") != nullptr;
        check("sdesc: MAX_LOD < MIN_LOD is refused", ok, d.why);
        encode_sdesc(s, 2, 0, 0, 0, 0, 0, 0, 0x400, 0, 3 /* register */);
        ok = devicex_xdesc_decode_sdesc(s, &d) == 0 &&
             std::strstr(d.why, "BORDER_COLOR_TYPE") != nullptr;
        check("sdesc: border REGISTER is refused by name", ok, d.why);
    }
}

/* ---- end-to-end views through a shadow descriptor heap ------------------ */

static ID3D12Resource* descriptor_texture(ID3D12Device* device, UINT width, UINT height,
                                          UINT16 mips, UINT16 array, UINT samples,
                                          DXGI_FORMAT format, std::string& error)
{
    D3D12_HEAP_PROPERTIES heap = {};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = 1;
    heap.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = width;
    desc.Height = height;
    desc.DepthOrArraySize = array;
    desc.MipLevels = mips;
    desc.Format = format;
    desc.SampleDesc.Count = samples;
    desc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    desc.Flags = D3D12_RESOURCE_FLAG_NONE;
    ID3D12Resource* resource = nullptr;
    HRESULT hr = device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
                                                 D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 kIID_ID3D12Resource, (void**)&resource);
    if (FAILED(hr) || !resource) {
        error = "CreateCommittedResource(texture) " + hr_text(hr);
        return nullptr;
    }
    return resource;
}

static void descriptor_view_checks(ID3D12Device* raw)
{
    void* proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_DESC_SHADOW);
    ID3D12Device* pdev = (ID3D12Device*)proxy;
    check("descriptor: shadow proxy created", proxy != nullptr);
    if (!proxy) return;

    const uint32_t identity[4] = {0, 1, 2, 3};
    const uint64_t va_2d = 0x0000000200000000ull;
    const uint64_t va_arr = 0x0000000280000000ull;
    const uint64_t va_cube = 0x00000002C0000000ull;
    std::string error;

    ID3D12Resource* tex_2d = descriptor_texture(raw, 64, 64, 4, 1, 1,
                                                DXGI_FORMAT_R8G8B8A8_UNORM, error);
    ID3D12Resource* tex_arr = descriptor_texture(raw, 64, 64, 1, 4, 1,
                                                 DXGI_FORMAT_R8G8B8A8_UNORM, error);
    ID3D12Resource* tex_cube = descriptor_texture(raw, 64, 64, 3, 6, 1,
                                                  DXGI_FORMAT_R8G8B8A8_UNORM, error);
    check("descriptor: 2D/2D_ARRAY/CUBE resources", tex_2d && tex_arr && tex_cube, error);
    if (tex_2d) devicex_xdesc_register_texture(va_2d, tex_2d);
    if (tex_arr) devicex_xdesc_register_texture(va_arr, tex_arr);
    if (tex_cube) devicex_xdesc_register_texture(va_cube, tex_cube);

    /* ---- three T# SRVs in one CBV_SRV_UAV shadow heap ------------------- */
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 4;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        HRESULT hr = pdev->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
        check("descriptor: T# shadow heap", SUCCEEDED(hr) && heap != nullptr, hr_text(hr));
        if (heap && tex_2d && tex_arr && tex_cube) {
            UINT64 sentinel = 0;
            UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
            uint32_t w[8];
            devicex_xdesc_stats before, after;
            clear_info(raw);

            encode_tdesc(w, va_2d, 56, T_2D, 64, 64, 1, 3, 0, 0, 5, identity);
            std::memcpy((void*)(uintptr_t)cpu, w, 32);
            encode_tdesc(w, va_arr, 56, T_2D_ARRAY, 64, 64, 0, 0, 1, 3, 5, identity);
            std::memcpy((void*)(uintptr_t)(cpu + 32), w, 32);
            encode_tdesc(w, va_cube, 56, T_CUBE, 64, 64, 0, 2, 0, 5, 5, identity);
            std::memcpy((void*)(uintptr_t)(cpu + 64), w, 32);

            devicex_xdesc_get_stats(&before);
            devicex_xdesc_bind_range(cpu, 3, D3D12_DESCRIPTOR_RANGE_TYPE_SRV);
            devicex_xdesc_flush(nullptr, 0);
            devicex_xdesc_get_stats(&after);
            check("descriptor: 2D + 2D_ARRAY + CUBE T# decoded to SRVs",
                  after.decoded_image - before.decoded_image == 3,
                  std::to_string(after.decoded_image - before.decoded_image));
            check("descriptor: no T# was refused",
                  after.decode_refused == before.decode_refused,
                  std::to_string(after.decode_refused - before.decode_refused));
            check("descriptor: three native SRV writes",
                  after.decoded_srv - before.decoded_srv == 3,
                  std::to_string(after.decoded_srv - before.decoded_srv));

            /* A T# whose base address names no registered texture is a null
             * view, never an invalid view. */
            devicex_xdesc_get_stats(&before);
            encode_tdesc(w, 0x0000000300000000ull, 56, T_2D, 64, 64, 0, 0, 0, 0, 0,
                         identity);
            std::memcpy((void*)(uintptr_t)(cpu + 96), w, 32);
            devicex_xdesc_bind_range(cpu + 96, 1, D3D12_DESCRIPTOR_RANGE_TYPE_SRV);
            devicex_xdesc_flush(nullptr, 0);
            devicex_xdesc_get_stats(&after);
            check("descriptor: unregistered T# base is a null view",
                  after.decode_refused == before.decode_refused + 1 &&
                      after.decoded_image == before.decoded_image,
                  std::to_string(after.decode_refused - before.decode_refused));

            {
                UINT t_errors = info_errors(raw);
                check("descriptor: zero debug-layer errors for the T# views",
                      t_errors == 0, std::to_string(t_errors));
            }
            heap->Release();
        }
    }

    /* ---- one S# in a sampler shadow heap ------------------------------- */
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
        hd.NumDescriptors = 2;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        HRESULT hr = pdev->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
        check("descriptor: S# shadow heap", SUCCEEDED(hr) && heap != nullptr, hr_text(hr));
        if (heap) {
            UINT64 sentinel = 0;
            UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
            uint32_t s[4];
            devicex_xdesc_stats before, after;
            clear_info(raw);
            /* clamp, bilinear, mip linear, 12.0 max LOD, opaque white border */
            encode_sdesc(s, 2, 1, 1, 1, 0, 0, 0, 0xC00, 0, 2);
            std::memcpy((void*)(uintptr_t)cpu, s, 16);
            devicex_xdesc_get_stats(&before);
            devicex_xdesc_bind_range(cpu, 1, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER);
            devicex_xdesc_flush(nullptr, 0);
            devicex_xdesc_get_stats(&after);
            check("descriptor: S# decoded to a native sampler",
                  after.decoded_sampler - before.decoded_sampler == 1,
                  std::to_string(after.decoded_sampler - before.decoded_sampler));
            {
                UINT s_errors = info_errors(raw);
                check("descriptor: zero debug-layer errors for the S#",
                      s_errors == 0, std::to_string(s_errors));
            }

            /* border REGISTER is refused: a null sampler, still no error. */
            devicex_xdesc_get_stats(&before);
            encode_sdesc(s, 2, 1, 1, 1, 0, 0, 0, 0xC00, 0, 3);
            std::memcpy((void*)(uintptr_t)cpu, s, 16);
            devicex_xdesc_bind_range(cpu, 1, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER);
            devicex_xdesc_flush(nullptr, 0);
            devicex_xdesc_get_stats(&after);
            check("descriptor: border-REGISTER S# is refused by name",
                  after.decode_refused == before.decode_refused + 1 &&
                      after.decoded_sampler == before.decoded_sampler,
                  std::to_string(after.decode_refused - before.decode_refused));
            {
                UINT r_errors = info_errors(raw);
                check("descriptor: zero debug-layer errors after the refused S#",
                      r_errors == 0, std::to_string(r_errors));
            }
            heap->Release();
        }
    }

    if (tex_2d) devicex_xdesc_unregister(va_2d);
    if (tex_arr) devicex_xdesc_unregister(va_arr);
    if (tex_cube) devicex_xdesc_unregister(va_cube);
    if (tex_2d) tex_2d->Release();
    if (tex_arr) tex_arr->Release();
    if (tex_cube) tex_cube->Release();
    devicex_proxy_destroy(proxy);
}

static void run_descriptor_checks(ID3D12Device* raw)
{
    const int start = g_checks;
    descriptor_decode_checks();
    descriptor_view_checks(raw);
    g_descriptor_checks_count = g_checks - start;
    std::printf("  -- public GFX10 T#/S# descriptor checks: %d --\n",
                g_descriptor_checks_count);
}
