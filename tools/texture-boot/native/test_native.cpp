/* test_native.cpp -- self-test for the tools/texture-boot native GFX10 model.
 *
 * Build and run (from tools/texture-boot/native):
 *   g++ -std=c++17 -O2 -o test_native.exe test_native.cpp texboot_native.cpp
 *   ./test_native.exe <out-dir>
 *
 * The executable writes <case>.linear.bin (tight rows) and <case>.tiled.bin for
 * every case, then checks the round trip (tile -> detile == linear) and the
 * named refusals.  tests/test_native.py compares the .tiled.bin bytes with
 * tools/detile/gfx10.py, which is the addressing oracle.
 */
#include "texboot_native.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct test_case {
    const char* name;
    uint32_t width;
    uint32_t height;
    uint32_t mips;
    uint32_t slices;
    uint32_t layout;
    uint32_t format;
} test_case;

static const test_case k_cases[] = {
    {"rgba8_64x64_256b_s",  64,  64, 1, 1, 0x101, 28},
    {"rgba8_64x64_4kb_s",   64,  64, 1, 1, 0x105, 28},
    {"rgba8_100x60_mips",  100,  60, 4, 1, 0x105, 28},
    {"bc1_128x128_4kb_s",  128, 128, 1, 1, 0x105, 71},
    {"bc7_96x64_64kb_d",    96,  64, 3, 1, 0x108, 98},
    {"bc5_normal_256x128_64kb_d_mips", 256, 128, 4, 1, 0x10A, 83},
    {"rgba8_64x64_64kb_s",  64,  64, 1, 2, 0x109, 28},
};

typedef struct test_case3d {
    const char* name;
    uint32_t width;
    uint32_t height;
    uint32_t depth;
    uint32_t mips;
    uint32_t layout;
    uint32_t format;
} test_case3d;

static const test_case3d k_cases3d[] = {
    {"rgba8_64x64x32_3d_64kb_s",     64, 64, 32, 1, 0x109, 28},
    {"rgba8_32x32x16_3d_64kb_d_mips", 32, 32, 16, 2, 0x10A, 28},
    {"rg16_64x32x8_3d_64kb_s",       64, 32,  8, 1, 0x109, 34},
};

static uint8_t pattern_byte(uint64_t i)
{
    return (uint8_t)((i * 131u + (i >> 7) * 17u + 0x5Au) & 0xFFu);
}

static uint32_t ceil_shr(uint32_t value, uint32_t shift)
{
    return (value + (1u << shift) - 1u) >> shift;
}

static int write_file(const char* dir, const char* name, const char* suffix,
                      const void* data, uint64_t size)
{
    char path[1024];
    FILE* f;
    snprintf(path, sizeof(path), "%s/%s.%s", dir, name, suffix);
    f = fopen(path, "wb");
    if (!f) {
        fprintf(stderr, "cannot write %s\n", path);
        return 1;
    }
    if (size && fwrite(data, 1, (size_t)size, f) != (size_t)size) {
        fclose(f);
        fprintf(stderr, "short write %s\n", path);
        return 1;
    }
    fclose(f);
    return 0;
}

int main(int argc, char** argv)
{
    const char* dir = argc > 1 ? argv[1] : ".";
    unsigned failures = 0;
    size_t c;
    for (c = 0; c < sizeof(k_cases) / sizeof(k_cases[0]); c++) {
        const test_case* t = &k_cases[c];
        tb_mode mode;
        tb_format format;
        tb_upload_subresource subs[32];
        uint64_t linear_size = 0;
        uint64_t tiled_size;
        uint8_t* linear;
        uint8_t* tiled;
        uint8_t* roundtrip;
        char why[128];
        uint32_t i, level, slice;

        if (!tb_mode_from_layout(t->layout, &mode) || !mode.supported) {
            fprintf(stderr, "%s: mode 0x%X not supported: %s\n", t->name, t->layout,
                    mode.reason);
            failures++;
            continue;
        }
        if (!tb_format_from_dxgi(t->format, &format)) {
            fprintf(stderr, "%s: format %u unknown\n", t->name, t->format);
            failures++;
            continue;
        }
        /* Tight upload rows, mip-major, slice-major. */
        for (slice = 0; slice < t->slices; slice++) {
            for (level = 0; level < t->mips; level++) {
                uint32_t mw = (t->width + (1u << level) - 1u) >> level;
                uint32_t mh = (t->height + (1u << level) - 1u) >> level;
                uint32_t ew, eh;
                if (format.block_width == 4) {
                    mw = (mw + 3u) >> 2;
                    mh = (mh + 3u) >> 2;
                }
                ew = mw ? mw : 1u;
                eh = mh ? mh : 1u;
                i = level + slice * t->mips;
                subs[i].offset = linear_size;
                subs[i].row_pitch = ew * format.bytes_per_element;
                subs[i].rows = eh;
                subs[i].row_size = ew * format.bytes_per_element;
                linear_size += (uint64_t)subs[i].row_pitch * eh;
            }
        }
        tiled_size = tb_tiled_size(t->width, t->height, t->mips, t->slices, &mode, &format);
        if (!tiled_size) {
            fprintf(stderr, "%s: no tiled size\n", t->name);
            failures++;
            continue;
        }
        linear = (uint8_t*)malloc((size_t)linear_size);
        tiled = (uint8_t*)malloc((size_t)tiled_size);
        roundtrip = (uint8_t*)malloc((size_t)linear_size);
        if (!linear || !tiled || !roundtrip) {
            fprintf(stderr, "%s: out of memory\n", t->name);
            failures++;
            free(linear); free(tiled); free(roundtrip);
            continue;
        }
        for (i = 0; i < linear_size; i++) linear[i] = pattern_byte(i);
        if (tb_tile(t->width, t->height, t->mips, t->slices, &mode, &format, linear,
                    linear_size, subs, t->mips * t->slices, tiled, tiled_size, why,
                    sizeof(why)) != 0) {
            fprintf(stderr, "%s: tile failed: %s\n", t->name, why);
            failures++;
        } else {
            failures += (unsigned)write_file(dir, t->name, "linear.bin", linear, linear_size);
            failures += (unsigned)write_file(dir, t->name, "tiled.bin", tiled, tiled_size);
            if (tb_detile(t->width, t->height, t->mips, t->slices, &mode, &format,
                          tiled, tiled_size, subs, t->mips * t->slices, roundtrip,
                          linear_size, why, sizeof(why)) != 0) {
                fprintf(stderr, "%s: detile failed: %s\n", t->name, why);
                failures++;
            } else if (memcmp(linear, roundtrip, (size_t)linear_size) != 0) {
                fprintf(stderr, "%s: round trip differs\n", t->name);
                failures++;
            } else {
                printf("%s: ok (%llu linear, %llu tiled)\n", t->name,
                       (unsigned long long)linear_size, (unsigned long long)tiled_size);
            }
        }
        free(linear);
        free(tiled);
        free(roundtrip);
    }

    /* 3D thick-tile round trips (additive; the 2D oracle does not model 3D). */
    for (c = 0; c < sizeof(k_cases3d) / sizeof(k_cases3d[0]); c++) {
        const test_case3d* t = &k_cases3d[c];
        tb_mode mode;
        tb_format format;
        tb_upload_subresource subs[32];
        uint64_t linear_size = 0;
        uint64_t tiled_size;
        uint8_t* linear;
        uint8_t* tiled;
        uint8_t* roundtrip;
        char why[128];
        uint32_t i, level;

        if (!tb_mode_from_layout(t->layout, &mode) || !mode.supported) {
            fprintf(stderr, "%s: mode 0x%X not supported: %s\n", t->name, t->layout,
                    mode.reason);
            failures++;
            continue;
        }
        if (!tb_format_from_dxgi(t->format, &format)) {
            fprintf(stderr, "%s: format %u unknown\n", t->name, t->format);
            failures++;
            continue;
        }
        for (level = 0; level < t->mips; level++) {
            uint32_t mw = ceil_shr(t->width, level);
            uint32_t mh = ceil_shr(t->height, level);
            uint32_t md = ceil_shr(t->depth, level);
            uint32_t row;
            if (!mw) mw = 1u;
            if (!mh) mh = 1u;
            if (!md) md = 1u;
            row = mw * format.bytes_per_element;
            subs[level].offset = linear_size;
            subs[level].row_pitch = row;
            subs[level].rows = mh;
            subs[level].row_size = row;
            linear_size += (uint64_t)row * mh * md;
        }
        tiled_size = tb_tiled_size3d(t->width, t->height, t->depth, t->mips,
                                     &mode, &format);
        if (!tiled_size) {
            fprintf(stderr, "%s: no 3D tiled size\n", t->name);
            failures++;
            continue;
        }
        linear = (uint8_t*)malloc((size_t)linear_size);
        tiled = (uint8_t*)malloc((size_t)tiled_size);
        roundtrip = (uint8_t*)malloc((size_t)linear_size);
        if (!linear || !tiled || !roundtrip) {
            fprintf(stderr, "%s: out of memory\n", t->name);
            failures++;
            free(linear); free(tiled); free(roundtrip);
            continue;
        }
        for (i = 0; i < linear_size; i++) linear[i] = pattern_byte(i + 0x1234u);
        if (tb_tile3d(t->width, t->height, t->depth, t->mips, &mode, &format, linear,
                      linear_size, subs, t->mips, tiled, tiled_size, why,
                      sizeof(why)) != 0) {
            fprintf(stderr, "%s: 3D tile failed: %s\n", t->name, why);
            failures++;
        } else {
            failures += (unsigned)write_file(dir, t->name, "linear.bin", linear, linear_size);
            failures += (unsigned)write_file(dir, t->name, "tiled.bin", tiled, tiled_size);
            if (tb_detile3d(t->width, t->height, t->depth, t->mips, &mode, &format,
                            tiled, tiled_size, subs, t->mips, roundtrip, linear_size,
                            why, sizeof(why)) != 0) {
                fprintf(stderr, "%s: 3D detile failed: %s\n", t->name, why);
                failures++;
            } else if (memcmp(linear, roundtrip, (size_t)linear_size) != 0) {
                fprintf(stderr, "%s: 3D round trip differs\n", t->name);
                failures++;
            } else {
                printf("%s: ok (%llu linear, %llu tiled)\n", t->name,
                       (unsigned long long)linear_size, (unsigned long long)tiled_size);
            }
        }
        free(linear);
        free(tiled);
        free(roundtrip);
    }

    /* Named refusals: every mode 0x101..0x10B answers with a name, and the
     * unsupported ones carry a reason. */
    {
        uint32_t layout;
        for (layout = 0x101u; layout <= 0x10Bu; layout++) {
            tb_mode m;
            if (!tb_mode_from_layout(layout, &m)) {
                fprintf(stderr, "0x%X: not a known Xbox layout\n", layout);
                failures++;
                continue;
            }
            if (!m.supported && !m.reason[0]) {
                fprintf(stderr, "0x%X (%s): refused without a reason\n", layout, m.name);
                failures++;
            }
            printf("layout 0x%X -> %s%s%s\n", layout, m.name,
                   m.supported ? " [supported]" : " [refused]",
                   m.supported ? "" : ": ");
            if (!m.supported) printf("    %s\n", m.reason);
        }
        {
            tb_mode m;
            if (!tb_mode_from_layout(0x10Du, &m) || strcmp(m.name, "SW_MISCDEF13") != 0) {
                fprintf(stderr, "0x10D: expected SW_MISCDEF13\n");
                failures++;
            }
            if (!tb_mode_from_layout(0x114u, &m) || m.supported) {
                fprintf(stderr, "0x114: expected a named XOR refusal\n");
                failures++;
            }
        }
    }
    printf(failures ? "FAIL (%u)\n" : "PASS\n", failures);
    return failures ? 1 : 0;
}
