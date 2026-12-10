// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

static uint umul_hi32(uint a, uint b)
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

static uint _160;

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);
cbuffer _35_37 : register(b0, space0)
{
    float4 _37_m0[4] : packoffset(c0);
};

uniform RaytracingAccelerationStructure _31 : register(t248, space1);

Buffer<float4> heap_Buffer_float4(uint i) { Buffer<float4> r = ResourceDescriptorHeap[i]; return r; }
ByteAddressBuffer heap_ByteAddressBuffer(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
RWBuffer<float4> heap_RWBuffer_float4(uint i) { RWBuffer<float4> r = ResourceDescriptorHeap[i]; return r; }

static uint3 gl_WorkGroupID;
static uint gl_LocalInvocationIndex;
struct SPIRV_Cross_Input
{
    uint3 gl_WorkGroupID : SV_GroupID;
    uint gl_LocalInvocationIndex : SV_GroupIndex;
};

groupshared uint _41[512];
static RayQuery<RAY_FLAG_FORCE_OPAQUE | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH> _531;

void comp_main()
{
    uint _59 = WaveReadLaneFirst(gl_LocalInvocationIndex);
    uint4 _70 = asuint(_37_m0[1u]);
    uint _71 = _70.y;
    uint _72 = _70.z;
    uint _94 = ((gl_WorkGroupID.x + asuint(_37_m0[3u]).x) << 5u) + (((_59 & 4294967264u) + WaveGetLaneIndex()) % 32u);
    if (asuint(heap_Buffer_float4(min(asuint(asfloat(table_lists.Load<uint>((min((((_71 + 64u) >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0))), 999999u)).Load(min(_72, 134217727u)).x) > _94)
    {
        uint _226;
        uint _227;
        if (_72 != 16u)
        {
            uint _221 = asuint(heap_Buffer_float4(min(asuint(asfloat(table_lists.Load<uint>((min(((_71 >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0))), 999999u)).Load(min(_94, 134217727u)).x);
            _226 = 268435455u & _221;
            _227 = _221 >> 29u;
        }
        else
        {
            uint _136 = asuint(heap_Buffer_float4(min(asuint(asfloat(table_lists.Load<uint>((min((((_71 + 160u) >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0))), 999999u)).Load(min(_94, 134217727u)).x);
            uint _146 = asuint(asfloat(table_lists.Load<uint>((min((((_71 + 224u) >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0)));
            bool _149 = (_146 >> 31u) != 0u;
            uint _154 = min((_149 ? 606783u : _146), 999999u);
            uint _169 = asuint(asfloat(uint2(_160, heap_ByteAddressBuffer(_154).Load<uint>(((min(((_149 ? (_146 << 4u) : 0u) + 16u), 2147483584u) >> 2u) + 1u) * 4 + 0))).y);
            precise float _172 = 1.0f / float(_169);
            precise float _174 = 4294966784.0f * _172;
            uint _180 = WaveReadLaneFirst(uint((_172 == 0.0f) ? 0.0f : _174));
            uint _194 = umul_hi32(_136, _180 + umul_hi32(_180, (-_169) * _180));
            uint _197 = _136 - (_194 * _169);
            bool _198 = _169 <= _197;
            uint _200 = _198 ? (1u + _194) : _194;
            uint _201 = _198 ? (_197 - _169) : _197;
            bool _203 = _169 <= _201;
            _226 = _203 ? (_201 - _169) : _201;
            _227 = _203 ? (1u + _200) : _200;
        }
        uint _228 = _227 << 4u;
        uint _229 = 1428u + _228;
        uint _235 = asuint(asfloat(table_lists.Load<uint>((min((((_70.x + 640u) >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0)));
        uint _244 = asuint(asfloat(view_shifts.Load<uint>((min((min(_235, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0)));
        uint _245 = _229 + _244;
        uint _248 = min(_235, 999999u);
        uint _251 = min(((_245 < _244) ? _229 : _245), 2147483584u) >> 2u;
        float4 _264 = asfloat(uint4(heap_ByteAddressBuffer(_248).Load<uint>(_251 * 4 + 0), heap_ByteAddressBuffer(_248).Load<uint>((_251 + 1u) * 4 + 0), heap_ByteAddressBuffer(_248).Load<uint>((_251 + 2u) * 4 + 0), heap_ByteAddressBuffer(_248).Load<uint>((_251 + 3u) * 4 + 0)));
        float _268 = _264.w;
        uint _269 = 1520u + _228;
        uint _271 = _269 + _244;
        uint _279 = 1420u + _244;
        uint _288 = asuint(asfloat(heap_ByteAddressBuffer(_248).Load<uint>((min(((_279 < _244) ? 1420u : _279), 2147483584u) >> 2u) * 4 + 0)));
        uint _289 = 1424u + _244;
        uint _298 = asuint(asfloat(heap_ByteAddressBuffer(_248).Load<uint>((min(((_289 < _244) ? 1424u : _289), 2147483584u) >> 2u) * 4 + 0)));
        uint _303 = asuint(asfloat(table_lists.Load<uint>((min((((_71 + 32u) >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0)));
        uint _304 = min(_303, 999999u);
        uint _313 = asuint(asfloat(view_shifts.Load<uint>((min((min(_303, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0)));
        uint _314 = 272u + _313;
        uint _323 = 276u + _313;
        uint _332 = 280u + _313;
        uint _343 = _298 * _288;
        precise float _346 = 1.0f / float(_298);
        precise float _349 = 1.0f / float(_288);
        precise float _350 = 1.0f / float(_343);
        precise float _351 = 0.0f - asfloat(heap_ByteAddressBuffer(_304).Load<uint>((min(((_332 < _313) ? 280u : _332), 2147483584u) >> 2u) * 4 + 0));
        precise float _352 = 0.0f - asfloat(heap_ByteAddressBuffer(_304).Load<uint>((min(((_314 < _313) ? 272u : _314), 2147483584u) >> 2u) * 4 + 0));
        precise float _353 = 4294966784.0f * _346;
        bool _354 = _346 == 0.0f;
        precise float _356 = 4294966784.0f * _349;
        bool _357 = _349 == 0.0f;
        precise float _359 = 4294966784.0f * _350;
        uint _365 = WaveReadLaneFirst(uint(_354 ? 0.0f : _353));
        uint _373 = WaveReadLaneFirst(uint(_357 ? 0.0f : _356));
        uint64_t _374 = uint64_t(_226);
        uint _378 = umul_hi32(uint(_374), _365 + umul_hi32(_365, (-_298) * _365));
        uint _379 = WaveReadLaneFirst(uint((_350 == 0.0f) ? 0.0f : _359));
        uint _396 = _226 - (_378 * _298);
        bool _397 = _298 <= _396;
        uint _399 = _397 ? (1u + _378) : _378;
        uint _400 = _397 ? (_396 - _298) : _396;
        bool _402 = _298 <= _400;
        uint _403 = _402 ? (1u + _399) : _399;
        uint _407 = umul_hi32(uint(_374), _379 + umul_hi32(_379, (-_343) * _379));
        uint _415 = _226 - (_407 * _343);
        uint _416 = _403 - (umul_hi32(_403, _373 + umul_hi32(_373, (-_288) * _373)) * _288);
        bool _418 = _343 <= _415;
        uint _421 = _418 ? (1u + _407) : _407;
        uint _423 = (_288 <= _416) ? (_416 - _288) : _416;
        uint _434 = min((((_71 + 224u) >> 5u) << 2u), 2147483584u);
        uint _439 = asuint(asfloat(table_lists.Load<uint>((_434 >> 2u) * 4 + 0)));
        bool _441 = (_439 >> 31u) != 0u;
        uint _445 = min((_441 ? 606783u : _439), 999999u);
        float2 _454 = asfloat(uint2(_160, heap_ByteAddressBuffer(_445).Load<uint>(((min(((_441 ? (_439 << 4u) : 0u) + 64u), 2147483584u) >> 2u) + 1u) * 4 + 0)));
        float _455 = _454.y;
        precise float _469 = 0.5f + float(_402 ? (_400 - _298) : _400);
        precise float _472 = 0.5f + float((_288 <= _423) ? (_423 - _288) : _423);
        precise float _473 = 0.5f + float((_343 <= (_418 ? (_415 - _343) : _415)) ? (1u + _421) : _421);
        precise float _474 = _469 * _346;
        _41[(countbits((WaveGetLaneIndex() >= 32u) ? 4294967295u : ((1u << (WaveGetLaneIndex() & 31u)) - 1u)) << 2u) >> 2u] = 4294967295u;
        precise float _481 = _472 * _349;
        precise float _485 = _473 * _349;
        precise float _492 = 0.0f - asfloat(heap_ByteAddressBuffer(_304).Load<uint>((min(((_323 < _313) ? 276u : _323), 2147483584u) >> 2u) * 4 + 0));
        float _495 = mad(_268, mad(((_472 == 0.0f) || _357) ? 0.0f : _481, 2.0f, -1.0f), _264.y);
        float _496 = mad(asfloat(heap_ByteAddressBuffer(_248).Load<uint>((min(((_271 < _244) ? _269 : _271), 2147483584u) >> 2u) * 4 + 0)), mad(((_469 == 0.0f) || _354) ? 0.0f : _474, 2.0f, -1.0f), _264.z);
        float _497 = mad(_268, mad(((_473 == 0.0f) || _357) ? 0.0f : _485, 2.0f, -1.0f), _264.x);
        bool _538;
        if (((((((0.0f <= _455) && (!(isnan(_497) || isnan(_497)))) && (!(isnan(_495) || isnan(_495)))) && (!(isnan(_496) || isnan(_496)))) && (!(isnan(_352) || isnan(_352)))) && (!(isnan(_492) || isnan(_492)))) && (!(isnan(_351) || isnan(_351))))
        {
            RayDesc _1ident = {float3(_497, _495, _496), 0.0f, float3(_352, _492, _351), _455};

            _531.TraceRayInline(_31, 5u, 64u, _1ident);
            bool _535;
            do
            {
                _535 = _531.Proceed();
            } while (_535);
            uint _536 = _531.CommittedStatus();
            _538 = _536 == 1u;
        }
        else
        {
            _538 = false;
        }
        uint _545 = asuint(asfloat(table_lists.Load<uint>((_434 >> 2u) * 4 + 0)));
        bool _547 = (_545 >> 31u) != 0u;
        uint _551 = min((_547 ? 606783u : _545), 999999u);
        heap_RWBuffer_float4(min(asuint(asfloat(table_lists.Load<uint>((min((((_71 + 192u) >> 5u) << 2u), 2147483584u) >> 2u) * 4 + 0))), 999999u))[min(((asuint(asfloat(uint2(_160, heap_ByteAddressBuffer(_551).Load<uint>(((min(((_547 ? (_545 << 4u) : 0u) + 16u), 2147483584u) >> 2u) + 1u) * 4 + 0))).y) * _227) + _226), 134217727u)] = asfloat((0u == uint(_538)) ? 1056964608u : 0u).xxxx;
    }
}

[WaveSize(32)]
[numthreads(32, 1, 1)]
void main(SPIRV_Cross_Input stage_input)
{
    gl_WorkGroupID = stage_input.gl_WorkGroupID;
    gl_LocalInvocationIndex = stage_input.gl_LocalInvocationIndex;
    comp_main();
}
