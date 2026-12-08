// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);

static const uint NULL_SLOT = 999999u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;
static const uint MAX_ELEMENT = 134217727u;

uint table_entry(uint table, uint b) { return table_lists.Load(((table + b) >> 5u) << 2u); }

float4 list_load(uint slot, uint i) { RWBuffer<float4> v = ResourceDescriptorHeap[slot]; return v[min(i, MAX_ELEMENT)]; }
void list_store(uint slot, uint i, float4 x) { RWBuffer<float4> v = ResourceDescriptorHeap[slot]; v[min(i, MAX_ELEMENT)] = x; }

groupshared uint lds[640];
uint lds_ld(uint a) { uint i = a >> 2u; return i < 640u ? lds[i] : 0u; }
void lds_st(uint a, uint v) { uint i = a >> 2u; if (i < 640u) lds[i] = v; }

[numthreads(256, 1, 1)]
void main(uint3 group : SV_GroupID, uint index : SV_GroupIndex)
{
    uint g = group.x + ud[1].z;
    uint t = (g << 8u) + index;
    uint t4 = t << 2u;

    lds_st(t4, 0u);

    uint ce = table_entry(ud[1].y, 0u);
    uint shift = view_shifts.Load(min(ce, 2097151u) << 2u);
    RWByteAddressBuffer counts = ResourceDescriptorHeap[min(ce, NULL_SLOT)];
    uint off = g << 5u;
    uint at = off + shift;
    uint n = counts.Load((min(at < shift ? off : at, MAX_BYTE) >> 2u) << 2u);
    uint list_a = min(table_entry(ud[1].y, 0x20u), NULL_SLOT);
    uint list_b = min(table_entry(ud[1].y, 0x40u), NULL_SLOT);
    GroupMemoryBarrierWithGroupSync();

    uint ke = table_entry(ud[1].x, 0xca0u);
    bool placed = (ke >> 31u) != 0u;
    ByteAddressBuffer consts = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : ke, NULL_SLOT)];
    uint2 c = consts.Load2((min((placed ? ke << 4u : 0u) + 0x970u, MAX_BYTE) >> 2u) << 2u);
    uint base = c.x * g * c.y;

    uint chunk = (n + 255u) >> 8u;
    uint first = chunk * t;
    uint end = min(n, first + chunk);
    bool mine = first < end;

    if (mine)
    {
        for (uint i = first;;)
        {
            uint x = asuint(list_load(list_b, base + i).x);
            InterlockedAdd(lds[(~(x >> 16u)) & 0xFFu], 1u);
            if (++i == end) break;
        }
    }
    GroupMemoryBarrierWithGroupSync();

    uint bin = lds_ld(t4);
    uint below = 0u;
    for (uint j = t & ~63u; j != t; ++j) below += lds_ld(j << 2u);
    GroupMemoryBarrierWithGroupSync();
    if ((t & 63u) == 63u) lds_st(1028u + ((t >> 6u) << 2u), below + bin);
    GroupMemoryBarrierWithGroupSync();
    if (t == 0u)
    {
        lds[256] = 0u;
        uint sum = 0u;
        for (uint k = 1u;;)
        {
            sum += lds[256u + k];
            lds[256u + k] = sum;
            if (++k > 3u) break;
        }
    }
    GroupMemoryBarrierWithGroupSync();
    lds_st(1280u + t4, lds_ld(1024u + ((t >> 6u) << 2u)) + below);
    GroupMemoryBarrierWithGroupSync();

    if (mine)
    {
        for (uint i = first;;)
        {
            uint x = asuint(list_load(list_b, base + i).x);
            uint o;
            InterlockedAdd(lds[320u + ((~(x >> 16u)) & 0xFFu)], 1u, o);
            uint p = base + o;
            float4 e = list_load(list_a, p);
            list_store(list_a, p, float4(asfloat(x), e.y, e.z, e.w));
            if (++i == end) break;
        }
    }
    lds_st(t4, 0u);
    AllMemoryBarrierWithGroupSync();

    if (mine)
    {
        for (uint i = first;;)
        {
            uint x = asuint(list_load(list_a, base + i).x);
            InterlockedAdd(lds[((~(x >> 22u)) & 0x3FCu) >> 2u], 1u);
            if (++i == end) break;
        }
    }
    GroupMemoryBarrierWithGroupSync();

    bin = lds_ld(t4);
    below = 0u;
    for (uint j2 = t & ~63u; j2 != t; ++j2) below += lds_ld(j2 << 2u);
    GroupMemoryBarrierWithGroupSync();
    if ((t & 63u) == 63u) lds_st(1028u + ((t >> 6u) << 2u), below + bin);
    GroupMemoryBarrierWithGroupSync();
    if (t == 0u)
    {
        lds[256] = 0u;
        uint sum = 0u;
        for (uint k = 1u;;)
        {
            sum += lds[256u + k];
            lds[256u + k] = sum;
            if (++k > 3u) break;
        }
    }
    GroupMemoryBarrierWithGroupSync();
    lds_st(1280u + t4, lds_ld(1024u + ((t >> 6u) << 2u)) + below);
    GroupMemoryBarrierWithGroupSync();

    if (mine)
    {
        for (uint i = first;;)
        {
            uint x = asuint(list_load(list_a, base + i).x);
            uint o;
            InterlockedAdd(lds[320u + (((~(x >> 22u)) & 0x3FCu) >> 2u)], 1u, o);
            uint p = base + o;
            float4 e = list_load(list_b, p);
            list_store(list_b, p, float4(asfloat(x), e.y, e.z, e.w));
            if (++i == end) break;
        }
    }
}
