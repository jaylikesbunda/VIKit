// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

#define P precise

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

SamplerState samp_a : register(s0, space0);
SamplerState samp_b : register(s1, space0);
SamplerState samp_e : register(s2, space0);
SamplerState samp_d : register(s3, space0);
SamplerComparisonState samp_f : register(s4, space0);
SamplerState samp_c : register(s5, space0);

static const uint NULL_SLOT = 999999u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint TITLE_LIMIT = 606782u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;

uint entry(uint table, uint b) { return table_lists.Load(((table + b) >> 5u) << 2u); }
uint tbl_a(uint b) { return entry(ud[1].x, b); }
uint tbl_b(uint b) { return entry(ud[1].y, b); }

struct Cbv { uint slot; uint base; };
Cbv cbv(uint e)
{
    Cbv c;
    bool placed = (e >> 31u) != 0u;
    c.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    c.base = placed ? (e << 4u) : 0u;
    return c;
}
uint cbv_u(Cbv c, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[c.slot];
    return b.Load((min(c.base + off, MAX_BYTE) >> 2u) << 2u);
}
float cbv_f(Cbv c, uint off) { return asfloat(cbv_u(c, off)); }

struct Raw { uint slot; uint shift; };
Raw raw(uint e)
{
    Raw r;
    r.slot = min(e, NULL_SLOT);
    r.shift = view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE));
    return r;
}
uint raw_u(Raw r, uint off)
{
    uint a = off + r.shift;
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load((min(a < r.shift ? off : a, MAX_BYTE) >> 2u) << 2u);
}
float raw_f(Raw r, uint off) { return asfloat(raw_u(r, off)); }

uint raw_ku(Raw r, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load(((off + r.shift) >> 2u) << 2u);
}
float raw_kf(Raw r, uint off) { return asfloat(raw_ku(r, off)); }

uint heap_index(uint w) { return min((w << 5u) >> 5u, TITLE_LIMIT); }

float lmul(float a, float b) { P float r = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : r; }
float fmin_c(float a, float b) { uint o = asuint(a) | asuint(b); P float r = min(a, b); return (o & 0x7fffffffu) == 0u ? asfloat(o) : r; }
float fmax_c(float a, float b) { uint o = asuint(a) | asuint(b); P float r = max(a, b); return (o & 0x7fffffffu) == 0u ? asfloat(asuint(a) & asuint(b)) : r; }
float med3(float a, float b, float c) { P float lo = min(a, b); P float r = isnan(a) ? min(lo, c) : max(lo, min(max(a, b), c)); return r; }
float fract_c(float x) { P float f = frac(x); return f >= 1.0f ? asfloat(0x3f7fffffu) : f; }
float rcp_c(float x) { P float r = 1.0f / x; return r; }
float sat(float x) { P float r = saturate(x); return r; }
float h_lo(uint w) { return f16tof32(w); }
float h_hi(uint w) { return f16tof32(w >> 16u); }
float ubyte(uint w, uint n) { return float((w >> (8u * n)) & 0xffu); }
uint mad_u24(uint a, uint b, uint c) { return (a & 0xffffffu) * (b & 0xffffffu) + c; }
uint mulhi_u32(uint a, uint b)
{
    uint a0 = a & 0xffffu;
    uint a1 = a >> 16u;
    uint b0 = b & 0xffffu;
    uint b1 = b >> 16u;
    uint lo = a0 * b0;
    uint m1 = a0 * b1;
    uint m2 = a1 * b0;
    uint hi = a1 * b1;
    uint mid_lo = (lo >> 16u) + (m1 & 0xffffu) + (m2 & 0xffffu);
    return hi + (m1 >> 16u) + (m2 >> 16u) + (mid_lo >> 16u);
}

uint f16_bits(float f)
{
    uint x = asuint(f);
    uint s = (x >> 16u) & 0x8000u;
    uint a = x & 0x7fffffffu;
    if (a > 0x7f800000u) return s | 0x7e00u | ((a >> 13u) & 0x3ffu);
    if (a >= 0x477ff000u) return s | 0x7c00u;
    if (a < 0x38800000u) {
        uint e = a >> 23u;
        uint sh = min(126u - e, 31u);
        uint m = e == 0u ? 0u : ((a & 0x7fffffu) | 0x800000u);
        uint r = m >> sh;
        uint rem = m & ((1u << sh) - 1u);
        uint half_ = 1u << (sh - 1u);
        r += (rem > half_ || (rem == half_ && (r & 1u) != 0u)) ? 1u : 0u;
        return s | r;
    }
    uint b = a - 0x38000000u;
    return s | ((b + 0xfffu + ((b >> 13u) & 1u)) >> 13u);
}

uint udiv_c(uint n, uint d)
{
    P float r = rcp_c(float(d));
    uint k = uint(lmul(asfloat(0x4f7ffffeu), r));
    k += mulhi_u32(k, (0u - d) * k);
    uint q = mulhi_u32(n, k);
    uint rem = n - q * d;
    if (rem >= d) { rem -= d; q += 1u; }
    if (rem >= d) q += 1u;
    return q;
}

static Raw rA_0;
static Raw rA_20;
static Raw rA_80;
static Raw rA_120;
static Raw rA_180;
static Raw rA_1e0;
static Raw rA_200;
static Raw rA_220;
static Raw rA_240;
static Raw rB_0;
static Raw rB_40;
static Cbv cA_980;
static Cbv cA_9a0;
static Cbv cA_9c0;
static Cbv cB_1a0;
static Cbv cB_1c0;
static Cbv cB_1e0;
static uint sA_c0;
static uint sA_2c0;
static uint sA_3e0;
static uint sA_440;
static uint sA_4a0;
static uint sA_4e0;
static uint sA_5a0;
static uint sA_660;
static uint sA_680;
static uint sA_700;
static uint sA_720;
static uint sA_780;
static uint sA_800;
static uint sA_880;
static uint sA_8e0;
static uint sA_900;
static uint sA_920;
static uint sB_60;
static uint sB_80;
static uint sB_a0;
static uint sB_c0;
static uint sB_e0;
static uint sB_100;
static uint sB_120;
static uint sB_140;
static uint sB_160;
static uint sB_180;
void views_init()
{
    rA_0 = raw(tbl_a(0x0u));
    rA_20 = raw(tbl_a(0x20u));
    rA_80 = raw(tbl_a(0x80u));
    rA_120 = raw(tbl_a(0x120u));
    rA_180 = raw(tbl_a(0x180u));
    rA_1e0 = raw(tbl_a(0x1e0u));
    rA_200 = raw(tbl_a(0x200u));
    rA_220 = raw(tbl_a(0x220u));
    rA_240 = raw(tbl_a(0x240u));
    rB_0 = raw(tbl_b(0x0u));
    rB_40 = raw(tbl_b(0x40u));
    cA_980 = cbv(tbl_a(0x980u));
    cA_9a0 = cbv(tbl_a(0x9a0u));
    cA_9c0 = cbv(tbl_a(0x9c0u));
    cB_1a0 = cbv(tbl_b(0x1a0u));
    cB_1c0 = cbv(tbl_b(0x1c0u));
    cB_1e0 = cbv(tbl_b(0x1e0u));
    sA_c0 = min(tbl_a(0xc0u), NULL_SLOT);
    sA_2c0 = min(tbl_a(0x2c0u), NULL_SLOT);
    sA_3e0 = min(tbl_a(0x3e0u), NULL_SLOT);
    sA_440 = min(tbl_a(0x440u), NULL_SLOT);
    sA_4a0 = min(tbl_a(0x4a0u), NULL_SLOT);
    sA_4e0 = min(tbl_a(0x4e0u), NULL_SLOT);
    sA_5a0 = min(tbl_a(0x5a0u), NULL_SLOT);
    sA_660 = min(tbl_a(0x660u), NULL_SLOT);
    sA_680 = min(tbl_a(0x680u), NULL_SLOT);
    sA_700 = min(tbl_a(0x700u), NULL_SLOT);
    sA_720 = min(tbl_a(0x720u), NULL_SLOT);
    sA_780 = min(tbl_a(0x780u), NULL_SLOT);
    sA_800 = min(tbl_a(0x800u), NULL_SLOT);
    sA_880 = min(tbl_a(0x880u), NULL_SLOT);
    sA_8e0 = min(tbl_a(0x8e0u), NULL_SLOT);
    sA_900 = min(tbl_a(0x900u), NULL_SLOT);
    sA_920 = min(tbl_a(0x920u), NULL_SLOT);
    sB_60 = min(tbl_b(0x60u), NULL_SLOT);
    sB_80 = min(tbl_b(0x80u), NULL_SLOT);
    sB_a0 = min(tbl_b(0xa0u), NULL_SLOT);
    sB_c0 = min(tbl_b(0xc0u), NULL_SLOT);
    sB_e0 = min(tbl_b(0xe0u), NULL_SLOT);
    sB_100 = min(tbl_b(0x100u), NULL_SLOT);
    sB_120 = min(tbl_b(0x120u), NULL_SLOT);
    sB_140 = min(tbl_b(0x140u), NULL_SLOT);
    sB_160 = min(tbl_b(0x160u), NULL_SLOT);
    sB_180 = min(tbl_b(0x180u), NULL_SLOT);
}

static const uint MAX_WAVES = 16u;
groupshared uint g_lds0;
groupshared uint g_meet[2][MAX_WAVES][8];
groupshared uint g_count;
static uint wave_id;
static uint wave_n;
static uint meet_set;

uint meet_begin() { uint m = meet_set; meet_set ^= 1u; return m; }

bool meet_any(bool b)
{
    uint m = meet_begin();
    bool w = WaveActiveAnyTrue(b);
    if (WaveIsFirstLane()) g_meet[m][wave_id][0] = w ? 1u : 0u;
    GroupMemoryBarrierWithGroupSync();
    uint r = 0u;
    for (uint k = 0u; k < wave_n; k++) r |= g_meet[m][k][0];
    return r != 0u;
}

uint2 meet_minmax(bool act, uint lo, uint hi)
{
    uint m = meet_begin();
    uint wl = WaveActiveMin(act ? lo : 0xffffffffu);
    uint wh = WaveActiveMax(act ? hi : 0u);
    if (WaveIsFirstLane()) { g_meet[m][wave_id][0] = wl; g_meet[m][wave_id][1] = wh; }
    GroupMemoryBarrierWithGroupSync();
    uint2 r = uint2(0xffffffffu, 0u);
    for (uint k = 0u; k < wave_n; k++) { r.x = min(r.x, g_meet[m][k][0]); r.y = max(r.y, g_meet[m][k][1]); }
    return r;
}

struct Sums { float3 S; float3 T; uint n; };
Sums meet_sums(bool act, float3 S, float3 T)
{
    uint m = meet_begin();
    float sx = WaveActiveSum(act ? S.x : 0.0f), sy = WaveActiveSum(act ? S.y : 0.0f), sz = WaveActiveSum(act ? S.z : 0.0f);
    float tx = WaveActiveSum(act ? T.x : 0.0f), ty = WaveActiveSum(act ? T.y : 0.0f), tz = WaveActiveSum(act ? T.z : 0.0f);
    uint n = WaveActiveCountBits(act);
    if (WaveIsFirstLane()) {
        g_meet[m][wave_id][0] = asuint(sx); g_meet[m][wave_id][1] = asuint(sy); g_meet[m][wave_id][2] = asuint(sz);
        g_meet[m][wave_id][3] = asuint(tx); g_meet[m][wave_id][4] = asuint(ty); g_meet[m][wave_id][5] = asuint(tz);
        g_meet[m][wave_id][6] = n;
    }
    GroupMemoryBarrierWithGroupSync();
    Sums r;
    P float3 rs = float3(asfloat(g_meet[m][0][0]), asfloat(g_meet[m][0][1]), asfloat(g_meet[m][0][2]));
    P float3 rt = float3(asfloat(g_meet[m][0][3]), asfloat(g_meet[m][0][4]), asfloat(g_meet[m][0][5]));
    r.n = g_meet[m][0][6];
    for (uint k = 1u; k < wave_n; k++) {
        rs = rs + float3(asfloat(g_meet[m][k][0]), asfloat(g_meet[m][k][1]), asfloat(g_meet[m][k][2]));
        rt = rt + float3(asfloat(g_meet[m][k][3]), asfloat(g_meet[m][k][4]), asfloat(g_meet[m][k][5]));
        r.n += g_meet[m][k][6];
    }
    r.S = rs;
    r.T = rt;
    return r;
}

struct Setup
{
    uint px, py;
    float u, v;
    float d0, d1, dg;
    float dither;
    float dist;
    float level;
    float3 ray;
    float3 view;
    float3 sc_a;
    float3 ex_a;
    float3 sc_b;
    float3 ex_b;
    float sc_k;
    float ph_a, ph_b, ph_c;
    float ph_da, ph_db, ph_dc;
    float g750;
    float wave_k;
    float j49, j50, j51, j53;
    uint fx, fy;
    bool below;

    float sun_r, sun_g, sun_b;
    float s83, s86, s46, s45, s104;
    bool fog, f3c, fc8, f1c4, f88, casc3, f3c3, f778;
    float s778, s794, s75c, s72c;
    float4 c760;
    float3 sun_dir;
    float s58, s59, s60;
    float3 b170;
    float s40, s41;
    float amb;
    float4 a20, a230;
};

Setup setup(uint lx, uint ly, uint3 gid)
{
    Setup k;
    Cbv b1e0 = cB_1e0;
    Cbv a980 = cA_980;
    Raw b40 = rB_40;
    Raw a1e0 = rA_1e0;

    k.px = (gid.x << 3u) + lx;
    k.py = (gid.y << 3u) + ly;
    P float fy = float(k.py) + 0.5f;
    P float fx = float(k.px) + 0.5f;
    k.v = asfloat(cbv_u(b1e0, 0x2cu)) * fy;
    k.u = asfloat(cbv_u(b1e0, 0x28u)) * fx;

    P float ndcx = mad(k.u, 2.0f, -1.0f);
    float s40 = cbv_f(a980, 0x930u);
    uint s41 = cbv_u(b1e0, 0x0u);
    P float qx = cbv_f(b1e0, 0x40u) * k.u;
    P float qy = cbv_f(b1e0, 0x44u) * k.v;
    Texture2D<float4> t100 = ResourceDescriptorHeap[sB_100];
    Texture2D<float4> t60 = ResourceDescriptorHeap[sB_60];
    Texture2D<float4> ta0 = ResourceDescriptorHeap[sB_a0];
    Texture2DArray<float4> noise = ResourceDescriptorHeap[sA_780];
    float4 g = t100.GatherRed(samp_a, float2(k.u, k.v));
    k.d0 = t60.Load(int3(k.px, k.py, 0)).x;
    k.d1 = ta0.Load(int3(uint(int(qx)), uint(int(qy)), 0)).y;
    float nz = noise.Load(int4(k.px & 63u, k.py & 63u, 1, 0)).x;
    P float vf = 1.0f - k.v;
    P float ndcy = mad(vf, 2.0f, -1.0f);
    P float k1 = raw_kf(b40, 0xcu) + 1.0f;
    P float frame = float((s41 & 63u) & 0xffu);
    bool lvl_m1 = s40 == -1.0f;
    P float ry = mad(raw_kf(b40, 0x20u), ndcy, raw_kf(b40, 0x24u));
    ry = mad(raw_kf(b40, 0x1cu), ndcx, ry);
    k.dg = fmax_c(fmax_c(fmax_c(g.x, g.y), g.z), g.w);
    P float r0 = rcp_c(k1 - k.d0);
    P float r1 = rcp_c(k1 - k.d1);
    P float r2 = rcp_c(k1 - k.dg);
    P float rx = mad(raw_kf(b40, 0x14u), ndcy, raw_kf(b40, 0x18u));
    P float rz = mad(ndcy, raw_kf(b40, 0x2cu), raw_kf(b40, 0x30u));
    rz = mad(raw_kf(b40, 0x28u), ndcx, rz);
    rx = mad(raw_kf(b40, 0x10u), ndcx, rx);
    float b8 = raw_kf(b40, 0x8u);
    P float z0 = lmul(b8, r0);
    P float z1 = lmul(b8, r1);
    P float z2 = lmul(b8, r2);
    P float dn = mad(asfloat(0x3f1e377au), frame, nz);
    P float dd = fmin_c(z0, z1);
    dd = k.d1 != 0.0f ? dd : z0;
    k.dither = fract_c(dn);
    k.dist = fmin_c(z2, dd);
    k.level = lvl_m1 ? cbv_f(a980, 0x74cu) : s40;

    Cbv b1c0 = cB_1c0;
    Raw b0 = rB_0;
    Raw a180 = rA_180;
    Raw a220 = rA_220;
    P float l2 = lmul(ry, ry);
    l2 = mad(rx, rx, l2);
    l2 = mad(rz, rz, l2);
    P float rl = rsqrt(l2);
    P float ny = lmul(rl, ry);
    P float nx = lmul(rl, rx);
    P float nzz = lmul(rl, rz);
    k.ray = float3(nx, ny, nzz);
    P float m2 = lmul(ny, ny);
    m2 = mad(nx, nx, m2);
    m2 = mad(nzz, nzz, m2);
    k.sun_dir = float3(raw_kf(a180, 0xecu), raw_kf(a180, 0xf0u), raw_kf(a180, 0xf4u));
    float s10c8 = cbv_f(b1c0, 0xc8u);
    P float fogt = lmul(asfloat(0xb903126fu), s10c8);
    fogt = log2(fogt);
    P float ml = rsqrt(m2);
    P float gph = clamp(k.sun_dir.z, asfloat(0x38d1b717u), 1.0f);
    fogt = lmul(0.25f, fogt);
    P float omg = 1.0f - gph;
    fogt = exp2(fogt);
    P float vx = lmul(ml, nx);
    P float vz = lmul(ml, nzz);
    P float omg2 = lmul(omg, omg);
    Texture1D<float4> t880 = ResourceDescriptorHeap[sA_880];
    float3 sunc = t880.SampleLevel(samp_b, fogt, 0.0f).xyz;
    P float vy = lmul(ml, ny);
    k.view = float3(vx, vy, vz);
    float a220_54 = raw_kf(a220, 0x54u);
    P float g98 = lmul(asfloat(0x3f7ae148u), omg);
    P float omg4 = lmul(omg2, omg2);
    P float cs = lmul(k.sun_dir.y, vy);
    uint s74w = cbv_u(a980, 0x73cu);
    bool bit3_clear = (s74w & 8u) == 0u;
    P float sunk = mad(-omg4, g98, asfloat(0x3f7ae148u));
    cs = mad(k.sun_dir.x, vx, cs);
    cs = mad(k.sun_dir.z, vz, cs) * 2.0f;
    float3 c730 = float3(cbv_f(a980, 0x730u), cbv_f(a980, 0x734u), cbv_f(a980, 0x738u));
    float3 c740 = float3(cbv_f(a980, 0x740u), cbv_f(a980, 0x744u), cbv_f(a980, 0x748u));
    int s56 = asint(cbv_u(b1e0, 0xc0u));

    P float3 sa, ea, sb, eb;
    P float sck = 0.0f;
    uint s44 = 0u;
    bool f40 = (s74w & 40u) == 40u;
    bool f16 = (s74w & 16u) != 0u;
    if (s56 > -1) {

        sa = c730; ea = c740; sb = c730; eb = c740;
        uint bit2 = 0u;
        if (!bit3_clear) {
            Raw a20 = rA_20;
            uint base = uint(s56) << 6u;
            uint w = raw_u(a20, base + 24u);
            if (w != 0u) {
                float3 pp = float3(raw_f(a20, base), raw_f(a20, base + 4u), raw_f(a20, base + 8u));
                float3 ss = float3(raw_f(a20, base + 12u), raw_f(a20, base + 16u), raw_f(a20, base + 20u));
                float4 rr = float4(raw_f(a20, base + 28u), raw_f(a20, base + 32u), raw_f(a20, base + 36u), raw_f(a20, base + 40u));
                float3 qq = float3(raw_f(a20, base + 44u), raw_f(a20, base + 48u), raw_f(a20, base + 52u));
                bool bit1 = ((w >> 1u) & 1u) == 1u;
                sa = pp; ea = ss;
                sb = bit1 ? rr.yzw : pp;
                eb = bit1 ? qq : ss;
                sck = bit1 ? rr.x : 0.0f;
                bit2 = (w >> 2u) & 1u;
            } else {

                sa = 0.0f; ea = 0.0f; sb = 0.0f; eb = 0.0f; sck = 0.0f; bit2 = 0u;
            }
        }

        s44 = bit2;
        if (f40) {
            sa = float3(lmul(c730.x, sa.x), lmul(c730.y, sa.y), lmul(c730.z, sa.z));
            ea = float3(lmul(c740.x, ea.x), lmul(c740.y, ea.y), lmul(c740.z, ea.z));
        }
        if (f16) {
            float4 c700 = float4(cbv_f(a980, 0x700u), cbv_f(a980, 0x704u), cbv_f(a980, 0x708u), cbv_f(a980, 0x70cu));
            float3 c710 = float3(cbv_f(a980, 0x710u), cbv_f(a980, 0x714u), cbv_f(a980, 0x718u));
            sa = float3(mad(c700.w, c700.x - sa.x, sa.x), mad(c700.w, c700.y - sa.y, sa.y), mad(c700.w, c700.z - sa.z, sa.z));
            ea = float3(mad(c700.w, c710.x - ea.x, ea.x), mad(c700.w, c710.y - ea.y, ea.y), mad(c700.w, c710.z - ea.z, ea.z));
        }
        ea = float3(fmax_c(ea.x, sa.x), fmax_c(ea.y, sa.y), fmax_c(ea.z, sa.z));
        if (f40) {
            sb = float3(lmul(c730.x, sb.x), lmul(c730.y, sb.y), lmul(c730.z, sb.z));
            eb = float3(lmul(c740.x, eb.x), lmul(c740.y, eb.y), lmul(c740.z, eb.z));
        }
        if (f16) {
            float4 c700 = float4(cbv_f(a980, 0x700u), cbv_f(a980, 0x704u), cbv_f(a980, 0x708u), cbv_f(a980, 0x70cu));
            float3 c710 = float3(cbv_f(a980, 0x710u), cbv_f(a980, 0x714u), cbv_f(a980, 0x718u));
            sb = float3(mad(c700.w, c700.x - sb.x, sb.x), mad(c700.w, c700.y - sb.y, sb.y), mad(c700.w, c700.z - sb.z, sb.z));
            eb = float3(mad(c700.w, c710.x - eb.x, eb.x), mad(c700.w, c710.y - eb.y, eb.y), mad(c700.w, c710.z - eb.z, eb.z));
        }
        eb = float3(fmax_c(eb.x, sb.x), fmax_c(eb.y, sb.y), fmax_c(eb.z, sb.z));
    } else {

        sa = c730; sb = c740;
        if (!bit3_clear) {
            Cbv a9c0 = cA_9c0;
            float2 b44 = float2(raw_kf(b40, 0x44u), raw_kf(b40, 0x48u));
            uint s3 = raw_ku(a1e0, 0x5f0u) & 63u;
            int qxi = int(lmul(b44.x, k.u)) & 63;
            int qyi = int(lmul(b44.y, k.v)) & 63;
            float n2 = noise.Load(int4(qxi, qyi, 2, 0)).x;
            float n1 = noise.Load(int4(qxi, qyi, 1, 0)).x;
            P float fr = float(s3 & 0xffu);
            float s82 = cbv_f(b1e0, 0x98u), s83 = cbv_f(b1e0, 0x9cu);
            float s76 = cbv_f(b1c0, 0xc0u), s77 = cbv_f(b1c0, 0xc4u);
            float c0 = cbv_f(a9c0, 0x0u), c4 = cbv_f(a9c0, 0x4u), c8 = cbv_f(a9c0, 0x8u), cc = cbv_f(a9c0, 0xcu);
            float c10 = cbv_f(a9c0, 0x10u), c14 = cbv_f(a9c0, 0x14u), c18 = cbv_f(a9c0, 0x18u), c1c = cbv_f(a9c0, 0x1cu);
            P float jr = rcp_c(s83) * 4.0f;
            P float r1c = rcp_c(c1c);
            jr = (isinf(jr)) ? abs(jr) : jr;
            P float r18 = rcp_c(c18);
            P float rcc = rcp_c(cc);
            jr = sat(lmul(s83, -jr));
            jr = lmul(s82, jr);
            P float j2 = mad(asfloat(0x3f1e377au), fr, n2);
            P float j1 = mad(asfloat(0x3f1e377au), fr, n1);
            j2 = fract_c(j2);
            j1 = fract_c(j1);
            P float r8 = rcp_c(c8);
            j2 = mad(j2, 2.0f, -1.0f);
            j1 = mad(j1, 2.0f, -1.0f);
            P float oy = mad(jr, j2, -s77);
            P float ox = mad(jr, j1, -s76);
            P float ay = mad(-(oy - c4), rcc, 1.0f);
            P float ax = lmul(ox - c0, r8);
            P float by = mad(-(oy - c14), r1c, 1.0f);
            P float bx = lmul(ox - c10, r18);
            Texture2D<float4> t440 = ResourceDescriptorHeap[sA_440];
            Texture2D<float4> t660 = ResourceDescriptorHeap[sA_660];
            Texture2D<float4> t3e0 = ResourceDescriptorHeap[sA_3e0];
            Texture2D<float4> t900 = ResourceDescriptorHeap[sA_900];
            float4 x440 = t440.SampleLevel(samp_b, float2(ax, ay), 0.0f);
            float4 x660 = t660.SampleLevel(samp_b, float2(bx, by), 0.0f);
            float4 x3e0 = t3e0.SampleLevel(samp_b, float2(ax, ay), 0.0f);
            float4 x900 = t900.SampleLevel(samp_b, float2(bx, by), 0.0f);
            P float hy = lmul(c1c, 0.5f);
            P float hx = lmul(c18, 0.5f);
            P float ey = mad(-0.5f, c1c, oy);
            P float ex = mad(-0.5f, c18, ox);
            hy = rcp_c(hy);
            ey = ey - c14;
            ex = ex - c10;
            hx = rcp_c(hx);
            hy = sat(lmul(abs(ey), hy));
            hx = sat(lmul(abs(ex), hx));
            P float t = fmax_c(hx, hy);
            t = t + asfloat(0xbf4ccccdu);
            t = sat(lmul(asfloat(0x40a00001u), t));
            P float t2 = lmul(t, t);
            t = mad(-2.0f, t, 3.0f);
            t = lmul(t2, t);
            P float4 a = float4(mad(t, x440.x - x660.x, x660.x), mad(t, x440.y - x660.y, x660.y),
                                mad(t, x440.z - x660.z, x660.z), mad(t, x440.w - x660.w, x660.w));
            P float4 b = float4(mad(t, x3e0.x - x900.x, x900.x), mad(t, x3e0.y - x900.y, x900.y),
                                mad(t, x3e0.z - x900.z, x900.z), mad(t, x3e0.w - x900.w, x900.w));
            sa = float3(lmul(a.x, a.w), lmul(a.y, a.w), lmul(a.z, a.w));
            sb = float3(lmul(b.x, b.w), lmul(b.y, b.w), lmul(b.z, b.w));
        }

        if (f40) {
            sa = float3(lmul(c730.x, sa.x), lmul(c730.y, sa.y), lmul(c730.z, sa.z));
            sb = float3(lmul(c740.x, sb.x), lmul(c740.y, sb.y), lmul(c740.z, sb.z));
        }
        if (f16) {
            float4 c700 = float4(cbv_f(a980, 0x700u), cbv_f(a980, 0x704u), cbv_f(a980, 0x708u), cbv_f(a980, 0x70cu));
            float3 c710 = float3(cbv_f(a980, 0x710u), cbv_f(a980, 0x714u), cbv_f(a980, 0x718u));
            sa = float3(mad(c700.w, c700.x - sa.x, sa.x), mad(c700.w, c700.y - sa.y, sa.y), mad(c700.w, c700.z - sa.z, sa.z));
            sb = float3(mad(c700.w, c710.x - sb.x, sb.x), mad(c700.w, c710.y - sb.y, sb.y), mad(c700.w, c710.z - sb.z, sb.z));
        }

        Cbv a9a0 = cA_9a0;
        ea = float3(fmax_c(sb.x, sa.x), fmax_c(sb.y, sa.y), fmax_c(sb.z, sa.z));
        P float rz3 = rcp_c(ea.z);
        P float dyy = ea.y - sa.y;
        P float dzz = ea.z - sa.z;
        P float rx3 = rcp_c(ea.x);
        P float ry3 = rcp_c(ea.y);
        P float fz = sat(lmul(sa.z, rz3));
        float4 c190 = float4(cbv_f(a9a0, 0x190u), cbv_f(a9a0, 0x194u), cbv_f(a9a0, 0x198u), cbv_f(a9a0, 0x19cu));
        float2 cc0 = float2(cbv_f(b1c0, 0xc0u), cbv_f(b1c0, 0xc4u));
        float2 c180 = float2(cbv_f(b1e0, 0x180u), cbv_f(b1e0, 0x184u));
        P float fx3 = sat(lmul(sa.x, rx3));
        P float fy3 = sat(lmul(sa.y, ry3));
        P float wt = sat(1.0f - c180.y);
        P float ty = sat(mad(c190.y, -cc0.y, c190.w));
        P float tx = sat(mad(c190.x, -cc0.x, c190.z));
        Texture2D<float4> t920 = ResourceDescriptorHeap[sA_920];
        float sz = t920.SampleLevel(samp_a, float2(tx, ty), 0.0f).z;
        P float sk = lmul(asfloat(0x40bf4000u), c180.x);
        sz = lmul(sk, sz);
        P float dxx = ea.x - sa.x;
        sb = float3(mad(fx3, sz, sa.x), mad(fy3, sz, sa.y), mad(fz, sz, sa.z));
        sck = 1.0f;
        eb = float3(mad(wt, dxx, sb.x), mad(wt, dyy, sb.y), mad(wt, dzz, sb.z));
    }
    k.sc_a = sa; k.ex_a = ea; k.sc_b = sb; k.ex_b = eb; k.sc_k = sck;
    float3 c750 = float3(cbv_f(a980, 0x750u), cbv_f(a980, 0x754u), cbv_f(a980, 0x758u));
    k.g750 = c750.x;

    float4 a344 = float4(raw_kf(a1e0, 0x344u), raw_kf(a1e0, 0x348u), raw_kf(a1e0, 0x34cu), raw_kf(a1e0, 0x350u));
    float4 cab8 = float4(cbv_f(a980, 0xab8u), cbv_f(a980, 0xabcu), cbv_f(a980, 0xac0u), cbv_f(a980, 0xac4u));
    float2 bc0 = float2(cbv_f(b1c0, 0xc0u), cbv_f(b1c0, 0xc4u));
    k.s40 = cab8.x; k.s41 = cab8.y;
    k.s60 = cbv_f(b1e0, 0xd4u);
    float s56f = cbv_f(b1e0, 0xe8u);
    P float iw = rcp_c(a344.z - a344.x);
    P float wy = lmul(-bc0.y - a344.y, iw);
    P float wx = lmul(-bc0.x - a344.x, iw);
    P float cy = lmul(asfloat(0x3dcccccdu), cab8.z);
    P float sy0 = sat(wy);
    P float sx0 = sat(wx);
    P float cx = lmul(asfloat(0x3dcccccdu), cab8.w);
    P float wk = 0.5f;
    if (wy == sy0 && wx == sx0) {
        Texture2D<float4> t700 = ResourceDescriptorHeap[sA_700];
        float3 w3 = t700.SampleLevel(samp_b, float2(wx, wy), 0.0f).xyz;
        P float ex2 = mad(wx, 2.0f, -1.0f);
        P float ey2 = mad(wy, 2.0f, -1.0f);
        P float e = fmax_c(abs(ex2), abs(ey2));
        e = sat(lmul(5.0f, 1.0f - e));
        P float ox2 = mad(2.0f, w3.x, -1.0f - cy);
        P float oy2 = mad(2.0f, w3.y, -1.0f - cx);
        P float oz2 = w3.z - 0.5f;
        cy = mad(ox2, e, cy);
        cx = mad(oy2, e, cx);
        wk = mad(oz2, e, 0.5f);
    }

    Cbv b1a0 = cB_1a0;
    float2 c1d0 = float2(cbv_f(a980, 0x1d0u), cbv_f(a980, 0x1d4u));
    float s37 = raw_kf(a1e0, 0x608u);
    float s36 = cbv_f(b1a0, 0x3cu);
    float s12a = cbv_f(b1a0, 0x88u), s13a = cbv_f(b1a0, 0x8cu);
    k.s83 = 0.0f;
    float s38 = cbv_f(b1a0, 0x158u);
    uint s14a = cbv_u(b1a0, 0x1c4u), s15a = cbv_u(b1a0, 0x1c8u);
    k.s72c = cbv_f(a980, 0x72cu);
    k.s75c = cbv_f(a980, 0x75cu);
    k.c760 = float4(cbv_f(a980, 0x760u), cbv_f(a980, 0x764u), cbv_f(a980, 0x768u), cbv_f(a980, 0x76cu));
    float g1 = c750.y, g2 = c750.z;
    P float h51 = lmul(0.5f, k.g750);
    P float h52 = lmul(0.5f, g2);
    P float q49 = mad(g1, g1, 1.0f);
    P float q50 = mad(g2, g2, 1.0f);
    P float q54 = lmul(0.25f, g1);
    P float q53 = mad(h51, h51, 1.0f);
    P float q48 = mad(k.g750, k.g750, 1.0f);
    q49 = mad(-cs, g1, q49);
    q50 = mad(-cs, g2, q50);
    q53 = mad(-cs, h51, q53);
    P float o51 = mad(-h51, h51, 1.0f);
    q49 = log2(q49);
    q48 = mad(-cs, k.g750, q48);
    q53 = log2(q53);
    q49 = lmul(1.5f, q49);
    P float ux = mad(asfloat(0x3dcbb7e4u), s37, -bc0.x);
    P float uy = mad(asfloat(0x3dcbb7e4u), s37, -bc0.y);
    q50 = log2(q50);
    q53 = lmul(1.5f, q53);
    ux = lmul(asfloat(0x3c5a740eu), ux);
    uy = lmul(asfloat(0x3c5a740eu), uy);
    q49 = exp2(q49);
    Texture2D<float4> t4a0 = ResourceDescriptorHeap[sA_4a0];
    float swy = t4a0.SampleLevel(samp_e, float2(ux, uy), 0.0f).y;
    q53 = exp2(q53);
    P float h35 = lmul(0.5f, g1);
    P float o44 = mad(-g1, g1, 1.0f);
    q50 = lmul(1.5f, q50);
    cy = lmul(k.c760.y, cy);
    q49 = rcp_c(q49);
    cx = lmul(k.c760.y, cx);
    q53 = rcp_c(q53);
    P float p44 = lmul(o44, q49);
    q50 = exp2(q50);
    P float p51 = lmul(o51, q53);
    P float q53b = mad(h35, h35, 1.0f);
    p44 = lmul(asfloat(0x3da2f983u), p44);
    q48 = log2(q48);
    q53b = mad(-cs, h35, q53b);
    P float o35 = mad(-h35, h35, 1.0f);
    q50 = rcp_c(q50);
    q53b = log2(q53b);
    q48 = lmul(1.5f, q48);
    q48 = exp2(q48);
    q53b = lmul(1.5f, q53b);
    q53b = exp2(q53b);
    q48 = rcp_c(q48);
    q53b = rcp_c(q53b);
    P float p35 = lmul(o35, q53b);
    P float q53c = mad(h52, h52, 1.0f);
    p44 = mad(asfloat(0x3d22f983u), p35, p44);
    q53c = mad(-cs, h52, q53c);
    P float o52 = mad(-h52, h52, 1.0f);
    P float q35 = lmul(0.25f, g2);
    P float o45 = mad(-g2, g2, 1.0f);
    q53c = log2(q53c);
    P float p45 = lmul(o45, q50);
    p45 = lmul(asfloat(0x3da2f983u), p45);
    q53c = lmul(1.5f, q53c);
    q53c = exp2(q53c);
    q53c = rcp_c(q53c);
    P float p52 = lmul(o52, q53c);
    P float q53d = lmul(0.25f, k.g750);
    p45 = mad(asfloat(0x3d22f983u), p52, p45);
    P float q49b = mad(q53d, q53d, 1.0f);
    P float o50 = mad(-q53d, q53d, 1.0f);
    P float sg = lmul(raw_kf(b0, 0x130u), sunk);
    q49b = mad(-cs, q53d, q49b);
    sg = lmul(a220_54, sg);
    q49b = log2(q49b);
    P float sungy = lmul(sg, sunc.y);
    P float o54 = mad(-q54, q54, 1.0f);
    sungy = lmul(s56f, sungy);
    q49b = lmul(1.5f, q49b);
    k.sun_g = sungy;
    k.s83 = 0.5f - s38;
    q49b = exp2(q49b);
    q49b = rcp_c(q49b);
    P float p49 = lmul(o50, q49b);
    P float sr = lmul(raw_kf(b0, 0x12cu), sunk);
    P float sbb = lmul(raw_kf(b0, 0x134u), sunk);
    sr = lmul(a220_54, sr);
    sbb = lmul(a220_54, sbb);
    P float sunr = lmul(sr, sunc.x);
    P float sunb = lmul(sbb, sunc.z);
    P float q30 = mad(q54, q54, 1.0f);
    P float q50b = mad(q35, q35, 1.0f);
    sunr = lmul(s56f, sunr);
    sunb = lmul(s56f, sunb);
    q30 = mad(-cs, q54, q30);
    q50b = mad(-cs, q35, q50b);
    P float o35b = mad(-q35, q35, 1.0f);
    k.sun_r = sunr;
    k.sun_b = sunb;
    q30 = log2(q30);
    q50b = log2(q50b);
    P float o40 = mad(-k.g750, k.g750, 1.0f);
    q30 = lmul(1.5f, q30);
    P float p24 = lmul(o40, q48);
    int casc = int(s13a);
    P float p48 = lmul(asfloat(0x3da2f983u), p24);
    q30 = exp2(q30);
    q50b = lmul(1.5f, q50b);
    q50b = exp2(q50b);
    p48 = mad(asfloat(0x3d22f983u), p51, p48);
    q30 = rcp_c(q30);
    p48 = mad(asfloat(0x3ca2f983u), p49, p48);
    q50b = rcp_c(q50b);
    P float p29 = lmul(o54, q30);
    p44 = mad(asfloat(0x3ca2f983u), p29, p44);
    P float p30 = lmul(o35b, q50b);
    k.ph_db = mad(asfloat(0x3e0e9a52u), k.s72c, -p44);
    p45 = mad(asfloat(0x3ca2f983u), p30, p45);
    k.ph_dc = mad(asfloat(0x3e0e9a52u), k.s72c, -p45);
    k.ph_a = p48; k.ph_b = p44; k.ph_c = p45;
    P float wv = mad(swy, 2.0f, -1.0f);
    P float s86 = mad(swy, asfloat(0x3f19999au), asfloat(0xbe99999au));
    wv = mad(s37, 0.15915494f, wv);
    k.s86 = s86;
    uint a0 = uint(wv);
    k.s46 = fract_c(wv);

    const uint M = 0xc083c5u, C = 0x3c6ef35fu;
    uint h0 = C + (a0 & 0xffffffu) * M;
    uint h1 = C + ((a0 + 1u) & 0xffffffu) * M;
    uint h2 = C + (h0 & 0xffffffu) * M;
    uint h3 = C + (h1 & 0xffffffu) * M;
    h0 = h0 + (h2 & 0xffffffu) * M;
    h1 = h1 + (h3 & 0xffffffu) * M;
    uint x29 = h0 ^ (h0 >> 12u);
    h2 = h2 + (h0 & 0xffffffu) * M;
    h3 = h3 + (h1 & 0xffffffu) * M;
    uint x30 = h1 ^ (h1 >> 12u);
    uint x35 = h3 ^ (h3 >> 12u);
    uint x31 = h2 ^ (h2 >> 12u);
    x30 = mad_u24(M, x35, x30);
    x29 = mad_u24(M, x31, x29);
    x31 = mad_u24(M, x29, x31);
    uint y29 = (x29 & 0xffffffu) ^ (x29 >> 12u);
    x35 = mad_u24(M, x30, x35);
    uint y52 = (x30 & 0xffffffu) ^ (x30 >> 12u);
    uint y31 = (x31 & 0xffffffu) ^ (x31 >> 12u);
    uint y35 = (x35 & 0xffffffu) ^ (x35 >> 12u);
    k.s104 = s44 != 0u ? 1.0f : 0.0f;
    k.s45 = 1.0f - k.s104;
    P float t51 = lmul(k.s46, cy);
    P float f50 = float(y29);
    k.j49 = mad(asfloat(0x33800000u), f50, -t51);
    P float s46m = k.s46 + -1.0f;
    P float t53 = lmul(s46m, cx);
    P float t47 = lmul(s46m, cy);
    P float t36 = lmul(k.s46, cx);
    k.j53 = mad(asfloat(0x33800000u), float(y35), -t53);
    k.j50 = mad(asfloat(0x33800000u), float(y52), -t47);
    k.j51 = mad(asfloat(0x33800000u), float(y31), -t36);
    k.amb = cbv_f(b1e0, 0x8cu);
    k.s778 = cbv_f(a980, 0x778u);
    k.b170 = float3(cbv_f(b1e0, 0x170u), cbv_f(b1e0, 0x174u), cbv_f(b1e0, 0x178u));
    k.s794 = cbv_f(a980, 0x794u);
    k.below = -s10c8 >= k.level;
    k.fog = cbv_u(b1e0, 0xc4u) != 0u;
    k.s58 = cbv_f(b1e0, 0xc8u); k.s59 = cbv_f(b1e0, 0xccu);
    k.a20 = float4(cbv_f(b1a0, 0x20u), cbv_f(b1a0, 0x24u), cbv_f(b1a0, 0x28u), cbv_f(b1a0, 0x2cu));
    k.a230 = float4(cbv_f(b1a0, 0x230u), cbv_f(b1a0, 0x234u), cbv_f(b1a0, 0x238u), cbv_f(b1a0, 0x23cu));
    k.f3c = asuint(s36) != 0u;
    k.fc8 = (s15a & 2u) == 0u;
    k.f1c4 = s14a != 0u;
    k.f88 = asuint(s12a) != 0u;
    k.casc3 = casc == 3;
    k.f3c3 = s36 == 3.0f;
    k.f778 = k.s778 > 0.0f;
    k.fx = uint(lmul(c1d0.x, k.u));
    k.fy = uint(lmul(c1d0.y, k.v));
    k.wave_k = sat(lmul(k.c760.x, wk));
    k.ph_da = mad(asfloat(0x3e0e9a52u), k.s72c, -p48);
    return k;
}

float3 cube_face(float x, float y, float z, uint sh)
{
    float ax = abs(x), ay = abs(y), az = abs(z);
    bool zm = (az >= ax) && (az >= ay);
    bool ym = ay >= ax;
    P float ma = (zm ? z : (ym ? y : x)) * 2.0f;
    P float sc = zm ? (z < 0.0f ? -x : x) : (ym ? x : (x < 0.0f ? z : -z));
    P float tc = zm ? -y : (ym ? (y < 0.0f ? -z : z) : -y);
    float id = zm ? (z < 0.0f ? 5.0f : 4.0f) : (ym ? (y < 0.0f ? 3.0f : 2.0f) : (x < 0.0f ? 1.0f : 0.0f));
    P float r = 1.0f / abs(ma);
    P float u = mad(r, sc, 0.5f);
    P float v = mad(r, tc, 0.5f);
    return float3(u, v, float(uint(id) >> sh));
}

static Setup K;
static float tt;
static float dep;
static float3 rp;
static float3 ext;
static float phk;
static float3 acc;
static float3 ek;
static float3 amb_s, sun_s, sc_s;
static float seg_s;

void light_one(uint L)
{
    Raw a200 = rA_200;
    Raw a1e0 = rA_1e0;
    uint base = L << 9u;
    uint b16 = base | 16u;
    uint r10 = raw_u(a200, b16), r14 = raw_u(a200, b16 + 4u), r18 = raw_u(a200, b16 + 8u), r1c = raw_u(a200, b16 + 12u);
    uint r20 = raw_u(a200, b16 + 16u), r24 = raw_u(a200, b16 + 20u), r28 = raw_u(a200, b16 + 24u), r2c = raw_u(a200, b16 + 28u);
    float lpx = raw_f(a200, base), lpy = raw_f(a200, base + 4u), lpz = raw_f(a200, base + 8u);
    P float qa = mad(h_hi(r20), h_hi(r20), 0.0f);
    P float qb = mad(h_hi(r14), h_hi(r14), 0.0f);
    P float dy = lpy - rp.y;
    P float dx = lpx - rp.x;
    P float dz = lpz - rp.z;
    qa = mad(h_lo(r20), h_lo(r20), qa);
    qb = mad(h_lo(r14), h_lo(r14), qb);
    P float d2 = lmul(dy, dy);
    qa = mad(h_lo(r24), h_lo(r24), qa);
    qb = mad(h_lo(r18), h_lo(r18), qb);
    d2 = mad(dx, dx, d2);
    float hs_lo = h_lo(r2c);
    float hs_hi = h_hi(r2c);
    qa = rsqrt(qa);
    d2 = mad(dz, dz, d2);
    qb = rsqrt(qb);

    P float Ax = mad(qa, h_lo(r20), 0.0f);
    P float rd = rsqrt(d2);
    P float Ay = mad(qa, h_hi(r20), 0.0f);
    P float By = mad(qb, h_hi(r14), 0.0f);
    P float Az = mad(qa, h_lo(r24), 0.0f);
    P float t96 = lmul(Ax, By);
    P float Bz = mad(qb, h_lo(r18), 0.0f);
    P float Bx = mad(qb, h_lo(r14), 0.0f);
    P float t85 = lmul(Ay, Bz);
    P float dl = sqrt(d2);
    P float t89 = lmul(Az, Bx);
    P float Cx = mad(Az, By, -t85);
    P float Cz = mad(Ay, Bx, -t96);
    P float Lx = lmul(rd, dx);
    P float Lz = lmul(rd, dz);
    P float Cy = mad(Ax, Bz, -t89);
    P float Ly = lmul(rd, dy);

    P float inten = 0.0f;
    if ((r18 & 0x20000u) == 0u) {
        P float en = 1.0f;
        if ((raw_ku(a1e0, 0x70cu) & 0x200000u) != 0u) {
            uint f = raw_u(a200, b16 + 8u);
            bool b22 = ((f >> 22u) & 1u) == 1u;
            bool n23 = (f & 0x800000u) == 0u;
            en = (n23 && b22) ? 0.0f : 1.0f;
        }
        uint f = raw_u(a200, b16 + 8u);
        P float e94 = lmul(K.s104, en);
        e94 = ((f >> 20u) & 1u) == 1u ? e94 : en;
        P float e90 = lmul(K.s45, e94);
        e90 = ((f >> 21u) & 1u) == 1u ? e90 : e94;
        if ((f & 0x1000000u) != 0u) {
            uint w3c = raw_u(a200, base + 60u);
            P float occ = 1.0f;
            if (w3c > 0xffffffu) {
                uint n = w3c >> 24u;
                uint kk = 0u;
                do {
                    uint off = base + ((((kk << 5u) | 16u) + 0x90u));
                    kk++;
                    float4 pl = float4(raw_f(a200, off), raw_f(a200, off + 4u), raw_f(a200, off + 8u), raw_f(a200, off + 12u));
                    P float o = lmul(-dy, pl.y);
                    o = mad(-dx, pl.x, o);
                    o = mad(-dz, pl.z, o);
                    o = sat(o + pl.w);
                    o = lmul(o, o);
                    occ = lmul(o, occ);
                } while (kk < n);
            }
            P float om = 1.0f - occ;
            occ = ((raw_u(a200, b16 + 8u) >> 27u) & 1u) == 1u ? om : occ;
            e90 = lmul(occ, e90);
        }
        inten = mad(h_lo((raw_u(a200, b16) >> 17u) & 0x7fe0u), e90, 0.0f);
    }

    uint type = raw_u(a200, b16 + 8u) >> 30u;
    if (!(inten < 0.0f || inten > 0.0f)) return;

    uint si = (raw_u(a200, b16) >> 9u) & 0x1ffu;
    P float shd = 1.0f;
    uint off60 = base + 0x60u;
    if (si != 0x1ffu) {
        Raw a0 = rA_0;
        Raw a180 = rA_180;
        uint sb = si * 0x88u;
        uint w0 = raw_ku(a0, sb);
        float3 dc = float3(raw_kf(a180, 0xdcu), raw_kf(a180, 0xe0u), raw_kf(a180, 0xe4u));
        float m10 = raw_f(a0, sb + 16u), m14 = raw_f(a0, sb + 20u), m18 = raw_f(a0, sb + 24u), m1c = raw_f(a0, sb + 28u);
        float m20 = raw_f(a0, sb + 32u), m24 = raw_f(a0, sb + 36u), m28 = raw_f(a0, sb + 40u), m2c = raw_f(a0, sb + 44u);
        float m30 = raw_f(a0, sb + 48u), m34 = raw_f(a0, sb + 52u), m38 = raw_f(a0, sb + 56u), m3c = raw_f(a0, sb + 60u);
        uint hw = raw_ku(a0, sb + 4u);
        float k5c = raw_f(a0, sb + 0x5cu), k64 = raw_f(a0, sb + 0x64u);
        P float py = m38 + rp.y;
        P float px = m34 + rp.x;
        P float pz = m3c + rp.z;
        py = dc.y + py;
        px = dc.x + px;
        pz = dc.z + pz;
        if ((w0 & 3u) == 3u) {

            P float w = lmul(m2c, py);
            P float pp = lmul(py, py);
            P float v = lmul(m20, py);
            w = mad(m28, px, w);
            P float u = lmul(m14, py);
            pp = mad(px, px, pp);
            w = mad(m30, pz, w);
            u = mad(m10, px, u);
            v = mad(m1c, px, v);
            pp = mad(pz, pz, pp);
            P float rw = rcp_c(w);
            u = mad(m18, pz, u);
            v = mad(m24, pz, v);
            P float pl = sqrt(pp);
            u = lmul(u, rw);
            v = lmul(v, rw);
            u = mad(u, -0.5f, 0.5f);
            v = mad(v, 0.5f, 0.5f);
            P float dref = mad(k5c, pl, -k64);
            Texture2D<float4> st = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(hw))];
            shd = st.SampleCmpLevelZero(samp_f, float2(u, v), dref);
        } else {

            P float a = lmul(m14, py);
            P float b = lmul(m20, py);
            P float c = lmul(m2c, py);
            a = mad(m10, px, a);
            b = mad(m1c, px, b);
            c = mad(m28, px, c);
            a = mad(m18, pz, a);
            b = mad(m24, pz, b);
            c = mad(m30, pz, c);
            P float l2 = lmul(a, a);
            l2 = mad(b, b, l2);
            l2 = mad(c, c, l2);
            P float rl = rsqrt(l2);
            P float pl = sqrt(l2);
            P float z = lmul(-c, rl);
            P float y = lmul(-b, rl);
            P float x = lmul(-a, rl);
            P float dref = mad(k5c, pl, -k64);
            float3 f = cube_face(x, y, z, (w0 >> 6u) & 1u);
            Texture2DArray<float4> st = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(hw))];
            shd = st.SampleCmpLevelZero(samp_f, f, dref);
        }
        P float s = shd + -1.0f;
        s = lmul(asfloat(0x3b808081u), s);
        shd = mad(s, ubyte(raw_u(a200, off60), 3u), 1.0f);
    }
    P float s2 = shd + -1.0f;
    s2 = lmul(asfloat(0x3b808081u), s2);
    uint w60 = raw_u(a200, off60);
    shd = mad(s2, ubyte(w60, 3u), 1.0f);
    P float str = lmul(shd, inten);
    if (!(str < 0.0f || str > 0.0f)) return;

    P float dB = lmul(dy, By);
    dB = mad(dx, Bx, dB);
    dB = mad(dz, Bz, dB);
    uint w30 = raw_u(a200, base + 48u), w3c = raw_u(a200, base + 60u);
    uint w4c = raw_u(a200, base + 0x4cu);
    uint w40 = raw_u(a200, base + 64u), w44 = raw_u(a200, base + 68u);
    float w50 = raw_f(a200, base + 0x50u), w54 = raw_f(a200, base + 0x54u), w58 = raw_f(a200, base + 0x58u);
    uint w50u = raw_u(a200, base + 0x50u), w5c = raw_u(a200, base + 0x5cu);
    float w38 = raw_f(a200, base + 0x38u);
    uint w70 = raw_u(a200, base + 0x70u), w74 = raw_u(a200, base + 0x74u), w78 = raw_u(a200, base + 0x78u), w7c = raw_u(a200, base + 0x7cu);
    uint gobo = w30 & 0xffffffu;
    float h3c = h_lo(w3c);
    P float hh = mad(h_lo(r2c), h_lo(r2c), 0.0f);
    uint proj = w4c & 0xffffffu;
    P float lod = float((raw_u(a200, b16) >> 18u) & 15u);
    P float g78x = h_lo(w78);
    P float g78y = h_hi(w78);
    float3 gc = 1.0f;
    P float d2c = d2;
    float3 pc = 1.0f;
    P float att;
    P float3 Ln;
    if (type == 1u) {

        Raw a80 = rA_80;
        P float b107 = ubyte(w40, 3u);
        P float y93 = mad(By, dB, -dy);
        P float n99 = mad(-dB, 1.0f, -h_hi(w5c));
        P float t106 = lmul(By, Ly);
        P float x92 = mad(Bx, dB, -dx);
        P float k100 = lmul(asfloat(0x3b808081u), b107);
        y93 = lmul(y93, y93);
        P float c102 = fmax_c(0.0f, n99);
        P float z91 = mad(Bz, dB, -dz);
        P float a108 = mad(h_lo(w44), 1.0f, -h_hi(w44));
        P float p101 = mad(k100, By, lpy);
        P float p103 = mad(k100, Bx, lpx);
        y93 = mad(x92, x92, y93);
        P float p105 = mad(k100, Bz, lpz);
        P float c92 = mad(Bx, -Lx, -t106);
        P float p99 = p101 - rp.y;
        P float f101 = mad(h_hi(w7c), d2, 0.0f);
        float a80w = raw_f(a80, L << 3u);
        P float p100 = p103 - rp.x;
        P float q103 = lmul(p99, p99);
        c102 = sat(mad(c102, h_lo(w5c), 0.0f));
        y93 = mad(z91, z91, y93);
        f101 = sat(mad(-f101, f101, 1.0f));
        c92 = sat(mad(-Bz, Lz, c92));
        p105 = p105 - rp.z;
        P float c91 = lmul(c102, c102);
        q103 = mad(p100, p100, q103);
        f101 = lmul(f101, f101);
        y93 = sqrt(y93);
        c102 = mad(c102, -2.0f, 3.0f);
        c91 = lmul(c91, a108);
        q103 = mad(p105, p105, q103);
        P float r104 = sat(mad(d2, h3c, w38));
        bool front = a80w >= -dB;
        c91 = mad(c91, c102, h_hi(w44));
        P float q102 = q103 + hh;
        c92 = sat(mad(c92, h_lo(r1c), h_hi(r1c)));
        P float m97 = mad(asfloat(0xbb808081u), b107, -dB);
        P float on = front ? 1.0f : 0.0f;
        c91 = sat(lmul(c91, y93));
        P float rq = rcp_c(q102);
        P float e108 = mad(-c92, c92, 3.0f);
        P float e102 = mad(c92, -c92, c92);
        P float s98 = lmul(on, str);
        e108 = mad(-c92, c92, e108);
        s98 = lmul(f101, s98);
        P float e101 = lmul(c92, c92);
        P float a90 = lmul(hh, rq);
        s98 = lmul(s98, r104);
        e101 = lmul(e101, e101);
        P float e104 = mad(c91, -2.0f, 3.0f);
        c91 = lmul(c91, c91);
        a90 = lmul(w58, a90);
        P float s92 = lmul(s98, c92);
        e102 = mad(e101, e108, e102);
        P float rn = rsqrt(q103);
        c91 = mad(-c91, e104, 1.0f);
        s92 = lmul(s92, e102);
        P float s104 = lmul(s92, c91);
        Ln.z = lmul(p105, rn);
        Ln.y = lmul(p99, rn);
        Ln.x = lmul(p100, rn);
        att = lmul(a90, s104);
        if (gobo != 0u) {

            P float b106 = mad(Bx, Lx, t106);
            P float g98 = lmul(Ay, Ly);
            P float g89 = lmul(Cy, Ly);
            P float hv = mad(h_hi(w70), 0.5f, 0.0f);
            P float hu = mad(h_lo(w70), 0.5f, 0.0f);
            b106 = mad(Bz, Lz, b106);
            g98 = mad(Ax, Lx, g98);
            g89 = mad(Cx, Lx, g89);
            g98 = mad(Az, Lz, g98);
            g89 = mad(Cz, Lz, g89);
            P float g88 = mad(h_hi(r28), b106, 0.0f);
            g89 = mad(h_lo(r28), g89, 0.0f);
            g98 = mad(g98, h_lo(r28), 0.0f);
            g88 = rcp_c(g88);
            g98 = lmul(g98, g88);
            g88 = lmul(g89, g88);
            P float gv = mad(-hv, g98, 0.5f);
            P float gu = mad(hu, g88, 0.5f);
            Texture2D<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_d, float2(gu, gv), 0.0f).xyz;
        }
        if (proj != 0u) {

            P float p88 = lmul(p99, Cy);
            P float p89 = lmul(Ay, p99);
            P float p98 = 1.0f + m97;
            p88 = mad(-p100, Cx, -p88);
            p89 = mad(-p100, Ax, -p89);
            P float p97 = sat(mad(h_lo(w50u), m97, 0.0f));
            p98 = rcp_c(p98);
            p88 = mad(-p105, Cz, p88);
            p89 = mad(-p105, Az, p89);
            P float pl = lmul(p97, lod);
            p88 = mad(p88, h_lo(w74), 0.0f);
            p89 = mad(p89, h_hi(w74), 0.0f);
            P float pu = mad(p88, p98, g78x);
            P float pv = mad(-p89, p98, g78y);
            Texture2D<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_c, float2(pu, pv), pl).xyz;
        }
    } else if (type == 2u) {

        P float hl = lmul(0.5f, hs_hi);
        P float Dy = mad(hs_hi, By, 0.0f);
        P float Dz = mad(hs_hi, Bz, 0.0f);
        P float Sy = mad(By, -hl, lpy);
        P float Sx = mad(Bx, -hl, lpx);
        P float Sz = mad(Bz, -hl, lpz);
        P float Dx = mad(hs_hi, Bx, 0.0f);
        P float qy = rp.y - Sy;
        P float qx = rp.x - Sx;
        P float qz = rp.z - Sz;
        qy = lmul(qy, Dy);
        qy = mad(qx, Dx, qy);
        P float dd = lmul(Dy, Dy);
        qy = mad(qz, Dz, qy);
        dd = mad(Dx, Dx, dd);
        dd = mad(Dz, Dz, dd);
        dd = rcp_c(dd);
        P float s = sat(lmul(qy, dd));
        Sy = mad(s, Dy, Sy);
        Sx = mad(s, Dx, Sx);
        Sz = mad(s, Dz, Sz);
        P float ty = Sy - rp.y;
        P float tx = Sx - rp.x;
        P float tz = Sz - rp.z;
        P float uy = lpy - Sy;
        P float ux = lpx - Sx;
        P float c2 = lmul(ty, ty);
        P float uz = lpz - Sz;
        c2 = mad(tx, tx, c2);
        c2 = mad(tz, tz, c2);
        d2c = c2;
        P float f100 = mad(c2, h_hi(w7c), 0.0f);
        P float r99 = rcp_c(c2);
        P float f101 = sat(mad(h3c, c2, w38));
        f100 = sat(mad(-f100, f100, 1.0f));
        P float rq = rsqrt(c2);
        f100 = lmul(f100, f100);
        P float a90 = lmul(hh, r99);
        P float s98 = lmul(f100, str);
        a90 = lmul(w58, a90);
        Ln.y = lmul(ty, rq);
        Ln.x = lmul(tx, rq);
        Ln.z = lmul(tz, rq);
        s98 = lmul(s98, f101);
        att = lmul(a90, s98);
        P float k = lmul(asfloat(0x3b808081u), ubyte(w30, 3u));
        ty = mad(k, uy, ty);
        tx = mad(k, ux, tx);
        tz = mad(k, uz, tz);
        P float gz = lmul(By, ty);
        P float gx = lmul(Cy, ty);
        P float gy = lmul(Ay, ty);
        gz = mad(Bx, tx, gz);
        gx = mad(Cx, tx, gx);
        gy = mad(Ax, tx, gy);
        gz = mad(Bz, tz, gz);
        gx = mad(Cz, tz, gx);
        gy = mad(-Az, tz, -gy);
        if (gobo != 0u) {
            TextureCube<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_b, float3(gx, gy, gz), 0.0f).xyz;
        }
        if (proj != 0u) {
            TextureCube<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_e, float3(gx, gy, gz), mad(40.0f, h_lo(r2c), 0.0f)).xyz;
        }
    } else if (type == 0u) {

        P float f91 = mad(h_hi(w7c), d2, 0.0f);
        P float f92 = sat(mad(d2, h3c, w38));
        P float bl = lmul(By, Ly);
        f91 = sat(mad(-f91, f91, 1.0f));
        bl = mad(Bx, Lx, bl);
        f91 = lmul(f91, f91);
        bl = mad(Bz, Lz, bl);
        f91 = lmul(f91, str);
        f91 = lmul(f91, f92);
        P float r92 = rcp_c(d2);
        P float a90 = lmul(r92, hh);
        P float ay = lmul(Ay, Ly);
        a90 = lmul(w58, a90);
        ay = mad(Ax, Lx, ay);
        att = lmul(a90, f91);
        P float cl = lmul(Cy, Ly);
        ay = mad(-Az, Lz, -ay);
        cl = mad(Cx, Lx, cl);
        cl = mad(Cz, Lz, cl);
        if (gobo != 0u) {
            TextureCube<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
            gc = gt.SampleLevel(samp_b, float3(cl, ay, bl), 0.0f).xyz;
        }
        if (proj != 0u) {
            TextureCube<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
            pc = pt.SampleLevel(samp_e, float3(cl, ay, bl), mad(40.0f, h_lo(r2c), 0.0f)).xyz;
        }
        Ln = float3(Lx, Ly, Lz);
    } else {

        att = 0.0f;
        if (dB < -0.0f) {
            P float a90 = lmul(Ay, dy);
            P float c100 = lmul(dy, Cy);
            P float e103 = mad(Cy, hs_hi, 0.0f);
            P float p106 = mad(hs_lo, -Ax, dx);
            P float p107 = mad(hs_lo, -Ay, dy);
            P float n99 = mad(-dx, Ax, -a90);
            c100 = mad(-dx, Cx, -c100);
            P float p108 = mad(hs_lo, -Az, dz);
            P float p109 = mad(Ax, hs_lo, dx);
            P float p110 = mad(Ay, hs_lo, dy);
            n99 = mad(-dz, Az, n99);
            c100 = mad(-dz, Cz, c100);
            P float p111 = mad(Az, hs_lo, dz);
            P float e90 = mad(Cx, hs_hi, 0.0f);
            P float e105 = mad(Cz, hs_hi, 0.0f);
            bool sa_ = 0.0f <= n99;
            P float q112 = mad(-c100, Cy, -dy);
            P float q114 = mad(-c100, Cx, -dx);
            P float q115 = mad(-c100, Cz, -dz);
            bool sc_ = 0.0f <= c100;
            P float sl = sa_ ? hs_lo : -hs_lo;
            p107 = mad(-Cy, hs_hi, p107);
            p110 = mad(Cy, hs_hi, p110);
            p106 = mad(-Cx, hs_hi, p106);
            p108 = mad(-Cz, hs_hi, p108);
            q112 = mad(-sl, Ay, q112);
            q114 = mad(-sl, Ax, q114);
            q115 = mad(-sl, Az, q115);
            e103 = mad(Ay, hs_lo, -e103);
            p109 = mad(Cx, hs_hi, p109);
            P float l116 = lmul(q112, q112);
            p111 = mad(Cz, hs_hi, p111);
            P float q118 = mad(-n99, Ay, -dy);
            P float sh_ = sc_ ? hs_hi : -hs_hi;
            P float q122 = mad(-n99, Ax, -dx);
            l116 = mad(q114, q114, l116);
            e90 = mad(Ax, hs_lo, -e90);
            e105 = mad(Az, hs_lo, -e105);
            P float p117 = e103 + dy;
            q118 = mad(-sh_, Cy, q118);
            l116 = mad(q115, q115, l116);
            P float l121 = lmul(p107, p107);
            P float l123 = lmul(p110, p110);
            P float q124 = mad(-n99, Az, -dz);
            P float p113 = e90 + dx;
            l116 = rsqrt(l116);
            P float l126 = lmul(p117, p117);
            q122 = mad(-sh_, Cx, q122);
            P float l125 = lmul(q118, q118);
            l121 = mad(p106, p106, l121);
            l123 = mad(p109, p109, l123);
            P float p120 = e105 + dz;
            l126 = mad(p113, p113, l126);
            q124 = mad(-sh_, Cz, q124);
            l125 = mad(q122, q122, l125);
            q112 = lmul(l116, q112);
            q114 = lmul(l116, q114);
            P float p93 = dy - e103;
            l121 = mad(p108, p108, l121);
            l125 = mad(q124, q124, l125);
            q112 = lmul(Ay, q112);
            q115 = lmul(l116, q115);
            l126 = mad(p120, p120, l126);
            l123 = mad(p111, p111, l123);
            P float p90 = dx - e90;
            q112 = mad(Ax, q114, q112);
            P float r114 = rsqrt(l121);
            P float l119 = lmul(p93, p93);
            P float p91 = dz - e105;
            q112 = mad(Az, q115, q112);
            P float r115 = rsqrt(l123);
            l119 = mad(p90, p90, l119);
            P float f101 = mad(h_hi(w7c), d2, 0.0f);
            P float t102 = 3.0f;
            P float c103 = sa_ ? -q112 : q112;
            P float r116 = rsqrt(l125);
            P float n105 = lmul(r114, p106);
            P float n108 = lmul(r114, p108);
            l119 = mad(p91, p91, l119);
            P float n107 = lmul(r114, p107);
            P float r92 = rsqrt(l126);
            P float n111 = lmul(r115, p111);
            P float n109 = lmul(r115, p109);
            P float n110 = lmul(r115, p110);
            f101 = sat(mad(-f101, f101, 1.0f));
            P float m112 = lmul(r116, q118);
            P float r115b = rsqrt(l119);
            P float m106 = lmul(r116, q122);
            P float m116 = lmul(r116, q124);
            P float n118 = lmul(r92, p120);
            P float n117 = lmul(r92, p117);
            P float n92 = lmul(r92, p113);
            m112 = lmul(m112, Cy);
            P float x113 = lmul(n118, n105);
            P float x114 = lmul(n117, n108);
            P float x119 = lmul(n111, n92);
            P float x120 = lmul(n92, n107);
            P float x122 = lmul(n110, n118);
            x113 = mad(n92, n108, -x113);
            x114 = mad(n118, n107, -x114);
            P float x118 = mad(n109, n118, -x119);
            x120 = mad(n117, n105, -x120);
            P float x119b = mad(n111, n117, -x122);
            P float l121b = lmul(x113, x113);
            P float x117 = lmul(n109, n117);
            P float l122 = lmul(x118, x118);
            P float n91 = lmul(r115b, p91);
            m112 = mad(Cx, m106, m112);
            l121b = mad(x114, x114, l121b);
            P float x92 = mad(n110, n92, -x117);
            l122 = mad(x119b, x119b, l122);
            P float n90 = lmul(r115b, p90);
            P float n93 = lmul(r115b, p93);
            P float x115 = lmul(n91, n109);
            m112 = mad(Cz, m116, m112);
            l121b = mad(x120, x120, l121b);
            l122 = mad(x92, x92, l122);
            P float x116 = lmul(n93, n111);
            P float x111 = mad(n90, n111, -x115);
            P float x117b = lmul(n90, n108);
            P float r106 = rsqrt(l121b);
            c103 = sat(mad(c103, h_lo(r1c), h_hi(r1c)));
            x116 = mad(n91, n110, -x116);
            P float l121c = lmul(x111, x111);
            P float x110 = lmul(n90, n110);
            P float r115c = rsqrt(l122);
            P float x122b = lmul(n91, n107);
            P float x91 = mad(n91, n105, -x117b);
            l121c = mad(x116, x116, l121c);
            P float x109 = mad(n93, n109, -x110);
            x113 = lmul(r106, x113);
            P float x108 = mad(n93, n108, -x122b);
            P float x93 = lmul(n93, n105);
            P float l105 = lmul(x91, x91);
            l121c = mad(x109, x109, l121c);
            P float y110 = lmul(r115c, x118);
            x114 = lmul(r106, x114);
            P float x90 = mad(n90, n107, -x93);
            l105 = mad(x108, x108, l105);
            P float r107 = rsqrt(l121c);
            P float y117 = lmul(r115c, x119b);
            P float d93 = lmul(x113, y110);
            P float y106 = lmul(r106, x120);
            l105 = mad(x90, x90, l105);
            P float y92 = lmul(r115c, x92);
            P float t102m = -2.0f * c103;
            t102 = t102m + t102;
            d93 = mad(x114, y117, d93);
            P float u101 = f101 * c103;
            P float r105 = rsqrt(l105);
            P float y111 = lmul(r107, x111);
            P float y116 = lmul(r107, x116);
            d93 = mad(y106, y92, d93);
            P float y107 = lmul(r107, x109);
            P float rr104 = sat(mad(d2, h3c, w38));
            y110 = lmul(y110, y111);
            m112 = sc_ ? -m112 : m112;
            P float pa = mad(asfloat(0xbb8edf71u), abs(d93), asfloat(0x3c9f7a3du));
            P float sa = 1.0f - abs(d93);
            P float y91 = lmul(r105, x91);
            y110 = mad(y117, y116, y110);
            P float y108 = lmul(r105, x108);
            pa = mad(pa, abs(d93), asfloat(0xbd38da84u));
            P float y90 = lmul(r105, x90);
            y111 = lmul(y111, y91);
            y110 = mad(y92, y107, y110);
            y91 = lmul(y91, x113);
            pa = mad(pa, abs(d93), asfloat(0x3db42b3cu));
            P float q92 = sqrt(sa);
            y111 = mad(y116, y108, y111);
            P float pb = mad(asfloat(0xbb8edf71u), abs(y110), asfloat(0x3c9f7a3du));
            y91 = mad(y108, x114, y91);
            pa = mad(pa, abs(d93), asfloat(0xbe5bae85u));
            P float s98 = lmul(rr104, str);
            y111 = mad(y107, y90, y111);
            pb = mad(pb, abs(y110), asfloat(0xbd38da84u));
            y91 = mad(y90, y106, y91);
            pa = mad(pa, abs(d93), asfloat(0x3fc90fdbu));
            bool n93_ = -0.0f > d93;
            P float pc_ = mad(asfloat(0xbb8edf71u), abs(y111), asfloat(0x3c9f7a3du));
            pb = mad(pb, abs(y110), asfloat(0x3db42b3cu));
            P float pd = mad(asfloat(0xbb8edf71u), abs(y91), asfloat(0x3c9f7a3du));
            P float aa = lmul(pa, q92);
            P float ab = mad(-pa, q92, asfloat(0x40490fdbu));
            pc_ = mad(pc_, abs(y111), asfloat(0xbd38da84u));
            P float sb = 1.0f - abs(y110);
            pb = mad(pb, abs(y110), asfloat(0xbe5bae85u));
            P float sc = 1.0f - abs(y111);
            pd = mad(pd, abs(y91), asfloat(0xbd38da84u));
            pc_ = mad(pc_, abs(y111), asfloat(0x3db42b3cu));
            sb = sqrt(sb);
            pb = mad(pb, abs(y110), asfloat(0x3fc90fdbu));
            P float sd = 1.0f - abs(y91);
            pd = mad(pd, abs(y91), asfloat(0x3db42b3cu));
            pc_ = mad(pc_, abs(y111), asfloat(0xbe5bae85u));
            sc = sqrt(sc);
            P float ang0 = n93_ ? aa : ab;
            bool n110_ = -0.0f > y110;
            pd = mad(pd, abs(y91), asfloat(0xbe5bae85u));
            P float pc2 = mad(pc_, abs(y111), asfloat(0x3fc90fdbu));
            P float ba = lmul(pb, sb);
            P float bb = mad(-pb, sb, asfloat(0x40490fdbu));
            sd = sqrt(sd);
            m112 = sat(mad(m112, h_lo(r28), h_hi(r28)));
            pd = mad(pd, abs(y91), asfloat(0x3fc90fdbu));
            P float ca = lmul(pc2, sc);
            P float ang1 = n110_ ? ba : bb;
            ang0 = asfloat(0xc0c90fdbu) + ang0;
            P float cb = mad(-pc2, sc, asfloat(0x40490fdbu));
            bool n111_ = -0.0f > y111;
            P float t115 = mad(m112, -2.0f, 3.0f);
            u101 = u101 * m112;
            P float sum = ang0 + ang1;
            P float t92 = lmul(s98, t102);
            P float ang2 = n111_ ? ca : cb;
            P float da = lmul(pd, sd);
            P float db = mad(-pd, sd, asfloat(0x40490fdbu));
            bool n91_ = -0.0f > y91;
            P float u98 = u101 * u101;
            sum = sum + ang2;
            t92 = lmul(t92, t115);
            P float ang3 = n91_ ? da : db;
            sum = sum + ang3;
            P float t91 = lmul(t92, u98);
            sum = fmax_c(0.0f, sum);
            t91 = lmul(w58, t91);
            att = lmul(t91, sum);
            if (gobo != 0u) {
                P float g91 = 1.0f - dB;
                P float g92 = mad(c100, h_hi(w50u), 0.0f);
                P float g93 = mad(n99, h_lo(w50u), 0.0f);
                g91 = rcp_c(g91) * 0.5f;
                g92 = mad(g92, h_lo(w70), 0.0f);
                g93 = mad(g93, h_hi(w70), 0.0f);
                g92 = mad(g92, g91, 0.5f);
                g91 = mad(-g93, g91, 0.5f);
                Texture2D<float4> gt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(gobo))];
                gc = gt.SampleLevel(samp_b, float2(g92, g91), 0.0f).xyz;
            }
            if (proj != 0u) {
                P float g91 = 1.0f - dB;
                P float g93 = lmul(-0.5f, dB);
                P float g92 = mad(h_hi(w50u), 1.0f, h_lo(w50u));
                P float g97 = mad(c100, h_lo(w74), 0.0f);
                g91 = rcp_c(g91);
                P float g98 = mad(n99, h_hi(w74), 0.0f);
                g92 = sat(lmul(g93, g92));
                P float pu = mad(g97, g91, g78x);
                P float pv = mad(-g98, g91, g78y);
                P float pl = lmul(g92, lod);
                Texture2D<float4> pt = ResourceDescriptorHeap[NonUniformResourceIndex(heap_index(proj))];
                pc = pt.SampleLevel(samp_c, float2(pu, pv), pl).xyz;
            }
        }
        Ln = float3(Lx, Ly, Lz);
    }

    Raw a240 = rA_240;
    uint w34 = raw_u(a200, base + 0x34u);
    uint w54u = raw_u(a200, base + 0x54u);
    uint w64 = raw_u(a200, base + 0x64u);
    P float pxm = -1.0f + pc.x;
    P float pym = -1.0f + pc.y;
    P float pzm = -1.0f + pc.z;
    P float kp = lmul(asfloat(0x3b808081u), float((w54u >> 9u) & 0xffu));
    P float3 pw = float3(mad(kp, pxm, 1.0f), mad(kp, pym, 1.0f), mad(kp, pzm, 1.0f));
    uint ci = (raw_u(a200, b16) & 0x1ffu) << 4u;
    float4 c4 = float4(raw_kf(a240, ci), raw_kf(a240, ci + 4u), raw_kf(a240, ci + 8u), raw_kf(a240, ci + 12u));
    P float3 col = float3(lmul(c4.x, c4.w), lmul(c4.y, c4.w), lmul(c4.z, c4.w));
    if (gobo != 0u) {
        uint tint = w40 & 0xffffffu;
        if (tint != 0u) {
            P float o = 1.0f - gc.y;
            P float tz = sat(mad(asfloat(0x3b808081u), float((tint >> 16u) & 0xffu), o));
            P float tx = sat(mad(asfloat(0x3b808081u), float(tint & 0xffu), o));
            P float ty = sat(mad(asfloat(0x3b808081u), float((tint >> 8u) & 0xffu), o));
            gc = float3(lmul(tx, gc.x), lmul(ty, gc.x), lmul(tz, gc.x));
        }
        P float gt = sat(mad(h_lo(w34), d2c, asfloat(w64)));
        P float ogx = 1.0f - gc.x;
        P float ogy = 1.0f - gc.y;
        P float ogz = 1.0f - gc.z;
        gc = float3(mad(gt, ogx, gc.x), mad(gt, ogy, gc.y), mad(gt, ogz, gc.z));
        col = float3(lmul(gc.x, col.x), lmul(gc.y, col.y), lmul(gc.z, col.z));
    }
    bool b18 = ((raw_u(a200, b16 + 8u) >> 18u) & 1u) == 1u;
    bool wet = 0.0f < dep;
    P float pl = dl;
    if (wet) {
        P float q = max(asfloat(0x38d1b717u), Lz);
        q = rcp_c(q);
        q = lmul(q, dep);
        q = max(asfloat(0x3dcccccdu), q);
        pl = fmin_c(q, pl);
    }
    P float trx = 1.0f, try_ = 1.0f, trz = 1.0f;
    if (wet || b18) {
        P float a = lmul(ek.x, pl);
        P float b = lmul(ek.y, pl);
        P float c = lmul(ek.z, pl);
        trx = exp2(a);
        try_ = exp2(b);
        trz = exp2(c);
    }
    if (wet != b18) {
        P float sg = b18 ? -1.0f : 1.0f;
        P float c = lmul(sg, Lz);
        c = fmax_c(0.0f, c);
        if (b18) {
            P float c2 = lmul(c, c);
            c = lmul(c2, c);
        } else {
            c = 1.0f - c;
            P float c2 = lmul(c, c);
            c2 = lmul(c2, c2);
            c = lmul(c2, c);
            c = mad(c, asfloat(0xbf7ae148u), asfloat(0x3f7ae148u));
        }
        trx = lmul(c, trx);
        try_ = lmul(c, try_);
        trz = lmul(c, trz);
    }
    P float cv = lmul(-K.view.y, Ln.y);
    P float tcx = lmul(trx, col.x);
    P float tcy = lmul(try_, col.y);
    P float tcz = lmul(trz, col.z);
    cv = mad(-K.view.x, Ln.x, cv);
    P float kg = float((w34 >> 25u) & 0xffu);
    P float tpx = lmul(tcx, pw.x);
    P float tpy = lmul(tcy, pw.y);
    P float tpz = lmul(tcz, pw.z);
    P float cs = mad(-Ln.z, -K.view.z, -cv);
    P float k100 = lmul(asfloat(0x3c010204u), kg);
    P float fx = proj != 0u ? tpx : tcx;
    P float fy = proj != 0u ? tpy : tcy;
    P float fz = proj != 0u ? tpz : tcz;
    if (0.0f < att) {
        P float g = mad(phk, -k100, phk);
        P float m2 = lmul(-2.0f, cs);
        P float hz = lmul(fz, att);
        P float q = mad(g, g, 1.0f);
        q = mad(m2, g, q);
        P float og = mad(-g, g, 1.0f);
        q = log2(q);
        P float hy = lmul(fy, att);
        q = lmul(1.5f, q);
        q = exp2(q);
        q = rcp_c(q);
        og = lmul(og, q);
        P float hx = lmul(fx, att);
        og = lmul(asfloat(0x3da2f983u), og);
        acc.x = mad(hx, og, acc.x);
        acc.y = mad(hy, og, acc.y);
        acc.z = mad(hz, og, acc.z);
    }
}

int slice_of(float t)
{
    Raw a180 = rA_180;
    float d240 = raw_kf(a180, 0x240u), d250 = raw_kf(a180, 0x250u), d254 = raw_kf(a180, 0x254u);
    P float r = rcp_c(d240);
    P float k = lmul(asfloat(0x42880000u), d250);
    P float x = sat(lmul(t, r));
    x = mad(x, d254, 1.0f);
    x = log2(x);
    x = lmul(k, x);
    return int(x);
}

void store_slices(int lo, int hi1, float3 sumS, float3 sumT, uint count, uint fx, uint fy)
{
    int top = min(hi1 + 1, 67);
    if (lo > top) return;
    P float r = rcp_c(float(count));
    P float3 aS = float3(lmul(sumS.x, r), lmul(sumS.y, r), lmul(sumS.z, r));
    P float3 aT = float3(lmul(sumT.x, r), lmul(sumT.y, r), lmul(sumT.z, r));
    RWTexture3D<float4> v120 = ResourceDescriptorHeap[sB_120];
    RWTexture3D<float4> v140 = ResourceDescriptorHeap[sB_140];
    int z = lo;
    for (;;) {
        v120[uint3(fx, fy, uint(z))] = float4(aS, 0.0f);
        v140[uint3(fx, fy, uint(z))] = float4(aT, 0.0f);
        if (z >= top) break;
        z++;
    }
}

void run_copy(bool inc, uint lx, uint ly)
{
    if (!meet_any(inc)) return;

    if (inc) InterlockedMax(g_lds0, (f16_bits(K.dist) << 16u) | (ly << 8u) | lx);
    GroupMemoryBarrierWithGroupSync();
    uint best = g_lds0;
    bool chosen = inc && lx == (best & 0xffu) && ly == ((best >> 8u) & 0xffu);

    Cbv b1c0 = cB_1c0;
    Cbv b1a0 = cB_1a0;
    Raw a180 = rA_180;
    Raw a1e0 = rA_1e0;
    float3 cam = float3(cbv_f(b1c0, 0xc0u), cbv_f(b1c0, 0xc4u), cbv_f(b1c0, 0xc8u));

    P float3 T = 1.0f;
    P float3 S = 0.0f;
    bool alive = inc;
    bool exited = false;
    P float a0x = 0.0f, e1x = 0.0f;

    for (uint i = 0u; i < 8u; i++) {
        P float a0 = 0.0f, a1 = 0.0f, e0 = 0.0f, seg = 0.0f;
        if (alive) {
            P float x0 = lmul(1.25f, float(int(i)));
            P float x1 = lmul(1.25f, float(int(i + 1u)));
            x0 = exp2(x0);
            x1 = exp2(x1);
            e0 = -1.0f + x0;
            P float e1 = -1.0f + x1;
            a0 = lmul(asfloat(0x3e7851ebu), e0);
            a1 = lmul(asfloat(0x3e7851ebu), e1);
            seg = fmin_c(a1, K.dist);
            seg = i == 7u ? K.dist : seg;
            seg = mad(asfloat(0xbe7851ebu), e0, seg);
            tt = mad(seg, K.dither, a0);
            a0x = a0;
            e1x = e1;
            if (tt > K.dist) { alive = false; exited = true; }
        }
        if (alive && T.x == 0.0f && T.y == 0.0f && T.z == 0.0f) { alive = false; exited = true; }
        if (!meet_any(alive)) break;

        P float3 sc = 0.0f;
        P float3 sun = 0.0f;
        P float3 amb = 0.0f;
        P float maxd = 0.0f;
        bool inr = false;
        uint lo = 0u, hi = 0u, c13 = 0u;
        if (alive) {
            rp = float3(lmul(tt, K.ray.x), lmul(tt, K.ray.y), lmul(tt, K.ray.z));
            P float wz = mad(tt, K.ray.z, -cam.z);
            P float wx = mad(tt, K.ray.x, -cam.x);
            P float wy = mad(tt, K.ray.y, -cam.y);
            P float v71 = K.level - wz;
            dep = fmax_c(0.0f, v71);
            P float fog = 1.0f;
            if (K.fog) {
                fog = lmul(K.s58, dep);
                fog = min(1.0f, fog);
                fog = mad(fog, K.s59, 1.0f);
            }
            P float ox = wx - K.b170.x;
            P float oy = wy - K.b170.y;
            P float k65 = lmul(K.s60, fog);
            P float qx = lmul(K.b170.z, ox);
            P float qy = lmul(K.b170.z, oy);
            sc = float3(lmul(k65, K.sc_a.x), lmul(k65, K.sc_a.y), lmul(k65, K.sc_a.z));
            P float m66 = mad(qx, 2.0f, -1.0f);
            P float m67 = mad(qy, 2.0f, -1.0f);
            P float e74 = 1.0f - abs(m66);
            P float e75 = 1.0f - abs(m67);
            ext = float3(lmul(k65, K.ex_a.x), lmul(k65, K.ex_a.y), lmul(k65, K.ex_a.z));
            e74 = sat(fmin_c(e74, e75) * 4.0f);
            P float v73 = 0.0f, v75 = 0.0f;
            if (0.0f < e74) {
                Texture2D<float4> te0 = ResourceDescriptorHeap[sB_e0];
                float2 m = te0.SampleLevel(samp_d, float2(qx, qy), 0.0f).xy;
                P float k68 = lmul(asfloat(0x404c0000u), e74);
                v73 = lmul(m.x, e74);
                v75 = lmul(k68, m.y);
            }
            P float r68 = rcp_c(v75);
            P float d72 = dep - v75;
            P float bz = K.sc_b.z - sc.z;
            P float bw = K.ex_b.z - ext.z;
            r68 = lmul(d72, r68);
            r68 = sat(lmul(1.5f, r68));
            v73 = mad(-r68, v73, v73);
            P float bx = K.sc_b.x - sc.x;
            P float bl = sat(lmul(v73, K.sc_k));
            P float by = K.sc_b.y - sc.y;
            sc.z = mad(bl, bz, sc.z);
            sc.y = mad(bl, by, sc.y);
            sc.x = mad(bl, bx, sc.x);
            P float ex_ = K.ex_b.x - ext.x;
            P float ey_ = K.ex_b.y - ext.y;
            ext.z = mad(bl, bw, ext.z);
            P float mx3 = fmax_c(fmax_c(sc.x, sc.y), sc.z);
            ext.x = mad(bl, ex_, ext.x);
            ext.y = mad(bl, ey_, ext.y);
            P float h = sat(lmul(K.s40, mx3));
            h = lmul(h, h);
            P float phx = mad(h, K.ph_da, K.ph_a);
            P float phy = mad(h, K.ph_db, K.ph_b);
            P float phz = mad(h, K.ph_dc, K.ph_c);
            phk = mad(K.g750, -h, K.g750);

            P float sh = 0.0f;
            if (K.f3c) {
                P float tx = trunc(lmul(asfloat(0x3d000000u), wx));
                P float ty = trunc(lmul(asfloat(0x3d000000u), wy));
                float4 cd0 = float4(cbv_f(b1c0, 0xd0u), cbv_f(b1c0, 0xd4u), cbv_f(b1c0, 0xd8u), cbv_f(b1c0, 0xdcu));
                uint cdc = asuint(cd0.w);
                P float lox = float(int(cdc << 16u) >> 16);
                P float loy = float(int(cdc) >> 16);
                P float sx = wx - cd0.x;
                P float sy = wy - cd0.y;
                sx = mad(asfloat(0xc2000000u), tx, sx);
                tx = tx - lox;
                P float sz = wz - cd0.z;
                sy = mad(asfloat(0xc2000000u), ty, sy);
                ty = ty - loy;
                sx = mad(asfloat(0x42000000u), tx, sx);
                sy = mad(asfloat(0x42000000u), ty, sy);
                float4 m210 = float4(cbv_f(b1a0, 0x210u), cbv_f(b1a0, 0x214u), cbv_f(b1a0, 0x218u), cbv_f(b1a0, 0x21cu));
                float4 m220 = float4(cbv_f(b1a0, 0x220u), cbv_f(b1a0, 0x224u), cbv_f(b1a0, 0x228u), cbv_f(b1a0, 0x22cu));
                P float cu = lmul(m210.x, sx);
                P float cv = lmul(m220.x, sx);
                P float cw = lmul(K.a230.x, sx);
                cu = mad(m210.y, sy, cu);
                cv = mad(m220.y, sy, cv);
                cw = mad(K.a230.y, sy, cw);
                cu = mad(m210.z, sz, cu);
                cv = mad(m220.z, sz, cv);
                cw = mad(K.a230.z, sz, cw);
                cu = m210.w + cu;
                cv = m220.w + cv;
                cw = K.a230.w + cw;
                P float ux = mad(cu, 2.0f, -1.0f);
                P float uy = mad(cv, 2.0f, -1.0f);
                float3 cs3 = 0.0f;
                P float cf = 1.0f;
                if (abs(ux) <= 1.0f && abs(uy) <= 1.0f) {
                    Texture2D<float4> t680 = ResourceDescriptorHeap[sA_680];
                    cs3 = t680.SampleLevel(samp_b, float2(cu, cv), 1.0f).xyz;
                    cf = fmax_c(abs(ux), abs(uy));
                    cf = cf + asfloat(0xbf666666u);
                    cf = sat(lmul(10.0f, cf));
                }
                P float cl = mad(cs3.y, cw, -cs3.x);
                cl = fmax_c(0.0f, cl);
                cl = fmin_c(cs3.z, cl);
                cl = lmul(asfloat(0xbfb8aa3bu), cl);
                cl = exp2(cl);
                float a244 = raw_kf(a180, 0x244u), a248 = raw_kf(a180, 0x248u);
                cl = sat(cl + a248);
                P float d87 = a244 - cl;
                float4 m00 = float4(cbv_f(b1a0, 0x0u), cbv_f(b1a0, 0x4u), cbv_f(b1a0, 0x8u), 0.0f);
                float4 m10 = float4(cbv_f(b1a0, 0x10u), cbv_f(b1a0, 0x14u), cbv_f(b1a0, 0x18u), 0.0f);
                P float px = lmul(m00.x, sx);
                P float py = lmul(m00.y, sx);
                P float pz = lmul(m00.z, sx);
                px = mad(m10.x, sy, px);
                py = mad(m10.y, sy, py);
                pz = mad(m10.z, sy, pz);
                px = mad(K.a20.x, sz, px);
                py = mad(K.a20.y, sz, py);
                cl = mad(d87, cf, cl);
                pz = mad(K.a20.z, sz, pz);
                bool depthc = K.fc8 && K.f1c4;
                bool fade_on = K.fc8 ? K.f88 : true;
                P float cx[4], cy[4], cz[4], cr[4];
                [unroll] for (uint c = 0u; c < 4u; c++) {
                    uint o = c << 4u;
                    float3 scl = float3(cbv_f(b1a0, 0x90u + o), cbv_f(b1a0, 0x94u + o), cbv_f(b1a0, 0x98u + o));
                    float3 off = float3(cbv_f(b1a0, 0xd0u + o), cbv_f(b1a0, 0xd4u + o), cbv_f(b1a0, 0xd8u + o));
                    cx[c] = mad(scl.x, px, off.x);
                    cy[c] = mad(scl.y, py, off.y);
                    cz[c] = mad(scl.z, pz, off.z);
                    cr[c] = fmax_c(abs(cx[c]), abs(cy[c]));
                    if (depthc) {
                        P float e = -0.5f + cz[c];
                        e = abs(e) + asfloat(0xbecccccdu);
                        e = fmax_c(0.0f, e);
                        e = lmul(asfloat(0x40a00001u), e);
                        cr[c] = fmax_c(e, cr[c]);
                    }
                }
                uint bits = 8u;
                if (K.s83 > cr[0]) bits = raw_ku(a1e0, 0x52cu) == 0x3f800000u ? 9u : 8u;
                bits = K.s83 > cr[1] ? (bits | 2u) : bits;
                bits = K.s83 > cr[2] ? (bits | 4u) : bits;
                int ci = int(firstbitlow(bits));
                bool c1 = ci == 1, c2 = ci == 2, c3 = ci == 3;
                P float yy = c1 ? cy[1] : cy[0];
                P float xx = c1 ? cx[1] : cx[0];
                P float fc = float(ci);
                P float zz = c1 ? cz[1] : cz[0];
                yy = c2 ? cy[2] : yy;
                xx = c2 ? cx[2] : xx;
                P float fc5 = 0.5f + fc;
                zz = c2 ? cz[2] : zz;
                yy = c3 ? cy[3] : yy;
                xx = c3 ? cx[3] : xx;
                zz = c3 ? cz[3] : zz;
                yy = fc5 + yy;
                xx = 0.5f + xx;
                P float vv = lmul(0.25f, yy);
                P float fade = 0.0f;
                if (fade_on) {
                    bool sel = !K.fc8 ? K.casc3 : K.f3c3;
                    P float m = fmin_c(fmin_c(cr[0], cr[1]), cr[2]);
                    m = min(1.0f, m);
                    P float m3 = fmin_c(m, cr[3]);
                    m = sel ? m : m3;
                    m = sat(mad(m, asfloat(0x41855556u), asfloat(0xc0e00000u)));
                    fade = lmul(m, m);
                }
                P float shv = 1.0f;
                if (1.0f > fade) {
                    P float f01 = lmul(asfloat(0x3dcccccdu), fc);
                    P float w71 = fmax_c(0.0f, v71);
                    P float f005 = lmul(asfloat(0x3d4ccccdu), fc);
                    P float bias = w71 < f01 ? f005 : 0.0f;
                    float bw = cbv_f(b1a0, (((uint(ci) + 9u) * 16u) + 8u) & 0xfffffffcu);
                    zz = mad(-bias, bw, zz);
                    Texture2D<float4> t80 = ResourceDescriptorHeap[sB_80];
                    shv = t80.SampleCmpLevelZero(samp_f, float2(xx, vv), zz);
                    P float om = 1.0f - shv;
                    shv = mad(om, fade, shv);
                }
                sh = lmul(shv, cl);
            }

            P float sz4 = max(asfloat(0x38d1b717u), K.sun_dir.z);
            P float v84c = sat(lmul(K.s41, mx3));
            P float3 cau = 1.0f;
            sz4 = rcp_c(sz4);
            P float plen = lmul(dep, sz4);
            P float fd = tt + asfloat(0xc1c80000u);
            fd = sat(lmul(asfloat(0x3d23d70au), fd));
            fd = fmax_c(fd, v84c);
            if (1.0f > fd) {
                P float ox2 = lmul(K.sun_dir.x, plen);
                P float oy2 = lmul(K.sun_dir.y, plen);
                P float kk = lmul(K.c760.z, plen);
                if (K.f778) {
                    P float q = lmul(K.s778, plen);
                    q = max(asfloat(0x38d1b717u), q);
                    q = rcp_c(q);
                    kk = q + kk;
                }
                P float km = kk + -1.0f;
                P float c83 = lmul(K.wave_k, km);
                P float c85 = mad(K.wave_k, km, 1.0f);
                if (0.0f < c85) {
                    P float lv = lmul(K.s794, tt);
                    P float l2 = mad(asfloat(0x43fa0000u), v84c, 1.0f);
                    P float cy2 = K.s86 + wy;
                    P float cx2 = K.s86 + wx;
                    int li = int(lv);
                    l2 = lmul(l2, plen);
                    cy2 = cy2 + oy2;
                    cx2 = cx2 + ox2;
                    li = li + 1;
                    l2 = mad(l2, K.c760.w, 1.0f);
                    P float u82 = mad(K.c760.y, cy2, K.j51);
                    P float u84 = mad(K.c760.y, cx2, K.j49);
                    P float flv = float(li);
                    l2 = log2(l2);
                    P float u69 = mad(K.c760.y, cx2, K.j50);
                    P float u70 = mad(K.c760.y, cy2, K.j53);
                    flv = log2(flv);
                    flv = fmax_c(flv, l2);
                    Texture2D<float4> t8e0 = ResourceDescriptorHeap[sA_8e0];
                    float3 ca = t8e0.SampleLevel(samp_e, float2(u69, u70), flv).xyz;
                    float3 cb = t8e0.SampleLevel(samp_e, float2(u84, u82), flv).xyz;
                    P float dxa = ca.x - cb.x;
                    P float dya = ca.y - cb.y;
                    P float dza = ca.z - cb.z;
                    P float w80 = sat(mad(K.wave_k, c83, 1.0f));
                    P float qx2 = mad(dxa, K.s46, cb.x);
                    P float qy2 = mad(dya, K.s46, cb.y);
                    P float qz2 = mad(dza, K.s46, cb.z);
                    P float n82 = mad(-K.s75c, qx2, 1.0f);
                    P float m75 = lmul(K.s75c, qx2);
                    P float n69 = mad(-K.s75c, qy2, 1.0f);
                    P float m78 = lmul(K.s75c, qy2);
                    P float n70 = mad(-K.s75c, qz2, 1.0f);
                    P float m79 = lmul(K.s75c, qz2);
                    m75 = mad(n82, w80, m75);
                    n82 = mad(-n82, w80, n82);
                    m78 = mad(n69, w80, m78);
                    n69 = mad(-n69, w80, n69);
                    m79 = mad(n70, w80, m79);
                    n70 = mad(-n70, w80, n70);
                    m75 = mad(n82, fd, m75);
                    m78 = mad(n69, fd, m78);
                    m79 = mad(n70, fd, m79);
                    cau = float3(m75, m78, m79);
                }
            }

            ek = float3(lmul(asfloat(0xbfb8aa3bu), ext.x), lmul(asfloat(0xbfb8aa3bu), ext.y), lmul(asfloat(0xbfb8aa3bu), ext.z));
            P float pr = lmul(K.sun_r, phx);
            P float pg = lmul(K.sun_g, phy);
            P float a80 = lmul(ek.x, plen);
            P float a82 = lmul(ek.y, plen);
            P float a77 = lmul(ek.z, plen);
            P float pb = lmul(K.sun_b, phz);
            P float f83 = sat(lmul(asfloat(0x3b800000u), tt));
            pr = lmul(pr, sh);
            pg = lmul(pg, sh);
            a80 = exp2(a80);
            pb = lmul(pb, sh);
            P float s76 = sat((f83 + -0.5f) * 2.0f);
            pr = lmul(pr, cau.x);
            pg = lmul(pg, cau.y);
            a82 = exp2(a82);
            P float pb2 = lmul(pb, cau.z);
            P float s78 = mad(s76, -2.0f, 3.0f);
            P float s79 = lmul(s76, s76);
            a77 = exp2(a77);
            sun = float3(lmul(pr, a80), lmul(pg, a82), lmul(pb2, a77));
            P float sm = lmul(s79, s78);

            P float ar = 0.0f, ag = 0.0f, ab = 0.0f;
            if (1.0f > sm) {
                Raw a120 = rA_120;
                P float om = 1.0f - sm;
                float a400 = raw_kf(a180, 0x400u), a404 = raw_kf(a180, 0x404u);
                float a120_0 = raw_kf(a120, 0x0u);
                P float w = mad(a404, tt, 1.0f);
                w = log2(w);
                w = lmul(a400, w);
                w = fmax_c(0.0f, w);
                Texture3D<float4> t800 = ResourceDescriptorHeap[sA_800];
                float3 s3 = t800.SampleLevel(samp_b, float3(K.u, K.v, w), 0.0f).xyz;
                P float r = lmul(asfloat(0x3f62dfcfu), s3.x);
                P float g = lmul(asfloat(0x3f62dfcfu), s3.y);
                P float b = lmul(asfloat(0x3f62dfcfu), s3.z);
                r = fmax_c(0.0f, r);
                g = fmax_c(0.0f, g);
                b = fmax_c(0.0f, b);
                r = lmul(r, om);
                g = lmul(g, om);
                b = lmul(b, om);
                ar = lmul(a120_0, r);
                ag = lmul(a120_0, g);
                ab = lmul(a120_0, b);
            }
            if (K.below && 0.0f < sm) {
                Raw a120 = rA_120;
                P float ws = lmul(asfloat(0x3f62dfcfu), sm);
                float a7cc = raw_kf(a180, 0x7ccu), a7d0 = raw_kf(a180, 0x7d0u);
                float a120_8 = raw_kf(a120, 0x8u);
                Texture2DArray<float4> t4e0 = ResourceDescriptorHeap[sA_4e0];
                float3 s3 = t4e0.SampleLevel(samp_b, float3(a7cc, a7d0, 0.0f), 0.0f).xyz;
                P float e = lmul(asfloat(0xbfb8aa3bu), dep);
                P float eb = lmul(e, ext.z);
                P float eg = lmul(e, ext.y);
                P float er = lmul(e, ext.x);
                eb = exp2(eb);
                er = exp2(er);
                eg = exp2(eg);
                P float sb_ = lmul(ws, s3.z);
                P float sg = lmul(ws, s3.y);
                P float sr = lmul(ws, s3.x);
                sg = lmul(a120_8, sg);
                sr = lmul(a120_8, sr);
                sb_ = lmul(a120_8, sb_);
                ag = mad(sg, eg, ag);
                ar = mad(sr, er, ar);
                ab = mad(sb_, eb, ab);
            }

            Buffer<float4> tc0 = ResourceDescriptorHeap[sA_c0];
            P float ib = lmul(asfloat(0x3ea2f983u), ab);
            P float ir = lmul(asfloat(0x3ea2f983u), ar);
            P float ig = lmul(asfloat(0x3ea2f983u), ag);
            amb = float3(lmul(K.amb, ir), lmul(K.amb, ig), lmul(K.amb, ib));
            maxd = h_lo(asuint(tc0.Load(1024).x));
            acc = 0.0f;
            inr = tt <= maxd;
            if (inr) {
                Raw b40 = rB_40;
                P float f = rcp_c(maxd);
                f = sat(lmul(tt, f));
                f = lmul(asfloat(0x44800000u), f);
                uint k = min(uint(f), 0x3ffu);
                float2 lh = tc0.Load(int(k)).xy;
                lo = asuint(lh.x);
                hi = asuint(lh.y);
                uint d518 = raw_ku(a1e0, 0x518u), d514 = raw_ku(a1e0, 0x514u), d510 = raw_ku(a1e0, 0x510u);
                float b44 = raw_kf(b40, 0x44u), b48 = raw_kf(b40, 0x48u), b34 = raw_kf(b40, 0x34u);
                uint qy = udiv_c(uint(lmul(b48, K.v)), d518);
                uint qx = udiv_c(uint(lmul(b44, K.u)), d518);
                uint y83 = d514 * qy;
                Texture2D<float4> t5a0 = ResourceDescriptorHeap[sA_5a0];
                float zf = t5a0.Load(int3(qx, qy, 0)).y;
                uint x85 = (d514 * qx) * d510;
                P float zr = med3(zf, b34, maxd);
                zr = rcp_c(zr);
                zr = sat(lmul(tt, zr));
                zr = lmul(float(d514), zr);
                uint zi = min(uint(zr), d514 - 1u);
                uint cidx = y83 + zi + x85;
                c13 = cidx * 13u;
            }
            amb_s = amb;
            sun_s = sun;
            sc_s = sc;
            seg_s = seg;
        }

        uint2 mm = meet_minmax(inr, lo, hi);
        uint mn = mm.x, mx = mm.y;
        uint minw = mn >> 5u, maxw = mx >> 5u;
        uint w0 = 0u;
        bool lw = false;
        if (inr) {
            Buffer<float4> t2c0 = ResourceDescriptorHeap[sA_2c0];
            w0 = asuint(t2c0.Load(int(min(c13, MAX_ELEMENT))).x);
            lw = minw <= maxw && w0 != 0u;
        }

        if (lw) {
            uint s71 = (1u - mn) + mx;
            uint w = minw;
            for (;;) {
                uint my = 0u;
                if ((w0 & (1u << (w & 31u))) != 0u) {
                    Buffer<float4> t2c0 = ResourceDescriptorHeap[sA_2c0];
                    my = asuint(t2c0.Load(int(min(w + c13 + 1u, MAX_ELEMENT))).x);
                }
                uint s95 = w << 5u;
                int lo5 = clamp(int(mn - s95), 0, 31);
                int n = min(int(s71), 32 - lo5);
                uint mask = n != 32 ? (((1u << (uint(n) & 31u)) - 1u) << (uint(lo5) & 31u)) : 0xffffffffu;
                uint bits = mask & my;
                while (bits != 0u) {
                    uint b = firstbitlow(bits);
                    light_one(b + s95);
                    bits ^= 1u << b;
                }
                if (w == maxw) break;
                w++;
            }
        }

        P float3 Sn = 0.0f, Tn = 0.0f;
        if (alive) {
            P float k57 = lmul(asfloat(0xbfb8aa3bu), seg_s);
            P float lx_ = amb_s.x + sun_s.x;
            P float ly_ = amb_s.y + sun_s.y;
            P float lz_ = amb_s.z + sun_s.z;
            P float x64 = lmul(k57, ext.x);
            P float x68 = lmul(k57, ext.y);
            P float x57 = lmul(k57, ext.z);
            lx_ = lx_ + acc.x;
            ly_ = ly_ + acc.y;
            x64 = exp2(x64);
            P float m65 = max(asfloat(0x358637bdu), ext.z);
            P float m66 = max(asfloat(0x358637bdu), ext.x);
            P float m67 = max(asfloat(0x358637bdu), ext.y);
            lz_ = lz_ + acc.z;
            x68 = exp2(x68);
            lx_ = lmul(sc_s.x, lx_);
            ly_ = lmul(sc_s.y, ly_);
            lz_ = lmul(sc_s.z, lz_);
            x57 = exp2(x57);
            P float o61 = 1.0f - x64;
            P float o62 = 1.0f - x68;
            P float r63 = rcp_c(m66);
            lx_ = lmul(lx_, o61);
            Tn.x = lmul(x64, T.x);
            ly_ = lmul(ly_, o62);
            P float r66 = rcp_c(m67);
            P float o67 = 1.0f - x57;
            Tn.y = lmul(x68, T.y);
            P float r65 = rcp_c(m65);
            lz_ = lmul(lz_, o67);
            lx_ = lmul(lx_, r63);
            Tn.z = lmul(x57, T.z);
            ly_ = lmul(ly_, r66);
            Sn.x = mad(lx_, T.x, S.x);
            lz_ = lmul(lz_, r65);
            Sn.y = mad(ly_, T.y, S.y);
            Sn.z = mad(lz_, T.z, S.z);
        }

        Sums m = meet_sums(alive, Sn, Tn);
        if (alive && chosen) store_slices(slice_of(a0), slice_of(a1), m.S, m.T, m.n, K.fx, K.fy);
        if (alive) { S = Sn; T = Tn; }
    }

    if (meet_any(exited)) {
        Sums m = meet_sums(exited, S, T);
        if (exited && chosen) store_slices(slice_of(a0x), slice_of(lmul(asfloat(0x3e7851ebu), e1x)), m.S, m.T, m.n, K.fx, K.fy);
    }

    Raw a120 = rA_120;
    float a120_0 = raw_kf(a120, 0x0u), a120_4 = raw_kf(a120, 0x4u);
    if (inc) {
        Texture2D<float4> tc0 = ResourceDescriptorHeap[sB_c0];
        float3 far = tc0.SampleLevel(samp_c, float2(K.u, K.v), 0.0f).xyz;
        S.x = mad(a120_0, far.x, S.x);
        S.y = mad(a120_0, far.y, S.y);
        S.z = mad(a120_0, far.z, S.z);
    }
    {
        Sums m = meet_sums(inc, S, T);
        if (chosen) {
            P float far = asfloat(0x437a0000u) + K.dist;
            store_slices(slice_of(K.dist), slice_of(far), m.S, m.T, m.n, K.fx, K.fy);
        }
    }

    if (inc) {
        RWTexture2D<float4> o180 = ResourceDescriptorHeap[sB_180];
        RWTexture2D<float4> o160 = ResourceDescriptorHeap[sB_160];
        P float dd = -0.5f + K.dither;
        P float m3 = fmax_c(fmax_c(K.dg, K.d0), K.d1);
        P float ix = lmul(a120_4, S.x);
        P float iy = lmul(a120_4, S.y);
        P float iz = lmul(a120_4, S.z);
        P float tx = mad(asfloat(0x3a800000u), dd, T.x);
        P float ty = mad(asfloat(0x3a800000u), dd, T.y);
        P float tz = mad(asfloat(0x3a800000u), dd, T.z);
        bool none = 0.0f == m3;
        o180[uint2(K.px, K.py)] = float4(ix, iy, iz, 0.0f);
        o160[uint2(K.px, K.py)] = float4(none ? 0.0f : tx, none ? 0.0f : ty, none ? 0.0f : tz, 1.0f);
    }
}

[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint idx : SV_GroupIndex)
{
    uint lx = idx & 7u, ly = (idx >> 3u) & 7u;
    views_init();
    if (idx == 0u) { g_lds0 = 0u; g_count = 0u; }
    GroupMemoryBarrierWithGroupSync();

    uint first = 0u;
    if (WaveIsFirstLane()) InterlockedAdd(g_count, 1u, first);
    wave_id = WaveReadLaneFirst(first);
    meet_set = 0u;
    wave_n = (64u + WaveGetLaneCount() - 1u) / WaveGetLaneCount();

    Raw b40 = rB_40;
    Raw a1e0 = rA_1e0;
    Cbv b1e0 = cB_1e0;
    uint px = (gid.x << 3u) + lx, py = (gid.y << 3u) + ly;
    P float fy = float(py) + 0.5f;
    P float fx = float(px) + 0.5f;
    fy = cbv_f(b1e0, 0x2cu) * fy;
    fx = cbv_f(b1e0, 0x28u) * fx;
    P float qy = raw_kf(b40, 0x48u) * fy;
    P float qx = raw_kf(b40, 0x44u) * fx;
    uint my = uint(int(qy));
    uint mx = uint(int(qx));
    uint wmax = raw_ku(a1e0, 0x384u) - 1u, hmax = raw_ku(a1e0, 0x388u) - 1u;
    Texture2D<float4> mask = ResourceDescriptorHeap[sA_720];
    uint x0 = min(mx, wmax), y0 = min(my >> 4u, hmax);
    uint x1 = min(mx + 1u, wmax), y1 = min((my + 1u) >> 4u, hmax);
    uint bit0 = 1u << (my & 15u), bit1 = 1u << ((my + 1u) & 15u);
    uint path = 0u;
    if ((asuint(mask.Load(int3(x0, y0, 0)).x) & bit0) != 0u) path = 4u;
    else if ((asuint(mask.Load(int3(x1, y0, 0)).x) & bit0) != 0u) path = 3u;
    else if ((asuint(mask.Load(int3(x1, y1, 0)).x) & bit1) != 0u) path = 2u;
    else if ((asuint(mask.Load(int3(x0, y1, 0)).x) & bit1) != 0u) path = 1u;
    else {
        RWTexture2D<float4> o160 = ResourceDescriptorHeap[sB_160];
        o160[uint2(px, py)] = 0.0f;
    }

    K = setup(lx, ly, gid);

    [loop] for (uint c = 1u; c <= 4u; c++) run_copy(path == c, lx, ly);
}
