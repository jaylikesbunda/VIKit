/* logical_checks.inc -- the host-side Space 0..8 logical-HLSL binder
 * (included by test_devicex_proxy.cpp, after trace_checks.inc).
 *
 * Proves, against a real PC device on the RTX 3060 and on WARP:
 *
 *   - the unified root signature: 12 descriptor tables, 9 unbounded ranges
 *     (spaces 0..6 plus two sampler tables) and a 4 MiB %va_map page table,
 *     created by the binder and accepted by the driver;
 *   - %va_map / %va_heap: a published guest VA page resolves to the expected
 *     %va_heap dword, a 4 MiB-aligned hit and an unmapped miss (the zero
 *     fallback) are both read back from the GPU exactly;
 *   - %user_data: s0..s31 and the four scalars arrive verbatim;
 *   - %desc_map + spaces 0..6: a decoded devicex_xdesc T# is turned into an
 *     SRV in its space/register, its %desc_map entry carries the bindless
 *     index, and the shader samples the right texture through it;
 *   - missing-resource refusal: a T# whose base names nothing registered is
 *     refused (index 0), counted, and the probe reads the fallback;
 *   - sc_cache_fill_devicex -> PSO: a meta flagged LOGICAL_HLSL publishes
 *     DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL, and the proxy creates the PSO with
 *     the binder's root signature (recorded in the PSO record and in
 *     devicex_stats.logical_psos);
 *   - one real `--logical-hlsl` translated compute shader executes end to end
 *     with live %va_map / %va_heap reads (a local cache artifact; reported
 *     "skipped" when it was not embedded at build time).
 *
 * The probe shader (tests/shaders/logical_probe.hlsl) declares exactly the
 * translator's ABI and re-implements its two probe algorithms, so every value
 * below is an exact comparison, not a tolerance.
 */

#include <string>
#include <vector>

#include "devicex/devicex_logical.h"
#include "shaders/logical_probe_dxil.h"
#include "shaders/logical_translated_dxil.h"

namespace {

constexpr uint64_t kConsoleTexA = 0x10000000ull;
constexpr uint64_t kConsoleTexB = 0x10010000ull;
constexpr uint64_t kConsoleTexC = 0x10020000ull;
constexpr uint64_t kConsoleTexMissing = 0x1FF00000ull;
constexpr uint64_t kVaDummy = 0x40000000ull;   /* page slot 0 -> heap dword 0 */
constexpr uint64_t kVaMapped = 0x50000000ull;  /* page slot 1 -> dword 1048576 */
constexpr uint64_t kVaUnmapped = 0x60000000ull;
constexpr uint32_t kTexW = 64;
constexpr uint32_t kTexH = 64;
constexpr uint32_t kResult = 1024u;

/* SQ_IMG_RSRC_WORD0..7 for a 2-D RGBA8_UNORM surface (public GFX10 layout). */
void logical_tdesc(uint64_t base_va, uint32_t width, uint32_t height, uint32_t words[8])
{
    const uint32_t width_m1 = width - 1u;
    const uint32_t height_m1 = height - 1u;
    words[0] = (uint32_t)(base_va & 0xFFFFFFFFull);
    words[1] = (uint32_t)((base_va >> 32) & 0xFFull)      /* BASE_ADDRESS_HI */
             | (0u << 8)                                   /* MIN_LOD */
             | (56u << 20)                                 /* IMG_FORMAT RGBA8_UNORM */
             | ((width_m1 & 3u) << 30);                    /* WIDTH_LO */
    words[2] = ((width_m1 >> 2) & 0xFFFu)                  /* WIDTH_HI */
             | (height_m1 << 14)                           /* HEIGHT */
             | (0u << 31);                                 /* RESOURCE_LEVEL */
    words[3] = 0u                                          /* DST_SEL_X */
             | (1u << 3)                                   /* DST_SEL_Y */
             | (2u << 6)                                   /* DST_SEL_Z */
             | (3u << 9)                                   /* DST_SEL_W */
             | (0u << 12)                                  /* BASE_LEVEL */
             | (0u << 16)                                  /* LAST_LEVEL */
             | (0u << 20)                                  /* SW_MODE SW_LINEAR */
             | (0u << 25)                                  /* BC_SWIZZLE */
             | (9u << 28);                                 /* TYPE SQ_RSRC_IMG_2D */
    words[4] = 0u                                          /* DEPTH */
             | (0u << 16);                                 /* BASE_ARRAY */
    words[5] = words[6] = words[7] = 0u;
}

/* SQ_IMG_SAMP_WORD0..3: point sampling, clamp, no comparison. */
void logical_sdesc(uint32_t words[4])
{
    words[0] = 2u            /* CLAMP_LAST_TEXEL u/v/w */
             | (0u << 9)     /* MAX_ANISO_RATIO */
             | (0u << 12)    /* COMPARE */
             | (0u << 29);   /* FILTER_MODE */
    words[1] = 0u | (0xFFFu << 12);   /* MIN_LOD 0, MAX_LOD 4095/256 */
    words[2] = (0u << 20) | (0u << 22) | (0u << 24) | (0u << 26); /* POINT */
    words[3] = 0u << 30;              /* BORDER_COLOR_TYPE TRANS_BLACK */
}

bool logical_make_texture(ID3D12Device* device, uint32_t colour,
                          ID3D12Resource** out, std::string& error)
{
    *out = nullptr;
    D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
    D3D12_RESOURCE_DESC desc = tex_desc(kTexW, kTexH, 0, D3D12_RESOURCE_FLAG_NONE);
    ID3D12Resource* tex = nullptr;
    HRESULT hr = device->CreateCommittedResource(
        &hp, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
        kIID_ID3D12Resource, (void**)&tex);
    if (FAILED(hr) || !tex) {
        error = "CreateCommittedResource(texture) " + hr_text(hr);
        return false;
    }
    std::vector<uint32_t> pixels((size_t)kTexW * kTexH, colour);
    std::vector<uint32_t> back;
    if (!texture_roundtrip(device, tex, kTexW, kTexH, pixels, back) || back != pixels) {
        error = "texture upload/readback mismatch";
        tex->Release();
        return false;
    }
    *out = tex;
    return true;
}

uint32_t logical_read_result(const void* heap, uint32_t index)
{
    return ((const uint32_t*)heap)[kResult + index];
}

/* Record one compute dispatch of the substituted PSO with the binder's tables
 * and wait for it. */
bool logical_dispatch(ID3D12Device* device, devicex_logical_binder* binder,
                      ID3D12PipelineState* pso, uint32_t groups, std::string& error)
{
    Exec ex;
    if (!ex.init(device)) {
        error = "dispatch: Exec::init failed";
        return false;
    }
    ex.list->SetPipelineState(pso);
    HRESULT hr = devicex_logical_bind(binder, ex.list, 0 /* compute */);
    if (FAILED(hr)) {
        error = "dispatch: devicex_logical_bind failed " + hr_text(hr);
        return false;
    }
    ex.list->Dispatch(groups, 1, 1);
    if (!ex.run()) {
        error = "dispatch: fence did not signal";
        return false;
    }
    return true;
}

} // namespace

static void run_logical_checks(ID3D12Device* device, bool warp)
{
    const char* backend = warp ? "warp" : "rtx";
    std::string error;

    /* ---- 1. the binder and its unified root signature ------------------ */
    devicex_logical_binder* binder = nullptr;
    {
        HRESULT removed = device->GetDeviceRemovedReason();
        check("logical: the shared device is not removed before the binder",
              removed == S_OK, hr_text(removed));
        /* The GPU default is 256 MiB (64 page slots); WARP and this test use the
         * 16 MiB override so the window does not hold a quarter of a gigabyte. */
        uint32_t expected_default = warp ? DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES
                                         : DEVICEX_LOGICAL_VA_HEAP_DEFAULT_BYTES;
        check("logical: the %va_heap default is 256 MiB on a GPU, 16 MiB on WARP",
              devicex_logical_default_va_heap_bytes(device) == expected_default,
              std::to_string(devicex_logical_default_va_heap_bytes(device)) + " vs " +
                  std::to_string(expected_default));
        devicex_logical_desc binder_desc = {};
        binder_desc.struct_size = sizeof(binder_desc);
        binder_desc.version = DEVICEX_LOGICAL_DESC_VERSION;
        binder_desc.va_heap_bytes = DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES;  /* 16 MiB */
        HRESULT hr = devicex_logical_create(device, &binder_desc, &binder);
        check("logical: binder created", SUCCEEDED(hr) && binder != nullptr, hr_text(hr));
        if (!binder) return;
    }
    {
        devicex_logical_stats st = {};
        st.struct_size = sizeof(st);
        bool have = devicex_logical_get_stats(binder, &st) != 0;
        check("logical: root signature has 58 parameters and 9 unbounded ranges",
              have && st.root_parameters == 58 && st.unbounded_ranges == 9,
              have ? (std::to_string(st.root_parameters) + " params, " +
                      std::to_string(st.unbounded_ranges) + " unbounded")
                   : "no stats");
        check("logical: root signature costs 58 of the 64 DWORDs",
              have && st.root_signature_dwords == 58,
              have ? std::to_string(st.root_signature_dwords) : "no stats");
        check("logical: %va_map is a 4 MiB page table (mask 2^18-1)",
              have && st.va_map_bytes == 4u * 1024u * 1024u + 4u &&
              devicex_logical_va_map_entries(binder) == 262144u &&
              ((const uint32_t*)devicex_logical_va_map_ptr(binder))[0] == 262143u,
              have ? std::to_string(st.va_map_bytes) : "no stats");
        check("logical: the 16 MiB override sizes %va_heap (4 pages of 4 MiB)",
              have && st.va_heap_bytes == DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES &&
              devicex_logical_va_heap_bytes(binder) == DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES);
        check("logical: %desc_map is a 16k-entry hash table",
              have && devicex_logical_desc_map_entries(binder) == 16384u &&
              ((const uint32_t*)devicex_logical_desc_map_ptr(binder))[0] == 16383u);
        check("logical: the root signature object exists",
              devicex_logical_root_signature(binder) != nullptr);
    }

    /* ---- 1b. shared %va_heap pool (the 8 MiB per-draw snapshot size) ---- */
    {
        _putenv_s("DEVICEX_LOGICAL_POOL_MB", "64");
        devicex_logical_desc pool_desc = {};
        pool_desc.struct_size = sizeof(pool_desc);
        pool_desc.version = DEVICEX_LOGICAL_DESC_VERSION;
        pool_desc.va_heap_bytes = 2u * DEVICEX_LOGICAL_PAGE_BYTES;
        devicex_logical_binder* p1 = nullptr;
        devicex_logical_binder* p2 = nullptr;
        HRESULT h1 = devicex_logical_create(device, &pool_desc, &p1);
        HRESULT h2 = devicex_logical_create(device, &pool_desc, &p2);
        bool shared = SUCCEEDED(h1) && SUCCEEDED(h2) && p1 && p2 &&
                      devicex_logical_va_heap_ptr(p1) == devicex_logical_va_heap_ptr(p2) &&
                      devicex_logical_va_heap_bytes(p1) >= 2u * DEVICEX_LOGICAL_PAGE_BYTES;
        check("logical.pool: two 8 MiB snapshot binders share one %va_heap", shared,
              std::string(hr_text(h1)) + "/" + hr_text(h2));
        if (p1 && p2) {
            devicex_logical_va_range range;
            range.va = 0x40000000ull;
            range.size = DEVICEX_LOGICAL_PAGE_BYTES;
            int ok1 = devicex_logical_va_publish(p1, &range, 1) == 1;
            int ok2 = devicex_logical_va_publish(p2, &range, 1) == 1;
            uint64_t o1 = devicex_logical_va_heap_offset(p1, range.va);
            uint64_t o2 = devicex_logical_va_heap_offset(p2, range.va);
            check("logical.pool: a guest page leases a heap slot", ok1 && o1 != ~0ull,
                  std::to_string((unsigned long long)o1));
            check("logical.pool: the same guest page dedupes across binders",
                  ok2 && o1 == o2,
                  std::to_string((unsigned long long)o1) + "/" +
                      std::to_string((unsigned long long)o2));
            devicex_logical_va_clear(p1);
            check("logical.pool: clearing one binder leaves the other's lease",
                  devicex_logical_va_heap_offset(p2, range.va) == o2);
            devicex_logical_va_clear(p2);
        }
        if (p1) devicex_logical_destroy(p1);
        if (p2) devicex_logical_destroy(p2);
        _putenv_s("DEVICEX_LOGICAL_POOL_MB", "");
    }

    /* Optional 2,048-draw offline stress: one binder per draw, all sharing the
     * same guest page so the pool lease table is exercised at the list cap.
     * Opt-in because a full-size staging buffer per slot is still per-slot. */
    if (getenv("DEVICEX_STRESS_2048")) {
        _putenv_s("DEVICEX_LOGICAL_POOL_MB", "64");
        devicex_logical_desc sd = {};
        sd.struct_size = sizeof(sd);
        sd.version = DEVICEX_LOGICAL_DESC_VERSION;
        sd.va_heap_bytes = 2u * DEVICEX_LOGICAL_PAGE_BYTES;
        sd.va_map_bytes = 4096u;
        sd.desc_map_bytes = 4096u;
        sd.user_bytes = 256u;
        const uint32_t kStress = 2048u;
        devicex_logical_binder** many =
            (devicex_logical_binder**)calloc(kStress, sizeof(*many));
        uint32_t made = 0;
        if (many) {
            for (uint32_t i = 0; i < kStress; i++) {
                HRESULT chr = devicex_logical_create(device, &sd, &many[i]);
                if (FAILED(chr)) {
                    std::fprintf(stderr, "stress2048: create[%u] HRESULT=0x%08lX\n",
                                 i, (unsigned long)chr);
                    break;
                }
                made++;
            }
        }
        check("stress2048: created one binder per draw", made == kStress,
              std::to_string(made) + "/" + std::to_string(kStress));
        if (made == kStress) {
            devicex_logical_va_range range;
            range.va = 0x60000000ull;
            range.size = DEVICEX_LOGICAL_PAGE_BYTES;
            uint64_t first = ~0ull, same = 0;
            for (uint32_t i = 0; i < kStress; i++) {
                if (devicex_logical_va_publish(many[i], &range, 1) != 1) continue;
                uint64_t off = devicex_logical_va_heap_offset(many[i], range.va);
                if (i == 0) first = off;
                if (off != ~0ull && off == first) same++;
            }
            check("stress2048: one guest page leases once across 2,048 binders",
                  same == kStress,
                  std::to_string((unsigned long long)first) + " x" +
                      std::to_string(same));
            for (uint32_t i = 0; i < kStress; i++) devicex_logical_va_clear(many[i]);
        }
        for (uint32_t i = 0; i < made; i++) devicex_logical_destroy(many[i]);
        free(many);
        _putenv_s("DEVICEX_LOGICAL_POOL_MB", "");
    }

    /* ---- 2. textures + T#/S# decode -> SRV + %desc_map ----------------- */
    ID3D12Resource* tex_a = nullptr;
    ID3D12Resource* tex_b = nullptr;
    ID3D12Resource* tex_c = nullptr;
    uint32_t tdesc_a[8], tdesc_b[8], tdesc_c[8], tdesc_missing[8], sdesc[4];
    uint32_t index_a = 0, index_b = 0, index_c = 0, index_missing = 0;
    {
        bool ok = logical_make_texture(device, 0xFF3F2010u, &tex_a, error) &&
                  logical_make_texture(device, 0xFF807F40u, &tex_b, error) &&
                  logical_make_texture(device, 0xFFFFC080u, &tex_c, error);
        check("logical: three 64x64 RGBA8 textures uploaded", ok, error);
        if (!ok) goto done;
        devicex_xdesc_register_texture(kConsoleTexA, tex_a);
        devicex_xdesc_register_texture(kConsoleTexB, tex_b);
        devicex_xdesc_register_texture(kConsoleTexC, tex_c);
        logical_tdesc(kConsoleTexA, kTexW, kTexH, tdesc_a);
        logical_tdesc(kConsoleTexB, kTexW, kTexH, tdesc_b);
        logical_tdesc(kConsoleTexC, kTexW, kTexH, tdesc_c);
        logical_tdesc(kConsoleTexMissing, kTexW, kTexH, tdesc_missing);
        logical_sdesc(sdesc);
    }
    {
        devicex_xdesc_tdesc t = {};
        devicex_xdesc_sdesc s = {};
        check("logical: authored T# decodes (2D, RGBA8, 64x64, SW_LINEAR)",
              devicex_xdesc_decode_tdesc(tdesc_c, &t) == 1 && t.type == 9 &&
              t.dxgi_format == (int32_t)DXGI_FORMAT_R8G8B8A8_UNORM &&
              t.width == kTexW && t.height == kTexH && t.base_va == kConsoleTexC,
              t.why);
        check("logical: authored S# decodes", devicex_xdesc_decode_sdesc(sdesc, &s) == 1, s.why);
    }
    {
        char why[160] = {0};
        check("logical: S# published into the space-0 sampler table",
              devicex_logical_publish_sdesc(binder, 0, 1, sdesc, why, sizeof(why)) == 1,
              why);
        why[0] = '\0';
        index_a = devicex_logical_publish_tdesc(binder, 0, 1, tdesc_a, why, sizeof(why));
        check("logical: T# published at t1 space0 -> bindless index 1", index_a == 1, why);
        why[0] = '\0';
        index_b = devicex_logical_publish_tdesc(binder, 0, 2, tdesc_b, why, sizeof(why));
        check("logical: T# published at t2 space0 -> bindless index 2", index_b == 2, why);
        why[0] = '\0';
        index_c = devicex_logical_publish_tdesc(binder, 0, 3, tdesc_c, why, sizeof(why));
        check("logical: T# published at t3 space0 -> bindless index 3", index_c == 3, why);
        why[0] = '\0';
        index_missing = devicex_logical_publish_tdesc(binder, 0, 4, tdesc_missing, why,
                                                      sizeof(why));
        check("logical: a T# whose base names nothing registered is refused (index 0)",
              index_missing == 0 && std::strstr(why, "missing resource") != nullptr, why);
        why[0] = '\0';
        check("logical: a T# in a space outside the root signature is refused",
              devicex_logical_publish_tdesc(binder, 19, 0, tdesc_c, why, sizeof(why)) == 0 &&
              why[0] != '\0', why);
    }
    {
        devicex_logical_stats st = {};
        st.struct_size = sizeof(st);
        devicex_logical_get_stats(binder, &st);
        check("logical: three SRVs, one sampler and three %desc_map entries",
              st.images_created == 3 && st.samplers_created == 1 && st.desc_entries == 3,
              std::to_string(st.images_created) + "/" +
                  std::to_string(st.samplers_created) + "/" +
                  std::to_string(st.desc_entries));
        check("logical: the refused descriptor is counted, not guessed",
              st.desc_refusals == 2, std::to_string(st.desc_refusals));
    }

    /* ---- 2b. a second unbounded space gets its own table -------------- */
    {
        devicex_logical_stats before = {};
        before.struct_size = sizeof(before);
        devicex_logical_get_stats(binder, &before);
        char why[160] = {0};
        /* Space 1 is %images_arr at t3; its bindless index is 3 - 3 = 0, i.e.
         * the array has its own index space, which is what the unbounded
         * per-space tables exist for. */
        uint32_t index = devicex_logical_publish_tdesc(binder, 1, 3, tdesc_c, why,
                                                       sizeof(why));
        devicex_logical_stats after = {};
        after.struct_size = sizeof(after);
        devicex_logical_get_stats(binder, &after);
        check("logical: space 1 t3 publishes into its own unbounded table",
              index == 0 && why[0] == ' ' &&
              after.images_created == before.images_created + 1,
              why);
        check("logical: the space-1 publish added its own %desc_map entry",
              after.desc_entries == before.desc_entries + 1,
              std::to_string(before.desc_entries) + " -> " +
                  std::to_string(after.desc_entries));
    }

    /* ---- 3. %va_map: page table publish -------------------------------- */
    {
        devicex_logical_va_range ranges[2] = {
            {kVaDummy, 1ull << 22},
            {kVaMapped, 1ull << 22},
        };
        int32_t pages = devicex_logical_va_publish(binder, ranges, 2);
        check("logical: two guest VA pages published into %va_map", pages == 2,
              std::to_string(pages));
        uint32_t* heap = (uint32_t*)devicex_logical_va_heap_ptr(binder);
        /* Seed the two heap pages with a recognisable pattern. */
        for (uint32_t i = 0; i < 1024u; i++) {
            heap[i] = 0xA5A50000u + i;                              /* page slot 0 */
            heap[1048576u + i] = 0x5A5A0000u + i;                    /* page slot 1 */
        }
        heap[1048576u + 16u] = 0x5A5A5A5Au;   /* the dword the probe will read */
        heap[0] = 0xDEADBEEFu;                /* the fallback the miss will read */
        /* Commit only the seeded windows: a full 16 MiB heap does not fit the
         * binder's staging buffer, and the live path always marks its ranges. */
        devicex_logical_va_heap_mark(binder, 0, 4096u);
        devicex_logical_va_heap_mark(binder, 4u * 1024u * 1024u, 4096u);
        check("logical: %va_heap commit", SUCCEEDED(devicex_logical_va_heap_commit(binder)));
    }

    /* ---- 3b. the ninth page in a probe bucket warns and is refused ------ */
    {
        /* An 8-entry %va_map has one probe bucket: eight pages fill all eight
         * slots, so a ninth page cannot be placed.  This is the documented
         * "ninth page in a bucket" limit; the binder must refuse it, count it,
         * and raise the warning the proxy turns into a trace.jsonl line. */
        devicex_logical_binder* small = nullptr;
        devicex_logical_desc small_desc = {};
        small_desc.struct_size = sizeof(small_desc);
        small_desc.version = DEVICEX_LOGICAL_DESC_VERSION;
        small_desc.va_map_bytes = 4u + 16u * 8u;            /* 8 entries, mask 7 */
        small_desc.va_heap_bytes = 10u * 4u * 1024u * 1024u; /* room for 10 pages */
        HRESULT hr = devicex_logical_create(device, &small_desc, &small);
        check("logical: an 8-entry %va_map binder created", SUCCEEDED(hr) && small,
              hr_text(hr));
        if (small) {
            static int warn_count;
            static char warn_event[64];
            static char warn_detail[256];
            warn_count = 0;
            warn_event[0] = '\0';
            warn_detail[0] = '\0';
            devicex_logical_set_warn_sink(
                small,
                [](void* user, const char* event, const char* detail) {
                    (void)user;
                    warn_count++;
                    std::snprintf(warn_event, sizeof(warn_event), "%s", event ? event : "");
                    std::snprintf(warn_detail, sizeof(warn_detail), "%s",
                                  detail ? detail : "");
                },
                nullptr);
            devicex_logical_va_range ranges[9];
            for (uint32_t i = 0; i < 9u; i++) {
                ranges[i].va = 0x40000000ull + (uint64_t)i * (1ull << 22);
                ranges[i].size = 1ull << 22;
            }
            int32_t published = devicex_logical_va_publish(small, ranges, 9);
            devicex_logical_stats st = {};
            st.struct_size = sizeof(st);
            devicex_logical_get_stats(small, &st);
            check("logical: eight pages fill the bucket, the ninth is refused (-1)",
                  published == -1 && st.pages_published == 8u &&
                      st.page_collisions == 1u,
                  std::to_string(published) + " published=" +
                      std::to_string(st.pages_published) + " collisions=" +
                      std::to_string(st.page_collisions));
            check("logical: the ninth-page refusal raises logical.va_map.bucket_full",
                  warn_count == 1 &&
                      std::strcmp(warn_event, "logical.va_map.bucket_full") == 0 &&
                      std::strstr(warn_detail, "bucket full") != nullptr,
                  std::string(warn_event) + " x" + std::to_string(warn_count));
            devicex_logical_destroy(small);
        }
    }

    /* ---- 4. %user_data -------------------------------------------------- */
    {
        uint32_t user[36] = {0};
        for (uint32_t i = 0; i < 8u; i++) user[i] = tdesc_c[i];   /* the T# the probe looks up */
        for (uint32_t i = 8u; i < 32u; i++) user[i] = i * 7u + 3u;
        user[32] = (uint32_t)((kVaMapped + 0x40ull) & 0xFFFFFFFFull);  /* base_lo */
        user[33] = (uint32_t)((kVaMapped + 0x40ull) >> 32);            /* base_hi */
        user[34] = (uint32_t)(kVaUnmapped & 0xFFFFFFFFull);            /* code_lo */
        user[35] = (uint32_t)(kVaUnmapped >> 32);                      /* code_hi */
        HRESULT hr = devicex_logical_user_data(binder, user, 36);
        check("logical: %user_data s0..s31 + 4 scalars uploaded", SUCCEEDED(hr), hr_text(hr));
    }
    {
        HRESULT hr = devicex_logical_tables_commit(binder);
        check("logical: %va_map / %desc_map / %user_data committed", SUCCEEDED(hr),
              hr_text(hr));
    }

    /* ---- 5. PSO from the shader cache, with the logical root signature -- */
    {
        void* proxy = nullptr;
        devicex_config config = {};
        config.struct_size = sizeof(config);
        config.version = DEVICEX_CONFIG_VERSION;
        config.flags = DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_LOGICAL_HLSL |
                       DEVICEX_FLAG_IGNORE_ENV;
        HRESULT hr = devicex_proxy_create(device, &config, &proxy);
        check("logical: proxy with DEVICEX_FLAG_LOGICAL_HLSL created",
              SUCCEEDED(hr) && proxy, hr_text(hr));
        if (!proxy) goto done;
        devicex_logical_binder* proxy_binder = nullptr;
        check("logical: the proxy exposes its own binder",
              devicex_proxy_logical_binder(proxy, &proxy_binder) == 1 &&
              proxy_binder != nullptr);
        void* proxy_root = nullptr;
        check("logical: the proxy reports the logical root signature",
              devicex_proxy_logical_root_signature_get(proxy, &proxy_root) == 1 &&
              proxy_root != nullptr);

        /* The authored probe DXIL is what the cache holds; the shipped blob is
         * a container the proxy cannot consume, so it is substituted. */
        std::vector<uint8_t> shipped = make_accc_container();
        uint64_t hash = devicex_shader_hash(shipped.data(), shipped.size());
        devicex_dxil_cache_entry entry = {};
        entry.shader_hash = hash;
        entry.replacement = kLogicalProbeDxil;
        entry.replacement_size = kLogicalProbeDxilSize;
        entry.label = "authored --logical-hlsl ABI probe (test)";
        entry.flags = DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL;
        check("logical: logical-HLSL cache entry installed",
              devicex_proxy_set_dxil_cache(proxy, &entry, 1) == 1);

        D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
        pd.pRootSignature = (ID3D12RootSignature*)0x1;   /* replaced by the proxy */
        pd.CS.pShaderBytecode = shipped.data();
        pd.CS.BytecodeLength = shipped.size();
        ID3D12PipelineState* pso = nullptr;
        hr = ((Slot1F0Fn)slot_of(proxy, 62))(proxy, &pd, nullptr, nullptr,
                                             &kIID_ID3D12PipelineState, (void**)&pso);
        check("logical: the substituted PSO is created with the logical signature",
              SUCCEEDED(hr) && pso != nullptr, hr_text(hr));
        {
            uint32_t count = devicex_proxy_pso_count(proxy);
            devicex_pso_record rec = {};
            rec.struct_size = sizeof(rec);
            bool have = count >= 1 && devicex_proxy_pso_get(proxy, count - 1, &rec);
            devicex_stats st = {};
            st.struct_size = sizeof(devicex_stats);
            devicex_proxy_get_stats(proxy, &st);
            check("logical: the PSO record marks the logical root signature",
                  have && rec.cache_hit == 1 && rec.logical_hlsl == 1, have ? rec.stage : "");
            check("logical: devicex_stats.logical_psos counts it", st.logical_psos == 1,
                  std::to_string(st.logical_psos));
        }

        /* ---- 6. dispatch it: live %va_map / %va_heap / %desc_map -------- */
        if (pso) {
            bool ran = logical_dispatch(device, binder, pso, 1, error);
            std::string dispatch_name =
                std::string("logical: probe dispatch completed on the ") + backend +
                " adapter";
            check(dispatch_name.c_str(), ran, error);
            HRESULT rb = devicex_logical_va_heap_readback(binder);
            check("logical: %va_heap readback", SUCCEEDED(rb), hr_text(rb));
            if (ran && SUCCEEDED(rb)) {
                const void* heap = devicex_logical_va_heap_ptr(binder);
                uint32_t expect_sum = 0;
                for (uint32_t i = 0; i < 8u; i++) expect_sum += tdesc_c[i];
                for (uint32_t i = 8u; i < 32u; i++) expect_sum += i * 7u + 3u;
                check("logical: %user_data s0..s31 read verbatim by the shader",
                      logical_read_result(heap, 0) == expect_sum,
                      std::to_string(logical_read_result(heap, 0)) + " vs " +
                          std::to_string(expect_sum));
                check("logical: %user_data scalars read verbatim",
                      logical_read_result(heap, 1) ==
                              (uint32_t)((kVaMapped + 0x40ull) & 0xFFFFFFFFull) &&
                      logical_read_result(heap, 2) == (uint32_t)((kVaMapped + 0x40ull) >> 32) &&
                      logical_read_result(heap, 3) ==
                              (uint32_t)(kVaUnmapped & 0xFFFFFFFFull) &&
                      logical_read_result(heap, 4) == (uint32_t)(kVaUnmapped >> 32));
                check("logical: %va_map hit resolves to the expected %va_heap dword",
                      logical_read_result(heap, 5) == 1048576u + 16u,
                      std::to_string(logical_read_result(heap, 5)));
                check("logical: the hit reads the live %va_heap page",
                      logical_read_result(heap, 6) == 0x5A5A5A5Au,
                      std::to_string(logical_read_result(heap, 6)));
                check("logical: an unmapped page resolves to the zero fallback",
                      logical_read_result(heap, 7) == 0u &&
                      logical_read_result(heap, 8) == 0xDEADBEEFu,
                      std::to_string(logical_read_result(heap, 7)) + "/" +
                          std::to_string(logical_read_result(heap, 8)));
                check("logical: %desc_map resolves the T# to bindless index 3",
                      logical_read_result(heap, 9) == 3u,
                      std::to_string(logical_read_result(heap, 9)));
                check("logical: the sampled texel is the t3 texture's colour",
                      logical_read_result(heap, 10) == 0x3F008081u &&  /* 128/255 */
                      logical_read_result(heap, 11) == 0x3F40C0C1u &&  /* 192/255 */
                      logical_read_result(heap, 12) == 0x3F800000u &&  /* 255/255 */
                      logical_read_result(heap, 13) == 0x3F800000u,    /* 255/255 */
                      std::to_string(logical_read_result(heap, 10)) + "," +
                          std::to_string(logical_read_result(heap, 11)) + "," +
                          std::to_string(logical_read_result(heap, 12)) + "," +
                          std::to_string(logical_read_result(heap, 13)));
                check("logical: the shader sees the live %va_map / %desc_map masks",
                      logical_read_result(heap, 14) == 262143u &&
                      logical_read_result(heap, 15) == 16383u,
                      std::to_string(logical_read_result(heap, 14)) + "/" +
                          std::to_string(logical_read_result(heap, 15)));
            }
        }

        /* ---- 7. a second dispatch on the t1 texture --------------------- */
        if (pso) {
            uint32_t user[36] = {0};
            for (uint32_t i = 0; i < 8u; i++) user[i] = tdesc_a[i];
            for (uint32_t i = 8u; i < 32u; i++) user[i] = i * 7u + 3u;
            user[32] = (uint32_t)((kVaMapped + 0x40ull) & 0xFFFFFFFFull);
            user[33] = (uint32_t)((kVaMapped + 0x40ull) >> 32);
            user[34] = (uint32_t)(kVaUnmapped & 0xFFFFFFFFull);
            user[35] = (uint32_t)(kVaUnmapped >> 32);
            devicex_logical_user_data(binder, user, 36);
            bool ran = logical_dispatch(device, binder, pso, 1, error);
            HRESULT rb = ran ? devicex_logical_va_heap_readback(binder) : E_FAIL;
            const void* heap = devicex_logical_va_heap_ptr(binder);
            check("logical: a second dispatch reaches the t1 texture",
                  ran && SUCCEEDED(rb) && logical_read_result(heap, 9) == 1u &&
                  logical_read_result(heap, 10) == 0x3D808081u &&   /* 16/255  */
                  logical_read_result(heap, 11) == 0x3E008081u &&   /* 32/255  */
                  logical_read_result(heap, 12) == 0x3E7CFCFDu &&   /* 63/255  */
                  logical_read_result(heap, 13) == 0x3F800000u,
                  error + " idx=" + std::to_string(logical_read_result(heap, 9)));
        }

        /* ---- 8. a missing resource reads the fallback ------------------- */
        if (pso) {
            uint32_t user[36] = {0};
            for (uint32_t i = 0; i < 8u; i++) user[i] = tdesc_missing[i];
            for (uint32_t i = 8u; i < 32u; i++) user[i] = i * 7u + 3u;
            user[32] = (uint32_t)((kVaMapped + 0x40ull) & 0xFFFFFFFFull);
            user[33] = (uint32_t)((kVaMapped + 0x40ull) >> 32);
            user[34] = (uint32_t)(kVaUnmapped & 0xFFFFFFFFull);
            user[35] = (uint32_t)(kVaUnmapped >> 32);
            devicex_logical_user_data(binder, user, 36);
            bool ran = logical_dispatch(device, binder, pso, 1, error);
            HRESULT rb = ran ? devicex_logical_va_heap_readback(binder) : E_FAIL;
            const void* heap = devicex_logical_va_heap_ptr(binder);
            check("logical: an unpublished T# yields index 0 and a null sample",
                  ran && SUCCEEDED(rb) && logical_read_result(heap, 9) == 0u &&
                  logical_read_result(heap, 10) == 0u && logical_read_result(heap, 13) == 0u,
                  std::to_string(logical_read_result(heap, 9)));
        }
        if (pso) pso->Release();
        devicex_proxy_destroy(proxy);
    }

    /* ---- 9. one real --logical-hlsl translated shader ------------------ */
    if (kLogicalTranslatedDxilSize == 0) {
        std::printf("  [skip] logical: no translated --logical-hlsl DXIL was embedded "
                    "(build with -LogicalDxil <path>)\n");
    } else {
        void* proxy = nullptr;
        devicex_config config = {};
        config.struct_size = sizeof(config);
        config.version = DEVICEX_CONFIG_VERSION;
        config.flags = DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_LOGICAL_HLSL |
                       DEVICEX_FLAG_IGNORE_ENV;
        HRESULT hr = devicex_proxy_create(device, &config, &proxy);
        if (FAILED(hr) || !proxy) {
            check("logical: proxy for the translated shader", false, hr_text(hr));
            goto done;
        }
        {
            std::vector<uint8_t> shipped = make_accc_container();
            devicex_dxil_cache_entry entry = {};
            entry.shader_hash = devicex_shader_hash(shipped.data(), shipped.size());
            entry.replacement = kLogicalTranslatedDxil;
            entry.replacement_size = kLogicalTranslatedDxilSize;
            entry.label = "real --logical-hlsl translation (local cache artifact)";
            entry.flags = DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL;
            devicex_proxy_set_dxil_cache(proxy, &entry, 1);
            D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
            pd.pRootSignature = (ID3D12RootSignature*)0x1;
            pd.CS.pShaderBytecode = shipped.data();
            pd.CS.BytecodeLength = shipped.size();
            ID3D12PipelineState* pso = nullptr;
            hr = ((Slot1F0Fn)slot_of(proxy, 62))(proxy, &pd, nullptr, nullptr,
                                                 &kIID_ID3D12PipelineState, (void**)&pso);
            check("logical: the real translated module creates a PSO with the logical "
                  "signature", SUCCEEDED(hr) && pso != nullptr, hr_text(hr));
            if (pso) {
                /* Run A: the guest VA page the module probes is mapped. */
                devicex_logical_va_clear(binder);
                devicex_logical_va_range ranges[2] = {
                    {kVaDummy, 1ull << 22},
                    {kVaMapped, 1ull << 22},
                };
                devicex_logical_va_publish(binder, ranges, 2);
                uint32_t* heap = (uint32_t*)devicex_logical_va_heap_ptr(binder);
                std::memset(heap, 0, (size_t)devicex_logical_va_heap_bytes(binder));
                for (uint32_t i = 0; i < 256u; i++) heap[i] = 0x11110000u + i;
                /* The shipped program treats the dword it loads as a command
                 * word: bits 12..18 select the store shape.  22 (a 1-dword
                 * write) makes the translated module store through the page. */
                for (uint32_t i = 0; i < 1048576u; i++)
                    heap[1048576u + i] = 0x16000u | (i & 0xFFFu);
                /* The dwords at heap+1048608 (page slot 1, byte offset 0x80) are
                 * what the module loads into its own address registers next, so
                 * they are set to the mapped VA itself: the module's second
                 * probe then resolves into page slot 1. */
                heap[1048576u + 32u] = (uint32_t)(kVaMapped & 0xFFFFFFFFull);
                heap[1048576u + 33u] = 0u;
                devicex_logical_va_heap_commit(binder);
                uint32_t user[36] = {0};
                /* The shipped program takes two guest VAs from user data: s4/s5
                 * (a scalar 64-bit load) and s0/s1 (a buffer load, masked to 48
                 * bits).  s8 gates the store shape, so it must be non-zero. */
                user[0] = (uint32_t)(kVaMapped & 0xFFFFFFFFull);
                user[1] = (uint32_t)((kVaMapped >> 32) & 0xFFFFull);
                user[4] = (uint32_t)((kVaMapped + 0x80ull) & 0xFFFFFFFFull);
                user[5] = (uint32_t)((kVaMapped + 0x80ull) >> 32);
                user[8] = 1u;
                devicex_logical_user_data(binder, user, 36);
                bool ran_a = logical_dispatch(device, binder, pso, 64, error);
                HRESULT rb_a = ran_a ? devicex_logical_va_heap_readback(binder) : E_FAIL;
                std::vector<uint32_t> heap_a;
                if (SUCCEEDED(rb_a)) {
                    const uint32_t* base = (const uint32_t*)devicex_logical_va_heap_ptr(binder);
                    heap_a.assign(base, base + devicex_logical_va_heap_bytes(binder) / 4u);
                }
                check("logical: the real translated module dispatches with a mapped page",
                      ran_a && SUCCEEDED(rb_a), error);

                /* Run B: the same VA is not mapped, so the probe takes the
                 * zero fallback and the module's stores land elsewhere. */
                devicex_logical_va_clear(binder);
                devicex_logical_va_range dummy_only[1] = {{kVaDummy, 1ull << 22}};
                devicex_logical_va_publish(binder, dummy_only, 1);
                heap = (uint32_t*)devicex_logical_va_heap_ptr(binder);
                std::memset(heap, 0, (size_t)devicex_logical_va_heap_bytes(binder));
                for (uint32_t i = 0; i < 256u; i++) heap[i] = 0x11110000u + i;
                for (uint32_t i = 0; i < 1048576u; i++)
                    heap[1048576u + i] = 0x16000u | (i & 0xFFFu);
                devicex_logical_va_heap_commit(binder);
                devicex_logical_user_data(binder, user, 36);
                bool ran_b = logical_dispatch(device, binder, pso, 64, error);
                HRESULT rb_b = ran_b ? devicex_logical_va_heap_readback(binder) : E_FAIL;
                std::vector<uint32_t> heap_b;
                if (SUCCEEDED(rb_b)) {
                    const uint32_t* base = (const uint32_t*)devicex_logical_va_heap_ptr(binder);
                    heap_b.assign(base, base + devicex_logical_va_heap_bytes(binder) / 4u);
                }
                check("logical: the same module dispatches with the page unmapped",
                      ran_b && SUCCEEDED(rb_b), error);
                check("logical: the translated module stored through the mapped page",
                      heap_a.size() > 1048577u && heap_a[1048576u] == 2048u &&
                      heap_a[1048577u] == 0u,
                      heap_a.size() > 1048577u
                          ? std::to_string(heap_a[1048576u]) + "," +
                                std::to_string(heap_a[1048577u])
                          : "no readback");
                check("logical: the unmapped run stored at the zero fallback",
                      heap_b.size() > 1u && heap_b[0] == 2048u && heap_b[1] == 0u,
                      heap_b.size() > 1u
                          ? std::to_string(heap_b[0]) + "," + std::to_string(heap_b[1])
                          : "no readback");
                {
                    uint32_t differing = 0;
                    std::string where;
                    for (size_t i = 0;
                         i < heap_a.size() && i < heap_b.size(); i++) {
                        if (heap_a[i] == heap_b[i]) continue;
                        differing++;
                        if (differing <= 12) {
                            if (!where.empty()) where += ", ";
                            where += std::to_string(i) + ":" + std::to_string(heap_a[i]) +
                                     "/" + std::to_string(heap_b[i]);
                        }
                    }
                    check("logical: live %va_map changes what the translated module writes",
                          !heap_a.empty() && !heap_b.empty() && differing != 0,
                          heap_a.empty() || heap_b.empty()
                              ? "no readback"
                              : std::to_string(differing) + " differing dwords [" + where + "]");
                }
                pso->Release();
            }
        }
        devicex_proxy_destroy(proxy);
    }

done:
    if (tex_a) devicex_xdesc_unregister(kConsoleTexA);
    if (tex_b) devicex_xdesc_unregister(kConsoleTexB);
    if (tex_c) devicex_xdesc_unregister(kConsoleTexC);
    if (tex_a) tex_a->Release();
    if (tex_b) tex_b->Release();
    if (tex_c) tex_c->Release();
    devicex_logical_destroy(binder);
}
