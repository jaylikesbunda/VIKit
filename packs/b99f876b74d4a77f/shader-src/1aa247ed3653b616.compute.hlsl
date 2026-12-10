// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

#include "view_heap_layout.hlsli"

#define P

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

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
    bool placed = (e >> 31u) != 0u;
    r.slot = min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT);
    r.shift = placed ? (e << 4u) : view_shifts.Load(min(min(e, 2097151u) << 2u, MAX_BYTE));
    return r;
}
uint raw_at(Raw r, uint off)
{
    uint a = off + r.shift;
    return (min(a < r.shift ? off : a, MAX_BYTE) >> 2u) << 2u;
}
uint raw_u(Raw r, uint off)
{
    ByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    return b.Load(raw_at(r, off));
}
float raw_f(Raw r, uint off) { return asfloat(raw_u(r, off)); }
uint raw_add(Raw r, uint off)
{
    RWByteAddressBuffer b = ResourceDescriptorHeap[r.slot];
    uint n;
    b.InterlockedAdd(raw_at(r, off), 1u, n);
    return n;
}

float lmul(float a, float b) { P float r = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : r; }
float rcp_c(float x) { P float r = 1.0f / x; return r; }
float sat(float x) { P float r = saturate(x); return r; }

float med3(float a, float b, float c)
{
    P float lo = min(a, b);
    P float r = (isnan(a) || isnan(b) || isnan(c)) ? min(lo, c) : max(lo, min(max(a, b), c));
    return r;
}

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

uint cell_word(Buffer<float4> cells, uint i) { return asuint(cells.Load(int(min(i, MAX_ELEMENT))).x); }

bool slice_lit(Buffer<float4> cells, uint first)
{
    uint bits = cell_word(cells, first);
    if (bits == 0u) return false;
    for (uint i = 0u; i < 12u; i++) {
        uint w = ((bits >> i) & 1u) != 0u ? cell_word(cells, first + i + 1u) : 0u;
        if (w == 0u) return true;
    }
    return ((bits >> 12u) & 1u) != 0u && cell_word(cells, first + 13u) != 0u;
}

bool any_slice_lit(Buffer<float4> cells, uint column, uint last)
{
    for (uint slice = 0u; ; ) {
        bool lit = slice_lit(cells, (column + slice) * 13u);
        slice++;
        if (lit || slice > last) return lit;
    }
}

uint reserve_slot(Cbv frame, Raw counters, bool lit)
{
    if (lit) return cbv_u(frame, 0xbcu) - 1u - raw_add(counters, 32u);
    return raw_add(counters, 0u);
}

[numthreads(64, 1, 1)]
void main(uint3 gid : SV_GroupID, uint idx : SV_GroupIndex)
{
    uint x = (gid.x << 3u) + (idx & 7u);
    uint y = (gid.y << 3u) + ((idx >> 3u) & 7u);

    Cbv frame = cbv(tbl_b(0xc0u));
    uint wide = cbv_u(frame, 0x90u) << 3u;
    uint high = cbv_u(frame, 0x94u) << 2u;
    if (wide <= x || high <= y) return;

    uint bit = 1u << (((y << 3u) & 24u) | (x & 7u));
    Texture2D<float4> in_mask = ResourceDescriptorHeap[min(tbl_b(0x20u), NULL_SLOT)];
    if ((asuint(in_mask.Load(int3(int(x >> 3u), int(y >> 2u), 0)).x) & bit) == 0u) return;

    Raw scale = raw(tbl_b(0x0u));
    Raw grid = raw(tbl_a(0x1e0u));
    uint rows = raw_u(grid, 0x510u);
    uint slices = raw_u(grid, 0x514u);
    uint cell = raw_u(grid, 0x518u);

    P float fx = float(x << 3u) + 0.5f;
    P float fy = float(y << 3u) + 0.5f;
    uint cx = udiv_c(uint(lmul(raw_f(scale, 0x44u), lmul(cbv_f(frame, 0x18u), fx))), cell);
    uint cy = udiv_c(uint(lmul(raw_f(scale, 0x48u), lmul(cbv_f(frame, 0x1cu), fy))), cell);

    Texture2D<float4> cell_depth = ResourceDescriptorHeap[min(tbl_a(0x5a0u), NULL_SLOT)];
    Buffer<float4> limits = ResourceDescriptorHeap[min(tbl_a(0xc0u), NULL_SLOT)];
    Texture2D<float4> tile_depth = ResourceDescriptorHeap[min(tbl_b(0x40u), NULL_SLOT)];
    float deep = f16tof32(asuint(limits.Load(1024).x) & 0xffffu);
    float range = med3(cell_depth.Load(int3(int(cx), int(cy), 0)).y, raw_f(scale, 0x34u), deep);
    float depth = tile_depth.Load(int3(int(x & 0x1fffffffu), int(y & 0x1fffffffu), 0)).x;
    float reach = sat(lmul(depth, rcp_c(range)));
    uint last = min(slices - 1u, uint(lmul(float(slices), reach)));

    Buffer<float4> cells = ResourceDescriptorHeap[min(tbl_a(0x2c0u), NULL_SLOT)];
    bool lit = any_slice_lit(cells, slices * cx * rows + slices * cy, last);
    uint slot = reserve_slot(frame, raw(tbl_b(0x60u)), lit);

    RWBuffer<float4> entries = ResourceDescriptorHeap[min(tbl_b(0x80u), NULL_SLOT)];
    entries[min(slot, MAX_ELEMENT)] = asfloat((y << 19u) | (x << 3u)).xxxx;

    RWTexture2D<uint> out_mask = ResourceDescriptorHeap[min(tbl_b(0xa0u), NULL_SLOT)];
    uint was;
    InterlockedOr(out_mask[uint2(x >> 3u, y >> 2u)], bit, was);
}
