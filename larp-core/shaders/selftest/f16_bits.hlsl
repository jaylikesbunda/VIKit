// The host's self-test of its conversions from f32 to f16 (larp-gpu `f16test`): for every f32 but a NaN, the bits of
// `fptrunc` to a native half and of `f32tof16` against the console's conversions as the translation builds them
// (larp-shader `lower.rs`, `f16_bits_built`), to nearest even and toward zero. The differences are counted into u0:
// dword 0 to nearest even, dword 1 toward zero. One dispatch of 1024 x 64 groups covers 2^28 inputs from `first` on,
// 16 for each thread.

cbuffer Range : register(b0) { uint first; uint3 unused; };
RWByteAddressBuffer Differences : register(u0);

uint console_bits(uint x, bool rtz) {
    uint sign = (x >> 16) & 0x8000;
    uint a = x & 0x7FFFFFFF;
    // Normal halves: the exponent rebased, the mantissa rounded.
    uint rebased = a - 0x38000000;
    uint normal;
    if (rtz) {
        normal = rebased >> 13;
    } else {
        uint lsb = (rebased >> 13) & 1;
        normal = (rebased + 0xFFF + lsb) >> 13;
    }
    uint big = rtz ? 0x7BFF : 0x7C00;
    normal = normal >= 0x7C00 ? big : normal;
    normal = a == 0x7F800000 ? 0x7C00 : normal;
    // Denormal halves: the mantissa shifted into units of 2^-24.
    uint e = a >> 23;
    uint s = 126 - e;
    s = s > 31 ? 31 : s;
    uint mant = e == 0 ? 0 : ((a & 0x7FFFFF) | 0x800000);
    uint q = mant >> s;
    uint den = q;
    if (!rtz) {
        uint s1 = s - 1;
        uint half_bit = (mant >> s1) & 1;
        uint rest = (mant & ((1u << s1) - 1)) != 0 ? 1 : 0;
        den = q + (half_bit & (rest | (q & 1)));
    }
    uint r = a < 0x38800000 ? den : normal;
    return r | sign;
}

[numthreads(256, 1, 1)]
void main(uint3 group : SV_GroupID, uint index : SV_GroupIndex) {
    uint thread = (group.y * 1024 + group.x) * 256 + index;
    uint nearest = 0;
    uint toward_zero = 0;
    [loop]
    for (uint k = 0; k < 16; k++) {
        uint x = first + ((thread << 4) | k);
        if ((x & 0x7FFFFFFF) > 0x7F800000) {
            continue;
        }
        float f = asfloat(x);
        nearest += (uint)asuint16((float16_t)f) != console_bits(x, false) ? 1 : 0;
        toward_zero += f32tof16(f) != console_bits(x, true) ? 1 : 0;
    }
    uint before;
    if (nearest != 0) {
        Differences.InterlockedAdd(0, nearest, before);
    }
    if (toward_zero != 0) {
        Differences.InterlockedAdd(4, toward_zero, before);
    }
}
