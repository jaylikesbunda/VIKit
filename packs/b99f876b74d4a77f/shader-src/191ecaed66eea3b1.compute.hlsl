// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

SamplerState samp_0 : register(s0, space0);
SamplerState samp_1 : register(s1, space0);
SamplerState samp_2 : register(s2, space0);
SamplerComparisonState samp_3 : register(s3, space0);
SamplerState samp_4 : register(s4, space0);
#define SAMPLER_00000000_00c00000_18500000_00000000 samp_0
#define SAMPLER_00000092_00c00000_14500000_00000000 samp_1
#define SAMPLER_00000092_00c00000_14000000_00000000 samp_2
#define SAMPLER_00003092_00c00000_18500000_00000000 samp_3
#define SAMPLER_000001b6_00c00000_14000000_00000000 samp_4

static const uint NULL_SLOT = 999999u;
static const uint TITLE_SLOTS_END = 606782u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_INDEX = 134217727u;

groupshared uint wave_flags[8];

uint table_base(uint t) { return t == 0u ? ud[1].x : ud[1].y; }

uint list_word(uint t, uint b) { return table_lists.Load(((table_base(t) + b) >> 5u) << 2u); }

uint view_shift(uint e) { return view_shifts.Load(min(e, 2097151u) << 2u); }

ByteAddressBuffer heap_bab(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
Buffer<float4> heap_buffer(uint i) { Buffer<float4> r = ResourceDescriptorHeap[i]; return r; }
RWBuffer<float4> heap_rwbuffer(uint i) { RWBuffer<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture2D<float4> heap_texture(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture2DArray<float4> heap_texture_array(uint i) { Texture2DArray<float4> r = ResourceDescriptorHeap[i]; return r; }
RWTexture2D<float4> heap_rwtexture(uint i) { RWTexture2D<float4> r = ResourceDescriptorHeap[i]; return r; }

uint2 cbv_at(uint e, uint off)
{
    bool placed = (e >> 31u) != 0u;
    return uint2(min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT), (placed ? min((e << 4u) + off, MAX_BYTE) : off) >> 2u);
}

uint2 cbv_at_index(uint e, uint off)
{
    bool placed = (e >> 31u) != 0u;
    return uint2(min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT), min((placed ? (e << 4u) : 0u) + (off & 0xfffffffcu), MAX_BYTE) >> 2u);
}

uint2 raw_const(uint e, uint sh, uint off) { return uint2(min(e, NULL_SLOT), (off + sh) >> 2u); }

uint2 raw_at(uint e, uint sh, uint off)
{
    uint x = off + sh;
    return uint2(min(e, NULL_SLOT), min(x < sh ? off : x, MAX_BYTE) >> 2u);
}
uint view_dword(uint2 w, uint k) { return heap_bab(w.x).Load((w.y + k) << 2u); }

static const uint STRIDE_0_260 = 48u, STRIDE_0_60 = 32u, STRIDE_0_1e0 = 32u, STRIDE_0_220 = 4u, STRIDE_1_e0 = 16u;

uint typed_x(uint e, uint i) { return asuint(heap_buffer(min(e, NULL_SLOT)).Load(min(i, MAX_INDEX)).x); }
uint typed_rw_x(uint e, uint i) { return asuint(heap_rwbuffer(min(e, NULL_SLOT))[min(i, MAX_INDEX)].x); }
void typed_rw_store(uint e, uint i, uint w) { heap_rwbuffer(min(e, NULL_SLOT))[min(i, MAX_INDEX)] = asfloat(uint4(w, w, w, w)); }

Texture2D<float4> tex(uint e) { return heap_texture(min(e, NULL_SLOT)); }
Texture2DArray<float4> tex_array(uint e) { return heap_texture_array(min(e, NULL_SLOT)); }
RWTexture2D<float4> rwtex(uint e) { return heap_rwtexture(min(e, NULL_SLOT)); }
Texture2D<float4> heap_tex(uint x) { return heap_texture(min(x >> 5u, TITLE_SLOTS_END)); }

float fadd(float a, float b) { precise float r = a + b; return r; }
float fsub(float a, float b) { precise float r = a - b; return r; }
float fmul(float a, float b) { precise float r = a * b; return r; }
float fneg(float a) { precise float r = -0.0f - a; return r; }
float fmad(float a, float b, float c) { precise float r = mad(a, b, c); return r; }

float mul_legacy(float a, float b) { precise float p = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : p; }

float vmax(float a, float b)
{
    precise float r = max(a, b);
    uint ia = asuint(a), ib = asuint(b);
    return ((ia | ib) & 0x7fffffffu) == 0u ? asfloat(ia & ib) : r;
}
float vmin(float a, float b)
{
    precise float r = min(a, b);
    uint ia = asuint(a), ib = asuint(b);
    return ((ia | ib) & 0x7fffffffu) == 0u ? asfloat(ia | ib) : r;
}

float pmax(float a, float b) { precise float r = max(a, b); return r; }
float pmin(float a, float b) { precise float r = min(a, b); return r; }

float max_zero(float x) { precise float r = x > 0.0f ? x : 0.0f; return r; }
bool is_nan(float x) { return (asuint(x) & 0x7fffffffu) > 0x7f800000u; }

float med3_f32(float a, float b, float c)
{
    precise float lo = min(a, b);
    precise float hi = max(a, b);
    precise float median = max(lo, min(hi, c));
    precise float least = min(lo, c);
    return (is_nan(a) || is_nan(b) || is_nan(c)) ? least : median;
}
float rcp_(float a) { precise float r = 1.0f / a; return r; }
float rsq_(float a) { precise float r = rsqrt(a); return r; }
float sqrt_(float a) { precise float r = sqrt(a); return r; }
float exp2_(float a) { precise float r = exp2(a); return r; }
float log2_(float a) { precise float r = log2(a); return r; }
float trunc_(float a) { precise float r = trunc(a); return r; }

float fract_(float a) { precise float r = frac(a); return r >= 1.0f ? asfloat(0x3f7fffffu) : r; }

float sin_turns(float x)
{
    precise float part = (x == 0.0f) ? x : x - round(x);
    precise float r = sin(part * 6.28318548f);
    return abs(part) == 0.5f ? 0.0f : r;
}
float cos_turns(float x)
{
    precise float part = (x == 0.0f) ? x : x - round(x);
    precise float r = cos(part * 6.28318548f);
    return abs(part) == 0.25f ? 0.0f : r;
}
uint bfe_u32(uint a, uint off, uint w)
{
    uint m = w >= 32u ? 0xffffffffu : ((1u << (w & 31u)) - 1u);
    return (a >> (off & 31u)) & m;
}
int med3_i32_(int a, int b, int c) { int lo = min(a, b), hi = max(a, b); return max(lo, min(hi, c)); }
uint med3_i32(uint a, uint b, uint c) { return uint(med3_i32_(int(a), int(b), int(c))); }
uint mul_hi_u32(uint a, uint b) { return uint((uint64_t(a) * uint64_t(b)) >> 32u); }

[numthreads(256, 1, 1)]
void main(uint3 group_id : SV_GroupID, uint gi : SV_GroupIndex)
{

    uint v0 = 0u, v1 = 0u, v2 = 0u, v3 = 0u, v4 = 0u, v5 = 0u, v6 = 0u, v7 = 0u, v8 = 0u, v9 = 0u, v10 = 0u,
        v11 = 0u, v12 = 0u, v13 = 0u, v14 = 0u, v15 = 0u, v16 = 0u, v17 = 0u, v18 = 0u, v19 = 0u, v20 = 0u,
        v21 = 0u, v22 = 0u, v23 = 0u, v24 = 0u, v25 = 0u, v26 = 0u, v27 = 0u, v28 = 0u, v29 = 0u, v30 = 0u,
        v31 = 0u, v32 = 0u, v33 = 0u, v34 = 0u, v35 = 0u, v36 = 0u, v37 = 0u, v38 = 0u, v39 = 0u, v40 = 0u,
        v41 = 0u, v42 = 0u, v43 = 0u, v44 = 0u, v45 = 0u, v46 = 0u, v47 = 0u, v48 = 0u, v49 = 0u, v50 = 0u,
        v51 = 0u, v52 = 0u, v53 = 0u, v54 = 0u, v55 = 0u;
    uint s0 = 0u, s1 = 0u, s2 = 0u, s3 = 0u, s7 = 0u, s8 = 0u, s9 = 0u, s10 = 0u, s11 = 0u, s12 = 0u, s13 = 0u,
        s14 = 0u, s15 = 0u, s16 = 0u, s17 = 0u, s18 = 0u, s19 = 0u, s20 = 0u, s21 = 0u, s22 = 0u, s23 = 0u,
        s24 = 0u, s25 = 0u, s26 = 0u, s27 = 0u, s28 = 0u, s29 = 0u, s30 = 0u, s31 = 0u, s32 = 0u, s33 = 0u,
        s34 = 0u, s35 = 0u, s36 = 0u, s37 = 0u, s38 = 0u, s39 = 0u, s40 = 0u, s41 = 0u, s42 = 0u, s43 = 0u,
        s44 = 0u, s45 = 0u, s46 = 0u, s47 = 0u, s48 = 0u, s49 = 0u, s50 = 0u, s51 = 0u, s52 = 0u, s53 = 0u,
        s54 = 0u, s55 = 0u, s56 = 0u, s57 = 0u, s58 = 0u, s59 = 0u, s64 = 0u, s65 = 0u, s66 = 0u, s67 = 0u,
        s68 = 0u, s69 = 0u, s70 = 0u, s71 = 0u, s74 = 0u, s82 = 0u, s83 = 0u, s84 = 0u, s85 = 0u, s86 = 0u,
        s87 = 0u, s88 = 0u, s89 = 0u;
    bool m0 = false, m2 = false, m6 = false, m8 = false, m10 = false, m12 = false, m14 = false, m16 = false,
        m18 = false, m20 = false, m22 = false, m24 = false, m26 = false, m28 = false, m30 = false, m32 = false,
        m34 = false, m36 = false, m38 = false, m40 = false, m42 = false, m44 = false, m46 = false, m48 = false,
        m50 = false, m52 = false, m54 = false, m56 = false, m58 = false, m60 = false, m62 = false, m66 = false,
        m68 = false, m72 = false, m74 = false, m76 = false, m78 = false, m82 = false, m84 = false;
    bool ex = true, vcc = false, scc = false, live = true;
    bool j_005ec = false, j_00944 = false, j_00980 = false, j_00984 = false, j_009cc = false, j_009d4 = false,
        j_009e0 = false, j_009ec = false, j_009f0 = false, j_00d44 = false, j_00eb4 = false, j_00ec4 = false,
        j_00ecc = false, j_00f70 = false, j_00f7c = false, j_00fd8 = false, j_00fe0 = false, j_0121c = false,
        j_01250 = false, j_01360 = false, j_01494 = false, j_0150c = false, j_01518 = false, j_01564 = false,
        j_015b8 = false, j_0160c = false, j_01a2c = false, j_01a50 = false, j_01aa4 = false, j_01b08 = false,
        j_01ba4 = false, j_01be0 = false, j_01c94 = false, j_01ca4 = false, j_0255c = false, j_02568 = false,
        j_025b4 = false, j_02614 = false, j_02648 = false, j_02658 = false, j_026b4 = false, j_02a6c = false,
        j_02a74 = false, j_02aa0 = false, j_02ab0 = false, j_02b78 = false, j_02ba0 = false, j_02bd0 = false,
        j_02bf4 = false, j_02c1c = false, j_02c30 = false, j_02c5c = false, j_02c88 = false, j_02cf8 = false,
        j_02d30 = false, j_02d8c = false, j_02df4 = false, j_02e4c = false, j_02e90 = false, j_02f04 = false,
        j_03174 = false, j_0325c = false, j_03348 = false, j_03434 = false, j_0353c = false, j_03638 = false,
        j_03734 = false, j_03830 = false, j_0392c = false, j_03a28 = false, j_03b24 = false, j_03c08 = false,
        j_03c38 = false, j_03c88 = false, j_03d5c = false, j_03e34 = false, j_03f0c = false, j_04030 = false,
        j_04114 = false, j_041f8 = false, j_042dc = false, j_043c0 = false, j_044a4 = false, j_0458c = false,
        j_04660 = false, j_0468c = false, j_046b4 = false, j_046f0 = false, j_046f4 = false, j_048a4 = false,
        j_048d8 = false, j_049e8 = false, j_04b1c = false, j_04b94 = false, j_04ba0 = false, j_04bec = false,
        j_04c40 = false, j_04c94 = false, j_050b4 = false, j_050d8 = false, j_0512c = false, j_05190 = false,
        j_0522c = false, j_05268 = false, j_0531c = false, j_0532c = false, j_05be4 = false, j_05bf0 = false,
        j_05c3c = false, j_05c9c = false, j_05cd0 = false, j_05ce0 = false, j_05d3c = false, j_060f4 = false,
        j_060fc = false, j_06128 = false, j_06138 = false, j_06200 = false, j_06228 = false, j_06258 = false,
        j_0627c = false, j_062a4 = false, j_062b8 = false, j_062e4 = false, j_06310 = false, j_06380 = false,
        j_063b8 = false, j_06414 = false, j_0647c = false, j_064d4 = false, j_06518 = false, j_0658c = false,
        j_067fc = false, j_068e4 = false, j_069d0 = false, j_06abc = false, j_06bc4 = false, j_06cc0 = false,
        j_06dbc = false, j_06eb8 = false, j_06fb4 = false, j_070b0 = false, j_071ac = false, j_07290 = false,
        j_072c0 = false, j_07310 = false, j_073e4 = false, j_074bc = false, j_07594 = false, j_076b8 = false,
        j_0779c = false, j_07880 = false, j_07964 = false, j_07a48 = false, j_07b2c = false, j_07c14 = false,
        j_07ce8 = false, j_07d14 = false, j_07d3c = false, j_07d78 = false, j_07e70 = false;
    uint heap0 = 0u, heap1 = 0u;

    uint e_0_60 = list_word(0u, 0x60u);
    uint e_0_a0 = list_word(0u, 0xa0u);
    uint e_0_120 = list_word(0u, 0x120u);
    uint e_0_140 = list_word(0u, 0x140u);
    uint e_0_1e0 = list_word(0u, 0x1e0u);
    uint e_0_220 = list_word(0u, 0x220u);
    uint e_0_260 = list_word(0u, 0x260u);
    uint e_0_2c0 = list_word(0u, 0x2c0u);
    uint e_0_320 = list_word(0u, 0x320u);
    uint e_0_340 = list_word(0u, 0x340u);
    uint e_0_360 = list_word(0u, 0x360u);
    uint e_0_380 = list_word(0u, 0x380u);
    uint e_0_3c0 = list_word(0u, 0x3c0u);
    uint e_0_3e0 = list_word(0u, 0x3e0u);
    uint e_0_420 = list_word(0u, 0x420u);
    uint e_0_440 = list_word(0u, 0x440u);
    uint e_0_480 = list_word(0u, 0x480u);
    uint e_0_4a0 = list_word(0u, 0x4a0u);
    uint e_0_4c0 = list_word(0u, 0x4c0u);
    uint e_0_4e0 = list_word(0u, 0x4e0u);
    uint e_0_520 = list_word(0u, 0x520u);
    uint e_0_540 = list_word(0u, 0x540u);
    uint e_0_560 = list_word(0u, 0x560u);
    uint e_0_5e0 = list_word(0u, 0x5e0u);
    uint e_0_680 = list_word(0u, 0x680u);
    uint e_0_6a0 = list_word(0u, 0x6a0u);
    uint e_0_6e0 = list_word(0u, 0x6e0u);
    uint e_0_720 = list_word(0u, 0x720u);
    uint e_0_740 = list_word(0u, 0x740u);
    uint e_0_760 = list_word(0u, 0x760u);
    uint e_0_780 = list_word(0u, 0x780u);
    uint e_0_7c0 = list_word(0u, 0x7c0u);
    uint e_0_7e0 = list_word(0u, 0x7e0u);
    uint e_0_840 = list_word(0u, 0x840u);
    uint e_0_860 = list_word(0u, 0x860u);
    uint e_0_880 = list_word(0u, 0x880u);
    uint e_0_8a0 = list_word(0u, 0x8a0u);
    uint e_1_0 = list_word(1u, 0x0u);
    uint e_1_20 = list_word(1u, 0x20u);
    uint e_1_80 = list_word(1u, 0x80u);
    uint e_1_c0 = list_word(1u, 0xc0u);
    uint e_1_e0 = list_word(1u, 0xe0u);
    uint e_1_100 = list_word(1u, 0x100u);
    uint e_1_120 = list_word(1u, 0x120u);
    uint sh_0_60 = view_shift(e_0_60);
    uint sh_0_120 = view_shift(e_0_120);
    uint sh_0_140 = view_shift(e_0_140);
    uint sh_0_1e0 = view_shift(e_0_1e0);
    uint sh_0_220 = view_shift(e_0_220);
    uint sh_0_260 = view_shift(e_0_260);
    uint sh_1_0 = view_shift(e_1_0);
    uint sh_1_20 = view_shift(e_1_20);
    uint sh_1_80 = view_shift(e_1_80);

    uint2 w_c_1_0_272 = raw_const(e_1_0, sh_1_0, 272u);
    uint c_1_0_272_0 = view_dword(w_c_1_0_272, 0u);
    uint c_1_0_272_1 = view_dword(w_c_1_0_272, 1u);
    uint c_1_0_272_2 = view_dword(w_c_1_0_272, 2u);
    uint c_1_0_272_3 = view_dword(w_c_1_0_272, 3u);

    uint2 w_c_1_e0_80 = cbv_at(e_1_e0, 80u);
    uint c_1_e0_80_0 = view_dword(w_c_1_e0_80, 0u);
    uint c_1_e0_80_1 = view_dword(w_c_1_e0_80, 1u);
    uint c_1_e0_80_2 = view_dword(w_c_1_e0_80, 2u);
    uint c_1_e0_80_3 = view_dword(w_c_1_e0_80, 3u);
    uint c_1_e0_80_4 = view_dword(w_c_1_e0_80, 4u);
    uint c_1_e0_80_5 = view_dword(w_c_1_e0_80, 5u);
    uint c_1_e0_80_6 = view_dword(w_c_1_e0_80, 6u);
    uint c_1_e0_80_7 = view_dword(w_c_1_e0_80, 7u);

    v0 = gi & 15u;
    v1 = gi >> 4u;
    v5 = gi & 63u;
    {
        uint group = group_id.x + ud[1].w;
        uint2 w0 = cbv_at(e_1_c0, 0u);
        uint k = (view_dword(w0, 0u) & 31u) << 3u;
        uint2 w1 = raw_const(e_1_20, sh_1_20, k);
        uint tile = typed_rw_x(e_0_780, view_dword(w1, 0u) + group);
        s87 = (tile & 0xffu) << 4u;
        s86 = ((tile >> 8u) & 0xffu) << 4u;
        s85 = tile >> 16u;
    }

    if (gi < 8u) wave_flags[gi] = 0u;
    GroupMemoryBarrierWithGroupSync();

    if (live) {
        { uint2 w = raw_const(e_1_80, sh_1_80, 68u); s64 = view_dword(w, 0u); s65 = view_dword(w, 1u); s66 = view_dword(w, 2u); s67 = view_dword(w, 3u); }
        s7 = 0x0u;
        if (ex) v0 = s87 + v0;
        if (ex) v1 = s86 + v1;
        if (ex) v3 = asuint(float(v0));
        if (ex) v4 = asuint(float(v1));
        vcc = ex && (asfloat(s64) > asfloat(v3));
        m0 = ex && (asfloat(s65) > asfloat(v4));
        m0 = vcc && m0; scc = m0;
        { bool t = m0; m0 = ex; ex = ex && t; scc = ex; }
        j_07e70 = j_07e70 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v24 = asuint(float(int(v0)));
        if (ex) v29 = asuint(float(int(v1)));
        if (ex) v2 = asuint(fadd(0.5f, asfloat(v24)));
        if (ex) v22 = uint(asfloat(v24));
        if (ex) v21 = uint(asfloat(v29));
        if (ex) v7 = asuint(mul_legacy(asfloat(s66), asfloat(v2)));
        if (ex) v3 = asuint(fadd(0.5f, asfloat(v29)));
        s88 = s85 & 0x2004u; scc = s88 != 0u;
        s84 = 0x40b84a12u;
        if (ex) v8 = asuint(fmad(asfloat(v7), 2.0f, -1.0f));
        scc = s88 == 0x0u;
        if (ex) v9 = asuint(mul_legacy(asfloat(s67), asfloat(v3)));
        { uint2 w = cbv_at(e_1_e0, 32u); s68 = view_dword(w, 0u); s69 = view_dword(w, 1u); s70 = view_dword(w, 2u); s71 = view_dword(w, 3u); }
        if (ex) { float4 t = tex(e_0_680).Load(int3(uint2(v22, v21), 0)); v40 = asuint(t.x); v41 = asuint(t.y); v42 = asuint(t.z); v43 = asuint(t.w); }
        { uint2 w = cbv_at(e_1_120, 32u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); s2 = view_dword(w, 2u); s3 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_1_120, 64u); s82 = view_dword(w, 0u); s83 = view_dword(w, 1u); }
        if (ex) { float4 t = tex(e_0_3c0).Load(int3(uint2(v22, v21), 0)); v2 = asuint(t.w); }
        if (ex) { float4 t = tex(e_0_560).Load(int3(uint2(v22, v21), 0)); v37 = asuint(t.x); v38 = asuint(t.z); v39 = asuint(t.w); }
        if (ex) { float4 t = tex(e_0_540).Load(int3(uint2(v22, v21), 0)); v6 = asuint(t.x); }
        { uint2 w = cbv_at(e_1_120, 0u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); }
        { uint2 w = cbv_at(e_1_e0, 0u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); s10 = view_dword(w, 2u); s11 = view_dword(w, 3u); s12 = view_dword(w, 4u); s13 = view_dword(w, 5u); s14 = view_dword(w, 6u); s15 = view_dword(w, 7u); }
        if (ex) v10 = asuint(fmad(asfloat(v9), -2.0f, 1.0f));
        { uint2 w = raw_const(e_0_140, sh_0_140, 308u); s88 = view_dword(w, 0u); }
        if (ex) { float4 t = tex(e_0_320).Load(int3(uint2(v22, v21), 0)); v13 = asuint(t.y); }
        m76 = scc ? ex : false;
        if (ex) { float4 t = tex(e_0_440).Load(int3(uint2(v22, v21), 0)); v3 = asuint(t.y); v4 = asuint(t.z); v5 = asuint(t.w); }
        s3 = s85 & 0x8u; scc = s3 != 0u;
        scc = s3 == 0x0u;
        m72 = scc ? ex : false;
        if (ex) v8 = asuint(fadd(asfloat(s82), asfloat(v8)));
        if (ex) v10 = asuint(fadd(asfloat(s83), asfloat(v10)));
        if (ex) v8 = asuint(mul_legacy(asfloat(s19), asfloat(v8)));
        if (ex) v10 = asuint(mul_legacy(asfloat(s23), asfloat(v10)));
        if (ex) v15 = asuint(mul_legacy(asfloat(s16), asfloat(v8)));
        if (ex) v16 = asuint(mul_legacy(asfloat(s17), asfloat(v8)));
        if (ex) v8 = asuint(mul_legacy(asfloat(s18), asfloat(v8)));
        if (ex) v15 = asuint(fmad(asfloat(s20), asfloat(v10), asfloat(v15)));
        if (ex) v16 = asuint(fmad(asfloat(s21), asfloat(v10), asfloat(v16)));
        if (ex) v8 = asuint(fmad(asfloat(s22), asfloat(v10), asfloat(v8)));
        if (ex) v28 = asuint(fsub(asfloat(v15), asfloat(s0)));
        if (ex) v25 = asuint(fsub(asfloat(v16), asfloat(s1)));
        if (ex) v26 = asuint(fsub(asfloat(v8), asfloat(s2)));
        m0 = ex;
        if (ex) v31 = asuint(mul_legacy(asfloat(s8), asfloat(v28)));
        if (ex) v32 = asuint(mul_legacy(asfloat(s9), asfloat(v28)));
        if (ex) v33 = asuint(mul_legacy(asfloat(s10), asfloat(v28)));
        if (ex) v31 = asuint(fmad(asfloat(s12), asfloat(v25), asfloat(v31)));
        if (ex) v32 = asuint(fmad(asfloat(s13), asfloat(v25), asfloat(v32)));
        if (ex) v33 = asuint(fmad(asfloat(s14), asfloat(v25), asfloat(v33)));
        if (ex) v31 = asuint(fmad(asfloat(s68), asfloat(v26), asfloat(v31)));
        if (ex) v32 = asuint(fmad(asfloat(s69), asfloat(v26), asfloat(v32)));
        if (ex) v33 = asuint(fmad(asfloat(s70), asfloat(v26), asfloat(v33)));
        if (ex) v11 = asuint(mul_legacy(255.0f, asfloat(v41)));
        if (ex) v12 = asuint(mul_legacy(255.0f, asfloat(v42)));
        if (ex) v14 = asuint(mul_legacy(255.0f, asfloat(v43)));
        if (ex) v2 = asuint(mul_legacy(255.0f, asfloat(v2)));
        if (ex) v15 = asuint(fmad(asfloat(v37), asfloat(s84), -2.879521f));
        if (ex) v11 = uint(asfloat(v11));
        if (ex) v12 = uint(asfloat(v12));
        if (ex) v14 = uint(asfloat(v14));
        if (ex) v16 = asuint(mul_legacy(255.0f, asfloat(v38)));
        if (ex) v11 = (v12 << (0x8u & 31u)) | v11;
        if (ex) v12 = (v14 << (0x10u & 31u)) | v11;
        if (ex) v11 = 0xfffu & v11;
        if (ex) v12 = bfe_u32(v12, 0xcu, 0xcu);
        if (ex) v11 = asuint(float(v11));
        if (ex) v12 = asuint(float(v12));
        if (ex) v11 = asuint(fmad(0.000488400517f, asfloat(v11), -1.0f));
        if (ex) v12 = asuint(fmad(0.000488400517f, asfloat(v12), -1.0f));
        if (ex) v14 = asuint(fsub(1.0f, abs(asfloat(v11))));
        vcc = ex && (0.0f <= asfloat(v12));
        if (ex) v20 = asuint(fsub(asfloat(v14), abs(asfloat(v12))));
        if (ex) v17 = asuint(saturate(pmax(fneg(asfloat(v20)), fneg(asfloat(v20)))));
        if (ex) v10 = vcc ? asuint(fneg(asfloat(v17))) : asuint(asfloat(v17));
        vcc = ex && (0.0f <= asfloat(v11));
        if (ex) v19 = asuint(fadd(asfloat(v10), asfloat(v12)));
        if (ex) v18 = vcc ? asuint(fneg(asfloat(v17))) : asuint(asfloat(v17));
        if (ex) v12 = asuint(fmad(asfloat(v37), 2.0f, -1.0f));
        if (ex) v17 = asuint(mul_legacy(255.0f, asfloat(v39)));
        if (ex) v8 = asuint(fadd(asfloat(v18), asfloat(v11)));
        if (ex) v11 = asuint(mul_legacy(asfloat(v19), asfloat(v19)));
        if (ex) v12 = asuint(mul_legacy(asfloat(v15), abs(asfloat(v12))));
        if (ex) v15 = uint(asfloat(v16));
        if (ex) v16 = uint(asfloat(v17));
        if (ex) v17 = 0x0u;
        if (ex) v11 = asuint(fmad(asfloat(v8), asfloat(v8), asfloat(v11)));
        if (ex) v35 = asuint(mul_legacy(asfloat(s88), asfloat(v12)));
        if (ex) v30 = (v16 << (0x8u & 31u)) | v15;
        if (ex) v11 = asuint(fmad(asfloat(v20), asfloat(v20), asfloat(v11)));
        if (ex) v18 = asuint(rsq_(asfloat(v11)));
        if (ex) v11 = uint(asfloat(v2));
        if (ex) v2 = 0x7fffffffu & v6;
        if (ex) v27 = 0x1fu & v11;
        if (ex) v11 = asuint(mul_legacy(asfloat(v8), asfloat(v18)));
        if (ex) v12 = asuint(mul_legacy(asfloat(v19), asfloat(v18)));
        if (ex) v10 = asuint(mul_legacy(asfloat(v18), asfloat(v20)));
        ex = ex && (0x0u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x1u;
        m2 = ex;
        ex = ex && (0x1u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x4u;
        m8 = ex;
        ex = ex && (0x2u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x2u;
        m10 = ex;
        ex = ex && (0x3u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x40u;
        m12 = ex;
        ex = ex && (0x4u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x10u;
        m14 = ex;
        ex = ex && (0x5u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x80u;
        m16 = ex;
        ex = ex && (0x6u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x8u;
        m18 = ex;
        ex = ex && (0x7u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x1000u;
        m20 = ex;
        ex = ex && (0x8u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x200u;
        m22 = ex;
        ex = ex && (0x9u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x4000u;
        m24 = ex;
        ex = ex && (0xau != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x8000u;
        m26 = ex;
        ex = ex && (0xbu != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x18000u;
        m28 = ex;
        ex = ex && (0xcu != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x40000u;
        m30 = ex;
        ex = ex && (0x1cu != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x2020u;
        m32 = ex;
        ex = ex && (0x1du != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x5u;
        m34 = ex;
        ex = ex && (0xdu != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x8001u;
        m36 = ex;
        ex = ex && (0xeu != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x18001u;
        m38 = ex;
        ex = ex && (0xfu != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x3u;
        m40 = ex;
        ex = ex && (0x10u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x1001u;
        m42 = ex;
        ex = ex && (0x11u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0xcu;
        m44 = ex;
        ex = ex && (0x12u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x2cu;
        m46 = ex;
        ex = ex && (0x13u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0xau;
        m48 = ex;
        ex = ex && (0x14u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x422u;
        m50 = ex;
        ex = ex && (0x15u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x622u;
        m52 = ex;
        ex = ex && (0x16u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x240u;
        m54 = ex;
        ex = ex && (0x17u != v27);
        j_005ec = j_005ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v17 = 0x8040u;
        m56 = ex;
        ex = ex && (0x18u != v27);
        if (ex) v17 = 0x8200u;
        m58 = ex;
        ex = ex && (0x19u != v27);
        vcc = ex && (0x1bu == v27);
        if (ex) v6 = vcc ? 0x21010u : 0x0u;
        vcc = ex && (0x1au != v27);
        if (ex) v17 = vcc ? v6 : 0x21000u;
    }
    live = live || j_005ec;
    if (live) {
        ex = m0;
        if (ex) v8 = asuint(fadd(asfloat(s64), -1.0f));
        if (ex) v6 = asuint(float(int(v22)));
        if (ex) v14 = asuint(fadd(asfloat(s65), -1.0f));
        if (ex) v38 = v5;
        if (ex) v23 = uint(int(asfloat(v8)));
        vcc = ex && (asfloat(v6) == asfloat(v8));
        if (ex) v6 = asuint(fmul(fadd(asfloat(v6), 0.5f), 2.0f));
        if (ex) v15 = uint(int(asfloat(v14)));
        m24 = ex;
        if (ex) v8 = med3_i32(v22, 0x0u, v23);
        if (ex) v18 = vcc ? 0xffffffffu : 0x1u;
        if (ex) v6 = asuint(fmad(asfloat(v6), asfloat(s66), -1.0f));
        if (ex) v20 = med3_i32(v21, 0x0u, v15);
        if (ex) v16 = v18 + v22;
        if (ex) v19 = med3_i32(v16, 0x0u, v23);
        if (ex) { float4 t = tex(e_0_540).Load(int3(uint2(v19, v20), 0)); v16 = asuint(t.x); }
        if (ex) v19 = asuint(float(int(v21)));
        vcc = ex && (asfloat(v19) == asfloat(v14));
        if (ex) v20 = vcc ? 0xffffffffu : 0x1u;
        if (ex) v14 = v20 + v21;
        vcc = ex && (v18 != v20);
        if (ex) v14 = med3_i32(v14, 0x0u, v15);
        if (ex) v15 = asuint(fmul(asfloat(asuint(float(int(v20)))), 2.0f));
        if (ex) { float4 t = tex(e_0_540).Load(int3(uint2(v8, v14), 0)); v8 = asuint(t.x); }
        if (ex) v14 = asuint(fmul(fadd(asfloat(v19), 0.5f), 2.0f));
        if (ex) v14 = asuint(fmad(fneg(asfloat(v14)), asfloat(s67), 1.0f));
        { uint2 w = raw_const(e_1_80, sh_1_80, 8u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); s10 = view_dword(w, 2u); s11 = view_dword(w, 3u); s12 = view_dword(w, 4u); s13 = view_dword(w, 5u); s14 = view_dword(w, 6u); s15 = view_dword(w, 7u); }
        { uint2 w = raw_const(e_1_80, sh_1_80, 40u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); s2 = view_dword(w, 2u); s3 = view_dword(w, 3u); }
        if (ex) v34 = asuint(fadd(asfloat(s9), 1.0f));
        if (ex) v19 = asuint(fmad(asfloat(s11), asfloat(v14), asfloat(s12)));
        if (ex) v23 = asuint(fmad(asfloat(s14), asfloat(v14), asfloat(s15)));
        if (ex) v36 = asuint(fmad(asfloat(v14), asfloat(s1), asfloat(s2)));
        if (ex) v14 = asuint(fmad(fneg(asfloat(v15)), asfloat(s67), asfloat(v14)));
        if (ex) v15 = asuint(fmul(asfloat(asuint(float(int(v18)))), 2.0f));
        if (ex) v2 = asuint(fsub(asfloat(v34), asfloat(v2)));
        if (ex) v39 = asuint(fmad(asfloat(s11), asfloat(v14), asfloat(s12)));
        if (ex) v41 = asuint(fmad(asfloat(s14), asfloat(v14), asfloat(s15)));
        if (ex) v42 = asuint(fmad(asfloat(v14), asfloat(s1), asfloat(s2)));
        if (ex) v15 = asuint(fmad(asfloat(v15), asfloat(s66), asfloat(v6)));
        if (ex) v2 = asuint(rcp_(asfloat(v2)));
        if (ex) v39 = asuint(fmad(asfloat(s10), asfloat(v6), asfloat(v39)));
        if (ex) v41 = asuint(fmad(asfloat(s13), asfloat(v6), asfloat(v41)));
        if (ex) v42 = asuint(fmad(asfloat(s0), asfloat(v6), asfloat(v42)));
        if (ex) v19 = asuint(fmad(asfloat(s10), asfloat(v15), asfloat(v19)));
        if (ex) v23 = asuint(fmad(asfloat(s13), asfloat(v15), asfloat(v23)));
        if (ex) v36 = asuint(fmad(asfloat(s0), asfloat(v15), asfloat(v36)));
        if (ex) v2 = asuint(mul_legacy(asfloat(s8), asfloat(v2)));
        if (ex) v14 = asuint(mul_legacy(asfloat(v2), asfloat(v25)));
        if (ex) v15 = asuint(mul_legacy(asfloat(v2), asfloat(v26)));
        if (ex) v6 = asuint(fsub(asfloat(v34), abs(asfloat(v16))));
        if (ex) v16 = asuint(mul_legacy(asfloat(v2), asfloat(v28)));
        if (ex) v6 = asuint(rcp_(asfloat(v6)));
        if (ex) v6 = asuint(mul_legacy(asfloat(s8), asfloat(v6)));
        if (ex) v19 = asuint(fmad(asfloat(v19), asfloat(v6), fneg(asfloat(v16))));
        if (ex) v23 = asuint(fmad(asfloat(v23), asfloat(v6), fneg(asfloat(v14))));
        if (ex) v6 = asuint(fmad(asfloat(v36), asfloat(v6), fneg(asfloat(v15))));
        if (ex) v8 = asuint(fsub(asfloat(v34), abs(asfloat(v8))));
        if (ex) v8 = asuint(rcp_(asfloat(v8)));
        if (ex) v8 = asuint(mul_legacy(asfloat(s8), asfloat(v8)));
        if (ex) v36 = asuint(fmad(asfloat(v42), asfloat(v8), fneg(asfloat(v15))));
        if (ex) v39 = asuint(fmad(asfloat(v39), asfloat(v8), fneg(asfloat(v16))));
        if (ex) v8 = asuint(fmad(asfloat(v41), asfloat(v8), fneg(asfloat(v14))));
        if (ex) v41 = asuint(mul_legacy(asfloat(v36), asfloat(v23)));
        if (ex) v41 = asuint(fmad(asfloat(v8), asfloat(v6), fneg(asfloat(v41))));
        if (ex) v6 = asuint(mul_legacy(asfloat(v39), asfloat(v6)));
        if (ex) v8 = asuint(mul_legacy(asfloat(v8), asfloat(v19)));
        if (ex) v6 = asuint(fmad(asfloat(v36), asfloat(v19), fneg(asfloat(v6))));
        if (ex) v8 = asuint(fmad(asfloat(v39), asfloat(v23), fneg(asfloat(v8))));
        if (ex) v19 = vcc ? 0xbf800000u : 0x3f800000u;
        if (ex) v36 = asuint(fsub(1.0f, asfloat(v40)));
        if (ex) v39 = 0x80u & v17;
        if (ex) v18 = asuint(mul_legacy(asfloat(v6), asfloat(v6)));
        if (ex) v18 = asuint(fmad(asfloat(v41), asfloat(v41), asfloat(v18)));
        if (ex) v18 = asuint(fmad(asfloat(v8), asfloat(v8), asfloat(v18)));
        if (ex) v18 = asuint(rsq_(asfloat(v18)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v18), asfloat(v19)));
        if (ex) v6 = asuint(mul_legacy(asfloat(v23), asfloat(v6)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v23), asfloat(v41)));
        if (ex) v8 = asuint(mul_legacy(asfloat(v23), asfloat(v8)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v6), asfloat(v6)));
        if (ex) v20 = asuint(fmad(asfloat(v18), asfloat(v18), asfloat(v20)));
        if (ex) v20 = asuint(fmad(asfloat(v8), asfloat(v8), asfloat(v20)));
        if (ex) v23 = asuint(rsq_(asfloat(v20)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v18), asfloat(v23)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v6), asfloat(v23)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v8), asfloat(v23)));
        ex = ex && (0x0u == v39);
        j_00fe0 = j_00fe0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v6 = 0x2400u & v17;
        m26 = ex;
        ex = ex && (0x0u == v6);
        j_009f0 = j_009f0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = 0x5u & v17;
        if (ex) v3 = 0x0u;
        m8 = ex;
        ex = ex && (0x5u != v4);
        j_009ec = j_009ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0x8001u & v17;
        if (ex) v4 = 0x3u & v17;
        if (ex) v6 = 0x1001u & v17;
        m2 = ex && (0x8001u == v3);
        vcc = ex && (0x3u == v4);
        m0 = ex && (0x1001u == v6);
        if (ex) v3 = 0x0u;
        m2 = m2 || vcc; scc = m2;
        m0 = m0 || m2; scc = m0;
        m0 = m0 != true; scc = m0;
        { bool t = m0; m2 = ex; ex = ex && t; scc = ex; }
        j_009ec = j_009ec || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0xcu & v17;
        m10 = ex;
        ex = ex && (0xcu == v3);
        if (ex) v3 = 0x10u | v17;
        vcc = ex && (0.0f < asfloat(v5));
        if (ex) v4 = vcc ? v3 : v17;
        ex = m10 && !ex; scc = ex;
        j_009e0 = j_009e0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0xau & v17;
        m12 = ex;
        ex = ex && (0xau == v3);
        if (ex) v3 = 0x10u | v17;
        vcc = ex && (0.0f < asfloat(v5));
        if (ex) v4 = vcc ? v3 : v17;
        ex = m12 && !ex; scc = ex;
        j_009e0 = j_009e0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = 0x8040u & v17;
        if (ex) v3 = 0x0u;
        m14 = ex;
        ex = ex && (0x8040u != v4);
        j_009d4 = j_009d4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0x1000u & v17;
        m16 = ex;
        ex = ex && (0x0u == v3);
        j_00984 = j_00984 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0x10u & v17;
        m18 = ex;
        ex = ex && (0x0u == v3);
        j_00944 = j_00944 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v6 = 0x4201u & v17;
        if (ex) v3 = 0x0u;
        if (ex) v4 = v17;
        m20 = ex;
        ex = ex && (0x0u == v6);
        vcc = ex && (0x0u != v17);
        m0 = ex && (0.0f < asfloat(v5));
        if (ex) v4 = 0x10u | v17;
        vcc = m0 && vcc; scc = vcc;
        if (ex) v3 = vcc ? v5 : 0x0u;
        if (ex) v4 = vcc ? v4 : v17;
        ex = m20;
    }
    live = live || j_00944;
    if (live) {
        ex = m18 && !ex; scc = ex;
        j_00980 = j_00980 || (!ex); live = !(!ex);
    }
    if (live) {
        m0 = ex;
        ex = ex && (0x1bu == v27);
        if (ex) v3 = asuint(mul_legacy(255.0f, asfloat(v5)));
        if (ex) v3 = uint(asfloat(v3));
        if (ex) v3 = bfe_u32(v3, 0x4u, 0x4u);
        if (ex) v3 = asuint(float(v3 & 0xffu));
        if (ex) v38 = asuint(mul_legacy(0.0666666701f, asfloat(v3)));
        ex = m0;
        if (ex) v4 = v17;
        if (ex) v3 = v38;
    }
    live = live || j_00980;
    if (live) {
        ex = m18;
    }
    live = live || j_00984;
    if (live) {
        ex = m16 && !ex; scc = ex;
        j_009cc = j_009cc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = 0x20010u & v17;
        if (ex) v3 = 0x0u;
        m0 = ex;
        ex = ex && (0x20010u == v4);
        if (ex) v3 = asuint(mul_legacy(255.0f, asfloat(v5)));
        if (ex) v3 = uint(asfloat(v3));
        if (ex) v3 = bfe_u32(v3, 0x4u, 0x4u);
        if (ex) v3 = asuint(float(v3 & 0xffu));
        if (ex) v3 = asuint(mul_legacy(0.0666666701f, asfloat(v3)));
        ex = m0;
        if (ex) v4 = v17;
    }
    live = live || j_009cc;
    if (live) {
        ex = m16;
        if (ex) v17 = v4;
    }
    live = live || j_009d4;
    if (live) {
        ex = m14;
        if (ex) v4 = v17;
        if (ex) v38 = v3;
    }
    live = live || j_009e0;
    if (live) {
        ex = m10;
        if (ex) v17 = v4;
        if (ex) v3 = v38;
    }
    live = live || j_009ec;
    if (live) {
        ex = m8;
    }
    live = live || j_009f0;
    if (live) {
        ex = m26 && !ex; scc = ex;
        j_00fd8 = j_00fd8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v5 = asuint(float(v21));
        if (ex) v6 = asuint(float(v22));
        if (ex) v39 = 0x2000u & v17;
        if (ex) v6 = asuint(fmad(asfloat(s64), asfloat(v5), asfloat(v6)));
        if (ex) v5 = uint(asfloat(v6));
        if (ex) v6 = v5 >> (0x5u & 31u);
        if (ex) v5 = 0x1u << (v5 & 31u);
        if (ex) { float4 t = tex(e_0_480).Load(int3(uint2(v22, v21), 0)); v44 = asuint(t.x); v45 = asuint(t.y); v46 = asuint(t.z); v47 = asuint(t.w); }
        m20 = ex;
        if (ex) v38 = typed_x(e_0_a0, v6);
        if (ex) { float4 t = tex(e_0_740).Load(int3(uint2(v22, v21), 0)); v40 = asuint(t.x); v41 = asuint(t.y); v42 = asuint(t.z); v43 = asuint(t.w); }
        if (ex) v6 = asuint(mul_legacy(255.0f, asfloat(v44)));
        if (ex) v8 = asuint(mul_legacy(255.0f, asfloat(v45)));
        if (ex) v23 = asuint(mul_legacy(255.0f, asfloat(v46)));
        if (ex) v5 = v5 & v38;
        if (ex) v6 = uint(asfloat(v6));
        if (ex) v8 = uint(asfloat(v8));
        if (ex) v23 = uint(asfloat(v23));
        if (ex) v6 = (v8 << (0x8u & 31u)) | v6;
        if (ex) v8 = (v23 << (0x10u & 31u)) | v6;
        if (ex) v6 = 0xfffu & v6;
        if (ex) v8 = bfe_u32(v8, 0xcu, 0xcu);
        if (ex) v6 = asuint(float(v6));
        if (ex) v8 = asuint(float(v8));
        if (ex) v6 = asuint(fmad(0.000488400517f, asfloat(v6), -1.0f));
        if (ex) v8 = asuint(fmad(0.000488400517f, asfloat(v8), -1.0f));
        if (ex) v23 = asuint(fsub(1.0f, abs(asfloat(v6))));
        vcc = ex && (0.0f <= asfloat(v8));
        if (ex) v44 = asuint(fsub(asfloat(v23), abs(asfloat(v8))));
        if (ex) v23 = asuint(saturate(pmax(fneg(asfloat(v44)), fneg(asfloat(v44)))));
        if (ex) v38 = vcc ? asuint(fneg(asfloat(v23))) : asuint(asfloat(v23));
        vcc = ex && (0.0f <= asfloat(v6));
        if (ex) v38 = asuint(fadd(asfloat(v38), asfloat(v8)));
        if (ex) v23 = vcc ? asuint(fneg(asfloat(v23))) : asuint(asfloat(v23));
        if (ex) v6 = asuint(fadd(asfloat(v23), asfloat(v6)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v38), asfloat(v38)));
        if (ex) v23 = asuint(fmad(asfloat(v6), asfloat(v6), asfloat(v23)));
        if (ex) v23 = asuint(fmad(asfloat(v44), asfloat(v44), asfloat(v23)));
        if (ex) v45 = asuint(rsq_(asfloat(v23)));
        if (ex) v23 = asuint(fsub(1.0f, asfloat(v47)));
        if (ex) v8 = asuint(mul_legacy(asfloat(v6), asfloat(v45)));
        if (ex) v38 = asuint(mul_legacy(asfloat(v38), asfloat(v45)));
        if (ex) v6 = asuint(mul_legacy(asfloat(v45), asfloat(v44)));
        ex = ex && (0x0u == v39);
        j_00ecc = j_00ecc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v39 = v17 >> (0xau & 31u);
        if (ex) v44 = 0x0u;
        m22 = ex;
        if (ex) v43 = 0x1u & v39;
        if (ex) v39 = 0x0u;
        ex = ex && (0x1u == v43);
        j_00ec4 = j_00ec4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v35 = asuint(mul_legacy(255.0f, asfloat(v37)));
        if (ex) v37 = asuint(mul_legacy(255.0f, asfloat(v41)));
        if (ex) v41 = 0x0u;
        if (ex) v47 = 0x3f800000u;
        if (ex) v39 = uint(asfloat(v35));
        if (ex) v35 = asuint(mul_legacy(255.0f, asfloat(v40)));
        if (ex) v40 = uint(asfloat(v37));
        if (ex) v44 = v41;
        if (ex) v45 = v47;
        if (ex) v39 = bfe_u32(v39, 0x6u, 0x1u);
        if (ex) v35 = uint(asfloat(v35));
        if (ex) v37 = v40 << (0x8u & 31u);
        if (ex) v43 = v41;
        if (ex) v48 = v41;
        if (ex) v46 = v41;
        if (ex) v49 = v47;
        if (ex) v37 = (v37 & 0x700u) | v35;
        if (ex) v35 = 0x8u & v40;
        if (ex) v40 = v41;
        if (ex) v50 = v10;
        if (ex) v51 = v12;
        if (ex) v52 = v11;
        vcc = ex && (0x0u == v35);
        m28 = ex;
        if (ex) v35 = vcc ? v42 : 0x0u;
        ex = ex && (0x7ffu != v37);
        j_00d44 = j_00d44 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v50 = v10;
        if (ex) v51 = v12;
        if (ex) v52 = v11;
        m30 = ex;
        if (ex) { uint2 w = raw_at(e_0_1e0, sh_0_1e0, v37 * STRIDE_0_1e0 + 0u); v53 = view_dword(w, 0u); v54 = view_dword(w, 1u); v55 = view_dword(w, 2u); }
        if (ex) { uint2 w = raw_at(e_0_1e0, sh_0_1e0, v37 * STRIDE_0_1e0 + 12u); v43 = view_dword(w, 0u); v44 = view_dword(w, 1u); v45 = view_dword(w, 2u); }
        if (ex) v40 = asuint(mul_legacy(asfloat(v54), asfloat(v44)));
        if (ex) v40 = asuint(fmad(asfloat(v53), asfloat(v43), asfloat(v40)));
        if (ex) v40 = asuint(fmad(asfloat(v55), asfloat(v45), asfloat(v40)));
        if (ex) v41 = asuint(fmad(asfloat(v44), fneg(asfloat(v40)), asfloat(v54)));
        if (ex) v47 = asuint(fmad(asfloat(v43), fneg(asfloat(v40)), asfloat(v53)));
        if (ex) v40 = asuint(fmad(asfloat(v45), fneg(asfloat(v40)), asfloat(v55)));
        if (ex) v46 = asuint(mul_legacy(asfloat(v41), asfloat(v41)));
        if (ex) v46 = asuint(fmad(asfloat(v47), asfloat(v47), asfloat(v46)));
        if (ex) v46 = asuint(fmad(asfloat(v40), asfloat(v40), asfloat(v46)));
        if (ex) v48 = asuint(rsq_(asfloat(v46)));
        if (ex) v49 = asuint(mul_legacy(asfloat(v47), asfloat(v48)));
        if (ex) v47 = asuint(mul_legacy(asfloat(v45), asfloat(v53)));
        if (ex) v46 = asuint(mul_legacy(asfloat(v41), asfloat(v48)));
        if (ex) v41 = asuint(mul_legacy(asfloat(v44), asfloat(v55)));
        if (ex) v40 = asuint(mul_legacy(asfloat(v40), asfloat(v48)));
        if (ex) v47 = asuint(fmad(asfloat(v43), asfloat(v55), fneg(asfloat(v47))));
        if (ex) v41 = asuint(fmad(asfloat(v45), asfloat(v54), fneg(asfloat(v41))));
        if (ex) v54 = asuint(mul_legacy(asfloat(v43), asfloat(v54)));
        if (ex) v48 = asuint(mul_legacy(asfloat(v47), asfloat(v47)));
        if (ex) v53 = asuint(fmad(asfloat(v44), asfloat(v53), fneg(asfloat(v54))));
        if (ex) v48 = asuint(fmad(asfloat(v41), asfloat(v41), asfloat(v48)));
        if (ex) v48 = asuint(fmad(asfloat(v53), asfloat(v53), asfloat(v48)));
        if (ex) v54 = asuint(rsq_(asfloat(v48)));
        if (ex) v48 = asuint(mul_legacy(asfloat(v41), asfloat(v54)));
        if (ex) v47 = asuint(mul_legacy(asfloat(v47), asfloat(v54)));
        if (ex) v41 = asuint(mul_legacy(asfloat(v53), asfloat(v54)));
        ex = ex && (1.0f > asfloat(v42));
        j_00d44 = j_00d44 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_0_840, 56u); s32 = view_dword(w, 0u); s33 = view_dword(w, 1u); }
        s0 = 0x0u;
        s1 = 0xc00000u;
        s2 = 0x18500000u;
        s3 = 0x0u;
        if (ex) v42 = asuint(fsub(1.0f, asfloat(v42)));
        if (ex) v50 = asuint(mul_legacy(asfloat(s33), asfloat(v3)));
        if (ex) v51 = asuint(mul_legacy(asfloat(s33), asfloat(v4)));
        if (ex) { float4 t = tex(e_0_2c0).SampleLevel(SAMPLER_00000000_00c00000_18500000_00000000, float2(asfloat(v50), asfloat(v51)), 0.0f); v50 = asuint(t.x); v51 = asuint(t.y); }
        if (ex) v51 = asuint(fmad(asfloat(v51), 2.0f, -1.0f));
        if (ex) v50 = asuint(fmad(asfloat(v50), 2.0f, -1.0f));
        if (ex) v51 = asuint(mul_legacy(asfloat(s32), asfloat(v51)));
        if (ex) v50 = asuint(mul_legacy(asfloat(s32), asfloat(v50)));
        if (ex) v52 = asuint(mul_legacy(asfloat(v51), asfloat(v47)));
        if (ex) v53 = asuint(mul_legacy(asfloat(v51), asfloat(v48)));
        if (ex) v51 = asuint(mul_legacy(asfloat(v51), asfloat(v41)));
        if (ex) v52 = asuint(fmad(asfloat(v50), asfloat(v46), asfloat(v52)));
        if (ex) v53 = asuint(fmad(asfloat(v50), asfloat(v49), asfloat(v53)));
        if (ex) v51 = asuint(fmad(asfloat(v50), asfloat(v40), asfloat(v51)));
        if (ex) v54 = asuint(fmad(asfloat(v52), asfloat(v42), asfloat(v12)));
        if (ex) v50 = asuint(fmad(asfloat(v53), asfloat(v42), asfloat(v11)));
        if (ex) v42 = asuint(fmad(asfloat(v51), asfloat(v42), asfloat(v10)));
        if (ex) v52 = asuint(mul_legacy(asfloat(v54), asfloat(v54)));
        if (ex) v52 = asuint(fmad(asfloat(v50), asfloat(v50), asfloat(v52)));
        if (ex) v52 = asuint(fmad(asfloat(v42), asfloat(v42), asfloat(v52)));
        if (ex) v53 = asuint(rsq_(asfloat(v52)));
        if (ex) v52 = asuint(mul_legacy(asfloat(v50), asfloat(v53)));
        if (ex) v51 = asuint(mul_legacy(asfloat(v54), asfloat(v53)));
        if (ex) v50 = asuint(mul_legacy(asfloat(v42), asfloat(v53)));
    }
    live = live || j_00d44;
    if (live) {
        ex = m28;
        if (ex) v38 = asuint(fsub(asfloat(v38), asfloat(v51)));
        if (ex) v8 = asuint(fsub(asfloat(v8), asfloat(v52)));
        if (ex) v6 = asuint(fsub(asfloat(v6), asfloat(v50)));
        vcc = ex && (0x7ffu != v37);
        m0 = ex && (0.0196078438f < asfloat(v35));
        if (ex) v51 = asuint(fmad(asfloat(v38), asfloat(v23), asfloat(v51)));
        if (ex) v52 = asuint(fmad(asfloat(v8), asfloat(v23), asfloat(v52)));
        if (ex) v50 = asuint(fmad(asfloat(v6), asfloat(v23), asfloat(v50)));
        if (ex) v37 = 0x1u | v17;
        m0 = m0 && vcc; scc = m0;
        if (ex) v8 = asuint(mul_legacy(asfloat(v51), asfloat(v51)));
        if (ex) v8 = asuint(fmad(asfloat(v52), asfloat(v52), asfloat(v8)));
        if (ex) v8 = asuint(fmad(asfloat(v50), asfloat(v50), asfloat(v8)));
        if (ex) v6 = asuint(rsq_(asfloat(v8)));
        if (ex) v8 = asuint(mul_legacy(asfloat(v6), asfloat(v52)));
        if (ex) v38 = asuint(mul_legacy(asfloat(v6), asfloat(v51)));
        if (ex) v6 = asuint(mul_legacy(asfloat(v6), asfloat(v50)));
        { bool t = m0; m8 = ex; ex = ex && t; scc = ex; }
        j_00eb4 = j_00eb4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = asuint(fmad(asfloat(v4), 2.0f, -1.0f));
        if (ex) v3 = asuint(fmad(asfloat(v3), 2.0f, -1.0f));
        { uint2 w = cbv_at(e_0_840, 80u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); s2 = view_dword(w, 2u); s3 = view_dword(w, 3u); }
        if (ex) v37 = 0x805u | v17;
        { uint2 w = cbv_at(e_0_840, 64u); s10 = view_dword(w, 0u); }
        if (ex) v36 = asuint(mul_legacy(asfloat(v4), asfloat(v4)));
        if (ex) v42 = asuint(mul_legacy(asfloat(v46), asfloat(v3)));
        if (ex) v17 = asuint(mul_legacy(asfloat(v49), asfloat(v3)));
        if (ex) v36 = asuint(fmad(asfloat(v3), asfloat(v3), asfloat(v36)));
        if (ex) v42 = asuint(fmad(asfloat(v47), asfloat(v4), asfloat(v42)));
        if (ex) v3 = asuint(mul_legacy(asfloat(v40), asfloat(v3)));
        if (ex) v17 = asuint(fmad(asfloat(v48), asfloat(v4), asfloat(v17)));
        if (ex) v36 = asuint(sqrt_(asfloat(v36)));
        if (ex) v46 = asuint(mul_legacy(asfloat(v42), asfloat(v42)));
        if (ex) v3 = asuint(fmad(asfloat(v41), asfloat(v4), asfloat(v3)));
        if (ex) v46 = asuint(fmad(asfloat(v17), asfloat(v17), asfloat(v46)));
        if (ex) v36 = asuint(saturate(mul_legacy(asfloat(s0), asfloat(v36))));
        if (ex) v46 = asuint(fmad(asfloat(v3), asfloat(v3), asfloat(v46)));
        if (ex) v36 = asuint(log2_(asfloat(v36)));
        if (ex) v4 = asuint(rsq_(asfloat(v46)));
        if (ex) v36 = asuint(mul_legacy(asfloat(s2), asfloat(v36)));
        if (ex) v17 = asuint(fmad(fneg(asfloat(v17)), asfloat(v4), fneg(asfloat(v43))));
        if (ex) v36 = asuint(exp2_(asfloat(v36)));
        if (ex) v3 = asuint(fmad(fneg(asfloat(v3)), asfloat(v4), fneg(asfloat(v45))));
        if (ex) v40 = asuint(mul_legacy(asfloat(s1), asfloat(v17)));
        if (ex) v43 = asuint(fmad(asfloat(s1), asfloat(v17), asfloat(v43)));
        if (ex) v17 = asuint(fmad(fneg(asfloat(v42)), asfloat(v4), fneg(asfloat(v44))));
        if (ex) v4 = asuint(mul_legacy(asfloat(s1), asfloat(v3)));
        if (ex) v45 = asuint(fmad(asfloat(s1), asfloat(v3), asfloat(v45)));
        if (ex) v43 = asuint(fmad(fneg(asfloat(v36)), asfloat(v40), asfloat(v43)));
        if (ex) v40 = asuint(mul_legacy(asfloat(s1), asfloat(v17)));
        if (ex) v44 = asuint(fmad(asfloat(s1), asfloat(v17), asfloat(v44)));
        if (ex) v45 = asuint(fmad(fneg(asfloat(v36)), asfloat(v4), asfloat(v45)));
        if (ex) v44 = asuint(fmad(fneg(asfloat(v36)), asfloat(v40), asfloat(v44)));
        if (ex) v36 = s10;
        if (ex) v17 = asuint(mul_legacy(asfloat(v44), asfloat(v44)));
        if (ex) v17 = asuint(fmad(asfloat(v43), asfloat(v43), asfloat(v17)));
        if (ex) v17 = asuint(fmad(asfloat(v45), asfloat(v45), asfloat(v17)));
        if (ex) v3 = asuint(rsq_(asfloat(v17)));
        if (ex) v17 = asuint(fmad(asfloat(v44), asfloat(v3), fneg(asfloat(v12))));
        if (ex) v4 = asuint(fmad(asfloat(v43), asfloat(v3), fneg(asfloat(v11))));
        if (ex) v12 = asuint(fmad(asfloat(v17), asfloat(v35), asfloat(v12)));
        if (ex) v17 = asuint(fmad(asfloat(v45), asfloat(v3), fneg(asfloat(v10))));
        if (ex) v11 = asuint(fmad(asfloat(v4), asfloat(v35), asfloat(v11)));
        if (ex) v4 = asuint(mul_legacy(asfloat(v12), asfloat(v12)));
        if (ex) v10 = asuint(fmad(asfloat(v17), asfloat(v35), asfloat(v10)));
        if (ex) v4 = asuint(fmad(asfloat(v11), asfloat(v11), asfloat(v4)));
        if (ex) v4 = asuint(fmad(asfloat(v10), asfloat(v10), asfloat(v4)));
        if (ex) v17 = asuint(rsq_(asfloat(v4)));
        if (ex) v11 = asuint(mul_legacy(asfloat(v11), asfloat(v17)));
        if (ex) v12 = asuint(mul_legacy(asfloat(v12), asfloat(v17)));
        if (ex) v10 = asuint(mul_legacy(asfloat(v10), asfloat(v17)));
    }
    live = live || j_00eb4;
    if (live) {
        ex = m8;
        if (ex) v17 = v37;
        if (ex) v44 = v23;
        if (ex) v35 = 0x0u;
    }
    live = live || j_00ec4;
    if (live) {
        ex = m22;
        if (ex) v3 = 0x0u;
    }
    live = live || j_00ecc;
    if (live) {
        ex = m20 && !ex; scc = ex;
        j_00f7c = j_00f7c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = asuint(mul_legacy(255.0f, asfloat(v40)));
        vcc = ex && (0x0u != v5);
        if (ex) v17 = 0x10u | v17;
        if (ex) v39 = 0x0u;
        m0 = ex;
        if (ex) v4 = uint(asfloat(v3));
        if (ex) v3 = vcc ? v23 : 0x0u;
        if (ex) v4 = (v4 & 0x80u) | v5;
        ex = ex && (0x0u != v4);
        if (ex) v4 = asuint(mul_legacy(255.0f, asfloat(v37)));
        if (ex) v4 = uint(asfloat(v4));
        if (ex) v39 = bfe_u32(v4, 0x6u, 0x1u);
        ex = m0;
        if (ex) v44 = 0x0u;
        { bool t = vcc; m0 = ex; ex = ex && t; scc = ex; }
        j_00f70 = j_00f70 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = asuint(fsub(asfloat(v38), asfloat(v12)));
        if (ex) v8 = asuint(fsub(asfloat(v8), asfloat(v11)));
        if (ex) v6 = asuint(fsub(asfloat(v6), asfloat(v10)));
        if (ex) v44 = v23;
        if (ex) v4 = asuint(fmad(asfloat(v3), asfloat(v4), asfloat(v12)));
        if (ex) v8 = asuint(fmad(asfloat(v3), asfloat(v8), asfloat(v11)));
        if (ex) v3 = asuint(fmad(asfloat(v3), asfloat(v6), asfloat(v10)));
        if (ex) v35 = asuint(mul_legacy(asfloat(v4), asfloat(v4)));
        if (ex) v35 = asuint(fmad(asfloat(v8), asfloat(v8), asfloat(v35)));
        if (ex) v35 = asuint(fmad(asfloat(v3), asfloat(v3), asfloat(v35)));
        if (ex) v6 = asuint(rsq_(asfloat(v35)));
        if (ex) v8 = asuint(mul_legacy(asfloat(v6), asfloat(v8)));
        if (ex) v38 = asuint(mul_legacy(asfloat(v6), asfloat(v4)));
        if (ex) v6 = asuint(mul_legacy(asfloat(v6), asfloat(v3)));
    }
    live = live || j_00f70;
    if (live) {
        ex = m0;
        if (ex) v35 = 0x0u;
        if (ex) v3 = v43;
    }
    live = live || j_00f7c;
    if (live) {
        ex = m20;
        if (ex) v4 = (v17 & 0x400u) | v5;
        m0 = ex && (0x0u != v39);
        vcc = ex && (0x0u != v4);
        m0 = vcc && m0; scc = m0;
        { bool t = m0; m0 = ex; ex = ex && t; scc = ex; }
        j_00fd8 = j_00fd8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v23 = asuint(fsub(asfloat(v38), asfloat(v12)));
        if (ex) v5 = asuint(fsub(asfloat(v8), asfloat(v11)));
        if (ex) v12 = asuint(fmad(asfloat(v44), asfloat(v23), asfloat(v12)));
        if (ex) v23 = asuint(fsub(asfloat(v6), asfloat(v10)));
        if (ex) v11 = asuint(fmad(asfloat(v44), asfloat(v5), asfloat(v11)));
        if (ex) v5 = asuint(mul_legacy(asfloat(v12), asfloat(v12)));
        if (ex) v10 = asuint(fmad(asfloat(v44), asfloat(v23), asfloat(v10)));
        if (ex) v5 = asuint(fmad(asfloat(v11), asfloat(v11), asfloat(v5)));
        if (ex) v5 = asuint(fmad(asfloat(v10), asfloat(v10), asfloat(v5)));
        if (ex) v5 = asuint(rsq_(asfloat(v5)));
        if (ex) v11 = asuint(mul_legacy(asfloat(v5), asfloat(v11)));
        if (ex) v12 = asuint(mul_legacy(asfloat(v5), asfloat(v12)));
        if (ex) v10 = asuint(mul_legacy(asfloat(v5), asfloat(v10)));
    }
    live = live || j_00fd8;
    if (live) {
        ex = m26;
        if (ex) v38 = v3;
    }
    live = live || j_00fe0;
    if (live) {
        ex = m24;
        if (ex) v3 = 0x0u;
        if (ex) v23 = 0x7u & v13;
        if (ex) v6 = 0x0u;
        m66 = ex;
        if (ex) v4 = v3;
        if (ex) v5 = v3;
        if (ex) v8 = v3;
        ex = ex && (0x7u != v23);
        j_07d78 = j_07d78 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0x490u & v17;
        m68 = ex;
        ex = ex && (0x0u == v3);
        j_046f4 = j_046f4 || (!ex); live = !(!ex);
    }
    if (live) {
        m74 = ex;
        { s0 = c_1_0_272_0; s1 = c_1_0_272_1; s2 = c_1_0_272_2; s3 = c_1_0_272_3; }
        if (ex) v6 = asuint(mul_legacy(asfloat(s1), asfloat(v12)));
        if (ex) v3 = asuint(fmad(asfloat(v11), fneg(asfloat(s0)), fneg(asfloat(v6))));
        if (ex) v6 = 0x0u;
        if (ex) v3 = asuint(fmad(fneg(asfloat(v10)), asfloat(s2), asfloat(v3)));
        if (ex) v37 = asuint(fadd(0.01f, asfloat(v3)));
        if (ex) v3 = 0x0u;
        if (ex) v4 = v3;
        if (ex) v5 = v3;
        if (ex) v8 = v3;
        ex = ex && (0.0f <= asfloat(v37));
        j_046f0 = j_046f0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) { float4 t = tex(e_0_4a0).Load(int3(uint2(v22, v21), 0)); v3 = asuint(t.x); }
        { uint2 w = raw_const(e_1_80, sh_1_80, 8u); s8 = view_dword(w, 0u); }
        if (ex) v4 = v17 >> (0x6u & 31u);
        vcc = ex && (0.0f == asfloat(v36));
        if (ex) v8 = 0x3f800000u;
        if (ex) v4 = 0x1u & v4;
        { uint2 w = cbv_at(e_1_120, 280u); s20 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_120, 48u); s52 = view_dword(w, 0u); s53 = view_dword(w, 1u); s54 = view_dword(w, 2u); s55 = view_dword(w, 3u); }
        m0 = ex && (0x1u == v4);
        vcc = vcc && m0; scc = vcc;
        s2 = s20 >> (0x1u & 31u); scc = s2 != 0u;
        s2 = 0x1u & s2; scc = s2 != 0u;
        scc = s2 == 0x1u;
        m78 = scc ? ex : false;
        if (ex) v3 = asuint(fsub(asfloat(v34), asfloat(v3)));
        if (ex) v3 = asuint(rcp_(asfloat(v3)));
        if (ex) v3 = asuint(mul_legacy(asfloat(s8), asfloat(v3)));
        if (ex) v34 = vcc ? v3 : v2;
        vcc = ex && !m72; scc = vcc;
        if (ex) v39 = asuint(fmad(asfloat(v34), asfloat(v28), asfloat(s52)));
        if (ex) v40 = asuint(fmad(asfloat(v34), asfloat(v25), asfloat(s53)));
        if (ex) v41 = asuint(fmad(asfloat(v34), asfloat(v26), asfloat(s54)));
        j_01250 = j_01250 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v3 = 0x0u;
        if (ex) v37 = 0x3f800000u;
        { uint2 w = raw_const(e_0_120, sh_0_120, 580u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_e0, 528u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); s10 = view_dword(w, 2u); s11 = view_dword(w, 3u); s12 = view_dword(w, 4u); s13 = view_dword(w, 5u); s14 = view_dword(w, 6u); s15 = view_dword(w, 7u); }
        { uint2 w = cbv_at(e_1_e0, 560u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); s2 = view_dword(w, 2u); s3 = view_dword(w, 3u); }
        if (ex) v4 = asuint(mul_legacy(asfloat(s8), asfloat(v39)));
        if (ex) v5 = asuint(mul_legacy(asfloat(s12), asfloat(v39)));
        if (ex) v6 = asuint(mul_legacy(asfloat(s0), asfloat(v39)));
        if (ex) v4 = asuint(fmad(asfloat(s9), asfloat(v40), asfloat(v4)));
        if (ex) v5 = asuint(fmad(asfloat(s13), asfloat(v40), asfloat(v5)));
        if (ex) v6 = asuint(fmad(asfloat(s1), asfloat(v40), asfloat(v6)));
        if (ex) v4 = asuint(fmad(asfloat(s10), asfloat(v41), asfloat(v4)));
        if (ex) v5 = asuint(fmad(asfloat(s14), asfloat(v41), asfloat(v5)));
        if (ex) v6 = asuint(fmad(asfloat(s2), asfloat(v41), asfloat(v6)));
        if (ex) v8 = asuint(fadd(asfloat(s11), asfloat(v4)));
        if (ex) v36 = asuint(fadd(asfloat(s15), asfloat(v5)));
        if (ex) v6 = asuint(fadd(asfloat(s3), asfloat(v6)));
        if (ex) v4 = asuint(fmad(asfloat(v8), 2.0f, -1.0f));
        if (ex) v5 = asuint(fmad(asfloat(v36), 2.0f, -1.0f));
        m0 = ex && (abs(asfloat(v4)) <= 1.0f);
        m2 = ex && (abs(asfloat(v5)) <= 1.0f);
        if (ex) v42 = 0x7fffffffu & v4;
        if (ex) v43 = 0x7fffffffu & v5;
        if (ex) v4 = v3;
        if (ex) v5 = v3;
        m0 = m0 && m2; scc = m0;
        { bool t = m0; m18 = ex; ex = ex && t; scc = ex; }
        j_0121c = j_0121c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0x3f800000u;
        s0 = 0x92u;
        s1 = 0xc00000u;
        s2 = 0x14500000u;
        s3 = 0x0u;
        if (ex) { float4 t = tex(e_0_4e0).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v8), asfloat(v36)), asfloat(v3)); v3 = asuint(t.x); v4 = asuint(t.y); v5 = asuint(t.z); }
        if (ex) v8 = asuint(vmax(asfloat(v42), asfloat(v43)));
        if (ex) v8 = asuint(fadd(-0.9f, asfloat(v8)));
        if (ex) v37 = asuint(saturate(mul_legacy(10.0f, asfloat(v8))));
    }
    live = live || j_0121c;
    if (live) {
        ex = m18;
        if (ex) v3 = asuint(fmad(asfloat(v4), asfloat(v6), fneg(asfloat(v3))));
        if (ex) v3 = asuint(max_zero(asfloat(v3)));
        if (ex) v3 = asuint(vmin(asfloat(v5), asfloat(v3)));
        if (ex) v3 = asuint(mul_legacy(-1.442695f, asfloat(v3)));
        if (ex) v3 = asuint(exp2_(asfloat(v3)));
        if (ex) v8 = asuint(saturate(fadd(asfloat(v3), asfloat(s17))));
        if (ex) v3 = asuint(fsub(asfloat(s16), asfloat(v8)));
        if (ex) v8 = asuint(fmad(asfloat(v3), asfloat(v37), asfloat(v8)));
    }
    live = live || j_01250;
    if (live) {
        s89 = s20 & 0x2u; scc = s89 != 0u;
        if (ex) v36 = uint(int(asfloat(v24)));
        if (ex) v37 = uint(int(asfloat(v29)));
        if (ex) v4 = 0x0u;
        if (ex) v6 = asuint(mul_legacy(asfloat(v34), asfloat(v31)));
        if (ex) v3 = 0x3fu & v36;
        if (ex) v5 = 0x3fu & v37;
        m0 = ex && (0.0f < asfloat(v38));
        vcc = ex && (0x0u == v23);
        if (ex) v38 = asuint(mul_legacy(asfloat(v34), asfloat(v32)));
        if (ex) v32 = asuint(mul_legacy(asfloat(v34), asfloat(v33)));
        { uint2 w = raw_const(e_0_140, sh_0_140, 1520u); s54 = view_dword(w, 0u); }
        if (ex) { float4 t = tex_array(e_0_5e0).Load(int4(uint3(v3, v5, v4), 0)); v3 = asuint(t.x); }
        s2 = s54 & 0x3fu; scc = s2 != 0u;
        if (ex) v5 = asuint(float(s2 & 0xffu));
        { uint2 w = cbv_at(e_1_e0, 136u); s52 = view_dword(w, 0u); s53 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_e0, 452u); s2 = view_dword(w, 0u); }
        scc = s2 != 0x0u;
        m84 = scc ? ex : false;
        scc = s52 != 0x0u;
        m82 = scc ? ex : false;
        m2 = vcc && m0; scc = m2;
        if (ex) v3 = asuint(fmad(0.618034f, asfloat(v5), asfloat(v3)));
        if (ex) v24 = asuint(fract_(asfloat(v3)));
        if (ex) v3 = asuint(trunc_(asfloat(v24)));
        if (ex) v3 = asuint(fsub(asfloat(v24), asfloat(v3)));
        if (ex) v29 = asuint(sin_turns(asfloat(v3)));
        if (ex) v31 = asuint(cos_turns(asfloat(v3)));
        if (ex) v3 = v4;
        { bool t = m2; m2 = ex; ex = ex && t; scc = ex; }
        j_01360 = j_01360 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) { uint2 w = raw_at(e_0_260, sh_0_260, v30 * STRIDE_0_260 + 12u); v3 = view_dword(w, 0u); }
        if (ex) v3 = v3 >> (0x10u & 31u);
        if (ex) { uint2 w = raw_at(e_0_60, sh_0_60, v3 * STRIDE_0_60 + 24u); v3 = view_dword(w, 0u); }
        if (ex) v4 = 0x300000u & v3;
        if (ex) v3 = bfe_u32(v3, 0x14u, 0x1u);
        vcc = ex && (0x200000u == v4);
        if (ex) v4 = vcc ? 0x1u : 0x0u;
    }
    live = live || j_01360;
    if (live) {
        ex = m2;
        m2 = ex && (0x0u != v3);
        if (ex) v30 = 0x0u;
        if (ex) v3 = 0x3f800000u;
        { uint2 w = cbv_at(e_1_e0, 60u); s8 = view_dword(w, 0u); }
        scc = s8 != 0x0u;
        j_02648 = j_02648 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v5 = asuint(mul_legacy(asfloat(v12), asfloat(v25)));
        vcc = ex && (0x6u != v27);
        if (ex) v5 = asuint(fmad(asfloat(v11), fneg(asfloat(v28)), fneg(asfloat(v5))));
        if (ex) v5 = asuint(fmad(fneg(asfloat(v10)), asfloat(v26), asfloat(v5)));
        if (ex) v3 = asuint(mul_legacy(asfloat(v5), asfloat(v35)));
        if (ex) v5 = asuint(mul_legacy(asfloat(s88), -0.5f));
        { s12 = c_1_e0_80_0; s13 = c_1_e0_80_1; s14 = c_1_e0_80_2; s15 = c_1_e0_80_3; s16 = c_1_e0_80_4; s17 = c_1_e0_80_5; s18 = c_1_e0_80_6; s19 = c_1_e0_80_7; }
        { uint2 w = cbv_at(e_1_e0, 336u); s56 = view_dword(w, 0u); s57 = view_dword(w, 1u); s58 = view_dword(w, 2u); s59 = view_dword(w, 3u); }
        m14 = ex && (0x0u != v4);
        if (ex) v4 = asuint(mul_legacy(asfloat(s88), 0.5f));
        if (ex) v3 = asuint(med3_f32(asfloat(v3), asfloat(v5), asfloat(v4)));
        if (ex) v4 = asuint(fmul(vmin(abs(asfloat(v35)), asfloat(v4)), 0.5f));
        if (ex) v26 = vcc ? v4 : 0x0u;
        vcc = ex && m84; scc = vcc;
        if (ex) v26 = asuint(fmad(1.5f, abs(asfloat(v3)), asfloat(v26)));
        if (ex) v3 = asuint(fmad(fneg(asfloat(s71)), asfloat(v24), 0.5f));
        if (ex) v30 = s16;
        if (ex) v55 = asuint(mul_legacy(0.25f, asfloat(s59)));
        if (ex) v4 = asuint(fmad(asfloat(s16), fneg(asfloat(s58)), asfloat(v3)));
        if (ex) v5 = asuint(fmad(asfloat(s17), fneg(asfloat(s58)), asfloat(v3)));
        if (ex) v33 = asuint(fmad(asfloat(s18), fneg(asfloat(s58)), asfloat(v3)));
        { uint2 w = cbv_at(e_1_e0, 144u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); s24 = view_dword(w, 8u); s25 = view_dword(w, 9u); s26 = view_dword(w, 10u); s27 = view_dword(w, 11u); s28 = view_dword(w, 12u); s29 = view_dword(w, 13u); s30 = view_dword(w, 14u); s31 = view_dword(w, 15u); }
        { uint2 w = cbv_at(e_1_e0, 208u); s32 = view_dword(w, 0u); s33 = view_dword(w, 1u); s34 = view_dword(w, 2u); s35 = view_dword(w, 3u); s36 = view_dword(w, 4u); s37 = view_dword(w, 5u); s38 = view_dword(w, 6u); s39 = view_dword(w, 7u); s40 = view_dword(w, 8u); s41 = view_dword(w, 9u); s42 = view_dword(w, 10u); s43 = view_dword(w, 11u); s44 = view_dword(w, 12u); s45 = view_dword(w, 13u); s46 = view_dword(w, 14u); s47 = view_dword(w, 15u); }
        if (ex) v25 = asuint(fmad(asfloat(s16), asfloat(v6), asfloat(s32)));
        if (ex) v27 = asuint(fmad(asfloat(s17), asfloat(v38), asfloat(s33)));
        if (ex) v28 = asuint(fmad(asfloat(s18), asfloat(v32), asfloat(s34)));
        if (ex) v3 = asuint(pmax(abs(asfloat(v25)), abs(asfloat(v27))));
        j_01494 = j_01494 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v35 = asuint(fadd(-0.5f, asfloat(v28)));
        if (ex) v35 = asuint(fadd(-0.4f, abs(asfloat(v35))));
        if (ex) v35 = asuint(max_zero(asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(5.00000048f, asfloat(v35)));
        if (ex) v3 = asuint(vmax(asfloat(v35), asfloat(v3)));
    }
    live = live || j_01494;
    if (live) {
        if (ex) v46 = 0x8u;
        m12 = ex;
        ex = ex && (asfloat(v3) < asfloat(v4));
        j_01518 = j_01518 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = 0xffffffffu;
        { uint2 w = raw_const(e_0_140, sh_0_140, 1324u); s8 = view_dword(w, 0u); }
        scc = s8 != 0x3f800000u;
        j_0150c = j_0150c || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v4 = uint(asfloat(s64));
        if (ex) v4 = v4 * v37;
        if (ex) v4 = v4 + v36;
        if (ex) v35 = v4 >> (0x5u & 31u);
        if (ex) v4 = 0x1u << (v4 & 31u);
        if (ex) { uint2 w = raw_at(e_0_220, sh_0_220, v35 * STRIDE_0_220 + 0u); v35 = view_dword(w, 0u); }
        if (ex) v4 = v4 & v35;
        vcc = ex && (0x0u != v4);
        if (ex) v4 = vcc ? 0xffffffffu : 0x0u;
    }
    live = live || j_0150c;
    if (live) {
        vcc = ex && (0xffffffffu == v4);
        if (ex) v46 = vcc ? 0x9u : 0x8u;
    }
    live = live || j_01518;
    if (live) {
        ex = m12;
        if (ex) v35 = asuint(fmad(asfloat(s20), asfloat(v6), asfloat(s36)));
        if (ex) v42 = asuint(fmad(asfloat(s21), asfloat(v38), asfloat(s37)));
        if (ex) v43 = asuint(fmad(asfloat(s22), asfloat(v32), asfloat(s38)));
        vcc = ex && m84; scc = vcc;
        if (ex) v4 = asuint(pmax(abs(asfloat(v35)), abs(asfloat(v42))));
        j_01564 = j_01564 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v44 = asuint(fadd(-0.5f, asfloat(v43)));
        if (ex) v44 = asuint(fadd(-0.4f, abs(asfloat(v44))));
        if (ex) v44 = asuint(max_zero(asfloat(v44)));
        if (ex) v44 = asuint(mul_legacy(5.00000048f, asfloat(v44)));
        if (ex) v4 = asuint(vmax(asfloat(v44), asfloat(v4)));
    }
    live = live || j_01564;
    if (live) {
        if (ex) v44 = asuint(fmad(asfloat(s25), asfloat(v38), asfloat(s41)));
        if (ex) v45 = asuint(fmad(asfloat(s24), asfloat(v6), asfloat(s40)));
        vcc = ex && (asfloat(v4) < asfloat(v5));
        if (ex) v47 = 0x2u | v46;
        if (ex) v5 = asuint(pmax(abs(asfloat(v45)), abs(asfloat(v44))));
        if (ex) v50 = vcc ? v47 : v46;
        if (ex) v46 = asuint(fmad(asfloat(s26), asfloat(v32), asfloat(s42)));
        vcc = ex && m84; scc = vcc;
        j_015b8 = j_015b8 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v47 = asuint(fadd(-0.5f, asfloat(v46)));
        if (ex) v47 = asuint(fadd(-0.4f, abs(asfloat(v47))));
        if (ex) v47 = asuint(max_zero(asfloat(v47)));
        if (ex) v47 = asuint(mul_legacy(5.00000048f, asfloat(v47)));
        if (ex) v5 = asuint(vmax(asfloat(v47), asfloat(v5)));
    }
    live = live || j_015b8;
    if (live) {
        if (ex) v47 = s46;
        if (ex) v48 = asuint(fmad(asfloat(s29), asfloat(v38), asfloat(s45)));
        if (ex) v49 = asuint(fmad(asfloat(s28), asfloat(v6), asfloat(s44)));
        if (ex) v38 = 0x4u | v50;
        vcc = ex && (asfloat(v5) < asfloat(v33));
        if (ex) v47 = asuint(fmad(asfloat(s30), asfloat(v32), asfloat(v47)));
        if (ex) v6 = asuint(pmax(abs(asfloat(v49)), abs(asfloat(v48))));
        if (ex) v33 = vcc ? v38 : v50;
        vcc = ex && m84; scc = vcc;
        j_0160c = j_0160c || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v32 = asuint(fadd(-0.5f, asfloat(v47)));
        if (ex) v32 = asuint(fadd(-0.4f, abs(asfloat(v32))));
        if (ex) v32 = asuint(max_zero(asfloat(v32)));
        if (ex) v32 = asuint(mul_legacy(5.00000048f, asfloat(v32)));
        if (ex) v6 = asuint(vmax(asfloat(v32), asfloat(v6)));
    }
    live = live || j_0160c;
    if (live) {
        if (ex) v32 = firstbitlow(v33);
        if (ex) v33 = asuint(fadd(-35.0f, asfloat(v34)));
        if (ex) v52 = asuint(rcp_(asfloat(s56)));
        if (ex) v38 = 0x9u + v32;
        if (ex) v51 = asuint(saturate(mul_legacy(-0.05f, asfloat(v33))));
        m10 = ex && (0x1u == v32);
        m12 = ex && (0x2u == v32);
        if (ex) v50 = asuint(float(int(v32)));
        vcc = ex && (0x3u == v32);
        if (ex) v28 = m10 ? v43 : v28;
        if (ex) v25 = m10 ? v35 : v25;
        if (ex) v27 = m10 ? v42 : v27;
        if (ex) v35 = asuint(fadd(0.5f, asfloat(v50)));
        if (ex) v42 = m12 ? v46 : v28;
        { s32 = c_1_0_272_0; s33 = c_1_0_272_1; s34 = c_1_0_272_2; s35 = c_1_0_272_3; }
        if (ex) { uint2 w = cbv_at_index(e_1_e0, v38 * STRIDE_1_e0 + 8u); v33 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_e0, 272u); s20 = view_dword(w, 0u); s21 = view_dword(w, 1u); s22 = view_dword(w, 2u); s23 = view_dword(w, 3u); s24 = view_dword(w, 4u); s25 = view_dword(w, 5u); s26 = view_dword(w, 6u); s27 = view_dword(w, 7u); }
        if (ex) v25 = m12 ? v45 : v25;
        { uint2 w = cbv_at(e_1_120, 292u); s35 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_e0, 304u); s28 = view_dword(w, 0u); s29 = view_dword(w, 1u); s30 = view_dword(w, 2u); s31 = view_dword(w, 3u); }
        if (ex) v27 = m12 ? v44 : v27;
        m16 = ex && (0x0u == v32);
        if (ex) v32 = asuint(fadd(asfloat(v50), asfloat(v50)));
        if (ex) v25 = vcc ? v49 : v25;
        if (ex) v38 = v24;
        if (ex) v43 = vcc ? v48 : v27;
        if (ex) v27 = vcc ? v47 : v42;
        if (ex) v32 = asuint(fmad(asfloat(v32), asfloat(v51), 1.0f));
        if (ex) v25 = asuint(fadd(0.5f, asfloat(v25)));
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v43)));
        if (ex) v46 = asuint(rcp_(asfloat(v32)));
        if (ex) v28 = asuint(mul_legacy(asfloat(s33), asfloat(v12)));
        if (ex) v44 = s25;
        if (ex) v45 = s21;
        scc = s35 != 0x0u;
        if (ex) v28 = asuint(fmad(asfloat(s32), asfloat(v11), asfloat(v28)));
        if (ex) v42 = s29;
        if (ex) v44 = m10 ? v44 : s24;
        if (ex) v45 = m10 ? v45 : s20;
        if (ex) v43 = asuint(mul_legacy(asfloat(v46), asfloat(v26)));
        if (ex) v28 = asuint(fmad(asfloat(s34), asfloat(v10), asfloat(v28)));
        if (ex) v32 = m10 ? v42 : s28;
        if (ex) v42 = m12 ? s26 : v44;
        if (ex) v44 = m12 ? s22 : v45;
        if (ex) v26 = asuint(mul_legacy(0.25f, asfloat(v35)));
        if (ex) v45 = asuint(saturate(fadd(asfloat(v28), 1.0f)));
        if (ex) v47 = m12 ? s30 : v32;
        if (ex) v42 = vcc ? s27 : v42;
        if (ex) v32 = vcc ? s23 : v44;
        m8 = ex && (0.0f < asfloat(v28));
        if (ex) v44 = asuint(mul_legacy(asfloat(v45), asfloat(v52)));
        if (ex) v45 = vcc ? s31 : v47;
        m40 = scc ? ex : false;
        m14 = m14 && m8; scc = m14;
        if (ex) v42 = asuint(fmad(asfloat(v44), asfloat(v42), asfloat(v32)));
        m14 = m16 && m14; scc = m14;
        if (ex) v35 = asuint(vmin(asfloat(v42), asfloat(v45)));
        if (ex) v42 = v32;
        if (ex) v27 = asuint(fmad(fneg(asfloat(v43)), asfloat(v33), asfloat(v27)));
        { bool t = m14; m14 = ex; ex = ex && t; scc = ex; }
        if (ex) v28 = asuint(fsub(1.0f, abs(asfloat(v28))));
        if (ex) v28 = asuint(fmad(7.0f, asfloat(v28), 2.0f));
        if (ex) v38 = asuint(fadd(asfloat(v28), asfloat(v24)));
        if (ex) v42 = asuint(mul_legacy(asfloat(v28), asfloat(v32)));
        ex = m14;
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v42)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v8)));
        if (ex) v27 = asuint(fmad(fneg(asfloat(v35)), asfloat(v38), asfloat(v27)));
        if (ex) v28 = asuint(saturate(mul_legacy(1.33333337f, asfloat(v28))));
        { uint2 w = cbv_at(e_1_100, 192u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_0_860, 1852u); s42 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_0_860, 1856u); s28 = view_dword(w, 0u); s29 = view_dword(w, 1u); s30 = view_dword(w, 2u); s31 = view_dword(w, 3u); }
        if (ex) v35 = asuint(fsub(asfloat(v41), asfloat(s18)));
        s18 = s42 & 0x3u; scc = s18 != 0u;
        scc = s18 != 0x0u;
        m14 = ex && (asfloat(s31) > asfloat(v35));
        m18 = scc ? ex : false;
        m14 = m14 && m18; scc = m14;
        { bool t = m14; m14 = ex; ex = ex && t; scc = ex; }
        j_01b08 = j_01b08 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v41 = s30;
        if (ex) v43 = s29;
        if (ex) v45 = s28;
        s18 = s42 & 0x8u; scc = s18 != 0u;
        scc = s18 != 0x0u;
        { uint2 w = cbv_at(e_0_860, 1840u); s32 = view_dword(w, 0u); s33 = view_dword(w, 1u); s34 = view_dword(w, 2u); s35 = view_dword(w, 3u); }
        if (ex) v38 = s34;
        if (ex) v42 = s33;
        if (ex) v44 = s32;
        j_01a2c = j_01a2c || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v42 = asuint(fsub(asfloat(v39), asfloat(s16)));
        if (ex) v43 = asuint(fsub(asfloat(v40), asfloat(s17)));
        s44 = 0x92u;
        s45 = 0xc00000u;
        s46 = 0x14500000u;
        s47 = 0x0u;
        { uint2 w = cbv_at(e_0_8a0, 0u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); }
        if (ex) v40 = asuint(mul_legacy(asfloat(s22), 0.5f));
        if (ex) v41 = asuint(mul_legacy(asfloat(s23), 0.5f));
        if (ex) v44 = asuint(fmad(-0.5f, asfloat(s22), asfloat(v42)));
        if (ex) v45 = asuint(fmad(-0.5f, asfloat(s23), asfloat(v43)));
        if (ex) v38 = asuint(rcp_(asfloat(s22)));
        if (ex) v44 = asuint(fsub(asfloat(v44), asfloat(s20)));
        if (ex) v45 = asuint(fsub(asfloat(v45), asfloat(s21)));
        if (ex) v40 = asuint(rcp_(asfloat(v40)));
        if (ex) v41 = asuint(rcp_(asfloat(v41)));
        if (ex) v40 = asuint(saturate(mul_legacy(abs(asfloat(v44)), asfloat(v40))));
        if (ex) v39 = asuint(rcp_(asfloat(s23)));
        if (ex) v41 = asuint(saturate(mul_legacy(abs(asfloat(v45)), asfloat(v41))));
        if (ex) v45 = asuint(rcp_(asfloat(s18)));
        if (ex) v46 = asuint(vmax(asfloat(v40), asfloat(v41)));
        if (ex) v40 = asuint(fsub(asfloat(v42), asfloat(s20)));
        if (ex) v41 = asuint(fsub(asfloat(v43), asfloat(s21)));
        if (ex) v44 = asuint(rcp_(asfloat(s19)));
        if (ex) v42 = asuint(fsub(asfloat(v42), asfloat(s16)));
        if (ex) v47 = asuint(mul_legacy(asfloat(v40), asfloat(v38)));
        if (ex) v48 = asuint(fmad(fneg(asfloat(v41)), asfloat(v39), 1.0f));
        if (ex) v43 = asuint(fsub(asfloat(v43), asfloat(s17)));
        if (ex) v49 = asuint(mul_legacy(asfloat(v42), asfloat(v45)));
        if (ex) v46 = asuint(fadd(-0.8f, asfloat(v46)));
        if (ex) v50 = asuint(fmad(fneg(asfloat(v43)), asfloat(v44), 1.0f));
        if (ex) v46 = asuint(saturate(mul_legacy(5.00000048f, asfloat(v46))));
        if (ex) v51 = asuint(fadd(fmul(-2.0f, asfloat(v46)), 3.0f));
        if (ex) v46 = asuint(mul_legacy(asfloat(v46), asfloat(v46)));
        if (ex) { float4 t = tex(e_0_4c0).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v47), asfloat(v48)), 0.0f); v38 = asuint(t.x); v39 = asuint(t.y); v40 = asuint(t.z); v41 = asuint(t.w); }
        if (ex) v46 = asuint(mul_legacy(asfloat(v46), asfloat(v51)));
        if (ex) { float4 t = tex(e_0_380).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v49), asfloat(v50)), 0.0f); v42 = asuint(t.x); v43 = asuint(t.y); v44 = asuint(t.z); v45 = asuint(t.w); }
        if (ex) v42 = asuint(fsub(asfloat(v42), asfloat(v38)));
        if (ex) v43 = asuint(fsub(asfloat(v43), asfloat(v39)));
        if (ex) v44 = asuint(fsub(asfloat(v44), asfloat(v40)));
        if (ex) v45 = asuint(fsub(asfloat(v45), asfloat(v41)));
        if (ex) v51 = asuint(fmad(asfloat(v46), asfloat(v42), asfloat(v38)));
        if (ex) v52 = asuint(fmad(asfloat(v46), asfloat(v43), asfloat(v39)));
        if (ex) v53 = asuint(fmad(asfloat(v46), asfloat(v44), asfloat(v40)));
        if (ex) v54 = asuint(fmad(asfloat(v46), asfloat(v45), asfloat(v41)));
        if (ex) { float4 t = tex(e_0_720).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v47), asfloat(v48)), 0.0f); v38 = asuint(t.x); v39 = asuint(t.y); v40 = asuint(t.z); v41 = asuint(t.w); }
        if (ex) { float4 t = tex(e_0_340).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v49), asfloat(v50)), 0.0f); v42 = asuint(t.x); v43 = asuint(t.y); v44 = asuint(t.z); v45 = asuint(t.w); }
        if (ex) v43 = asuint(fsub(asfloat(v43), asfloat(v39)));
        if (ex) v44 = asuint(fsub(asfloat(v44), asfloat(v40)));
        if (ex) v45 = asuint(fsub(asfloat(v45), asfloat(v41)));
        if (ex) v42 = asuint(fsub(asfloat(v42), asfloat(v38)));
        if (ex) v39 = asuint(fmad(asfloat(v46), asfloat(v43), asfloat(v39)));
        if (ex) v40 = asuint(fmad(asfloat(v46), asfloat(v44), asfloat(v40)));
        if (ex) v41 = asuint(fmad(asfloat(v46), asfloat(v45), asfloat(v41)));
        if (ex) v47 = asuint(fmad(asfloat(v46), asfloat(v42), asfloat(v38)));
        if (ex) v44 = asuint(mul_legacy(asfloat(v51), asfloat(v54)));
        if (ex) v42 = asuint(mul_legacy(asfloat(v52), asfloat(v54)));
        if (ex) v38 = asuint(mul_legacy(asfloat(v53), asfloat(v54)));
        if (ex) v43 = asuint(mul_legacy(asfloat(v39), asfloat(v41)));
        if (ex) v45 = asuint(mul_legacy(asfloat(v47), asfloat(v41)));
        if (ex) v41 = asuint(mul_legacy(asfloat(v40), asfloat(v41)));
    }
    live = live || j_01a2c;
    if (live) {
        s16 = s42 & 0x28u; scc = s16 != 0u;
        scc = s16 == 0x28u;
        j_01a50 = j_01a50 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v44 = asuint(mul_legacy(asfloat(s32), asfloat(v44)));
        if (ex) v42 = asuint(mul_legacy(asfloat(s33), asfloat(v42)));
        if (ex) v38 = asuint(mul_legacy(asfloat(s34), asfloat(v38)));
        if (ex) v45 = asuint(mul_legacy(asfloat(s28), asfloat(v45)));
        if (ex) v43 = asuint(mul_legacy(asfloat(s29), asfloat(v43)));
        if (ex) v41 = asuint(mul_legacy(asfloat(s30), asfloat(v41)));
    }
    live = live || j_01a50;
    if (live) {
        s16 = s42 & 0x10u; scc = s16 != 0u;
        scc = s16 != 0x0u;
        j_01aa4 = j_01aa4 || (!scc); live = !(!scc);
    }
    if (live) {
        { uint2 w = cbv_at(e_0_860, 1792u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); }
        if (ex) v39 = asuint(fsub(asfloat(s16), asfloat(v44)));
        if (ex) v40 = asuint(fsub(asfloat(s17), asfloat(v42)));
        if (ex) v46 = asuint(fsub(asfloat(s18), asfloat(v38)));
        if (ex) v47 = asuint(fsub(asfloat(s20), asfloat(v45)));
        if (ex) v48 = asuint(fsub(asfloat(s21), asfloat(v43)));
        if (ex) v49 = asuint(fsub(asfloat(s22), asfloat(v41)));
        if (ex) v44 = asuint(fmad(asfloat(s19), asfloat(v39), asfloat(v44)));
        if (ex) v42 = asuint(fmad(asfloat(s19), asfloat(v40), asfloat(v42)));
        if (ex) v38 = asuint(fmad(asfloat(s19), asfloat(v46), asfloat(v38)));
        if (ex) v45 = asuint(fmad(asfloat(s19), asfloat(v47), asfloat(v45)));
        if (ex) v43 = asuint(fmad(asfloat(s19), asfloat(v48), asfloat(v43)));
        if (ex) v41 = asuint(fmad(asfloat(s19), asfloat(v49), asfloat(v41)));
    }
    live = live || j_01aa4;
    if (live) {
        if (ex) v39 = asuint(pmax(0.0001f, fneg(asfloat(s70))));
        if (ex) v40 = asuint(vmax(asfloat(v45), asfloat(v44)));
        if (ex) v42 = asuint(vmax(asfloat(v43), asfloat(v42)));
        if (ex) v38 = asuint(vmax(asfloat(v41), asfloat(v38)));
        if (ex) v35 = asuint(fsub(asfloat(s31), asfloat(v35)));
        if (ex) v39 = asuint(rcp_(asfloat(v39)));
        if (ex) v40 = asuint(fadd(asfloat(v42), asfloat(v40)));
        if (ex) v38 = asuint(fadd(asfloat(v40), asfloat(v38)));
        if (ex) v35 = asuint(mul_legacy(asfloat(v35), asfloat(v39)));
        if (ex) v38 = asuint(mul_legacy(-1.442695f, asfloat(v38)));
        { uint2 w = cbv_at(e_1_e0, 76u); s16 = view_dword(w, 0u); }
        if (ex) v35 = asuint(max_zero(asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(asfloat(v38), asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(asfloat(s16), asfloat(v35)));
        if (ex) v35 = asuint(exp2_(asfloat(v35)));
        if (ex) v35 = asuint(fsub(1.0f, asfloat(v35)));
        if (ex) v28 = asuint(vmax(asfloat(v28), asfloat(v35)));
    }
    live = live || j_01b08;
    if (live) {
        ex = m14;
        { s16 = c_1_e0_80_0; s17 = c_1_e0_80_1; s18 = c_1_e0_80_2; s19 = c_1_e0_80_3; s20 = c_1_e0_80_4; s21 = c_1_e0_80_5; s22 = c_1_e0_80_6; s23 = c_1_e0_80_7; }
        if (ex) v28 = asuint(saturate(pmax(asfloat(v28), asfloat(v28))));
        if (ex) v39 = 0x8u & v13;
        { uint2 w = cbv_at(e_1_e0, 112u); s24 = view_dword(w, 0u); s25 = view_dword(w, 1u); s26 = view_dword(w, 2u); s27 = view_dword(w, 3u); }
        if (ex) v30 = m10 ? s21 : v30;
        if (ex) v28 = asuint(fmad(asfloat(s17), asfloat(v28), asfloat(s16)));
        if (ex) v30 = m12 ? s22 : v30;
        if (ex) v38 = vcc ? s23 : v30;
        if (ex) v30 = s24;
        if (ex) v30 = m10 ? s25 : v30;
        m10 = ex;
        if (ex) v30 = m12 ? s26 : v30;
        if (ex) v30 = vcc ? s27 : v30;
        if (ex) v35 = asuint(mul_legacy(asfloat(v28), asfloat(v30)));
        if (ex) v28 = 0x3f800000u;
        ex = ex && (0x0u == v39);
        j_01ba4 = j_01ba4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) { float4 t = tex(e_0_760).Load(int3(uint2(v36, v37), 0)); v28 = asuint(t.x); }
    }
    live = live || j_01ba4;
    if (live) {
        ex = m10;
        if (ex) v30 = 0x0u;
        m10 = ex;
        ex = ex && (0.0f < asfloat(v28));
        j_01be0 = j_01be0 || (!ex); live = !(!ex);
    }
    if (live) {
        { s12 = c_1_e0_80_0; s13 = c_1_e0_80_1; s14 = c_1_e0_80_2; s15 = c_1_e0_80_3; s16 = c_1_e0_80_4; s17 = c_1_e0_80_5; s18 = c_1_e0_80_6; s19 = c_1_e0_80_7; }
        if (ex) v30 = asuint(fadd(asfloat(s14), -1.0f));
        if (ex) v30 = asuint(fmad(asfloat(v30), asfloat(v28), 1.0f));
        if (ex) v38 = asuint(mul_legacy(asfloat(v30), asfloat(v38)));
        if (ex) v30 = v28;
    }
    live = live || j_01be0;
    if (live) {
        ex = m10;
        s20 = 0x92u;
        s21 = 0xc00000u;
        s22 = 0x14000000u;
        s23 = 0x0u;
        m10 = ex && (2.0f > asfloat(v38));
        m10 = vcc || m10; scc = m10;
        vcc = ex && m40; scc = vcc;
        if (ex) v39 = m10 ? 0x1u : 0x0u;
        if (ex) { float4 t = tex(e_0_420).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v25), asfloat(v26)), 0.0f); v28 = asuint(t.x); }
        j_01ca4 = j_01ca4 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v36 = 0xffffffffu;
        m10 = m10 != true; scc = m10;
        { bool t = m10; m24 = ex; ex = ex && t; scc = ex; }
        j_01c94 = j_01c94 || (!ex); live = !(!ex);
    }
    if (live) {
        s20 = 0x92u;
        s21 = 0xc00000u;
        s22 = 0x14000000u;
        s23 = 0x0u;
        if (ex) { float4 t = tex(e_0_520).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v25), asfloat(v26)), 0.0f); v36 = asuint(t.x); v37 = asuint(t.y); }
        if (ex) v36 = asuint(fsub(asfloat(v27), asfloat(v36)));
        if (ex) v33 = asuint(fmad(0.5f, asfloat(v33), asfloat(v37)));
        if (ex) v36 = asuint(mul_legacy(asfloat(v36), asfloat(v35)));
        vcc = ex && (asfloat(v27) > asfloat(v33));
        m10 = ex && (!(2.0f < asfloat(v36)));
        m10 = m10 || vcc; scc = m10;
        if (ex) v36 = m10 ? 0xffffffffu : 0x0u;
    }
    live = live || j_01c94;
    if (live) {
        ex = m24;
        vcc = ex && (0xffffffffu == v36);
        if (ex) v39 = vcc ? 0x1u : 0x0u;
    }
    live = live || j_01ca4;
    if (live) {
        if (ex) v33 = asuint(fadd(asfloat(v29), asfloat(v29)));
        if (ex) v36 = asuint(mul_legacy(0.5f, asfloat(v31)));
        if (ex) v37 = asuint(mul_legacy(0.25f, asfloat(v29)));
        if (ex) v41 = asuint(mul_legacy(0.5f, asfloat(v29)));
        if (ex) v42 = asuint(mul_legacy(-0.125f, asfloat(v31)));
        if (ex) v33 = asuint(fmad(asfloat(s58), asfloat(v33), asfloat(v25)));
        if (ex) v36 = asuint(fmad(asfloat(s59), asfloat(v36), asfloat(v26)));
        if (ex) v40 = asuint(fmad(asfloat(s58), fneg(asfloat(v31)), asfloat(v25)));
        if (ex) v37 = asuint(fmad(asfloat(s59), asfloat(v37), asfloat(v26)));
        s20 = 0x3092u;
        s21 = 0xc00000u;
        s22 = 0x18500000u;
        s23 = 0x0u;
        if (ex) v41 = asuint(fmad(asfloat(s58), asfloat(v41), asfloat(v25)));
        if (ex) v42 = asuint(fmad(asfloat(s59), asfloat(v42), asfloat(v26)));
        m44 = ex;
        if (ex) { float4 t = float4(tex(e_0_360).SampleCmpLevelZero(SAMPLER_00003092_00c00000_18500000_00000000, float2(asfloat(v33), asfloat(v36)), asfloat(v27)), 0.0f, 0.0f, 0.0f); v33 = asuint(t.x); }
        if (ex) { float4 t = float4(tex(e_0_360).SampleCmpLevelZero(SAMPLER_00003092_00c00000_18500000_00000000, float2(asfloat(v40), asfloat(v37)), asfloat(v27)), 0.0f, 0.0f, 0.0f); v36 = asuint(t.x); }
        if (ex) { float4 t = float4(tex(e_0_360).SampleCmpLevelZero(SAMPLER_00003092_00c00000_18500000_00000000, float2(asfloat(v41), asfloat(v42)), asfloat(v27)), 0.0f, 0.0f, 0.0f); v37 = asuint(t.x); }
        if (ex) v33 = asuint(fadd(asfloat(v33), asfloat(v36)));
        if (ex) v36 = asuint(fadd(asfloat(v33), asfloat(v37)));
        if (ex) v37 = 0x0u;
        if (ex) v33 = asuint(mul_legacy(0.333333343f, asfloat(v36)));
        ex = ex && (0x0u == v39);
        j_02568 = j_02568 || (!ex); live = !(!ex);
    }
    if (live) {
        vcc = ex && (0.0001f <= asfloat(v33));
        if (ex) v39 = 0x0u;
        m10 = m8 != true; scc = m10;
        m10 = m10 || vcc; scc = m10;
        { bool t = m10; m46 = ex; ex = ex && t; scc = ex; }
        j_0255c = j_0255c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v37 = asuint(fmul(fmad(asfloat(v30), 0.5f, 0.5f), 2.0f));
        if (ex) v29 = asuint(mul_legacy(asfloat(v38), asfloat(v29)));
        if (ex) v39 = asuint(rcp_(asfloat(v38)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v38), asfloat(v31)));
        if (ex) v37 = asuint(mul_legacy(asfloat(v38), asfloat(v37)));
        if (ex) v38 = asuint(mul_legacy(asfloat(s58), asfloat(v29)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v29), asfloat(v55)));
        if (ex) v42 = v25;
        s40 = 0x92u;
        if (ex) v32 = asuint(mul_legacy(asfloat(v37), asfloat(v32)));
        if (ex) v37 = asuint(mul_legacy(asfloat(s58), asfloat(v31)));
        if (ex) v40 = asuint(mul_legacy(0.965925813f, asfloat(v38)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v55)));
        s41 = 0xc00000u;
        s42 = 0x14000000u;
        s43 = 0x0u;
        if (ex) v40 = asuint(fmad(0.258819073f, asfloat(v37), fneg(asfloat(v40))));
        if (ex) v41 = asuint(mul_legacy(0.965925813f, asfloat(v31)));
        if (ex) v43 = asuint(mul_legacy(0.70710665f, asfloat(v29)));
        if (ex) v44 = v25;
        if (ex) v42 = asuint(fmad(0.0441941731f, asfloat(v40), asfloat(v42)));
        if (ex) v41 = asuint(fmad(0.258819073f, asfloat(v29), asfloat(v41)));
        if (ex) v40 = v26;
        if (ex) v43 = asuint(fmad(-0.707106888f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v40 = asuint(fmad(0.0441941731f, asfloat(v41), asfloat(v40)));
        if (ex) v41 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v42), asfloat(v40)), 0.0f); v40 = asuint(t.x); }
        if (ex) v42 = asuint(mul_legacy(0.70710665f, asfloat(v37)));
        if (ex) v41 = asuint(fmad(-0.0441941731f, asfloat(v32), asfloat(v41)));
        if (ex) v42 = asuint(fmad(0.707106888f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v44 = asuint(fmad(0.0950907245f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.0950907245f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.0950907245f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        vcc = ex && (asfloat(v41) > asfloat(v40));
        if (ex) v41 = vcc ? 0x3f74afb1u : 0x0u;
        if (ex) v40 = asuint(mul_legacy(asfloat(v41), asfloat(v40)));
        m10 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m10 ? 0x3f67a822u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258819163f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v43), asfloat(v41)));
        if (ex) v43 = asuint(mul_legacy(0.258819163f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.965925813f, asfloat(v37), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.965925813f, asfloat(v29), asfloat(v43)));
        if (ex) v44 = asuint(fmad(0.157518f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.157518f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.157518f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m12 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m12 ? 0x3f57ace6u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.965925694f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.965925694f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(-0.258819431f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.258819431f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.229639664f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.229639664f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.229639664f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m14 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m14 ? 0x3f453656u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.707106769f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.707106769f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.707106829f, asfloat(v37), asfloat(v42)));
        if (ex) v43 = asuint(fmad(0.707106829f, asfloat(v29), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.310293138f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.310293138f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.310293138f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m16 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m16 ? 0x3f3090a1u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258819491f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.258819491f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(-0.965925694f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.965925694f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.398655891f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.398655891f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.398655891f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m18 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m18 ? 0x3f19f1b0u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258817255f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.258817255f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(0.96592629f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(-0.96592629f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.494105875f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.494105875f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.494105875f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m20 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m20 ? 0x3f018247u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.707107067f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.707107067f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.707106531f, asfloat(v37), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.707106531f, asfloat(v29), asfloat(v43)));
        if (ex) v44 = asuint(fmad(0.596151292f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.596151292f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.596151292f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m22 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m22 ? 0x3ecec542u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.965925634f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.965925634f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(0.258819818f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(-0.258819818f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.704390585f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.704390585f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.704390585f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m24 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m24 ? 0x3e975a1eu : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258816f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.258816f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.965926647f, asfloat(v37), asfloat(v42)));
        if (ex) v43 = asuint(fmad(0.965926647f, asfloat(v29), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.818487585f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.818487585f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.818487585f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m26 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m26 ? 0x3e39de64u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.707107961f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.707107961f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(-0.707105637f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v38 = asuint(mul_legacy(0.965925753f, asfloat(v38)));
        if (ex) v43 = asuint(fmad(0.707105637f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v31 = asuint(mul_legacy(0.965925753f, asfloat(v31)));
        if (ex) v44 = asuint(fmad(0.938155591f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v38 = asuint(fmad(0.258819222f, asfloat(v37), asfloat(v38)));
        if (ex) v29 = asuint(fmad(0.258819222f, asfloat(v29), fneg(asfloat(v31))));
        if (ex) v31 = v25;
        if (ex) v37 = v26;
        if (ex) v42 = asuint(fmad(0.938155591f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) v31 = asuint(fmad(1.06314647f, asfloat(v38), asfloat(v31)));
        if (ex) v37 = asuint(fmad(1.06314647f, asfloat(v29), asfloat(v37)));
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.938155591f, asfloat(v32), asfloat(v43)));
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v31), asfloat(v37)), 0.0f); v29 = asuint(t.x); }
        if (ex) v31 = v27;
        if (ex) v31 = asuint(fmad(-1.06314647f, asfloat(v32), asfloat(v31)));
        m28 = ex && (asfloat(v43) > asfloat(v42));
        m30 = ex && (asfloat(v31) > asfloat(v29));
        if (ex) v43 = m28 ? 0x3d7d5090u : 0x0u;
        if (ex) v31 = m30 ? 0xbd8152f0u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v40 = asuint(fmad(asfloat(v31), asfloat(v29), asfloat(v40)));
        if (ex) v29 = asuint(fadd(asfloat(v41), asfloat(v31)));
        if (ex) v31 = asuint(pmax(0.000010f, asfloat(v29)));
        m32 = ex && ((0.0f < asfloat(v29)) || (0.0f > asfloat(v29)));
        if (ex) v31 = asuint(rcp_(asfloat(v31)));
        if (ex) v31 = asuint(fmad(asfloat(v31), fneg(asfloat(v40)), asfloat(v27)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(0.000325520843f, asfloat(v36)));
        if (ex) v29 = m32 ? v31 : 0x0u;
        if (ex) v35 = m8 ? 0x3a800000u : v35;
        if (ex) v29 = asuint(saturate(mul_legacy(asfloat(v29), asfloat(v39))));
        if (ex) v29 = asuint(pmax(0.031250f, asfloat(v29)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v29), asfloat(v29)));
        if (ex) v29 = asuint(saturate(mul_legacy(3.0f, asfloat(v29))));
        if (ex) v36 = asuint(pmin(0.00195312488f, asfloat(v31)));
        if (ex) v32 = asuint(rcp_(asfloat(v31)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v29), asfloat(v30)));
        if (ex) v36 = asuint(saturate(fadd(-0.0009765625f, asfloat(v36))));
        if (ex) v36 = vcc ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v36), asfloat(v35)));
        if (ex) v36 = asuint(pmin(0.00904224627f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.00195312488f, asfloat(v36))));
        if (ex) v36 = m10 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.0248119198f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.00904224627f, asfloat(v36))));
        if (ex) v36 = m12 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.052734375f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.0248119198f, asfloat(v36))));
        if (ex) v36 = m14 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.0962818339f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.052734375f, asfloat(v36))));
        if (ex) v36 = m16 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.158926517f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.0962818339f, asfloat(v36))));
        if (ex) v36 = m18 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.24414061f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.158926517f, asfloat(v36))));
        if (ex) v36 = m20 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.35539636f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.24414061f, asfloat(v36))));
        if (ex) v36 = m22 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.49616611f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.35539636f, asfloat(v36))));
        if (ex) v36 = m24 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.669921935f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.49616611f, asfloat(v36))));
        if (ex) v36 = m26 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.880135894f, asfloat(v31)));
        if (ex) v31 = asuint(pmin(1.13028038f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.669921935f, asfloat(v36))));
        if (ex) v31 = asuint(saturate(fadd(-0.880135894f, asfloat(v31))));
        if (ex) v36 = m28 ? 0x0u : v36;
        if (ex) v31 = m30 ? 0x0u : v31;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v31 = asuint(fadd(asfloat(v35), asfloat(v31)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        if (ex) v32 = asuint(mul_legacy(asfloat(v31), asfloat(v33)));
        if (ex) v31 = m8 ? v32 : v31;
        if (ex) v39 = asuint(mul_legacy(asfloat(v31), asfloat(v31)));
        if (ex) v30 = asuint(fmad(asfloat(v31), -2.0f, 3.0f));
        if (ex) v30 = asuint(fmad(asfloat(v39), asfloat(v30), fneg(asfloat(v39))));
        if (ex) v39 = asuint(fmad(asfloat(v29), asfloat(v30), asfloat(v39)));
    }
    live = live || j_0255c;
    if (live) {
        ex = m46;
        if (ex) v37 = 0x1u;
        if (ex) v33 = v39;
    }
    live = live || j_02568;
    if (live) {
        ex = m44;
        if (ex) v29 = 0x3f800000u;
        m20 = ex;
        if (ex) v30 = v29;
        if (ex) v31 = v29;
        ex = ex && (asfloat(v28) < asfloat(v27));
        j_025b4 = j_025b4 || (!ex); live = !(!ex);
    }
    if (live) {
        s16 = 0x92u;
        s17 = 0xc00000u;
        s18 = 0x14500000u;
        s19 = 0x0u;
        if (ex) { float4 t = tex(e_0_3e0).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v25), asfloat(v26)), 0.0f); v29 = asuint(t.x); v30 = asuint(t.y); v31 = asuint(t.z); }
    }
    live = live || j_025b4;
    if (live) {
        ex = m20;
        if (ex) v25 = 0x3f800000u;
        if (ex) v26 = 0x0u;
        vcc = ex && m82; scc = vcc;
        j_02614 = j_02614 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v3 = asuint(vmin(vmin(asfloat(v3), asfloat(v4)), asfloat(v5)));
        if (ex) v4 = uint(int(asfloat(s53)));
        if (ex) v3 = asuint(pmin(1.0f, asfloat(v3)));
        s8 = v4;
        if (ex) v4 = asuint(vmin(asfloat(v3), asfloat(v6)));
        scc = s8 == 0x3u;
        m8 = scc ? ex : false;
        if (ex) v3 = m8 ? v3 : v4;
        s8 = 0x41855556u;
        if (ex) v4 = asuint(saturate(fmad(asfloat(v3), asfloat(s8), -7.0f)));
        if (ex) v25 = asuint(saturate(fmad(asfloat(v3), asfloat(s8), -6.0f)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v4), asfloat(v4)));
    }
    live = live || j_02614;
    if (live) {
        if (ex) v6 = asuint(saturate(fadd(asfloat(v26), asfloat(v33))));
        if (ex) v27 = asuint(saturate(fadd(asfloat(v26), 1.0f)));
        if (ex) v4 = asuint(saturate(fadd(asfloat(v26), asfloat(v30))));
        if (ex) v3 = asuint(saturate(fadd(asfloat(v26), asfloat(v29))));
        if (ex) v5 = asuint(saturate(fadd(asfloat(v26), asfloat(v31))));
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v6)));
        j_02658 = j_02658 || (true); live = !(true);
    }
    live = live || j_02648;
    if (live) {
        if (ex) v25 = v30;
        if (ex) v5 = v3;
        if (ex) v4 = v3;
        if (ex) v37 = 0x0u;
    }
    live = live || j_02658;
    if (live) {
        vcc = ex && (0x0u != v37);
        if (ex) v6 = vcc ? 0xffffffffu : 0x0u;
        { bool t = m2; m2 = ex; ex = ex && t; scc = ex; }
        j_026b4 = j_026b4 || (!ex); live = !(!ex);
    }
    if (live) {
        { s8 = c_1_0_272_0; s9 = c_1_0_272_1; s10 = c_1_0_272_2; s11 = c_1_0_272_3; }
        if (ex) v26 = asuint(mul_legacy(asfloat(s9), asfloat(v12)));
        if (ex) v26 = asuint(fmad(asfloat(s8), asfloat(v11), asfloat(v26)));
        if (ex) v26 = asuint(fmad(asfloat(s10), asfloat(v10), asfloat(v26)));
        if (ex) v26 = asuint(saturate(mul_legacy(5.0f, asfloat(v26))));
        if (ex) v27 = asuint(fadd(fmul(-2.0f, asfloat(v26)), 3.0f));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v26)));
        if (ex) v26 = asuint(saturate(fmad(fneg(asfloat(v26)), asfloat(v27), 1.0f)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v26), asfloat(v30)));
    }
    live = live || j_026b4;
    if (live) {
        ex = m2;
        if (ex) v8 = asuint(mul_legacy(asfloat(v30), asfloat(v8)));
        vcc = ex && (0.0001f < asfloat(v30));
        m24 = ex;
        if (ex) v8 = vcc ? v8 : v30;
        ex = ex && (0.0001f < asfloat(v8));
        j_046b4 = j_046b4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v25 = asuint(fsub(1.0f, asfloat(v25)));
        vcc = ex && !m76; scc = vcc;
        j_02a6c = j_02a6c || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v26 = m78 ? 0x0u : v25;
        scc = s89 == 0x0u;
        j_02a74 = j_02a74 || (!scc); live = !(!scc);
    }
    if (live) {
        { uint2 w = raw_const(e_0_140, sh_0_140, 1532u); s2 = view_dword(w, 0u); s3 = view_dword(w, 1u); }
        if (ex) v27 = s2 + v22;
        if (ex) v28 = s3 + v21;
        m2 = ex;
        if (ex) v27 = asuint(float(v27));
        if (ex) v28 = asuint(float(v28));
        if (ex) v27 = asuint(mul_legacy(0.333333343f, asfloat(v27)));
        if (ex) v28 = asuint(mul_legacy(0.333333343f, asfloat(v28)));
        if (ex) v29 = asuint(fract_(asfloat(v27)));
        vcc = ex && (asfloat(v27) >= fneg(asfloat(v27)));
        if (ex) v27 = vcc ? asuint(asfloat(v29)) : asuint(fneg(asfloat(v29)));
        if (ex) v29 = asuint(fract_(asfloat(v28)));
        vcc = ex && (asfloat(v28) >= fneg(asfloat(v28)));
        if (ex) v27 = asuint(mul_legacy(3.0f, asfloat(v27)));
        if (ex) v28 = vcc ? asuint(asfloat(v29)) : asuint(fneg(asfloat(v29)));
        if (ex) v27 = asuint(fmad(9.0f, asfloat(v28), asfloat(v27)));
        if (ex) v27 = uint(int(asfloat(v27)));
        if (ex) v27 = s54 + v27;
        if (ex) v28 = mul_hi_u32(0x38e38e39u, v27);
        if (ex) v28 = v28 >> (0x1u & 31u);
        if (ex) v28 = (v28 << (0x3u & 31u)) + v28;
        if (ex) v28 = v27 - v28;
        if (ex) v27 = 0x3f666666u;
        ex = ex && (0x0u != v28);
        if (ex) v27 = (v28 << (0x2u & 31u)) + 0x1cu;
        if (ex) v27 = 0x1cu & v27;
        if (ex) v27 = bfe_u32(0x18476352u, v27, 0x4u);
        if (ex) v27 = asuint(float(v27 & 0xffu));
        if (ex) v27 = asuint(mul_legacy(0.1f, asfloat(v27)));
        ex = m2;
        if (ex) v28 = asuint(mul_legacy(0.5f, asfloat(v27)));
        if (ex) v29 = asuint(float(v22));
        if (ex) v22 = v22 >> (0x1u & 31u);
        if (ex) v28 = asuint(trunc_(asfloat(v28)));
        if (ex) v31 = v29;
        if (ex) v33 = v29;
        if (ex) v27 = asuint(fmad(asfloat(v27), 0.5f, fneg(asfloat(v28))));
        if (ex) v28 = asuint(float(v21));
        if (ex) v21 = v21 >> (0x1u & 31u);
        if (ex) v30 = asuint(sin_turns(asfloat(v27)));
        if (ex) v32 = v28;
        if (ex) v35 = v28;
        if (ex) v27 = asuint(cos_turns(asfloat(v27)));
        if (ex) v33 = asuint(fmad(1.05f, asfloat(v30), asfloat(v33)));
        if (ex) v32 = asuint(fmad(1.05f, asfloat(v30), asfloat(v32)));
        if (ex) v28 = asuint(fmad(-1.05f, asfloat(v30), asfloat(v28)));
        if (ex) v35 = asuint(fmad(1.05f, asfloat(v27), asfloat(v35)));
        if (ex) v31 = asuint(fmad(-1.05f, asfloat(v27), asfloat(v31)));
        if (ex) v29 = asuint(fmad(1.05f, asfloat(v27), asfloat(v29)));
        if (ex) v30 = uint(asfloat(v32));
        if (ex) v28 = uint(asfloat(v28));
        if (ex) v32 = uint(asfloat(v35));
        if (ex) v27 = uint(asfloat(v31));
        if (ex) v31 = uint(asfloat(v33));
        if (ex) v29 = uint(asfloat(v29));
        if (ex) v30 = v30 >> (0x1u & 31u);
        if (ex) v32 = v32 >> (0x1u & 31u);
        if (ex) v27 = v27 >> (0x1u & 31u);
        if (ex) v31 = v31 >> (0x1u & 31u);
        if (ex) v28 = v28 >> (0x1u & 31u);
        if (ex) v29 = v29 >> (0x1u & 31u);
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v27, v30), 0)); v33 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v31, v32), 0)); v35 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v29, v28), 0)); v36 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v27, v28), 0)); v37 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v31, v32), 0)); v31 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v27, v30), 0)); v30 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v29, v28), 0)); v29 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v27, v28), 0)); v27 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v22, v21), 0)); v21 = asuint(t.x); }
        if (ex) v28 = asuint(rcp_(abs(asfloat(v33))));
        if (ex) v22 = asuint(rcp_(abs(asfloat(v35))));
        if (ex) v35 = asuint(float(v31 & 0xffu));
        if (ex) v31 = bfe_u32(v31, 0xdu, 0x1u);
        if (ex) v38 = bfe_u32(v27, 0xdu, 0x1u);
        if (ex) v27 = asuint(float(v27 & 0xffu));
        if (ex) v32 = asuint(rcp_(abs(asfloat(v36))));
        if (ex) v28 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v28), 1.0f));
        if (ex) v36 = bfe_u32(v30, 0xdu, 0x1u);
        if (ex) v31 = asuint(float(v31 & 0xffu));
        if (ex) v27 = asuint(mul_legacy(0.00392156886f, asfloat(v27)));
        if (ex) v33 = asuint(rcp_(abs(asfloat(v37))));
        if (ex) v22 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v22), 1.0f));
        m8 = ex && (0.075f > abs(asfloat(v28)));
        if (ex) v28 = asuint(mul_legacy(0.00392156886f, asfloat(v35)));
        if (ex) v37 = bfe_u32(v29, 0xdu, 0x1u);
        if (ex) v36 = asuint(float(v36 & 0xffu));
        m2 = ex && (0.075f > abs(asfloat(v22)));
        if (ex) v22 = asuint(float(v30 & 0xffu));
        if (ex) v30 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v32), 1.0f));
        if (ex) v32 = m8 ? 0x3f800000u : 0x0u;
        if (ex) v29 = asuint(float(v29 & 0xffu));
        if (ex) v35 = m2 ? 0x3f800000u : 0x0u;
        if (ex) v22 = asuint(mul_legacy(0.00392156886f, asfloat(v22)));
        m2 = ex && (0.075f > abs(asfloat(v30)));
        if (ex) v30 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v33), 1.0f));
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v28)));
        if (ex) v33 = asuint(fadd(asfloat(v32), asfloat(v35)));
        if (ex) v31 = asuint(fadd(asfloat(v36), asfloat(v31)));
        if (ex) v34 = m2 ? 0x3f800000u : 0x0u;
        m2 = ex && (0.075f > abs(asfloat(v30)));
        if (ex) v36 = asuint(float(v37 & 0xffu));
        if (ex) v29 = asuint(mul_legacy(0.00392156886f, asfloat(v29)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v35)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v22), asfloat(v22)));
        if (ex) v30 = m2 ? 0x3f800000u : 0x0u;
        if (ex) v33 = asuint(fadd(asfloat(v33), asfloat(v34)));
        if (ex) v35 = v21 >> (0xdu & 31u);
        if (ex) v37 = asuint(float(v38 & 0xffu));
        if (ex) v31 = asuint(fadd(asfloat(v31), asfloat(v36)));
        if (ex) v21 = asuint(float(v21 & 0xffu));
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v32), asfloat(v28)));
        if (ex) v22 = asuint(fadd(asfloat(v33), asfloat(v30)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v29), asfloat(v29)));
        if (ex) v32 = 0x1u & v35;
        if (ex) v31 = asuint(fadd(asfloat(v31), asfloat(v37)));
        if (ex) v21 = asuint(mul_legacy(0.00392156886f, asfloat(v21)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v27), asfloat(v27)));
        if (ex) v28 = asuint(fmad(asfloat(v29), asfloat(v34), asfloat(v28)));
        if (ex) v33 = asuint(rcp_(asfloat(v22)));
        vcc = ex && (0x1u == v32);
        m2 = ex && (0.0f < asfloat(v31));
        if (ex) v21 = asuint(mul_legacy(asfloat(v21), asfloat(v21)));
        if (ex) v28 = asuint(fmad(asfloat(v27), asfloat(v30), asfloat(v28)));
        vcc = vcc || m2; scc = vcc;
        m2 = ex && (0.0f == asfloat(v22));
        if (ex) v21 = vcc ? 0x0u : v21;
        if (ex) v27 = asuint(mul_legacy(asfloat(v28), asfloat(v33)));
        if (ex) v21 = m2 ? v21 : v27;
        if (ex) v22 = asuint(saturate(fadd(asfloat(v21), asfloat(v26))));
        if (ex) v26 = vcc ? v21 : v22;
        j_02aa0 = j_02aa0 || (true); live = !(true);
    }
    live = live || j_02a6c;
    if (live) {
        if (ex) v21 = v8;
        j_02ab0 = j_02ab0 || (true); live = !(true);
    }
    live = live || j_02a74;
    if (live) {
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v22, v21), 0)); v21 = asuint(t.x); }
        if (ex) v21 = asuint(float(v21 & 0xffu));
        if (ex) v21 = asuint(mul_legacy(0.00392156886f, asfloat(v21)));
        if (ex) v26 = asuint(saturate(fmad(asfloat(v21), asfloat(v21), asfloat(v26))));
    }
    live = live || j_02aa0;
    if (live) {
        if (ex) v22 = asuint(mul_legacy(asfloat(v26), asfloat(v8)));
        if (ex) v21 = asuint(mul_legacy(asfloat(v26), asfloat(v8)));
        if (ex) v8 = v22;
    }
    live = live || j_02ab0;
    if (live) {
        vcc = ex && (0.0001f < asfloat(v8));
        m2 = ex && (0.0001f < asfloat(v21));
        m2 = vcc || m2; scc = m2;
        { bool t = m2; m26 = ex; ex = ex && t; scc = ex; }
        j_046b4 = j_046b4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v21 = v13 >> (0x3u & 31u);
        if (ex) v22 = 0x3u & v13;
        if (ex) v25 = asuint(saturate(fadd(fmul(asfloat(v25), -2.0f), 1.0f)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v11), asfloat(v2)));
        if (ex) v21 = 0x1u & v21;
        vcc = ex && (0x1u == v22);
        m2 = ex && (0.0f == asfloat(v25));
        if (ex) v22 = asuint(mul_legacy(asfloat(v10), asfloat(v2)));
        { uint2 w = cbv_at(e_1_120, 96u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_1_120, 296u); s20 = view_dword(w, 0u); }
        { s12 = c_1_0_272_0; s13 = c_1_0_272_1; s14 = c_1_0_272_2; s15 = c_1_0_272_3; }
        m8 = ex && (0x1u == v21);
        if (ex) v21 = asuint(mul_legacy(asfloat(v12), asfloat(v2)));
        m10 = vcc || m8; scc = m10;
        vcc = m10 && m2; scc = vcc;
        if (ex) v16 = asuint(fmad(asfloat(s19), asfloat(v26), asfloat(v16)));
        if (ex) v14 = asuint(fmad(asfloat(s19), asfloat(v21), asfloat(v14)));
        if (ex) v15 = asuint(fmad(asfloat(s19), asfloat(v22), asfloat(v15)));
        scc = s20 != 0x0u;
        m28 = scc ? ex : false;
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_02b78 = j_02b78 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 184u); s15 = view_dword(w, 0u); }
        if (ex) v21 = s15;
    }
    live = live || j_02b78;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_02ba0 = j_02ba0 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 116u); s15 = view_dword(w, 0u); }
        if (ex) v21 = asuint(fmad(asfloat(s15), asfloat(v25), asfloat(s17)));
    }
    live = live || j_02ba0;
    if (live) {
        ex = m10;
        if (ex) v26 = s16;
        if (ex) v27 = s18;
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_02bd0 = j_02bd0 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 152u); s15 = view_dword(w, 0u); }
        if (ex) v27 = s15;
    }
    live = live || j_02bd0;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_02bf4 = j_02bf4 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 120u); s15 = view_dword(w, 0u); }
        if (ex) v27 = asuint(fmad(asfloat(s15), asfloat(v25), asfloat(v27)));
    }
    live = live || j_02bf4;
    if (live) {
        ex = m10;
        { uint2 w = cbv_at(e_1_120, 240u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_02c1c = j_02c1c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v22 = s18;
    }
    live = live || j_02c1c;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_02c30 = j_02c30 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v22 = asuint(fmad(asfloat(s17), asfloat(v25), asfloat(s16)));
    }
    live = live || j_02c30;
    if (live) {
        ex = m10;
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_02c5c = j_02c5c || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 180u); s15 = view_dword(w, 0u); }
        if (ex) v28 = s15;
    }
    live = live || j_02c5c;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_02c88 = j_02c88 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 112u); s15 = view_dword(w, 0u); }
        if (ex) v28 = asuint(fmad(asfloat(s15), asfloat(v25), asfloat(v26)));
    }
    live = live || j_02c88;
    if (live) {
        ex = m10;
        m10 = m2 != true; scc = m10;
        { bool t = m10; m10 = ex; ex = ex && t; scc = ex; }
        j_02cf8 = j_02cf8 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 256u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_1_120, 272u); s15 = view_dword(w, 0u); }
        if (ex) v26 = asuint(fsub(asfloat(s17), asfloat(s16)));
        if (ex) v29 = asuint(fsub(asfloat(v2), asfloat(s16)));
        if (ex) v30 = asuint(fsub(asfloat(s18), asfloat(v22)));
        if (ex) v31 = asuint(fsub(asfloat(s19), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(s15), asfloat(v27)));
        if (ex) v26 = asuint(rcp_(asfloat(v26)));
        if (ex) v26 = asuint(saturate(mul_legacy(asfloat(v29), asfloat(v26))));
        if (ex) v29 = asuint(mul_legacy(asfloat(v26), asfloat(v26)));
        if (ex) v26 = asuint(fadd(fmul(-2.0f, asfloat(v26)), 3.0f));
        if (ex) v26 = asuint(mul_legacy(asfloat(v29), asfloat(v26)));
        if (ex) v27 = asuint(fmad(asfloat(v32), asfloat(v26), asfloat(v27)));
        if (ex) v28 = asuint(fmad(asfloat(v31), asfloat(v26), asfloat(v28)));
        if (ex) v22 = asuint(fmad(asfloat(v26), asfloat(v30), asfloat(v22)));
    }
    live = live || j_02cf8;
    if (live) {
        ex = m10;
        if (ex) v26 = 0x3f666666u;
        m8 = m8 != true; scc = m8;
        { bool t = m8; m16 = ex; ex = ex && t; scc = ex; }
        j_02d30 = j_02d30 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 276u); s8 = view_dword(w, 0u); }
        if (ex) v26 = s8;
    }
    live = live || j_02d30;
    if (live) {
        ex = m16;
        if (ex) v13 = v13 >> (0x6u & 31u);
        if (ex) v13 = 0x1u & v13;
        m8 = ex && (0x1u == v13);
        m8 = m8 || vcc; scc = m8;
        { bool t = m8; m16 = ex; ex = ex && t; scc = ex; }
        j_02d8c = j_02d8c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v13 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        s8 = 0x3ba3d70au;
        if (ex) v29 = asuint(fmad(0.005f, asfloat(v24), asfloat(s8)));
        if (ex) v13 = asuint(fmad(asfloat(v20), asfloat(v11), asfloat(v13)));
        if (ex) v13 = asuint(fmad(asfloat(v19), asfloat(v10), asfloat(v13)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v13)));
        if (ex) v13 = asuint(saturate(fmad(fneg(asfloat(v13)), asfloat(v13), 1.0f)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v29)));
        if (ex) v16 = asuint(fmad(asfloat(v13), asfloat(v20), asfloat(v16)));
        if (ex) v14 = asuint(fmad(asfloat(v13), asfloat(v18), asfloat(v14)));
        if (ex) v15 = asuint(fmad(asfloat(v13), asfloat(v19), asfloat(v15)));
    }
    live = live || j_02d8c;
    if (live) {
        ex = m16 && !ex; scc = ex;
        j_02df4 = j_02df4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v13 = 0xc20u & v17;
        m10 = ex && (0x5u != v23);
        m8 = ex && (0x0u == v13);
        m0 = m0 && m8; scc = m0;
        m0 = m0 && m10; scc = m0;
        { bool t = m0; m0 = ex; ex = ex && t; scc = ex; }
        if (ex) v13 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        s8 = 0x3ba3d70au;
        if (ex) v17 = asuint(fmad(0.005f, asfloat(v24), asfloat(s8)));
        if (ex) v13 = asuint(fmad(asfloat(v20), asfloat(v11), asfloat(v13)));
        if (ex) v13 = asuint(fmad(asfloat(v19), asfloat(v10), asfloat(v13)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v13)));
        if (ex) v13 = asuint(saturate(fmad(fneg(asfloat(v13)), asfloat(v13), 1.0f)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v17)));
        if (ex) v16 = asuint(fmad(asfloat(v13), asfloat(v20), asfloat(v16)));
        if (ex) v14 = asuint(fmad(asfloat(v13), asfloat(v18), asfloat(v14)));
        if (ex) v15 = asuint(fmad(asfloat(v13), asfloat(v19), asfloat(v15)));
    }
    live = live || j_02df4;
    if (live) {
        ex = m16;
        if (ex) v13 = 0x3ecccccdu;
        if (ex) v13 = vcc ? v13 : 0x40200000u;
        if (ex) v13 = asuint(vmax(asfloat(v2), asfloat(v13)));
        if (ex) v17 = asuint(mul_legacy(asfloat(v13), asfloat(v28)));
        if (ex) v13 = asuint(sqrt_(asfloat(v27)));
        { uint2 w = cbv_at(e_1_120, 252u); s8 = view_dword(w, 0u); }
        { bool t = m2; m2 = ex; ex = ex && t; scc = ex; }
        j_02e4c = j_02e4c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = 0x3e4ccccdu;
        if (ex) v18 = vcc ? v18 : 0x41000000u;
        if (ex) v19 = asuint(vmin(asfloat(v18), asfloat(v17)));
        if (ex) v18 = s8;
    }
    live = live || j_02e4c;
    if (live) {
        ex = m2 && !ex; scc = ex;
        j_02e90 = j_02e90 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = asuint(fmad(0.65f, asfloat(v25), 1.0f));
        s0 = s8 & 0xffffffefu; scc = s0 != 0u;
        if (ex) v19 = s0;
        m0 = ex && (asfloat(v25) > asfloat(v24));
        if (ex) v20 = asuint(fmad(asfloat(v17), asfloat(v18), -8.0f));
        if (ex) v18 = m0 ? v19 : s8;
        if (ex) v19 = asuint(fmad(asfloat(v20), asfloat(v25), 8.0f));
    }
    live = live || j_02e90;
    if (live) {
        ex = m2;
        if (ex) v20 = asuint(mul_legacy(asfloat(s13), asfloat(v12)));
        if (ex) v12 = asuint(mul_legacy(asfloat(s12), asfloat(v19)));
        if (ex) v17 = asuint(mul_legacy(asfloat(s13), asfloat(v19)));
        if (ex) v19 = asuint(mul_legacy(asfloat(s14), asfloat(v19)));
        m8 = vcc != true; scc = m8;
        if (ex) v20 = asuint(fmad(asfloat(s12), asfloat(v11), asfloat(v20)));
        if (ex) v11 = 0xfffffffdu + v23;
        if (ex) v20 = asuint(fmad(asfloat(s14), asfloat(v10), asfloat(v20)));
        m0 = ex && (0x1u < v11);
        if (ex) v11 = 0x3c4ccccdu;
        m2 = ex && (-0.0f > asfloat(v20));
        m0 = m0 && m8; scc = m0;
        if (ex) v10 = m2 ? 0x3f800000u : 0x0u;
        { bool t = m0; m8 = ex; ex = ex && t; scc = ex; }
        j_02f04 = j_02f04 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 156u); s0 = view_dword(w, 0u); }
        if (ex) v11 = s0;
    }
    live = live || j_02f04;
    if (live) {
        ex = m8;
        if (ex) v20 = 0x3f933333u;
        if (ex) v25 = asuint(fsub(asfloat(v16), asfloat(v12)));
        if (ex) v17 = asuint(fsub(asfloat(v14), asfloat(v17)));
        if (ex) v29 = m28 ? 0x40000000u : 0x3f800000u;
        if (ex) v19 = asuint(fsub(asfloat(v15), asfloat(v19)));
        if (ex) v12 = vcc ? v20 : 0x3fa00000u;
        if (ex) v23 = 0x40c00000u;
        if (ex) v28 = v18 >> (0x2u & 31u);
        if (ex) v30 = v18 >> (0x9u & 31u);
        if (ex) v23 = vcc ? v23 : 0x42000000u;
        if (ex) v30 = 0x1u & v30;
        if (ex) v23 = asuint(rcp_(asfloat(v23)));
        { uint2 w = cbv_at(e_1_100, 360u); s30 = view_dword(w, 0u); s31 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_120, 496u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); s10 = view_dword(w, 2u); s11 = view_dword(w, 3u); s12 = view_dword(w, 4u); s13 = view_dword(w, 5u); s14 = view_dword(w, 6u); s15 = view_dword(w, 7u); s16 = view_dword(w, 8u); s17 = view_dword(w, 9u); s18 = view_dword(w, 10u); s19 = view_dword(w, 11u); s20 = view_dword(w, 12u); s21 = view_dword(w, 13u); s22 = view_dword(w, 14u); s23 = view_dword(w, 15u); }
        { uint2 w = cbv_at(e_1_100, 376u); s28 = view_dword(w, 0u); s29 = view_dword(w, 1u); }
        if (ex) v33 = asuint(mul_legacy(asfloat(s31), asfloat(v16)));
        if (ex) v20 = asuint(mul_legacy(asfloat(s11), asfloat(v25)));
        if (ex) v27 = asuint(mul_legacy(asfloat(s9), asfloat(v25)));
        if (ex) v31 = asuint(mul_legacy(asfloat(s8), asfloat(v25)));
        { uint2 w = cbv_at(e_1_100, 392u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_100, 408u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); }
        if (ex) v20 = asuint(fmad(asfloat(s15), asfloat(v17), asfloat(v20)));
        if (ex) v27 = asuint(fmad(asfloat(s13), asfloat(v17), asfloat(v27)));
        if (ex) v31 = asuint(fmad(asfloat(s12), asfloat(v17), asfloat(v31)));
        if (ex) v35 = asuint(mul_legacy(asfloat(s10), asfloat(v25)));
        if (ex) v33 = asuint(fmad(asfloat(s29), asfloat(v14), asfloat(v33)));
        if (ex) v20 = asuint(fmad(asfloat(s19), asfloat(v19), asfloat(v20)));
        if (ex) v27 = asuint(fmad(asfloat(s17), asfloat(v19), asfloat(v27)));
        if (ex) v31 = asuint(fmad(asfloat(s16), asfloat(v19), asfloat(v31)));
        if (ex) v16 = asuint(mul_legacy(asfloat(s30), asfloat(v16)));
        if (ex) v35 = asuint(fmad(asfloat(s14), asfloat(v17), asfloat(v35)));
        if (ex) v20 = asuint(fadd(asfloat(s23), asfloat(v20)));
        if (ex) v27 = asuint(fsub(fneg(asfloat(s21)), asfloat(v27)));
        if (ex) v31 = asuint(fadd(asfloat(s20), asfloat(v31)));
        if (ex) v16 = asuint(fmad(asfloat(s28), asfloat(v14), asfloat(v16)));
        if (ex) v35 = asuint(fmad(asfloat(s18), asfloat(v19), asfloat(v35)));
        if (ex) v32 = asuint(rcp_(asfloat(v20)));
        if (ex) v34 = asuint(fmul(fadd(asfloat(v27), asfloat(v20)), 0.5f));
        if (ex) v20 = asuint(fmul(fadd(asfloat(v31), asfloat(v20)), 0.5f));
        if (ex) v33 = asuint(fmad(asfloat(s9), asfloat(v15), asfloat(v33)));
        if (ex) v16 = asuint(fmad(asfloat(s8), asfloat(v15), asfloat(v16)));
        if (ex) v15 = asuint(fadd(asfloat(s22), asfloat(v35)));
        if (ex) v17 = asuint(fadd(asfloat(s1), asfloat(v33)));
        if (ex) v33 = asuint(fadd(asfloat(s0), asfloat(v16)));
        if (ex) v25 = asuint(fmad(asfloat(v34), asfloat(v32), fneg(asfloat(v9))));
        if (ex) v14 = asuint(fmad(asfloat(v20), asfloat(v32), fneg(asfloat(v7))));
        if (ex) v16 = 0xffffffffu;
        if (ex) v19 = asuint(rcp_(asfloat(v17)));
        if (ex) v17 = 0x1u & v28;
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v23)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v14), asfloat(v23)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v15), asfloat(v32)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v20), asfloat(v32)));
        vcc = ex && (0x1u == v17);
        if (ex) v14 = asuint(mul_legacy(asfloat(s65), asfloat(v25)));
        if (ex) v31 = asuint(mul_legacy(asfloat(s64), asfloat(v27)));
        m0 = ex;
        if (ex) v17 = asuint(fmad(asfloat(v19), fneg(asfloat(v33)), asfloat(v28)));
        if (ex) v15 = vcc ? v22 : v21;
        if (ex) v14 = asuint(mul_legacy(asfloat(v14), asfloat(v14)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v17), asfloat(v23)));
        if (ex) v17 = vcc ? v26 : v13;
        if (ex) v14 = asuint(fmad(asfloat(v31), asfloat(v31), asfloat(v14)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v33), asfloat(v19)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v27), asfloat(v29)));
        if (ex) v33 = asuint(mul_legacy(asfloat(v25), asfloat(v29)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v22), asfloat(v29)));
        if (ex) v14 = asuint(rsq_(asfloat(v14)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v34), asfloat(v32)));
        if (ex) v7 = asuint(fmad(asfloat(v31), asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fmad(asfloat(v33), asfloat(v14), asfloat(v9)));
        if (ex) v26 = asuint(fmad(asfloat(v29), asfloat(v14), asfloat(v26)));
        if (ex) v14 = 0x3f800000u;
        ex = ex && (0x1u == v30);
        if (ex) v14 = asuint(fsub(asfloat(v28), asfloat(v26)));
        if (ex) v16 = asuint(fsub(asfloat(v26), asfloat(v14)));
        if (ex) v14 = asuint(vmax(abs(asfloat(v14)), asfloat(v16)));
        if (ex) v16 = 0x0u;
        ex = m0;
        if (ex) v29 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v7)));
        if (ex) v30 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v9)));
        if (ex) v31 = 0x20u & v18;
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v26)));
        m28 = ex;
        { uint2 w = cbv_at(e_0_880, 536u); s0 = view_dword(w, 0u); }
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        s3 = 0x0u;
        s0 = s0 << (0x5u & 31u); scc = s0 != 0u;
        heap0 = s0;
        s0 = 0x1b6u;
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v29), asfloat(v30)), 0.0f); v29 = asuint(t.x); }
        vcc = ex && (0.0f > asfloat(v29));
        if (ex) v30 = 0x7fffffffu & v29;
        if (ex) v29 = vcc ? v13 : v17;
        ex = ex && (0x0u == v31);
        j_03c38 = j_03c38 || (!ex); live = !(!ex);
    }
    if (live) {
        m2 = ex;
        ex = ex && (0xffffffffu == v16);
        j_03174 = j_03174 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v19 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v20 = vcc ? v15 : v21;
        m16 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v19), asfloat(v30)));
        if (ex) v32 = asuint(fsub(asfloat(v19), asfloat(v28)));
        if (ex) v19 = 0x3f800000u;
        if (ex) v20 = asuint(mul_legacy(asfloat(v20), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v20));
        m0 = ex && (asfloat(v30) < asfloat(v28));
        if (ex) v19 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v19 = asuint(fmad(asfloat(v19), asfloat(v29), 1.0f));
        ex = m16;
    }
    live = live || j_03174;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v14), asfloat(v23), asfloat(v28)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v14), asfloat(v23)));
        if (ex) v20 = asuint(fsub(asfloat(v28), asfloat(v30)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v29)));
        m0 = ex && (abs(asfloat(v20)) < asfloat(v19));
        if (ex) v19 = m0 ? v28 : 0x3f800000u;
        ex = m2;
        if (ex) v20 = asuint(fadd(asfloat(v7), asfloat(v27)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v28 = asuint(fadd(asfloat(v9), asfloat(v25)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v7 = asuint(fmad(asfloat(v29), asfloat(v24), asfloat(v20)));
        s2 = 0x14000000u;
        if (ex) v9 = asuint(fmad(asfloat(v30), asfloat(v24), asfloat(v28)));
        s3 = 0x0u;
        if (ex) v27 = asuint(fadd(asfloat(v26), asfloat(v22)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v22), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v7), asfloat(v9)), 0.0f); v25 = asuint(t.x); }
        if (ex) v7 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        m2 = ex;
        if (ex) v9 = asuint(fmad(asfloat(v31), asfloat(v24), asfloat(v27)));
        m0 = ex && (0.0f > asfloat(v25));
        if (ex) v23 = 0x7fffffffu & v25;
        if (ex) v22 = m0 ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_0325c = j_0325c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v25 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v26 = m0 ? v15 : v21;
        m16 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v25), asfloat(v23)));
        if (ex) v25 = asuint(fsub(asfloat(v25), asfloat(v9)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v32)));
        if (ex) v32 = 0x3f800000u;
        ex = ex && (asfloat(v25) < asfloat(v26));
        m0 = ex && (asfloat(v23) < asfloat(v9));
        if (ex) v9 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v32 = asuint(fmad(asfloat(v9), asfloat(v22), 1.0f));
        ex = m16;
    }
    live = live || j_0325c;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v9 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v9)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v22 = asuint(fsub(1.0f, asfloat(v22)));
        if (ex) v23 = asuint(fsub(asfloat(v9), asfloat(v23)));
        m0 = ex && (abs(asfloat(v23)) < asfloat(v25));
        if (ex) v32 = m0 ? v22 : 0x3f800000u;
        ex = m2;
        if (ex) v22 = asuint(fadd(asfloat(v28), asfloat(v30)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v30), asfloat(v12)));
        if (ex) v9 = asuint(fadd(asfloat(v20), asfloat(v29)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v29), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v23 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v22)));
        s2 = 0x14000000u;
        if (ex) v20 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v9)));
        s3 = 0x0u;
        if (ex) v28 = asuint(mul_legacy(asfloat(v7), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v20), asfloat(v23)), 0.0f); v29 = asuint(t.x); }
        if (ex) v23 = asuint(fadd(asfloat(v27), asfloat(v31)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v31), asfloat(v12)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v32), asfloat(v19)));
        m2 = ex;
        if (ex) v19 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v23)));
        m0 = ex && (0.0f > asfloat(v29));
        if (ex) v30 = 0x7fffffffu & v29;
        if (ex) v29 = m0 ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_03348 = j_03348 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v7 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v31 = m0 ? v15 : v21;
        m16 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v7), asfloat(v30)));
        if (ex) v33 = asuint(fsub(asfloat(v7), asfloat(v19)));
        if (ex) v7 = 0x3f800000u;
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        ex = ex && (asfloat(v33) < asfloat(v31));
        m0 = ex && (asfloat(v30) < asfloat(v19));
        if (ex) v7 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v7 = asuint(fmad(asfloat(v7), asfloat(v29), 1.0f));
        ex = m16;
    }
    live = live || j_03348;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v19 = asuint(fmad(asfloat(v14), asfloat(v28), asfloat(v19)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v14), asfloat(v28)));
        if (ex) v29 = asuint(fsub(1.0f, asfloat(v29)));
        if (ex) v19 = asuint(fsub(asfloat(v19), asfloat(v30)));
        m0 = ex && (abs(asfloat(v19)) < asfloat(v7));
        if (ex) v7 = m0 ? v29 : 0x3f800000u;
        ex = m2;
        if (ex) v29 = asuint(fadd(asfloat(v9), asfloat(v25)));
        if (ex) v30 = asuint(fadd(asfloat(v22), asfloat(v26)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v9 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v29)));
        if (ex) v19 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v30)));
        s3 = 0x0u;
        if (ex) v7 = asuint(mul_legacy(asfloat(v20), asfloat(v7)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v9), asfloat(v19)), 0.0f); v31 = asuint(t.x); }
        if (ex) v9 = asuint(fadd(asfloat(v23), asfloat(v27)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        m2 = ex;
        if (ex) v22 = asuint(fmad(asfloat(v19), asfloat(v24), asfloat(v9)));
        m0 = ex && (0.0f > asfloat(v31));
        if (ex) v28 = 0x7fffffffu & v31;
        if (ex) v23 = m0 ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_03434 = j_03434 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v27 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v31 = m0 ? v15 : v21;
        m16 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v27), asfloat(v28)));
        if (ex) v33 = asuint(fsub(asfloat(v27), asfloat(v22)));
        if (ex) v27 = 0x3f800000u;
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        ex = ex && (asfloat(v33) < asfloat(v31));
        m0 = ex && (asfloat(v28) < asfloat(v22));
        if (ex) v22 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v27 = asuint(fmad(asfloat(v22), asfloat(v23), 1.0f));
        ex = m16;
    }
    live = live || j_03434;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v22 = asuint(fmad(asfloat(v14), asfloat(v20), asfloat(v22)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v14), asfloat(v20)));
        if (ex) v23 = asuint(fsub(1.0f, asfloat(v23)));
        if (ex) v22 = asuint(fsub(asfloat(v22), asfloat(v28)));
        m0 = ex && (abs(asfloat(v22)) < asfloat(v27));
        if (ex) v27 = m0 ? v23 : 0x3f800000u;
        ex = m2;
        if (ex) v22 = asuint(fadd(asfloat(v29), asfloat(v25)));
        if (ex) v23 = asuint(fadd(asfloat(v30), asfloat(v26)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        if (ex) v29 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v23)));
        s3 = 0x0u;
        if (ex) v18 = 0x10u & v18;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v19)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v28), asfloat(v29)), 0.0f); v29 = asuint(t.x); }
        m0 = ex && (0x0u == v18);
        if (ex) v18 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v20), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v29));
        if (ex) v29 = 0x7fffffffu & v29;
        m16 = m0 || m2; scc = m16;
        if (ex) v28 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v20 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_0353c = j_0353c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v27 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v27), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v27), asfloat(v28)));
        if (ex) v27 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v28));
        if (ex) v27 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v27 = asuint(fmad(asfloat(v20), asfloat(v27), 1.0f));
        ex = m18;
    }
    live = live || j_0353c;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v28)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v20 = asuint(fsub(1.0f, asfloat(v20)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v29)));
        m2 = ex && (abs(asfloat(v28)) < asfloat(v27));
        if (ex) v27 = m2 ? v20 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v22 = asuint(fadd(asfloat(v23), asfloat(v26)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v26 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v26), asfloat(v28)), 0.0f); v26 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) v27 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        m2 = ex && (0.0f > asfloat(v26));
        if (ex) v29 = 0x7fffffffu & v26;
        m16 = m0 || m2; scc = m16;
        if (ex) v28 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = m2 ? v13 : v28;
        ex = ex && (0xffffffffu == v16);
        j_03638 = j_03638 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v27)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v28), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_03638;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v27)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v28)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        m2 = ex && (abs(asfloat(v27)) < asfloat(v26));
        if (ex) v26 = m2 ? v28 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v26)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v28));
        if (ex) v29 = 0x7fffffffu & v28;
        m16 = m0 || m2; scc = m16;
        if (ex) v27 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v28 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_03734 = j_03734 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v27)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v28), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_03734;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v27)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v28)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        m2 = ex && (abs(asfloat(v27)) < asfloat(v26));
        if (ex) v26 = m2 ? v28 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v26)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v28));
        if (ex) v29 = 0x7fffffffu & v28;
        m16 = m0 || m2; scc = m16;
        if (ex) v27 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v28 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_03830 = j_03830 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v27)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v28), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_03830;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v27)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v28)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        m2 = ex && (abs(asfloat(v27)) < asfloat(v26));
        if (ex) v26 = m2 ? v28 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v26)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v28));
        if (ex) v29 = 0x7fffffffu & v28;
        m16 = m0 || m2; scc = m16;
        if (ex) v27 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v26 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_0392c = j_0392c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v28 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v28), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v28), asfloat(v27)));
        if (ex) v28 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v27 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v28 = asuint(fmad(asfloat(v26), asfloat(v27), 1.0f));
        ex = m18;
    }
    live = live || j_0392c;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v27)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v26)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        m2 = ex && (abs(asfloat(v27)) < asfloat(v28));
        if (ex) v28 = m2 ? v26 : 0x3f800000u;
        ex = m16;
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s18 = 0x14000000u;
        if (ex) v23 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v20)));
        s19 = 0x0u;
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v28)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v23), asfloat(v27)), 0.0f); v29 = asuint(t.x); }
        if (ex) v23 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v19 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v23)));
        m2 = ex && (0.0f > asfloat(v29));
        if (ex) v18 = 0x7fffffffu & v29;
        m16 = m0 || m2; scc = m16;
        if (ex) v30 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v9 = asuint(mul_legacy(asfloat(v30), asfloat(v17)));
        if (ex) v9 = m2 ? v13 : v9;
        ex = ex && (0xffffffffu == v16);
        j_03a28 = j_03a28 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v29 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v29), asfloat(v18)));
        if (ex) v32 = asuint(fsub(asfloat(v29), asfloat(v19)));
        if (ex) v29 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v18) < asfloat(v19));
        if (ex) v18 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v18), 1.0f));
        ex = m18;
    }
    live = live || j_03a28;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v19 = asuint(fmad(asfloat(v14), asfloat(v28), asfloat(v19)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v14), asfloat(v28)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v9)));
        if (ex) v18 = asuint(fsub(asfloat(v19), asfloat(v18)));
        m2 = ex && (abs(asfloat(v18)) < asfloat(v29));
        if (ex) v29 = m2 ? v9 : 0x3f800000u;
        ex = m16;
        if (ex) v18 = asuint(fadd(asfloat(v20), asfloat(v26)));
        if (ex) v9 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v25 = asuint(fmad(asfloat(v19), asfloat(v24), asfloat(v9)));
        if (ex) v22 = asuint(fmad(asfloat(v20), asfloat(v24), asfloat(v18)));
        s19 = 0x0u;
        if (ex) v23 = asuint(fadd(asfloat(v23), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v22), asfloat(v25)), 0.0f); v30 = asuint(t.x); }
        if (ex) v25 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v26 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v23)));
        m2 = ex && (0.0f > asfloat(v30));
        m16 = m0 || m2; scc = m16;
        if (ex) v22 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v27 = asuint(mul_legacy(asfloat(v22), asfloat(v17)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v7), asfloat(v29)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        if (ex) v28 = 0x7fffffffu & v30;
        if (ex) v27 = m2 ? v13 : v27;
        ex = ex && (0xffffffffu == v16);
        j_03b24 = j_03b24 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v29 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v29), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v29), asfloat(v26)));
        if (ex) v29 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v28) < asfloat(v26));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v29 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_03b24;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v26 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v26)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v26 = asuint(fsub(asfloat(v26), asfloat(v28)));
        m2 = ex && (abs(asfloat(v26)) < asfloat(v29));
        if (ex) v29 = m2 ? v27 : 0x3f800000u;
        ex = m16;
        if (ex) v24 = asuint(mul_legacy(asfloat(v12), asfloat(v24)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        s19 = 0x0u;
        if (ex) v19 = asuint(fmad(asfloat(v24), asfloat(v19), asfloat(v19)));
        if (ex) v20 = asuint(fmad(asfloat(v24), asfloat(v20), asfloat(v20)));
        if (ex) v25 = asuint(fmad(asfloat(v24), asfloat(v25), asfloat(v25)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v22), asfloat(v29)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v9)));
        if (ex) v18 = asuint(fadd(asfloat(v20), asfloat(v18)));
        if (ex) v9 = asuint(fadd(asfloat(v25), asfloat(v23)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v18), asfloat(v19)), 0.0f); v18 = asuint(t.x); }
        m16 = ex;
        m2 = ex && (0.0f > asfloat(v18));
        if (ex) v18 = 0x7fffffffu & v18;
        m0 = m0 || m2; scc = m0;
        if (ex) v19 = m0 ? 0x3f800000u : 0x0u;
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v17)));
        if (ex) v13 = m2 ? v13 : v19;
        ex = ex && (0xffffffffu == v16);
        j_03c08 = j_03c08 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v7 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v15 = m2 ? v15 : v21;
        m2 = ex;
        if (ex) v16 = asuint(fsub(asfloat(v7), asfloat(v18)));
        if (ex) v17 = asuint(fsub(asfloat(v7), asfloat(v9)));
        if (ex) v7 = 0x3f800000u;
        if (ex) v15 = asuint(mul_legacy(asfloat(v15), asfloat(v16)));
        ex = ex && (asfloat(v17) < asfloat(v15));
        m0 = ex && (asfloat(v18) < asfloat(v9));
        if (ex) v7 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v7 = asuint(fmad(asfloat(v13), asfloat(v7), 1.0f));
        ex = m2;
    }
    live = live || j_03c08;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v12)));
        if (ex) v12 = asuint(fsub(1.0f, asfloat(v13)));
        if (ex) v9 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v9)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fsub(asfloat(v9), asfloat(v18)));
        m0 = ex && (abs(asfloat(v9)) < asfloat(v7));
        if (ex) v7 = m0 ? v12 : 0x3f800000u;
        ex = m16;
        if (ex) v7 = asuint(mul_legacy(asfloat(v22), asfloat(v7)));
    }
    live = live || j_03c38;
    if (live) {
        ex = m28 && !ex; scc = ex;
        j_0468c = j_0468c || (!ex); live = !(!ex);
    }
    if (live) {
        m0 = ex;
        ex = ex && (0xffffffffu == v16);
        j_03c88 = j_03c88 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v31 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v18), asfloat(v30)));
        if (ex) v33 = asuint(fsub(asfloat(v18), asfloat(v28)));
        if (ex) v18 = 0x3f800000u;
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        ex = ex && (asfloat(v33) < asfloat(v31));
        vcc = ex && (asfloat(v30) < asfloat(v28));
        if (ex) v18 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v18 = asuint(fmad(asfloat(v18), asfloat(v29), 1.0f));
        ex = m2;
    }
    live = live || j_03c88;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v14), asfloat(v23), asfloat(v28)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v14), asfloat(v23)));
        if (ex) v29 = asuint(fsub(1.0f, asfloat(v29)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v30)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v18));
        if (ex) v18 = vcc ? v29 : 0x3f800000u;
        ex = m0;
        if (ex) v28 = asuint(fadd(asfloat(v7), asfloat(v27)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v29 = asuint(fadd(asfloat(v9), asfloat(v25)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v7 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v28)));
        s2 = 0x14000000u;
        if (ex) v9 = asuint(fmad(asfloat(v30), asfloat(v24), asfloat(v29)));
        s3 = 0x0u;
        if (ex) v25 = asuint(fadd(asfloat(v26), asfloat(v22)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v22), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v7), asfloat(v9)), 0.0f); v9 = asuint(t.x); }
        if (ex) v7 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        m0 = ex;
        if (ex) v22 = asuint(fmad(asfloat(v31), asfloat(v24), asfloat(v25)));
        vcc = ex && (0.0f > asfloat(v9));
        if (ex) v23 = 0x7fffffffu & v9;
        if (ex) v9 = vcc ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_03d5c = j_03d5c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v32 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v33 = asuint(fsub(asfloat(v26), asfloat(v23)));
        if (ex) v26 = asuint(fsub(asfloat(v26), asfloat(v22)));
        if (ex) v33 = asuint(mul_legacy(asfloat(v32), asfloat(v33)));
        if (ex) v32 = 0x3f800000u;
        ex = ex && (asfloat(v26) < asfloat(v33));
        vcc = ex && (asfloat(v23) < asfloat(v22));
        if (ex) v22 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v32 = asuint(fmad(asfloat(v22), asfloat(v9), 1.0f));
        ex = m2;
    }
    live = live || j_03d5c;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v22 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v22)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v9)));
        if (ex) v23 = asuint(fsub(asfloat(v22), asfloat(v23)));
        vcc = ex && (abs(asfloat(v23)) < asfloat(v26));
        if (ex) v32 = vcc ? v9 : 0x3f800000u;
        ex = m0;
        if (ex) v9 = asuint(fadd(asfloat(v28), asfloat(v27)));
        if (ex) v22 = asuint(fadd(asfloat(v29), asfloat(v30)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v30), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v23 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v9)));
        if (ex) v27 = asuint(fmad(asfloat(v28), asfloat(v24), asfloat(v22)));
        s3 = 0x0u;
        if (ex) v29 = asuint(mul_legacy(asfloat(v31), asfloat(v12)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v7), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v23), asfloat(v27)), 0.0f); v33 = asuint(t.x); }
        if (ex) v23 = asuint(fadd(asfloat(v25), asfloat(v31)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v32), asfloat(v18)));
        m0 = ex;
        if (ex) v27 = asuint(fmad(asfloat(v29), asfloat(v24), asfloat(v23)));
        vcc = ex && (0.0f > asfloat(v33));
        if (ex) v18 = 0x7fffffffu & v33;
        if (ex) v7 = vcc ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_03e34 = j_03e34 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v31 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v32 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v33 = asuint(fsub(asfloat(v31), asfloat(v18)));
        if (ex) v34 = asuint(fsub(asfloat(v31), asfloat(v27)));
        if (ex) v31 = 0x3f800000u;
        if (ex) v32 = asuint(mul_legacy(asfloat(v32), asfloat(v33)));
        ex = ex && (asfloat(v34) < asfloat(v32));
        vcc = ex && (asfloat(v18) < asfloat(v27));
        if (ex) v18 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v31 = asuint(fmad(asfloat(v18), asfloat(v7), 1.0f));
        ex = m2;
    }
    live = live || j_03e34;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v30), asfloat(v27)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v14), asfloat(v30)));
        if (ex) v7 = asuint(fsub(1.0f, asfloat(v7)));
        if (ex) v18 = asuint(fsub(asfloat(v27), asfloat(v18)));
        vcc = ex && (abs(asfloat(v18)) < asfloat(v31));
        if (ex) v31 = vcc ? v7 : 0x3f800000u;
        ex = m0;
        if (ex) v7 = asuint(fadd(asfloat(v9), asfloat(v26)));
        if (ex) v27 = asuint(fadd(asfloat(v22), asfloat(v28)));
        if (ex) v9 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v22 = asuint(fmad(asfloat(v9), asfloat(v24), asfloat(v7)));
        if (ex) v26 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v27)));
        s3 = 0x0u;
        if (ex) v28 = asuint(mul_legacy(asfloat(v25), asfloat(v31)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v30), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v22), asfloat(v26)), 0.0f); v26 = asuint(t.x); }
        if (ex) v22 = asuint(fadd(asfloat(v23), asfloat(v29)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v29), asfloat(v12)));
        m0 = ex;
        if (ex) v31 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v22)));
        vcc = ex && (0.0f > asfloat(v26));
        if (ex) v30 = 0x7fffffffu & v26;
        if (ex) v26 = vcc ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_03f0c = j_03f0c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v29 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v32 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v33 = asuint(fsub(asfloat(v29), asfloat(v30)));
        if (ex) v34 = asuint(fsub(asfloat(v29), asfloat(v31)));
        if (ex) v29 = 0x3f800000u;
        if (ex) v32 = asuint(mul_legacy(asfloat(v32), asfloat(v33)));
        ex = ex && (asfloat(v34) < asfloat(v32));
        vcc = ex && (asfloat(v30) < asfloat(v31));
        if (ex) v29 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v29 = asuint(fmad(asfloat(v29), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_03f0c;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v31 = asuint(fmad(asfloat(v14), asfloat(v25), asfloat(v31)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v14), asfloat(v25)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v26)));
        if (ex) v30 = asuint(fsub(asfloat(v31), asfloat(v30)));
        vcc = ex && (abs(asfloat(v30)) < asfloat(v29));
        if (ex) v29 = vcc ? v26 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v7), asfloat(v9)));
        if (ex) v27 = asuint(fadd(asfloat(v27), asfloat(v18)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v7 = asuint(fsub(asfloat(v20), asfloat(v26)));
        if (ex) v19 = asuint(fsub(asfloat(v19), asfloat(v27)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fmad(asfloat(v7), asfloat(v24), asfloat(v26)));
        if (ex) v19 = asuint(fmad(asfloat(v19), asfloat(v24), asfloat(v27)));
        if (ex) { float4 t = tex(e_0_540).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v20), asfloat(v19)), 0.0f); v7 = asuint(t.x); }
        vcc = ex && (0.0f > asfloat(v7));
        if (ex) v7 = asuint(mul_legacy(asfloat(v28), asfloat(v29)));
    }

    if (live && vcc) wave_flags[0u * 4u + (gi >> 6u)] = 1u;
    GroupMemoryBarrierWithGroupSync();
    bool wave_any0 = wave_flags[0u * 4u + (gi >> 6u)] != 0u;
    if (live) {
        scc = wave_any0; s16 = scc ? 1u : 0u;
        j_0468c = j_0468c || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v29 = asuint(fmul(asfloat(v12), asfloat(v9)));
        if (ex) v28 = asuint(fmul(asfloat(v12), asfloat(v18)));
        if (ex) v20 = asuint(fadd(asfloat(v22), asfloat(v23)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v23)));
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v18 = asuint(fmad(asfloat(v29), asfloat(v24), asfloat(v26)));
        if (ex) v19 = asuint(fmad(asfloat(v28), asfloat(v24), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v18), asfloat(v19)), 0.0f); v18 = asuint(t.x); }
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v18));
        if (ex) v23 = 0x7fffffffu & v18;
        if (ex) v19 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v19), asfloat(v17)));
        if (ex) v19 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v18 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_04030 = j_04030 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v25 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v25), asfloat(v23)));
        if (ex) v25 = asuint(fsub(asfloat(v25), asfloat(v19)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        if (ex) v30 = 0x3f800000u;
        ex = ex && (asfloat(v25) < asfloat(v31));
        vcc = ex && (asfloat(v23) < asfloat(v19));
        if (ex) v19 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v30 = asuint(fmad(asfloat(v18), asfloat(v19), 1.0f));
        ex = m2;
    }
    live = live || j_04030;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v19 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v19)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v18 = asuint(fsub(1.0f, asfloat(v18)));
        if (ex) v19 = asuint(fsub(asfloat(v19), asfloat(v23)));
        vcc = ex && (abs(asfloat(v19)) < asfloat(v25));
        if (ex) v30 = vcc ? v18 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v26), asfloat(v29)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v29)));
        if (ex) v19 = asuint(fadd(asfloat(v27), asfloat(v28)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v28)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v26 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v30), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v26), asfloat(v27)), 0.0f); v26 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        if (ex) v29 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        vcc = ex && (0.0f > asfloat(v26));
        if (ex) v28 = 0x7fffffffu & v26;
        if (ex) v27 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v27 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = vcc ? v13 : v27;
        ex = ex && (0xffffffffu == v16);
        j_04114 = j_04114 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_04114;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v29)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v29 = 0x7fffffffu & v27;
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v27 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_041f8 = j_041f8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v29) < asfloat(v28));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_041f8;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v28)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v29)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        if (ex) v29 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = 0x7fffffffu & v27;
        if (ex) v27 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_042dc = j_042dc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_042dc;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v29)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v29 = 0x7fffffffu & v27;
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v27 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_043c0 = j_043c0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v29) < asfloat(v28));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_043c0;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v28)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v29)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        if (ex) v29 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = 0x7fffffffu & v27;
        if (ex) v26 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_044a4 = j_044a4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v27 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v27), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v27), asfloat(v29)));
        if (ex) v27 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v27 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v27 = asuint(fmad(asfloat(v26), asfloat(v27), 1.0f));
        ex = m2;
    }
    live = live || j_044a4;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v29)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v26)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v27));
        if (ex) v27 = vcc ? v26 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v18 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v26)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v18), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v28));
        if (ex) v29 = 0x7fffffffu & v28;
        if (ex) v18 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v18), asfloat(v17)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v27), asfloat(v7)));
        if (ex) v7 = asuint(fmul(asfloat(v12), asfloat(v9)));
        if (ex) v27 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v28 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_0458c = j_0458c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v9 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v9), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v9), asfloat(v27)));
        if (ex) v9 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v9 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v9 = asuint(fmad(asfloat(v28), asfloat(v9), 1.0f));
        ex = m2;
    }
    live = live || j_0458c;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v7), asfloat(v14), asfloat(v27)));
        if (ex) v9 = asuint(mul_legacy(asfloat(v7), asfloat(v14)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v28)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        vcc = ex && (abs(asfloat(v27)) < asfloat(v9));
        if (ex) v9 = vcc ? v28 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v26), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v26 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v26)));
        if (ex) v19 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v9 = asuint(mul_legacy(asfloat(v9), asfloat(v18)));
        if (ex) { float4 t = heap_tex(heap0).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v26), asfloat(v19)), 0.0f); v23 = asuint(t.x); }
        if (ex) v19 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v20 = asuint(fmul(asfloat(v12), asfloat(v22)));
        m0 = ex;
        if (ex) v19 = asuint(fmad(asfloat(v20), asfloat(v24), asfloat(v19)));
        vcc = ex && (0.0f > asfloat(v23));
        if (ex) v25 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v22 = asuint(mul_legacy(asfloat(v25), asfloat(v17)));
        if (ex) v17 = 0x7fffffffu & v23;
        if (ex) v13 = vcc ? v13 : v22;
        ex = ex && (0xffffffffu == v16);
        j_04660 = j_04660 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = asuint(fadd(asfloat(s55), 1.0f));
        if (ex) v12 = vcc ? v15 : v21;
        if (ex) v7 = 0x3f800000u;
        m2 = ex;
        if (ex) v14 = asuint(fsub(asfloat(v18), asfloat(v17)));
        if (ex) v15 = asuint(fsub(asfloat(v18), asfloat(v19)));
        if (ex) v12 = asuint(mul_legacy(asfloat(v12), asfloat(v14)));
        ex = ex && (asfloat(v15) < asfloat(v12));
        vcc = ex && (asfloat(v17) < asfloat(v19));
        if (ex) v7 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v7 = asuint(fmad(asfloat(v13), asfloat(v7), 1.0f));
        ex = m2;
    }
    live = live || j_04660;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v21 = asuint(fmul(asfloat(v12), asfloat(v7)));
        if (ex) v13 = asuint(fsub(1.0f, asfloat(v13)));
        if (ex) v19 = asuint(fmad(asfloat(v21), asfloat(v14), asfloat(v19)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v21), asfloat(v14)));
        if (ex) v12 = asuint(fsub(asfloat(v19), asfloat(v17)));
        vcc = ex && (abs(asfloat(v12)) < asfloat(v7));
        if (ex) v7 = vcc ? v13 : 0x3f800000u;
        ex = m0;
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v9)));
    }
    live = live || j_0468c;
    if (live) {
        ex = m28;
        if (ex) v9 = asuint(fadd(-1.0f, asfloat(v7)));
        if (ex) v2 = asuint(saturate(mul_legacy(asfloat(v11), asfloat(v2))));
        if (ex) v9 = asuint(fmad(asfloat(v9), asfloat(v10), 1.0f));
        if (ex) v7 = asuint(fsub(asfloat(v7), asfloat(v9)));
        if (ex) v9 = asuint(saturate(fmad(asfloat(v7), asfloat(v2), asfloat(v9))));
        if (ex) v8 = asuint(mul_legacy(asfloat(v9), asfloat(v8)));
    }
    live = live || j_046b4;
    if (live) {
        ex = m24;
        if (ex) v2 = asuint(fsub(1.0f, asfloat(v8)));
        if (ex) v14 = asuint(fsub(1.0f, asfloat(v3)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v4)));
        if (ex) v10 = asuint(fsub(1.0f, asfloat(v5)));
        { uint2 w = cbv_at(e_1_120, 88u); s0 = view_dword(w, 0u); }
        if (ex) v8 = asuint(fmad(asfloat(s0), asfloat(v2), asfloat(v8)));
        if (ex) v3 = asuint(fmad(asfloat(s0), asfloat(v14), asfloat(v3)));
        if (ex) v4 = asuint(fmad(asfloat(s0), asfloat(v9), asfloat(v4)));
        if (ex) v5 = asuint(fmad(asfloat(s0), asfloat(v10), asfloat(v5)));
    }
    live = live || j_046f0;
    if (live) {
        ex = m74;
    }
    live = live || j_046f4;
    if (live) {
        ex = m68 && !ex; scc = ex;
        j_07d78 = j_07d78 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = v17 >> (0x6u & 31u);
        vcc = ex && (0.0f == asfloat(v36));
        if (ex) v8 = 0x3f800000u;
        if (ex) v4 = 0x1u & v4;
        if (ex) { float4 t = tex(e_0_4a0).Load(int3(uint2(v22, v21), 0)); v3 = asuint(t.x); }
        { uint2 w = raw_const(e_1_80, sh_1_80, 8u); s8 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_120, 280u); s20 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_120, 48u); s48 = view_dword(w, 0u); s49 = view_dword(w, 1u); s50 = view_dword(w, 2u); s51 = view_dword(w, 3u); }
        m0 = ex && (0x1u == v4);
        vcc = vcc && m0; scc = vcc;
        s2 = s20 >> (0x1u & 31u); scc = s2 != 0u;
        s2 = 0x1u & s2; scc = s2 != 0u;
        scc = s2 == 0x1u;
        m60 = scc ? ex : false;
        if (ex) v3 = asuint(fsub(asfloat(v34), asfloat(v3)));
        if (ex) v3 = asuint(rcp_(asfloat(v3)));
        if (ex) v3 = asuint(mul_legacy(asfloat(s8), asfloat(v3)));
        if (ex) v34 = vcc ? v3 : v2;
        vcc = ex && !m72; scc = vcc;
        if (ex) v39 = asuint(fmad(asfloat(v34), asfloat(v28), asfloat(s48)));
        if (ex) v40 = asuint(fmad(asfloat(v34), asfloat(v25), asfloat(s49)));
        if (ex) v41 = asuint(fmad(asfloat(v34), asfloat(v26), asfloat(s50)));
        j_048d8 = j_048d8 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v3 = 0x0u;
        if (ex) v37 = 0x3f800000u;
        { uint2 w = raw_const(e_0_120, sh_0_120, 580u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_e0, 528u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); s10 = view_dword(w, 2u); s11 = view_dword(w, 3u); s12 = view_dword(w, 4u); s13 = view_dword(w, 5u); s14 = view_dword(w, 6u); s15 = view_dword(w, 7u); }
        { uint2 w = cbv_at(e_1_e0, 560u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); s2 = view_dword(w, 2u); s3 = view_dword(w, 3u); }
        if (ex) v4 = asuint(mul_legacy(asfloat(s8), asfloat(v39)));
        if (ex) v5 = asuint(mul_legacy(asfloat(s12), asfloat(v39)));
        if (ex) v6 = asuint(mul_legacy(asfloat(s0), asfloat(v39)));
        if (ex) v4 = asuint(fmad(asfloat(s9), asfloat(v40), asfloat(v4)));
        if (ex) v5 = asuint(fmad(asfloat(s13), asfloat(v40), asfloat(v5)));
        if (ex) v6 = asuint(fmad(asfloat(s1), asfloat(v40), asfloat(v6)));
        if (ex) v4 = asuint(fmad(asfloat(s10), asfloat(v41), asfloat(v4)));
        if (ex) v5 = asuint(fmad(asfloat(s14), asfloat(v41), asfloat(v5)));
        if (ex) v6 = asuint(fmad(asfloat(s2), asfloat(v41), asfloat(v6)));
        if (ex) v8 = asuint(fadd(asfloat(s11), asfloat(v4)));
        if (ex) v36 = asuint(fadd(asfloat(s15), asfloat(v5)));
        if (ex) v6 = asuint(fadd(asfloat(s3), asfloat(v6)));
        if (ex) v4 = asuint(fmad(asfloat(v8), 2.0f, -1.0f));
        if (ex) v5 = asuint(fmad(asfloat(v36), 2.0f, -1.0f));
        m0 = ex && (abs(asfloat(v4)) <= 1.0f);
        m2 = ex && (abs(asfloat(v5)) <= 1.0f);
        if (ex) v42 = 0x7fffffffu & v4;
        if (ex) v43 = 0x7fffffffu & v5;
        if (ex) v4 = v3;
        if (ex) v5 = v3;
        m0 = m0 && m2; scc = m0;
        { bool t = m0; m18 = ex; ex = ex && t; scc = ex; }
        j_048a4 = j_048a4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v3 = 0x3f800000u;
        s0 = 0x92u;
        s1 = 0xc00000u;
        s2 = 0x14500000u;
        s3 = 0x0u;
        if (ex) { float4 t = tex(e_0_4e0).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v8), asfloat(v36)), asfloat(v3)); v3 = asuint(t.x); v4 = asuint(t.y); v5 = asuint(t.z); }
        if (ex) v8 = asuint(vmax(asfloat(v42), asfloat(v43)));
        if (ex) v8 = asuint(fadd(-0.9f, asfloat(v8)));
        if (ex) v37 = asuint(saturate(mul_legacy(10.0f, asfloat(v8))));
    }
    live = live || j_048a4;
    if (live) {
        ex = m18;
        if (ex) v3 = asuint(fmad(asfloat(v4), asfloat(v6), fneg(asfloat(v3))));
        if (ex) v3 = asuint(max_zero(asfloat(v3)));
        if (ex) v3 = asuint(vmin(asfloat(v5), asfloat(v3)));
        if (ex) v3 = asuint(mul_legacy(-1.442695f, asfloat(v3)));
        if (ex) v3 = asuint(exp2_(asfloat(v3)));
        if (ex) v8 = asuint(saturate(fadd(asfloat(v3), asfloat(s17))));
        if (ex) v3 = asuint(fsub(asfloat(s16), asfloat(v8)));
        if (ex) v8 = asuint(fmad(asfloat(v3), asfloat(v37), asfloat(v8)));
    }
    live = live || j_048d8;
    if (live) {
        s74 = s20 & 0x2u; scc = s74 != 0u;
        if (ex) v36 = uint(int(asfloat(v24)));
        if (ex) v37 = uint(int(asfloat(v29)));
        if (ex) v4 = 0x0u;
        if (ex) v6 = asuint(mul_legacy(asfloat(v34), asfloat(v31)));
        if (ex) v3 = 0x3fu & v36;
        if (ex) v5 = 0x3fu & v37;
        m0 = ex && (0.0f < asfloat(v38));
        vcc = ex && (0x0u == v23);
        if (ex) v38 = asuint(mul_legacy(asfloat(v34), asfloat(v32)));
        if (ex) v32 = asuint(mul_legacy(asfloat(v34), asfloat(v33)));
        { uint2 w = raw_const(e_0_140, sh_0_140, 1520u); s50 = view_dword(w, 0u); }
        if (ex) { float4 t = tex_array(e_0_5e0).Load(int4(uint3(v3, v5, v4), 0)); v3 = asuint(t.x); }
        s2 = s50 & 0x3fu; scc = s2 != 0u;
        if (ex) v5 = asuint(float(s2 & 0xffu));
        { uint2 w = cbv_at(e_1_e0, 136u); s48 = view_dword(w, 0u); s49 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_e0, 452u); s2 = view_dword(w, 0u); }
        scc = s2 != 0x0u;
        m72 = scc ? ex : false;
        scc = s48 != 0x0u;
        m62 = scc ? ex : false;
        m2 = vcc && m0; scc = m2;
        if (ex) v3 = asuint(fmad(0.618034f, asfloat(v5), asfloat(v3)));
        if (ex) v24 = asuint(fract_(asfloat(v3)));
        if (ex) v3 = asuint(trunc_(asfloat(v24)));
        if (ex) v3 = asuint(fsub(asfloat(v24), asfloat(v3)));
        if (ex) v29 = asuint(sin_turns(asfloat(v3)));
        if (ex) v31 = asuint(cos_turns(asfloat(v3)));
        if (ex) v3 = v4;
        { bool t = m2; m2 = ex; ex = ex && t; scc = ex; }
        j_049e8 = j_049e8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) { uint2 w = raw_at(e_0_260, sh_0_260, v30 * STRIDE_0_260 + 12u); v3 = view_dword(w, 0u); }
        if (ex) v3 = v3 >> (0x10u & 31u);
        if (ex) { uint2 w = raw_at(e_0_60, sh_0_60, v3 * STRIDE_0_60 + 24u); v3 = view_dword(w, 0u); }
        if (ex) v4 = 0x300000u & v3;
        if (ex) v3 = bfe_u32(v3, 0x14u, 0x1u);
        vcc = ex && (0x200000u == v4);
        if (ex) v4 = vcc ? 0x1u : 0x0u;
    }
    live = live || j_049e8;
    if (live) {
        ex = m2;
        m2 = ex && (0x0u != v3);
        if (ex) v30 = 0x0u;
        if (ex) v3 = 0x3f800000u;
        { uint2 w = cbv_at(e_1_e0, 60u); s8 = view_dword(w, 0u); }
        scc = s8 != 0x0u;
        j_05cd0 = j_05cd0 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v5 = asuint(mul_legacy(asfloat(v12), asfloat(v25)));
        vcc = ex && (0x6u != v27);
        if (ex) v5 = asuint(fmad(asfloat(v11), fneg(asfloat(v28)), fneg(asfloat(v5))));
        if (ex) v5 = asuint(fmad(fneg(asfloat(v10)), asfloat(v26), asfloat(v5)));
        if (ex) v3 = asuint(mul_legacy(asfloat(v5), asfloat(v35)));
        if (ex) v5 = asuint(mul_legacy(asfloat(s88), -0.5f));
        { s12 = c_1_e0_80_0; s13 = c_1_e0_80_1; s14 = c_1_e0_80_2; s15 = c_1_e0_80_3; s16 = c_1_e0_80_4; s17 = c_1_e0_80_5; s18 = c_1_e0_80_6; s19 = c_1_e0_80_7; }
        { uint2 w = cbv_at(e_1_e0, 336u); s52 = view_dword(w, 0u); s53 = view_dword(w, 1u); s54 = view_dword(w, 2u); s55 = view_dword(w, 3u); }
        m14 = ex && (0x0u != v4);
        if (ex) v4 = asuint(mul_legacy(asfloat(s88), 0.5f));
        if (ex) v3 = asuint(med3_f32(asfloat(v3), asfloat(v5), asfloat(v4)));
        if (ex) v4 = asuint(fmul(vmin(abs(asfloat(v35)), asfloat(v4)), 0.5f));
        if (ex) v26 = vcc ? v4 : 0x0u;
        vcc = ex && m72; scc = vcc;
        if (ex) v26 = asuint(fmad(1.5f, abs(asfloat(v3)), asfloat(v26)));
        if (ex) v3 = asuint(fmad(fneg(asfloat(s71)), asfloat(v24), 0.5f));
        if (ex) v30 = s16;
        if (ex) v55 = asuint(mul_legacy(0.25f, asfloat(s55)));
        if (ex) v4 = asuint(fmad(asfloat(s16), fneg(asfloat(s54)), asfloat(v3)));
        if (ex) v5 = asuint(fmad(asfloat(s17), fneg(asfloat(s54)), asfloat(v3)));
        if (ex) v33 = asuint(fmad(asfloat(s18), fneg(asfloat(s54)), asfloat(v3)));
        { uint2 w = cbv_at(e_1_e0, 144u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); s24 = view_dword(w, 8u); s25 = view_dword(w, 9u); s26 = view_dword(w, 10u); s27 = view_dword(w, 11u); s28 = view_dword(w, 12u); s29 = view_dword(w, 13u); s30 = view_dword(w, 14u); s31 = view_dword(w, 15u); }
        { uint2 w = cbv_at(e_1_e0, 208u); s32 = view_dword(w, 0u); s33 = view_dword(w, 1u); s34 = view_dword(w, 2u); s35 = view_dword(w, 3u); s36 = view_dword(w, 4u); s37 = view_dword(w, 5u); s38 = view_dword(w, 6u); s39 = view_dword(w, 7u); s40 = view_dword(w, 8u); s41 = view_dword(w, 9u); s42 = view_dword(w, 10u); s43 = view_dword(w, 11u); s44 = view_dword(w, 12u); s45 = view_dword(w, 13u); s46 = view_dword(w, 14u); s47 = view_dword(w, 15u); }
        if (ex) v25 = asuint(fmad(asfloat(s16), asfloat(v6), asfloat(s32)));
        if (ex) v27 = asuint(fmad(asfloat(s17), asfloat(v38), asfloat(s33)));
        if (ex) v28 = asuint(fmad(asfloat(s18), asfloat(v32), asfloat(s34)));
        if (ex) v3 = asuint(pmax(abs(asfloat(v25)), abs(asfloat(v27))));
        j_04b1c = j_04b1c || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v35 = asuint(fadd(-0.5f, asfloat(v28)));
        if (ex) v35 = asuint(fadd(-0.4f, abs(asfloat(v35))));
        if (ex) v35 = asuint(max_zero(asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(5.00000048f, asfloat(v35)));
        if (ex) v3 = asuint(vmax(asfloat(v35), asfloat(v3)));
    }
    live = live || j_04b1c;
    if (live) {
        if (ex) v46 = 0x8u;
        m12 = ex;
        ex = ex && (asfloat(v3) < asfloat(v4));
        j_04ba0 = j_04ba0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v4 = 0xffffffffu;
        { uint2 w = raw_const(e_0_140, sh_0_140, 1324u); s8 = view_dword(w, 0u); }
        scc = s8 != 0x3f800000u;
        j_04b94 = j_04b94 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v4 = uint(asfloat(s64));
        if (ex) v4 = v4 * v37;
        if (ex) v4 = v4 + v36;
        if (ex) v35 = v4 >> (0x5u & 31u);
        if (ex) v4 = 0x1u << (v4 & 31u);
        if (ex) { uint2 w = raw_at(e_0_220, sh_0_220, v35 * STRIDE_0_220 + 0u); v35 = view_dword(w, 0u); }
        if (ex) v4 = v4 & v35;
        vcc = ex && (0x0u != v4);
        if (ex) v4 = vcc ? 0xffffffffu : 0x0u;
    }
    live = live || j_04b94;
    if (live) {
        vcc = ex && (0xffffffffu == v4);
        if (ex) v46 = vcc ? 0x9u : 0x8u;
    }
    live = live || j_04ba0;
    if (live) {
        ex = m12;
        if (ex) v35 = asuint(fmad(asfloat(s20), asfloat(v6), asfloat(s36)));
        if (ex) v42 = asuint(fmad(asfloat(s21), asfloat(v38), asfloat(s37)));
        if (ex) v43 = asuint(fmad(asfloat(s22), asfloat(v32), asfloat(s38)));
        vcc = ex && m72; scc = vcc;
        if (ex) v4 = asuint(pmax(abs(asfloat(v35)), abs(asfloat(v42))));
        j_04bec = j_04bec || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v44 = asuint(fadd(-0.5f, asfloat(v43)));
        if (ex) v44 = asuint(fadd(-0.4f, abs(asfloat(v44))));
        if (ex) v44 = asuint(max_zero(asfloat(v44)));
        if (ex) v44 = asuint(mul_legacy(5.00000048f, asfloat(v44)));
        if (ex) v4 = asuint(vmax(asfloat(v44), asfloat(v4)));
    }
    live = live || j_04bec;
    if (live) {
        if (ex) v44 = asuint(fmad(asfloat(s25), asfloat(v38), asfloat(s41)));
        if (ex) v45 = asuint(fmad(asfloat(s24), asfloat(v6), asfloat(s40)));
        vcc = ex && (asfloat(v4) < asfloat(v5));
        if (ex) v47 = 0x2u | v46;
        if (ex) v5 = asuint(pmax(abs(asfloat(v45)), abs(asfloat(v44))));
        if (ex) v50 = vcc ? v47 : v46;
        if (ex) v46 = asuint(fmad(asfloat(s26), asfloat(v32), asfloat(s42)));
        vcc = ex && m72; scc = vcc;
        j_04c40 = j_04c40 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v47 = asuint(fadd(-0.5f, asfloat(v46)));
        if (ex) v47 = asuint(fadd(-0.4f, abs(asfloat(v47))));
        if (ex) v47 = asuint(max_zero(asfloat(v47)));
        if (ex) v47 = asuint(mul_legacy(5.00000048f, asfloat(v47)));
        if (ex) v5 = asuint(vmax(asfloat(v47), asfloat(v5)));
    }
    live = live || j_04c40;
    if (live) {
        if (ex) v47 = s46;
        if (ex) v48 = asuint(fmad(asfloat(s29), asfloat(v38), asfloat(s45)));
        if (ex) v49 = asuint(fmad(asfloat(s28), asfloat(v6), asfloat(s44)));
        if (ex) v38 = 0x4u | v50;
        vcc = ex && (asfloat(v5) < asfloat(v33));
        if (ex) v47 = asuint(fmad(asfloat(s30), asfloat(v32), asfloat(v47)));
        if (ex) v6 = asuint(pmax(abs(asfloat(v49)), abs(asfloat(v48))));
        if (ex) v33 = vcc ? v38 : v50;
        vcc = ex && m72; scc = vcc;
        j_04c94 = j_04c94 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v32 = asuint(fadd(-0.5f, asfloat(v47)));
        if (ex) v32 = asuint(fadd(-0.4f, abs(asfloat(v32))));
        if (ex) v32 = asuint(max_zero(asfloat(v32)));
        if (ex) v32 = asuint(mul_legacy(5.00000048f, asfloat(v32)));
        if (ex) v6 = asuint(vmax(asfloat(v32), asfloat(v6)));
    }
    live = live || j_04c94;
    if (live) {
        if (ex) v32 = firstbitlow(v33);
        if (ex) v33 = asuint(fadd(-35.0f, asfloat(v34)));
        if (ex) v52 = asuint(rcp_(asfloat(s52)));
        if (ex) v38 = 0x9u + v32;
        if (ex) v51 = asuint(saturate(mul_legacy(-0.05f, asfloat(v33))));
        m10 = ex && (0x1u == v32);
        m12 = ex && (0x2u == v32);
        if (ex) v50 = asuint(float(int(v32)));
        vcc = ex && (0x3u == v32);
        if (ex) v28 = m10 ? v43 : v28;
        if (ex) v25 = m10 ? v35 : v25;
        if (ex) v27 = m10 ? v42 : v27;
        if (ex) v35 = asuint(fadd(0.5f, asfloat(v50)));
        if (ex) v42 = m12 ? v46 : v28;
        { s32 = c_1_0_272_0; s33 = c_1_0_272_1; s34 = c_1_0_272_2; s35 = c_1_0_272_3; }
        if (ex) { uint2 w = cbv_at_index(e_1_e0, v38 * STRIDE_1_e0 + 8u); v33 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_e0, 272u); s20 = view_dword(w, 0u); s21 = view_dword(w, 1u); s22 = view_dword(w, 2u); s23 = view_dword(w, 3u); s24 = view_dword(w, 4u); s25 = view_dword(w, 5u); s26 = view_dword(w, 6u); s27 = view_dword(w, 7u); }
        if (ex) v25 = m12 ? v45 : v25;
        { uint2 w = cbv_at(e_1_120, 292u); s35 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_1_e0, 304u); s28 = view_dword(w, 0u); s29 = view_dword(w, 1u); s30 = view_dword(w, 2u); s31 = view_dword(w, 3u); }
        if (ex) v27 = m12 ? v44 : v27;
        m16 = ex && (0x0u == v32);
        if (ex) v32 = asuint(fadd(asfloat(v50), asfloat(v50)));
        if (ex) v25 = vcc ? v49 : v25;
        if (ex) v38 = v24;
        if (ex) v43 = vcc ? v48 : v27;
        if (ex) v27 = vcc ? v47 : v42;
        if (ex) v32 = asuint(fmad(asfloat(v32), asfloat(v51), 1.0f));
        if (ex) v25 = asuint(fadd(0.5f, asfloat(v25)));
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v43)));
        if (ex) v46 = asuint(rcp_(asfloat(v32)));
        if (ex) v28 = asuint(mul_legacy(asfloat(s33), asfloat(v12)));
        if (ex) v44 = s25;
        if (ex) v45 = s21;
        scc = s35 != 0x0u;
        if (ex) v28 = asuint(fmad(asfloat(s32), asfloat(v11), asfloat(v28)));
        if (ex) v42 = s29;
        if (ex) v44 = m10 ? v44 : s24;
        if (ex) v45 = m10 ? v45 : s20;
        if (ex) v43 = asuint(mul_legacy(asfloat(v46), asfloat(v26)));
        if (ex) v28 = asuint(fmad(asfloat(s34), asfloat(v10), asfloat(v28)));
        if (ex) v32 = m10 ? v42 : s28;
        if (ex) v42 = m12 ? s26 : v44;
        if (ex) v44 = m12 ? s22 : v45;
        if (ex) v26 = asuint(mul_legacy(0.25f, asfloat(v35)));
        if (ex) v45 = asuint(saturate(fadd(asfloat(v28), 1.0f)));
        if (ex) v47 = m12 ? s30 : v32;
        if (ex) v42 = vcc ? s27 : v42;
        if (ex) v32 = vcc ? s23 : v44;
        m8 = ex && (0.0f < asfloat(v28));
        if (ex) v44 = asuint(mul_legacy(asfloat(v45), asfloat(v52)));
        if (ex) v45 = vcc ? s31 : v47;
        m40 = scc ? ex : false;
        m14 = m14 && m8; scc = m14;
        if (ex) v42 = asuint(fmad(asfloat(v44), asfloat(v42), asfloat(v32)));
        m14 = m16 && m14; scc = m14;
        if (ex) v35 = asuint(vmin(asfloat(v42), asfloat(v45)));
        if (ex) v42 = v32;
        if (ex) v27 = asuint(fmad(fneg(asfloat(v43)), asfloat(v33), asfloat(v27)));
        { bool t = m14; m14 = ex; ex = ex && t; scc = ex; }
        if (ex) v28 = asuint(fsub(1.0f, abs(asfloat(v28))));
        if (ex) v28 = asuint(fmad(7.0f, asfloat(v28), 2.0f));
        if (ex) v38 = asuint(fadd(asfloat(v28), asfloat(v24)));
        if (ex) v42 = asuint(mul_legacy(asfloat(v28), asfloat(v32)));
        ex = m14;
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v42)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v8)));
        if (ex) v27 = asuint(fmad(fneg(asfloat(v35)), asfloat(v38), asfloat(v27)));
        if (ex) v28 = asuint(saturate(mul_legacy(1.33333337f, asfloat(v28))));
        { uint2 w = cbv_at(e_1_100, 192u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_0_860, 1852u); s42 = view_dword(w, 0u); }
        { uint2 w = cbv_at(e_0_860, 1856u); s28 = view_dword(w, 0u); s29 = view_dword(w, 1u); s30 = view_dword(w, 2u); s31 = view_dword(w, 3u); }
        if (ex) v35 = asuint(fsub(asfloat(v41), asfloat(s18)));
        s18 = s42 & 0x3u; scc = s18 != 0u;
        scc = s18 != 0x0u;
        m14 = ex && (asfloat(s31) > asfloat(v35));
        m18 = scc ? ex : false;
        m14 = m14 && m18; scc = m14;
        { bool t = m14; m14 = ex; ex = ex && t; scc = ex; }
        j_05190 = j_05190 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v41 = s30;
        if (ex) v43 = s29;
        if (ex) v45 = s28;
        s18 = s42 & 0x8u; scc = s18 != 0u;
        scc = s18 != 0x0u;
        { uint2 w = cbv_at(e_0_860, 1840u); s32 = view_dword(w, 0u); s33 = view_dword(w, 1u); s34 = view_dword(w, 2u); s35 = view_dword(w, 3u); }
        if (ex) v38 = s34;
        if (ex) v42 = s33;
        if (ex) v44 = s32;
        j_050b4 = j_050b4 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v42 = asuint(fsub(asfloat(v39), asfloat(s16)));
        if (ex) v43 = asuint(fsub(asfloat(v40), asfloat(s17)));
        s44 = 0x92u;
        s45 = 0xc00000u;
        s46 = 0x14500000u;
        s47 = 0x0u;
        { uint2 w = cbv_at(e_0_8a0, 0u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); }
        if (ex) v40 = asuint(mul_legacy(asfloat(s22), 0.5f));
        if (ex) v41 = asuint(mul_legacy(asfloat(s23), 0.5f));
        if (ex) v44 = asuint(fmad(-0.5f, asfloat(s22), asfloat(v42)));
        if (ex) v45 = asuint(fmad(-0.5f, asfloat(s23), asfloat(v43)));
        if (ex) v38 = asuint(rcp_(asfloat(s22)));
        if (ex) v44 = asuint(fsub(asfloat(v44), asfloat(s20)));
        if (ex) v45 = asuint(fsub(asfloat(v45), asfloat(s21)));
        if (ex) v40 = asuint(rcp_(asfloat(v40)));
        if (ex) v41 = asuint(rcp_(asfloat(v41)));
        if (ex) v40 = asuint(saturate(mul_legacy(abs(asfloat(v44)), asfloat(v40))));
        if (ex) v39 = asuint(rcp_(asfloat(s23)));
        if (ex) v41 = asuint(saturate(mul_legacy(abs(asfloat(v45)), asfloat(v41))));
        if (ex) v45 = asuint(rcp_(asfloat(s18)));
        if (ex) v46 = asuint(vmax(asfloat(v40), asfloat(v41)));
        if (ex) v40 = asuint(fsub(asfloat(v42), asfloat(s20)));
        if (ex) v41 = asuint(fsub(asfloat(v43), asfloat(s21)));
        if (ex) v44 = asuint(rcp_(asfloat(s19)));
        if (ex) v42 = asuint(fsub(asfloat(v42), asfloat(s16)));
        if (ex) v47 = asuint(mul_legacy(asfloat(v40), asfloat(v38)));
        if (ex) v48 = asuint(fmad(fneg(asfloat(v41)), asfloat(v39), 1.0f));
        if (ex) v43 = asuint(fsub(asfloat(v43), asfloat(s17)));
        if (ex) v49 = asuint(mul_legacy(asfloat(v42), asfloat(v45)));
        if (ex) v46 = asuint(fadd(-0.8f, asfloat(v46)));
        if (ex) v50 = asuint(fmad(fneg(asfloat(v43)), asfloat(v44), 1.0f));
        if (ex) v46 = asuint(saturate(mul_legacy(5.00000048f, asfloat(v46))));
        if (ex) v51 = asuint(fadd(fmul(-2.0f, asfloat(v46)), 3.0f));
        if (ex) v46 = asuint(mul_legacy(asfloat(v46), asfloat(v46)));
        if (ex) { float4 t = tex(e_0_4c0).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v47), asfloat(v48)), 0.0f); v38 = asuint(t.x); v39 = asuint(t.y); v40 = asuint(t.z); v41 = asuint(t.w); }
        if (ex) v46 = asuint(mul_legacy(asfloat(v46), asfloat(v51)));
        if (ex) { float4 t = tex(e_0_380).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v49), asfloat(v50)), 0.0f); v42 = asuint(t.x); v43 = asuint(t.y); v44 = asuint(t.z); v45 = asuint(t.w); }
        if (ex) v42 = asuint(fsub(asfloat(v42), asfloat(v38)));
        if (ex) v43 = asuint(fsub(asfloat(v43), asfloat(v39)));
        if (ex) v44 = asuint(fsub(asfloat(v44), asfloat(v40)));
        if (ex) v45 = asuint(fsub(asfloat(v45), asfloat(v41)));
        if (ex) v51 = asuint(fmad(asfloat(v46), asfloat(v42), asfloat(v38)));
        if (ex) v52 = asuint(fmad(asfloat(v46), asfloat(v43), asfloat(v39)));
        if (ex) v53 = asuint(fmad(asfloat(v46), asfloat(v44), asfloat(v40)));
        if (ex) v54 = asuint(fmad(asfloat(v46), asfloat(v45), asfloat(v41)));
        if (ex) { float4 t = tex(e_0_720).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v47), asfloat(v48)), 0.0f); v38 = asuint(t.x); v39 = asuint(t.y); v40 = asuint(t.z); v41 = asuint(t.w); }
        if (ex) { float4 t = tex(e_0_340).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v49), asfloat(v50)), 0.0f); v42 = asuint(t.x); v43 = asuint(t.y); v44 = asuint(t.z); v45 = asuint(t.w); }
        if (ex) v43 = asuint(fsub(asfloat(v43), asfloat(v39)));
        if (ex) v44 = asuint(fsub(asfloat(v44), asfloat(v40)));
        if (ex) v45 = asuint(fsub(asfloat(v45), asfloat(v41)));
        if (ex) v42 = asuint(fsub(asfloat(v42), asfloat(v38)));
        if (ex) v39 = asuint(fmad(asfloat(v46), asfloat(v43), asfloat(v39)));
        if (ex) v40 = asuint(fmad(asfloat(v46), asfloat(v44), asfloat(v40)));
        if (ex) v41 = asuint(fmad(asfloat(v46), asfloat(v45), asfloat(v41)));
        if (ex) v47 = asuint(fmad(asfloat(v46), asfloat(v42), asfloat(v38)));
        if (ex) v44 = asuint(mul_legacy(asfloat(v51), asfloat(v54)));
        if (ex) v42 = asuint(mul_legacy(asfloat(v52), asfloat(v54)));
        if (ex) v38 = asuint(mul_legacy(asfloat(v53), asfloat(v54)));
        if (ex) v43 = asuint(mul_legacy(asfloat(v39), asfloat(v41)));
        if (ex) v45 = asuint(mul_legacy(asfloat(v47), asfloat(v41)));
        if (ex) v41 = asuint(mul_legacy(asfloat(v40), asfloat(v41)));
    }
    live = live || j_050b4;
    if (live) {
        s16 = s42 & 0x28u; scc = s16 != 0u;
        scc = s16 == 0x28u;
        j_050d8 = j_050d8 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v44 = asuint(mul_legacy(asfloat(s32), asfloat(v44)));
        if (ex) v42 = asuint(mul_legacy(asfloat(s33), asfloat(v42)));
        if (ex) v38 = asuint(mul_legacy(asfloat(s34), asfloat(v38)));
        if (ex) v45 = asuint(mul_legacy(asfloat(s28), asfloat(v45)));
        if (ex) v43 = asuint(mul_legacy(asfloat(s29), asfloat(v43)));
        if (ex) v41 = asuint(mul_legacy(asfloat(s30), asfloat(v41)));
    }
    live = live || j_050d8;
    if (live) {
        s16 = s42 & 0x10u; scc = s16 != 0u;
        scc = s16 != 0x0u;
        j_0512c = j_0512c || (!scc); live = !(!scc);
    }
    if (live) {
        { uint2 w = cbv_at(e_0_860, 1792u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); s20 = view_dword(w, 4u); s21 = view_dword(w, 5u); s22 = view_dword(w, 6u); s23 = view_dword(w, 7u); }
        if (ex) v39 = asuint(fsub(asfloat(s16), asfloat(v44)));
        if (ex) v40 = asuint(fsub(asfloat(s17), asfloat(v42)));
        if (ex) v46 = asuint(fsub(asfloat(s18), asfloat(v38)));
        if (ex) v47 = asuint(fsub(asfloat(s20), asfloat(v45)));
        if (ex) v48 = asuint(fsub(asfloat(s21), asfloat(v43)));
        if (ex) v49 = asuint(fsub(asfloat(s22), asfloat(v41)));
        if (ex) v44 = asuint(fmad(asfloat(s19), asfloat(v39), asfloat(v44)));
        if (ex) v42 = asuint(fmad(asfloat(s19), asfloat(v40), asfloat(v42)));
        if (ex) v38 = asuint(fmad(asfloat(s19), asfloat(v46), asfloat(v38)));
        if (ex) v45 = asuint(fmad(asfloat(s19), asfloat(v47), asfloat(v45)));
        if (ex) v43 = asuint(fmad(asfloat(s19), asfloat(v48), asfloat(v43)));
        if (ex) v41 = asuint(fmad(asfloat(s19), asfloat(v49), asfloat(v41)));
    }
    live = live || j_0512c;
    if (live) {
        if (ex) v39 = asuint(pmax(0.0001f, fneg(asfloat(s70))));
        if (ex) v40 = asuint(vmax(asfloat(v45), asfloat(v44)));
        if (ex) v42 = asuint(vmax(asfloat(v43), asfloat(v42)));
        if (ex) v38 = asuint(vmax(asfloat(v41), asfloat(v38)));
        if (ex) v35 = asuint(fsub(asfloat(s31), asfloat(v35)));
        if (ex) v39 = asuint(rcp_(asfloat(v39)));
        if (ex) v40 = asuint(fadd(asfloat(v42), asfloat(v40)));
        if (ex) v38 = asuint(fadd(asfloat(v40), asfloat(v38)));
        if (ex) v35 = asuint(mul_legacy(asfloat(v35), asfloat(v39)));
        if (ex) v38 = asuint(mul_legacy(-1.442695f, asfloat(v38)));
        { uint2 w = cbv_at(e_1_e0, 76u); s16 = view_dword(w, 0u); }
        if (ex) v35 = asuint(max_zero(asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(asfloat(v38), asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(asfloat(s16), asfloat(v35)));
        if (ex) v35 = asuint(exp2_(asfloat(v35)));
        if (ex) v35 = asuint(fsub(1.0f, asfloat(v35)));
        if (ex) v28 = asuint(vmax(asfloat(v28), asfloat(v35)));
    }
    live = live || j_05190;
    if (live) {
        ex = m14;
        { s16 = c_1_e0_80_0; s17 = c_1_e0_80_1; s18 = c_1_e0_80_2; s19 = c_1_e0_80_3; s20 = c_1_e0_80_4; s21 = c_1_e0_80_5; s22 = c_1_e0_80_6; s23 = c_1_e0_80_7; }
        if (ex) v28 = asuint(saturate(pmax(asfloat(v28), asfloat(v28))));
        if (ex) v39 = 0x8u & v13;
        { uint2 w = cbv_at(e_1_e0, 112u); s24 = view_dword(w, 0u); s25 = view_dword(w, 1u); s26 = view_dword(w, 2u); s27 = view_dword(w, 3u); }
        if (ex) v30 = m10 ? s21 : v30;
        if (ex) v28 = asuint(fmad(asfloat(s17), asfloat(v28), asfloat(s16)));
        if (ex) v30 = m12 ? s22 : v30;
        if (ex) v38 = vcc ? s23 : v30;
        if (ex) v30 = s24;
        if (ex) v30 = m10 ? s25 : v30;
        m10 = ex;
        if (ex) v30 = m12 ? s26 : v30;
        if (ex) v30 = vcc ? s27 : v30;
        if (ex) v35 = asuint(mul_legacy(asfloat(v28), asfloat(v30)));
        if (ex) v28 = 0x3f800000u;
        ex = ex && (0x0u == v39);
        j_0522c = j_0522c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) { float4 t = tex(e_0_760).Load(int3(uint2(v36, v37), 0)); v28 = asuint(t.x); }
    }
    live = live || j_0522c;
    if (live) {
        ex = m10;
        if (ex) v30 = 0x0u;
        m10 = ex;
        ex = ex && (0.0f < asfloat(v28));
        j_05268 = j_05268 || (!ex); live = !(!ex);
    }
    if (live) {
        { s12 = c_1_e0_80_0; s13 = c_1_e0_80_1; s14 = c_1_e0_80_2; s15 = c_1_e0_80_3; s16 = c_1_e0_80_4; s17 = c_1_e0_80_5; s18 = c_1_e0_80_6; s19 = c_1_e0_80_7; }
        if (ex) v30 = asuint(fadd(asfloat(s14), -1.0f));
        if (ex) v30 = asuint(fmad(asfloat(v30), asfloat(v28), 1.0f));
        if (ex) v38 = asuint(mul_legacy(asfloat(v30), asfloat(v38)));
        if (ex) v30 = v28;
    }
    live = live || j_05268;
    if (live) {
        ex = m10;
        s20 = 0x92u;
        s21 = 0xc00000u;
        s22 = 0x14000000u;
        s23 = 0x0u;
        m10 = ex && (2.0f > asfloat(v38));
        m10 = vcc || m10; scc = m10;
        vcc = ex && m40; scc = vcc;
        if (ex) v39 = m10 ? 0x1u : 0x0u;
        if (ex) { float4 t = tex(e_0_420).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v25), asfloat(v26)), 0.0f); v28 = asuint(t.x); }
        j_0532c = j_0532c || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v36 = 0xffffffffu;
        m10 = m10 != true; scc = m10;
        { bool t = m10; m24 = ex; ex = ex && t; scc = ex; }
        j_0531c = j_0531c || (!ex); live = !(!ex);
    }
    if (live) {
        s20 = 0x92u;
        s21 = 0xc00000u;
        s22 = 0x14000000u;
        s23 = 0x0u;
        if (ex) { float4 t = tex(e_0_520).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v25), asfloat(v26)), 0.0f); v36 = asuint(t.x); v37 = asuint(t.y); }
        if (ex) v36 = asuint(fsub(asfloat(v27), asfloat(v36)));
        if (ex) v33 = asuint(fmad(0.5f, asfloat(v33), asfloat(v37)));
        if (ex) v36 = asuint(mul_legacy(asfloat(v36), asfloat(v35)));
        vcc = ex && (asfloat(v27) > asfloat(v33));
        m10 = ex && (!(2.0f < asfloat(v36)));
        m10 = m10 || vcc; scc = m10;
        if (ex) v36 = m10 ? 0xffffffffu : 0x0u;
    }
    live = live || j_0531c;
    if (live) {
        ex = m24;
        vcc = ex && (0xffffffffu == v36);
        if (ex) v39 = vcc ? 0x1u : 0x0u;
    }
    live = live || j_0532c;
    if (live) {
        if (ex) v33 = asuint(fadd(asfloat(v29), asfloat(v29)));
        if (ex) v36 = asuint(mul_legacy(0.5f, asfloat(v31)));
        if (ex) v37 = asuint(mul_legacy(0.25f, asfloat(v29)));
        if (ex) v41 = asuint(mul_legacy(0.5f, asfloat(v29)));
        if (ex) v42 = asuint(mul_legacy(-0.125f, asfloat(v31)));
        if (ex) v33 = asuint(fmad(asfloat(s54), asfloat(v33), asfloat(v25)));
        if (ex) v36 = asuint(fmad(asfloat(s55), asfloat(v36), asfloat(v26)));
        if (ex) v40 = asuint(fmad(asfloat(s54), fneg(asfloat(v31)), asfloat(v25)));
        if (ex) v37 = asuint(fmad(asfloat(s55), asfloat(v37), asfloat(v26)));
        s20 = 0x3092u;
        s21 = 0xc00000u;
        s22 = 0x18500000u;
        s23 = 0x0u;
        if (ex) v41 = asuint(fmad(asfloat(s54), asfloat(v41), asfloat(v25)));
        if (ex) v42 = asuint(fmad(asfloat(s55), asfloat(v42), asfloat(v26)));
        m44 = ex;
        if (ex) { float4 t = float4(tex(e_0_360).SampleCmpLevelZero(SAMPLER_00003092_00c00000_18500000_00000000, float2(asfloat(v33), asfloat(v36)), asfloat(v27)), 0.0f, 0.0f, 0.0f); v33 = asuint(t.x); }
        if (ex) { float4 t = float4(tex(e_0_360).SampleCmpLevelZero(SAMPLER_00003092_00c00000_18500000_00000000, float2(asfloat(v40), asfloat(v37)), asfloat(v27)), 0.0f, 0.0f, 0.0f); v36 = asuint(t.x); }
        if (ex) { float4 t = float4(tex(e_0_360).SampleCmpLevelZero(SAMPLER_00003092_00c00000_18500000_00000000, float2(asfloat(v41), asfloat(v42)), asfloat(v27)), 0.0f, 0.0f, 0.0f); v37 = asuint(t.x); }
        if (ex) v33 = asuint(fadd(asfloat(v33), asfloat(v36)));
        if (ex) v36 = asuint(fadd(asfloat(v33), asfloat(v37)));
        if (ex) v37 = 0x0u;
        if (ex) v33 = asuint(mul_legacy(0.333333343f, asfloat(v36)));
        ex = ex && (0x0u == v39);
        j_05bf0 = j_05bf0 || (!ex); live = !(!ex);
    }
    if (live) {
        vcc = ex && (0.0001f <= asfloat(v33));
        if (ex) v39 = 0x0u;
        m10 = m8 != true; scc = m10;
        m10 = m10 || vcc; scc = m10;
        { bool t = m10; m46 = ex; ex = ex && t; scc = ex; }
        j_05be4 = j_05be4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v37 = asuint(fmul(fmad(asfloat(v30), 0.5f, 0.5f), 2.0f));
        if (ex) v29 = asuint(mul_legacy(asfloat(v38), asfloat(v29)));
        if (ex) v39 = asuint(rcp_(asfloat(v38)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v38), asfloat(v31)));
        if (ex) v37 = asuint(mul_legacy(asfloat(v38), asfloat(v37)));
        if (ex) v38 = asuint(mul_legacy(asfloat(s54), asfloat(v29)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v29), asfloat(v55)));
        if (ex) v42 = v25;
        s40 = 0x92u;
        if (ex) v32 = asuint(mul_legacy(asfloat(v37), asfloat(v32)));
        if (ex) v37 = asuint(mul_legacy(asfloat(s54), asfloat(v31)));
        if (ex) v40 = asuint(mul_legacy(0.965925813f, asfloat(v38)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v55)));
        s41 = 0xc00000u;
        s42 = 0x14000000u;
        s43 = 0x0u;
        if (ex) v40 = asuint(fmad(0.258819073f, asfloat(v37), fneg(asfloat(v40))));
        if (ex) v41 = asuint(mul_legacy(0.965925813f, asfloat(v31)));
        if (ex) v43 = asuint(mul_legacy(0.70710665f, asfloat(v29)));
        if (ex) v44 = v25;
        if (ex) v42 = asuint(fmad(0.0441941731f, asfloat(v40), asfloat(v42)));
        if (ex) v41 = asuint(fmad(0.258819073f, asfloat(v29), asfloat(v41)));
        if (ex) v40 = v26;
        if (ex) v43 = asuint(fmad(-0.707106888f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v40 = asuint(fmad(0.0441941731f, asfloat(v41), asfloat(v40)));
        if (ex) v41 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v42), asfloat(v40)), 0.0f); v40 = asuint(t.x); }
        if (ex) v42 = asuint(mul_legacy(0.70710665f, asfloat(v37)));
        if (ex) v41 = asuint(fmad(-0.0441941731f, asfloat(v32), asfloat(v41)));
        if (ex) v42 = asuint(fmad(0.707106888f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v44 = asuint(fmad(0.0950907245f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.0950907245f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.0950907245f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        vcc = ex && (asfloat(v41) > asfloat(v40));
        if (ex) v41 = vcc ? 0x3f74afb1u : 0x0u;
        if (ex) v40 = asuint(mul_legacy(asfloat(v41), asfloat(v40)));
        m10 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m10 ? 0x3f67a822u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258819163f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v43), asfloat(v41)));
        if (ex) v43 = asuint(mul_legacy(0.258819163f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.965925813f, asfloat(v37), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.965925813f, asfloat(v29), asfloat(v43)));
        if (ex) v44 = asuint(fmad(0.157518f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.157518f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.157518f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m12 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m12 ? 0x3f57ace6u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.965925694f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.965925694f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(-0.258819431f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.258819431f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.229639664f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.229639664f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.229639664f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m14 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m14 ? 0x3f453656u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.707106769f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.707106769f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.707106829f, asfloat(v37), asfloat(v42)));
        if (ex) v43 = asuint(fmad(0.707106829f, asfloat(v29), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.310293138f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.310293138f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.310293138f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m16 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m16 ? 0x3f3090a1u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258819491f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.258819491f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(-0.965925694f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.965925694f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.398655891f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.398655891f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.398655891f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m18 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m18 ? 0x3f19f1b0u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258817255f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.258817255f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(0.96592629f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(-0.96592629f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.494105875f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.494105875f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.494105875f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m20 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m20 ? 0x3f018247u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.707107067f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.707107067f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.707106531f, asfloat(v37), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(0.707106531f, asfloat(v29), asfloat(v43)));
        if (ex) v44 = asuint(fmad(0.596151292f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.596151292f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.596151292f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m22 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m22 ? 0x3ecec542u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.965925634f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.965925634f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(0.258819818f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v43 = asuint(fmad(-0.258819818f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.704390585f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.704390585f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.704390585f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m24 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m24 ? 0x3e975a1eu : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.258816f, asfloat(v38)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.258816f, asfloat(v31)));
        if (ex) v42 = asuint(fmad(0.965926647f, asfloat(v37), asfloat(v42)));
        if (ex) v43 = asuint(fmad(0.965926647f, asfloat(v29), fneg(asfloat(v43))));
        if (ex) v44 = asuint(fmad(0.818487585f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v42 = asuint(fmad(0.818487585f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.818487585f, asfloat(v32), asfloat(v43)));
        if (ex) v44 = v25;
        m26 = ex && (asfloat(v43) > asfloat(v42));
        if (ex) v43 = m26 ? 0x3e39de64u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v42 = asuint(mul_legacy(0.707107961f, asfloat(v37)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v43 = asuint(mul_legacy(0.707107961f, asfloat(v29)));
        if (ex) v42 = asuint(fmad(-0.707105637f, asfloat(v38), fneg(asfloat(v42))));
        if (ex) v38 = asuint(mul_legacy(0.965925753f, asfloat(v38)));
        if (ex) v43 = asuint(fmad(0.707105637f, asfloat(v31), fneg(asfloat(v43))));
        if (ex) v31 = asuint(mul_legacy(0.965925753f, asfloat(v31)));
        if (ex) v44 = asuint(fmad(0.938155591f, asfloat(v42), asfloat(v44)));
        if (ex) v42 = v26;
        if (ex) v38 = asuint(fmad(0.258819222f, asfloat(v37), asfloat(v38)));
        if (ex) v29 = asuint(fmad(0.258819222f, asfloat(v29), fneg(asfloat(v31))));
        if (ex) v31 = v25;
        if (ex) v37 = v26;
        if (ex) v42 = asuint(fmad(0.938155591f, asfloat(v43), asfloat(v42)));
        if (ex) v43 = v27;
        if (ex) v31 = asuint(fmad(1.06314647f, asfloat(v38), asfloat(v31)));
        if (ex) v37 = asuint(fmad(1.06314647f, asfloat(v29), asfloat(v37)));
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v44), asfloat(v42)), 0.0f); v42 = asuint(t.x); }
        if (ex) v43 = asuint(fmad(-0.938155591f, asfloat(v32), asfloat(v43)));
        if (ex) { float4 t = tex(e_0_360).SampleLevel(SAMPLER_00000092_00c00000_14000000_00000000, float2(asfloat(v31), asfloat(v37)), 0.0f); v29 = asuint(t.x); }
        if (ex) v31 = v27;
        if (ex) v31 = asuint(fmad(-1.06314647f, asfloat(v32), asfloat(v31)));
        m28 = ex && (asfloat(v43) > asfloat(v42));
        m30 = ex && (asfloat(v31) > asfloat(v29));
        if (ex) v43 = m28 ? 0x3d7d5090u : 0x0u;
        if (ex) v31 = m30 ? 0xbd8152f0u : 0x0u;
        if (ex) v40 = asuint(fmad(asfloat(v43), asfloat(v42), asfloat(v40)));
        if (ex) v41 = asuint(fadd(asfloat(v41), asfloat(v43)));
        if (ex) v40 = asuint(fmad(asfloat(v31), asfloat(v29), asfloat(v40)));
        if (ex) v29 = asuint(fadd(asfloat(v41), asfloat(v31)));
        if (ex) v31 = asuint(pmax(0.000010f, asfloat(v29)));
        m32 = ex && ((0.0f < asfloat(v29)) || (0.0f > asfloat(v29)));
        if (ex) v31 = asuint(rcp_(asfloat(v31)));
        if (ex) v31 = asuint(fmad(asfloat(v31), fneg(asfloat(v40)), asfloat(v27)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v35)));
        if (ex) v35 = asuint(mul_legacy(0.000325520843f, asfloat(v36)));
        if (ex) v29 = m32 ? v31 : 0x0u;
        if (ex) v35 = m8 ? 0x3a800000u : v35;
        if (ex) v29 = asuint(saturate(mul_legacy(asfloat(v29), asfloat(v39))));
        if (ex) v29 = asuint(pmax(0.031250f, asfloat(v29)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v29), asfloat(v29)));
        if (ex) v29 = asuint(saturate(mul_legacy(3.0f, asfloat(v29))));
        if (ex) v36 = asuint(pmin(0.00195312488f, asfloat(v31)));
        if (ex) v32 = asuint(rcp_(asfloat(v31)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v29), asfloat(v30)));
        if (ex) v36 = asuint(saturate(fadd(-0.0009765625f, asfloat(v36))));
        if (ex) v36 = vcc ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v36), asfloat(v35)));
        if (ex) v36 = asuint(pmin(0.00904224627f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.00195312488f, asfloat(v36))));
        if (ex) v36 = m10 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.0248119198f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.00904224627f, asfloat(v36))));
        if (ex) v36 = m12 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.052734375f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.0248119198f, asfloat(v36))));
        if (ex) v36 = m14 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.0962818339f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.052734375f, asfloat(v36))));
        if (ex) v36 = m16 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.158926517f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.0962818339f, asfloat(v36))));
        if (ex) v36 = m18 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.24414061f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.158926517f, asfloat(v36))));
        if (ex) v36 = m20 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.35539636f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.24414061f, asfloat(v36))));
        if (ex) v36 = m22 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.49616611f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.35539636f, asfloat(v36))));
        if (ex) v36 = m24 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.669921935f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.49616611f, asfloat(v36))));
        if (ex) v36 = m26 ? 0x0u : v36;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v36 = asuint(pmin(0.880135894f, asfloat(v31)));
        if (ex) v31 = asuint(pmin(1.13028038f, asfloat(v31)));
        if (ex) v36 = asuint(saturate(fadd(-0.669921935f, asfloat(v36))));
        if (ex) v31 = asuint(saturate(fadd(-0.880135894f, asfloat(v31))));
        if (ex) v36 = m28 ? 0x0u : v36;
        if (ex) v31 = m30 ? 0x0u : v31;
        if (ex) v35 = asuint(fadd(asfloat(v35), asfloat(v36)));
        if (ex) v31 = asuint(fadd(asfloat(v35), asfloat(v31)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        if (ex) v32 = asuint(mul_legacy(asfloat(v31), asfloat(v33)));
        if (ex) v31 = m8 ? v32 : v31;
        if (ex) v39 = asuint(mul_legacy(asfloat(v31), asfloat(v31)));
        if (ex) v30 = asuint(fmad(asfloat(v31), -2.0f, 3.0f));
        if (ex) v30 = asuint(fmad(asfloat(v39), asfloat(v30), fneg(asfloat(v39))));
        if (ex) v39 = asuint(fmad(asfloat(v29), asfloat(v30), asfloat(v39)));
    }
    live = live || j_05be4;
    if (live) {
        ex = m46;
        if (ex) v37 = 0x1u;
        if (ex) v33 = v39;
    }
    live = live || j_05bf0;
    if (live) {
        ex = m44;
        if (ex) v29 = 0x3f800000u;
        m20 = ex;
        if (ex) v30 = v29;
        if (ex) v31 = v29;
        ex = ex && (asfloat(v28) < asfloat(v27));
        j_05c3c = j_05c3c || (!ex); live = !(!ex);
    }
    if (live) {
        s16 = 0x92u;
        s17 = 0xc00000u;
        s18 = 0x14500000u;
        s19 = 0x0u;
        if (ex) { float4 t = tex(e_0_3e0).SampleLevel(SAMPLER_00000092_00c00000_14500000_00000000, float2(asfloat(v25), asfloat(v26)), 0.0f); v29 = asuint(t.x); v30 = asuint(t.y); v31 = asuint(t.z); }
    }
    live = live || j_05c3c;
    if (live) {
        ex = m20;
        if (ex) v25 = 0x3f800000u;
        if (ex) v26 = 0x0u;
        vcc = ex && m62; scc = vcc;
        j_05c9c = j_05c9c || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v3 = asuint(vmin(vmin(asfloat(v3), asfloat(v4)), asfloat(v5)));
        if (ex) v4 = uint(int(asfloat(s49)));
        if (ex) v3 = asuint(pmin(1.0f, asfloat(v3)));
        s8 = v4;
        if (ex) v4 = asuint(vmin(asfloat(v3), asfloat(v6)));
        scc = s8 == 0x3u;
        m8 = scc ? ex : false;
        if (ex) v3 = m8 ? v3 : v4;
        s8 = 0x41855556u;
        if (ex) v4 = asuint(saturate(fmad(asfloat(v3), asfloat(s8), -7.0f)));
        if (ex) v25 = asuint(saturate(fmad(asfloat(v3), asfloat(s8), -6.0f)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v4), asfloat(v4)));
    }
    live = live || j_05c9c;
    if (live) {
        if (ex) v6 = asuint(saturate(fadd(asfloat(v26), asfloat(v33))));
        if (ex) v27 = asuint(saturate(fadd(asfloat(v26), 1.0f)));
        if (ex) v4 = asuint(saturate(fadd(asfloat(v26), asfloat(v30))));
        if (ex) v3 = asuint(saturate(fadd(asfloat(v26), asfloat(v29))));
        if (ex) v5 = asuint(saturate(fadd(asfloat(v26), asfloat(v31))));
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v6)));
        j_05ce0 = j_05ce0 || (true); live = !(true);
    }
    live = live || j_05cd0;
    if (live) {
        if (ex) v25 = v30;
        if (ex) v5 = v3;
        if (ex) v4 = v3;
        if (ex) v37 = 0x0u;
    }
    live = live || j_05ce0;
    if (live) {
        vcc = ex && (0x0u != v37);
        if (ex) v6 = vcc ? 0xffffffffu : 0x0u;
        { bool t = m2; m2 = ex; ex = ex && t; scc = ex; }
        j_05d3c = j_05d3c || (!ex); live = !(!ex);
    }
    if (live) {
        { s8 = c_1_0_272_0; s9 = c_1_0_272_1; s10 = c_1_0_272_2; s11 = c_1_0_272_3; }
        if (ex) v26 = asuint(mul_legacy(asfloat(s9), asfloat(v12)));
        if (ex) v26 = asuint(fmad(asfloat(s8), asfloat(v11), asfloat(v26)));
        if (ex) v26 = asuint(fmad(asfloat(s10), asfloat(v10), asfloat(v26)));
        if (ex) v26 = asuint(saturate(mul_legacy(5.0f, asfloat(v26))));
        if (ex) v27 = asuint(fadd(fmul(-2.0f, asfloat(v26)), 3.0f));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v26)));
        if (ex) v26 = asuint(saturate(fmad(fneg(asfloat(v26)), asfloat(v27), 1.0f)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v26), asfloat(v30)));
    }
    live = live || j_05d3c;
    if (live) {
        ex = m2;
        if (ex) v8 = asuint(mul_legacy(asfloat(v30), asfloat(v8)));
        vcc = ex && (0.0001f < asfloat(v30));
        m24 = ex;
        if (ex) v8 = vcc ? v8 : v30;
        ex = ex && (0.0001f < asfloat(v8));
        j_07d3c = j_07d3c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v25 = asuint(fsub(1.0f, asfloat(v25)));
        vcc = ex && !m76; scc = vcc;
        j_060f4 = j_060f4 || (!vcc); live = !(!vcc);
    }
    if (live) {
        if (ex) v26 = m60 ? 0x0u : v25;
        scc = s74 == 0x0u;
        j_060fc = j_060fc || (!scc); live = !(!scc);
    }
    if (live) {
        { uint2 w = raw_const(e_0_140, sh_0_140, 1532u); s2 = view_dword(w, 0u); s3 = view_dword(w, 1u); }
        if (ex) v27 = s2 + v22;
        if (ex) v28 = s3 + v21;
        m2 = ex;
        if (ex) v27 = asuint(float(v27));
        if (ex) v28 = asuint(float(v28));
        if (ex) v27 = asuint(mul_legacy(0.333333343f, asfloat(v27)));
        if (ex) v28 = asuint(mul_legacy(0.333333343f, asfloat(v28)));
        if (ex) v29 = asuint(fract_(asfloat(v27)));
        vcc = ex && (asfloat(v27) >= fneg(asfloat(v27)));
        if (ex) v27 = vcc ? asuint(asfloat(v29)) : asuint(fneg(asfloat(v29)));
        if (ex) v29 = asuint(fract_(asfloat(v28)));
        vcc = ex && (asfloat(v28) >= fneg(asfloat(v28)));
        if (ex) v27 = asuint(mul_legacy(3.0f, asfloat(v27)));
        if (ex) v28 = vcc ? asuint(asfloat(v29)) : asuint(fneg(asfloat(v29)));
        if (ex) v27 = asuint(fmad(9.0f, asfloat(v28), asfloat(v27)));
        if (ex) v27 = uint(int(asfloat(v27)));
        if (ex) v27 = s50 + v27;
        if (ex) v28 = mul_hi_u32(0x38e38e39u, v27);
        if (ex) v28 = v28 >> (0x1u & 31u);
        if (ex) v28 = (v28 << (0x3u & 31u)) + v28;
        if (ex) v28 = v27 - v28;
        if (ex) v27 = 0x3f666666u;
        ex = ex && (0x0u != v28);
        if (ex) v27 = (v28 << (0x2u & 31u)) + 0x1cu;
        if (ex) v27 = 0x1cu & v27;
        if (ex) v27 = bfe_u32(0x18476352u, v27, 0x4u);
        if (ex) v27 = asuint(float(v27 & 0xffu));
        if (ex) v27 = asuint(mul_legacy(0.1f, asfloat(v27)));
        ex = m2;
        if (ex) v28 = asuint(mul_legacy(0.5f, asfloat(v27)));
        if (ex) v29 = asuint(float(v22));
        if (ex) v22 = v22 >> (0x1u & 31u);
        if (ex) v28 = asuint(trunc_(asfloat(v28)));
        if (ex) v31 = v29;
        if (ex) v33 = v29;
        if (ex) v27 = asuint(fmad(asfloat(v27), 0.5f, fneg(asfloat(v28))));
        if (ex) v28 = asuint(float(v21));
        if (ex) v21 = v21 >> (0x1u & 31u);
        if (ex) v30 = asuint(sin_turns(asfloat(v27)));
        if (ex) v32 = v28;
        if (ex) v35 = v28;
        if (ex) v27 = asuint(cos_turns(asfloat(v27)));
        if (ex) v33 = asuint(fmad(1.05f, asfloat(v30), asfloat(v33)));
        if (ex) v32 = asuint(fmad(1.05f, asfloat(v30), asfloat(v32)));
        if (ex) v28 = asuint(fmad(-1.05f, asfloat(v30), asfloat(v28)));
        if (ex) v35 = asuint(fmad(1.05f, asfloat(v27), asfloat(v35)));
        if (ex) v31 = asuint(fmad(-1.05f, asfloat(v27), asfloat(v31)));
        if (ex) v29 = asuint(fmad(1.05f, asfloat(v27), asfloat(v29)));
        if (ex) v30 = uint(asfloat(v32));
        if (ex) v28 = uint(asfloat(v28));
        if (ex) v32 = uint(asfloat(v35));
        if (ex) v27 = uint(asfloat(v31));
        if (ex) v31 = uint(asfloat(v33));
        if (ex) v29 = uint(asfloat(v29));
        if (ex) v30 = v30 >> (0x1u & 31u);
        if (ex) v32 = v32 >> (0x1u & 31u);
        if (ex) v27 = v27 >> (0x1u & 31u);
        if (ex) v31 = v31 >> (0x1u & 31u);
        if (ex) v28 = v28 >> (0x1u & 31u);
        if (ex) v29 = v29 >> (0x1u & 31u);
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v27, v30), 0)); v33 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v31, v32), 0)); v35 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v29, v28), 0)); v36 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6a0).Load(int3(uint2(v27, v28), 0)); v37 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v31, v32), 0)); v31 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v27, v30), 0)); v30 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v29, v28), 0)); v29 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v27, v28), 0)); v27 = asuint(t.x); }
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v22, v21), 0)); v21 = asuint(t.x); }
        if (ex) v28 = asuint(rcp_(abs(asfloat(v33))));
        if (ex) v22 = asuint(rcp_(abs(asfloat(v35))));
        if (ex) v35 = asuint(float(v31 & 0xffu));
        if (ex) v31 = bfe_u32(v31, 0xdu, 0x1u);
        if (ex) v38 = bfe_u32(v27, 0xdu, 0x1u);
        if (ex) v27 = asuint(float(v27 & 0xffu));
        if (ex) v32 = asuint(rcp_(abs(asfloat(v36))));
        if (ex) v28 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v28), 1.0f));
        if (ex) v36 = bfe_u32(v30, 0xdu, 0x1u);
        if (ex) v31 = asuint(float(v31 & 0xffu));
        if (ex) v27 = asuint(mul_legacy(0.00392156886f, asfloat(v27)));
        if (ex) v33 = asuint(rcp_(abs(asfloat(v37))));
        if (ex) v22 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v22), 1.0f));
        m8 = ex && (0.075f > abs(asfloat(v28)));
        if (ex) v28 = asuint(mul_legacy(0.00392156886f, asfloat(v35)));
        if (ex) v37 = bfe_u32(v29, 0xdu, 0x1u);
        if (ex) v36 = asuint(float(v36 & 0xffu));
        m2 = ex && (0.075f > abs(asfloat(v22)));
        if (ex) v22 = asuint(float(v30 & 0xffu));
        if (ex) v30 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v32), 1.0f));
        if (ex) v32 = m8 ? 0x3f800000u : 0x0u;
        if (ex) v29 = asuint(float(v29 & 0xffu));
        if (ex) v35 = m2 ? 0x3f800000u : 0x0u;
        if (ex) v22 = asuint(mul_legacy(0.00392156886f, asfloat(v22)));
        m2 = ex && (0.075f > abs(asfloat(v30)));
        if (ex) v30 = asuint(fmad(fneg(abs(asfloat(v34))), asfloat(v33), 1.0f));
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v28)));
        if (ex) v33 = asuint(fadd(asfloat(v32), asfloat(v35)));
        if (ex) v31 = asuint(fadd(asfloat(v36), asfloat(v31)));
        if (ex) v34 = m2 ? 0x3f800000u : 0x0u;
        m2 = ex && (0.075f > abs(asfloat(v30)));
        if (ex) v36 = asuint(float(v37 & 0xffu));
        if (ex) v29 = asuint(mul_legacy(0.00392156886f, asfloat(v29)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v35)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v22), asfloat(v22)));
        if (ex) v30 = m2 ? 0x3f800000u : 0x0u;
        if (ex) v33 = asuint(fadd(asfloat(v33), asfloat(v34)));
        if (ex) v35 = v21 >> (0xdu & 31u);
        if (ex) v37 = asuint(float(v38 & 0xffu));
        if (ex) v31 = asuint(fadd(asfloat(v31), asfloat(v36)));
        if (ex) v21 = asuint(float(v21 & 0xffu));
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v32), asfloat(v28)));
        if (ex) v22 = asuint(fadd(asfloat(v33), asfloat(v30)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v29), asfloat(v29)));
        if (ex) v32 = 0x1u & v35;
        if (ex) v31 = asuint(fadd(asfloat(v31), asfloat(v37)));
        if (ex) v21 = asuint(mul_legacy(0.00392156886f, asfloat(v21)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v27), asfloat(v27)));
        if (ex) v28 = asuint(fmad(asfloat(v29), asfloat(v34), asfloat(v28)));
        if (ex) v33 = asuint(rcp_(asfloat(v22)));
        vcc = ex && (0x1u == v32);
        m2 = ex && (0.0f < asfloat(v31));
        if (ex) v21 = asuint(mul_legacy(asfloat(v21), asfloat(v21)));
        if (ex) v28 = asuint(fmad(asfloat(v27), asfloat(v30), asfloat(v28)));
        vcc = vcc || m2; scc = vcc;
        m2 = ex && (0.0f == asfloat(v22));
        if (ex) v21 = vcc ? 0x0u : v21;
        if (ex) v27 = asuint(mul_legacy(asfloat(v28), asfloat(v33)));
        if (ex) v21 = m2 ? v21 : v27;
        if (ex) v22 = asuint(saturate(fadd(asfloat(v21), asfloat(v26))));
        if (ex) v26 = vcc ? v21 : v22;
        j_06128 = j_06128 || (true); live = !(true);
    }
    live = live || j_060f4;
    if (live) {
        if (ex) v21 = v8;
        j_06138 = j_06138 || (true); live = !(true);
    }
    live = live || j_060fc;
    if (live) {
        if (ex) { float4 t = tex(e_0_6e0).Load(int3(uint2(v22, v21), 0)); v21 = asuint(t.x); }
        if (ex) v21 = asuint(float(v21 & 0xffu));
        if (ex) v21 = asuint(mul_legacy(0.00392156886f, asfloat(v21)));
        if (ex) v26 = asuint(saturate(fmad(asfloat(v21), asfloat(v21), asfloat(v26))));
    }
    live = live || j_06128;
    if (live) {
        if (ex) v22 = asuint(mul_legacy(asfloat(v26), asfloat(v8)));
        if (ex) v21 = asuint(mul_legacy(asfloat(v26), asfloat(v8)));
        if (ex) v8 = v22;
    }
    live = live || j_06138;
    if (live) {
        vcc = ex && (0.0001f < asfloat(v8));
        m2 = ex && (0.0001f < asfloat(v21));
        m2 = vcc || m2; scc = m2;
        { bool t = m2; m26 = ex; ex = ex && t; scc = ex; }
        j_07d3c = j_07d3c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v21 = v13 >> (0x3u & 31u);
        if (ex) v22 = 0x3u & v13;
        if (ex) v25 = asuint(saturate(fadd(fmul(asfloat(v25), -2.0f), 1.0f)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v11), asfloat(v2)));
        if (ex) v21 = 0x1u & v21;
        vcc = ex && (0x1u == v22);
        m2 = ex && (0.0f == asfloat(v25));
        if (ex) v22 = asuint(mul_legacy(asfloat(v10), asfloat(v2)));
        { uint2 w = cbv_at(e_1_120, 96u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_1_120, 296u); s20 = view_dword(w, 0u); }
        { s12 = c_1_0_272_0; s13 = c_1_0_272_1; s14 = c_1_0_272_2; s15 = c_1_0_272_3; }
        m8 = ex && (0x1u == v21);
        if (ex) v21 = asuint(mul_legacy(asfloat(v12), asfloat(v2)));
        m10 = vcc || m8; scc = m10;
        vcc = m10 && m2; scc = vcc;
        if (ex) v16 = asuint(fmad(asfloat(s19), asfloat(v26), asfloat(v16)));
        if (ex) v14 = asuint(fmad(asfloat(s19), asfloat(v21), asfloat(v14)));
        if (ex) v15 = asuint(fmad(asfloat(s19), asfloat(v22), asfloat(v15)));
        scc = s20 != 0x0u;
        m28 = scc ? ex : false;
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_06200 = j_06200 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 184u); s15 = view_dword(w, 0u); }
        if (ex) v21 = s15;
    }
    live = live || j_06200;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_06228 = j_06228 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 116u); s15 = view_dword(w, 0u); }
        if (ex) v21 = asuint(fmad(asfloat(s15), asfloat(v25), asfloat(s17)));
    }
    live = live || j_06228;
    if (live) {
        ex = m10;
        if (ex) v26 = s16;
        if (ex) v27 = s18;
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_06258 = j_06258 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 152u); s15 = view_dword(w, 0u); }
        if (ex) v27 = s15;
    }
    live = live || j_06258;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_0627c = j_0627c || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 120u); s15 = view_dword(w, 0u); }
        if (ex) v27 = asuint(fmad(asfloat(s15), asfloat(v25), asfloat(v27)));
    }
    live = live || j_0627c;
    if (live) {
        ex = m10;
        { uint2 w = cbv_at(e_1_120, 240u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_062a4 = j_062a4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v22 = s18;
    }
    live = live || j_062a4;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_062b8 = j_062b8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v22 = asuint(fmad(asfloat(s17), asfloat(v25), asfloat(s16)));
    }
    live = live || j_062b8;
    if (live) {
        ex = m10;
        { bool t = vcc; m10 = ex; ex = ex && t; scc = ex; }
        j_062e4 = j_062e4 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 180u); s15 = view_dword(w, 0u); }
        if (ex) v28 = s15;
    }
    live = live || j_062e4;
    if (live) {
        ex = m10 && !ex; scc = ex;
        j_06310 = j_06310 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 112u); s15 = view_dword(w, 0u); }
        if (ex) v28 = asuint(fmad(asfloat(s15), asfloat(v25), asfloat(v26)));
    }
    live = live || j_06310;
    if (live) {
        ex = m10;
        m10 = m2 != true; scc = m10;
        { bool t = m10; m10 = ex; ex = ex && t; scc = ex; }
        j_06380 = j_06380 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 256u); s16 = view_dword(w, 0u); s17 = view_dword(w, 1u); s18 = view_dword(w, 2u); s19 = view_dword(w, 3u); }
        { uint2 w = cbv_at(e_1_120, 272u); s15 = view_dword(w, 0u); }
        if (ex) v26 = asuint(fsub(asfloat(s17), asfloat(s16)));
        if (ex) v29 = asuint(fsub(asfloat(v2), asfloat(s16)));
        if (ex) v30 = asuint(fsub(asfloat(s18), asfloat(v22)));
        if (ex) v31 = asuint(fsub(asfloat(s19), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(s15), asfloat(v27)));
        if (ex) v26 = asuint(rcp_(asfloat(v26)));
        if (ex) v26 = asuint(saturate(mul_legacy(asfloat(v29), asfloat(v26))));
        if (ex) v29 = asuint(mul_legacy(asfloat(v26), asfloat(v26)));
        if (ex) v26 = asuint(fadd(fmul(-2.0f, asfloat(v26)), 3.0f));
        if (ex) v26 = asuint(mul_legacy(asfloat(v29), asfloat(v26)));
        if (ex) v27 = asuint(fmad(asfloat(v32), asfloat(v26), asfloat(v27)));
        if (ex) v28 = asuint(fmad(asfloat(v31), asfloat(v26), asfloat(v28)));
        if (ex) v22 = asuint(fmad(asfloat(v26), asfloat(v30), asfloat(v22)));
    }
    live = live || j_06380;
    if (live) {
        ex = m10;
        if (ex) v26 = 0x3f666666u;
        m8 = m8 != true; scc = m8;
        { bool t = m8; m16 = ex; ex = ex && t; scc = ex; }
        j_063b8 = j_063b8 || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 276u); s8 = view_dword(w, 0u); }
        if (ex) v26 = s8;
    }
    live = live || j_063b8;
    if (live) {
        ex = m16;
        if (ex) v13 = v13 >> (0x6u & 31u);
        if (ex) v13 = 0x1u & v13;
        m8 = ex && (0x1u == v13);
        m8 = m8 || vcc; scc = m8;
        { bool t = m8; m16 = ex; ex = ex && t; scc = ex; }
        j_06414 = j_06414 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v13 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        s8 = 0x3ba3d70au;
        if (ex) v17 = asuint(fmad(0.005f, asfloat(v24), asfloat(s8)));
        if (ex) v13 = asuint(fmad(asfloat(v20), asfloat(v11), asfloat(v13)));
        if (ex) v13 = asuint(fmad(asfloat(v19), asfloat(v10), asfloat(v13)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v13)));
        if (ex) v13 = asuint(saturate(fmad(fneg(asfloat(v13)), asfloat(v13), 1.0f)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v17)));
        if (ex) v16 = asuint(fmad(asfloat(v13), asfloat(v20), asfloat(v16)));
        if (ex) v14 = asuint(fmad(asfloat(v13), asfloat(v18), asfloat(v14)));
        if (ex) v15 = asuint(fmad(asfloat(v13), asfloat(v19), asfloat(v15)));
    }
    live = live || j_06414;
    if (live) {
        ex = m16 && !ex; scc = ex;
        j_0647c = j_0647c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v13 = 0xc20u & v17;
        m10 = ex && (0x5u != v23);
        m8 = ex && (0x0u == v13);
        m0 = m0 && m8; scc = m0;
        m0 = m0 && m10; scc = m0;
        { bool t = m0; m0 = ex; ex = ex && t; scc = ex; }
        if (ex) v13 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        s8 = 0x3ba3d70au;
        if (ex) v17 = asuint(fmad(0.005f, asfloat(v24), asfloat(s8)));
        if (ex) v13 = asuint(fmad(asfloat(v20), asfloat(v11), asfloat(v13)));
        if (ex) v13 = asuint(fmad(asfloat(v19), asfloat(v10), asfloat(v13)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v13)));
        if (ex) v13 = asuint(saturate(fmad(fneg(asfloat(v13)), asfloat(v13), 1.0f)));
        if (ex) v13 = asuint(mul_legacy(asfloat(v13), asfloat(v17)));
        if (ex) v16 = asuint(fmad(asfloat(v13), asfloat(v20), asfloat(v16)));
        if (ex) v14 = asuint(fmad(asfloat(v13), asfloat(v18), asfloat(v14)));
        if (ex) v15 = asuint(fmad(asfloat(v13), asfloat(v19), asfloat(v15)));
    }
    live = live || j_0647c;
    if (live) {
        ex = m16;
        if (ex) v13 = 0x3ecccccdu;
        if (ex) v13 = vcc ? v13 : 0x40200000u;
        if (ex) v13 = asuint(vmax(asfloat(v2), asfloat(v13)));
        if (ex) v17 = asuint(mul_legacy(asfloat(v13), asfloat(v28)));
        if (ex) v13 = asuint(sqrt_(asfloat(v27)));
        { uint2 w = cbv_at(e_1_120, 252u); s8 = view_dword(w, 0u); }
        { bool t = m2; m2 = ex; ex = ex && t; scc = ex; }
        j_064d4 = j_064d4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = 0x3e4ccccdu;
        if (ex) v18 = vcc ? v18 : 0x41000000u;
        if (ex) v19 = asuint(vmin(asfloat(v18), asfloat(v17)));
        if (ex) v18 = s8;
    }
    live = live || j_064d4;
    if (live) {
        ex = m2 && !ex; scc = ex;
        j_06518 = j_06518 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = asuint(fmad(0.65f, asfloat(v25), 1.0f));
        s0 = s8 & 0xffffffefu; scc = s0 != 0u;
        if (ex) v19 = s0;
        m0 = ex && (asfloat(v25) > asfloat(v24));
        if (ex) v20 = asuint(fmad(asfloat(v17), asfloat(v18), -8.0f));
        if (ex) v18 = m0 ? v19 : s8;
        if (ex) v19 = asuint(fmad(asfloat(v20), asfloat(v25), 8.0f));
    }
    live = live || j_06518;
    if (live) {
        ex = m2;
        if (ex) v20 = asuint(mul_legacy(asfloat(s13), asfloat(v12)));
        if (ex) v12 = asuint(mul_legacy(asfloat(s12), asfloat(v19)));
        if (ex) v17 = asuint(mul_legacy(asfloat(s13), asfloat(v19)));
        if (ex) v19 = asuint(mul_legacy(asfloat(s14), asfloat(v19)));
        m8 = vcc != true; scc = m8;
        if (ex) v20 = asuint(fmad(asfloat(s12), asfloat(v11), asfloat(v20)));
        if (ex) v11 = 0xfffffffdu + v23;
        if (ex) v20 = asuint(fmad(asfloat(s14), asfloat(v10), asfloat(v20)));
        m0 = ex && (0x1u < v11);
        if (ex) v11 = 0x3c4ccccdu;
        m2 = ex && (-0.0f > asfloat(v20));
        m0 = m0 && m8; scc = m0;
        if (ex) v10 = m2 ? 0x3f800000u : 0x0u;
        { bool t = m0; m8 = ex; ex = ex && t; scc = ex; }
        j_0658c = j_0658c || (!ex); live = !(!ex);
    }
    if (live) {
        { uint2 w = cbv_at(e_1_120, 156u); s0 = view_dword(w, 0u); }
        if (ex) v11 = s0;
    }
    live = live || j_0658c;
    if (live) {
        ex = m8;
        if (ex) v20 = 0x3f933333u;
        if (ex) v25 = asuint(fsub(asfloat(v16), asfloat(v12)));
        if (ex) v17 = asuint(fsub(asfloat(v14), asfloat(v17)));
        if (ex) v30 = m28 ? 0x40000000u : 0x3f800000u;
        if (ex) v19 = asuint(fsub(asfloat(v15), asfloat(v19)));
        if (ex) v12 = vcc ? v20 : 0x3fa00000u;
        if (ex) v23 = 0x40c00000u;
        if (ex) v28 = v18 >> (0x2u & 31u);
        if (ex) v31 = v18 >> (0x9u & 31u);
        if (ex) v23 = vcc ? v23 : 0x42000000u;
        if (ex) v31 = 0x1u & v31;
        if (ex) v23 = asuint(rcp_(asfloat(v23)));
        { uint2 w = cbv_at(e_1_100, 360u); s30 = view_dword(w, 0u); s31 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_120, 496u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); s10 = view_dword(w, 2u); s11 = view_dword(w, 3u); s12 = view_dword(w, 4u); s13 = view_dword(w, 5u); s14 = view_dword(w, 6u); s15 = view_dword(w, 7u); s16 = view_dword(w, 8u); s17 = view_dword(w, 9u); s18 = view_dword(w, 10u); s19 = view_dword(w, 11u); s20 = view_dword(w, 12u); s21 = view_dword(w, 13u); s22 = view_dword(w, 14u); s23 = view_dword(w, 15u); }
        { uint2 w = cbv_at(e_1_100, 376u); s28 = view_dword(w, 0u); s29 = view_dword(w, 1u); }
        if (ex) v33 = asuint(mul_legacy(asfloat(s31), asfloat(v16)));
        if (ex) v20 = asuint(mul_legacy(asfloat(s11), asfloat(v25)));
        if (ex) v27 = asuint(mul_legacy(asfloat(s9), asfloat(v25)));
        if (ex) v29 = asuint(mul_legacy(asfloat(s8), asfloat(v25)));
        { uint2 w = cbv_at(e_1_100, 392u); s8 = view_dword(w, 0u); s9 = view_dword(w, 1u); }
        { uint2 w = cbv_at(e_1_100, 408u); s0 = view_dword(w, 0u); s1 = view_dword(w, 1u); }
        if (ex) v20 = asuint(fmad(asfloat(s15), asfloat(v17), asfloat(v20)));
        if (ex) v27 = asuint(fmad(asfloat(s13), asfloat(v17), asfloat(v27)));
        if (ex) v29 = asuint(fmad(asfloat(s12), asfloat(v17), asfloat(v29)));
        if (ex) v35 = asuint(mul_legacy(asfloat(s10), asfloat(v25)));
        if (ex) v33 = asuint(fmad(asfloat(s29), asfloat(v14), asfloat(v33)));
        if (ex) v20 = asuint(fmad(asfloat(s19), asfloat(v19), asfloat(v20)));
        if (ex) v27 = asuint(fmad(asfloat(s17), asfloat(v19), asfloat(v27)));
        if (ex) v29 = asuint(fmad(asfloat(s16), asfloat(v19), asfloat(v29)));
        if (ex) v16 = asuint(mul_legacy(asfloat(s30), asfloat(v16)));
        if (ex) v35 = asuint(fmad(asfloat(s14), asfloat(v17), asfloat(v35)));
        if (ex) v20 = asuint(fadd(asfloat(s23), asfloat(v20)));
        if (ex) v27 = asuint(fsub(fneg(asfloat(s21)), asfloat(v27)));
        if (ex) v29 = asuint(fadd(asfloat(s20), asfloat(v29)));
        if (ex) v16 = asuint(fmad(asfloat(s28), asfloat(v14), asfloat(v16)));
        if (ex) v35 = asuint(fmad(asfloat(s18), asfloat(v19), asfloat(v35)));
        if (ex) v32 = asuint(rcp_(asfloat(v20)));
        if (ex) v34 = asuint(fmul(fadd(asfloat(v27), asfloat(v20)), 0.5f));
        if (ex) v20 = asuint(fmul(fadd(asfloat(v29), asfloat(v20)), 0.5f));
        if (ex) v33 = asuint(fmad(asfloat(s9), asfloat(v15), asfloat(v33)));
        if (ex) v16 = asuint(fmad(asfloat(s8), asfloat(v15), asfloat(v16)));
        if (ex) v15 = asuint(fadd(asfloat(s22), asfloat(v35)));
        if (ex) v17 = asuint(fadd(asfloat(s1), asfloat(v33)));
        if (ex) v33 = asuint(fadd(asfloat(s0), asfloat(v16)));
        if (ex) v25 = asuint(fmad(asfloat(v34), asfloat(v32), fneg(asfloat(v9))));
        if (ex) v14 = asuint(fmad(asfloat(v20), asfloat(v32), fneg(asfloat(v7))));
        if (ex) v29 = asuint(mul_legacy(asfloat(v15), asfloat(v32)));
        if (ex) v19 = asuint(rcp_(asfloat(v17)));
        if (ex) v17 = 0x1u & v28;
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v23)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v14), asfloat(v23)));
        if (ex) v16 = 0xffffffffu;
        if (ex) v20 = asuint(mul_legacy(asfloat(v20), asfloat(v32)));
        vcc = ex && (0x1u == v17);
        if (ex) v14 = asuint(mul_legacy(asfloat(s65), asfloat(v25)));
        if (ex) v28 = asuint(mul_legacy(asfloat(s64), asfloat(v27)));
        m0 = ex;
        if (ex) v17 = asuint(fmad(asfloat(v19), fneg(asfloat(v33)), asfloat(v29)));
        if (ex) v15 = vcc ? v22 : v21;
        if (ex) v14 = asuint(mul_legacy(asfloat(v14), asfloat(v14)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v33), asfloat(v19)));
        if (ex) v33 = asuint(mul_legacy(asfloat(v25), asfloat(v30)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v34), asfloat(v32)));
        if (ex) v14 = asuint(fmad(asfloat(v28), asfloat(v28), asfloat(v14)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v17), asfloat(v23)));
        if (ex) v17 = vcc ? v26 : v13;
        if (ex) v26 = asuint(mul_legacy(asfloat(v27), asfloat(v30)));
        if (ex) v14 = asuint(rsq_(asfloat(v14)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v30)));
        if (ex) v7 = asuint(fmad(asfloat(v26), asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fmad(asfloat(v33), asfloat(v14), asfloat(v9)));
        if (ex) v22 = asuint(fmad(asfloat(v30), asfloat(v14), asfloat(v22)));
        if (ex) v14 = 0x3f800000u;
        ex = ex && (0x1u == v31);
        if (ex) v14 = asuint(fsub(asfloat(v29), asfloat(v22)));
        if (ex) v16 = asuint(fsub(asfloat(v22), asfloat(v14)));
        if (ex) v14 = asuint(vmax(abs(asfloat(v14)), asfloat(v16)));
        if (ex) v16 = 0x0u;
        ex = m0;
        if (ex) v29 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v7)));
        if (ex) v30 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v9)));
        if (ex) v31 = 0x20u & v18;
        if (ex) v26 = asuint(fmad(asfloat(v28), asfloat(v24), asfloat(v22)));
        { uint2 w = cbv_at(e_0_880, 536u); s0 = view_dword(w, 0u); }
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        s3 = 0x0u;
        s0 = s0 << (0x5u & 31u); scc = s0 != 0u;
        heap1 = s0;
        s0 = 0x1b6u;
        m6 = ex;
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v29), asfloat(v30)), 0.0f); v29 = asuint(t.x); }
        vcc = ex && (0.0f > asfloat(v29));
        if (ex) v30 = 0x7fffffffu & v29;
        if (ex) v29 = vcc ? v13 : v17;
        ex = ex && (0x0u == v31);
        j_072c0 = j_072c0 || (!ex); live = !(!ex);
    }
    if (live) {
        m2 = ex;
        ex = ex && (0xffffffffu == v16);
        j_067fc = j_067fc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v19 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v20 = vcc ? v15 : v21;
        m16 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v19), asfloat(v30)));
        if (ex) v32 = asuint(fsub(asfloat(v19), asfloat(v26)));
        if (ex) v19 = 0x3f800000u;
        if (ex) v20 = asuint(mul_legacy(asfloat(v20), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v20));
        m0 = ex && (asfloat(v30) < asfloat(v26));
        if (ex) v19 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v19 = asuint(fmad(asfloat(v19), asfloat(v29), 1.0f));
        ex = m16;
    }
    live = live || j_067fc;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v26 = asuint(fmad(asfloat(v14), asfloat(v23), asfloat(v26)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v14), asfloat(v23)));
        if (ex) v20 = asuint(fsub(asfloat(v26), asfloat(v30)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v29)));
        m0 = ex && (abs(asfloat(v20)) < asfloat(v19));
        if (ex) v19 = m0 ? v26 : 0x3f800000u;
        ex = m2;
        if (ex) v20 = asuint(fadd(asfloat(v7), asfloat(v27)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v26 = asuint(fadd(asfloat(v9), asfloat(v25)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v7 = asuint(fmad(asfloat(v29), asfloat(v24), asfloat(v20)));
        s2 = 0x14000000u;
        if (ex) v9 = asuint(fmad(asfloat(v30), asfloat(v24), asfloat(v26)));
        s3 = 0x0u;
        if (ex) v27 = asuint(fadd(asfloat(v22), asfloat(v28)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v7), asfloat(v9)), 0.0f); v9 = asuint(t.x); }
        if (ex) v7 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        m2 = ex;
        if (ex) v23 = asuint(fmad(asfloat(v28), asfloat(v24), asfloat(v27)));
        m0 = ex && (0.0f > asfloat(v9));
        if (ex) v22 = 0x7fffffffu & v9;
        if (ex) v9 = m0 ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_068e4 = j_068e4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v25 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v31 = m0 ? v15 : v21;
        m16 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v25), asfloat(v22)));
        if (ex) v25 = asuint(fsub(asfloat(v25), asfloat(v23)));
        if (ex) v32 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        if (ex) v31 = 0x3f800000u;
        ex = ex && (asfloat(v25) < asfloat(v32));
        m0 = ex && (asfloat(v22) < asfloat(v23));
        if (ex) v22 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v31 = asuint(fmad(asfloat(v22), asfloat(v9), 1.0f));
        ex = m16;
    }
    live = live || j_068e4;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v23 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v23)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v9)));
        if (ex) v22 = asuint(fsub(asfloat(v23), asfloat(v22)));
        m0 = ex && (abs(asfloat(v22)) < asfloat(v25));
        if (ex) v31 = m0 ? v9 : 0x3f800000u;
        ex = m2;
        if (ex) v22 = asuint(fadd(asfloat(v26), asfloat(v30)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v30), asfloat(v12)));
        if (ex) v9 = asuint(fadd(asfloat(v20), asfloat(v29)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v29), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v23 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v22)));
        s2 = 0x14000000u;
        if (ex) v20 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v9)));
        s3 = 0x0u;
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v20), asfloat(v23)), 0.0f); v29 = asuint(t.x); }
        if (ex) v23 = asuint(fadd(asfloat(v27), asfloat(v28)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v31), asfloat(v19)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v7), asfloat(v12)));
        m2 = ex;
        if (ex) v19 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v23)));
        m0 = ex && (0.0f > asfloat(v29));
        if (ex) v29 = 0x7fffffffu & v29;
        if (ex) v7 = m0 ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_069d0 = j_069d0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v30 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v31 = m0 ? v15 : v21;
        m16 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v30), asfloat(v29)));
        if (ex) v30 = asuint(fsub(asfloat(v30), asfloat(v19)));
        if (ex) v32 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        if (ex) v31 = 0x3f800000u;
        ex = ex && (asfloat(v30) < asfloat(v32));
        m0 = ex && (asfloat(v29) < asfloat(v19));
        if (ex) v19 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v31 = asuint(fmad(asfloat(v19), asfloat(v7), 1.0f));
        ex = m16;
    }
    live = live || j_069d0;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v19 = asuint(fmad(asfloat(v14), asfloat(v28), asfloat(v19)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v14), asfloat(v28)));
        if (ex) v7 = asuint(fsub(1.0f, asfloat(v7)));
        if (ex) v19 = asuint(fsub(asfloat(v19), asfloat(v29)));
        m0 = ex && (abs(asfloat(v19)) < asfloat(v30));
        if (ex) v31 = m0 ? v7 : 0x3f800000u;
        ex = m2;
        if (ex) v29 = asuint(fadd(asfloat(v9), asfloat(v25)));
        if (ex) v30 = asuint(fadd(asfloat(v22), asfloat(v26)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v7 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v29)));
        if (ex) v9 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v30)));
        s3 = 0x0u;
        if (ex) v19 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v7), asfloat(v9)), 0.0f); v22 = asuint(t.x); }
        if (ex) v9 = asuint(fadd(asfloat(v23), asfloat(v27)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v20), asfloat(v31)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        m2 = ex;
        if (ex) v23 = asuint(fmad(asfloat(v19), asfloat(v24), asfloat(v9)));
        m0 = ex && (0.0f > asfloat(v22));
        if (ex) v28 = 0x7fffffffu & v22;
        if (ex) v22 = m0 ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_06abc = j_06abc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v27 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v31 = m0 ? v15 : v21;
        m16 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v27), asfloat(v28)));
        if (ex) v33 = asuint(fsub(asfloat(v27), asfloat(v23)));
        if (ex) v27 = 0x3f800000u;
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        ex = ex && (asfloat(v33) < asfloat(v31));
        m0 = ex && (asfloat(v28) < asfloat(v23));
        if (ex) v23 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v22), 1.0f));
        ex = m16;
    }
    live = live || j_06abc;
    if (live) {
        ex = m2 && !ex; scc = ex;
        if (ex) v23 = asuint(fmad(asfloat(v14), asfloat(v20), asfloat(v23)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v14), asfloat(v20)));
        if (ex) v22 = asuint(fsub(1.0f, asfloat(v22)));
        if (ex) v23 = asuint(fsub(asfloat(v23), asfloat(v28)));
        m0 = ex && (abs(asfloat(v23)) < asfloat(v27));
        if (ex) v27 = m0 ? v22 : 0x3f800000u;
        ex = m2;
        if (ex) v22 = asuint(fadd(asfloat(v29), asfloat(v25)));
        if (ex) v23 = asuint(fadd(asfloat(v30), asfloat(v26)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        if (ex) v29 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v23)));
        s3 = 0x0u;
        if (ex) v18 = 0x10u & v18;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v19)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v28), asfloat(v29)), 0.0f); v28 = asuint(t.x); }
        m0 = ex && (0x0u == v18);
        if (ex) v18 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v20), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v28));
        if (ex) v28 = 0x7fffffffu & v28;
        m16 = m0 || m2; scc = m16;
        if (ex) v29 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v29), asfloat(v17)));
        if (ex) v29 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v20 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_06bc4 = j_06bc4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v27 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v27), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v27), asfloat(v29)));
        if (ex) v27 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v27 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v27 = asuint(fmad(asfloat(v20), asfloat(v27), 1.0f));
        ex = m18;
    }
    live = live || j_06bc4;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v29)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v20 = asuint(fsub(1.0f, asfloat(v20)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        m2 = ex && (abs(asfloat(v28)) < asfloat(v27));
        if (ex) v27 = m2 ? v20 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v22 = asuint(fadd(asfloat(v23), asfloat(v26)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v26 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v26), asfloat(v28)), 0.0f); v26 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) v27 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        m2 = ex && (0.0f > asfloat(v26));
        if (ex) v29 = 0x7fffffffu & v26;
        m16 = m0 || m2; scc = m16;
        if (ex) v28 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v28 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = m2 ? v13 : v28;
        ex = ex && (0xffffffffu == v16);
        j_06cc0 = j_06cc0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v27)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v28), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_06cc0;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v27)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v28)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        m2 = ex && (abs(asfloat(v27)) < asfloat(v26));
        if (ex) v26 = m2 ? v28 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v26)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v27));
        if (ex) v29 = 0x7fffffffu & v27;
        m16 = m0 || m2; scc = m16;
        if (ex) v28 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v27 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_06dbc = j_06dbc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v28));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_06dbc;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v28)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v29)));
        m2 = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = m2 ? v27 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v26)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) v29 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        m2 = ex && (0.0f > asfloat(v27));
        m16 = m0 || m2; scc = m16;
        if (ex) v28 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = 0x7fffffffu & v27;
        if (ex) v27 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_06eb8 = j_06eb8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_06eb8;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v29)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        m2 = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = m2 ? v27 : 0x3f800000u;
        ex = m16;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v20)));
        if (ex) v28 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s19 = 0x0u;
        if (ex) v9 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v26)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        m2 = ex && (0.0f > asfloat(v28));
        if (ex) v29 = 0x7fffffffu & v28;
        m16 = m0 || m2; scc = m16;
        if (ex) v27 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v9)));
        if (ex) v26 = m2 ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_06fb4 = j_06fb4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v28 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v28), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v28), asfloat(v27)));
        if (ex) v28 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v27 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v28 = asuint(fmad(asfloat(v26), asfloat(v27), 1.0f));
        ex = m18;
    }
    live = live || j_06fb4;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v14), asfloat(v19), asfloat(v27)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v14), asfloat(v19)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v26)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        m2 = ex && (abs(asfloat(v27)) < asfloat(v28));
        if (ex) v28 = m2 ? v26 : 0x3f800000u;
        ex = m16;
        if (ex) v22 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v23)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v22)));
        s18 = 0x14000000u;
        if (ex) v23 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v20)));
        s19 = 0x0u;
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v28)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v19), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v23), asfloat(v27)), 0.0f); v29 = asuint(t.x); }
        if (ex) v23 = asuint(fadd(asfloat(v9), asfloat(v18)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v18), asfloat(v12)));
        if (ex) v19 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v23)));
        m2 = ex && (0.0f > asfloat(v29));
        if (ex) v18 = 0x7fffffffu & v29;
        m16 = m0 || m2; scc = m16;
        if (ex) v30 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v9 = asuint(mul_legacy(asfloat(v30), asfloat(v17)));
        if (ex) v9 = m2 ? v13 : v9;
        ex = ex && (0xffffffffu == v16);
        j_070b0 = j_070b0 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v29 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v29), asfloat(v18)));
        if (ex) v32 = asuint(fsub(asfloat(v29), asfloat(v19)));
        if (ex) v29 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v18) < asfloat(v19));
        if (ex) v18 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v18), 1.0f));
        ex = m18;
    }
    live = live || j_070b0;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v19 = asuint(fmad(asfloat(v14), asfloat(v28), asfloat(v19)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v14), asfloat(v28)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v9)));
        if (ex) v18 = asuint(fsub(asfloat(v19), asfloat(v18)));
        m2 = ex && (abs(asfloat(v18)) < asfloat(v29));
        if (ex) v29 = m2 ? v9 : 0x3f800000u;
        ex = m16;
        if (ex) v18 = asuint(fadd(asfloat(v20), asfloat(v26)));
        if (ex) v9 = asuint(fadd(asfloat(v22), asfloat(v25)));
        if (ex) v19 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        if (ex) v20 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        if (ex) v25 = asuint(fmad(asfloat(v19), asfloat(v24), asfloat(v9)));
        if (ex) v22 = asuint(fmad(asfloat(v20), asfloat(v24), asfloat(v18)));
        s19 = 0x0u;
        if (ex) v23 = asuint(fadd(asfloat(v23), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v22), asfloat(v25)), 0.0f); v30 = asuint(t.x); }
        if (ex) v25 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v26 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v23)));
        m2 = ex && (0.0f > asfloat(v30));
        m16 = m0 || m2; scc = m16;
        if (ex) v22 = m16 ? 0x3f800000u : 0x0u;
        m16 = ex;
        if (ex) v27 = asuint(mul_legacy(asfloat(v22), asfloat(v17)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v7), asfloat(v29)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        if (ex) v28 = 0x7fffffffu & v30;
        if (ex) v27 = m2 ? v13 : v27;
        ex = ex && (0xffffffffu == v16);
        j_071ac = j_071ac || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v29 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = m2 ? v15 : v21;
        m18 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v29), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v29), asfloat(v26)));
        if (ex) v29 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        m2 = ex && (asfloat(v28) < asfloat(v26));
        if (ex) v26 = m2 ? 0x0u : 0xbf800000u;
        if (ex) v29 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m18;
    }
    live = live || j_071ac;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v26 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v26)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v26 = asuint(fsub(asfloat(v26), asfloat(v28)));
        m2 = ex && (abs(asfloat(v26)) < asfloat(v29));
        if (ex) v29 = m2 ? v27 : 0x3f800000u;
        ex = m16;
        if (ex) v24 = asuint(mul_legacy(asfloat(v12), asfloat(v24)));
        s16 = 0x1b6u;
        s17 = 0xc00000u;
        s18 = 0x14000000u;
        s19 = 0x0u;
        if (ex) v19 = asuint(fmad(asfloat(v24), asfloat(v19), asfloat(v19)));
        if (ex) v20 = asuint(fmad(asfloat(v24), asfloat(v20), asfloat(v20)));
        if (ex) v25 = asuint(fmad(asfloat(v24), asfloat(v25), asfloat(v25)));
        if (ex) v22 = asuint(mul_legacy(asfloat(v22), asfloat(v29)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v9)));
        if (ex) v18 = asuint(fadd(asfloat(v20), asfloat(v18)));
        if (ex) v9 = asuint(fadd(asfloat(v25), asfloat(v23)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v18), asfloat(v19)), 0.0f); v18 = asuint(t.x); }
        m16 = ex;
        m2 = ex && (0.0f > asfloat(v18));
        if (ex) v18 = 0x7fffffffu & v18;
        m0 = m0 || m2; scc = m0;
        if (ex) v19 = m0 ? 0x3f800000u : 0x0u;
        if (ex) v19 = asuint(mul_legacy(asfloat(v19), asfloat(v17)));
        if (ex) v13 = m2 ? v13 : v19;
        ex = ex && (0xffffffffu == v16);
        j_07290 = j_07290 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v7 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v15 = m2 ? v15 : v21;
        m2 = ex;
        if (ex) v16 = asuint(fsub(asfloat(v7), asfloat(v18)));
        if (ex) v17 = asuint(fsub(asfloat(v7), asfloat(v9)));
        if (ex) v7 = 0x3f800000u;
        if (ex) v15 = asuint(mul_legacy(asfloat(v15), asfloat(v16)));
        ex = ex && (asfloat(v17) < asfloat(v15));
        m0 = ex && (asfloat(v18) < asfloat(v9));
        if (ex) v7 = m0 ? 0x0u : 0xbf800000u;
        if (ex) v7 = asuint(fmad(asfloat(v13), asfloat(v7), 1.0f));
        ex = m2;
    }
    live = live || j_07290;
    if (live) {
        ex = m16 && !ex; scc = ex;
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v12)));
        if (ex) v12 = asuint(fsub(1.0f, asfloat(v13)));
        if (ex) v9 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v9)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fsub(asfloat(v9), asfloat(v18)));
        m0 = ex && (abs(asfloat(v9)) < asfloat(v7));
        if (ex) v7 = m0 ? v12 : 0x3f800000u;
        ex = m16;
        if (ex) v7 = asuint(mul_legacy(asfloat(v22), asfloat(v7)));
    }
    live = live || j_072c0;
    if (live) {
        ex = m6 && !ex; scc = ex;
        j_07d14 = j_07d14 || (!ex); live = !(!ex);
    }
    if (live) {
        m0 = ex;
        ex = ex && (0xffffffffu == v16);
        j_07310 = j_07310 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v31 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v32 = asuint(fsub(asfloat(v18), asfloat(v30)));
        if (ex) v33 = asuint(fsub(asfloat(v18), asfloat(v26)));
        if (ex) v18 = 0x3f800000u;
        if (ex) v31 = asuint(mul_legacy(asfloat(v31), asfloat(v32)));
        ex = ex && (asfloat(v33) < asfloat(v31));
        vcc = ex && (asfloat(v30) < asfloat(v26));
        if (ex) v18 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v18 = asuint(fmad(asfloat(v18), asfloat(v29), 1.0f));
        ex = m2;
    }
    live = live || j_07310;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v26 = asuint(fmad(asfloat(v14), asfloat(v23), asfloat(v26)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v14), asfloat(v23)));
        if (ex) v29 = asuint(fsub(1.0f, asfloat(v29)));
        if (ex) v26 = asuint(fsub(asfloat(v26), asfloat(v30)));
        vcc = ex && (abs(asfloat(v26)) < asfloat(v18));
        if (ex) v18 = vcc ? v29 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v7), asfloat(v27)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v29 = asuint(fadd(asfloat(v9), asfloat(v25)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v25), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v7 = asuint(fmad(asfloat(v27), asfloat(v24), asfloat(v26)));
        s2 = 0x14000000u;
        if (ex) v9 = asuint(fmad(asfloat(v30), asfloat(v24), asfloat(v29)));
        s3 = 0x0u;
        if (ex) v25 = asuint(fadd(asfloat(v22), asfloat(v28)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v7), asfloat(v9)), 0.0f); v9 = asuint(t.x); }
        if (ex) v7 = asuint(mul_legacy(asfloat(v23), asfloat(v12)));
        m0 = ex;
        if (ex) v22 = asuint(fmad(asfloat(v31), asfloat(v24), asfloat(v25)));
        vcc = ex && (0.0f > asfloat(v9));
        if (ex) v23 = 0x7fffffffu & v9;
        if (ex) v9 = vcc ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_073e4 = j_073e4 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v28 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v32 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v33 = asuint(fsub(asfloat(v28), asfloat(v23)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v22)));
        if (ex) v33 = asuint(mul_legacy(asfloat(v32), asfloat(v33)));
        if (ex) v32 = 0x3f800000u;
        ex = ex && (asfloat(v28) < asfloat(v33));
        vcc = ex && (asfloat(v23) < asfloat(v22));
        if (ex) v22 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v32 = asuint(fmad(asfloat(v22), asfloat(v9), 1.0f));
        ex = m2;
    }
    live = live || j_073e4;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v22 = asuint(fmad(asfloat(v14), asfloat(v7), asfloat(v22)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v14), asfloat(v7)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v9)));
        if (ex) v22 = asuint(fsub(asfloat(v22), asfloat(v23)));
        vcc = ex && (abs(asfloat(v22)) < asfloat(v28));
        if (ex) v32 = vcc ? v9 : 0x3f800000u;
        ex = m0;
        if (ex) v9 = asuint(fadd(asfloat(v26), asfloat(v27)));
        if (ex) v22 = asuint(fadd(asfloat(v29), asfloat(v30)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v27), asfloat(v12)));
        if (ex) v28 = asuint(mul_legacy(asfloat(v30), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v23 = asuint(fmad(asfloat(v26), asfloat(v24), asfloat(v9)));
        if (ex) v27 = asuint(fmad(asfloat(v28), asfloat(v24), asfloat(v22)));
        s3 = 0x0u;
        if (ex) v29 = asuint(mul_legacy(asfloat(v31), asfloat(v12)));
        if (ex) v30 = asuint(mul_legacy(asfloat(v7), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v23), asfloat(v27)), 0.0f); v27 = asuint(t.x); }
        if (ex) v23 = asuint(fadd(asfloat(v25), asfloat(v31)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v32), asfloat(v18)));
        m0 = ex;
        if (ex) v7 = asuint(fmad(asfloat(v29), asfloat(v24), asfloat(v23)));
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v27 = 0x7fffffffu & v27;
        if (ex) v18 = vcc ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_074bc = j_074bc || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v31 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v32 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v33 = asuint(fsub(asfloat(v31), asfloat(v27)));
        if (ex) v34 = asuint(fsub(asfloat(v31), asfloat(v7)));
        if (ex) v31 = 0x3f800000u;
        if (ex) v32 = asuint(mul_legacy(asfloat(v32), asfloat(v33)));
        ex = ex && (asfloat(v34) < asfloat(v32));
        vcc = ex && (asfloat(v27) < asfloat(v7));
        if (ex) v7 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v31 = asuint(fmad(asfloat(v7), asfloat(v18), 1.0f));
        ex = m2;
    }
    live = live || j_074bc;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v7 = asuint(fmad(asfloat(v14), asfloat(v30), asfloat(v7)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v14), asfloat(v30)));
        if (ex) v18 = asuint(fsub(1.0f, asfloat(v18)));
        if (ex) v7 = asuint(fsub(asfloat(v7), asfloat(v27)));
        vcc = ex && (abs(asfloat(v7)) < asfloat(v31));
        if (ex) v31 = vcc ? v18 : 0x3f800000u;
        ex = m0;
        if (ex) v7 = asuint(fadd(asfloat(v9), asfloat(v26)));
        if (ex) v27 = asuint(fadd(asfloat(v22), asfloat(v28)));
        if (ex) v9 = asuint(mul_legacy(asfloat(v26), asfloat(v12)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v28), asfloat(v12)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v22 = asuint(fmad(asfloat(v9), asfloat(v24), asfloat(v7)));
        if (ex) v26 = asuint(fmad(asfloat(v18), asfloat(v24), asfloat(v27)));
        s3 = 0x0u;
        if (ex) v28 = asuint(mul_legacy(asfloat(v25), asfloat(v31)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v30), asfloat(v12)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v22), asfloat(v26)), 0.0f); v26 = asuint(t.x); }
        if (ex) v22 = asuint(fadd(asfloat(v23), asfloat(v29)));
        if (ex) v23 = asuint(mul_legacy(asfloat(v29), asfloat(v12)));
        m0 = ex;
        if (ex) v30 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v22)));
        vcc = ex && (0.0f > asfloat(v26));
        if (ex) v31 = 0x7fffffffu & v26;
        if (ex) v26 = vcc ? v13 : v17;
        ex = ex && (0xffffffffu == v16);
        j_07594 = j_07594 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v29 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v32 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v33 = asuint(fsub(asfloat(v29), asfloat(v31)));
        if (ex) v34 = asuint(fsub(asfloat(v29), asfloat(v30)));
        if (ex) v29 = 0x3f800000u;
        if (ex) v32 = asuint(mul_legacy(asfloat(v32), asfloat(v33)));
        ex = ex && (asfloat(v34) < asfloat(v32));
        vcc = ex && (asfloat(v31) < asfloat(v30));
        if (ex) v29 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v29 = asuint(fmad(asfloat(v29), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_07594;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v30 = asuint(fmad(asfloat(v14), asfloat(v25), asfloat(v30)));
        if (ex) v29 = asuint(mul_legacy(asfloat(v14), asfloat(v25)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v26)));
        if (ex) v30 = asuint(fsub(asfloat(v30), asfloat(v31)));
        vcc = ex && (abs(asfloat(v30)) < asfloat(v29));
        if (ex) v29 = vcc ? v26 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v7), asfloat(v9)));
        if (ex) v27 = asuint(fadd(asfloat(v27), asfloat(v18)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v7 = asuint(fsub(asfloat(v20), asfloat(v26)));
        if (ex) v19 = asuint(fsub(asfloat(v19), asfloat(v27)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fmad(asfloat(v7), asfloat(v24), asfloat(v26)));
        if (ex) v19 = asuint(fmad(asfloat(v19), asfloat(v24), asfloat(v27)));
        if (ex) { float4 t = tex(e_0_540).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v20), asfloat(v19)), 0.0f); v7 = asuint(t.x); }
        vcc = ex && (0.0f > asfloat(v7));
        if (ex) v7 = asuint(mul_legacy(asfloat(v28), asfloat(v29)));
    }

    if (live && vcc) wave_flags[1u * 4u + (gi >> 6u)] = 1u;
    GroupMemoryBarrierWithGroupSync();
    bool wave_any1 = wave_flags[1u * 4u + (gi >> 6u)] != 0u;
    if (live) {
        scc = wave_any1; s16 = scc ? 1u : 0u;
        j_07d14 = j_07d14 || (!scc); live = !(!scc);
    }
    if (live) {
        if (ex) v29 = asuint(fmul(asfloat(v12), asfloat(v9)));
        if (ex) v28 = asuint(fmul(asfloat(v12), asfloat(v18)));
        if (ex) v20 = asuint(fadd(asfloat(v22), asfloat(v23)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v23)));
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v18 = asuint(fmad(asfloat(v29), asfloat(v24), asfloat(v26)));
        if (ex) v19 = asuint(fmad(asfloat(v28), asfloat(v24), asfloat(v27)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v18), asfloat(v19)), 0.0f); v19 = asuint(t.x); }
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v19));
        if (ex) v23 = 0x7fffffffu & v19;
        if (ex) v18 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v18), asfloat(v17)));
        if (ex) v18 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v19 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_076b8 = j_076b8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v25 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v25), asfloat(v23)));
        if (ex) v25 = asuint(fsub(asfloat(v25), asfloat(v18)));
        if (ex) v31 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        if (ex) v30 = 0x3f800000u;
        ex = ex && (asfloat(v25) < asfloat(v31));
        vcc = ex && (asfloat(v23) < asfloat(v18));
        if (ex) v18 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v30 = asuint(fmad(asfloat(v19), asfloat(v18), 1.0f));
        ex = m2;
    }
    live = live || j_076b8;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v18 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v18)));
        if (ex) v25 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v19 = asuint(fsub(1.0f, asfloat(v19)));
        if (ex) v18 = asuint(fsub(asfloat(v18), asfloat(v23)));
        vcc = ex && (abs(asfloat(v18)) < asfloat(v25));
        if (ex) v30 = vcc ? v19 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v26), asfloat(v29)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v29)));
        if (ex) v19 = asuint(fadd(asfloat(v27), asfloat(v28)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v28)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        if (ex) v26 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v30), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v26), asfloat(v27)), 0.0f); v26 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        if (ex) v29 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        vcc = ex && (0.0f > asfloat(v26));
        if (ex) v28 = 0x7fffffffu & v26;
        if (ex) v27 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v27 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = vcc ? v13 : v27;
        ex = ex && (0xffffffffu == v16);
        j_0779c = j_0779c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_0779c;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v29)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v29 = 0x7fffffffu & v27;
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v27 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_07880 = j_07880 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v29) < asfloat(v28));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_07880;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v28)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v29)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v28));
        if (ex) v29 = 0x7fffffffu & v28;
        if (ex) v27 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v27), asfloat(v17)));
        if (ex) v27 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v28 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_07964 = j_07964 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v27)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v29) < asfloat(v27));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v28), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_07964;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v27 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v27)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v28 = asuint(fsub(1.0f, asfloat(v28)));
        if (ex) v27 = asuint(fsub(asfloat(v27), asfloat(v29)));
        vcc = ex && (abs(asfloat(v27)) < asfloat(v26));
        if (ex) v26 = vcc ? v28 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v29 = 0x7fffffffu & v27;
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        if (ex) v27 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_07a48 = j_07a48 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v26 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v26), asfloat(v29)));
        if (ex) v32 = asuint(fsub(asfloat(v26), asfloat(v28)));
        if (ex) v26 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v29) < asfloat(v28));
        if (ex) v26 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v26 = asuint(fmad(asfloat(v27), asfloat(v26), 1.0f));
        ex = m2;
    }
    live = live || j_07a48;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v28 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v28)));
        if (ex) v26 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v28), asfloat(v29)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v26));
        if (ex) v26 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v18 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v27 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v18)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v26), asfloat(v7)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v27), asfloat(v28)), 0.0f); v27 = asuint(t.x); }
        if (ex) v9 = asuint(fmul(asfloat(v12), asfloat(v9)));
        m0 = ex;
        if (ex) v29 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        vcc = ex && (0.0f > asfloat(v27));
        if (ex) v28 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v28), asfloat(v17)));
        if (ex) v28 = 0x7fffffffu & v27;
        if (ex) v26 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_07b2c = j_07b2c || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v27 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v27), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v27), asfloat(v29)));
        if (ex) v27 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v27 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v27 = asuint(fmad(asfloat(v26), asfloat(v27), 1.0f));
        ex = m2;
    }
    live = live || j_07b2c;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v9), asfloat(v14), asfloat(v29)));
        if (ex) v27 = asuint(mul_legacy(asfloat(v9), asfloat(v14)));
        if (ex) v26 = asuint(fsub(1.0f, asfloat(v26)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v27));
        if (ex) v27 = vcc ? v26 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v18), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v18 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v26)));
        if (ex) v28 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v20 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v22 = asuint(fmul(asfloat(v12), asfloat(v22)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v18), asfloat(v28)), 0.0f); v28 = asuint(t.x); }
        m0 = ex;
        if (ex) v29 = asuint(fmad(asfloat(v22), asfloat(v24), asfloat(v20)));
        vcc = ex && (0.0f > asfloat(v28));
        if (ex) v28 = 0x7fffffffu & v28;
        if (ex) v18 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v18), asfloat(v17)));
        if (ex) v18 = asuint(mul_legacy(asfloat(v27), asfloat(v7)));
        if (ex) v7 = asuint(fmul(asfloat(v12), asfloat(v9)));
        if (ex) v27 = vcc ? v13 : v30;
        ex = ex && (0xffffffffu == v16);
        j_07c14 = j_07c14 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v9 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v30 = vcc ? v15 : v21;
        m2 = ex;
        if (ex) v31 = asuint(fsub(asfloat(v9), asfloat(v28)));
        if (ex) v32 = asuint(fsub(asfloat(v9), asfloat(v29)));
        if (ex) v9 = 0x3f800000u;
        if (ex) v30 = asuint(mul_legacy(asfloat(v30), asfloat(v31)));
        ex = ex && (asfloat(v32) < asfloat(v30));
        vcc = ex && (asfloat(v28) < asfloat(v29));
        if (ex) v9 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v9 = asuint(fmad(asfloat(v27), asfloat(v9), 1.0f));
        ex = m2;
    }
    live = live || j_07c14;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v29 = asuint(fmad(asfloat(v7), asfloat(v14), asfloat(v29)));
        if (ex) v9 = asuint(mul_legacy(asfloat(v7), asfloat(v14)));
        if (ex) v27 = asuint(fsub(1.0f, asfloat(v27)));
        if (ex) v28 = asuint(fsub(asfloat(v29), asfloat(v28)));
        vcc = ex && (abs(asfloat(v28)) < asfloat(v9));
        if (ex) v9 = vcc ? v27 : 0x3f800000u;
        ex = m0;
        if (ex) v26 = asuint(fadd(asfloat(v26), asfloat(v25)));
        if (ex) v19 = asuint(fadd(asfloat(v19), asfloat(v23)));
        if (ex) v25 = asuint(fmul(asfloat(v12), asfloat(v25)));
        if (ex) v23 = asuint(fmul(asfloat(v12), asfloat(v23)));
        s0 = 0x1b6u;
        s1 = 0xc00000u;
        s2 = 0x14000000u;
        if (ex) v26 = asuint(fmad(asfloat(v25), asfloat(v24), asfloat(v26)));
        if (ex) v19 = asuint(fmad(asfloat(v23), asfloat(v24), asfloat(v19)));
        s3 = 0x0u;
        if (ex) v9 = asuint(mul_legacy(asfloat(v9), asfloat(v18)));
        if (ex) { float4 t = heap_tex(heap1).SampleLevel(SAMPLER_000001b6_00c00000_14000000_00000000, float2(asfloat(v26), asfloat(v19)), 0.0f); v23 = asuint(t.x); }
        if (ex) v19 = asuint(fadd(asfloat(v20), asfloat(v22)));
        if (ex) v20 = asuint(fmul(asfloat(v12), asfloat(v22)));
        m0 = ex;
        if (ex) v19 = asuint(fmad(asfloat(v20), asfloat(v24), asfloat(v19)));
        vcc = ex && (0.0f > asfloat(v23));
        if (ex) v25 = vcc ? 0x3f800000u : 0x0u;
        if (ex) v22 = asuint(mul_legacy(asfloat(v25), asfloat(v17)));
        if (ex) v17 = 0x7fffffffu & v23;
        if (ex) v13 = vcc ? v13 : v22;
        ex = ex && (0xffffffffu == v16);
        j_07ce8 = j_07ce8 || (!ex); live = !(!ex);
    }
    if (live) {
        if (ex) v18 = asuint(fadd(asfloat(s51), 1.0f));
        if (ex) v12 = vcc ? v15 : v21;
        if (ex) v7 = 0x3f800000u;
        m2 = ex;
        if (ex) v14 = asuint(fsub(asfloat(v18), asfloat(v17)));
        if (ex) v15 = asuint(fsub(asfloat(v18), asfloat(v19)));
        if (ex) v12 = asuint(mul_legacy(asfloat(v12), asfloat(v14)));
        ex = ex && (asfloat(v15) < asfloat(v12));
        vcc = ex && (asfloat(v17) < asfloat(v19));
        if (ex) v7 = vcc ? 0x0u : 0xbf800000u;
        if (ex) v7 = asuint(fmad(asfloat(v13), asfloat(v7), 1.0f));
        ex = m2;
    }
    live = live || j_07ce8;
    if (live) {
        ex = m0 && !ex; scc = ex;
        if (ex) v21 = asuint(fmul(asfloat(v12), asfloat(v7)));
        if (ex) v13 = asuint(fsub(1.0f, asfloat(v13)));
        if (ex) v19 = asuint(fmad(asfloat(v21), asfloat(v14), asfloat(v19)));
        if (ex) v7 = asuint(mul_legacy(asfloat(v21), asfloat(v14)));
        if (ex) v12 = asuint(fsub(asfloat(v19), asfloat(v17)));
        vcc = ex && (abs(asfloat(v12)) < asfloat(v7));
        if (ex) v7 = vcc ? v13 : 0x3f800000u;
        ex = m0;
        if (ex) v7 = asuint(mul_legacy(asfloat(v7), asfloat(v9)));
    }
    live = live || j_07d14;
    if (live) {
        ex = m6;
        if (ex) v9 = asuint(fadd(-1.0f, asfloat(v7)));
        if (ex) v2 = asuint(saturate(mul_legacy(asfloat(v11), asfloat(v2))));
        if (ex) v9 = asuint(fmad(asfloat(v9), asfloat(v10), 1.0f));
        if (ex) v7 = asuint(fsub(asfloat(v7), asfloat(v9)));
        if (ex) v9 = asuint(saturate(fmad(asfloat(v7), asfloat(v2), asfloat(v9))));
        if (ex) v8 = asuint(mul_legacy(asfloat(v9), asfloat(v8)));
    }
    live = live || j_07d3c;
    if (live) {
        ex = m24;
        if (ex) v2 = asuint(fsub(1.0f, asfloat(v8)));
        if (ex) v14 = asuint(fsub(1.0f, asfloat(v3)));
        if (ex) v9 = asuint(fsub(1.0f, asfloat(v4)));
        if (ex) v10 = asuint(fsub(1.0f, asfloat(v5)));
        { uint2 w = cbv_at(e_1_120, 88u); s0 = view_dword(w, 0u); }
        if (ex) v8 = asuint(fmad(asfloat(s0), asfloat(v2), asfloat(v8)));
        if (ex) v3 = asuint(fmad(asfloat(s0), asfloat(v14), asfloat(v3)));
        if (ex) v4 = asuint(fmad(asfloat(s0), asfloat(v9), asfloat(v4)));
        if (ex) v5 = asuint(fmad(asfloat(s0), asfloat(v10), asfloat(v5)));
    }
    live = live || j_07d78;
    if (live) {
        ex = m66;
        if (ex) v7 = asuint(sqrt_(asfloat(v8)));
        vcc = ex && (0xffffffffu == v6);
        if (ex) v6 = v3;
        scc = vcc; s0 = scc ? 1u : 0u;
        if (ex) v8 = v7;
        if (ex) v9 = v7;
        if (ex) v10 = v7;
        if (ex) rwtex(e_0_7e0)[uint2(v0, v1)] = asfloat(uint4(v7, v8, v9, v10));
        if (ex) rwtex(e_0_7c0)[uint2(v0, v1)] = asfloat(uint4(v3, v4, v5, v6));
    }

    bool mark = live && scc;
    if (WaveActiveAnyTrue(mark) && WaveIsFirstLane())
    {
        uint2 wh = raw_const(e_1_80, sh_1_80, 0x44u);
        uint nx = (uint(asfloat(view_dword(wh, 0u))) + 15u) >> 4u;
        uint ny = (uint(asfloat(view_dword(wh, 1u))) + 15u) >> 4u;
        uint i = (nx * (s86 >> 4u) + (s87 >> 4u)) + ((ny * nx) << 1u);
        uint w = typed_rw_x(e_0_780, i) | 0x4000u;
        typed_rw_store(e_0_780, i, w);
    }
}
