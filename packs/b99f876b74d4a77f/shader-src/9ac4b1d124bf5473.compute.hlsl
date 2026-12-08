// SPDX-License-Identifier: GPL-3.0-or-later
// Reconstructed interoperability shader source. Contains no game bytecode.

static uint _583;

ByteAddressBuffer table_lists : register(t252, space1);
ByteAddressBuffer view_shifts : register(t253, space1);
cbuffer _41_43 : register(b0, space0)
{
    float4 _43_m0[4] : packoffset(c0);
};

uniform RaytracingAccelerationStructure _36 : register(t248, space1);

uniform RaytracingAccelerationStructure _37 : register(t249, space1);

Buffer<float4> heap_Buffer_float4(uint i) { Buffer<float4> r = ResourceDescriptorHeap[i]; return r; }
ByteAddressBuffer heap_ByteAddressBuffer(uint i) { ByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }
RWBuffer<float4> heap_RWBuffer_float4(uint i) { RWBuffer<float4> r = ResourceDescriptorHeap[i]; return r; }
RWByteAddressBuffer heap_RWByteAddressBuffer(uint i) { RWByteAddressBuffer r = ResourceDescriptorHeap[i]; return r; }

static uint3 gl_WorkGroupID;
static uint gl_LocalInvocationIndex;
struct SPIRV_Cross_Input
{
    uint3 gl_WorkGroupID : SV_GroupID;
    uint gl_LocalInvocationIndex : SV_GroupIndex;
};

groupshared uint _47[512];
static RayQuery<RAY_FLAG_CULL_BACK_FACING_TRIANGLES> _1116;
static RayQuery<RAY_FLAG_FORCE_NON_OPAQUE> _1416;
static RayQuery<RAY_FLAG_FORCE_NON_OPAQUE> _1606;

void comp_main()
{

    uint _72 = WaveGetLaneIndex();
    uint4 _77 = asuint(_43_m0[1u]);
    uint _78 = _77.y;
    uint _110 = _77.x;

    uint slot_T5_40 = table_lists.Load<uint>(((_78 + 64u) >> 5u) << 2u);
    uint view_T5_40 = min(slot_T5_40, 999999u);

    uint _103 = asuint(heap_Buffer_float4(view_T5_40).Load(min((gl_WorkGroupID.x + asuint(_43_m0[2u]).x), 134217727u)).x);
    uint _134;
    uint _135;
    if (((_103 >> 27u) + 4294967295u) >= _72)
    {
        uint slot_T5_0 = table_lists.Load<uint>((_78 >> 5u) << 2u);
        uint view_T5_0 = min(slot_T5_0, 999999u);
        uint _129 = asuint(heap_Buffer_float4(view_T5_0).Load(min(((_103 & 134217727u) + _72), 134217727u)).x);
        _134 = _129 >> 16u;
        _135 = 65535u & _129;
    }
    else
    {
        _134 = 4294967295u;
        _135 = 4294967295u;
    }
    uint _3080;
    if (4294967295u != _135)
    {
        uint _173 = (_135 << 7u) + _134;
        uint slot_T4_e0 = table_lists.Load<uint>(((_110 + 224u) >> 5u) << 2u);
        uint view_T4_e0 = min(slot_T4_e0, 999999u);
        uint _177 = asuint(heap_Buffer_float4(view_T4_e0).Load(_173).x);
        uint _178 = _135 * 12u;
        uint slot_T5_e0 = table_lists.Load<uint>(((_78 + 224u) >> 5u) << 2u);
        uint view_T5_e0 = min(slot_T5_e0, 999999u);
        uint shift_T5_e0 = view_shifts.Load<uint>((min((min(slot_T5_e0, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0);
        uint _180 = _178 + shift_T5_e0;
        uint _184 = _180 >> 2u;
        float3 _195 = asfloat(uint3(heap_ByteAddressBuffer(view_T5_e0).Load<uint>(_184 * 4 + 0), heap_ByteAddressBuffer(view_T5_e0).Load<uint>((_184 + 1u) * 4 + 0), heap_ByteAddressBuffer(view_T5_e0).Load<uint>((_184 + 2u) * 4 + 0)));
        uint _197 = asuint(_195.x);
        float _198 = _195.y;
        uint _199 = asuint(_198);
        uint _2925;
        uint _2926;
        uint _2927;
        uint _2928;
        uint _2929;
        uint _2930;
        uint _2931;
        uint _2932;
        uint _2933;
        uint _2934;
        uint _2935;
        uint _2936;
        uint _2937;
        uint _2938;
        uint _2939;
        if ((1073741823u < _177) || (!(0.0f <= _198)))
        {
            _2925 = _199;
            _2926 = 0u;
            _2927 = 31u;
            _2928 = 4294967295u;
            _2929 = 0u;
            _2930 = 4294967295u;
            _2931 = 0u;
            _2932 = 4294967295u;
            _2933 = 0u;
            _2934 = 0u;
            _2935 = 3212836864u;
            _2936 = 0u;
            _2937 = 65535u;
            _2938 = 0u;
            _2939 = 0u;
        }
        else
        {
            uint _232 = _197 >> 26u;
            precise float _236 = 0.5f + float((_197 >> 13u) & 8191u);
            precise float _238 = 0.5f + float(8191u & _197);
            uint slot_T5_a0 = table_lists.Load<uint>(((_78 + 160u) >> 5u) << 2u);
            uint view_T5_a0 = min(slot_T5_a0, 999999u);
            uint shift_T5_a0 = view_shifts.Load<uint>((min((min(slot_T5_a0, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0);
            uint _239 = 76u + shift_T5_a0;
            float _247 = asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_239));
            uint _248 = 80u + shift_T5_a0;
            float _256 = asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_248));
            uint _257 = 40u + shift_T5_a0;
            uint _266 = 44u + shift_T5_a0;
            uint _275 = 48u + shift_T5_a0;
            precise float _284 = _256 + _256;
            precise float _285 = _247 + _247;
            precise float _286 = (-0.0f) - _284;
            float _288 = mad(_286, _236, 1.0f);
            float _290 = mad(_285, _238, -1.0f);
            float _293 = mad(asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_257)), _290, mad(_288, asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_266)), asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_275))));
            uint _294 = 16u + shift_T5_a0;
            uint _302 = 20u + shift_T5_a0;
            uint _311 = 24u + shift_T5_a0;
            uint _320 = 28u + shift_T5_a0;
            uint _329 = 32u + shift_T5_a0;
            uint _337 = 36u + shift_T5_a0;
            precise float _346 = _293 * _198;
            bool _348 = _198 == 0.0f;
            float _350 = ((_293 == 0.0f) || _348) ? 0.0f : _346;
            float _353 = mad(asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_294)), _290, mad(_288, asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_302)), asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_311))));
            float _354 = mad(asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_320)), _290, mad(_288, asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_329)), asfloat(heap_ByteAddressBuffer(view_T5_a0).Load<uint>(_337))));
            precise float _358 = _353 * _198;
            float _361 = ((_353 == 0.0f) || _348) ? 0.0f : _358;
            precise float _362 = _354 * _198;
            float _365 = ((_354 == 0.0f) || _348) ? 0.0f : _362;
            float _368 = mad(0.0002441704273223876953125f, float((_177 >> 13u) & 8191u), -1.0f);
            float _371 = mad(0.0002441704273223876953125f, float(8191u & _177), -1.0f);
            uint _373 = 2147483647u & asuint(_368);
            precise float _376 = 1.0f - abs(_371);
            precise float _379 = _376 - abs(_368);
            precise float _381 = 1.0f - abs(_379);
            bool _384 = (0.0f < _381) || (0.0f > _381);
            precise float _385 = 1.0f / _381;
            precise float _390 = asfloat(_373) - asfloat(2147483647u & asuint(_371));
            float _398 = asfloat(_384 ? asuint(mad(asfloat(_384 ? asuint(_390) : _373), asfloat(_384 ? asuint(_385) : 0u), 1.0f)) : _373);
            precise float _399 = 0.785398185253143310546875f * _398;
            float _405 = asfloat(_384 ? asuint((_398 == 0.0f) ? 0.0f : _399) : 0u);
            precise float _406 = 0.15915493667125701904296875f * _405;
            precise float _410 = (-0.0f) - _381;
            float _417 = sqrt(mad(_410, _381, 2.0f));
            float _418 = mad(_410, _381, 1.0f);
            bool _420 = 50331648u == (117440512u & asuint(_195.z));
            precise float _422 = (-0.0f) - trunc((_405 == 0.0f) ? 0.0f : _406);
            float _423 = mad(_405, 0.15915493667125701904296875f, _422);
            precise float _426 = _423 - round(_423);
            float _428 = (_423 == 0.0f) ? _423 : _426;
            precise float _429 = _428 * 6.283185482025146484375f;
            float _432 = abs(_428);
            float _435 = (_432 == 0.25f) ? 0.0f : cos(_429);
            precise float _437 = _417 * _381;
            float _441 = ((_417 == 0.0f) || (_381 == 0.0f)) ? 0.0f : _437;
            float _444 = (_432 == 0.5f) ? 0.0f : sin(_429);
            precise float _449 = (-0.0f) - abs(_435);
            float _450 = (0.0f > _371) ? _449 : asfloat(2147483647u & asuint(_435));
            precise float _453 = _450 * _441;
            bool _455 = _441 == 0.0f;
            float _457 = ((_450 == 0.0f) || _455) ? 0.0f : _453;
            uint _458 = asuint(_457);
            precise float _461 = (-0.0f) - abs(_444);
            float _462 = (0.0f > _368) ? _461 : asfloat(2147483647u & asuint(_444));
            precise float _465 = _462 * _441;
            float _468 = ((_462 == 0.0f) || _455) ? 0.0f : _465;
            uint _469 = asuint(_468);
            precise float _472 = (-0.0f) - abs(_418);
            float _473 = (0.0f > _379) ? _472 : asfloat(2147483647u & asuint(_418));
            uint _474 = asuint(_473);
            bool _475 = 0u == (4u & _232);
            uint _547;
            uint slot_T5_1c0 = table_lists.Load<uint>(((_78 + 448u) >> 5u) << 2u);
            bool inplace_T5_1c0 = (slot_T5_1c0 >> 31u) != 0u;
            uint view_T5_1c0 = min((inplace_T5_1c0 ? 606783u : slot_T5_1c0), 999999u);
            uint base_T5_1c0 = inplace_T5_1c0 ? (slot_T5_1c0 << 4u) : 0u;
            if (_420 ? (!_475) : true)
            {
                _547 = 0u;
            }
            else
            {
                uint slot_T5_80 = table_lists.Load<uint>(((_78 + 128u) >> 5u) << 2u);
                uint view_T5_80 = min(slot_T5_80, 999999u);
                float4 _492 = heap_Buffer_float4(view_T5_80).Load(_173);
                float _493 = _492.x;
                uint _517 = min((base_T5_1c0 + 272u), 2147483584u) >> 2u;
                float4 _530 = asfloat(uint4(heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(_517 * 4 + 0), heap_ByteAddressBuffer(view_T5_1c0).Load<uint>((_517 + 1u) * 4 + 0), heap_ByteAddressBuffer(view_T5_1c0).Load<uint>((_517 + 2u) * 4 + 0), heap_ByteAddressBuffer(view_T5_1c0).Load<uint>((_517 + 3u) * 4 + 0)));
                float _531 = _530.x;
                precise float _535 = _530.y - _531;
                float _538 = mad(_535, clamp(mad(_493, _530.z, _530.w), 0.0f, 1.0f), _531);
                uint _541 = asuint(_538) | asuint(_493);
                _547 = asuint(((_541 & 2147483647u) == 0u) ? asfloat(_541) : min(_538, _493));
            }
            float _558 = asfloat(((119u < _134) && (1u == (1u & _232))) ? ((_420 && _475) ? 1034147594u : 1017370378u) : _547);
            uint _624;
            uint _625;
            uint _626;
            if (0.0f == _558)
            {
                precise float _560 = _365 * _365;
                bool _561 = _365 == 0.0f;
                float _594 = rsqrt(mad(_350, _350, mad(_361, _361, _561 ? 0.0f : _560)));
                precise float _595 = _365 * _594;
                bool _596 = _594 == 0.0f;
                float _598 = (_561 || _596) ? 0.0f : _595;
                precise float _599 = _361 * _594;
                float _602 = ((_361 == 0.0f) || _596) ? 0.0f : _599;
                precise float _603 = _350 * _594;
                float _606 = ((_350 == 0.0f) || _596) ? 0.0f : _603;
                precise float _607 = (-0.0f) - asfloat(uint2(_583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 96u), 2147483584u) >> 2u) + 1u) * 4 + 0))).y;
                precise float _608 = _598 * _607;
                bool _610 = _607 == 0.0f;
                precise float _614 = _602 * _607;
                precise float _619 = _606 * _607;
                _624 = asuint(((_602 == 0.0f) || _610) ? 0.0f : _614);
                _625 = asuint(((_606 == 0.0f) || _610) ? 0.0f : _619);
                _626 = asuint(((_598 == 0.0f) || _610) ? 0.0f : _608);
            }
            else
            {
                _624 = 0u;
                _625 = 0u;
                _626 = 0u;
            }
            precise float _651 = mad(_558, _457, _361) + asfloat(_624);
            uint _652 = asuint(_651);
            precise float _654 = mad(_558, _468, _365) + asfloat(_626);
            uint _655 = asuint(_654);
            precise float _657 = mad(_558, _473, _350) + asfloat(_625);
            uint _658 = asuint(_657);
            uint slot_T4_380 = table_lists.Load<uint>(((_110 + 896u) >> 5u) << 2u);
            uint view_T4_380 = min(slot_T4_380, 999999u);
            uint shift_T4_380 = view_shifts.Load<uint>((min((min(slot_T4_380, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0);
            uint _661 = 1200u + shift_T4_380;
            uint _670 = 1204u + shift_T4_380;
            uint _679 = 1208u + shift_T4_380;
            uint _688 = 1212u + shift_T4_380;
            float _696 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_688));
            uint _697 = 1292u + shift_T4_380;
            uint _707 = asuint(mad(_696, _651, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_661))));
            uint _709 = asuint(mad(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_697)), _657, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_679))));
            uint _711 = asuint(mad(_696, _654, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_670))));
            uint _714;
            _714 = 0u;
            bool _3315;
            bool _3586;
            uint _712 = 0u;
            uint _716 = _707;
            uint _718 = _711;
            uint _720 = _709;
            float _722;
            float _725;
            float _728;
            bool _734;
            for (;;)
            {
                _722 = asfloat(_716);
                _725 = asfloat(_718);
                _728 = asfloat(_720);
                _734 = (abs(_722) > 1.0f) ? false : ((abs(_725) > 1.0f) ? false : (!(abs(_728) > 1.0f)));
                uint _763;
                if (_734)
                {
                    _763 = 0u;
                }
                else
                {
                    uint _750 = 1836u + shift_T4_380;
                    _763 = ((asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_750))) + 4294967295u) > _714) ? 4294967295u : 0u;
                }
                if (4294967295u == _763)
                {
                    uint _715 = _714 + 1u;
                    uint _2860 = _715 << 4u;
                    uint _2861 = _2860 + 1200u;
                    uint _2862 = _2860 + 1292u;
                    uint _2878 = _2861 + shift_T4_380;
                    uint _2886 = _2861 + 4u;
                    uint _2887 = _2886 + shift_T4_380;
                    uint _2895 = _2861 + 8u;
                    uint _2896 = _2895 + shift_T4_380;
                    uint _2904 = _2861 + 12u;
                    uint _2905 = _2904 + shift_T4_380;
                    float _2912 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2905 < shift_T4_380) ? _2904 : _2905), 2147483584u) >> 2u) * 4 + 0));
                    uint _2913 = _2862 + shift_T4_380;
                    uint _713 = _712 + 1u;
                    if (_713 < 4096u)
                    {
                        _712 = _713;
                        _714 = _715;
                        _716 = asuint(mad(_2912, _651, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2878 < shift_T4_380) ? _2861 : _2878), 2147483584u) >> 2u) * 4 + 0))));
                        _718 = asuint(mad(_2912, _654, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2887 < shift_T4_380) ? _2886 : _2887), 2147483584u) >> 2u) * 4 + 0))));
                        _720 = asuint(mad(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2913 < shift_T4_380) ? _2862 : _2913), 2147483584u) >> 2u) * 4 + 0)), _657, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2896 < shift_T4_380) ? _2895 : _2896), 2147483584u) >> 2u) * 4 + 0))));
                        continue;
                    }
                    else
                    {
                        _3586 = true;
                        _3315 = false;
                        break;
                    }
                }
                else
                {
                    _3586 = false;
                    _3315 = true;
                    break;
                }
            }
            bool _3313;
            uint _3340;
            uint _3349;
            uint _3358;
            uint _3367;
            uint _3376;
            uint _3385;
            uint _3394;
            uint _3403;
            uint _3412;
            uint _3421;
            uint _3430;
            uint _3439;
            uint _3448;
            uint _3457;
            uint _3466;
            if (_3315)
            {
                float _765 = mad(_722, 0.5f, 0.5f);
                float _766 = mad(_725, 0.5f, 0.5f);
                float _767 = mad(_728, 0.5f, 0.5f);
                bool _768 = 1.0f < _765;
                bool _769 = 1.0f < _766;
                bool _770 = 1.0f < _767;
                uint _800;
                if (_768 ? false : (_769 ? false : (!_770)))
                {
                    _800 = 65535u;
                }
                else
                {
                    _800 = asuint(asfloat(uint2(_583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 160u), 2147483584u) >> 2u) + 1u) * 4 + 0))).y);
                }
                uint _918;
                if (_768 || (_769 || _770))
                {
                    _918 = _800;
                }
                else
                {
                    bool _803 = 0.0f <= _765;
                    bool _804 = 0.0f <= _766;
                    bool _805 = 0.0f <= _767;
                    bool _806 = 0u != (8u & _232);
                    uint _888;
                    if (_803 ? (_804 ? (_805 ? (!_806) : true) : true) : true)
                    {
                        _888 = _800;
                    }
                    else
                    {
                        uint _827 = 1032u + shift_T4_380;
                        float _858 = asfloat(heap_ByteAddressBuffer(view_T5_1c0).Load<uint>((min((base_T5_1c0 + 160u), 2147483584u) >> 2u) * 4 + 0));
                        uint _861 = 1052u + (uint(int(float(_714))) << 4u);
                        uint _863 = _861 + shift_T4_380;
                        float _870 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_863 < shift_T4_380) ? _861 : _863), 2147483584u) >> 2u) * 4 + 0));
                        precise float _872 = 3.4641015529632568359375f * _858;
                        float _875 = (_858 == 0.0f) ? 0.0f : _872;
                        precise float _876 = 1.0f / float(asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_827))));
                        precise float _877 = _875 * _870;
                        float _881 = ((_875 == 0.0f) || (_870 == 0.0f)) ? 0.0f : _877;
                        precise float _882 = _881 * _876;
                        _888 = asuint(((_881 == 0.0f) || (_876 == 0.0f)) ? 0.0f : _882);
                    }
                    uint _3585;
                    if (_803 && (_804 && (_805 && _806)))
                    {
                        _3585 = _888;
                    }
                    else
                    {
                        _3585 = asuint(asfloat(uint2(_583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 160u), 2147483584u) >> 2u) + 1u) * 4 + 0))).y);
                    }
                    _918 = _3585;
                }

                uint _cap = heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 112u), 2147483584u) >> 2u) + 2u) * 4 + 0);
                uint _930 = (_655 >> 23u) & 255u;
                bool _936 = _930 == 255u;
                bool _937 = (_655 & 8388607u) == 0u;
                uint _944 = _936 ? 9u : ((_930 == 0u) ? (_937 ? 6u : 7u) : 8u);
                uint _953 = ((!_937) && _936) ? uint((_655 & 4194304u) != 0u) : (((_655 >> 31u) != 0u) ? (11u - _944) : _944);
                uint _958 = (_652 >> 23u) & 255u;
                bool _962 = _958 == 255u;
                bool _963 = (_652 & 8388607u) == 0u;
                uint _968 = _962 ? 9u : ((_958 == 0u) ? (_963 ? 6u : 7u) : 8u);
                uint _975 = ((!_963) && _962) ? uint((_652 & 4194304u) != 0u) : (((_652 >> 31u) != 0u) ? (11u - _968) : _968);
                uint _980 = (_658 >> 23u) & 255u;
                bool _984 = _980 == 255u;
                bool _985 = (_658 & 8388607u) == 0u;
                uint _990 = _984 ? 9u : ((_980 == 0u) ? (_985 ? 6u : 7u) : 8u);
                uint _997 = ((!_985) && _984) ? uint((_658 & 4194304u) != 0u) : (((_658 >> 31u) != 0u) ? (11u - _990) : _990);
                uint _1362;
                uint _1363;
                uint _1364;
                uint _1365;
                uint _1366;
                uint _1367;
                uint _1368;
                uint _1369;
                uint _1370;
                uint _1371;
                uint _1373;
                uint _1374;
                uint _1375;
                uint _1376;
                uint _1377;
                bool _3317;
                bool _3591;
                uint slot_T4_260 = table_lists.Load<uint>(((_110 + 608u) >> 5u) << 2u);
                uint view_T4_260 = min(slot_T4_260, 999999u);
                uint shift_T4_260 = view_shifts.Load<uint>((min((min(slot_T4_260, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0);
                if ((((3u >> _953) & 1u) != 0u) || ((((3u >> _975) & 1u) != 0u) || (((3u >> _997) & 1u) != 0u)))
                {
                    _1362 = 0u;
                    _1363 = 31u;
                    _1364 = 4294967295u;
                    _1365 = 0u;
                    _1366 = 4294967295u;
                    _1367 = 0u;
                    _1368 = 4294967295u;
                    _1369 = 0u;
                    _1370 = 0u;
                    _1371 = 3212836864u;
                    _1373 = 0u;
                    _1374 = 0u;
                    _1375 = _918;
                    _1376 = 0u;
                    _1377 = 4294967295u;
                    _3591 = _3586;
                    _3317 = true;
                }
                else
                {
                    uint _3500;
                    uint _3505;
                    uint _3510;
                    uint _3515;
                    uint _3520;
                    uint _3525;
                    uint _3530;
                    uint _3535;
                    uint _3540;
                    uint _3545;
                    uint _3550;
                    uint _3555;
                    uint _3560;
                    uint _3565;
                    uint _3570;
                    bool _3590;
                    bool _3610;
                    if ((((516u >> _953) & 1u) != 0u) || ((((516u >> _975) & 1u) != 0u) || (((516u >> _997) & 1u) != 0u)))
                    {
                        _3500 = 0u;
                        _3505 = 31u;
                        _3510 = 4294967295u;
                        _3515 = 0u;
                        _3520 = 4294967295u;
                        _3525 = 0u;
                        _3530 = 4294967295u;
                        _3535 = 0u;
                        _3540 = 0u;
                        _3545 = 3212836864u;
                        _3550 = 0u;
                        _3555 = 0u;
                        _3560 = _918;
                        _3565 = 0u;
                        _3570 = 4294967295u;
                        _3590 = _3586;
                        _3610 = true;
                    }
                    else
                    {
                        uint _1016 = (_469 >> 23u) & 255u;
                        bool _1020 = _1016 == 255u;
                        bool _1021 = (_469 & 8388607u) == 0u;
                        uint _1026 = _1020 ? 9u : ((_1016 == 0u) ? (_1021 ? 6u : 7u) : 8u);
                        uint _1033 = ((!_1021) && _1020) ? uint((_469 & 4194304u) != 0u) : (((_469 >> 31u) != 0u) ? (11u - _1026) : _1026);
                        uint _1038 = (_458 >> 23u) & 255u;
                        bool _1042 = _1038 == 255u;
                        bool _1043 = (_458 & 8388607u) == 0u;
                        uint _1048 = _1042 ? 9u : ((_1038 == 0u) ? (_1043 ? 6u : 7u) : 8u);
                        uint _1055 = ((!_1043) && _1042) ? uint((_458 & 4194304u) != 0u) : (((_458 >> 31u) != 0u) ? (11u - _1048) : _1048);
                        uint _1060 = (_474 >> 23u) & 255u;
                        bool _1064 = _1060 == 255u;
                        bool _1065 = (_474 & 8388607u) == 0u;
                        uint _1070 = _1064 ? 9u : ((_1060 == 0u) ? (_1065 ? 6u : 7u) : 8u);
                        uint _1077 = ((!_1065) && _1064) ? uint((_474 & 4194304u) != 0u) : (((_474 >> 31u) != 0u) ? (11u - _1070) : _1070);
                        uint _3499;
                        uint _3504;
                        uint _3509;
                        uint _3514;
                        uint _3519;
                        uint _3524;
                        uint _3529;
                        uint _3534;
                        uint _3539;
                        uint _3544;
                        uint _3549;
                        uint _3554;
                        uint _3559;
                        uint _3564;
                        uint _3569;
                        bool _3589;
                        bool _3609;
                        if ((((3u >> _1033) & 1u) != 0u) || ((((3u >> _1055) & 1u) != 0u) || (((3u >> _1077) & 1u) != 0u)))
                        {
                            _3499 = 0u;
                            _3504 = 31u;
                            _3509 = 4294967295u;
                            _3514 = 0u;
                            _3519 = 4294967295u;
                            _3524 = 0u;
                            _3529 = 4294967295u;
                            _3534 = 0u;
                            _3539 = 0u;
                            _3544 = 3212836864u;
                            _3549 = 0u;
                            _3554 = 0u;
                            _3559 = _918;
                            _3564 = 0u;
                            _3569 = 4294967295u;
                            _3589 = _3586;
                            _3609 = true;
                        }
                        else
                        {
                            uint _3498;
                            uint _3503;
                            uint _3508;
                            uint _3513;
                            uint _3518;
                            uint _3523;
                            uint _3528;
                            uint _3533;
                            uint _3538;
                            uint _3543;
                            uint _3548;
                            uint _3553;
                            uint _3558;
                            uint _3563;
                            uint _3568;
                            bool _3588;
                            bool _3608;
                            if ((((516u >> _1033) & 1u) != 0u) || ((((516u >> _1055) & 1u) != 0u) || (((516u >> _1077) & 1u) != 0u)))
                            {
                                _3498 = 0u;
                                _3503 = 31u;
                                _3508 = 4294967295u;
                                _3513 = 0u;
                                _3518 = 4294967295u;
                                _3523 = 0u;
                                _3528 = 4294967295u;
                                _3533 = 0u;
                                _3538 = 0u;
                                _3543 = 3212836864u;
                                _3548 = 0u;
                                _3553 = 0u;
                                _3558 = _918;
                                _3563 = 0u;
                                _3568 = 4294967295u;
                                _3588 = _3586;
                                _3608 = true;
                            }
                            else
                            {
                                float _1101 = mad(9.9999997473787516355514526367188e-05f, _473, _657);
                                uint _1106 = (0.0f <= asfloat(_918)) ? _918 : 1176256512u;
                                float _1108 = mad(9.9999997473787516355514526367188e-05f, _457, _651);
                                float _1109 = mad(9.9999997473787516355514526367188e-05f, _468, _654);
                                _47[(countbits((WaveGetLaneIndex() >= 32u) ? 4294967295u : ((1u << (WaveGetLaneIndex() & 31u)) - 1u)) << 2u) >> 2u] = 4294967295u;
                                float _1113 = asfloat(_1106);
                                bool _1147 = ((((((0.0f <= _1113) && (!(isnan(_1108) || isnan(_1108)))) && (!(isnan(_1109) || isnan(_1109)))) && (!(isnan(_1101) || isnan(_1101)))) && (!(isnan(_457) || isnan(_457)))) && (!(isnan(_468) || isnan(_468)))) && (!(isnan(_473) || isnan(_473)));
                                if (_1147)
                                {
                                    RayDesc _6ident = {float3(_1108, _1109, _1101), 0.0f, float3(_457, _468, _473), _1113};

                                    _1116.TraceRayInline(_36, 16u, 218u, _6ident);
                                }
                                uint _1153;
                                uint _1155;
                                uint _1157;
                                uint _1159;
                                uint _1161;
                                uint _1163;
                                uint _1165;
                                _1153 = 0u;
                                _1155 = 1176256512u;
                                _1157 = 1176256512u;
                                _1159 = 1176256512u;
                                _1161 = 31u;
                                _1163 = 0u;
                                _1165 = 1176256512u;
                                uint _1160;
                                uint _1154;
                                uint _1156;
                                uint _1158;
                                uint _1162;
                                uint _1164;
                                uint _1166;
                                bool _3319;
                                bool _3587;

                                uint _1151 = 0u;
                                bool _capped1 = false;
                                for (;;)
                                {
                                    bool _1168;
                                    if (_1147)
                                    {
                                        bool _1167 = _1116.Proceed();
                                        _1168 = _1167;
                                    }
                                    else
                                    {
                                        _1168 = false;
                                    }
                                    if (!(0u != uint(_1168)))
                                    {
                                        _3587 = false;
                                        _3319 = true;
                                        break;
                                    }

                                    _1151 += 1u;
                                    if (_cap <= _1151)
                                    {
                                        _1116.Abort();
                                        _capped1 = true;
                                        _3587 = false;
                                        _3319 = true;
                                        break;
                                    }
                                    float _1243 = _1116.CandidateTriangleRayT();
                                    uint _1244 = asuint(_1243);
                                    uint _1245 = _1116.CandidateInstanceID();
                                    uint _1246 = _1116.CandidateInstanceContributionToHitGroupIndex();
                                    uint _1247 = _1116.CandidateGeometryIndex();
                                    uint _1249 = _1116.CandidatePrimitiveIndex();
                                    uint _1252 = ((_1247 << 8u) >> 8u) + (16777215u & _1246);
                                    uint _1253 = _1252 * 116u;
                                    uint _1268 = _1253 + shift_T4_260;
                                    uint _1278 = asuint(asfloat(heap_ByteAddressBuffer(view_T4_260).Load<uint>((min(((_1268 < shift_T4_260) ? _1253 : _1268), 2147483584u) >> 2u) * 4 + 0)));
                                    bool _1281 = 0u == (4096u & _1278);
                                    uint _1349;
                                    if (_1281)
                                    {
                                        uint _1282 = 2048u & _1278;
                                        bool _1284 = 0u == _1282;
                                        uint _1331;
                                        uint _1332;
                                        uint _1333;
                                        uint _1334;
                                        uint _1335;
                                        if (_1284)
                                        {
                                            uint _1285 = 245760u & _1278;
                                            bool _1287 = 0u == _1285;
                                            uint _1300;
                                            uint _1301;
                                            uint _1302;
                                            uint _1303;
                                            uint _1304;
                                            if (_1287)
                                            {
                                                bool _1293 = !(1u == (1u & (_1278 >> 9u)));
                                                uint _1297;
                                                uint _1298;
                                                if ((_1243 < asfloat(_1155)) ? _1293 : true)
                                                {
                                                    _1297 = _1161;
                                                    _1298 = _1155;
                                                }
                                                else
                                                {
                                                    _1297 = 1023u & _1245;
                                                    _1298 = _1244;
                                                }
                                                _1300 = _1297;
                                                _1301 = _1298;
                                                _1302 = _1153;
                                                _1303 = _1157;
                                                _1304 = _1293 ? 4294967295u : 0u;
                                            }
                                            else
                                            {
                                                _1300 = _1278;
                                                _1301 = _1252;
                                                _1302 = _1285;
                                                _1303 = 0u;
                                                _1304 = 0u;
                                            }
                                            uint _3578;
                                            uint _3579;
                                            uint _3580;
                                            uint _3581;
                                            uint _3582;
                                            if (_1287)
                                            {
                                                _3578 = _1300;
                                                _3579 = _1301;
                                                _3580 = _1302;
                                                _3581 = _1303;
                                                _3582 = _1304;
                                            }
                                            else
                                            {
                                                uint _1305 = 131072u & _1300;
                                                uint _1309 = (_1305 << 14u) | _1153;
                                                uint _1324;
                                                uint _1325;
                                                if (_1243 < asfloat(_1157))
                                                {
                                                    uint _3583;
                                                    uint _3584;
                                                    if (0u == _1305)
                                                    {
                                                        _3583 = (((_1309 & 2147483648u) | _1301) | (2147450880u & (_1249 << 15u))) | 16384u;
                                                        _3584 = _1244;
                                                    }
                                                    else
                                                    {
                                                        _3583 = _1309;
                                                        _3584 = _1244;
                                                    }
                                                    _1324 = _3583;
                                                    _1325 = _3584;
                                                }
                                                else
                                                {
                                                    _1324 = _1309;
                                                    _1325 = _1157;
                                                }
                                                _3578 = _1161;
                                                _3579 = _1155;
                                                _3580 = _1324;
                                                _3581 = _1325;
                                                _3582 = 0u;
                                            }
                                            _1331 = _3578;
                                            _1332 = _3579;
                                            _1333 = _3580;
                                            _1334 = _3581;
                                            _1335 = _3582;
                                        }
                                        else
                                        {
                                            _1331 = _1278;
                                            _1332 = _1252;
                                            _1333 = _1282;
                                            _1334 = 0u;
                                            _1335 = 0u;
                                        }
                                        uint _3571;
                                        uint _3572;
                                        uint _3573;
                                        uint _3574;
                                        uint _3575;
                                        uint _3576;
                                        uint _3577;
                                        if (_1284)
                                        {
                                            _3571 = _1333;
                                            _3572 = _1332;
                                            _3573 = _1334;
                                            _3574 = _1331;
                                            _3575 = _1163;
                                            _3576 = _1165;
                                            _3577 = _1335;
                                        }
                                        else
                                        {
                                            uint _1340;
                                            uint _1341;
                                            if (_1243 < asfloat(_1165))
                                            {
                                                _1340 = 1u + (1023u & _1245);
                                                _1341 = _1244;
                                            }
                                            else
                                            {
                                                _1340 = _1163;
                                                _1341 = _1165;
                                            }
                                            _3571 = _1153;
                                            _3572 = _1155;
                                            _3573 = _1157;
                                            _3574 = _1161;
                                            _3575 = _1340;
                                            _3576 = _1341;
                                            _3577 = 0u;
                                        }
                                        _1154 = _3571;
                                        _1156 = _3572;
                                        _1158 = _3573;
                                        _1162 = _3574;
                                        _1164 = _3575;
                                        _1166 = _3576;
                                        _1349 = _3577;
                                    }
                                    else
                                    {
                                        _1154 = _1153;
                                        _1156 = _1155;
                                        _1158 = _1157;
                                        _1162 = _1161;
                                        _1164 = _1163;
                                        _1166 = _1165;
                                        _1349 = 0u;
                                    }
                                    bool _1350 = !_1281;
                                    uint _1353 = _1159 | _1244;
                                    _1160 = _1350 ? asuint(((_1353 & 2147483647u) == 0u) ? asfloat(_1353) : min(asfloat(_1159), _1243)) : _1159;
                                    if ((_1350 ? 0u : _1349) == 4294967295u)
                                    {
                                        _1116.CommitNonOpaqueTriangleHit();
                                    }
                                    _1153 = _1154;
                                    _1155 = _1156;
                                    _1157 = _1158;
                                    _1159 = _1160;
                                    _1161 = _1162;
                                    _1163 = _1164;
                                    _1165 = _1166;
                                }
                                uint _3497;
                                uint _3502;
                                uint _3507;
                                uint _3512;
                                uint _3517;
                                uint _3522;
                                uint _3527;
                                uint _3532;
                                uint _3537;
                                uint _3542;
                                uint _3547;
                                uint _3552;
                                uint _3557;
                                uint _3562;
                                uint _3567;
                                bool _3607;
                                if (_3319)
                                {
                                    bool _1184;
                                    float _1185;
                                    bool _1186;
                                    float _1187;
                                    float _1188;
                                    uint _1189;
                                    uint _1190;
                                    uint _1191;
                                    uint _1192;
                                    if (_1147)
                                    {
                                        uint _1171 = _1116.CommittedStatus();
                                        float _1173 = _1116.CommittedRayT();
                                        bool _1174 = _1116.CommittedTriangleFrontFace();
                                        float2 _1175 = _1116.CommittedTriangleBarycentrics();
                                        float2 _1177 = _1116.CommittedTriangleBarycentrics();
                                        uint _1179 = _1116.CommittedInstanceContributionToHitGroupIndex();
                                        uint _1180 = _1116.CommittedInstanceIndex();
                                        uint _1181 = _1116.CommittedGeometryIndex();
                                        uint _1183 = _1116.CommittedPrimitiveIndex();
                                        _1184 = _1171 == 1u;
                                        _1185 = _1173;
                                        _1186 = _1174;
                                        _1187 = _1175.x;
                                        _1188 = _1177.y;
                                        _1189 = _1179;
                                        _1190 = _1180;
                                        _1191 = _1181 << 8u;
                                        _1192 = _1183;
                                    }
                                    else
                                    {
                                        _1184 = false;
                                        _1185 = 0.0f;
                                        _1186 = false;
                                        _1187 = 0.0f;
                                        _1188 = 0.0f;
                                        _1189 = 0u;
                                        _1190 = 0u;
                                        _1191 = 0u;
                                        _1192 = 0u;
                                    }
                                    uint _1198 = _1184 ? _1191 : 0u;
                                    uint _1202 = uint(_1184);
                                    uint _1203 = _1184 ? asuint(_1185) : _1106;
                                    uint _1205 = _1184 ? asuint(_1187) : 0u;
                                    float _1208 = asfloat(_1203);
                                    uint _1211 = (asfloat(_1155) <= _1208) ? _1161 : 31u;
                                    uint _1216 = uint(asfloat(_1159) <= _1208);
                                    uint _1219 = (asfloat(_1157) < _1208) ? _1153 : 0u;
                                    bool _1220 = 0u != _1202;
                                    uint _3496;
                                    uint _3501;
                                    uint _3506;
                                    uint _3511;
                                    uint _3516;
                                    uint _3521;
                                    uint _3526;
                                    uint _3531;
                                    uint _3536;
                                    uint _3541;
                                    uint _3546;
                                    uint _3551;
                                    uint _3556;
                                    uint _3561;
                                    uint _3566;

                                    if (!(_capped1 || (0u != (_1220 ? ((4u > (4u & _1202)) ? 1u : 2u) : 0u))))
                                    {
                                        _3496 = _1219;
                                        _3501 = _1211;
                                        _3506 = 4294967295u;
                                        _3511 = 0u;
                                        _3516 = 4294967295u;
                                        _3521 = 0u;
                                        _3526 = 4294967295u;
                                        _3531 = 0u;
                                        _3536 = 0u;
                                        _3541 = 3212836864u;
                                        _3546 = 0u;
                                        _3551 = _1216;
                                        _3556 = _1203;
                                        _3561 = _1205;
                                        _3566 = 4294967295u;
                                    }
                                    else
                                    {
                                        bool _1227 = _1220 ? (!_1220) : true;
                                        uint _1229;
                                        if (_1227)
                                        {
                                            _1229 = 0u;
                                        }
                                        else
                                        {
                                            _1229 = _1198 >> 8u;
                                        }
                                        uint _1233;
                                        if (_1220 ? false : true)
                                        {
                                            _1233 = 0u;
                                        }
                                        else
                                        {
                                            _1233 = _1198 >> 8u;
                                        }
                                        uint _1235;
                                        if (_1227)
                                        {
                                            _1235 = 4294967295u;
                                        }
                                        else
                                        {
                                            _1235 = _1184 ? _1192 : 0u;
                                        }
                                        precise float _1238 = 9.9999997473787516355514526367188e-05f + _1208;
                                        _3496 = _1219;
                                        _3501 = _1211;

                                        _3506 = _capped1 ? 1023u : _1233;

                                        _3511 = _capped1 ? 0u : ((asfloat(_1165) <= _1208) ? _1163 : 0u);
                                        _3516 = _capped1 ? 4294967295u : (65535u & (_1184 ? _1190 : 0u));
                                        _3521 = _1184 ? asuint(_1188) : 0u;
                                        _3526 = _capped1 ? 4294967295u : _1235;
                                        _3531 = _capped1 ? 0u : uint(254u == (_1184 ? (_1186 ? 254u : 255u) : 0u));
                                        _3536 = _1205;
                                        _3541 = _capped1 ? 3212836864u : asuint(_1238);
                                        _3546 = 1u;
                                        _3551 = _1216;
                                        _3556 = _1203;
                                        _3561 = _1205;
                                        _3566 = _1229 + (16777215u & (_1184 ? _1189 : 0u));
                                    }
                                    _3497 = _3496;
                                    _3502 = _3501;
                                    _3507 = _3506;
                                    _3512 = _3511;
                                    _3517 = _3516;
                                    _3522 = _3521;
                                    _3527 = _3526;
                                    _3532 = _3531;
                                    _3537 = _3536;
                                    _3542 = _3541;
                                    _3547 = _3546;
                                    _3552 = _3551;
                                    _3557 = _3556;
                                    _3562 = _3561;
                                    _3567 = _3566;
                                    _3607 = true;
                                }
                                else
                                {
                                    _3497 = _583;
                                    _3502 = _583;
                                    _3507 = _583;
                                    _3512 = _583;
                                    _3517 = _583;
                                    _3522 = _583;
                                    _3527 = _583;
                                    _3532 = _583;
                                    _3537 = _583;
                                    _3542 = _583;
                                    _3547 = _583;
                                    _3552 = _583;
                                    _3557 = _583;
                                    _3562 = _583;
                                    _3567 = _583;
                                    _3607 = false;
                                }
                                _3498 = _3497;
                                _3503 = _3502;
                                _3508 = _3507;
                                _3513 = _3512;
                                _3518 = _3517;
                                _3523 = _3522;
                                _3528 = _3527;
                                _3533 = _3532;
                                _3538 = _3537;
                                _3543 = _3542;
                                _3548 = _3547;
                                _3553 = _3552;
                                _3558 = _3557;
                                _3563 = _3562;
                                _3568 = _3567;
                                _3588 = _3587;
                                _3608 = _3607;
                            }
                            _3499 = _3498;
                            _3504 = _3503;
                            _3509 = _3508;
                            _3514 = _3513;
                            _3519 = _3518;
                            _3524 = _3523;
                            _3529 = _3528;
                            _3534 = _3533;
                            _3539 = _3538;
                            _3544 = _3543;
                            _3549 = _3548;
                            _3554 = _3553;
                            _3559 = _3558;
                            _3564 = _3563;
                            _3569 = _3568;
                            _3589 = _3588;
                            _3609 = _3608;
                        }
                        _3500 = _3499;
                        _3505 = _3504;
                        _3510 = _3509;
                        _3515 = _3514;
                        _3520 = _3519;
                        _3525 = _3524;
                        _3530 = _3529;
                        _3535 = _3534;
                        _3540 = _3539;
                        _3545 = _3544;
                        _3550 = _3549;
                        _3555 = _3554;
                        _3560 = _3559;
                        _3565 = _3564;
                        _3570 = _3569;
                        _3590 = _3589;
                        _3610 = _3609;
                    }
                    _1362 = _3500;
                    _1363 = _3505;
                    _1364 = _3510;
                    _1365 = _3515;
                    _1366 = _3520;
                    _1367 = _3525;
                    _1368 = _3530;
                    _1369 = _3535;
                    _1370 = _3540;
                    _1371 = _3545;
                    _1373 = _3550;
                    _1374 = _3555;
                    _1375 = _3560;
                    _1376 = _3565;
                    _1377 = _3570;
                    _3591 = _3590;
                    _3317 = _3610;
                }
                uint _3339;
                uint _3348;
                uint _3357;
                uint _3366;
                uint _3375;
                uint _3384;
                uint _3393;
                uint _3402;
                uint _3411;
                uint _3420;
                uint _3429;
                uint _3438;
                uint _3447;
                uint _3456;
                uint _3465;
                bool _3605;
                if (_3317)
                {
                    bool _1378 = 0u == _1373;
                    bool _1379 = 1023u == _1364;
                    uint _1561;
                    uint _1562;
                    uint _1563;
                    uint _1564;
                    bool _3321;
                    bool _3594;
                    if (_1378 ? false : (!_1379))
                    {
                        _1561 = _1374;
                        _1562 = _1375;
                        _1563 = _1376;
                        _1564 = _1377;
                        _3594 = _3591;
                        _3321 = true;
                    }
                    else
                    {
                        uint _1404 = asuint(asfloat(uint4(_583, _583, _583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 64u), 2147483584u) >> 2u) + 3u) * 4 + 0))).w);
                        uint _3489;
                        uint _3491;
                        uint _3493;
                        uint _3495;
                        bool _3593;
                        bool _3612;
                        if (_475 ? false : true)
                        {
                            _3489 = _1374;
                            _3491 = _1404;
                            _3493 = 0u;
                            _3495 = _1377;
                            _3593 = _3591;
                            _3612 = true;
                        }
                        else
                        {
                            _47[(countbits((WaveGetLaneIndex() >= 32u) ? 4294967295u : ((1u << (WaveGetLaneIndex() & 31u)) - 1u)) << 2u) >> 2u] = 4294967295u;
                            bool _1445 = (((((!(isnan(_651) || isnan(_651))) && (!(isnan(_654) || isnan(_654)))) && (!(isnan(_657) || isnan(_657)))) && (!(isnan(_457) || isnan(_457)))) && (!(isnan(_468) || isnan(_468)))) && (!(isnan(_473) || isnan(_473)));
                            if (_1445)
                            {
                                RayDesc _7ident = {float3(_651, _654, _657), 0.0f, float3(_457, _468, _473), 10000.0f};

                                _1416.TraceRayInline(_37, 2u, 255u, _7ident);
                            }
                            uint _1451;
                            _1451 = 1176256512u;
                            uint _1452;
                            bool _3323;
                            bool _3592;

                            uint _1449 = 0u;
                            bool _capped2 = false;
                            for (;;)
                            {
                                bool _1454;
                                if (_1445)
                                {
                                    bool _1453 = _1416.Proceed();
                                    _1454 = _1453;
                                }
                                else
                                {
                                    _1454 = false;
                                }
                                bool _1457 = !(0u != uint(_1454));
                                if (_1378 ? _1457 : (_1379 ? _1457 : true))
                                {
                                    _3592 = false;
                                    _3323 = true;
                                    break;
                                }

                                _1449 += 1u;
                                if (_cap <= _1449)
                                {
                                    _1416.Abort();
                                    _capped2 = true;
                                    _3592 = false;
                                    _3323 = true;
                                    break;
                                }
                                float _1460 = _1416.CandidateTriangleRayT();
                                bool _1461 = _1416.CandidateTriangleFrontFace();
                                uint _1463 = _1461 ? 254u : 255u;
                                uint _1466 = _1451 | asuint(_1460);
                                bool _1472 = 254u == _1463;
                                _1452 = (_475 && (_1378 ? _1472 : (_1379 && _1472))) ? asuint(((_1466 & 2147483647u) == 0u) ? asfloat(_1466) : min(asfloat(_1451), _1460)) : _1451;
                                if (_1463 != 254u)
                                {
                                    _1416.CommitNonOpaqueTriangleHit();
                                }
                                _1451 = _1452;
                            }
                            uint _3488;
                            uint _3490;
                            uint _3492;
                            uint _3494;
                            bool _3611;
                            if (_3323)
                            {
                                bool _1481;
                                float _1482;
                                if (_1445)
                                {
                                    uint _1478 = _1416.CommittedStatus();
                                    float _1480 = _1416.CommittedRayT();
                                    _1481 = _1478 == 1u;
                                    _1482 = _1480;
                                }
                                else
                                {
                                    _1481 = false;
                                    _1482 = 0.0f;
                                }
                                bool _1486 = 0u != uint(_1481);

                                bool _1487 = (_1486 || _capped2) ? false : true;
                                uint _1545;
                                uint _1546;
                                if (_1378 ? _1487 : (_1379 ? _1487 : true))
                                {
                                    _1545 = 0u;
                                    _1546 = 0u;
                                }
                                else
                                {
                                    float4 _1509 = asfloat(uint4(_583, _583, _583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 448u), 2147483584u) >> 2u) + 3u) * 4 + 0)));
                                    float _1510 = _1509.w;
                                    float _1521 = asfloat(_1481 ? asuint(_1482) : 1176256512u);
                                    float _1522 = asfloat(_1451);
                                    precise float _1524 = 0.001000000047497451305389404296875f - _1510;
                                    precise float _1526 = 0.001000000047497451305389404296875f + _1510;
                                    precise float _1527 = 0.001000000047497451305389404296875f - asfloat(uint4(_583, _583, _583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 480u), 2147483584u) >> 2u) + 3u) * 4 + 0))).w;
                                    bool _1528 = _1524 < _1521;
                                    bool _1529 = _1526 > _1522;
                                    bool _1530 = _1521 >= _1527;
                                    bool _1531 = (_1486 || _capped2) ? _1530 : false;
                                    bool _1540 = (_1486 || _capped2) ? ((_1521 < _1522) ? (_1528 ? (_1529 || _1530) : _1530) : (_1528 && _1529)) : false;
                                    _1545 = uint(_475 && (_1378 ? _1531 : (_1379 && _1531)));
                                    _1546 = (_475 && (_1378 ? _1540 : (_1379 && _1540))) ? 4294967295u : 0u;
                                }
                                bool _1547 = 4294967295u == _1546;
                                bool _1553 = _1547 && (0u != _1545);
                                _3488 = uint(_475 && (_1378 ? _1553 : (_1379 && _1553)));
                                _3490 = _1404;
                                _3492 = uint(_475 && (_1378 ? _1547 : (_1379 && _1547)));
                                _3494 = _655;
                                _3611 = true;
                            }
                            else
                            {
                                _3488 = _583;
                                _3490 = _583;
                                _3492 = _583;
                                _3494 = _583;
                                _3611 = false;
                            }
                            _3489 = _3488;
                            _3491 = _3490;
                            _3493 = _3492;
                            _3495 = _3494;
                            _3593 = _3592;
                            _3612 = _3611;
                        }
                        _1561 = _3489;
                        _1562 = _3491;
                        _1563 = _3493;
                        _1564 = _3495;
                        _3594 = _3593;
                        _3321 = _3612;
                    }
                    uint _3338;
                    uint _3347;
                    uint _3356;
                    uint _3365;
                    uint _3374;
                    uint _3383;
                    uint _3392;
                    uint _3401;
                    uint _3410;
                    uint _3419;
                    uint _3428;
                    uint _3437;
                    uint _3446;
                    uint _3455;
                    uint _3464;
                    bool _3604;
                    if (_3321)
                    {
                        uint _1733;
                        uint _1734;
                        bool _3325;
                        bool _3597;
                        if (_1378 || _1379)
                        {
                            _1733 = _1562;
                            _1734 = _1563;
                            _3597 = _3594;
                            _3325 = true;
                        }
                        else
                        {
                            uint _1566 = 16383u & _1564;
                            uint _1568 = _1566 * 116u;
                            uint _1582 = _1568 + shift_T4_260;
                            uint _1595 = (4290772992u > asuint(asfloat(heap_ByteAddressBuffer(view_T4_260).Load<uint>(_1582)))) ? _1566 : 65535u;
                            uint _3484;
                            uint _3486;
                            bool _3596;
                            bool _3614;
                            if (_475)
                            {
                                _47[(countbits((WaveGetLaneIndex() >= 32u) ? 4294967295u : ((1u << (WaveGetLaneIndex() & 31u)) - 1u)) << 2u) >> 2u] = 4294967295u;
                                bool _1635 = (((((!(isnan(_651) || isnan(_651))) && (!(isnan(_654) || isnan(_654)))) && (!(isnan(_657) || isnan(_657)))) && (!(isnan(_457) || isnan(_457)))) && (!(isnan(_468) || isnan(_468)))) && (!(isnan(_473) || isnan(_473)));
                                if (_1635)
                                {
                                    RayDesc _8ident = {float3(_651, _654, _657), 0.0f, float3(_457, _468, _473), 10000.0f};

                                    _1606.TraceRayInline(_37, 2u, 255u, _8ident);
                                }
                                uint _1640;
                                _1640 = 1176256512u;
                                uint _1641;
                                bool _3327;
                                bool _3595;

                                uint _1638 = 0u;
                                bool _capped3 = false;
                                for (;;)
                                {
                                    bool _1643;
                                    if (_1635)
                                    {
                                        bool _1642 = _1606.Proceed();
                                        _1643 = _1642;
                                    }
                                    else
                                    {
                                        _1643 = false;
                                    }
                                    if (!(0u != uint(_1643)))
                                    {
                                        _3595 = false;
                                        _3327 = true;
                                        break;
                                    }

                                    _1638 += 1u;
                                    if (_cap <= _1638)
                                    {
                                        _1606.Abort();
                                        _capped3 = true;
                                        _3595 = false;
                                        _3327 = true;
                                        break;
                                    }
                                    float _1718 = _1606.CandidateTriangleRayT();
                                    bool _1719 = _1606.CandidateTriangleFrontFace();
                                    uint _1721 = _1719 ? 254u : 255u;
                                    uint _1724 = _1640 | asuint(_1718);
                                    _1641 = (254u == _1721) ? asuint(((_1724 & 2147483647u) == 0u) ? asfloat(_1724) : min(asfloat(_1640), _1718)) : _1640;
                                    if (_1721 != 254u)
                                    {
                                        _1606.CommitNonOpaqueTriangleHit();
                                    }
                                    _1640 = _1641;
                                }
                                uint _3483;
                                uint _3485;
                                bool _3613;
                                if (_3327)
                                {
                                    bool _1649;
                                    float _1650;
                                    if (_1635)
                                    {
                                        uint _1646 = _1606.CommittedStatus();
                                        float _1648 = _1606.CommittedRayT();
                                        _1649 = _1646 == 1u;
                                        _1650 = _1648;
                                    }
                                    else
                                    {
                                        _1649 = false;
                                        _1650 = 0.0f;
                                    }
                                    bool _1654 = 0u != uint(_1649);

                                    bool _1654c = _1654 || _capped3;
                                    uint _1715;
                                    if (_1654c ? false : true)
                                    {
                                        _1715 = 0u;
                                    }
                                    else
                                    {
                                        float4 _1675 = asfloat(uint4(_583, _583, _583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 448u), 2147483584u) >> 2u) + 3u) * 4 + 0)));
                                        float _1676 = _1675.w;
                                        float _1677 = asfloat(_1371);
                                        precise float _1678 = _1677 - _1676;
                                        precise float _1679 = _1676 + _1677;
                                        float _1680 = asfloat(_1649 ? asuint(_1650) : 1176256512u);
                                        bool _1681 = _1678 < _1680;
                                        float _1682 = asfloat(_1640);
                                        bool _1683 = _1679 > _1682;
                                        uint _3487;
                                        if (_1654c ? (_1681 && _1683) : true)
                                        {
                                            _3487 = 4294967295u;
                                        }
                                        else
                                        {
                                            precise float _1708 = _1677 - asfloat(uint4(_583, _583, _583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 480u), 2147483584u) >> 2u) + 3u) * 4 + 0))).w;
                                            bool _1710 = (_1680 < _1682) && (_1680 >= _1708);
                                            _3487 = (_1654c ? (_1681 ? (_1683 ? false : _1710) : _1710) : false) ? 4294967295u : 0u;
                                        }
                                        _1715 = _3487;
                                    }
                                    _3483 = _1595;
                                    _3485 = uint(4294967295u == _1715);
                                    _3613 = true;
                                }
                                else
                                {
                                    _3483 = _583;
                                    _3485 = _583;
                                    _3613 = false;
                                }
                                _3484 = _3483;
                                _3486 = _3485;
                                _3596 = _3595;
                                _3614 = _3613;
                            }
                            else
                            {
                                _3484 = _1595;
                                _3486 = 0u;
                                _3596 = _3594;
                                _3614 = true;
                            }
                            _1733 = _3484;
                            _1734 = _3486;
                            _3597 = _3596;
                            _3325 = _3614;
                        }
                        uint _3337;
                        uint _3346;
                        uint _3355;
                        uint _3364;
                        uint _3373;
                        uint _3382;
                        uint _3391;
                        uint _3400;
                        uint _3409;
                        uint _3418;
                        uint _3427;
                        uint _3436;
                        uint _3445;
                        uint _3454;
                        uint _3463;
                        bool _3603;
                        if (_3325)
                        {
                            uint _3336;
                            uint _3345;
                            uint _3354;
                            uint _3363;
                            uint _3372;
                            uint _3381;
                            uint _3390;
                            uint _3399;
                            uint _3408;
                            uint _3417;
                            uint _3426;
                            uint _3435;
                            uint _3444;
                            uint _3453;
                            uint _3462;
                            bool _3602;
                            if (0u != _1373)
                            {
                                uint _1750 = 1588u + shift_T4_380;
                                uint _1759 = 1592u + shift_T4_380;
                                uint _1768 = 1596u + shift_T4_380;
                                uint _1777 = 1600u + shift_T4_380;
                                float _1785 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1777));
                                uint _1786 = 1680u + shift_T4_380;
                                float _1795 = asfloat(_1371);
                                float _1796 = mad(_1795, _457, _651);
                                float _1797 = mad(_1795, _468, _654);
                                float _1798 = mad(_1795, _473, _657);
                                float _1799 = mad(-0.25f, _457, _1796);
                                float _1801 = mad(-0.25f, _468, _1797);
                                float _1802 = mad(-0.25f, _473, _1798);
                                uint _1804 = asuint(mad(_1785, _1801, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1759))));
                                uint _1806 = asuint(mad(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1786)), _1802, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1768))));
                                uint _1808 = asuint(mad(_1785, _1799, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1750))));
                                uint _1811;
                                _1811 = 0u;
                                bool _3329;
                                bool _3598;
                                uint _1809 = 0u;
                                uint _1813 = _1806;
                                uint _1815 = _1804;
                                uint _1817 = _1808;
                                float _1819;
                                float _1822;
                                float _1825;
                                uint _1828;
                                uint _1829;
                                uint _1830;
                                bool _1833;
                                for (;;)
                                {
                                    _1819 = asfloat(_1817);
                                    _1822 = asfloat(_1815);
                                    _1825 = asfloat(_1813);
                                    _1828 = 2147483647u & _1817;
                                    _1829 = 2147483647u & _1815;
                                    _1830 = 2147483647u & _1813;
                                    _1833 = (abs(_1819) >= 1.0f) ? false : ((abs(_1822) >= 1.0f) ? false : (!(abs(_1825) >= 1.0f)));
                                    uint _1862;
                                    if (_1833)
                                    {
                                        _1862 = 0u;
                                    }
                                    else
                                    {
                                        uint _1849 = 1840u + shift_T4_380;
                                        _1862 = ((asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1849))) + 4294967295u) > _1811) ? 4294967295u : 0u;
                                    }
                                    if (4294967295u == _1862)
                                    {
                                        uint _1812 = _1811 + 1u;
                                        uint _2795 = _1812 << 4u;
                                        uint _2796 = _2795 + 1588u;
                                        uint _2797 = _2795 + 1680u;
                                        uint _2813 = _2796 + shift_T4_380;
                                        uint _2821 = _2796 + 4u;
                                        uint _2822 = _2821 + shift_T4_380;
                                        uint _2830 = _2796 + 8u;
                                        uint _2831 = _2830 + shift_T4_380;
                                        uint _2839 = _2796 + 12u;
                                        uint _2840 = _2839 + shift_T4_380;
                                        float _2847 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2840 < shift_T4_380) ? _2839 : _2840), 2147483584u) >> 2u) * 4 + 0));
                                        uint _2848 = _2797 + shift_T4_380;
                                        uint _1810 = _1809 + 1u;
                                        if (_1810 < 4096u)
                                        {
                                            _1809 = _1810;
                                            _1811 = _1812;
                                            _1813 = asuint(mad(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2848 < shift_T4_380) ? _2797 : _2848), 2147483584u) >> 2u) * 4 + 0)), _1802, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2831 < shift_T4_380) ? _2830 : _2831), 2147483584u) >> 2u) * 4 + 0))));
                                            _1815 = asuint(mad(_2847, _1801, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2822 < shift_T4_380) ? _2821 : _2822), 2147483584u) >> 2u) * 4 + 0))));
                                            _1817 = asuint(mad(_2847, _1799, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2813 < shift_T4_380) ? _2796 : _2813), 2147483584u) >> 2u) * 4 + 0))));
                                            continue;
                                        }
                                        else
                                        {
                                            _3598 = true;
                                            _3329 = false;
                                            break;
                                        }
                                    }
                                    else
                                    {
                                        _3598 = false;
                                        _3329 = true;
                                        break;
                                    }
                                }
                                uint _3335;
                                uint _3344;
                                uint _3353;
                                uint _3362;
                                uint _3371;
                                uint _3380;
                                uint _3389;
                                uint _3398;
                                uint _3407;
                                uint _3416;
                                uint _3425;
                                uint _3434;
                                uint _3443;
                                uint _3452;
                                uint _3461;
                                bool _3601;
                                if (_3329)
                                {
                                    if (!((1.0f < asfloat(_1828)) || ((1.0f < asfloat(_1829)) || (1.0f < asfloat(_1830)))))
                                    {
                                        uint _1887 = 1420u + shift_T4_380;
                                        uint _1896 = asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1887)));
                                        uint _1897 = 1424u + shift_T4_380;
                                        uint _1906 = asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_1897)));
                                        float _1907 = mad(_1825, 0.5f, 0.5f);
                                        float _1908 = mad(_1819, 0.5f, 0.5f);
                                        float _1909 = float(_1906);
                                        float _1910 = float(_1896);
                                        precise float _1913 = _1909 * _1907;
                                        float _1917 = ((_1909 == 0.0f) || (_1907 == 0.0f)) ? 0.0f : _1913;
                                        float _1918 = mad(_1822, 0.5f, 0.5f);
                                        uint _1920 = uint(int(mad(_1909, _1907, -0.5f)));
                                        precise float _1922 = _1910 * _1918;
                                        bool _1923 = _1910 == 0.0f;
                                        float _1926 = (_1923 || (_1918 == 0.0f)) ? 0.0f : _1922;
                                        uint _1927 = uint(int(mad(_1910, _1908, -0.5f)));
                                        precise float _1928 = _1910 * _1908;
                                        float _1931 = (_1923 || (_1908 == 0.0f)) ? 0.0f : _1928;
                                        uint _1932 = uint(int(mad(_1910, _1918, -0.5f)));
                                        uint _2138;
                                        uint _1938;
                                        uint _1940;
                                        uint _1942;
                                        uint _1944;
                                        uint _1933 = 0u;
                                        uint _1935 = 0u;
                                        uint _1937 = 4294967295u;
                                        uint _1939 = 4294967295u;
                                        uint _1941 = 4294967295u;
                                        uint _1943 = 0u;
                                        bool _1946;
                                        uint _1947;
                                        bool _1948;
                                        bool _1949;
                                        bool _1951;
                                        for (;;)
                                        {
                                            _1946 = _1896 <= _1932;
                                            _1947 = (_1935 >> 2u) + _1927;
                                            _1948 = _1906 <= _1920;
                                            _1949 = _1896 <= _1947;
                                            _1951 = _1946 || (_1948 || _1949);
                                            uint _2007;
                                            uint _2008;
                                            uint _2009;
                                            uint _2010;
                                            if (_1951)
                                            {
                                                _2007 = _1937;
                                                _2008 = _1939;
                                                _2009 = _1941;
                                                _2010 = _1943;
                                            }
                                            else
                                            {
                                                uint _3479;
                                                uint _3480;
                                                uint _3481;
                                                uint _3482;
                                                if (int(4294967295u) < int((_1920 | _1947) | _1932))
                                                {
                                                    precise float _1956 = 0.5f - _1926;
                                                    precise float _1958 = 0.5f - _1931;
                                                    precise float _1959 = 0.5f - _1917;
                                                    precise float _1960 = _1956 + float(int(_1932));
                                                    precise float _1962 = _1958 + float(int(_1947));
                                                    precise float _1963 = _1960 * _1960;
                                                    bool _1964 = _1960 == 0.0f;
                                                    precise float _1966 = _1959 + float(int(_1920));
                                                    float _1969 = rsqrt(mad(_1966, _1966, mad(_1962, _1962, _1964 ? 0.0f : _1963)));
                                                    precise float _1970 = _1969 * _1960;
                                                    bool _1971 = _1969 == 0.0f;
                                                    float _1973 = (_1971 || _1964) ? 0.0f : _1970;
                                                    precise float _1974 = _1969 * _1962;
                                                    precise float _1978 = _1969 * _1966;
                                                    precise float _1982 = (-0.0f) - _468;
                                                    precise float _1983 = _1982 * _1973;
                                                    precise float _1988 = (-0.0f) - _457;
                                                    precise float _1990 = (-0.0f) - _473;
                                                    float _1992 = clamp(mad((_1971 || (_1966 == 0.0f)) ? 0.0f : _1978, _1990, mad(_1988, (_1971 || (_1962 == 0.0f)) ? 0.0f : _1974, ((_1982 == 0.0f) || (_1973 == 0.0f)) ? 0.0f : _1983)), 0.0f, 1.0f);
                                                    uint _1993 = asuint(_1992);
                                                    float _1994 = asfloat(_1943);
                                                    bool _1995 = _1992 > _1994;
                                                    _3479 = _1995 ? _1920 : _1937;
                                                    _3480 = _1995 ? _1932 : _1939;
                                                    _3481 = _1995 ? _1947 : _1941;
                                                    _3482 = asuint((((_1993 | _1943) & 2147483647u) == 0u) ? asfloat(_1993 & _1943) : max(_1992, _1994));
                                                }
                                                else
                                                {
                                                    _3479 = _1937;
                                                    _3480 = _1939;
                                                    _3481 = _1941;
                                                    _3482 = _1943;
                                                }
                                                _2007 = _3479;
                                                _2008 = _3480;
                                                _2009 = _3481;
                                                _2010 = _3482;
                                            }
                                            uint _2011 = 1u + _1920;
                                            bool _2012 = _1906 <= _2011;
                                            uint _2070;
                                            uint _2071;
                                            uint _2072;
                                            uint _2073;
                                            if (_1946 || (_1949 || _2012))
                                            {
                                                _2070 = _2007;
                                                _2071 = _2008;
                                                _2072 = _2009;
                                                _2073 = _2010;
                                            }
                                            else
                                            {
                                                uint _3475;
                                                uint _3476;
                                                uint _3477;
                                                uint _3478;
                                                if (int(4294967295u) < int((_2011 | _1947) | _1932))
                                                {
                                                    precise float _2019 = 0.5f - _1926;
                                                    precise float _2021 = 0.5f - _1931;
                                                    precise float _2022 = 0.5f - _1917;
                                                    precise float _2023 = _2019 + float(int(_1932));
                                                    precise float _2025 = _2021 + float(int(_1947));
                                                    precise float _2026 = _2023 * _2023;
                                                    bool _2027 = _2023 == 0.0f;
                                                    precise float _2029 = _2022 + float(int(_2011));
                                                    float _2032 = rsqrt(mad(_2029, _2029, mad(_2025, _2025, _2027 ? 0.0f : _2026)));
                                                    precise float _2033 = _2032 * _2023;
                                                    bool _2034 = _2032 == 0.0f;
                                                    float _2036 = (_2034 || _2027) ? 0.0f : _2033;
                                                    precise float _2037 = _2032 * _2025;
                                                    precise float _2041 = _2032 * _2029;
                                                    precise float _2045 = (-0.0f) - _468;
                                                    precise float _2046 = _2045 * _2036;
                                                    precise float _2051 = (-0.0f) - _457;
                                                    precise float _2053 = (-0.0f) - _473;
                                                    float _2055 = clamp(mad((_2034 || (_2029 == 0.0f)) ? 0.0f : _2041, _2053, mad(_2051, (_2034 || (_2025 == 0.0f)) ? 0.0f : _2037, ((_2045 == 0.0f) || (_2036 == 0.0f)) ? 0.0f : _2046)), 0.0f, 1.0f);
                                                    uint _2056 = asuint(_2055);
                                                    float _2057 = asfloat(_2010);
                                                    bool _2058 = _2055 > _2057;
                                                    _3475 = _2058 ? _2011 : _2007;
                                                    _3476 = _2058 ? _1932 : _2008;
                                                    _3477 = _2058 ? _1947 : _2009;
                                                    _3478 = asuint((((_2056 | _2010) & 2147483647u) == 0u) ? asfloat(_2056 & _2010) : max(_2055, _2057));
                                                }
                                                else
                                                {
                                                    _3475 = _2007;
                                                    _3476 = _2008;
                                                    _3477 = _2009;
                                                    _3478 = _2010;
                                                }
                                                _2070 = _3475;
                                                _2071 = _3476;
                                                _2072 = _3477;
                                                _2073 = _3478;
                                            }
                                            uint _2074 = 1u + _1932;
                                            bool _2076 = _1896 <= _2074;
                                            uint _2134;
                                            uint _2135;
                                            uint _2136;
                                            uint _2137;
                                            if (_1948 || (_1949 || _2076))
                                            {
                                                _2134 = _2070;
                                                _2135 = _2071;
                                                _2136 = _2072;
                                                _2137 = _2073;
                                            }
                                            else
                                            {
                                                uint _3471;
                                                uint _3472;
                                                uint _3473;
                                                uint _3474;
                                                if (int(4294967295u) < int((_1920 | _1947) | _2074))
                                                {
                                                    precise float _2083 = 0.5f - _1926;
                                                    precise float _2085 = 0.5f - _1931;
                                                    precise float _2086 = 0.5f - _1917;
                                                    precise float _2087 = _2083 + float(int(_2074));
                                                    precise float _2089 = _2085 + float(int(_1947));
                                                    precise float _2090 = _2087 * _2087;
                                                    bool _2091 = _2087 == 0.0f;
                                                    precise float _2093 = _2086 + float(int(_1920));
                                                    float _2096 = rsqrt(mad(_2093, _2093, mad(_2089, _2089, _2091 ? 0.0f : _2090)));
                                                    precise float _2097 = _2096 * _2087;
                                                    bool _2098 = _2096 == 0.0f;
                                                    float _2100 = (_2098 || _2091) ? 0.0f : _2097;
                                                    precise float _2101 = _2096 * _2089;
                                                    precise float _2105 = _2096 * _2093;
                                                    precise float _2109 = (-0.0f) - _468;
                                                    precise float _2110 = _2109 * _2100;
                                                    precise float _2115 = (-0.0f) - _457;
                                                    precise float _2117 = (-0.0f) - _473;
                                                    float _2119 = clamp(mad((_2098 || (_2093 == 0.0f)) ? 0.0f : _2105, _2117, mad(_2115, (_2098 || (_2089 == 0.0f)) ? 0.0f : _2101, ((_2109 == 0.0f) || (_2100 == 0.0f)) ? 0.0f : _2110)), 0.0f, 1.0f);
                                                    uint _2120 = asuint(_2119);
                                                    float _2121 = asfloat(_2073);
                                                    bool _2122 = _2119 > _2121;
                                                    _3471 = _2122 ? _1920 : _2070;
                                                    _3472 = _2122 ? _2074 : _2071;
                                                    _3473 = _2122 ? _1947 : _2072;
                                                    _3474 = asuint((((_2120 | _2073) & 2147483647u) == 0u) ? asfloat(_2120 & _2073) : max(_2119, _2121));
                                                }
                                                else
                                                {
                                                    _3471 = _2070;
                                                    _3472 = _2071;
                                                    _3473 = _2072;
                                                    _3474 = _2073;
                                                }
                                                _2134 = _3471;
                                                _2135 = _3472;
                                                _2136 = _3473;
                                                _2137 = _3474;
                                            }
                                            _2138 = (_1935 + 1u) + 1u;
                                            if (_1949 || (_2012 || _2076))
                                            {
                                                _1938 = _2134;
                                                _1940 = _2135;
                                                _1942 = _2136;
                                                _1944 = _2137;
                                            }
                                            else
                                            {
                                                uint _3467;
                                                uint _3468;
                                                uint _3469;
                                                uint _3470;
                                                if (int(4294967295u) < int((_2011 | _1947) | _2074))
                                                {
                                                    precise float _2145 = 0.5f - _1926;
                                                    precise float _2147 = 0.5f - _1931;
                                                    precise float _2148 = 0.5f - _1917;
                                                    precise float _2149 = _2145 + float(int(_2074));
                                                    precise float _2151 = _2147 + float(int(_1947));
                                                    precise float _2152 = _2149 * _2149;
                                                    bool _2153 = _2149 == 0.0f;
                                                    precise float _2155 = _2148 + float(int(_2011));
                                                    float _2158 = rsqrt(mad(_2155, _2155, mad(_2151, _2151, _2153 ? 0.0f : _2152)));
                                                    precise float _2159 = _2158 * _2149;
                                                    bool _2160 = _2158 == 0.0f;
                                                    float _2162 = (_2160 || _2153) ? 0.0f : _2159;
                                                    precise float _2163 = _2158 * _2151;
                                                    precise float _2167 = _2158 * _2155;
                                                    precise float _2171 = (-0.0f) - _468;
                                                    precise float _2172 = _2171 * _2162;
                                                    precise float _2177 = (-0.0f) - _457;
                                                    precise float _2179 = (-0.0f) - _473;
                                                    float _2181 = clamp(mad((_2160 || (_2155 == 0.0f)) ? 0.0f : _2167, _2179, mad(_2177, (_2160 || (_2151 == 0.0f)) ? 0.0f : _2163, ((_2171 == 0.0f) || (_2162 == 0.0f)) ? 0.0f : _2172)), 0.0f, 1.0f);
                                                    uint _2182 = asuint(_2181);
                                                    float _2183 = asfloat(_2137);
                                                    bool _2184 = _2181 > _2183;
                                                    _3467 = _2184 ? _2011 : _2134;
                                                    _3468 = _2184 ? _2074 : _2135;
                                                    _3469 = _2184 ? _1947 : _2136;
                                                    _3470 = asuint((((_2182 | _2137) & 2147483647u) == 0u) ? asfloat(_2182 & _2137) : max(_2181, _2183));
                                                }
                                                else
                                                {
                                                    _3467 = _2134;
                                                    _3468 = _2135;
                                                    _3469 = _2136;
                                                    _3470 = _2137;
                                                }
                                                _1938 = _3467;
                                                _1940 = _3468;
                                                _1942 = _3469;
                                                _1944 = _3470;
                                            }
                                            uint _1936 = (_2138 + 1u) + 1u;
                                            uint _1934 = _1933 + 1u;
                                            if ((_1936 == 8u) || (_1934 >= 4096u))
                                            {
                                                break;
                                            }
                                            else
                                            {
                                                _1933 = _1934;
                                                _1935 = _1936;
                                                _1937 = _1938;
                                                _1939 = _1940;
                                                _1941 = _1942;
                                                _1943 = _1944;
                                                continue;
                                            }
                                        }
                                        if (4294967295u != _1942)
                                        {
                                            uint slot_T5_120 = table_lists.Load<uint>(((_78 + 288u) >> 5u) << 2u);
                                            uint view_T5_120 = min(slot_T5_120, 999999u);
                                            heap_RWBuffer_float4(view_T5_120)[min((((_1938 + (((_1896 * uint(float(_1811))) * _1896) * _1906)) + (_1906 * _1940)) + ((_1906 * _1942) * _1896)), 134217727u)] = 8.9683101716788292539118693330555e-44f.xxxx;
                                        }
                                    }
                                    precise float _2247 = _1795 + _558;
                                    uint _2248 = asuint(_2247);
                                    uint _3334;
                                    uint _3343;
                                    uint _3352;
                                    uint _3361;
                                    uint _3370;
                                    uint _3379;
                                    uint _3388;
                                    uint _3397;
                                    uint _3406;
                                    uint _3415;
                                    uint _3424;
                                    uint _3433;
                                    uint _3442;
                                    uint _3451;
                                    uint _3460;
                                    bool _3600;
                                    if ((32.0f > _198) ? (!(asfloat(heap_ByteAddressBuffer(view_T5_1c0).Load<uint>((min((base_T5_1c0 + 160u), 2147483584u) >> 2u) * 4 + 0)) >= _2247)) : true)
                                    {
                                        _3334 = _199;
                                        _3343 = _1362;
                                        _3352 = _1363;
                                        _3361 = _1364;
                                        _3370 = _1365;
                                        _3379 = _1366;
                                        _3388 = _1367;
                                        _3397 = _1368;
                                        _3406 = _1369;
                                        _3415 = _1370;
                                        _3424 = _2248;
                                        _3433 = _1561;
                                        _3442 = _1733;
                                        _3451 = _1734;
                                        _3460 = _1373;
                                        _3600 = _3598;
                                    }
                                    else
                                    {
                                        uint _2269 = 1200u + shift_T4_380;
                                        uint _2277 = 1204u + shift_T4_380;
                                        uint _2285 = 1208u + shift_T4_380;
                                        uint _2293 = 1212u + shift_T4_380;
                                        float _2300 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2293));
                                        uint _2301 = 1292u + shift_T4_380;
                                        uint _2310 = asuint(mad(_2300, _1796, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2269))));
                                        uint _2314 = asuint(mad(_2300, _1797, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2277))));
                                        uint _2317;
                                        uint _2319;
                                        _2317 = 0u;
                                        _2319 = asuint(mad(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2301)), _1798, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2285))));
                                        bool _3331;
                                        bool _3599;
                                        uint _2315 = 0u;
                                        uint _2321 = _2314;
                                        uint _2323 = _2310;
                                        float _2325;
                                        float _2328;
                                        float _2331;
                                        uint _2336;
                                        bool _2339;
                                        for (;;)
                                        {
                                            _2325 = asfloat(_2323);
                                            bool _2327 = abs(_2325) > 1.0f;
                                            _2328 = asfloat(_2321);
                                            bool _2330 = abs(_2328) > 1.0f;
                                            _2331 = asfloat(_2319);
                                            bool _2333 = abs(_2331) > 1.0f;
                                            _2336 = (_2327 || (_2330 || _2333)) ? 4294967295u : 0u;
                                            _2339 = _2327 ? false : (_2330 ? false : (!_2333));
                                            uint _2367;
                                            if (_2339)
                                            {
                                                _2367 = 0u;
                                            }
                                            else
                                            {
                                                uint _2355 = 1836u + shift_T4_380;
                                                _2367 = ((asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2355))) + 4294967295u) > _2317) ? 4294967295u : 0u;
                                            }
                                            if (4294967295u == _2367)
                                            {
                                                uint _2318 = _2317 + 1u;
                                                uint _2729 = _2318 << 4u;
                                                uint _2730 = _2729 + 1200u;
                                                uint _2731 = _2729 + 1292u;
                                                uint _2747 = _2730 + shift_T4_380;
                                                uint _2755 = _2730 + 4u;
                                                uint _2756 = _2755 + shift_T4_380;
                                                uint _2764 = _2730 + 8u;
                                                uint _2765 = _2764 + shift_T4_380;
                                                uint _2773 = _2730 + 12u;
                                                uint _2774 = _2773 + shift_T4_380;
                                                float _2781 = asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2774 < shift_T4_380) ? _2773 : _2774), 2147483584u) >> 2u) * 4 + 0));
                                                uint _2782 = _2731 + shift_T4_380;
                                                uint _2316 = _2315 + 1u;
                                                if (_2316 < 4096u)
                                                {
                                                    _2315 = _2316;
                                                    _2317 = _2318;
                                                    _2319 = asuint(mad(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2782 < shift_T4_380) ? _2731 : _2782), 2147483584u) >> 2u) * 4 + 0)), _1798, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2765 < shift_T4_380) ? _2764 : _2765), 2147483584u) >> 2u) * 4 + 0))));
                                                    _2321 = asuint(mad(_2781, _1797, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2756 < shift_T4_380) ? _2755 : _2756), 2147483584u) >> 2u) * 4 + 0))));
                                                    _2323 = asuint(mad(_2781, _1796, asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>((min(((_2747 < shift_T4_380) ? _2730 : _2747), 2147483584u) >> 2u) * 4 + 0))));
                                                    continue;
                                                }
                                                else
                                                {
                                                    _3599 = true;
                                                    _3331 = false;
                                                    break;
                                                }
                                            }
                                            else
                                            {
                                                _3599 = false;
                                                _3331 = true;
                                                break;
                                            }
                                        }
                                        uint _3333;
                                        uint _3342;
                                        uint _3351;
                                        uint _3360;
                                        uint _3369;
                                        uint _3378;
                                        uint _3387;
                                        uint _3396;
                                        uint _3405;
                                        uint _3414;
                                        uint _3423;
                                        uint _3432;
                                        uint _3441;
                                        uint _3450;
                                        uint _3459;
                                        if (_3331)
                                        {
                                            uint _3332;
                                            uint _3341;
                                            uint _3350;
                                            uint _3359;
                                            uint _3368;
                                            uint _3377;
                                            uint _3386;
                                            uint _3395;
                                            uint _3404;
                                            uint _3413;
                                            uint _3422;
                                            uint _3431;
                                            uint _3440;
                                            uint _3449;
                                            uint _3458;
                                            if (4294967295u == _2336)
                                            {
                                                _3332 = _2319;
                                                _3341 = _1362;
                                                _3350 = _1363;
                                                _3359 = _1364;
                                                _3368 = _1365;
                                                _3377 = _1366;
                                                _3386 = _1367;
                                                _3395 = _1368;
                                                _3404 = _1369;
                                                _3413 = _1370;
                                                _3422 = _2248;
                                                _3431 = _1561;
                                                _3440 = _1733;
                                                _3449 = _1734;
                                                _3458 = _1373;
                                            }
                                            else
                                            {
                                                uint _2385 = 1032u + shift_T4_380;
                                                uint _2393 = asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2385)));
                                                uint _2394 = 1036u + shift_T4_380;
                                                uint _2403 = asuint(asfloat(heap_ByteAddressBuffer(view_T4_380).Load<uint>(_2394)));
                                                float2 _2430 = asfloat(uint2(_583, heap_ByteAddressBuffer(view_T5_1c0).Load<uint>(((min((base_T5_1c0 + 112u), 2147483584u) >> 2u) + 1u) * 4 + 0)));
                                                float _2431 = _2430.y;
                                                float _2432 = mad(_2331, 0.5f, 0.5f);
                                                float _2433 = mad(_2328, 0.5f, 0.5f);
                                                uint _2434 = uint(float(_2317));
                                                float _2435 = float(_2403);
                                                float _2436 = float(_2393);
                                                precise float _2438 = _2435 * _2432;
                                                float _2442 = ((_2435 == 0.0f) || (_2432 == 0.0f)) ? 0.0f : _2438;
                                                precise float _2444 = _2436 * _2433;
                                                bool _2445 = _2436 == 0.0f;
                                                float _2448 = (_2445 || (_2433 == 0.0f)) ? 0.0f : _2444;
                                                float _2449 = mad(_2325, 0.5f, 0.5f);
                                                uint _2450 = uint(int(mad(_2435, _2432, -0.5f)));
                                                uint _2451 = uint(int(mad(_2436, _2433, -0.5f)));
                                                precise float _2453 = _2436 * _2449;
                                                float _2456 = (_2445 || (_2449 == 0.0f)) ? 0.0f : _2453;
                                                uint _2457 = uint(int(mad(_2436, _2449, -0.5f)));
                                                uint _2661;
                                                uint _2458 = 0u;
                                                uint _2460 = 0u;
                                                bool _2463;
                                                uint _2464;
                                                bool _2465;
                                                bool _2466;
                                                bool _2468;
                                                for (;;)
                                                {
                                                    _2463 = _2393 <= _2451;
                                                    _2464 = (_2460 >> 2u) + _2457;
                                                    _2465 = _2403 <= _2450;
                                                    _2466 = _2393 <= _2464;
                                                    _2468 = _2463 || (_2465 || _2466);
                                                    uint slot_T4_ec0 = table_lists.Load<uint>(((_110 + 3776u) >> 5u) << 2u);
                                                    uint view_T4_ec0 = min(slot_T4_ec0, 999999u);
                                                    if (!_2468)
                                                    {
                                                        if (int(4294967295u) < int((_2450 | _2464) | _2451))
                                                        {
                                                            precise float _2473 = 0.5f - _2448;
                                                            precise float _2475 = 0.5f - _2456;
                                                            precise float _2476 = _2473 + float(int(_2451));
                                                            precise float _2478 = _2475 + float(int(_2464));
                                                            precise float _2479 = 0.5f - _2442;
                                                            precise float _2480 = _2476 * _2476;
                                                            bool _2481 = _2476 == 0.0f;
                                                            precise float _2483 = _2479 + float(int(_2450));
                                                            float _2486 = rsqrt(mad(_2483, _2483, mad(_2478, _2478, _2481 ? 0.0f : _2480)));
                                                            precise float _2487 = _2486 * _2476;
                                                            bool _2488 = _2486 == 0.0f;
                                                            float _2490 = (_2488 || _2481) ? 0.0f : _2487;
                                                            precise float _2491 = _2486 * _2478;
                                                            precise float _2495 = (-0.0f) - _468;
                                                            precise float _2496 = _2495 * _2490;
                                                            precise float _2501 = _2486 * _2483;
                                                            precise float _2505 = (-0.0f) - _457;
                                                            precise float _2507 = (-0.0f) - _473;
                                                            if (0.0f < clamp(mad((_2488 || (_2483 == 0.0f)) ? 0.0f : _2501, _2507, mad(_2505, (_2488 || (_2478 == 0.0f)) ? 0.0f : _2491, ((_2495 == 0.0f) || (_2490 == 0.0f)) ? 0.0f : _2496)), 0.0f, 1.0f))
                                                            {
                                                                heap_RWBuffer_float4(view_T4_ec0)[min((((_2450 + (((_2393 * _2434) * _2393) * _2403)) + (_2403 * _2451)) + ((_2403 * _2464) * _2393)), 134217727u)] = _2431.xxxx;
                                                            }
                                                        }
                                                    }
                                                    uint _2530 = 1u + _2450;
                                                    bool _2531 = _2403 <= _2530;
                                                    if (!(_2463 || (_2466 || _2531)))
                                                    {
                                                        if (int(4294967295u) < int((_2530 | _2464) | _2451))
                                                        {
                                                            precise float _2538 = 0.5f - _2448;
                                                            precise float _2540 = 0.5f - _2456;
                                                            precise float _2541 = _2538 + float(int(_2451));
                                                            precise float _2543 = _2540 + float(int(_2464));
                                                            precise float _2544 = 0.5f - _2442;
                                                            precise float _2545 = _2541 * _2541;
                                                            bool _2546 = _2541 == 0.0f;
                                                            precise float _2548 = _2544 + float(int(_2530));
                                                            float _2551 = rsqrt(mad(_2548, _2548, mad(_2543, _2543, _2546 ? 0.0f : _2545)));
                                                            precise float _2552 = _2551 * _2541;
                                                            bool _2553 = _2551 == 0.0f;
                                                            float _2555 = (_2553 || _2546) ? 0.0f : _2552;
                                                            precise float _2556 = _2551 * _2543;
                                                            precise float _2560 = _2551 * _2548;
                                                            precise float _2564 = (-0.0f) - _468;
                                                            precise float _2565 = _2564 * _2555;
                                                            precise float _2570 = (-0.0f) - _457;
                                                            precise float _2572 = (-0.0f) - _473;
                                                            if (0.0f < clamp(mad((_2553 || (_2548 == 0.0f)) ? 0.0f : _2560, _2572, mad(_2570, (_2553 || (_2543 == 0.0f)) ? 0.0f : _2556, ((_2564 == 0.0f) || (_2555 == 0.0f)) ? 0.0f : _2565)), 0.0f, 1.0f))
                                                            {
                                                                heap_RWBuffer_float4(view_T4_ec0)[min((((_2530 + (((_2393 * _2434) * _2393) * _2403)) + (_2403 * _2451)) + ((_2403 * _2464) * _2393)), 134217727u)] = _2431.xxxx;
                                                            }
                                                        }
                                                    }
                                                    uint _2595 = 1u + _2451;
                                                    bool _2597 = _2393 <= _2595;
                                                    if (!(_2465 || (_2466 || _2597)))
                                                    {
                                                        if (int(4294967295u) < int((_2450 | _2464) | _2595))
                                                        {
                                                            precise float _2604 = 0.5f - _2448;
                                                            precise float _2606 = 0.5f - _2456;
                                                            precise float _2607 = _2604 + float(int(_2595));
                                                            precise float _2609 = _2606 + float(int(_2464));
                                                            precise float _2610 = 0.5f - _2442;
                                                            precise float _2611 = _2607 * _2607;
                                                            bool _2612 = _2607 == 0.0f;
                                                            precise float _2614 = _2610 + float(int(_2450));
                                                            float _2617 = rsqrt(mad(_2614, _2614, mad(_2609, _2609, _2612 ? 0.0f : _2611)));
                                                            precise float _2618 = _2617 * _2607;
                                                            bool _2619 = _2617 == 0.0f;
                                                            float _2621 = (_2619 || _2612) ? 0.0f : _2618;
                                                            precise float _2622 = _2617 * _2609;
                                                            precise float _2626 = _2617 * _2614;
                                                            precise float _2630 = (-0.0f) - _468;
                                                            precise float _2631 = _2630 * _2621;
                                                            precise float _2636 = (-0.0f) - _457;
                                                            precise float _2638 = (-0.0f) - _473;
                                                            if (0.0f < clamp(mad((_2619 || (_2614 == 0.0f)) ? 0.0f : _2626, _2638, mad(_2636, (_2619 || (_2609 == 0.0f)) ? 0.0f : _2622, ((_2630 == 0.0f) || (_2621 == 0.0f)) ? 0.0f : _2631)), 0.0f, 1.0f))
                                                            {
                                                                heap_RWBuffer_float4(view_T4_ec0)[min((((_2450 + (((_2393 * _2434) * _2393) * _2403)) + (_2403 * _2595)) + ((_2403 * _2464) * _2393)), 134217727u)] = _2431.xxxx;
                                                            }
                                                        }
                                                    }
                                                    _2661 = (_2460 + 1u) + 1u;
                                                    if (!(_2466 || (_2531 || _2597)))
                                                    {
                                                        if (int(4294967295u) < int((_2530 | _2464) | _2595))
                                                        {
                                                            precise float _2668 = 0.5f - _2448;
                                                            precise float _2670 = 0.5f - _2456;
                                                            precise float _2671 = _2668 + float(int(_2595));
                                                            precise float _2673 = _2670 + float(int(_2464));
                                                            precise float _2674 = 0.5f - _2442;
                                                            precise float _2675 = _2671 * _2671;
                                                            bool _2676 = _2671 == 0.0f;
                                                            precise float _2678 = _2674 + float(int(_2530));
                                                            float _2681 = rsqrt(mad(_2678, _2678, mad(_2673, _2673, _2676 ? 0.0f : _2675)));
                                                            precise float _2682 = _2681 * _2671;
                                                            bool _2683 = _2681 == 0.0f;
                                                            float _2685 = (_2683 || _2676) ? 0.0f : _2682;
                                                            precise float _2686 = _2681 * _2673;
                                                            precise float _2690 = _2681 * _2678;
                                                            precise float _2694 = (-0.0f) - _468;
                                                            precise float _2695 = _2694 * _2685;
                                                            precise float _2700 = (-0.0f) - _457;
                                                            precise float _2702 = (-0.0f) - _473;
                                                            if (0.0f < clamp(mad((_2683 || (_2678 == 0.0f)) ? 0.0f : _2690, _2702, mad(_2700, (_2683 || (_2673 == 0.0f)) ? 0.0f : _2686, ((_2694 == 0.0f) || (_2685 == 0.0f)) ? 0.0f : _2695)), 0.0f, 1.0f))
                                                            {
                                                                heap_RWBuffer_float4(view_T4_ec0)[min((((_2530 + (((_2393 * _2434) * _2393) * _2403)) + (_2403 * _2595)) + ((_2403 * _2464) * _2393)), 134217727u)] = _2431.xxxx;
                                                            }
                                                        }
                                                    }
                                                    uint _2461 = (_2661 + 1u) + 1u;
                                                    uint _2459 = _2458 + 1u;
                                                    if ((_2461 == 8u) || (_2459 >= 4096u))
                                                    {
                                                        break;
                                                    }
                                                    else
                                                    {
                                                        _2458 = _2459;
                                                        _2460 = _2461;
                                                        continue;
                                                    }
                                                }
                                                _3332 = _2450;
                                                _3341 = _1362;
                                                _3350 = _1363;
                                                _3359 = _1364;
                                                _3368 = _1365;
                                                _3377 = _1366;
                                                _3386 = _1367;
                                                _3395 = _1368;
                                                _3404 = _1369;
                                                _3413 = _1370;
                                                _3422 = _2248;
                                                _3431 = _1561;
                                                _3440 = _1733;
                                                _3449 = _1734;
                                                _3458 = _1373;
                                            }
                                            _3333 = _3332;
                                            _3342 = _3341;
                                            _3351 = _3350;
                                            _3360 = _3359;
                                            _3369 = _3368;
                                            _3378 = _3377;
                                            _3387 = _3386;
                                            _3396 = _3395;
                                            _3405 = _3404;
                                            _3414 = _3413;
                                            _3423 = _3422;
                                            _3432 = _3431;
                                            _3441 = _3440;
                                            _3450 = _3449;
                                            _3459 = _3458;
                                        }
                                        else
                                        {
                                            _3333 = _583;
                                            _3342 = _583;
                                            _3351 = _583;
                                            _3360 = _583;
                                            _3369 = _583;
                                            _3378 = _583;
                                            _3387 = _583;
                                            _3396 = _583;
                                            _3405 = _583;
                                            _3414 = _583;
                                            _3423 = _583;
                                            _3432 = _583;
                                            _3441 = _583;
                                            _3450 = _583;
                                            _3459 = _583;
                                        }
                                        _3334 = _3333;
                                        _3343 = _3342;
                                        _3352 = _3351;
                                        _3361 = _3360;
                                        _3370 = _3369;
                                        _3379 = _3378;
                                        _3388 = _3387;
                                        _3397 = _3396;
                                        _3406 = _3405;
                                        _3415 = _3414;
                                        _3424 = _3423;
                                        _3433 = _3432;
                                        _3442 = _3441;
                                        _3451 = _3450;
                                        _3460 = _3459;
                                        _3600 = _3599;
                                    }
                                    _3335 = _3334;
                                    _3344 = _3343;
                                    _3353 = _3352;
                                    _3362 = _3361;
                                    _3371 = _3370;
                                    _3380 = _3379;
                                    _3389 = _3388;
                                    _3398 = _3397;
                                    _3407 = _3406;
                                    _3416 = _3415;
                                    _3425 = _3424;
                                    _3434 = _3433;
                                    _3443 = _3442;
                                    _3452 = _3451;
                                    _3461 = _3460;
                                    _3601 = _3600;
                                }
                                else
                                {
                                    _3335 = _583;
                                    _3344 = _583;
                                    _3353 = _583;
                                    _3362 = _583;
                                    _3371 = _583;
                                    _3380 = _583;
                                    _3389 = _583;
                                    _3398 = _583;
                                    _3407 = _583;
                                    _3416 = _583;
                                    _3425 = _583;
                                    _3434 = _583;
                                    _3443 = _583;
                                    _3452 = _583;
                                    _3461 = _583;
                                    _3601 = _3598;
                                }
                                _3336 = _3335;
                                _3345 = _3344;
                                _3354 = _3353;
                                _3363 = _3362;
                                _3372 = _3371;
                                _3381 = _3380;
                                _3390 = _3389;
                                _3399 = _3398;
                                _3408 = _3407;
                                _3417 = _3416;
                                _3426 = _3425;
                                _3435 = _3434;
                                _3444 = _3443;
                                _3453 = _3452;
                                _3462 = _3461;
                                _3602 = _3601;
                            }
                            else
                            {
                                _3336 = _199;
                                _3345 = _1362;
                                _3354 = _1363;
                                _3363 = _1364;
                                _3372 = _1365;
                                _3381 = _1366;
                                _3390 = _1367;
                                _3399 = _1368;
                                _3408 = _1369;
                                _3417 = _1370;
                                _3426 = _1371;
                                _3435 = _1561;
                                _3444 = _1733;
                                _3453 = _1734;
                                _3462 = 0u;
                                _3602 = _3597;
                            }
                            _3337 = _3336;
                            _3346 = _3345;
                            _3355 = _3354;
                            _3364 = _3363;
                            _3373 = _3372;
                            _3382 = _3381;
                            _3391 = _3390;
                            _3400 = _3399;
                            _3409 = _3408;
                            _3418 = _3417;
                            _3427 = _3426;
                            _3436 = _3435;
                            _3445 = _3444;
                            _3454 = _3453;
                            _3463 = _3462;
                            _3603 = _3602;
                        }
                        else
                        {
                            _3337 = _583;
                            _3346 = _583;
                            _3355 = _583;
                            _3364 = _583;
                            _3373 = _583;
                            _3382 = _583;
                            _3391 = _583;
                            _3400 = _583;
                            _3409 = _583;
                            _3418 = _583;
                            _3427 = _583;
                            _3436 = _583;
                            _3445 = _583;
                            _3454 = _583;
                            _3463 = _583;
                            _3603 = _3597;
                        }
                        _3338 = _3337;
                        _3347 = _3346;
                        _3356 = _3355;
                        _3365 = _3364;
                        _3374 = _3373;
                        _3383 = _3382;
                        _3392 = _3391;
                        _3401 = _3400;
                        _3410 = _3409;
                        _3419 = _3418;
                        _3428 = _3427;
                        _3437 = _3436;
                        _3446 = _3445;
                        _3455 = _3454;
                        _3464 = _3463;
                        _3604 = _3603;
                    }
                    else
                    {
                        _3338 = _583;
                        _3347 = _583;
                        _3356 = _583;
                        _3365 = _583;
                        _3374 = _583;
                        _3383 = _583;
                        _3392 = _583;
                        _3401 = _583;
                        _3410 = _583;
                        _3419 = _583;
                        _3428 = _583;
                        _3437 = _583;
                        _3446 = _583;
                        _3455 = _583;
                        _3464 = _583;
                        _3604 = _3594;
                    }
                    _3339 = _3338;
                    _3348 = _3347;
                    _3357 = _3356;
                    _3366 = _3365;
                    _3375 = _3374;
                    _3384 = _3383;
                    _3393 = _3392;
                    _3402 = _3401;
                    _3411 = _3410;
                    _3420 = _3419;
                    _3429 = _3428;
                    _3438 = _3437;
                    _3447 = _3446;
                    _3456 = _3455;
                    _3465 = _3464;
                    _3605 = _3604;
                }
                else
                {
                    _3339 = _583;
                    _3348 = _583;
                    _3357 = _583;
                    _3366 = _583;
                    _3375 = _583;
                    _3384 = _583;
                    _3393 = _583;
                    _3402 = _583;
                    _3411 = _583;
                    _3420 = _583;
                    _3429 = _583;
                    _3438 = _583;
                    _3447 = _583;
                    _3456 = _583;
                    _3465 = _583;
                    _3605 = _3591;
                }
                _3340 = _3339;
                _3349 = _3348;
                _3358 = _3357;
                _3367 = _3366;
                _3376 = _3375;
                _3385 = _3384;
                _3394 = _3393;
                _3403 = _3402;
                _3412 = _3411;
                _3421 = _3420;
                _3430 = _3429;
                _3439 = _3438;
                _3448 = _3447;
                _3457 = _3456;
                _3466 = _3465;
                _3313 = _3605;
            }
            else
            {
                _3340 = _583;
                _3349 = _583;
                _3358 = _583;
                _3367 = _583;
                _3376 = _583;
                _3385 = _583;
                _3394 = _583;
                _3403 = _583;
                _3412 = _583;
                _3421 = _583;
                _3430 = _583;
                _3439 = _583;
                _3448 = _583;
                _3457 = _583;
                _3466 = _583;
                _3313 = _3586;
            }
            if (_3313)
            {
                return;
            }
            _2925 = _3340;
            _2926 = _3349;
            _2927 = _3358;
            _2928 = _3367;
            _2929 = _3376;
            _2930 = _3385;
            _2931 = _3394;
            _2932 = _3403;
            _2933 = _3412;
            _2934 = _3421;
            _2935 = _3430;
            _2936 = _3439;
            _2937 = _3448;
            _2938 = _3457;
            _2939 = _3466;
        }
        uint _2949 = _2935 & 2147483647u;
        uint _2950 = _2949 - 939524096u;
        uint _2957 = ((_2950 + 4095u) + ((_2950 >> 13u) & 1u)) >> 13u;
        uint _2964 = _2949 >> 23u;
        uint _2965 = 126u - _2964;
        uint _2968 = (_2965 > 31u) ? 31u : _2965;
        uint _2973 = (_2964 == 0u) ? 0u : ((_2949 & 8388607u) | 8388608u);
        uint _2974 = _2973 >> _2968;
        uint _2975 = _2968 - 1u;
        float _3001 = asfloat(_2931);
        precise float _3002 = 2047.0f * _3001;
        float _3006 = asfloat(_2934);
        precise float _3007 = 2047.0f * _3006;
        uint _3062 = (_173 << 1u) + _173;
        uint slot_T5_160 = table_lists.Load<uint>(((_78 + 352u) >> 5u) << 2u);
        uint view_T5_160 = min(slot_T5_160, 999999u);
        heap_RWBuffer_float4(view_T5_160)[_3062] = asfloat((((_2927 << 27u) | ((0u != _2936) ? 32768u : 0u)) | (uint((_3001 == 0.0f) ? 0.0f : _3002) << 16u)) | (32767u & ((_2925 & 4294901760u) | ((((_2949 > 2139095040u) ? (((_2949 >> 13u) & 1023u) | 32256u) : ((_2949 < 947912704u) ? (_2974 + (((_2973 >> _2975) & 1u) & (uint((_2973 & ((1u << _2975) - 1u)) != 0u) | (_2974 & 1u)))) : ((_2949 == 2139095040u) ? 31744u : ((_2957 >= 31744u) ? 31744u : _2957)))) | ((_2935 >> 16u) & 32768u)) & 65535u)))).xxxx;
        heap_RWBuffer_float4(view_T5_160)[1u + _3062] = asfloat(((130048u & (_2929 << 10u)) | (_2930 << 17u)) | (1023u & _2928)).xxxx;
        heap_RWBuffer_float4(view_T5_160)[2u + _3062] = asfloat((((((0u != _2938) ? 268435456u : 0u) | ((0u != _2933) ? 1073741824u : 0u)) | ((0u != _2939) ? 2147483648u : 0u)) | uint((_3006 == 0.0f) ? 0.0f : _3007)) | (268433408u & (_2932 << 11u))).xxxx;
        uint slot_T5_180 = table_lists.Load<uint>(((_78 + 384u) >> 5u) << 2u);
        uint view_T5_180 = min(slot_T5_180, 999999u);
        heap_RWBuffer_float4(view_T5_180)[_173] = asfloat(_2926).xxxx;
        _3080 = _2937;
    }
    else
    {
        _3080 = 65535u;
    }
    bool _3081 = 65535u != _3080;
    if (_3081)
    {
        uint slot_T5_140 = table_lists.Load<uint>(((_78 + 320u) >> 5u) << 2u);
        uint view_T5_140 = min(slot_T5_140, 999999u);
        heap_RWBuffer_float4(view_T5_140)[(_135 << 7u) + _134] = asfloat(_3080).xxxx;
    }
    uint slot_T5_100 = table_lists.Load<uint>(((_78 + 256u) >> 5u) << 2u);
    uint view_T5_100 = min(slot_T5_100, 999999u);
    uint shift_T5_100 = view_shifts.Load<uint>((min((min(slot_T5_100, 2097151u) << 2u), 2147483584u) >> 2u) * 4 + 0);
    uint _3108;
    uint _3105 = 0u;
    uint _3107 = 1u;
    bool _3109;
    for (;;)
    {
        _3109 = 0u != _3107;
        if (_3109)
        {
            uint _3110 = WaveReadLaneFirst(_3080);
            bool _3111 = _3110 == _3080;
            if (!(_3081 ? (!_3111) : true))
            {
                bool _3114 = _3081 && _3111;
                uint _3116 = WaveActiveSum(uint(_3114));
                if (firstbitlow(WaveActiveBallot(_3114).x) == countbits((WaveGetLaneIndex() >= 32u) ? 4294967295u : ((1u << (WaveGetLaneIndex() & 31u)) - 1u)))
                {
                    uint _3128 = _3110 * 4u;
                    uint _3142 = _3128 + shift_T5_100;
                    uint _3151;
                    heap_RWByteAddressBuffer(view_T5_100).InterlockedAdd((min(((_3142 < shift_T5_100) ? _3128 : _3142), 2147483584u) >> 2u) * 4 + 0, _3116, _3151);
                }
            }
            _3108 = 1u ^ uint(_3111);
        }
        else
        {
            _3108 = 0u;
        }
        uint _3106 = _3105 + 1u;
        if ((countbits(WaveActiveBallot(0u != _3108).x) != 0u) && (_3106 < 4096u))
        {
            _3105 = _3106;
            _3107 = _3108;
            continue;
        }
        else
        {
            break;
        }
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
