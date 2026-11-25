/* sha256.c -- compact FIPS 180-4 SHA-256, used for the target identity. */
#include "gl.h"

typedef struct {
    uint32_t state[8];
    uint64_t bits;
    uint8_t  block[64];
    size_t   used;
} sha256_ctx;

static const uint32_t K[64] = {
    0x428A2F98u, 0x71374491u, 0xB5C0FBCFu, 0xE9B5DBA5u,
    0x3956C25Bu, 0x59F111F1u, 0x923F82A4u, 0xAB1C5ED5u,
    0xD807AA98u, 0x12835B01u, 0x243185BEu, 0x550C7DC3u,
    0x72BE5D74u, 0x80DEB1FEu, 0x9BDC06A7u, 0xC19BF174u,
    0xE49B69C1u, 0xEFBE4786u, 0x0FC19DC6u, 0x240CA1CCu,
    0x2DE92C6Fu, 0x4A7484AAu, 0x5CB0A9DCu, 0x76F988DAu,
    0x983E5152u, 0xA831C66Du, 0xB00327C8u, 0xBF597FC7u,
    0xC6E00BF3u, 0xD5A79147u, 0x06CA6351u, 0x14292967u,
    0x27B70A85u, 0x2E1B2138u, 0x4D2C6DFCu, 0x53380D13u,
    0x650A7354u, 0x766A0ABBu, 0x81C2C92Eu, 0x92722C85u,
    0xA2BFE8A1u, 0xA81A664Bu, 0xC24B8B70u, 0xC76C51A3u,
    0xD192E819u, 0xD6990624u, 0xF40E3585u, 0x106AA070u,
    0x19A4C116u, 0x1E376C08u, 0x2748774Cu, 0x34B0BCB5u,
    0x391C0CB3u, 0x4ED8AA4Au, 0x5B9CCA4Fu, 0x682E6FF3u,
    0x748F82EEu, 0x78A5636Fu, 0x84C87814u, 0x8CC70208u,
    0x90BEFFFAu, 0xA4506CEBu, 0xBEF9A3F7u, 0xC67178F2u
};

static uint32_t ror(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }

static void compress(sha256_ctx* c, const uint8_t* p)
{
    uint32_t w[64];
    uint32_t a, b, d, e, f, g, h, cc, t1, t2;
    int i;

    for (i = 0; i < 16; i++) {
        w[i] = ((uint32_t)p[i * 4] << 24) | ((uint32_t)p[i * 4 + 1] << 16) |
               ((uint32_t)p[i * 4 + 2] << 8) | (uint32_t)p[i * 4 + 3];
    }
    for (i = 16; i < 64; i++) {
        uint32_t s0 = ror(w[i - 15], 7) ^ ror(w[i - 15], 18) ^ (w[i - 15] >> 3);
        uint32_t s1 = ror(w[i - 2], 17) ^ ror(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16] + s0 + w[i - 7] + s1;
    }
    a = c->state[0]; b = c->state[1]; cc = c->state[2]; d = c->state[3];
    e = c->state[4]; f = c->state[5]; g = c->state[6]; h = c->state[7];
    for (i = 0; i < 64; i++) {
        uint32_t S1 = ror(e, 6) ^ ror(e, 11) ^ ror(e, 25);
        uint32_t ch = (e & f) ^ ((~e) & g);
        uint32_t S0 = ror(a, 2) ^ ror(a, 13) ^ ror(a, 22);
        uint32_t maj = (a & b) ^ (a & cc) ^ (b & cc);
        t1 = h + S1 + ch + K[i] + w[i];
        t2 = S0 + maj;
        h = g; g = f; f = e; e = d + t1;
        d = cc; cc = b; b = a; a = t1 + t2;
    }
    c->state[0] += a; c->state[1] += b; c->state[2] += cc; c->state[3] += d;
    c->state[4] += e; c->state[5] += f; c->state[6] += g; c->state[7] += h;
}

static void update(sha256_ctx* c, const uint8_t* data, size_t len)
{
    c->bits += (uint64_t)len * 8u;
    while (len) {
        size_t take = 64 - c->used;
        if (take > len) take = len;
        memcpy(c->block + c->used, data, take);
        c->used += take; data += take; len -= take;
        if (c->used == 64) { compress(c, c->block); c->used = 0; }
    }
}

void gl_sha256(const void* data, size_t len, uint8_t out[32])
{
    sha256_ctx c;
    uint8_t tail[128];
    size_t tail_len;
    int i;

    c.state[0] = 0x6A09E667u; c.state[1] = 0xBB67AE85u;
    c.state[2] = 0x3C6EF372u; c.state[3] = 0xA54FF53Au;
    c.state[4] = 0x510E527Fu; c.state[5] = 0x9B05688Cu;
    c.state[6] = 0x1F83D9ABu; c.state[7] = 0x5BE0CD19u;
    c.bits = 0; c.used = 0;
    update(&c, (const uint8_t*)data, len);

    tail_len = c.used;
    memcpy(tail, c.block, tail_len);
    tail[tail_len++] = 0x80;
    if (tail_len > 56) {
        memset(tail + tail_len, 0, 64 - tail_len);
        compress(&c, tail);
        tail_len = 0;
    }
    memset(tail + tail_len, 0, 56 - tail_len);
    for (i = 0; i < 8; i++) tail[56 + i] = (uint8_t)(c.bits >> (56 - i * 8));
    compress(&c, tail);

    for (i = 0; i < 8; i++) {
        out[i * 4]     = (uint8_t)(c.state[i] >> 24);
        out[i * 4 + 1] = (uint8_t)(c.state[i] >> 16);
        out[i * 4 + 2] = (uint8_t)(c.state[i] >> 8);
        out[i * 4 + 3] = (uint8_t)c.state[i];
    }
}
