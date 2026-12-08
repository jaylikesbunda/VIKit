// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

static const uint NULL_SLOT = 999999u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;

groupshared uint words[32];

uint table_entry(uint b) { return table_lists.Load(((ud[1].y + b) >> 5u) << 2u); }

ByteAddressBuffer cbv_view(uint e) { return ResourceDescriptorHeap[min((e >> 31u) != 0u ? HEAP_VIEW_SLOT : e, NULL_SLOT)]; }
uint cbv_base(uint e) { return (e >> 31u) != 0u ? e << 4u : 0u; }

uint shifted_load(ByteAddressBuffer v, uint shift, uint off)
{
    uint at = off + shift;
    return v.Load(min(at < shift ? off : at, MAX_BYTE));
}

[numthreads(16, 16, 1)]
void main(uint3 group : SV_GroupID, uint3 tid : SV_GroupThreadID)
{
    uint g = group.x + ud[1].z;

    uint ce = table_entry(0xa0u);
    uint c = cbv_view(ce).Load4(min(cbv_base(ce) + 16u, MAX_BYTE)).z;
    RWBuffer<float4> tiles = ResourceDescriptorHeap[min(table_entry(0x40u), NULL_SLOT)];
    Texture2D<float4> facing_tex = ResourceDescriptorHeap[min(table_entry(0x20u), NULL_SLOT)];
    uint tile = asuint(tiles[min((c << 1u) + g, MAX_ELEMENT)].x);
    bool first_row = tid.y == 0u;

    if (first_row)
    {
        words[tid.x] = 0u;
        words[tid.x + 16u] = 0u;
    }
    GroupMemoryBarrierWithGroupSync();

    uint row = tile >> 16u;
    uint x = ((tile << 4u) & 0xffff0u) + tid.x;
    uint y = (row << 4u) + tid.y;
    uint w, h, levels;
    facing_tex.GetDimensions(0u, w, h, levels);
    w = ((w - 1u) & 0xffffu) + 1u;
    h = ((h - 1u) & 0xffffu) + 1u;

    if (w > x && h > y)
    {
        uint facing = asuint(facing_tex.Load(int3(uint2(x, y), 0)).x);
        uint ve = table_entry(0x0u);
        ByteAddressBuffer vols = ResourceDescriptorHeap[min(ve, NULL_SLOT)];
        uint vs = view_shifts.Load(min(ve, 2097151u) << 2u);
        uint n = vols.Load(vs);

        uint t;
        if (n == 0u)
        {
            t = 0u;
        }
        else
        {
            float fy = float(y);
            float fx = float(x);
            precise float rh = 1.0f / float(h);
            precise float rw = 1.0f / float(w);
            uint cm = table_entry(0xc0u);
            ByteAddressBuffer mv = cbv_view(cm);
            uint mb = cbv_base(cm);
            float4 r0 = asfloat(mv.Load4(min(mb, MAX_BYTE)));
            float4 r1 = asfloat(mv.Load4(min(mb + 16u, MAX_BYTE)));
            float4 r2 = asfloat(mv.Load4(min(mb + 32u, MAX_BYTE)));
            float4 r3 = asfloat(mv.Load4(min(mb + 48u, MAX_BYTE)));
            precise float sy = fy * rh;
            precise float sx = fx * rw;
            float v = mad(sy, -2.0f, 1.0f);
            float u = mad(sx, 2.0f, -1.0f);
            float px = mad(r3.w, mad(r0.x, u, mad(r0.y, v, r0.z)), r3.x);
            float py = mad(r3.w, mad(r1.x, u, mad(r1.y, v, r1.z)), r3.y);
            float pz = mad(r3.w, mad(r2.x, u, mad(r2.y, v, r2.z)), r3.z);

            t = 0u;
            for (uint k = 1u;; ++k)
            {
                uint o = k * 44u;
                uint d0 = shifted_load(vols, vs, o);
                uint d1 = shifted_load(vols, vs, o + 4u);
                uint d2 = shifted_load(vols, vs, o + 8u);
                float d3 = asfloat(shifted_load(vols, vs, o + 12u));
                float d4 = asfloat(shifted_load(vols, vs, o + 16u));
                uint d5 = shifted_load(vols, vs, o + 20u);
                float d6 = asfloat(shifted_load(vols, vs, o + 24u));
                uint d7 = shifted_load(vols, vs, o + 28u);
                float d8 = asfloat(shifted_load(vols, vs, o + 32u));
                uint d9 = shifted_load(vols, vs, o + 36u);
                float d10 = asfloat(shifted_load(vols, vs, o + 40u));
                float pa = mad(f16tof32(d0 >> 16u), px, mad(f16tof32(d1 >> 16u), py, mad(f16tof32(d2 >> 16u), pz, d3)));
                float pb = mad(f16tof32(d0), px, mad(f16tof32(d1), py, mad(f16tof32(d2), pz, d4)));
                float pc = mad(f16tof32(d5 >> 16u), px, mad(f16tof32(d5), py, d6));
                float pd = mad(f16tof32(d7 >> 16u), px, mad(f16tof32(d7), py, d8));
                float pe = mad(f16tof32(d9 >> 16u), px, mad(f16tof32(d9), py, d10));
                if (int(asuint(pb) & asuint(pa) & asuint(pc) & asuint(pd) & asuint(pe)) < 0)
                {
                    t = 1u;
                    break;
                }
                if (k >= n)
                    break;
            }
        }

        uint high = facing >> 16u;
        uint low = (facing << 16u) >> 16u;
        uint bit = ((t + low) != high) ? 1u : 0u;
        uint s = tid.y & 31u;
        InterlockedOr(words[tid.x + 16u], bit << s);
        InterlockedOr(words[tid.x], t << s);
    }
    GroupMemoryBarrierWithGroupSync();

    if (first_row)
    {
        RWTexture2D<float4> mask_target = ResourceDescriptorHeap[min(table_entry(0x80u), NULL_SLOT)];
        RWTexture2D<float4> term_target = ResourceDescriptorHeap[min(table_entry(0x60u), NULL_SLOT)];
        uint term_word = words[tid.x];
        uint mask_word = words[tid.x + 16u];
        mask_target[uint2(x, row)] = asfloat(mask_word).xxxx;
        term_target[uint2(x, row)] = asfloat(term_word).xxxx;
    }
}
