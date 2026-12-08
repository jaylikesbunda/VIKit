// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

cbuffer UserData : register(b0, space0) { uint4 ud[3]; };

ByteAddressBuffer table_lists : register(t252, space1);

ByteAddressBuffer view_shifts : register(t253, space1);

SamplerState decal_sampler : register(s0, space0);

static const uint NULL_SLOT = 999999u;
static const uint TITLE_SLOTS_END = 606782u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;

uint table_entry(uint table, uint b) { return table_lists.Load(min(((table + b) >> 5u) << 2u, MAX_BYTE)); }
uint table_slot(uint table, uint b) { return min(table_entry(table, b), NULL_SLOT); }

uint heap_slot(uint b) { return min(min(b >> 5u, TITLE_SLOTS_END), NULL_SLOT); }

uint shifted(uint slot, uint off) { uint s = view_shifts.Load(min(slot, 2097151u) * 4u); uint b = off + s; return b < s ? off : b; }
uint at(uint slot, uint off) { return min(shifted(slot, off), MAX_BYTE); }

ByteAddressBuffer srv(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
ByteAddressBuffer srv_nu(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[NonUniformResourceIndex(i)]; return r; }
RWByteAddressBuffer uav(uint i) { RWByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
Buffer<float4> typed_nu(uint i) { Buffer<float4> r = ResourceDescriptorHeap[NonUniformResourceIndex(i)]; return r; }
Texture2D<float4> tex(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture2D<float4> tex_nu(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[NonUniformResourceIndex(i)]; return r; }
RWTexture2D<float4> rwtex(uint i) { RWTexture2D<float4> r = ResourceDescriptorHeap[i]; return r; }

uint4 table_cbv(uint e, uint row)
{
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer b = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    return b.Load4((placed ? (e << 4u) : 0u) + (row << 4u));
}

float cb_float(uint slot, uint off) { return asfloat(srv(slot).Load(at(slot, off))); }

float mul_legacy(float a, float b) { precise float p = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : p; }
float f16lo(uint w) { return f16tof32(w & 0xffffu); }
float f16hi(uint w) { return f16tof32(w >> 16u); }
float ubyte(uint w, uint k) { return float((w >> (8u * k)) & 0xffu); }

static const float K255 = asfloat(0x3b808081u);
static const float K4095 = asfloat(0x3a000801u);

uint3 triangle_indices(uint w0, uint tri)
{
    uint s = heap_slot(w0 << 5u);
    if (int(w0) >= 0) {

        Buffer<float4> ib = typed_nu(s);
        uint i = 3u * tri;
        return uint3(asuint(ib.Load(min(i, MAX_ELEMENT)).x), asuint(ib.Load(min(i + 1u, MAX_ELEMENT)).x),
                     asuint(ib.Load(min(i + 2u, MAX_ELEMENT)).x));
    }

    ByteAddressBuffer b = srv_nu(s);
    uint e = b.Load(at(s, (((b.Load(at(s, 0u)) << 4u) & 0x1ffff0u) | 12u) + (tri << 2u)));
    uint2 h0 = b.Load2(at(s, 0u));
    uint2 h1 = b.Load2(at(s, ((e >> 17u) & 0x7ff0u) + 12u));
    uint base = (((h0.x << 4u) & 0x1ffff0u) | 12u) + (h0.y << 2u) + ((((h1.x << 2u) & 0x10000u) | (h1.y & 0xffffu)) << 1u);
    uint3 off = base + uint3((e << 1u) & 0xfeu, (e >> 6u) & 0xfeu, (e >> 13u) & 0xfeu);
    uint3 idx;
    [unroll] for (uint k = 0u; k < 3u; k++) {
        uint w = b.Load(at(s, off[k] & 0x7ffffffcu));
        idx[k] = ((off[k] >> 1u) & 1u) == 1u ? (w >> 16u) : (w & 0xffffu);
    }
    return idx;
}

struct Vertices
{
    uint slot;
    uint pos_word, val_word, nrm_word;
    float3 qbase; uint qorder; float3 qscale;
};

uint vertex_offset(uint w, uint i) { return ((w >> 3u) & 60u) * i + ((w >> 7u) & 0x1fffffcu); }

float3 vertex_position(Vertices v, uint i)
{
    uint fmt = v.pos_word & 31u;
    uint off = vertex_offset(v.pos_word, i);
    ByteAddressBuffer b = srv_nu(v.slot);
    if (fmt == 3u) return asfloat(b.Load3(at(v.slot, off)));
    if (fmt != 2u) return float3(0.0f, 0.0f, 0.0f);
    uint2 r = b.Load2(at(v.slot, off));
    precise float x = mad(float(r.x >> 8u), v.qscale.x, v.qbase.x);
    precise float y = mad(float((r.x & 0xffu) | ((r.y & 0xffffu) << 8u)), v.qscale.y, v.qbase.y);
    precise float z = mad(float(r.y >> 16u), v.qscale.z, v.qbase.z);
    precise float3 p = float3(x, y, z);
    if (v.qorder == 1u) p = float3(x, z, y);
    else if (v.qorder != 0u) p = float3(z, y, x);
    return p.zyx;
}

float3 octahedral(precise float x, precise float y)
{
    precise float z = (1.0f - abs(x)) - abs(y);
    precise float t = saturate(-z);
    precise float y2 = ((0.0f <= y) ? -t : t) + y;
    precise float x2 = ((0.0f <= x) ? -t : t) + x;
    precise float l = mad(z, z, mad(x2, x2, mul_legacy(y2, y2)));
    precise float r = rsqrt(l);
    precise float3 n = float3(mul_legacy(x2, r), mul_legacy(y2, r), mul_legacy(r, z));
    return n;
}

float3 vertex_normal(Vertices v, uint i)
{
    uint fmt = v.nrm_word & 31u;
    if (fmt != 1u && fmt != 7u) return float3(0.0f, 0.0f, 0.0f);
    uint n = srv_nu(v.slot).Load(at(v.slot, vertex_offset(v.nrm_word, i)));
    const float k10 = asfloat(0x3b002008u);
    const float k8 = asfloat(0x3c008081u);
    if (fmt == 7u) {
        precise float3 r = float3(mad(k10, float(n & 0x3ffu), -1.0f), mad(k10, float((n >> 10u) & 0x3ffu), -1.0f),
                                  mad(k10, float((n >> 20u) & 0x3ffu), -1.0f));
        return r;
    }
    if (int(n) < 0)
        return octahedral(mad(k10, float(n & 0x3ffu), -1.0f), mad(k10, float((n >> 10u) & 0x3ffu), -1.0f));
    return octahedral(mad(k8, float(n & 0xffu), -1.0f), mad(k8, float((n >> 8u) & 0xffu), -1.0f));
}

float vertex_value(Vertices v, uint i)
{
    uint fmt = v.val_word & 31u;
    uint off = vertex_offset(v.val_word, i);
    if (fmt == 6u) return mul_legacy(K255, float(srv_nu(v.slot).Load(at(v.slot, off)) >> 24u));
    if (fmt == 4u) return asfloat(srv_nu(v.slot).Load(at(v.slot, off + 12u)));
    return 0.0f;
}

static const uint HAS_POS = 1u;
static const uint HAS_VIEW = 2u;
static const uint LIVE = 4u;

groupshared float3 lane_pos[64];
groupshared float3 lane_view[64];
groupshared float3 lane_turned[64];
groupshared uint lane_flags[64];
groupshared uint lane0_mask[4];
groupshared uint uniform_round[5];

float3 quad_pos(uint j, float3 own) { return (lane_flags[j] & HAS_POS) != 0u ? lane_pos[j] : own; }
float3 quad_view(uint j, float3 own) { return (lane_flags[j] & HAS_VIEW) != 0u ? lane_view[j] : own; }
float3 quad_turned(uint j, float3 own) { return (lane_flags[j] & LIVE) != 0u ? lane_turned[j] : own; }

uint word_of(uint4 m, uint w) { return w == 3u ? m.w : w == 2u ? m.z : w == 1u ? m.y : m.x; }

struct Bindings
{
    uint views;
    uint decals;
    uint mats;
    uint boxes;
};

struct Pixel
{
    float3 pos;
    float3 pdx, pdy;
    float3 qdx, qdy;
    float3 nv;
    float3 ng;
    float3 rc;
    float3 dc;
    float onepart;
    uint view;
    uint part_off;
    uint mask_off;
    uint quad;
};

struct Blend
{
    float3 col;
    float k67;
    float a20;
    float a11;
    float k42;
    float m33;
    float3 n;
    float k30;
};

struct Projection { float3 o, a, b; float rz, rw; };

float2 project(Projection m, float3 p)
{
    precise float rx = p.x - m.o.x, ry = p.y - m.o.y, rz = p.z - m.o.z;
    precise float da = mad(m.a.z, rz, mad(m.a.x, rx, mul_legacy(m.a.y, ry)));
    precise float db = mad(m.b.z, -rz, -mad(m.b.x, rx, mul_legacy(m.b.y, ry)));
    precise float2 uv = float2(saturate(mul_legacy(da, m.rz)), saturate(mul_legacy(m.rw, db)));
    return uv;
}

float2 coord(float2 uv, float2 off, float2 scale)
{
    precise float2 c = float2(mul_legacy(scale.x, uv.x + off.x), mul_legacy(scale.y, uv.y + off.y));
    return c;
}

struct QuadUV { float2 l0, l1, l2; };

float4 decal_sample(uint w, float2 uv, float2 off, float2 scale, bool one_decal, QuadUV q)
{
    Texture2D<float4> t = tex_nu(heap_slot(w << 5u));
    precise float2 c = coord(uv, off, scale);
    [branch] if (one_decal) {
        precise float2 c0 = coord(q.l0, off, scale);
        precise float2 gx = coord(q.l1, off, scale) - c0;
        precise float2 gy = coord(q.l2, off, scale) - c0;
        return t.SampleGrad(decal_sampler, c, gx, gy);
    }
    return t.SampleLevel(decal_sampler, c, 0.0f);
}

void apply_decal(Bindings g, Pixel p, uint d, bool one_decal, inout Blend acc)
{
    ByteAddressBuffer views = srv(g.views);
    ByteAddressBuffer decals = srv(g.decals);
    ByteAddressBuffer mats = srv(g.mats);
    uint vr = p.view * 1472u, dr = d * 420u, P = p.part_off;

    precise float3 origin = asfloat(views.Load3(at(g.views, vr + 128u)));
    precise float3 extent = asfloat(views.Load3(at(g.views, vr + 144u)));
    float d0 = asfloat(decals.Load(at(g.decals, dr)));
    uint mat = decals.Load(at(g.decals, dr + 0x90u + P));
    uint w93 = decals.Load(at(g.decals, dr + 0x98u + P));
    uint3 wa0 = decals.Load3(at(g.decals, dr + 0xa0u + P));
    uint2 wb0 = decals.Load2(at(g.decals, dr + 0xb0u + P));
    uint2 wb8 = decals.Load2(at(g.decals, dr + 0xb8u + P));
    uint4 wc0 = decals.Load4(at(g.decals, dr + 0xc0u + P));
    precise float scale = asfloat(decals.Load(at(g.decals, dr + 12u)));
    uint2 wd0 = decals.Load2(at(g.decals, dr + 0xd0u + P));
    uint wd8 = decals.Load(at(g.decals, dr + 0xd8u + P));

    precise float cell_y = mul_legacy(asfloat(0x3a802008u), extent.y);
    precise float cell_x = mul_legacy(asfloat(0x3a001002u), extent.x);
    precise float cell_z = mul_legacy(asfloat(0x3a001002u), extent.z);
    uint box = asuint(tex(g.boxes).Load(int3(int(d0), int(p.view), 0)).x);
    precise float inv = 1.0f / mad(f16lo(wc0.x), scale, 0.0f);
    precise float f69h = f16hi(wd0.x);
    precise float f70l = f16lo(wd0.y), f70h = f16hi(wd0.y);
    precise float f75l = f16lo(wc0.y);
    precise float f77l = f16lo(wc0.w), f77h = f16hi(wc0.w);
    precise float d8b1 = mul_legacy(K255, ubyte(wd8, 1u));
    precise float d8b2 = mul_legacy(K255, ubyte(wd8, 2u));
    precise float d8b3 = mul_legacy(K255, ubyte(wd8, 3u));
    precise float d8b0 = mul_legacy(K255, ubyte(wd8, 0u));
    precise float by = float((box >> 11u) & 0x3ffu) + 0.5f;
    precise float bx = float(box >> 21u) + 0.5f;
    precise float cy = mad(cell_y, by, origin.y);
    precise float bz = float(box & 0x7ffu) + 0.5f;
    precise float cx = mad(cell_x, bx, origin.x);
    precise float cz = mad(cell_z, bz, origin.z);
    precise float sy = mul_legacy(p.pos.y - cy, inv);
    precise float sx = mul_legacy(p.pos.x - cx, inv);
    precise float sz = mul_legacy(p.pos.z - cz, inv);
    precise float d2 = mad(sz, sz, mad(sx, sx, mul_legacy(sy, sy)));
    if (!(1.0f > d2)) return;

    precise float3 A = asfloat(decals.Load3(at(g.decals, dr + 32u)));
    precise float3 B = asfloat(decals.Load3(at(g.decals, dr + 48u)));
    precise float4 R = asfloat(decals.Load4(at(g.decals, dr + 0xdcu + P)));
    uint mr = mat * 32u;
    uint m24 = mats.Load(at(g.mats, mr + 24u));
    uint m0 = mats.Load(at(g.mats, mr));
    precise float ox_ = mad(R.x, B.x, mad(-R.y, A.x, cx));
    precise float oy_ = mad(R.x, B.y, mad(-R.y, A.y, cy));
    precise float oz_ = mad(R.x, B.z, mad(-R.y, A.z, cz));
    Projection pr;
    pr.o = float3(ox_, oy_, oz_); pr.a = A; pr.b = B; pr.rz = R.z; pr.rw = R.w;
    precise float2 uv = project(pr, p.pos);
    precise float ex_x = p.pdx.x - ox_, ex_y = p.pdx.y - oy_, ex_z = p.pdx.z - oz_;
    precise float ey_x = p.pdy.x - ox_, ey_y = p.pdy.y - oy_, ey_z = p.pdy.z - oz_;
    precise float dax = mad(A.z, ex_z, mad(A.x, ex_x, mul_legacy(A.y, ex_y)));
    precise float dbx = mad(B.z, ex_z, mad(B.x, ex_x, mul_legacy(B.y, ex_y)));
    precise float day = mad(A.z, ey_z, mad(A.x, ey_x, mul_legacy(A.y, ey_y)));
    precise float dby = mad(B.z, ey_z, mad(B.x, ey_x, mul_legacy(B.y, ey_y)));
    precise float dux = mad(dax, R.z, -uv.x);
    precise float dvx = mad(-R.w, dbx, -uv.y);
    precise float duy = mad(day, R.z, -uv.x);
    precise float dvy = mad(-R.w, dby, -uv.y);

    QuadUV q;
    q.l0 = uv; q.l1 = uv; q.l2 = uv;
    [branch] if (one_decal) {
        q.l0 = project(pr, quad_pos(p.quad, p.pos));
        q.l1 = project(pr, quad_pos(p.quad + 1u, p.pos));
        q.l2 = project(pr, quad_pos(p.quad + 2u, p.pos));
    }

    uint n93 = w93 & 0xffu, n24 = m24 & 31u;
    precise float2 off1 = float2(float(n93 & ((1u << n24) - 1u)), float(n93 >> n24));
    precise float2 sc1 = float2(mul_legacy(K255, ubyte(m24, 2u)), mul_legacy(K255, ubyte(m24, 3u)));
    precise float4 t1 = decal_sample(m0, uv, off1, sc1, one_decal, q);

    uint m16 = mats.Load(at(g.mats, mr + 16u));
    uint m28 = mats.Load(at(g.mats, mr + 28u));
    bool atlas = (decals.Load(at(g.decals, dr + 0x94u + P)) & 1u) == 0u;
    uint n28 = m28 & 31u, mask28 = (1u << n28) - 1u;
    precise float2 sc2 = float2(mul_legacy(K255, ubyte(m28, 2u)), mul_legacy(K255, ubyte(m28, 3u)));
    precise float ma = t1.w;
    if (atlas) {
        uint b = (w93 >> 8u) & 0xffu;
        ma = decal_sample(m16, uv, float2(float(b & mask28), float(b >> n28)), sc2, one_decal, q).x;
    }
    uint b2_ = (w93 >> 16u) & 0xffu;
    precise float t3 = decal_sample(m16, uv, float2(float(b2_ & mask28), float(b2_ >> n28)), sc2, one_decal, q).x;
    precise float h0 = f16lo(wb0.x), h1 = f16hi(wb0.x), h2 = f16lo(wb0.y);
    ma = saturate(mul_legacy((-1.0f + h0) + ma, 1.0f / h0));
    ma = saturate(mul_legacy(ma - h1, 1.0f / (h2 - h1)));
    precise float mb = 1.0f;
    precise float g3 = f16hi(wb8.y);
    if (0.0f < g3 || g3 < 0.0f) {
        precise float g0 = f16lo(wb8.x), g1 = f16hi(wb8.x), g2 = f16lo(wb8.y);
        mb = saturate(mul_legacy((-1.0f + g0) + t3, 1.0f / g0));
        mb = saturate(mul_legacy(mb - g1, 1.0f / (g2 - g1)));
    }
    precise float am = mul_legacy(mb, ma);
    precise float mc = t1.w;
    if (atlas) {
        uint b = w93 >> 24u;
        mc = decal_sample(m16, uv, float2(float(b & mask28), float(b >> n28)), sc2, one_decal, q).x;
    }

    precise float e93 = mad(asfloat(0x3f733333u), f75l, 0.0f);
    precise float fe = 1.0f;
    if (f75l > e93) fe = saturate(mul_legacy(f75l - mc, 1.0f / mad(asfloat(0x3d4cccd0u), f75l, 0.0f)));
    uint flags28 = decals.Load(at(g.decals, dr + 28u));
    precise float fe2 = mad(-fe, f77h, 1.0f);
    precise float ww = f77l;
    if (((flags28 >> 3u) & 1u) == 1u) ww = mad(asfloat(views.Load(at(g.views, vr + p.mask_off))), f77l, 0.0f);

    uint m8 = mats.Load(at(g.mats, mr + 8u));
    precise float2 t5 = decal_sample(m8, uv, off1, sc1, one_decal, q).xy;
    uint m4 = mats.Load(at(g.mats, mr + 4u));
    precise float s77 = saturate(f16lo(wa0.z) + t5.x);
    precise float s73 = saturate(f16hi(wa0.z) + t5.y);
    precise float2 t6 = decal_sample(m4, uv, off1, sc1, one_decal, q).xy;

    precise float nx = mad(t6.x, 2.0f, -1.0f);
    precise float3 E = asfloat(decals.Load3(at(g.decals, dr + 16u)));
    uint w140 = decals.Load(at(g.decals, dr + 140u));
    uint m20 = mats.Load(at(g.mats, mr + 20u));
    precise float r81 = mad(t1.w, f16hi(wb0.y), 0.0f);
    precise float r83 = d2 + asfloat(0xbf266666u);
    precise float ny = mad(t6.y, 2.0f, -1.0f);
    precise float r109 = mad(nx, f16lo(wd0.x), 0.0f);
    precise float r91 = mad(K255, f16lo(wa0.x), 0.0f);
    r81 = mul_legacy(r81, am);
    r83 = saturate(mul_legacy(asfloat(0x4036db6eu), -r83) + 1.0f);
    precise float r110 = mad(-ny, ny, 1.0f);
    precise float r69 = mad(ny, f16lo(wd0.x), 0.0f);
    precise float r71 = mad(K255, f16hi(wa0.x), 0.0f);
    r81 = mul_legacy(r81, r83);
    r110 = mad(-nx, nx, r110);
    precise float r94 = mad(K255, f16lo(wa0.y), 0.0f);
    precise float xx = p.qdx.x, xy = p.qdx.y, xz = p.qdx.z;
    precise float yx = p.qdy.x, yy = p.qdy.y, yz = p.qdy.z;
    precise float t103 = mul_legacy(xz, p.nv.z);
    precise float t106 = mul_legacy(yx, p.nv.x);
    precise float t107 = mul_legacy(xx, p.nv.y);
    precise float c83 = mad(xx, p.nv.x, -t103);
    t103 = mul_legacy(xy, p.nv.x);
    precise float t108 = mul_legacy(yy, p.nv.z);
    precise float c106 = mad(yz, p.nv.z, -t106);
    precise float c104 = mad(xy, p.nv.z, -t107);
    precise float u107 = mul_legacy(c83, duy);
    precise float u83 = mul_legacy(c83, dvy);
    precise float t100 = mul_legacy(yz, p.nv.y);
    precise float c96 = mad(xz, p.nv.y, -t103);
    precise float u103 = mul_legacy(c104, duy);
    precise float c101 = mad(yx, p.nv.y, -t108);
    precise float u104 = mul_legacy(c104, dvy);
    u107 = mad(c106, dux, u107);
    u83 = mad(c106, dvx, u83);
    precise float c100 = mad(yy, p.nv.x, -t100);
    precise float u87 = mul_legacy(c96, duy);
    precise float u86 = mul_legacy(c96, dvy);
    u103 = mad(c101, dux, u103);
    u104 = mad(c101, dvx, u104);
    precise float l96 = mul_legacy(u83, u83);
    precise float l101 = mul_legacy(u107, u107);
    u86 = mad(c100, dvx, u86);
    u87 = mad(c100, dux, u87);
    precise float r102 = max(asfloat(0x38d1b717u), r110);
    l96 = mad(u104, u104, l96);
    l101 = mad(u103, u103, l101);
    precise float v85 = mul_legacy(u107, r109);
    precise float v100 = mul_legacy(u103, r109);
    precise float v84 = sqrt(r102);
    l96 = mad(u86, u86, l96);
    l101 = mad(u87, u87, l101);
    precise float v102 = mul_legacy(u87, r109);
    precise float v103 = mul_legacy(r91, t1.x);
    precise float o91 = mad(s77, f16hi(wc0.z), 0.0f);
    precise float v71 = mul_legacy(r71, t1.y);
    precise float v87 = rsqrt(max(l101, l96));
    v84 = max(asfloat(0x38d1b717u), mul_legacy(v84, am));
    if (isinf(v87)) v87 = 0.0f;
    precise float v83 = mul_legacy(v87, u83);
    v85 = mul_legacy(v85, v87);
    precise float v96 = mul_legacy(v100, v87);
    precise float v88 = mul_legacy(v87, u104);
    v100 = mul_legacy(v102, v87);
    v85 = mad(r69, v83, v85);
    v83 = mul_legacy(v87, u86);
    v96 = mad(r69, v88, v96);
    precise float o88 = mad(s73, f16hi(wc0.z), 0.0f);
    precise float v73 = mul_legacy(r94, t1.z);
    v85 = mad(v84, p.nv.y, v85);
    v100 = mad(r69, v83, v100);
    v96 = mad(v84, p.nv.x, v96);
    precise float l69 = mul_legacy(v85, v85);
    v100 = mad(v84, p.nv.z, v100);
    l69 = mad(v96, v96, l69);
    l69 = mad(v100, v100, l69);
    l69 = rsqrt(l69);
    precise float o86 = mul_legacy(l69, v85);
    precise float o87 = mul_legacy(l69, v96);
    precise float o84 = mul_legacy(l69, v100);

    precise float v77 = mul_legacy(E.y, p.ng.y);
    precise float fb1 = ubyte(w140, 1u), fb2 = ubyte(w140, 2u), fb0 = ubyte(w140, 0u);
    v77 = mad(E.x, p.ng.x, v77);
    precise float o90 = mul_legacy(v71, fb1);
    precise float v54 = mad(-v71, fb1, d8b1);
    precise float o89 = mul_legacy(v73, fb2);
    precise float v74 = mad(-v73, fb2, d8b2);
    v77 = saturate(mad(E.z, p.ng.z, v77));
    precise float o99 = mul_legacy(v103, fb0);
    precise float v52 = mad(-v103, fb0, d8b0);
    o90 = mad(v54, d8b3, o90);
    precise float v69 = saturate(v77 + v77);
    o89 = mad(v74, d8b3, o89);
    o99 = mad(v52, d8b3, o99);
    v69 = mul_legacy(r81, v69);
    precise float o85 = mul_legacy(v69, ww);
    precise float v50 = mad(v69, f16hi(wc0.z), 0.0f);

    precise float t7 = decal_sample(m20, uv, off1, sc1, one_decal, q).x;
    precise float w54 = mad(f16lo(wc0.z), f16hi(wa0.y), 0.0f);
    precise float t7c = 1.0f - t7;
    precise float w71 = mad(am, f16hi(wc0.y), 0.0f);
    w54 = mul_legacy(w54, v69);
    precise float w72 = mul_legacy(t7c, v50);
    precise float o59 = mad(-w71, fe2, 1.0f);
    precise float o102 = mul_legacy(w54, t7c);
    precise float w52 = mad(asfloat(0x3f733333u), f70h, 0.0f);
    precise float o79 = ((flags28 >> 4u) & 1u) == 1u ? w72 : v50;
    precise float w50 = 1.0f;
    if (f70h > w52) w50 = saturate(mul_legacy(f70h - mc, 1.0f / mad(asfloat(0x3d4cccd0u), f70h, 0.0f)));

    uint2 w300 = decals.Load2(at(g.decals, dr + 300u));
    precise float z36 = mad(-w50, f77h, 1.0f);
    z36 = mad(-z36, am, 1.0f);
    precise float z38 = mul_legacy(z36, p.onepart);
    precise float z36b = f69h - f16hi(w300.x);
    precise float z43 = f70l - f16lo(w300.y);
    precise float z40 = mad(z38, z36b, f16hi(w300.x));
    precise float z36c = mad(z38, z43, f16lo(w300.y));
    if (0.0f < z40) {
        precise float lg = mad(z38, p.dc.y, p.rc.y);
        precise float lr = mad(z38, p.dc.x, p.rc.x);
        precise float lb = mad(z38, p.dc.z, p.rc.z);
        precise float zr = 1.0f / z40;
        precise float lum = mul_legacy(asfloat(0x3f372474u), lg);
        lum = mad(asfloat(0x3e59999au), lr, lum);
        lum = saturate(mad(asfloat(0x3d93a92au), lb, lum));
        precise float z38c = 1.0f - z36c;
        zr = saturate(mul_legacy(zr, lum));
        z36c = mad(zr, z38c, z36c);
        o99 = mul_legacy(z36c, o99);
        o90 = mul_legacy(z36c, o90);
        o89 = mul_legacy(z36c, o89);
    }

    precise float b36 = o99 - acc.col.x, b38 = o90 - acc.col.y, b40 = o89 - acc.col.z;
    precise float b43 = 1.0f - o102, b45 = 1.0f - o79;
    precise float3 col = acc.col;
    col.x = mad(o102, b36, col.x);
    precise float c36 = o91 - acc.a20;
    col.y = mad(o102, b38, col.y);
    precise float c38 = o88 - acc.a11;
    col.z = mad(o102, b40, col.z);
    precise float c40 = o84 - acc.n.x;
    precise float k67 = mul_legacy(b43, acc.k67);
    precise float a20 = mad(o79, c36, acc.a20);
    precise float c36b = o87 - acc.n.y;
    precise float a11 = mad(o79, c38, acc.a11);
    precise float c38b = o86 - acc.n.z;
    precise float c43 = 1.0f - o85;
    precise float k42 = mul_legacy(b45, acc.k42);
    precise float m33 = min(acc.m33, o59);
    precise float b28 = mad(o85, c36b, acc.n.y);
    precise float b32 = mad(o85, c38b, acc.n.z);
    precise float b27 = mad(o85, c40, acc.n.x);
    precise float k30 = mul_legacy(c43, acc.k30);
    acc.col = col; acc.k67 = k67; acc.a20 = a20; acc.a11 = a11; acc.k42 = k42; acc.m33 = m33;
    acc.n = float3(b27, b28, b32); acc.k30 = k30;
}

float to_linear(precise float c)
{
    precise float r;
    if (asfloat(0x3d25aee6u) < c)
        r = exp2(mul_legacy(asfloat(0x4019999au), log2(mul_legacy(asfloat(0x3f72a76fu), c + asfloat(0x3d6147aeu)))));
    else
        r = mul_legacy(asfloat(0x3d9e8391u), c);
    return r;
}
float to_srgb(precise float c)
{
    precise float r;
    if (asfloat(0x3b4d2e1cu) < c)
        r = mad(exp2(mul_legacy(asfloat(0x3ed55555u), log2(c))), asfloat(0x3f870a3du), asfloat(0xbd6147aeu));
    else
        r = mul_legacy(asfloat(0x414eb852u), c);
    return r;
}

[numthreads(64, 1, 1)]
void main(uint3 group_id : SV_GroupID, uint t : SV_GroupIndex)
{
    uint table0 = ud[1].x, table1 = ud[1].y;

    uint cbv = table_entry(table1, 416u);
    uint4 c0 = table_cbv(cbv, 0u);
    uint tiles = table_slot(table1, 160u);
    uint tile = c0.w * c0.z + ~(group_id.x + ud[2].x);
    uint word = uav(tiles).Load(at(tiles, tile * 4u));
    if (word == 0xffffffffu) return;

    uint x0 = (word << 3u) & 0x7fff8u, y0 = ((word >> 16u) & 0xffffu) << 3u;
    if (c0.x <= x0 || c0.y <= y0) return;
    uint px = x0 | (t & 1u) | (((t >> 2u) & 3u) << 1u);
    uint py = y0 + (((t >> 1u) & 1u) | (((t >> 4u) & 3u) << 1u));
    bool inside = !(c0.x <= px || c0.y <= py);
    uint2 xy = uint2(px, py);

    uint consts = table_slot(table1, 64u);

    bool has_view = false, has_pos = false, live = false;
    precise float3 view_vec = 0.0f;
    precise float3 nv = 0.0f;
    Pixel p = (Pixel)0;
    uint4 masks = 0u;
    uint first_decal = 0u;
    precise float alpha = 0.0f;
    precise float4 col = 0.0f;
    bool blend_ok = false;
    precise float nb_y = 0.0f, nb_x2 = 0.0f, nb_z = 0.0f, nb_r = 0.0f;

    if (inside) {

        uint4 tile_mask = uav(table_slot(table1, 128u)).Load4(at(table_slot(table1, 128u), tile * 16u));
        uint4 vis = asuint(tex(table_slot(table1, 96u)).Load(int3(px, py, 0)));
        precise float fx = float(px), fy = float(py);
        precise float s32 = cb_float(consts, 0x4cu), s33 = cb_float(consts, 0x50u);
        precise float ndc_y = mad(-(fy + fy), s33, 1.0f);
        precise float ndc_x = mad(fx + fx, s32, -1.0f);
        if (vis.y != 0u) {

            uint obj = (vis.y & 0xffffu) - 1u;
            uint inst = vis.y >> 16u;
            uint instances = table_slot(table0, 1376u), objects = table_slot(table0, 3456u);
            uint key_views = table_slot(table0, 960u);
            uint4 c1 = table_cbv(cbv, 1u);
            precise float s20 = cb_float(consts, 0x28u), s21 = cb_float(consts, 0x2cu), s22 = cb_float(consts, 0x30u);
            precise float s34 = cb_float(consts, 0x44u), s35 = cb_float(consts, 0x48u);
            precise float s8 = cb_float(consts, 0x08u), s9 = cb_float(consts, 0x0cu), s10 = cb_float(consts, 0x10u);
            precise float s11 = cb_float(consts, 0x14u), s12 = cb_float(consts, 0x18u), s13 = cb_float(consts, 0x1cu);
            precise float s14 = cb_float(consts, 0x20u), s15 = cb_float(consts, 0x24u);
            precise float gx = s34 * (s32 * (fx + 0.5f)), gy = s35 * (s33 * (fy + 0.5f));
            nv = octahedral(mad(asfloat(0x3c008081u), float(vis.z >> 24u), -1.0f),
                            mad(asfloat(0x3c008081u), float(vis.w >> 24u), -1.0f));
            uint inst28 = srv(instances).Load(at(instances, inst * 48u + 28u));
            uint fields = uav(objects).Load(at(objects, obj * 12u + 8u));
            uint key = srv(instances).Load(at(instances, inst * 48u + 32u)) & 0xffffu;
            precise float depth = tex(table_slot(table0, 2368u)).Load(int3(uint(gx), uint(gy), 0)).x;
            uint mask_set = (fields & c1.x) >> (firstbitlow(c1.x) & 31u);
            uint view = srv(key_views).Load(at(key_views, key * 8u));
            const float k24 = asfloat(0x33800001u);
            precise float bz = float(vis.z & 0xffffffu), bw = float(vis.w & 0xffffffu);
            precise float b0 = saturate(mul_legacy(k24, bz));
            precise float b1 = saturate(mul_legacy(k24, bw));
            precise float b2 = saturate(mul_legacy(-bz, k24) + 1.0f) - b1;
            uint part = (fields & c1.y) >> (firstbitlow(c1.y) & 31u);
            precise float vx = mad(s20, ndc_x, mad(ndc_y, s21, s22));
            precise float vy = mad(s13, ndc_x, mad(s14, ndc_y, s15));
            precise float vz = mad(s10, ndc_x, mad(s11, ndc_y, s12));
            precise float vs = mul_legacy(s8, 1.0f / ((s9 + 1.0f) - depth));
            view_vec = float3(mul_legacy(vs, vx), mul_legacy(vs, vy), mul_legacy(vs, vz));
            has_view = true;

            if (!(key == 0u || view == 0xffffffffu || 63u < mask_set)) {

                uint w0 = uav(objects).Load(at(objects, obj * 12u));
                uint w1 = uav(objects).Load(at(objects, obj * 12u + 4u));
                uint3 idx = triangle_indices(w0, vis.x & 0x7ffffu);
                Vertices v;
                v.slot = heap_slot(w1 << 5u);
                ByteAddressBuffer vb = srv_nu(v.slot);
                v.pos_word = vb.Load(at(v.slot, 0u));
                v.val_word = vb.Load(at(v.slot, 4u));
                v.nrm_word = vb.Load(at(v.slot, 8u));
                v.qbase = 0.0f; v.qorder = 0u; v.qscale = 0.0f;
                if ((v.pos_word & 31u) == 2u) {
                    uint4 qw = vb.Load4(at(v.slot, 96u));
                    v.qbase = asfloat(qw.xyz); v.qorder = qw.w;
                    v.qscale = asfloat(vb.Load3(at(v.slot, 112u)));
                }
                float3 p0 = vertex_position(v, idx.x), p1 = vertex_position(v, idx.y), p2 = vertex_position(v, idx.z);
                float3 n0 = vertex_normal(v, idx.x), n1 = vertex_normal(v, idx.y), n2 = vertex_normal(v, idx.z);
                precise float3 pos, nrm;
                [unroll] for (uint c = 0u; c < 3u; c++) {
                    pos[c] = mad(p2[c], b2, mad(p1[c], b1, mul_legacy(p0[c], b0)));
                    nrm[c] = mad(n2[c], b2, mad(n1[c], b1, mul_legacy(n0[c], b0)));
                }
                p.pos = pos;
                has_pos = true;

                float a0 = vertex_value(v, idx.x), a1 = vertex_value(v, idx.x), a2 = vertex_value(v, idx.x);
                alpha = mad(a2, b2, mad(a1, b1, mul_legacy(a0, b0)));

                if (0.0f < alpha) {
                    live = true;

                    precise float4 c = rwtex(table_slot(table1, 352u))[xy];
                    uint m = uint(mul_legacy(asfloat(0x437f0000u), c.w));
                    col = float4(to_linear(c.x), to_linear(c.y), to_linear(c.z), c.w);
                    uint m5 = m & 31u, m28 = m & 28u;
                    uint f19 = 0u;
                    if (!(m28 == 0u || m28 == 4u || m28 == 8u || (m & 15u) == 12u)) {
                        f19 = 0x2000u;
                        if (m5 != 29u) f19 = (m5 - 21u < 2u && 7u < m5 - 13u) ? 0x400u : 0u;
                    }
                    blend_ok = f19 == 0u;

                    uint rec20 = table_slot(table0, 32u), rec180 = table_slot(table0, 384u), views = table_slot(table0, 1280u);
                    p.onepart = part != 1u ? 1.0f : 0.0f;
                    p.part_off = 0x5cu * part;
                    precise float nl = rsqrt(mad(nrm.z, nrm.z, mad(nrm.x, nrm.x, mul_legacy(nrm.y, nrm.y))));
                    p.ng = float3(mul_legacy(nl, nrm.x), mul_legacy(nl, nrm.y), mul_legacy(nl, nrm.z));
                    uint ri = srv(rec20).Load(at(rec20, (inst28 >> 16u) * 416u + 356u));
                    precise float4 nb = rwtex(table_slot(table1, 320u))[xy];
                    precise float3 rec = asfloat(srv(rec180).Load3(at(rec180, ri * 60u)));
                    uint4 vmask = srv(views).Load4(at(views, view * 1472u + (mask_set << 4u) + 448u));
                    first_decal = srv(views).Load(at(views, view * 1472u + 160u));
                    uint e6 = uint(mul_legacy(asfloat(0x437f0000u), nb.y));
                    uint e20 = uint(mul_legacy(asfloat(0x437f0000u), nb.z));
                    uint e27 = uint(mul_legacy(asfloat(0x437f0000u), nb.w));
                    e6 = (e20 << 8u) | e6;
                    e20 = (e27 << 16u) | e6;
                    precise float qx = mad(K4095, float(e6 & 0xfffu), -1.0f);
                    precise float qy = mad(K4095, float((e20 >> 12u) & 0xfffu), -1.0f);
                    precise float qz = (1.0f - abs(qx)) - abs(qy);
                    precise float qt = saturate(-qz);
                    precise float qy2 = ((0.0f <= qy) ? -qt : qt) + qy;
                    precise float qx2 = ((0.0f <= qx) ? -qt : qt) + qx;
                    precise float ql = rsqrt(mad(qz, qz, mad(qx2, qx2, mul_legacy(qy2, qy2))));
                    nb_y = mul_legacy(qy2, ql); nb_x2 = qx2; nb_z = qz; nb_r = ql;
                    p.mask_off = (mask_set << 2u) + 0xc0u;
                    precise float3 rcp_ = float3(1.0f / rec.x, 1.0f / rec.y, 1.0f / rec.z);
                    p.rc = rcp_;
                    precise float3 dc_ = float3(col.x - rcp_.x, col.y - rcp_.y, col.z - rcp_.z);
                    p.dc = dc_;
                    masks = tile_mask & vmask;
                    p.view = view;
                    p.nv = nv;
                }
            }
        }
    }

    lane_pos[t] = p.pos;
    lane_view[t] = view_vec;
    lane_flags[t] = (has_pos ? HAS_POS : 0u) | (has_view ? HAS_VIEW : 0u) | (live ? LIVE : 0u);
    if (t == 0u) { lane0_mask[0] = masks.x; lane0_mask[1] = masks.y; lane0_mask[2] = masks.z; lane0_mask[3] = masks.w; }
    if (t < 5u) uniform_round[t] = 0xffffffffu;
    GroupMemoryBarrierWithGroupSync();

    p.quad = t & ~3u;
    if (live) {

        precise float3 q0 = quad_pos(p.quad, p.pos), q1 = quad_pos(p.quad + 1u, p.pos), q2 = quad_pos(p.quad + 2u, p.pos);
        precise float3 pdx = (q1 - q0) + p.pos, pdy = (q2 - q0) + p.pos;
        p.pdx = pdx; p.pdy = pdy;
        precise float3 w0 = quad_view(p.quad, view_vec), w1 = quad_view(p.quad + 1u, view_vec), w2 = quad_view(p.quad + 2u, view_vec);
        precise float3 qdx = w1 - w0, qdy = w2 - w0;
        p.qdx = qdx; p.qdy = qdy;
    }

    if (inside) {
        uint bits_word = 0u, next = 0u;
        if (live && (lane_flags[0] & LIVE) != 0u) {
            uint4 m0 = uint4(lane0_mask[0], lane0_mask[1], lane0_mask[2], lane0_mask[3]);
            uint wt = 0u, bt = masks.x, wz = 0u, bz = m0.x;
            [loop] for (uint r = 0u; r < 132u; r++) {
                if (wt > 3u || wz > 3u) break;
                if ((wt << 5u) + firstbitlow(bt) == (wz << 5u) + firstbitlow(bz)) bits_word |= 1u << (r & 31u);
                if (bt != 0u) bt &= bt - 1u; else { wt++; bt = word_of(masks, wt); }
                if (bz != 0u) bz &= bz - 1u; else { wz++; bz = word_of(m0, wz); }
                if ((r & 31u) == 31u) { InterlockedAnd(uniform_round[r >> 5u], bits_word); bits_word = 0u; next = (r >> 5u) + 1u; }
            }
        }
        [loop] for (; next < 5u; next++) { InterlockedAnd(uniform_round[next], bits_word); bits_word = 0u; }
    }

    GroupMemoryBarrierWithGroupSync();

    Blend acc;
    acc.col = col.xyz; acc.k67 = 1.0f; acc.a20 = 0.0f; acc.a11 = 0.0f; acc.k42 = 1.0f; acc.m33 = 1.0f;
    acc.n = 0.0f; acc.k30 = 1.0f;
    precise float r16 = 0.0f, r17 = 0.0f, r9 = 0.0f;
    precise float pv5 = 0.0f, pv6 = 0.0f, pv7 = 0.0f, pv8 = 0.0f;
    if (live) {

        Bindings g;
        g.views = table_slot(table0, 1280u);
        g.decals = table_slot(table0, 544u);
        g.mats = table_slot(table0, 768u);
        g.boxes = table_slot(table0, 1888u);
        uint w = 0u, bits = masks.x, r = 0u;
        [loop] while (true) {
            if (bits == 0u) {
                w++; r++;
                if (w > 3u) break;
                bits = word_of(masks, w);
                continue;
            }
            uint b = firstbitlow(bits);
            bits ^= 1u << b;
            bool one_decal = ((uniform_round[r >> 5u] >> (r & 31u)) & 1u) != 0u;
            r++;
            apply_decal(g, p, (w << 5u) + b + first_decal, one_decal, acc);
        }

        precise float l23 = mad(acc.n.x, acc.n.x, mad(acc.n.y, acc.n.y, mul_legacy(acc.n.z, acc.n.z)));
        precise float nb_x = mul_legacy(nb_x2, nb_r);
        pv5 = mul_legacy(1.0f - acc.k42, alpha);
        precise float nb_zz = mul_legacy(nb_r, nb_z);
        pv6 = mul_legacy(1.0f - acc.k30, alpha);
        pv7 = mul_legacy(1.0f - acc.k67, alpha);
        pv8 = mul_legacy(acc.m33, alpha);
        if (asfloat(0x3727c5acu) < l23) {
            precise float rl = rsqrt(l23);
            r16 = mul_legacy(rl, acc.n.y); r17 = mul_legacy(rl, acc.n.z); r9 = mul_legacy(rl, acc.n.x);
        }
        precise float dd = mad(nv.z, nb_zz, mad(nv.x, nb_x, mul_legacy(nv.y, nb_y)));
        precise float q21 = 0.0f, q23 = 0.0f, q25 = 0.0f, q26 = 0.0f;
        if (asfloat(0x38d1b717u) <= abs(-1.0f + dd)) {
            precise float dp = 1.0f + dd;
            precise float bx_ = nb_x, by_ = nb_y, bz_ = nb_zz;
            if (asfloat(0x38d1b717u) > abs(dp)) {
                bool zmax = abs(nv.z) > abs(nv.x) && abs(nv.z) > abs(nv.y);
                by_ = zmax ? 1.0f : 0.0f; bz_ = zmax ? 0.0f : 1.0f; bx_ = 0.0f;
            }
            precise float t23 = mul_legacy(by_, nv.z), t24 = mul_legacy(bz_, nv.x), t27 = mul_legacy(bx_, nv.y);
            q21 = -1.0f + dp;
            q25 = mad(bz_, nv.y, -t23);
            q26 = mad(bx_, nv.z, -t24);
            q23 = mad(by_, nv.x, -t27);
        }
        precise float e2 = mul_legacy(q26, pv8), e4 = mul_legacy(q25, pv8), e10 = mad(q21, pv8, 1.0f), e18 = mul_legacy(q23, pv8);
        pv8 = 1.0f - pv8;
        precise float el = rsqrt(mad(e18, e18, mad(e10, e10, mad(e4, e4, mul_legacy(e2, e2)))));
        precise float qx = mul_legacy(el, e2), qy = mul_legacy(el, e4), qz = mul_legacy(el, e18), qw = mul_legacy(e10, el);
        precise float f22 = mul_legacy(qx, r16), f21 = mul_legacy(qy, r9), f23 = mul_legacy(qz, r17);
        precise float f10 = mad(qy, r17, -f22), f21b = mad(qz, r16, -f21), f22b = mad(qx, r9, -f23);
        f10 = mad(qw, r9, f10); f21b = mad(qw, r17, f21b); f22b = mad(qw, r16, f22b);
        precise float g3 = mul_legacy(f10, qy), g23 = mul_legacy(f21b, qz);
        g3 = mad(f22b, qz, -g3);
        precise float g10 = mad(f10, qx, -g23);
        precise float g2 = mul_legacy(f22b, qx);
        r17 = mad(2.0f, g3, r17);
        r16 = mad(2.0f, g10, r16);
        g2 = mad(f21b, qy, -g2);
        r9 = mad(2.0f, g2, r9);
    }

    lane_turned[t] = float3(r16, r17, r9);
    GroupMemoryBarrierWithGroupSync();
    if (!live) return;

    uint cb2 = table_slot(table0, 736u);
    precise float s4 = cb_float(cb2, 0x620u), s2 = cb_float(cb2, 0x6c0u), s3 = cb_float(cb2, 0x6c4u);
    precise float f24 = 1.0f / (s3 - s2);
    precise float3 own = float3(r16, r17, r9);
    precise float3 l0 = quad_turned(p.quad, own), l1 = quad_turned(p.quad + 1u, own), l2 = quad_turned(p.quad + 2u, own);
    precise float hr = 1.0f / ((abs(r17) + abs(r16)) + abs(r9));
    precise float k3 = mul_legacy(r16, hr), k4 = mul_legacy(r17, hr), k10 = saturate(mul_legacy(r9, -hr));
    k3 = (0.0f <= k3) ? k10 : -k10;
    k4 = (0.0f <= k4) ? k10 : -k10;
    k3 = mad(r16, hr, k3);
    k4 = mad(r17, hr, k4);
    uint ex = uint(mad(asfloat(0x44fff000u), k3, asfloat(0x44fff000u)));
    uint ey = uint(mad(asfloat(0x44fff000u), k4, asfloat(0x44fff000u)));
    uint packed = (ey << 12u) | ex;
    uint lo = (((packed >> 8u) & 0xffu) << 8u) | (ex & 0xffu);
    uint hi = (((packed >> 16u) & 0xffu) << 16u) | lo;
    precise float dx_ = mad(K4095, float(lo & 0xfffu), -1.0f);
    precise float dy_ = mad(K4095, float((hi >> 12u) & 0xfffu), -1.0f);
    precise float dy17 = l2.y - l0.y, dx17 = l1.y - l0.y, dy16 = l2.x - l0.x, dx16 = l1.x - l0.x;
    precise float dy9 = l2.z - l0.z, dx9 = l1.z - l0.z;
    precise float sum_y = mad(dy9, dy9, mad(dy16, dy16, mul_legacy(dy17, dy17)));
    precise float sum_x = mad(dx9, dx9, mad(dx16, dx16, mul_legacy(dx17, dx17)));
    precise float oz_ = (1.0f - abs(dx_)) - abs(dy_);
    precise float mx = max(max(acc.col.x, acc.col.y), acc.col.z) - s2;
    precise float r21 = isinf(f24) ? abs(f24) : f24;
    precise float ot = saturate(-oz_);
    precise float var = sum_y + sum_x;
    precise float oy2 = ((0.0f <= dy_) ? -ot : ot) + dy_;
    r21 = saturate(mul_legacy(r21, mx));
    precise float keep = saturate(1.0f - acc.a20);
    precise float out_g = mul_legacy(keep, acc.col.y);
    precise float ox2 = ((0.0f <= dx_) ? -ot : ot) + dx_;
    precise float out_b = mul_legacy(keep, acc.col.z);
    precise float out_r = mul_legacy(keep, acc.col.x);
    precise float s4p = s4 + 1.0f;
    const float k0416 = asfloat(0xbd2a64c3u);
    precise float cb_ = mad(k0416, r21, acc.col.z);
    precise float cr_ = mad(k0416, r21, acc.col.x);
    precise float w22 = mad(k0416, r21, 1.0f);
    precise float cg_ = mad(k0416, r21, acc.col.y);
    precise float rv = mul_legacy(0.15915494f, var);
    precise float ol = mul_legacy(oy2, oy2);
    precise float u12 = mad(acc.a20, -cr_, w22);
    precise float u2 = mad(acc.a20, -cg_, w22);
    precise float u9 = mul_legacy(rv, s4p);
    precise float u22 = mad(-cb_, acc.a20, w22);
    ol = mad(ox2, ox2, ol);
    u12 = sqrt(u12);
    u9 = min(asfloat(0x3e3851ecu), u9);
    ol = mad(oz_, oz_, ol);
    u2 = sqrt(u2);
    precise float f8 = blend_ok ? pv8 : 0.0f;
    precise float u13 = sqrt(u22);
    precise float u21 = 1.0f - u12;
    precise float u14 = sqrt(u9);
    u2 = 1.0f - u2;
    precise float orr = rsqrt(ol);
    precise float u9b = 1.0f - u13;
    precise float o12 = sqrt(u2);
    precise float u2b = u14 + acc.a11;
    precise float h14 = mul_legacy(0.5f, oz_);
    precise float h18 = mul_legacy(0.5f, orr);
    precise float o9 = sqrt(u9b);
    precise float o11 = saturate(1.0f - u2b);
    precise float enc_z = mad(h14, orr, 0.5f);
    precise float enc_y = mad(h18, oy2, 0.5f);
    precise float o13 = sqrt(u21);
    precise float enc_x = mad(h18, ox2, 0.5f);

    RWTexture2D<float4> t160 = rwtex(table_slot(table1, 352u));
    precise float4 s_col = float4(to_srgb(out_r), to_srgb(out_g), to_srgb(out_b), col.w);
    t160[xy] = s_col;
    RWTexture2D<float4> t140 = rwtex(table_slot(table1, 320u));
    precise float4 l = t140[xy];
    l.x = mad(o11 - l.x, pv5, l.x);
    t140[xy] = l;
    RWTexture2D<float4> te0 = rwtex(table_slot(table1, 224u));
    l = te0[xy];
    precise float d10 = o13 - l.x, d14 = o12 - l.y, d9 = o9 - l.z;
    l.x = mad(d10, pv7, l.x); l.y = mad(d14, pv7, l.y); l.z = mad(d9, pv7, l.z);
    te0[xy] = l;
    RWTexture2D<float4> t100 = rwtex(table_slot(table1, 256u));
    l = t100[xy];
    precise float s8c = cb_float(cb2, 0x134u);
    precise float y7 = mad(l.x, 2.0f, -1.0f);
    precise float y9 = mul_legacy(asfloat(0x40384a12u), abs(y7));
    y7 = mul_legacy(y9, y7);
    y9 = 1.0f / mul_legacy(asfloat(0x40384a12u), s8c);
    precise float y8 = mul_legacy(mul_legacy(s8c, y7), f8);
    y7 = mul_legacy(mad(y7, s8c, -y8), y9);
    y8 = sqrt(abs(y7));
    y7 = asfloat((asuint(y7) & 0x80000000u) | (asuint(y8) & 0x7fffffffu));
    l.x = saturate(mad(y7, 0.5f, 0.5f));
    t100[xy] = l;
    RWTexture2D<float4> tc0 = rwtex(table_slot(table1, 192u));
    l = tc0[xy];
    precise float e4_ = enc_x - l.x, e3_ = enc_y - l.y, e15 = enc_z - l.z;
    l.w = mul_legacy(l.w, 1.0f - pv6);
    l.x = mad(e4_, pv6, l.x); l.y = mad(e3_, pv6, l.y); l.z = mad(e15, pv6, l.z);
    tc0[xy] = l;
    RWTexture2D<float4> t120 = rwtex(table_slot(table1, 288u));
    l = t120[xy];
    precise float4 o = float4(mad(pv5, -l.x, l.x), mad(pv5, -l.y, l.y), mad(pv5, -l.z, l.z), mul_legacy(l.w, 1.0f - pv5));
    t120[xy] = o;
}
