// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

cbuffer UserData : register(b0, space0) { uint4 ud[2]; };

ByteAddressBuffer table_lists : register(t252, space1);

ByteAddressBuffer view_shifts : register(t253, space1);

static const uint NULL_SLOT = 999999u;
static const uint TITLE_SLOTS_END = 606782u;
static const uint HEAP_VIEW_SLOT = 606783u;
static const uint MAX_BYTE = 2147483584u;

uint table_entry(uint table, uint b) { return table_lists.Load(((table + b) >> 5u) << 2u); }
uint table_slot(uint table, uint b) { return min(table_entry(table, b), NULL_SLOT); }

uint heap_slot(uint b) { return min(b >> 5u, TITLE_SLOTS_END); }

struct View { uint slot; uint shift; };
View view_of(uint slot) { View v; v.slot = slot; v.shift = view_shifts.Load(min(min(slot, 2097151u) << 2u, MAX_BYTE)); return v; }
uint shifted(View v, uint off) { uint b = off + v.shift; return b < v.shift ? off : b; }
uint at(View v, uint off) { return min(shifted(v, off), MAX_BYTE); }

uint unwrapped(View v, uint off) { return min(off + v.shift, MAX_BYTE); }

uint near(View v, uint off) { return off + v.shift; }

ByteAddressBuffer srv(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
ByteAddressBuffer srv_nu(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[NonUniformResourceIndex(i)]; return r; }
RWByteAddressBuffer uav(uint i) { RWByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
Buffer<float4> typed_nu(uint i) { Buffer<float4> r = ResourceDescriptorHeap[NonUniformResourceIndex(i)]; return r; }
Texture2D<float4> tex(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[i]; return r; }

uint4 table_cbv(uint e, uint row)
{
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer b = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    return b.Load4(min((placed ? (e << 4u) : 0u) + (row << 4u), MAX_BYTE));
}

uint2 table_cbv2(uint e, uint row)
{
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer b = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    return b.Load2(min((placed ? (e << 4u) : 0u) + (row << 4u), MAX_BYTE));
}

float mul_legacy(float a, float b) { precise float p = a * b; return (a == 0.0f || b == 0.0f) ? 0.0f : p; }

uint3 triangle_indices(uint w0, uint tri)
{
    if (int(w0) >= 0) {

        Buffer<float4> ib = typed_nu(heap_slot(w0 << 5u));
        uint i = 3u * tri;
        return uint3(asuint(ib.Load(i).x), asuint(ib.Load(i + 1u).x), asuint(ib.Load(i + 2u).x));
    }

    View s = view_of(heap_slot(w0 << 5u));
    ByteAddressBuffer b = srv_nu(s.slot);
    uint e = b.Load(near(s, (((b.Load(near(s, 0u)) << 4u) & 0x1ffff0u) | 12u) + (tri << 2u)));
    uint2 h0 = b.Load2(near(s, 0u));
    uint2 h1 = b.Load2(near(s, ((e >> 17u) & 0x7ff0u) + 12u));
    uint base = (((h0.x << 4u) & 0x1ffff0u) | 12u) + (h0.y << 2u) + ((((h1.x << 2u) & 0x10000u) | (h1.y & 0xffffu)) << 1u);
    uint3 off = base + uint3((e << 1u) & 0xfeu, (e >> 6u) & 0xfeu, (e >> 13u) & 0xfeu);
    uint3 idx;
    [unroll] for (uint k = 0u; k < 3u; k++) {
        uint w = b.Load(unwrapped(s, off[k] & 0x7ffffffcu));
        idx[k] = ((off[k] >> 1u) & 1u) == 1u ? (w >> 16u) : (w & 0xffffu);
    }
    return idx;
}

struct Vertices
{
    View view;
    uint pos_word;
    float3 qbase; uint qorder; float3 qscale;
};

float3 vertex_position(Vertices v, uint i)
{
    uint fmt = v.pos_word & 31u;
    uint off = ((v.pos_word >> 3u) & 60u) * i + ((v.pos_word >> 7u) & 0x1fffffcu);
    ByteAddressBuffer b = srv_nu(v.view.slot);
    if (fmt == 3u) return asfloat(b.Load3(at(v.view, off)));
    if (fmt != 2u) return float3(0.0f, 0.0f, 0.0f);
    uint2 r = b.Load2(at(v.view, off));
    precise float x = mad(float(r.x >> 8u), v.qscale.x, v.qbase.x);
    precise float y = mad(float((r.x & 0xffu) | ((r.y & 0xffffu) << 8u)), v.qscale.y, v.qbase.y);
    precise float z = mad(float(r.y >> 16u), v.qscale.z, v.qbase.z);
    precise float3 p = float3(x, y, z);
    if (v.qorder == 1u) p = float3(x, z, y);
    else if (v.qorder != 0u) p = float3(z, y, x);
    return p.zyx;
}

bool pixel_position(uint table0, uint table1, uint consts, uint px, uint py, out float3 pos, out uint4 part)
{
    pos = float3(0.0f, 0.0f, 0.0f);
    part = uint4(0u, 0u, 0u, 0u);

    uint4 vis = asuint(tex(table_slot(table1, 32u)).Load(int3(px, py, 0)));
    if (vis.y == 0u) return false;

    uint2 c1 = table_cbv2(consts, 1u);
    uint obj = (vis.y & 0xffffu) - 1u;
    View instances = view_of(table_slot(table0, 1376u));
    uint key = srv(instances.slot).Load(near(instances, (vis.y >> 16u) * 48u + 32u)) & 0xffffu;
    View objects = view_of(table_slot(table0, 3456u));
    RWByteAddressBuffer ob = uav(objects.slot);

    bool has_obj = (vis.y & 0xffffu) != 0u;
    uint fields = 0u;
    if (has_obj) fields = ob.Load(near(objects, obj * 12u + 8u));
    View key_views = view_of(table_slot(table0, 960u));
    uint view = srv(key_views.slot).Load(near(key_views, key * 8u));
    uint mask_set = (fields & c1.x) >> (firstbitlow(c1.x) & 31u);
    if (!(key != 0u && view != 0xffffffffu && mask_set < 64u)) return false;

    uint w0 = 0u, w1 = 0u;
    if (has_obj) {
        w0 = ob.Load(near(objects, obj * 12u));
        w1 = ob.Load(near(objects, obj * 12u + 4u));
    }
    const float k24 = asfloat(0x33800001u);
    precise float bz = float(vis.z & 0xffffffu);
    precise float bw = float(vis.w & 0xffffffu);
    precise float b1 = saturate(k24 * bw);
    precise float b0 = saturate(k24 * bz);
    precise float b2 = saturate(-bz * k24 + 1.0f) - b1;
    uint decal_part = (fields & c1.y) >> (firstbitlow(c1.y) & 31u);

    uint3 idx = triangle_indices(w0, vis.x & 0x7ffffu);

    Vertices v;
    v.view = view_of(heap_slot(w1 << 5u));
    ByteAddressBuffer vb = srv_nu(v.view.slot);
    v.pos_word = vb.Load(near(v.view, 0u));
    v.qbase = 0.0f; v.qorder = 0u; v.qscale = 0.0f;
    if ((v.pos_word & 31u) == 2u) {
        uint4 q = vb.Load4(near(v.view, 96u));
        v.qbase = asfloat(q.xyz); v.qorder = q.w;
        v.qscale = asfloat(vb.Load3(near(v.view, 112u)));
    }

    float3 p0 = vertex_position(v, idx.x), p1 = vertex_position(v, idx.y), p2 = vertex_position(v, idx.z);
    precise float3 p;
    [unroll] for (uint c = 0u; c < 3u; c++) p[c] = mad(p2[c], b2, mad(p1[c], b1, mul_legacy(p0[c], b0)));
    pos = p;
    part = uint4(mask_set, view, decal_part, 0u);
    return true;
}

groupshared uint4 lane_pos[64];
groupshared uint4 lane_part[64];

groupshared uint mask_words[4];

float3 tree_sum()
{
    precise float3 s8[8];
    [unroll] for (uint g = 0u; g < 8u; g++) {
        precise float3 x[8];
        [unroll] for (uint k = 0u; k < 8u; k++) x[k] = asfloat(lane_pos[8u * g + k].xyz);
        s8[g] = ((x[0] + x[1]) + (x[2] + x[3])) + ((x[4] + x[5]) + (x[6] + x[7]));
    }
    precise float3 r = ((s8[0] + s8[1]) + (s8[2] + s8[3])) + ((s8[4] + s8[5]) + (s8[6] + s8[7]));
    return r;
}

float squared_distance(float3 p, float3 mean)
{
    precise float dy = p.y - mean.y;
    precise float dx = p.x - mean.x;
    precise float dz = p.z - mean.z;
    precise float d2 = mad(dz, dz, mad(dx, dx, dy * dy));
    return d2;
}

[numthreads(64, 1, 1)]
void main(uint3 group_id : SV_GroupID, uint t : SV_GroupIndex)
{
    uint table0 = ud[1].x, table1 = ud[1].y;

    uint tile = group_id.x + ud[1].w;
    View tiles = view_of(table_slot(table1, 96u));
    uint word = uav(tiles.slot).Load(at(tiles, tile * 4u));
    if (word == 0xffffffffu) return;

    if (t < 4u) mask_words[t] = 0u;

    uint consts = table_entry(table1, 128u);
    uint4 c0 = table_cbv(consts, 0u);
    uint x0 = (word << 3u) & 0x7fff8u, y0 = ((word >> 16u) & 0xffffu) << 3u;
    if (c0.y <= y0 || c0.x <= x0) return;
    uint px = (t & 7u) | x0, py = y0 + (t >> 3u);
    bool inside = !(c0.y <= py || c0.x <= px);

    float3 pos = float3(0.0f, 0.0f, 0.0f);
    uint4 part = uint4(0u, 0u, 0u, 0u);
    bool valid = false;
    if (inside) valid = pixel_position(table0, table1, consts, px, py, pos, part);

    lane_pos[t] = valid ? uint4(asuint(pos), 1u) : uint4(0u, 0u, 0u, 0u);
    lane_part[t] = part;
    GroupMemoryBarrierWithGroupSync();

    if (inside) {

        uint count = 0u, first = 64u;
        [loop] for (uint j = 0u; j < 64u; j++) {
            uint w = lane_pos[j].w;
            count += w;
            if (w != 0u && first == 64u) first = j;
        }

        if (count != 0u) {

            float3 sum = tree_sum();
            precise float rc = 1.0f / float(count & 0xffu);
            precise float3 mean = sum * rc;

            precise float far2 = asfloat(0xff800000u);
            [loop] for (uint k = 0u; k < 64u; k++) {
                uint4 r = lane_pos[k];
                if (r.w != 0u) far2 = max(far2, squared_distance(asfloat(r.xyz), mean));
            }
            precise float radius = sqrt(far2);

            uint4 fp = lane_part[first];
            uint mask_set = fp.x, view = fp.y, decal_part = fp.z;

            uint vr = view * 1472u;
            View views = view_of(table_slot(table0, 1280u));
            ByteAddressBuffer vw = srv(views.slot);
            uint4 mask = vw.Load4(at(views, vr + (mask_set << 4u) + 448u));
            float3 origin = asfloat(vw.Load3(at(views, vr + 128u)));
            float3 extent = asfloat(vw.Load3(at(views, vr + 144u)));
            uint first_decal = vw.Load(at(views, vr + 160u));
            View decals = view_of(table_slot(table0, 544u));
            ByteAddressBuffer dc = srv(decals.slot);
            Texture2D<float4> boxes = tex(table_slot(table0, 1888u));
            precise float3 cell = float3(asfloat(0x3a001002u) * extent.x,
                                         asfloat(0x3a802008u) * extent.y,
                                         asfloat(0x3a001002u) * extent.z);
            precise float3 rel = mean - origin;
            uint half_at = 0xc0u + 0x5cu * decal_part;

            [loop] for (uint i = t;;) {
                uint m = (i >> 5u) == 3u ? mask.w : (i >> 5u) == 2u ? mask.z : (i >> 5u) == 1u ? mask.y : mask.x;
                uint bit = 1u << (i & 31u);
                if ((m & bit) != 0u) {
                    uint r = (first_decal + i) * 420u;
                    int bx = int(asfloat(dc.Load(at(decals, r))));
                    uint half_word = dc.Load(at(decals, r + half_at));
                    precise float scale = asfloat(dc.Load(at(decals, r + 12u)));
                    precise float reach = mad(f16tof32(half_word), scale, radius);
                    precise float reach2 = reach * reach;
                    uint box = asuint(boxes.Load(int3(bx, view, 0)).x);
                    precise float dy = mad(float((box >> 11u) & 0x3ffu) + 0.5f, -cell.y, rel.y);
                    precise float dx = mad(float(box >> 21u) + 0.5f, -cell.x, rel.x);
                    precise float dz = mad(float(box & 0x7ffu) + 0.5f, -cell.z, rel.z);
                    precise float d2 = mad(dz, dz, mad(dx, dx, dy * dy));
                    precise bool hit = d2 <= reach2;
                    if (hit) InterlockedOr(mask_words[i >> 5u], bit);
                }
                i += 64u;
                if (i > 127u) break;
            }
        }
    }

    GroupMemoryBarrierWithGroupSync();

    if (inside && t < 4u) {
        View masks = view_of(table_slot(table1, 64u));
        uav(masks.slot).Store(at(masks, tile * 16u + (t << 2u)), mask_words[t]);
    }

    if (t == 0u && (mask_words[0] | mask_words[1] | mask_words[2] | mask_words[3]) == 0u) {
        uav(tiles.slot).Store(at(tiles, tile * 4u), 0xffffffffu);
    }
}
