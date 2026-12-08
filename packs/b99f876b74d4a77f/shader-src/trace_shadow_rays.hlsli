// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

#include "view_heap_layout.hlsli"

struct BindlessCBV_1_1_1
{
    float4 _m0[4096];
};

float4 table_cbv(uint e, uint row)
{
    bool placed = (e >> 31u) != 0u;
    ByteAddressBuffer b = ResourceDescriptorHeap[min(placed ? HEAP_VIEW_SLOT : e, NULL_SLOT)];
    return asfloat(b.Load4((placed ? (e << 4u) : 0u) + (row << 4u)));
}

ByteAddressBuffer view_shifts : register(t253, space1);
uint shifted(uint slot, uint off) { uint s = view_shifts.Load<uint>(min(slot, 2097151u) * 4); uint b = off + s; return b < s ? off : b; }

static const uint SHIFT_STRUCTURE = 0x80u;
bool shows_structure(uint slot) { return slot < TITLE_LIMIT && view_shifts.Load<uint>(slot * 4) == SHIFT_STRUCTURE; }
ByteAddressBuffer heap_srv_raw(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
RWByteAddressBuffer heap_uav_raw(uint i) { RWByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
Texture2D<float4> heap_tex2d(uint i) { Texture2D<float4> r = ResourceDescriptorHeap[i]; return r; }
Texture2DArray<float4> heap_tex2darray(uint i) { Texture2DArray<float4> r = ResourceDescriptorHeap[i]; return r; }
Buffer<float4> heap_buf(uint i) { Buffer<float4> r = ResourceDescriptorHeap[i]; return r; }
RWTexture2D<float> heap_rwtex2d_float(uint i) { RWTexture2D<float> r = ResourceDescriptorHeap[i]; return r; }
RWTexture2D<float4> heap_rwtex2d(uint i) { RWTexture2D<float4> r = ResourceDescriptorHeap[i]; return r; }
RWBuffer<float> heap_rwbuf_float(uint i) { RWBuffer<float> r = ResourceDescriptorHeap[i]; return r; }

uint2 spvTextureSize(Texture2D<float4> Tex, uint Level, out uint Param)
{
    uint2 ret;
    Tex.GetDimensions(Level, ret.x, ret.y, Param);
    return ret;
}

struct ShadowRaysPass
{
    uint records;
    uint palette;
    uint key52;
    uint key53;
    float lod_scale;
    float3 zero_term;
};

struct ShadowRaysCandidate
{
    float t;
    float i;
    float j;
    uint contribution;
    uint geometry;
    uint instance_id;
    uint primitive;
};

struct ShadowRaysHit
{
    bool hit;
    float t;
    float i;
    float j;
    uint contribution;
    uint geometry;
    uint primitive;
    uint kind;
    uint count;
    uint cap;
};

uint shadow_rays_body_at(ShadowRaysCandidate c, ShadowRaysPass p, SamplerState s0, uint kind, float bound)
{
    uint _10174 = c.contribution;
    uint _10176 = 16383u & _10174;
    uint _10272 = c.geometry;
    uint _10278 = _10272 + _10176;
    uint _10280 = ((16777215u & _10174) >> 20u) & 15u;
    uint _10316 = _10278 * 116u;
    uint _10329 = asuint(asfloat(heap_srv_raw(p.records).Load<uint>(shifted(p.records, (min(_10316, 2147483584u) >> 2u) * 4 + 0))));
    uint _10331 = 16777215u & c.instance_id;
    uint _10336 = (((_10331 >> 7u) & 131071u) << 4u) | _10280;

    bool _10339 = (p.key53 & 2147483647u) == _10336;
    bool _10340 = p.key52 == (((_10331 & 127u) << 21u) | _10336);

    if ((_10339 || _10340) && (((p.key53 >> 31u) != 0u) || ((kind == 254u) && (bound < c.t))))
    {
        return 0u;
    }
    uint _11554 = _10176;
    uint _11555 = _10278;
    uint _11558 = _10329;

    uint _11559 = 0u;
    uint _11560 = 0u;

    uint _16154;
    uint _16155;
    uint _16156;
    if (0u == (245760u & _11558))
    {
        uint _11569 = p.records;
        uint _12612;
        uint _12613;
        uint _12614;
        if (0.0f < asfloat(heap_srv_raw(_11569).Load<uint>(shifted(_11569, (min(((_11555 * 116u) + 84u), 2147483584u) >> 2u) * 4 + 0))))
        {
            uint _11674 = c.geometry;
            uint _11680 = p.records;
            uint _11682 = (_11674 + _11554) * 116u;
            uint _11689 = asuint(asfloat(heap_srv_raw(_11680).Load<uint>(shifted(_11680, (min(_11682, 2147483584u) >> 2u) * 4 + 0))));
            uint _12607;
            uint _12608;
            uint _12609;
            if (0u == (245760u & _11689))
            {
                uint _11798 = c.primitive;
                uint _11804 = p.records;
                float _11805 = 1.0f - c.i;
                float _11829 = _11805 - c.j;
                uint _11832 = min(min(((asuint(asfloat(heap_srv_raw(_11804).Load<uint>(shifted(_11804, (min((_11682 + 12u), 2147483584u) >> 2u) * 4 + 0)))) << 5u) >> 5u), TITLE_LIMIT), NULL_SLOT);
                uint _11835 = min(0u, 2147483584u) >> 2u;
                float2 _11842 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, _11835 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, (_11835 + 1u) * 4 + 0))));
                uint _11849 = ((asuint(_11842.x) << 4u) & 2097136u) | 12u;
                uint _11857 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, (min(((_11798 << 2u) + _11849), 2147483584u) >> 2u) * 4 + 0))));
                uint _11862 = min((12u + (32752u & (_11857 >> 17u))), 2147483584u) >> 2u;
                float2 _11869 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, _11862 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, (_11862 + 1u) * 4 + 0))));
                uint _11882 = (_11849 + (asuint(_11842.y) << 2u)) + ((((asuint(_11869.x) << 2u) & 65536u) | (65535u & asuint(_11869.y))) << 1u);
                uint _11884 = _11882 + (254u & (_11857 << 1u));
                uint _11891 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, (min((2147483644u & _11884), 2147483584u) >> 2u) * 4 + 0))));
                uint _11898 = _11882 + (254u & (_11857 >> 6u));
                uint _11900 = (1u == (1u & (_11884 >> 1u))) ? (_11891 >> 16u) : (65535u & _11891);
                uint _11907 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, (min((2147483644u & _11898), 2147483584u) >> 2u) * 4 + 0))));
                uint _11914 = _11882 + (254u & (_11857 >> 13u));
                uint _11923 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11832)).Load<uint>(shifted(_11832, (min((2147483644u & _11914), 2147483584u) >> 2u) * 4 + 0))));
                uint _11932 = (1u == (1u & (_11914 >> 1u))) ? (_11923 >> 16u) : (65535u & _11923);
                bool _11933 = 1u == (1u & (asuint(asfloat(heap_srv_raw(_11804).Load<uint>(shifted(_11804, (min((_11682 + 4u), 2147483584u) >> 2u) * 4 + 0)))) >> 6u));
                uint _11938 = min(min(((asuint(asfloat(heap_srv_raw(_11804).Load<uint>(shifted(_11804, (min((_11682 + 16u), 2147483584u) >> 2u) * 4 + 0)))) << 5u) >> 5u), TITLE_LIMIT), NULL_SLOT);
                uint _11944 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (12u >> 2u) * 4 + 0))));
                uint _11946 = _11944 >> 3u;
                uint _11947 = 15u & _11944;
                uint _11948 = 33554428u & (_11944 >> 7u);
                bool _11950 = 2u == _11947;
                uint _11952 = ((_11933 ? _11932 : _11900) << 8u) >> 8u;
                uint _11954 = ((60u & _11946) << 8u) >> 8u;
                uint _11956 = (_11952 * _11954) + _11948;
                uint _11970;
                uint _11971;
                if (_11950)
                {
                    uint _11958 = min(_11956, 2147483584u) >> 2u;
                    float2 _11965 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, _11958 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (_11958 + 1u) * 4 + 0))));
                    _11970 = asuint(_11965.x);
                    _11971 = asuint(_11965.y);
                }
                else
                {
                    _11970 = _11947;
                    _11971 = _11946;
                }
                uint _12001;
                uint _12002;
                uint _12003;
                if (_11950)
                {
                    _12001 = _11970;
                    _12002 = _11971;
                    _12003 = _11559;
                }
                else
                {
                    float _11976 = asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(124u, 2147483584u) >> 2u) * 4 + 0)));
                    uint _11982 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(_11956, 2147483584u) >> 2u) * 4 + 0))));
                    float _11987 = float(int(uint(int((_11982 & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                    float _11988 = max(_11987, -1.0f);
                    float _11995 = float(int(uint(int(((_11982 >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                    float _11997 = _11976 * _11988;
                    float _11999 = _11976 * max(_11995, -1.0f);
                    _12001 = asuint(_11997);
                    _12002 = asuint(_11999);
                    _12003 = asuint(_11988);
                }
                uint _12005 = (((1u == (1u & (_11898 >> 1u))) ? (_11907 >> 16u) : (65535u & _11907)) << 8u) >> 8u;
                uint _12007 = (_11954 * _12005) + _11948;
                uint _12021;
                uint _12022;
                if (_11950)
                {
                    uint _12009 = min(_12007, 2147483584u) >> 2u;
                    float2 _12016 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, _12009 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (_12009 + 1u) * 4 + 0))));
                    _12021 = asuint(_12016.x);
                    _12022 = asuint(_12016.y);
                }
                else
                {
                    _12021 = _11956;
                    _12022 = _12003;
                }
                uint _12052;
                uint _12053;
                uint _12054;
                if (_11950)
                {
                    _12052 = _12021;
                    _12053 = _12022;
                    _12054 = _11560;
                }
                else
                {
                    float _12027 = asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(124u, 2147483584u) >> 2u) * 4 + 0)));
                    uint _12033 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(_12007, 2147483584u) >> 2u) * 4 + 0))));
                    float _12038 = float(int(uint(int((_12033 & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                    float _12039 = max(_12038, -1.0f);
                    float _12046 = float(int(uint(int(((_12033 >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                    float _12048 = _12027 * _12039;
                    float _12050 = _12027 * max(_12046, -1.0f);
                    _12052 = asuint(_12048);
                    _12053 = asuint(_12050);
                    _12054 = asuint(_12039);
                }
                uint _12056 = ((_11933 ? _11900 : _11932) << 8u) >> 8u;
                uint _12058 = (_11954 * _12056) + _11948;
                uint _12072;
                uint _12073;
                if (_11950)
                {
                    uint _12060 = min(_12058, 2147483584u) >> 2u;
                    float2 _12067 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, _12060 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (_12060 + 1u) * 4 + 0))));
                    _12072 = asuint(_12067.x);
                    _12073 = asuint(_12067.y);
                }
                else
                {
                    _12072 = _12007;
                    _12073 = _12054;
                }
                uint _12102;
                uint _12103;
                if (_11950)
                {
                    _12102 = _12072;
                    _12103 = _12073;
                }
                else
                {
                    float _12078 = asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(124u, 2147483584u) >> 2u) * 4 + 0)));
                    uint _12084 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(_12058, 2147483584u) >> 2u) * 4 + 0))));
                    float _12089 = float(int(uint(int((_12084 & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                    float _12096 = float(int(uint(int(((_12084 >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                    float _12098 = _12078 * max(_12089, -1.0f);
                    float _12100 = _12078 * max(_12096, -1.0f);
                    _12102 = asuint(_12098);
                    _12103 = asuint(_12100);
                }
                uint _12109 = p.records;
                float _12110 = p.zero_term.y;
                float _12111 = _12110 * _12110;
                float _12113 = c.i * asfloat(_12052);
                float _12115 = c.i * asfloat(_12053);
                float _12116 = p.zero_term.x;
                float _12117 = _12116 * _12116;
                float _12118 = _12117 + _12111;
                float _12120 = _11829 * asfloat(_12001);
                float _12121 = _12120 + _12113;
                float _12123 = _11829 * asfloat(_12002);
                float _12124 = _12123 + _12115;
                float _12125 = p.zero_term.z;
                float _12126 = _12125 * _12125;
                float _12127 = _12126 + _12118;
                float _12129 = c.j * asfloat(_12102);
                float _12130 = _12129 + _12121;
                float _12132 = c.j * asfloat(_12103);
                float _12133 = _12132 + _12124;
                uint _12134 = asuint(_12133);
                float _12135 = 0.0f + p.lod_scale;
                uint _12140 = min((_11682 + 68u), 2147483584u) >> 2u;
                float4 _12153 = asfloat(uint4(heap_srv_raw(_12109).Load<uint>(shifted(_12109, _12140 * 4 + 0)), heap_srv_raw(_12109).Load<uint>(shifted(_12109, (_12140 + 1u) * 4 + 0)), heap_srv_raw(_12109).Load<uint>(shifted(_12109, (_12140 + 2u) * 4 + 0)), heap_srv_raw(_12109).Load<uint>(shifted(_12109, (_12140 + 3u) * 4 + 0))));
                float _12157 = _12153.w;
                uint _12165 = asuint(asfloat(heap_srv_raw(_12109).Load<uint>(shifted(_12109, (min((_11682 + 52u), 2147483584u) >> 2u) * 4 + 0))));
                float _12172 = sqrt(_12127) * 0.0f;
                float _12173 = _12172 + 0.0f;
                float _12174 = _12135 * c.t;
                float _12175 = _12174 + _12173;
                float _12176 = _12153.x * _12130;
                float _12177 = _12176 + _12153.z;
                uint _12178 = _12165 << 5u;
                float _12179 = _12153.y * _12133;
                float _12180 = _12179 + _12157;

                uint _12242;
                uint2 _12192 = spvTextureSize(heap_tex2d(NonUniformResourceIndex(min(min((_12178 >> 5u), TITLE_LIMIT), NULL_SLOT))), 0u, _12242);
                uint _12195 = _12192.x - 1u;
                uint _12184 = ((_12195 << 30u) >> 30u) | ((((_12195 >> 2u) & 16383u) | ((_12192.y - 1u) << 14u)) << 2u);
                uint _12229 = (((((_12192.x - 1u) >> 2u) & 16383u) | ((_12192.y - 1u) << 14u)) >> 14u) & 65535u;
                uint _12247 = ((2415923116u | ((_12242 - 1u) << 16u)) >> 12u) & 15u;
                uint _12250 = _12247 & 31u;
                float _12253 = _12175 + _12175;
                float _12254 = float(int((_12229 + 1u) >> _12250));
                float _12256 = float(int((((_12184 << 16u) >> 16u) + 1u) >> _12250));
                uint _12260 = asuint(_12256) | asuint(_12254);
                float _12266 = 7.0f + log2(_12253);
                float _12271 = ((asuint(_12266) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _12266);
                float _12273 = (-1.0f) + log2(((_12260 & 2147483647u) == 0u) ? asfloat(_12260) : min(_12256, _12254));
                float _12274 = (-5.0f) + _12273;
                float _12279 = ((asuint(_12274) & 2147483647u) == 0u) ? 0.0f : max(0.0f, _12274);
                uint _12282 = asuint(_12271) | asuint(_12279);
                float _12286 = ((_12282 & 2147483647u) == 0u) ? asfloat(_12282) : min(_12271, _12279);
                float4 _12294 = heap_tex2d(NonUniformResourceIndex(min(min((_12178 >> 5u), TITLE_LIMIT), NULL_SLOT))).SampleLevel(s0, float2(_12177, _12180), _12286);
                float _12296 = _12294.w;
                bool _12299 = _12296 >= asfloat(heap_srv_raw(_12109).Load<uint>(shifted(_12109, (min((_11682 + 84u), 2147483584u) >> 2u) * 4 + 0)));
                bool _12301 = 1u == (1u & (_11689 >> 18u));
                uint _12602;
                uint _12603;
                uint _12604;
                if (_12299 ? (!_12301) : true)
                {
                    _12602 = uint(_12299);
                    _12603 = asuint(_12296);
                    _12604 = _12103;
                }
                else
                {
                    uint _12310 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(4u, 2147483584u) >> 2u) * 4 + 0))));
                    uint _12315 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (16u >> 2u) * 4 + 0))));
                                    uint _12339 = p.palette;
                    uint _12346 = p.records;
                    uint _12348 = _12315 >> 3u;
                    uint _12350 = 33554428u & (_12315 >> 7u);
                    uint _12351 = 60u & _12348;
                    bool _12352 = 2u == (15u & _12315);
                    uint _12354 = (_12351 << 8u) >> 8u;
                    uint _12356 = (_12354 * _11952) + _12350;
                    uint _12364 = asuint(asfloat(heap_srv_raw(_12346).Load<uint>(shifted(_12346, (min((_11682 + 56u), 2147483584u) >> 2u) * 4 + 0))));
                    float _12368 = 0.0039215688593685626983642578125f * float((asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min((((((60u & (_12310 >> 3u)) << 8u) >> 8u) * _11952) + (33554428u & (_12310 >> 7u))), 2147483584u) >> 2u) * 4 + 0)))) >> 8u) & 255u);
                    float _12369 = 63.0f * _12368;
                    uint _12371 = uint(_12369) << 4u;
                    uint _12372 = _12364 + _12371;
                    uint _12376 = min((656u + _12372), 2147483584u) >> 2u;
                    float3 _12386 = asfloat(uint3(heap_srv_raw(_12339).Load<uint>(shifted(_12339, _12376 * 4 + 0)), heap_srv_raw(_12339).Load<uint>(shifted(_12339, (_12376 + 1u) * 4 + 0)), heap_srv_raw(_12339).Load<uint>(shifted(_12339, (_12376 + 2u) * 4 + 0))));
                    uint _12392 = min((528u + _12372), 2147483584u) >> 2u;
                    float3 _12402 = asfloat(uint3(heap_srv_raw(_12339).Load<uint>(shifted(_12339, _12392 * 4 + 0)), heap_srv_raw(_12339).Load<uint>(shifted(_12339, (_12392 + 1u) * 4 + 0)), heap_srv_raw(_12339).Load<uint>(shifted(_12339, (_12392 + 2u) * 4 + 0))));
                    float _12404 = _12402.y;
                    uint _12420;
                    uint _12421;
                    if (_12352)
                    {
                        uint _12408 = min(_12356, 2147483584u) >> 2u;
                        float2 _12415 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, _12408 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (_12408 + 1u) * 4 + 0))));
                        _12420 = asuint(_12415.x);
                        _12421 = asuint(_12415.y);
                    }
                    else
                    {
                        _12420 = _12364;
                        _12421 = _12348;
                    }
                    uint _12452;
                    uint _12453;
                    uint _12454;
                    uint _12455;
                    if (_12352)
                    {
                        _12452 = _12420;
                        _12453 = _12421;
                        _12454 = asuint(_12157);
                        _12455 = _12165;
                    }
                    else
                    {
                        float _12426 = asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(124u, 2147483584u) >> 2u) * 4 + 0)));
                        uint _12432 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(_12356, 2147483584u) >> 2u) * 4 + 0))));
                        float _12437 = float(int(uint(int((_12432 & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                        float _12438 = max(_12437, -1.0f);
                        float _12445 = float(int(uint(int(((_12432 >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                        float _12446 = max(_12445, -1.0f);
                        float _12448 = _12426 * _12438;
                        float _12450 = _12426 * _12446;
                        _12452 = asuint(_12448);
                        _12453 = asuint(_12450);
                        _12454 = asuint(_12438);
                        _12455 = asuint(_12446);
                    }
                    uint _12457 = (_12354 * _12005) + _12350;
                    uint _12471;
                    uint _12472;
                    if (_12352)
                    {
                        uint _12459 = min(_12457, 2147483584u) >> 2u;
                        float2 _12466 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, _12459 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (_12459 + 1u) * 4 + 0))));
                        _12471 = asuint(_12466.x);
                        _12472 = asuint(_12466.y);
                    }
                    else
                    {
                        _12471 = _12454;
                        _12472 = _12455;
                    }
                    uint _12501;
                    uint _12502;
                    if (_12352)
                    {
                        _12501 = _12471;
                        _12502 = _12472;
                    }
                    else
                    {
                        float _12477 = asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(124u, 2147483584u) >> 2u) * 4 + 0)));
                        uint _12483 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(_12457, 2147483584u) >> 2u) * 4 + 0))));
                        float _12488 = float(int(uint(int((_12483 & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                        float _12495 = float(int(uint(int(((_12483 >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                        float _12497 = _12477 * max(_12488, -1.0f);
                        float _12499 = _12477 * max(_12495, -1.0f);
                        _12501 = asuint(_12497);
                        _12502 = asuint(_12499);
                    }
                    uint _12504 = (_12354 * _12056) + _12350;
                    uint _12518;
                    uint _12519;
                    if (_12352)
                    {
                        uint _12506 = min(_12504, 2147483584u) >> 2u;
                        float2 _12513 = asfloat(uint2(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, _12506 * 4 + 0)), heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (_12506 + 1u) * 4 + 0))));
                        _12518 = asuint(_12513.x);
                        _12519 = asuint(_12513.y);
                    }
                    else
                    {
                        _12518 = _12350;
                        _12519 = _12351;
                    }
                    uint _12548;
                    uint _12549;
                    if (_12352)
                    {
                        _12548 = _12518;
                        _12549 = _12519;
                    }
                    else
                    {
                        float _12524 = asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(124u, 2147483584u) >> 2u) * 4 + 0)));
                        uint _12530 = asuint(asfloat(heap_srv_raw(NonUniformResourceIndex(_11938)).Load<uint>(shifted(_11938, (min(_12504, 2147483584u) >> 2u) * 4 + 0))));
                        float _12535 = float(int(uint(int((_12530 & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                        float _12542 = float(int(uint(int(((_12530 >> 16u) & 65535u) << 16u) >> int(16u)))) / 32767.0f;
                        float _12544 = _12524 * max(_12535, -1.0f);
                        float _12546 = _12524 * max(_12542, -1.0f);
                        _12548 = asuint(_12544);
                        _12549 = asuint(_12546);
                    }
                    uint _12555 = p.palette;
                    float _12559 = c.i * asfloat(_12502);
                    float _12561 = _11829 * asfloat(_12453);
                    float _12562 = _12561 + _12559;
                    float _12564 = c.j * asfloat(_12549);
                    float _12565 = _12564 + _12562;
                    float _12573 = c.i * asfloat(_12501);
                    float _12575 = _11829 * asfloat(_12452);
                    float _12576 = _12575 + _12573;
                    float _12578 = c.j * asfloat(_12548);
                    float _12579 = _12578 + _12576;
                    float _12580 = _12402.x * _12579;
                    float _12581 = _12386.x * _12579;
                    float _12582 = _12404 * _12565;
                    float _12583 = _12582 + _12580;
                    float _12584 = _12386.y * _12565;
                    float _12585 = _12584 + _12581;
                    float _12586 = _12402.z + _12583;
                    float _12587 = _12386.z + _12585;
                    _12602 = uint(_12299 && (_12301 && (0.125f <= heap_tex2d(NonUniformResourceIndex(min(min(((asuint(asfloat(heap_srv_raw(_12555).Load<uint>(shifted(_12555, (min(((1936u + _12364) + _12371), 2147483584u) >> 2u) * 4 + 0)))) << 5u) >> 5u), TITLE_LIMIT), NULL_SLOT))).SampleLevel(s0, float2(_12586, _12587), _12286).w)));
                    _12603 = asuint(_12404);
                    _12604 = _12452;
                }
                _12607 = (0u != _12602) ? 4294967295u : 0u;
                _12608 = _12603;
                _12609 = _12604;
            }
            else
            {
                _12607 = 0u;
                _12608 = _11559;
                _12609 = _11560;
            }
            _12612 = uint(4294967295u == _12607);
            _12613 = _12608;
            _12614 = _12609;
        }
        else
        {
            _12612 = 1u;
            _12613 = _11559;
            _12614 = _11560;
        }
        _16154 = (0u != _12612) ? 4294967295u : 0u;
        _16155 = _12613;
        _16156 = _12614;
    }
    else
    {
        _16154 = 0u;
        _16155 = _11559;
        _16156 = _11560;
    }
    return _16154;
}

uint shadow_rays_body(ShadowRaysCandidate c, ShadowRaysPass p, SamplerState s0)
{
    return shadow_rays_body_at(c, p, s0, 0u, 0.0f);
}

ShadowRaysHit shadow_rays_miss(float tmax)
{
    ShadowRaysHit h;
    h.hit = false;
    h.t = tmax;
    h.i = 0.0f;
    h.j = 0.0f;
    h.contribution = 0u;
    h.geometry = 0u;
    h.primitive = 0u;
    h.kind = 0u;
    h.count = 0u;
    h.cap = 0u;
    return h;
}

ShadowRaysHit shadow_rays_trace_at(RaytracingAccelerationStructure scene, float3 origin, float tmin, float3 direction,
                                   float tmax, ShadowRaysPass p, SamplerState s0, uint kind, float bound)
{
    ShadowRaysHit h = shadow_rays_miss(tmax);
    float t0 = max(tmin, 0.0f);
    if (!(t0 < tmax) || isnan(tmin) || any(isnan(origin)) || any(isnan(direction)))
    {
        return h;
    }
    RayQuery<RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_BACK_FACING_TRIANGLES> q;
    RayDesc ray = { origin, t0, direction, tmax };
    q.TraceRayInline(scene, RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH | RAY_FLAG_CULL_BACK_FACING_TRIANGLES | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES, 0xD5u, ray);
    while (q.Proceed())
    {

        h.count += 1u;
        if (h.count > 65534u)
        {
            h.cap = 4294967295u;
            q.Abort();
            break;
        }

        ShadowRaysCandidate c;
        c.t = q.CandidateTriangleRayT();
        float2 b = q.CandidateTriangleBarycentrics();
        c.i = b.x;
        c.j = b.y;
        c.contribution = q.CandidateInstanceContributionToHitGroupIndex();
        c.geometry = q.CandidateGeometryIndex();
        c.instance_id = q.CandidateInstanceID();
        c.primitive = q.CandidatePrimitiveIndex();

        if (shadow_rays_body_at(c, p, s0, kind, bound) == 4294967295u)
        {
            q.CommitNonOpaqueTriangleHit();
            q.Abort();
        }
    }
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT)
    {
        h.hit = true;
        h.t = q.CommittedRayT();
        float2 b = q.CommittedTriangleBarycentrics();
        h.i = b.x;
        h.j = b.y;
        h.contribution = q.CommittedInstanceContributionToHitGroupIndex();
        h.geometry = q.CommittedGeometryIndex();
        h.primitive = q.CommittedPrimitiveIndex();
        h.kind = q.CommittedTriangleFrontFace() ? 254u : 255u;
    }
    return h;
}

ShadowRaysHit shadow_rays_trace(RaytracingAccelerationStructure scene, float3 origin, float tmin, float3 direction,
                                float tmax, ShadowRaysPass p, SamplerState s0)
{
    return shadow_rays_trace_at(scene, origin, tmin, direction, tmax, p, s0, 0u, 0.0f);
}
