// logical_probe.hlsl -- self-authored `--logical-hlsl` ABI probe.
//
// This shader declares exactly the descriptor ABI that
// tools/shader-translate/leonida_hlsl.py --logical-hlsl emits (external-translator-HLSL.md,
// "Descriptor ABI of a logical module") and implements the translator's two
// probe algorithms verbatim (rdna2spirv.py `va_index` / `desc_lookup`), so a
// host-side binder can be checked value for value:
//
//   space 7  t9  %va_map     uint mask; then entries { va_page, heap_dword_base, 0, 0 }
//   space 7  u10 %va_heap    the mapped GPU VA window, addressed in dwords
//   space 7  u11 %user_data  s0..s31 + base_lo/base_hi + code_lo/code_hi
//   space 7  t2  %desc_map   uint mask; then entries { key[0..7], index, pad }
//   space 0  t0  %images     unbounded Texture2D array
//   space 0  s1  %samplers   unbounded SamplerState array
//
// Results are written into %va_heap at dword 1024.. so the host can read them
// back with one copy and compare exact values.  Nothing here is game data or a
// copy of another project's code: it is the ABI contract written down twice.

ByteAddressBuffer   g_va_map   : register(t9,  space7);
RWByteAddressBuffer g_va_heap : register(u10, space7);
RWByteAddressBuffer g_user    : register(u11, space7);
ByteAddressBuffer   g_desc_map: register(t2,  space7);
Texture2D<float4>   g_images[]  : register(t0, space0);
SamplerState        g_samplers[]: register(s1, space0);

static const uint kPageShift = 22u;   // 4 MiB pages
static const uint kProbes    = 8u;
static const uint kResult    = 1024u; // first result dword in %va_heap

// rdna2spirv.py Gen.va_index, verbatim.
uint va_index(uint lo, uint hi)
{
    uint page = (hi << (32u - kPageShift)) | (lo >> kPageShift);
    uint off  = (lo >> 2u) & ((1u << (kPageShift - 2u)) - 1u);
    uint mask = g_va_map.Load<uint>(0u);
    uint h    = (2166136261u ^ page) * 16777619u;
    uint idx  = 0u;
    bool found = false;
    [unroll] for (uint k = 0u; k < kProbes; ++k) {
        uint slot  = (h + k) & mask;
        uint base  = slot * 4u;
        uint key   = g_va_map.Load<uint>(base * 4u + 4u);
        uint dbase = g_va_map.Load<uint>((base + 1u) * 4u + 4u);
        if (!found && key == page) { idx = dbase + off; found = true; }
    }
    return idx;
}

// rdna2spirv.py Gen.desc_lookup, verbatim.
uint desc_index(uint w0, uint w1, uint w2, uint w3, uint w4, uint w5, uint w6, uint w7)
{
    uint words[8] = { w0, w1, w2, w3, w4, w5, w6, w7 };
    uint h = 2166136261u;
    [unroll] for (uint i = 0u; i < 8u; ++i) h = (h ^ words[i]) * 16777619u;
    uint mask = g_desc_map.Load<uint>(0u);
    uint idx  = 0u;
    bool found = false;
    [unroll] for (uint k = 0u; k < kProbes; ++k) {
        uint slot = (h + k) & mask;
        uint base = slot * 10u;
        bool match = true;
        [unroll] for (uint j = 0u; j < 8u; ++j)
            match = match && (g_desc_map.Load<uint>((base + 1u + j) * 4u) == words[j]);
        uint v = g_desc_map.Load<uint>((base + 9u) * 4u);
        if (!found && match) { idx = v; found = true; }
    }
    return idx;
}

[numthreads(1, 1, 1)]
void main()
{
    // ---- %user_data: s0..s31 and the four scalars ----------------------
    uint sum = 0u;
    [unroll] for (uint i = 0u; i < 32u; ++i) sum += g_user.Load<uint>(i * 4u);
    uint base_lo = g_user.Load<uint>(128u);
    uint base_hi = g_user.Load<uint>(132u);
    uint code_lo = g_user.Load<uint>(136u);
    uint code_hi = g_user.Load<uint>(140u);

    // ---- %va_map / %va_heap: a hit and a miss -------------------------
    uint hit_idx  = va_index(base_lo, base_hi);
    uint miss_idx = va_index(code_lo, code_hi);
    uint hit_val  = g_va_heap.Load<uint>(hit_idx * 4u);
    uint miss_val = g_va_heap.Load<uint>(miss_idx * 4u);

    // ---- %desc_map -> %images / %samplers -----------------------------
    uint t0 = g_user.Load<uint>(0u);
    uint t1 = g_user.Load<uint>(4u);
    uint t2 = g_user.Load<uint>(8u);
    uint t3 = g_user.Load<uint>(12u);
    uint t4 = g_user.Load<uint>(16u);
    uint t5 = g_user.Load<uint>(20u);
    uint t6 = g_user.Load<uint>(24u);
    uint t7 = g_user.Load<uint>(28u);
    uint image = desc_index(t0, t1, t2, t3, t4, t5, t6, t7);
    float4 sample = g_images[NonUniformResourceIndex(image)].SampleLevel(
        g_samplers[NonUniformResourceIndex(0u)], float2(0.5f, 0.5f), 0.0f);

    // ---- results ------------------------------------------------------
    g_va_heap.Store<uint>((kResult + 0u)  * 4u, sum);
    g_va_heap.Store<uint>((kResult + 1u)  * 4u, base_lo);
    g_va_heap.Store<uint>((kResult + 2u)  * 4u, base_hi);
    g_va_heap.Store<uint>((kResult + 3u)  * 4u, code_lo);
    g_va_heap.Store<uint>((kResult + 4u)  * 4u, code_hi);
    g_va_heap.Store<uint>((kResult + 5u)  * 4u, hit_idx);
    g_va_heap.Store<uint>((kResult + 6u)  * 4u, hit_val);
    g_va_heap.Store<uint>((kResult + 7u)  * 4u, miss_idx);
    g_va_heap.Store<uint>((kResult + 8u)  * 4u, miss_val);
    g_va_heap.Store<uint>((kResult + 9u)  * 4u, image);
    g_va_heap.Store<uint>((kResult + 10u) * 4u, asuint(sample.x));
    g_va_heap.Store<uint>((kResult + 11u) * 4u, asuint(sample.y));
    g_va_heap.Store<uint>((kResult + 12u) * 4u, asuint(sample.z));
    g_va_heap.Store<uint>((kResult + 13u) * 4u, asuint(sample.w));
    g_va_heap.Store<uint>((kResult + 14u) * 4u, g_va_map.Load<uint>(0u)); // the mask
    g_va_heap.Store<uint>((kResult + 15u) * 4u, g_desc_map.Load<uint>(0u));
}
