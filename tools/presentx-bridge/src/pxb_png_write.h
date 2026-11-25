/*
 * pxb_png_write.h - minimal self-contained PNG writer for bridge receipts.
 *
 * RGBA8, stored (uncompressed) deflate, one IDAT.  No zlib dependency, no
 * external code.  The CRC table is built per call on the stack so the writer
 * is safe to call from several bridge instances concurrently.
 */
#ifndef PXB_PNG_WRITE_H
#define PXB_PNG_WRITE_H

#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static void pxbpngw_be32(uint8_t* p, uint32_t v)
{
    p[0] = (uint8_t)(v >> 24); p[1] = (uint8_t)(v >> 16);
    p[2] = (uint8_t)(v >> 8);  p[3] = (uint8_t)v;
}

static uint32_t pxbpngw_crc_update(const uint32_t* table, uint32_t c, const uint8_t* p, size_t n)
{
    size_t i;
    for (i = 0; i < n; ++i) c = table[(c ^ p[i]) & 0xFFu] ^ (c >> 8);
    return c;
}

static int pxbpngw_chunk(FILE* f, const uint32_t* table, const char* type,
                         const uint8_t* data, uint32_t len)
{
    uint8_t hdr[8], crcb[4];
    uint32_t c;
    pxbpngw_be32(hdr, len);
    memcpy(hdr + 4, type, 4);
    if (fwrite(hdr, 1, 8, f) != 8) return -1;
    if (len && fwrite(data, 1, len, f) != len) return -1;
    c = pxbpngw_crc_update(table, 0xFFFFFFFFu, (const uint8_t*)type, 4);
    if (len) c = pxbpngw_crc_update(table, c, data, len);
    pxbpngw_be32(crcb, c ^ 0xFFFFFFFFu);
    return fwrite(crcb, 1, 4, f) == 4 ? 0 : -1;
}

/* rgba: width*height*4 bytes, top-down, tight rows.  Returns 0 on success. */
static int pxbpng_write_rgba(const wchar_t* path, const uint8_t* rgba, uint32_t width, uint32_t height)
{
    uint32_t table[256];
    uint32_t k, v, a = 1, bsum = 0, y;
    uint8_t* raw;
    uint8_t* z;
    size_t raw_row, raw_len, zcap, pos = 0, off;
    FILE* f;
    uint8_t ihdr[13];
    static const uint8_t sig[8] = { 137, 80, 78, 71, 13, 10, 26, 10 };
    int rc = -1;

    if (!path || !rgba || !width || !height) return -1;
    for (k = 0; k < 256; ++k) {
        v = k;
        for (y = 0; y < 8; ++y) v = (v & 1u) ? 0xEDB88320u ^ (v >> 1) : v >> 1;
        table[k] = v;
    }

    raw_row = (size_t)width * 4u + 1u;
    raw_len = raw_row * height;
    raw = (uint8_t*)malloc(raw_len);
    if (!raw) return -1;
    for (y = 0; y < height; ++y) {
        raw[y * raw_row] = 0; /* filter: none */
        memcpy(raw + y * raw_row + 1, rgba + (size_t)y * width * 4u, (size_t)width * 4u);
    }

    zcap = 2 + raw_len + 5 * ((raw_len + 65534u) / 65535u + 1u) + 4;
    z = (uint8_t*)malloc(zcap);
    if (!z) { free(raw); return -1; }
    z[pos++] = 0x78; z[pos++] = 0x01; /* zlib header, 32K window, no dict */
    off = 0;
    do {
        size_t n = raw_len - off;
        if (n > 65535u) n = 65535u;
        z[pos++] = (off + n == raw_len) ? 1u : 0u;
        z[pos++] = (uint8_t)(n & 0xFFu); z[pos++] = (uint8_t)(n >> 8);
        z[pos++] = (uint8_t)(~n & 0xFFu); z[pos++] = (uint8_t)((~n >> 8) & 0xFFu);
        memcpy(z + pos, raw + off, n);
        pos += n; off += n;
    } while (off < raw_len);
    for (off = 0; off < raw_len; ++off) {
        a = (a + raw[off]) % 65521u;
        bsum = (bsum + a) % 65521u;
    }
    pxbpngw_be32(z + pos, (bsum << 16) | a);
    pos += 4;

    f = _wfopen(path, L"wb");
    if (!f) { free(raw); free(z); return -1; }
    if (fwrite(sig, 1, 8, f) == 8) {
        pxbpngw_be32(ihdr, width);
        pxbpngw_be32(ihdr + 4, height);
        ihdr[8] = 8; ihdr[9] = 6; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0;
        if (pxbpngw_chunk(f, table, "IHDR", ihdr, 13) == 0 &&
            pxbpngw_chunk(f, table, "IDAT", z, (uint32_t)pos) == 0 &&
            pxbpngw_chunk(f, table, "IEND", NULL, 0) == 0)
            rc = 0;
    }
    fclose(f);
    free(raw);
    free(z);
    return rc;
}

#endif /* PXB_PNG_WRITE_H */
