/* ui_coverage.cpp -- coverage probe for the UI/boot texture combinations.
 *
 * devicex_texboot.cpp does not re-derive the swizzle: devicex_texboot_resolve()
 * calls tb_mode_from_layout(), tb_format_from_dxgi() and tb_tiled_size(), and
 * devicex_texboot_detile_default() calls tb_detile().  Exercising those four
 * functions over every UI/boot (mode, DXGI, w, h, mips, slices, stored span)
 * combination is exactly the coverage question for the devicex path.
 *
 * Reads a TSV (mode<TAB>dxgi<TAB>w<TAB>h<TAB>mips<TAB>slices<TAB>span[<TAB>count]).
 * `mode` is the model name; it is mapped to the Xbox Layout code devicex would
 * receive (SW_4K_S -> 0x105, SW_64K_D -> 0x108), the codes devicex_texboot's
 * own tests use.  Prints one line per gap and a SUMMARY; exit status is the
 * number of textures that fell in a gap (0 = full coverage).
 *
 * This is a test fixture (tests/test_ui_boot_coverage.py compiles it against
 * native/texboot_native.cpp); it writes nothing.
 */
#include "texboot_native.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static uint32_t layout_for_model(const char* model)
{
    if (strcmp(model, "SW_4K_S") == 0) return 0x105;
    if (strcmp(model, "SW_64K_D") == 0) return 0x108;
    if (strcmp(model, "SW_64K_S") == 0) return 0x109;
    if (strcmp(model, "SW_4K_D") == 0) return 0x106;
    return 0;
}

static uint8_t pattern_byte(uint64_t i)
{
    return (uint8_t)((i * 131u + (i >> 7) * 17u + 0x5Au) & 0xFFu);
}

int main(int argc, char** argv)
{
    const char* path = argc > 1 ? argv[1] : "ui-combos.tsv";
    FILE* f = fopen(path, "r");
    char line[512];
    unsigned total = 0, size_ok = 0, roundtrip_ok = 0;
    unsigned mode_gap = 0, fmt_gap = 0, size_gap = 0, rt_gap = 0;
    uint64_t covered_textures = 0, gap_textures = 0;

    if (!f) {
        fprintf(stderr, "cannot open %s\n", path);
        return 2;
    }
    if (!fgets(line, sizeof(line), f)) { fclose(f); return 2; }   /* header */

    while (fgets(line, sizeof(line), f)) {
        char mode_model[32];
        unsigned dxgi, w, h, mips, slices, count = 1;
        unsigned long long span;
        tb_mode mode;
        tb_format format;
        uint32_t layout;
        uint64_t tiled_size, linear_size = 0;
        tb_upload_subresource subs[512];
        uint8_t *linear = NULL, *tiled = NULL, *roundtrip = NULL;
        char why[160];
        unsigned level, slice;
        int this_ok = 1;

        if (sscanf(line, "%31s\t%u\t%u\t%u\t%u\t%u\t%llu\t%u",
                   mode_model, &dxgi, &w, &h, &mips, &slices, &span, &count) < 7) {
            continue;
        }
        total++;
        covered_textures += count;

        layout = layout_for_model(mode_model);
        if (!layout || !tb_mode_from_layout(layout, &mode) || !mode.supported) {
            printf("GAP mode  model=%s layout=0x%X reason=%s count=%u\n",
                   mode_model, layout, mode.reason, count);
            mode_gap++;
            gap_textures += count;
            continue;
        }
        if (!tb_format_from_dxgi(dxgi, &format)) {
            printf("GAP format model=%s dxgi=%u count=%u\n", mode_model, dxgi, count);
            fmt_gap++;
            gap_textures += count;
            continue;
        }

        tiled_size = tb_tiled_size(w, h, mips, slices, &mode, &format);
        if (!tiled_size || tiled_size != span) {
            printf("GAP size   model=%s dxgi=%u %ux%u mips=%u slices=%u span=%llu modelled=%llu count=%u\n",
                   mode_model, dxgi, w, h, mips, slices, span,
                   (unsigned long long)tiled_size, count);
            size_gap++;
            gap_textures += count;
            continue;
        }
        size_ok++;

        if (mips * slices > 512) { fclose(f); fprintf(stderr, "subs overflow\n"); return 2; }
        for (slice = 0; slice < slices; slice++) {
            for (level = 0; level < mips; level++) {
                uint32_t mw = (w + (1u << level) - 1u) >> level;
                uint32_t mh = (h + (1u << level) - 1u) >> level;
                uint32_t ew, eh, i;
                if (format.block_width == 4) {
                    mw = (mw + 3u) >> 2;
                    mh = (mh + 3u) >> 2;
                }
                ew = mw ? mw : 1u;
                eh = mh ? mh : 1u;
                i = level + slice * mips;
                subs[i].offset = linear_size;
                subs[i].row_pitch = ew * format.bytes_per_element;
                subs[i].rows = eh;
                subs[i].row_size = ew * format.bytes_per_element;
                linear_size += (uint64_t)subs[i].row_pitch * eh;
            }
        }
        linear = (uint8_t*)malloc((size_t)linear_size);
        tiled = (uint8_t*)malloc((size_t)tiled_size);
        roundtrip = (uint8_t*)malloc((size_t)linear_size);
        if (!linear || !tiled || !roundtrip) {
            fprintf(stderr, "oom\n");
            this_ok = 0;
        } else {
            unsigned i;
            for (i = 0; i < linear_size; i++) linear[i] = pattern_byte(i);
            if (tb_tile(w, h, mips, slices, &mode, &format, linear, linear_size,
                        subs, mips * slices, tiled, tiled_size, why, sizeof(why)) != 0) {
                printf("GAP tile   model=%s dxgi=%u %ux%u mips=%u slices=%u why=%s count=%u\n",
                       mode_model, dxgi, w, h, mips, slices, why, count);
                rt_gap++;
                gap_textures += count;
                this_ok = 0;
            } else if (tb_detile(w, h, mips, slices, &mode, &format, tiled, tiled_size,
                                 subs, mips * slices, roundtrip, linear_size, why,
                                 sizeof(why)) != 0) {
                printf("GAP detile model=%s dxgi=%u %ux%u mips=%u slices=%u why=%s count=%u\n",
                       mode_model, dxgi, w, h, mips, slices, why, count);
                rt_gap++;
                gap_textures += count;
                this_ok = 0;
            } else if (memcmp(linear, roundtrip, (size_t)linear_size) != 0) {
                printf("GAP rt     model=%s dxgi=%u %ux%u mips=%u slices=%u count=%u\n",
                       mode_model, dxgi, w, h, mips, slices, count);
                rt_gap++;
                gap_textures += count;
                this_ok = 0;
            }
        }
        free(linear); free(tiled); free(roundtrip);
        if (this_ok) roundtrip_ok++;
    }
    fclose(f);

    printf("\nSUMMARY combos=%u textures=%llu\n", total,
           (unsigned long long)covered_textures);
    printf("  size_modelled_ok=%u  roundtrip_ok=%u\n", size_ok, roundtrip_ok);
    printf("  gaps: mode=%u format=%u size=%u roundtrip=%u  (textures in gaps=%llu)\n",
           mode_gap, fmt_gap, size_gap, rt_gap, (unsigned long long)gap_textures);
    return (int)(gap_textures > 0x7FFFFFFFu ? 0x7FFFFFFF : gap_textures);
}
