// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

static const uint NULL_SLOT = 999999u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;
static const uint RECORD_BYTES = 44u;

uint table_entry(uint b) { return table_lists.Load(((ud[1].y + b) >> 5u) << 2u); }
uint view_shift(uint e) { return view_shifts.Load(min(e, 2097151u) << 2u); }
uint shifted(uint off, uint shift) { uint a = off + shift; return (min(a < shift ? off : a, MAX_BYTE) >> 2u) << 2u; }

uint cbv_slot(uint e) { return min((e >> 31u) != 0u ? HEAP_VIEW_SLOT : e, NULL_SLOT); }
uint cbv_byte(uint e) { return (e >> 31u) != 0u ? e << 4u : 0u; }

float legacy(float a, float b) { precise float p = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : p; }

float min0(float a, float b) { uint o = asuint(a) | asuint(b); return (o & 0x7FFFFFFFu) == 0u ? asfloat(o) : min(a, b); }
float max0(float a, float b)
{
    uint o = asuint(a) | asuint(b);
    return (o & 0x7FFFFFFFu) == 0u ? asfloat(asuint(a) & asuint(b)) : max(a, b);
}

float3 to_world(float nx, float ny, float3 r0, float3 r1, float3 r2, float4 r3)
{
    precise float x = r0.z + mad(r0.x, nx, legacy(r0.y, ny));
    precise float y = r1.z + mad(r1.x, nx, legacy(r1.y, ny));
    precise float z = r2.z + mad(r2.x, nx, legacy(r2.y, ny));
    return float3(mad(r3.w, x, r3.x), mad(r3.w, y, r3.y), mad(r3.w, z, r3.z));
}

struct Volume { float3 a, b, c; float4 d, e; };

float lo16(uint w) { return f16tof32(w & 0xFFFFu); }
float hi16(uint w) { return f16tof32(w >> 16u); }

Volume load_volume(ByteAddressBuffer records, uint shift, uint r)
{
    uint w[11];
    [unroll] for (uint i = 0u; i < 11u; ++i) w[i] = records.Load(shifted(r * RECORD_BYTES + 4u * i, shift));
    Volume v;
    v.a = float3(hi16(w[5]), lo16(w[5]), asfloat(w[6]));
    v.b = float3(hi16(w[7]), lo16(w[7]), asfloat(w[8]));
    v.c = float3(hi16(w[9]), lo16(w[9]), asfloat(w[10]));
    v.d = float4(hi16(w[0]), hi16(w[1]), hi16(w[2]), asfloat(w[3]));
    v.e = float4(lo16(w[0]), lo16(w[1]), lo16(w[2]), asfloat(w[4]));
    return v;
}

float plane2(float3 p, float x, float y) { precise float s = mad(p.x, x, legacy(p.y, y)) + p.z; return s; }

float plane3(float4 p, float x, float y, float z) { precise float s = mad(p.x, x, legacy(p.y, y)) + mad(p.z, z, p.w); return s; }

uint sign_all(float a, float b, float c) { return (asuint(a) & asuint(b) & asuint(c)) >> 31u; }

[numthreads(32, 1, 1)]
void main(uint3 group : SV_GroupID, uint index : SV_GroupIndex)
{
    uint re = table_entry(0x0u);
    ByteAddressBuffer records = ResourceDescriptorHeap[min(re, NULL_SLOT)];
    uint rs = view_shift(re);

    uint t = ((group.x + ud[1].z) << 5u) + index;
    uint ke = table_entry(0x60u);
    ByteAddressBuffer consts = ResourceDescriptorHeap[cbv_slot(ke)];
    uint4 cb0 = consts.Load4(min(cbv_byte(ke), MAX_BYTE));
    if (cb0.w * cb0.z <= t) return;
    uint4 cb1 = consts.Load4(min(cbv_byte(ke) + 16u, MAX_BYTE));

    uint ty = cb0.y + t / cb0.z;
    uint tx = cb0.x + t % cb0.z;

    precise float rw = 1.0f / float(cb1.x);
    precise float rh = 1.0f / float(cb1.y);
    uint px = tx << 4u, py = ty << 4u;
    float fx0 = float(px), fy0 = float(py);
    float fx1 = float(min(px | 15u, cb1.x - 1u)), fy1 = float(min(py | 15u, cb1.y - 1u));
    float xl = mad(legacy(fx0, rw), 2.0f, -1.0f);
    float yt = mad(legacy(fy0, rh), -2.0f, 1.0f);
    precise float sx1 = fx1 * rw, sy1 = fy1 * rh;
    float xr = mad(sx1, 2.0f, -1.0f);
    float yb = mad(sy1, -2.0f, 1.0f);

    uint me = table_entry(0x80u);
    ByteAddressBuffer matrix = ResourceDescriptorHeap[cbv_slot(me)];
    uint mb = cbv_byte(me);
    float3 r0 = asfloat(matrix.Load3(min(mb, MAX_BYTE)));
    float3 r1 = asfloat(matrix.Load3(min(mb + 16u, MAX_BYTE)));
    float3 r2 = asfloat(matrix.Load3(min(mb + 32u, MAX_BYTE)));
    float4 r3 = asfloat(matrix.Load4(min(mb + 48u, MAX_BYTE)));
    float3 lt = to_world(xl, yt, r0, r1, r2, r3);
    float3 rt = to_world(xr, yt, r0, r1, r2, r3);
    float3 rb = to_world(xr, yb, r0, r1, r2, r3);
    float3 lb = to_world(xl, yb, r0, r1, r2, r3);

    const float BIG = 3.4028234663852886e+38f;
    float minx = min0(min0(lb.x, rb.x), min(min0(rt.x, lt.x), BIG));
    float miny = min0(min0(lb.y, rb.y), min(min0(rt.y, lt.y), BIG));
    float minz = min0(min0(lb.z, rb.z), min(min0(rt.z, lt.z), BIG));
    float maxx = max0(max0(lb.x, rb.x), max(max0(rt.x, lt.x), -BIG));
    float maxy = max0(max0(lb.y, rb.y), max(max0(rt.y, lt.y), -BIG));
    float maxz = max0(max0(lb.z, rb.z), max(max0(rt.z, lt.z), -BIG));

    float H0 = asfloat(records.Load(24u + rs)), H1 = asfloat(records.Load(12u + rs));
    float H2 = asfloat(records.Load(16u + rs)), H3 = asfloat(records.Load(8u + rs));

    uint cls;
    if (cb1.w != 1u)
    {

        if (minz > H2 || maxz < H1)
        {
            cls = 0u;
        }
        else
        {
            uint count = records.Load(rs);
            uint in00 = 0u, in10 = 0u, in01 = 0u, in11 = 0u;
            if (count != 0u)
            {
                for (uint rec = 0u;;)
                {
                    ++rec;
                    Volume v = load_volume(records, rs, rec);
                    in00 |= sign_all(plane2(v.a, minx, miny), plane2(v.b, minx, miny), plane2(v.c, minx, miny));
                    in10 |= sign_all(plane2(v.a, maxx, miny), plane2(v.b, maxx, miny), plane2(v.c, maxx, miny));
                    in01 |= sign_all(plane2(v.a, minx, maxy), plane2(v.b, minx, maxy), plane2(v.c, minx, maxy));
                    in11 |= sign_all(plane2(v.a, maxx, maxy), plane2(v.b, maxx, maxy), plane2(v.c, maxx, maxy));
                    if (rec == count) break;
                }
            }
            bool all = in00 != 0u && in10 != 0u && in01 != 0u && in11 != 0u;
            bool none = (in00 | in10 | in01 | in11) == 0u;
            cls = none ? 0u : 2u;
            if (all)
            {

                uint c = 0u, bm = 1u;
                if (maxz <= H2)
                {
                    c = 2u; bm = 2u;
                    if (maxz <= H3)
                    {
                        bool g1 = maxz > H1, g0 = maxz > H0;
                        c = g0 ? 1u : (g1 ? 2u : 0u);
                        bm = g0 ? 4u : (g1 ? 8u : 16u);
                    }
                }

                uint bn = 2u;
                if (minz <= H3) bn = (minz <= H0) ? ((minz > H1) ? 8u : 16u) : 4u;
                cls = (bm == bn) ? c : 2u;
            }
        }
    }
    else
    {

        uint c = 0u, bm = 1u;
        if (maxz <= H2)
        {
            c = 2u; bm = 2u;
            if (maxz <= H3)
            {
                c = 1u; bm = 4u;
                if (maxz <= H0)
                {
                    bool g = maxz > H1;
                    c = g ? 2u : 0u; bm = g ? 8u : 16u;
                }
            }
        }

        uint bn = 1u;
        if (minz <= H2)
        {
            bn = 2u;
            if (minz <= H3)
            {
                bn = 4u;
                if (minz <= H0) bn = (minz > H1) ? 8u : 16u;
            }
        }
        cls = c;
        if (c == 2u || bm != bn)
        {
            precise float dz = maxz - minz;
            uint count = records.Load(rs);
            uint inside[8] = { 0u, 0u, 0u, 0u, 0u, 0u, 0u, 0u };
            if (count != 0u)
            {
                for (uint rec = 0u;;)
                {
                    Volume v = load_volume(records, rs, rec + 1u);
                    float a00 = plane2(v.a, minx, miny), b00 = plane2(v.b, minx, miny), c00 = plane2(v.c, minx, miny);
                    float a10 = plane2(v.a, maxx, miny), b10 = plane2(v.b, maxx, miny), c10 = plane2(v.c, maxx, miny);
                    float a01 = plane2(v.a, minx, maxy), b01 = plane2(v.b, minx, maxy), c01 = plane2(v.c, minx, maxy);
                    float a11 = plane2(v.a, maxx, maxy), b11 = plane2(v.b, maxx, maxy), c11 = plane2(v.c, maxx, maxy);

                    [unroll] for (uint k = 0u; k < 8u; ++k)
                    {
                        precise float z = (((k >> 2u) & 1u) != 0u ? dz : 0.0f) + minz;
                        float x = (k & 1u) != 0u ? maxx : minx;
                        float y = (k & 2u) != 0u ? maxy : miny;
                        uint in2 = (k & 3u) == 0u ? sign_all(a00, b00, c00)
                                 : (k & 3u) == 1u ? sign_all(a10, b10, c10)
                                 : (k & 3u) == 2u ? sign_all(a01, b01, c01)
                                 : sign_all(a11, b11, c11);
                        uint in3 = (asuint(plane3(v.d, x, y, z)) & asuint(plane3(v.e, x, y, z))) >> 31u;
                        inside[k] |= in2 & in3;
                    }
                    ++rec;
                    if (rec == count) break;
                }
            }
            bool all = true, none = true;
            [unroll] for (uint k = 0u; k < 8u; ++k) { all = all && inside[k] != 0u; none = none && inside[k] == 0u; }
            cls = all ? 1u : (none ? 0u : 2u);
        }
    }

    uint ae = table_entry(0x20u);
    RWByteAddressBuffer args = ResourceDescriptorHeap[min(ae, NULL_SLOT)];
    uint old;
    args.InterlockedAdd((cls << 6u) + 32u + view_shift(ae), 1u, old);
    RWBuffer<float4> list = ResourceDescriptorHeap[min(table_entry(0x40u), NULL_SLOT)];
    list[min(cb1.z * cls + old, MAX_ELEMENT)] = asfloat((ty << 16u) | tx).xxxx;
}
