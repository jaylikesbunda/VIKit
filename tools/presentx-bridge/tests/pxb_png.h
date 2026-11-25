/* pxb_png.h - minimal self-contained PNG (RGBA8, stored deflate) writer for receipts. */
#ifndef PXB_PNG_H
#define PXB_PNG_H
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static uint32_t pxbpng_crc_table[256];
static int pxbpng_crc_ready = 0;

static uint32_t pxbpng_crc(uint32_t c, const uint8_t* p, size_t n)
{
    size_t i;
    if (!pxbpng_crc_ready) {
        uint32_t k, v; int j;
        for (k = 0; k < 256; ++k) {
            v = k;
            for (j = 0; j < 8; ++j) v = (v & 1) ? 0xEDB88320u ^ (v >> 1) : v >> 1;
            pxbpng_crc_table[k] = v;
        }
        pxbpng_crc_ready = 1;
    }
    for (i = 0; i < n; ++i) c = pxbpng_crc_table[(c ^ p[i]) & 0xFF] ^ (c >> 8);
    return c;
}

static void pxbpng_be32(uint8_t* p, uint32_t v) { p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16); p[2] = (uint8_t)(v >> 8); p[3] = (uint8_t)v; }

static void pxbpng_chunk(FILE* f, const char* type, const uint8_t* data, uint32_t len)
{
    uint8_t hdr[8], crcb[4];
    uint32_t c;
    pxbpng_be32(hdr, len);
    memcpy(hdr + 4, type, 4);
    fwrite(hdr, 1, 8, f);
    if (len) fwrite(data, 1, len, f);
    c = pxbpng_crc(0xFFFFFFFFu, (const uint8_t*)type, 4);
    if (len) c = pxbpng_crc(c, data, len);
    pxbpng_be32(crcb, c ^ 0xFFFFFFFFu);
    fwrite(crcb, 1, 4, f);
}

/* rgba: width*height*4 bytes, top-down rows, pitch bytes per row. Returns 0 on success. */
static int pxb_write_png(const char* path, const uint8_t* rgba, uint32_t width, uint32_t height, size_t pitch)
{
    FILE* f;
    size_t raw_row = (size_t)width * 4 + 1, raw_len = raw_row * height, zlen, pos = 0, off;
    uint8_t* raw;
    uint8_t* z;
    uint8_t ihdr[13];
    uint32_t a = 1, bsum = 0, y;
    static const uint8_t sig[8] = { 137, 80, 78, 71, 13, 10, 26, 10 };

    raw = (uint8_t*)malloc(raw_len);
    if (!raw) return -1;
    for (y = 0; y < height; ++y) {
        raw[y * raw_row] = 0;
        memcpy(raw + y * raw_row + 1, rgba + (size_t)y * pitch, (size_t)width * 4);
    }
    zlen = 2 + raw_len + 5 * ((raw_len + 65534) / 65535 + 1) + 4;
    z = (uint8_t*)malloc(zlen);
    if (!z) { free(raw); return -1; }
    z[pos++] = 0x78; z[pos++] = 0x01;
    off = 0;
    do {
        size_t n = raw_len - off;
        if (n > 65535) n = 65535;
        z[pos++] = (off + n == raw_len) ? 1 : 0;
        z[pos++] = (uint8_t)(n & 0xFF); z[pos++] = (uint8_t)(n >> 8);
        z[pos++] = (uint8_t)(~n & 0xFF); z[pos++] = (uint8_t)((~n >> 8) & 0xFF);
        memcpy(z + pos, raw + off, n);
        pos += n; off += n;
    } while (off < raw_len);
    for (off = 0; off < raw_len; ++off) { a = (a + raw[off]) % 65521u; bsum = (bsum + a) % 65521u; }
    pxbpng_be32(z + pos, (bsum << 16) | a); pos += 4;

    f = fopen(path, "wb");
    if (!f) { free(raw); free(z); return -1; }
    fwrite(sig, 1, 8, f);
    pxbpng_be32(ihdr, width); pxbpng_be32(ihdr + 4, height);
    ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
    pxbpng_chunk(f, "IHDR", ihdr, 13);
    pxbpng_chunk(f, "IDAT", z, (uint32_t)pos);
    pxbpng_chunk(f, "IEND", NULL, 0);
    fclose(f);
    free(raw); free(z);
    return 0;
}
#endif
