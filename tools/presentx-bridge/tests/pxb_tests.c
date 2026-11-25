/*
 * pxb_tests.c - acceptance tests for tools/presentx-bridge.
 *
 *   pxb_tests.exe [--adapter hw|warp|all] [--out DIR] [--tag NAME] [--gbv]
 *                 [--no-window] [--frames N]
 *
 * By default every test requires the Windows Graphics Tools debug layer and
 * fails if the info queue holds any ERROR or CORRUPTION message afterwards.
 */
#include "pxb_common.h"
#include "pxb_png.h"
#include <stdarg.h>

/* ------------------------------------------------------------------ */
/* suite bookkeeping                                                   */
/* ------------------------------------------------------------------ */
typedef struct suite {
    gfx g;
    logcap log;
    const char* adapter_tag;   /* "hw" / "warp" */
    int pass, fail;
    FILE* jl;                  /* results jsonl */
    FILE* dbg;                 /* debug-layer + bridge log mirror */
    char outdir[MAX_PATH];
    char tag[64];
    uint32_t pacing_frames;
} suite;

static void json_str(FILE* f, const char* s)
{
    fputc('"', f);
    for (; *s; ++s) {
        if (*s == '"' || *s == '\\') { fputc('\\', f); fputc(*s, f); }
        else if ((unsigned char)*s < 0x20) fprintf(f, "\\u%04x", (unsigned char)*s);
        else fputc(*s, f);
    }
    fputc('"', f);
}

static int finish(suite* S, const char* name, int ok, const char* fmt, ...)
{
    char detail[1024];
    va_list ap;
    int errs = gfx_drain(&S->g, name, S->dbg);
    va_start(ap, fmt);
    vsnprintf(detail, sizeof detail, fmt, ap);
    va_end(ap);
    if (errs) {
        size_t l = strlen(detail);
        snprintf(detail + l, sizeof detail - l, "%s%d debug-layer error(s)", l ? "; " : "", errs);
        ok = 0;
    }
    if (ok) S->pass++; else S->fail++;
    printf("  [%s] %-5s %s  %s\n", S->adapter_tag, ok ? "PASS" : "FAIL", name, detail);
    if (S->jl) {
        fprintf(S->jl, "{\"tag\":"); json_str(S->jl, S->tag);
        fprintf(S->jl, ",\"adapter\":"); json_str(S->jl, S->adapter_tag);
        fprintf(S->jl, ",\"adapter_name\":"); json_str(S->jl, S->g.adapter_name);
        fprintf(S->jl, ",\"test\":"); json_str(S->jl, name);
        fprintf(S->jl, ",\"result\":\"%s\",\"debug_layer_errors\":%d,\"detail\":", ok ? "pass" : "fail", errs);
        json_str(S->jl, detail);
        fprintf(S->jl, "}\n");
        fflush(S->jl);
    }
    return ok;
}

static pxb* mk_bridge_on(gfx* g, suite* S, uint32_t w, uint32_t h, DXGI_FORMAT fmt, uint32_t flags, HWND hwnd,
                         uint32_t buffers, const wchar_t* receipt_dir, uint32_t png_every,
                         pxb_trace_fn trace_fn, void* trace_user, HRESULT* phr)
{
    pxb_desc d;
    pxb* b = NULL;
    HRESULT hr;
    memset(&d, 0, sizeof d);
    d.struct_size = sizeof d;
    d.hwnd = hwnd;
    d.width = w; d.height = h;
    d.format = fmt;
    d.buffer_count = buffers ? buffers : 3;
    d.flags = flags;
    d.window_title = L"VIKit presentx-bridge test";
    d.log_fn = logcap_fn;
    d.log_user = &S->log;
    d.receipt_dir = receipt_dir;
    d.receipt_png_every = png_every;
    d.trace_fn = trace_fn;
    d.trace_user = trace_user;
    hr = pxb_create(g->dev, g->queue, &d, &b);
    if (phr) *phr = hr;
    return SUCCEEDED(hr) ? b : NULL;
}

static pxb* mk_bridge_ex(suite* S, uint32_t w, uint32_t h, DXGI_FORMAT fmt, uint32_t flags, HWND hwnd,
                         uint32_t buffers, const wchar_t* receipt_dir, uint32_t png_every,
                         pxb_trace_fn trace_fn, void* trace_user, HRESULT* phr)
{
    return mk_bridge_on(&S->g, S, w, h, fmt, flags, hwnd, buffers, receipt_dir, png_every,
                        trace_fn, trace_user, phr);
}

static pxb* mk_bridge(suite* S, uint32_t w, uint32_t h, DXGI_FORMAT fmt, uint32_t flags, HWND hwnd, uint32_t buffers, HRESULT* phr)
{
    return mk_bridge_ex(S, w, h, fmt, flags, hwnd, buffers, NULL, 0, NULL, NULL, phr);
}

/* ------------------------------------------------------------------ */
/* trace capture                                                       */
/* ------------------------------------------------------------------ */
typedef struct tracecap {
    CRITICAL_SECTION cs;
    int count;
    int present_caller_ok;
    char names[256][64];
    char last[512];
    char present_detail[512];
} tracecap;

static void tracecap_init(tracecap* t)
{
    memset(t, 0, sizeof *t);
    InitializeCriticalSection(&t->cs);
}

static void tracecap_free(tracecap* t) { DeleteCriticalSection(&t->cs); }

static void tracecap_fn(void* user, const char* layer, const char* event,
                        uint64_t caller_address, const char* detail)
{
    tracecap* t = (tracecap*)user;
    if (!t) return;
    EnterCriticalSection(&t->cs);
    if (t->count < (int)(sizeof t->names / sizeof t->names[0])) {
        snprintf(t->names[t->count], sizeof t->names[0], "%s", event ? event : "");
        t->count++;
    }
    if (!strcmp(event ? event : "", "present") && caller_address != 0) t->present_caller_ok = 1;
    if (!strcmp(event ? event : "", "present")) snprintf(t->present_detail, sizeof t->present_detail, "%s", detail ? detail : "");
    snprintf(t->last, sizeof t->last, "%s", detail ? detail : "");
    (void)layer;
    LeaveCriticalSection(&t->cs);
}

static int tracecap_has(tracecap* t, const char* event)
{
    int i, found = 0;
    EnterCriticalSection(&t->cs);
    for (i = 0; i < t->count; ++i) if (!strcmp(t->names[i], event)) { found = 1; break; }
    LeaveCriticalSection(&t->cs);
    return found;
}

/* ------------------------------------------------------------------ */
/* receipt file helpers                                                */
/* ------------------------------------------------------------------ */
static void receipt_dir_for(suite* S, const char* name, wchar_t* out, size_t cap)
{
    char narrow[MAX_PATH + 320];
    snprintf(narrow, sizeof narrow, "%s\\receipts-%s-%s-%s", S->outdir, S->tag, S->adapter_tag, name);
    CreateDirectoryA(narrow, NULL);
    MultiByteToWideChar(CP_UTF8, 0, narrow, -1, out, (int)cap);
}

static int count_files(const char* dir, const char* pattern)
{
    char path[MAX_PATH + 320];
    WIN32_FIND_DATAA fd;
    HANDLE h;
    int n = 0;
    snprintf(path, sizeof path, "%s\\%s", dir, pattern);
    h = FindFirstFileA(path, &fd);
    if (h == INVALID_HANDLE_VALUE) return 0;
    do { if (!(fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) n++; } while (FindNextFileA(h, &fd));
    FindClose(h);
    return n;
}

static char* slurp(const char* path)
{
    FILE* f = fopen(path, "rb");
    long n;
    char* buf;
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    n = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (n < 0) { fclose(f); return NULL; }
    buf = (char*)malloc((size_t)n + 1);
    if (!buf) { fclose(f); return NULL; }
    if (n && fread(buf, 1, (size_t)n, f) != (size_t)n) { free(buf); fclose(f); return NULL; }
    buf[n] = 0;
    fclose(f);
    return buf;
}

static int line_count(const char* text)
{
    int n = 0;
    const char* p;
    if (!text) return 0;
    for (p = text; *p; ++p) if (*p == '\n') n++;
    if (*text && text[strlen(text) - 1] != '\n') n++;
    return n;
}

static uint8_t* grab(pxb* b, pxb_frame_info* info)
{
    uint8_t* px;
    size_t row, sz;
    uint8_t h[32];
    if (FAILED(pxb_get_last_frame_hash(b, h, info))) return NULL;
    row = (size_t)info->width * info->bytes_per_pixel;
    sz = row * info->height;
    px = (uint8_t*)malloc(sz);
    if (!px) return NULL;
    if (FAILED(pxb_get_last_frame_pixels(b, px, row, sz, NULL))) { free(px); return NULL; }
    return px;
}

static void dump_png(suite* S, const char* name, const uint8_t* raw, int fam, uint32_t w, uint32_t h)
{
    char path[MAX_PATH + 256];
    uint8_t* rgba = (uint8_t*)malloc((size_t)w * h * 4);
    if (!rgba) return;
    to_rgba8(raw, fam, w, h, rgba);
    snprintf(path, sizeof path, "%s\\%s-%s-%s.png", S->outdir, S->tag, S->adapter_tag, name);
    if (pxb_write_png(path, rgba, w, h, (size_t)w * 4) == 0) printf("    wrote %s\n", path);
    free(rgba);
}

static f4* black_canvas(uint32_t w, uint32_t h)
{
    f4* c = (f4*)malloc(sizeof(f4) * w * h);
    uint32_t i;
    for (i = 0; i < w * h; ++i) { c[i].v[0] = c[i].v[1] = c[i].v[2] = 0; c[i].v[3] = 1; }
    return c;
}

static pxb_plane mkplane(const srcimg* s, int32_t sx0, int32_t sy0, int32_t sx1, int32_t sy1,
                         int32_t dx0, int32_t dy0, int32_t dx1, int32_t dy1, uint32_t flags)
{
    pxb_plane p;
    memset(&p, 0, sizeof p);
    p.src = s->res; p.src_state = s->state;
    p.src_rect.left = sx0; p.src_rect.top = sy0; p.src_rect.right = sx1; p.src_rect.bottom = sy1;
    p.dst_rect.left = dx0; p.dst_rect.top = dy0; p.dst_rect.right = dx1; p.dst_rect.bottom = dy1;
    p.flags = flags;
    return p;
}

static ref_plane mkref(const srcimg* s, int32_t sx0, int32_t sy0, int32_t sx1, int32_t sy1,
                       int32_t tx0, int32_t ty0, int32_t tx1, int32_t ty1, uint32_t flags)
{
    ref_plane r;
    r.s = s; r.sx0 = sx0; r.sy0 = sy0; r.sx1 = sx1; r.sy1 = sy1;
    r.tx0 = tx0; r.ty0 = ty0; r.tx1 = tx1; r.ty1 = ty1; r.flags = flags;
    return r;
}

static void get_stats(pxb* b, pxb_frame_statistics* st)
{
    memset(st, 0, sizeof *st);
    st->struct_size = sizeof *st;
    pxb_get_frame_statistics(b, st);
}

/* tolerance policy (documented in README):
 *   same family (copy or 1:1 blit)             : exact
 *   UNORM->UNORM same depth (RGBA8<->BGRA8)     : exact
 *   UNORM depth change (10<->8 bit)             : 1 LSB
 *   FLOAT->UNORM (sRGB OETF in shader)          : 1 LSB (8-bit), 2 LSB (10-bit)
 *   UNORM->FLOAT (sRGB EOTF in shader)          : 2e-3 relative
 *   blending / bilinear                          : 2 LSB, 3e-3 relative */
static void tolerance_for(int sf, int tf, int* lsb, double* fl)
{
    *fl = 2e-3;
    if (sf == tf) { *lsb = 0; *fl = 0; return; }
    if (tf == TF_RGBA16F) { *lsb = 0; return; }
    if (sf == TF_RGBA16F) { *lsb = (tf == TF_RGB10A2) ? 2 : 1; return; }
    if ((sf == TF_RGB10A2) != (tf == TF_RGB10A2)) { *lsb = 1; return; }
    *lsb = 0;
}

/* present planes with readback, compare to reference; returns ok */
static int present_check(suite* S, pxb* b, const char* name, const pxb_plane* planes, int n,
                         const ref_plane* refs, int nref, int tol_lsb, double tol_f,
                         char* detail, size_t dl, int expect_copies, int expect_blits)
{
    pxb_frame_statistics st0, st1;
    pxb_frame_info info;
    HRESULT hr;
    uint8_t* px;
    f4* exp;
    cmp_result cr;
    int ok = 1, fam;
    get_stats(b, &st0);
    hr = pxb_present_planes(b, (uint32_t)n, planes, PXB_PRESENT_READBACK);
    if (FAILED(hr)) { snprintf(detail, dl, "present hr=0x%08lX", (unsigned long)hr); return 0; }
    get_stats(b, &st1);
    px = grab(b, &info);
    if (!px) { snprintf(detail, dl, "no readback"); return 0; }
    fam = tfam(info.format);
    exp = black_canvas(info.width, info.height);
    ref_compose(exp, info.width, info.height, fam, refs, nref);
    cr = compare_frame(px, fam, info.width, info.height, exp, tol_lsb, tol_f);
    if (cr.bad) {
        ok = 0;
        dump_png(S, name, px, fam, info.width, info.height);
    }
    snprintf(detail, dl, "%ux%u %s mismatches=%u max_lsb=%.0f max_f=%.2e tol=%d/%.0e copies=%llu blits=%llu present_hr=0x%08lX",
             info.width, info.height, fmt_name(info.format), cr.bad, cr.max_lsb, cr.max_f, tol_lsb, tol_f,
             (unsigned long long)(st1.copy_planes - st0.copy_planes), (unsigned long long)(st1.blit_planes - st0.blit_planes),
             (unsigned long)hr);
    if (cr.bad) {
        size_t l = strlen(detail);
        snprintf(detail + l, dl - l, " first_bad=(%d,%d)", (int)cr.bx, (int)cr.by);
    }
    if (expect_copies >= 0 && (int)(st1.copy_planes - st0.copy_planes) != expect_copies) {
        size_t l = strlen(detail); ok = 0;
        snprintf(detail + l, dl - l, " [expected %d copies]", expect_copies);
    }
    if (expect_blits >= 0 && (int)(st1.blit_planes - st0.blit_planes) != expect_blits) {
        size_t l = strlen(detail); ok = 0;
        snprintf(detail + l, dl - l, " [expected %d blits]", expect_blits);
    }
    (void)name;
    free(exp); free(px);
    return ok;
}

static const DXGI_FORMAT SRC_FMTS[] = {
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_B8G8R8A8_UNORM,
    DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT };
static const DXGI_FORMAT TGT_FMTS[] = {
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT };
static const D3D12_RESOURCE_STATES SRC_STATES[] = {
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE,
    D3D12_RESOURCE_STATE_RENDER_TARGET,
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE | D3D12_RESOURCE_STATE_COPY_SOURCE };

static void std_clears(clear_rect* c, uint32_t w, uint32_t h, int hdr)
{
    c[0].r.left = 2; c[0].r.top = 2; c[0].r.right = (LONG)(w / 3); c[0].r.bottom = (LONG)(h / 4);
    c[0].c.v[0] = 1; c[0].c.v[1] = 0; c[0].c.v[2] = 0; c[0].c.v[3] = 1;
    c[1].r.left = (LONG)(w / 2); c[1].r.top = (LONG)(h / 2); c[1].r.right = (LONG)(w - 3); c[1].r.bottom = (LONG)(h - 1);
    c[1].c.v[0] = 0; c[1].c.v[1] = hdr ? 1.75 : 0.5; c[1].c.v[2] = 1; c[1].c.v[3] = 0.25;
}

/* ------------------------------------------------------------------ */
/* headless tests                                                      */
/* ------------------------------------------------------------------ */
static void t_format_matrix(suite* S)
{
    size_t i, j;
    const uint32_t W = 64, H = 48;
    for (i = 0; i < sizeof SRC_FMTS / sizeof SRC_FMTS[0]; ++i)
        for (j = 0; j < sizeof TGT_FMTS / sizeof TGT_FMTS[0]; ++j) {
            char name[128], detail[600], why[128] = "";
            srcimg s;
            clear_rect cl[2];
            pxb* b;
            HRESULT hr;
            int ok, lsb, sf = tfam(SRC_FMTS[i]), tf = tfam(TGT_FMTS[j]);
            double fl;
            pxb_plane p;
            ref_plane r;
            D3D12_RESOURCE_STATES st = SRC_STATES[(i + j) % (sizeof SRC_STATES / sizeof SRC_STATES[0])];
            snprintf(name, sizeof name, "headless.format.%s->%s", fmt_name(SRC_FMTS[i]), fmt_name(TGT_FMTS[j]));
            std_clears(cl, W, H, sf == TF_RGBA16F);
            if (!make_source(&S->g, &s, SRC_FMTS[i], W, H, (uint32_t)(i * 4 + j), cl, 2, st)) { finish(S, name, 0, "make_source failed"); continue; }
            b = mk_bridge(S, W, H, TGT_FMTS[j], PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 3, &hr);
            if (!b) { free_source(&s); finish(S, name, 0, "pxb_create hr=0x%08lX", (unsigned long)hr); continue; }
            tolerance_for(sf, tf, &lsb, &fl);
            p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
            r = mkref(&s, 0, 0, (int32_t)W, (int32_t)H, 0, 0, (int32_t)W, (int32_t)H, 0);
            ok = present_check(S, b, name, &p, 1, &r, 1, lsb, fl, detail, sizeof detail, sf == tf ? 1 : 0, sf == tf ? 0 : 1);
            pxb_destroy(b);
            if (!verify_source_intact(&S->g, &s, why, sizeof why)) ok = 0;
            finish(S, name, ok, "%s src_state=0x%X %s", detail, (unsigned)st, why);
            free_source(&s);
        }
}

static void t_rects(suite* S)
{
    srcimg s, s2;
    clear_rect cl[2];
    char detail[600];
    pxb* b;
    pxb_plane p;
    ref_plane r;
    int ok;
    std_clears(cl, 64, 48, 0);
    make_source(&S->g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, 64, 48, 7, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_source(&S->g, &s2, DXGI_FORMAT_R10G10B10A2_UNORM, 32, 24, 9, NULL, 0, D3D12_RESOURCE_STATE_COMMON);

    /* sub-rect + offset, same family -> copy path, exact */
    b = mk_bridge(S, 96, 80, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL);
    p = mkplane(&s, 8, 4, 40, 36, 20, 30, 52, 62, 0);
    r = mkref(&s, 8, 4, 40, 36, 20, 30, 52, 62, 0);
    ok = present_check(S, b, "headless.rect.copy_offset", &p, 1, &r, 1, 0, 0, detail, sizeof detail, 1, 0);
    finish(S, "headless.rect.copy_offset", ok, "%s", detail);

    /* nearest 2x upscale RGBA8 -> RGBA8 (blit, exact) */
    p = mkplane(&s, 0, 0, 48, 40, 0, 0, 96, 80, 0);
    r = mkref(&s, 0, 0, 48, 40, 0, 0, 96, 80, 0);
    ok = present_check(S, b, "headless.scale.nearest_2x", &p, 1, &r, 1, 0, 0, detail, sizeof detail, 0, 1);
    finish(S, "headless.scale.nearest_2x", ok, "%s", detail);

    /* nearest 3x upscale 10-bit -> 8-bit (1 LSB) */
    p = mkplane(&s2, 0, 0, 32, 24, 0, 4, 96, 76, 0);
    r = mkref(&s2, 0, 0, 32, 24, 0, 4, 96, 76, 0);
    ok = present_check(S, b, "headless.scale.nearest_3x_10bit", &p, 1, &r, 1, 1, 0, detail, sizeof detail, 0, 1);
    finish(S, "headless.scale.nearest_3x_10bit", ok, "%s", detail);
    pxb_destroy(b);

    /* bilinear 2x downscale (2 LSB) */
    b = mk_bridge(S, 32, 24, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL);
    p = mkplane(&s, 0, 0, 64, 48, 0, 0, 32, 24, PXB_PLANE_FILTER_LINEAR);
    r = mkref(&s, 0, 0, 64, 48, 0, 0, 32, 24, PXB_PLANE_FILTER_LINEAR);
    ok = present_check(S, b, "headless.scale.linear_half", &p, 1, &r, 1, 2, 0, detail, sizeof detail, 0, 1);
    finish(S, "headless.scale.linear_half", ok, "%s", detail);
    pxb_destroy(b);
    {
        char w1[128] = "", w2[128] = "";
        int a = verify_source_intact(&S->g, &s, w1, sizeof w1), c = verify_source_intact(&S->g, &s2, w2, sizeof w2);
        finish(S, "headless.rect.sources_preserved", a && c, "%s %s", w1, w2);
    }
    free_source(&s); free_source(&s2);
}

static void t_multiplane(suite* S)
{
    size_t j;
    const uint32_t W = 64, H = 48;
    srcimg s0, s1, s2, s3;
    clear_rect cl[2];
    std_clears(cl, W, H, 0);
    make_source(&S->g, &s0, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 1, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_source(&S->g, &s1, DXGI_FORMAT_R16G16B16A16_FLOAT, 32, 24, 2, NULL, 0, D3D12_RESOURCE_STATE_COMMON);
    make_source(&S->g, &s2, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, 32, 30, 3, NULL, 0, D3D12_RESOURCE_STATE_RENDER_TARGET);
    make_source(&S->g, &s3, DXGI_FORMAT_B8G8R8A8_UNORM, 40, 30, 4, NULL, 0, D3D12_RESOURCE_STATE_COPY_SOURCE);
    for (j = 0; j < sizeof TGT_FMTS / sizeof TGT_FMTS[0]; ++j) {
        char name[128], detail[600], w[4][128];
        pxb_plane p[4];
        ref_plane r[4];
        int ok, lsb = 2;
        double fl = 3e-3;
        pxb* b = mk_bridge(S, W, H, TGT_FMTS[j], PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 3, NULL);
        snprintf(name, sizeof name, "headless.multiplane4.%s", fmt_name(TGT_FMTS[j]));
        p[0] = mkplane(&s0, 0, 0, 0, 0, 0, 0, 0, 0, 0);                         r[0] = mkref(&s0, 0, 0, 64, 48, 0, 0, 64, 48, 0);
        p[1] = mkplane(&s1, 0, 0, 32, 24, 4, 4, 36, 28, 0);                     r[1] = mkref(&s1, 0, 0, 32, 24, 4, 4, 36, 28, 0);
        p[2] = mkplane(&s2, 0, 0, 32, 30, 20, 10, 52, 40, PXB_PLANE_BLEND_PREMUL); r[2] = mkref(&s2, 0, 0, 32, 30, 20, 10, 52, 40, PXB_PLANE_BLEND_PREMUL);
        p[3] = mkplane(&s3, 2, 2, 34, 28, 30, 20, 62, 46, PXB_PLANE_BLEND_STRAIGHT); r[3] = mkref(&s3, 2, 2, 34, 28, 30, 20, 62, 46, PXB_PLANE_BLEND_STRAIGHT);
        p[0].token = 0x1000 + j;
        ok = b && present_check(S, b, name, p, 4, r, 4, lsb, fl, detail, sizeof detail, -1, -1);
        if (b) {
            pxb_frame_statistics st;
            get_stats(b, &st);
            if (st.last_present_token != 0x1000 + j) { ok = 0; strcat(detail, " [token not recorded]"); }
            pxb_destroy(b);
        }
        w[0][0] = w[1][0] = w[2][0] = w[3][0] = 0;
        if (!verify_source_intact(&S->g, &s0, w[0], 128) || !verify_source_intact(&S->g, &s1, w[1], 128) ||
            !verify_source_intact(&S->g, &s2, w[2], 128) || !verify_source_intact(&S->g, &s3, w[3], 128)) ok = 0;
        finish(S, name, ok, "%s %s%s%s%s", b ? detail : "create failed", w[0], w[1], w[2], w[3]);
    }
    free_source(&s0); free_source(&s1); free_source(&s2); free_source(&s3);
}

static void t_blank(suite* S)
{
    size_t j;
    srcimg s;
    make_source(&S->g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, 48, 32, 5, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    for (j = 0; j < sizeof TGT_FMTS / sizeof TGT_FMTS[0]; ++j) {
        char name[128], detail[600], d2[600];
        pxb_plane p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        ref_plane r = mkref(&s, 0, 0, 48, 32, 0, 0, 48, 32, 0);
        int lsb; double fl; int ok;
        pxb* b = mk_bridge(S, 48, 32, TGT_FMTS[j], PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL);
        snprintf(name, sizeof name, "headless.blank.%s", fmt_name(TGT_FMTS[j]));
        tolerance_for(TF_RGBA8, tfam(TGT_FMTS[j]), &lsb, &fl);
        ok = present_check(S, b, name, &p, 1, &r, 1, lsb, fl, detail, sizeof detail, -1, -1);  /* non-blank first */
        ok &= present_check(S, b, name, NULL, 0, NULL, 0, 0, 0, d2, sizeof d2, 0, 0);          /* PresentX(0,NULL) */
        pxb_destroy(b);
        finish(S, name, ok, "blank: %s", d2);
    }
    free_source(&s);
}

static void hex32(const uint8_t* h, char* out) { int i; for (i = 0; i < 32; ++i) sprintf(out + 2 * i, "%02x", h[i]); out[64] = 0; }

static void t_hash(suite* S)
{
    static const char* abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    static const char* empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    uint8_t h[32], h1[32], h2[32], h3[32], hp[32];
    char hx[65], hx1[65];
    srcimg a, c;
    pxb* b;
    pxb_plane p;
    pxb_frame_info info;
    uint8_t* px;
    int ok;
    pxb_sha256("abc", 3, h); hex32(h, hx);
    ok = strcmp(hx, abc) == 0;
    pxb_sha256("", 0, h); hex32(h, hx1);
    ok &= strcmp(hx1, empty) == 0;
    finish(S, "hash.sha256_vectors", ok, "abc=%s empty=%s", hx, hx1);

    make_source(&S->g, &a, DXGI_FORMAT_R8G8B8A8_UNORM, 64, 48, 11, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_source(&S->g, &c, DXGI_FORMAT_R8G8B8A8_UNORM, 64, 48, 12, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    b = mk_bridge(S, 64, 48, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL);
    p = mkplane(&a, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pxb_present_planes(b, 1, &p, PXB_PRESENT_READBACK); pxb_get_last_frame_hash(b, h1, &info);
    px = grab(b, &info);
    pxb_sha256(px, (size_t)info.width * info.height * info.bytes_per_pixel, hp);
    free(px);
    pxb_present_planes(b, 1, &p, 0); /* no readback: hash must stay that of the captured frame */
    pxb_get_last_frame_hash(b, h3, &info);
    pxb_present_planes(b, 1, &p, PXB_PRESENT_READBACK); pxb_get_last_frame_hash(b, h2, &info);
    ok = memcmp(h1, h2, 32) == 0 && memcmp(h1, hp, 32) == 0 && memcmp(h1, h3, 32) == 0 && info.present_index == 3;
    p = mkplane(&c, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pxb_present_planes(b, 1, &p, PXB_PRESENT_READBACK); pxb_get_last_frame_hash(b, h3, &info);
    ok &= memcmp(h1, h3, 32) != 0;
    hex32(h1, hx); hex32(h3, hx1);
    finish(S, "hash.frame_receipt", ok, "patternA=%s patternB=%s present_index=%llu", hx, hx1, (unsigned long long)info.present_index);
    pxb_destroy(b);
    free_source(&a); free_source(&c);
}

static void t_large(suite* S)
{
    srcimg s;
    char detail[600], hx[65];
    uint8_t h[32];
    pxb_frame_info info;
    pxb* b;
    pxb_plane p;
    ref_plane r;
    int ok;
    make_source(&S->g, &s, DXGI_FORMAT_R10G10B10A2_UNORM, 1920, 1080, 21, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    b = mk_bridge(S, 1920, 1080, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 3, NULL);
    p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    r = mkref(&s, 0, 0, 1920, 1080, 0, 0, 1920, 1080, 0);
    ok = present_check(S, b, "headless.1080p_10bit_to_rgba8", &p, 1, &r, 1, 1, 0, detail, sizeof detail, 0, 1);
    pxb_get_last_frame_hash(b, h, &info); hex32(h, hx);
    finish(S, "headless.1080p_10bit_to_rgba8", ok, "%s sha256=%s", detail, hx);
    pxb_destroy(b);
    free_source(&s);
}

static void t_many_frames(suite* S)
{
    srcimg a, c;
    pxb* b;
    int i, ok = 1;
    char detail[600];
    pxb_plane pa, pc;
    ref_plane r;
    make_source(&S->g, &a, DXGI_FORMAT_R8G8B8A8_UNORM, 64, 48, 31, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_source(&S->g, &c, DXGI_FORMAT_R16G16B16A16_FLOAT, 64, 48, 32, NULL, 0, D3D12_RESOURCE_STATE_COMMON);
    b = mk_bridge(S, 64, 48, DXGI_FORMAT_B8G8R8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL);
    pa = mkplane(&a, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pc = mkplane(&c, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    for (i = 0; i < 40; ++i) {
        HRESULT hr = pxb_present_planes(b, 1, (i & 1) ? &pc : &pa, 0);
        if (FAILED(hr)) ok = 0;
    }
    r = mkref(&c, 0, 0, 64, 48, 0, 0, 64, 48, 0);
    ok &= present_check(S, b, "headless.40_frames_ring", &pc, 1, &r, 1, 1, 0, detail, sizeof detail, 0, 1);
    pxb_destroy(b);
    finish(S, "headless.40_frames_ring", ok, "%s", detail);
    free_source(&a); free_source(&c);
}

/* ------------------------------------------------------------------ */
/* negative tests                                                      */
/* ------------------------------------------------------------------ */
static int neg(suite* S, const char* name, HRESULT got, HRESULT want, int expect_log)
{
    return finish(S, name, got == want && (!expect_log || S->log.errors > 0),
                  "hr=0x%08lX want=0x%08lX logged_errors=%d last=\"%s\"", (unsigned long)got, (unsigned long)want,
                  S->log.errors, S->log.errors ? S->log.last : "");
}

static ID3D12Resource* make_tex(gfx* g, DXGI_FORMAT f, uint32_t w, uint32_t h, uint32_t samples, D3D12_RESOURCE_STATES st)
{
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC rd;
    ID3D12Resource* r = NULL;
    memset(&hp, 0, sizeof hp); hp.Type = D3D12_HEAP_TYPE_DEFAULT;
    memset(&rd, 0, sizeof rd);
    rd.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D; rd.Width = w; rd.Height = h; rd.DepthOrArraySize = 1; rd.MipLevels = 1;
    rd.Format = f; rd.SampleDesc.Count = samples; rd.Flags = samples > 1 ? D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET : D3D12_RESOURCE_FLAG_NONE;
    if (FAILED(ID3D12Device_CreateCommittedResource(g->dev, &hp, D3D12_HEAP_FLAG_NONE, &rd, st, NULL, &IID_ID3D12Resource, (void**)&r)))
        return NULL;
    return r;
}

static void t_negative(suite* S)
{
    srcimg s;
    pxb* b;
    pxb* nb = NULL;
    pxb_plane p, pp[9];
    pxb_desc d;
    pxb_frame_statistics st0, st1;
    ID3D12Resource *f32, *rg16, *msaa, *buf;
    ID3D12CommandQueue* cq = NULL;
    uint8_t h[32];
    uint64_t tok = 0;
    HRESULT hr;
    int i;
    char why[128] = "";
    S->log.quiet = 1;

    make_source(&S->g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, 32, 32, 41, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    f32 = make_tex(&S->g, DXGI_FORMAT_R32G32B32A32_FLOAT, 32, 32, 1, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    rg16 = make_tex(&S->g, DXGI_FORMAT_R16G16_FLOAT, 32, 32, 1, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    msaa = make_tex(&S->g, DXGI_FORMAT_R8G8B8A8_UNORM, 32, 32, 4, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    buf = make_buffer(&S->g, D3D12_HEAP_TYPE_DEFAULT, 4096, D3D12_RESOURCE_STATE_COMMON);
    b = mk_bridge(S, 32, 32, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS, NULL, 2, NULL);
    get_stats(b, &st0);
    p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);

#define NEG(name, expr, want) do { S->log.errors = 0; S->log.last[0] = 0; hr = (expr); neg(S, name, hr, want, 1); } while (0)
#define NEG_NOLOG(name, expr, want) do { S->log.errors = 0; hr = (expr); neg(S, name, hr, want, 0); } while (0)

    NEG_NOLOG("neg.present.null_bridge", pxb_present_planes(NULL, 1, &p, 0), E_POINTER);
    NEG("neg.present.null_planes", pxb_present_planes(b, 1, NULL, 0), E_INVALIDARG);
    { pxb_plane q = p; q.src = NULL; NEG("neg.present.null_resource", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    for (i = 0; i < 9; ++i) pp[i] = p;
    NEG("neg.present.too_many_planes", pxb_present_planes(b, 9, pp, 0), E_INVALIDARG);
    { pxb_plane q = p; q.src_rect.left = 0; q.src_rect.top = 0; q.src_rect.right = 33; q.src_rect.bottom = 32;
      NEG("neg.present.src_rect_out_of_bounds", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.src_rect.left = 20; q.src_rect.top = 0; q.src_rect.right = 10; q.src_rect.bottom = 32;
      NEG("neg.present.src_rect_inverted", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.src_rect.left = -1; q.src_rect.top = 0; q.src_rect.right = 10; q.src_rect.bottom = 32;
      NEG("neg.present.src_rect_negative", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.dst_rect.left = 16; q.dst_rect.top = 16; q.dst_rect.right = 48; q.dst_rect.bottom = 48;
      NEG("neg.present.dst_rect_outside_canvas", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.dst_rect.left = 5; q.dst_rect.top = 5; q.dst_rect.right = 5; q.dst_rect.bottom = 9;
      NEG("neg.present.dst_rect_empty", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.src = f32; NEG("neg.present.unsupported_R32G32B32A32_FLOAT", pxb_present_planes(b, 1, &q, 0), PXB_E_UNSUPPORTED_FORMAT); }
    { pxb_plane q = p; q.src = rg16; NEG("neg.present.unsupported_R16G16_FLOAT", pxb_present_planes(b, 1, &q, 0), PXB_E_UNSUPPORTED_FORMAT); }
    { pxb_plane q = p; q.src = msaa; NEG("neg.present.unsupported_msaa4x", pxb_present_planes(b, 1, &q, 0), PXB_E_UNSUPPORTED_FORMAT); }
    { pxb_plane q = p; q.src = buf; q.src_state = D3D12_RESOURCE_STATE_COMMON; NEG("neg.present.buffer_resource", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.flags = 0x8000; NEG("neg.present.unknown_plane_flags", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    { pxb_plane q = p; q.flags = PXB_PLANE_BLEND_PREMUL | PXB_PLANE_BLEND_STRAIGHT; NEG("neg.present.conflicting_blend", pxb_present_planes(b, 1, &q, 0), E_INVALIDARG); }
    NEG("neg.present.unknown_present_flags", pxb_present_planes(b, 1, &p, 0x100), E_INVALIDARG);
    NEG("neg.present.readback_not_enabled", pxb_present_planes(b, 1, &p, PXB_PRESENT_READBACK), E_INVALIDARG);
    { pxb_plane q[2]; q[0] = p; q[1] = p; q[1].src = f32;
      NEG("neg.present.second_plane_bad_no_submit", pxb_present_planes(b, 2, q, 0), PXB_E_UNSUPPORTED_FORMAT); }
    get_stats(b, &st1);
    finish(S, "neg.present.no_gpu_work_on_failure", st1.present_count == st0.present_count && st1.copy_planes == st0.copy_planes &&
           st1.blit_planes == st0.blit_planes, "present_count %llu -> %llu", (unsigned long long)st0.present_count, (unsigned long long)st1.present_count);
    finish(S, "neg.present.state_preserved", verify_source_intact(&S->g, &s, why, sizeof why), "%s", why);

    /* receipts */
    NEG("neg.hash.no_frame", pxb_get_last_frame_hash(b, h, NULL), PXB_E_NO_FRAME);
    { pxb* rb = mk_bridge(S, 32, 32, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL);
      uint8_t tiny_dst[16];
      pxb_present_planes(rb, 1, &p, PXB_PRESENT_READBACK);
      NEG("neg.pixels.dst_too_small", pxb_get_last_frame_pixels(rb, tiny_dst, 16, sizeof tiny_dst, NULL), E_INVALIDARG);
      pxb_destroy(rb); }
    { pxb_frame_statistics bad; memset(&bad, 0, sizeof bad); bad.struct_size = 4;
      NEG("neg.stats.bad_struct_size", pxb_get_frame_statistics(b, &bad), E_INVALIDARG); }

    /* pacing */
    NEG("neg.pacing.wait_before_schedule", pxb_wait_frame_event(b, 0, &tok), PXB_E_NOT_SCHEDULED);
    NEG("neg.pacing.schedule_without_interval", pxb_schedule_frame_event(b, 0), PXB_E_NOT_SCHEDULED);
    NEG("neg.pacing.interval_too_small", pxb_set_frame_interval(b, 500), E_INVALIDARG);
    NEG("neg.pacing.interval_too_large", pxb_set_frame_interval(b, 2000000), E_INVALIDARG);
    pxb_set_frame_interval(b, 100000);
    NEG("neg.pacing.offset_ge_interval", pxb_schedule_frame_event(b, 100000), E_INVALIDARG);
    pxb_schedule_frame_event(b, 50000);
    NEG("neg.pacing.null_token", pxb_wait_frame_event(b, 0, NULL), E_POINTER);
    { int64_t t0 = qpc(); S->log.errors = 0; hr = pxb_wait_frame_event(b, 5, &tok);
      finish(S, "neg.pacing.timeout_returns_s_timeout", hr == PXB_S_TIMEOUT, "hr=0x%08lX waited=%.0f us",
             (unsigned long)hr, qpc_us(qpc() - t0)); }

    /* create */
    memset(&d, 0, sizeof d);
    d.struct_size = sizeof d; d.width = 64; d.height = 64; d.format = DXGI_FORMAT_R8G8B8A8_UNORM; d.buffer_count = 2;
    d.flags = PXB_DESC_HEADLESS; d.log_fn = logcap_fn; d.log_user = &S->log;
    NEG("neg.create.null_device", pxb_create(NULL, S->g.queue, &d, &nb), E_POINTER);
    NEG("neg.create.null_out", pxb_create(S->g.dev, S->g.queue, &d, NULL), E_POINTER);
    { pxb_desc e = d; e.width = 0; NEG("neg.create.zero_width", pxb_create(S->g.dev, S->g.queue, &e, &nb), E_INVALIDARG); }
    { pxb_desc e = d; e.buffer_count = 1; NEG("neg.create.buffer_count_1", pxb_create(S->g.dev, S->g.queue, &e, &nb), E_INVALIDARG); }
    { pxb_desc e = d; e.buffer_count = 9; NEG("neg.create.buffer_count_9", pxb_create(S->g.dev, S->g.queue, &e, &nb), E_INVALIDARG); }
    { pxb_desc e = d; e.format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB; NEG("neg.create.srgb_target_format", pxb_create(S->g.dev, S->g.queue, &e, &nb), PXB_E_UNSUPPORTED_FORMAT); }
    { pxb_desc e = d; e.format = DXGI_FORMAT_R32_FLOAT; NEG("neg.create.r32_target_format", pxb_create(S->g.dev, S->g.queue, &e, &nb), PXB_E_UNSUPPORTED_FORMAT); }
    { pxb_desc e = d; e.struct_size = 8; NEG_NOLOG("neg.create.bad_struct_size", pxb_create(S->g.dev, S->g.queue, &e, &nb), E_INVALIDARG); }
    { pxb_desc e = d; e.flags |= 0x80000000u; NEG("neg.create.unknown_flags", pxb_create(S->g.dev, S->g.queue, &e, &nb), E_INVALIDARG); }
    { pxb_desc e = d; e.hwnd = GetDesktopWindow(); NEG("neg.create.headless_with_hwnd", pxb_create(S->g.dev, S->g.queue, &e, &nb), E_INVALIDARG); }
    { D3D12_COMMAND_QUEUE_DESC qd; memset(&qd, 0, sizeof qd); qd.Type = D3D12_COMMAND_LIST_TYPE_COMPUTE;
      ID3D12Device_CreateCommandQueue(S->g.dev, &qd, &IID_ID3D12CommandQueue, (void**)&cq);
      NEG("neg.create.compute_queue", pxb_create(S->g.dev, cq, &d, &nb), E_INVALIDARG);
      REL(cq); }
    finish(S, "neg.create.out_cleared", nb == NULL, "out=%p", (void*)nb);

    pxb_destroy(b);
    REL(f32); REL(rg16); REL(msaa); REL(buf);
    free_source(&s);
    S->log.quiet = 0;
#undef NEG
#undef NEG_NOLOG
}

/* ------------------------------------------------------------------ */
/* frame pacing                                                        */
/* ------------------------------------------------------------------ */
static int cmp_dbl(const void* a, const void* b) { double x = *(const double*)a, y = *(const double*)b; return x < y ? -1 : x > y; }

/* Detect a host that is descheduled by other work: nine Sleep(1) samples,
 * median wall time.  Under heavy load a 1 ms sleep routinely takes several ms
 * and any wall-clock pacing assertion becomes meaningless. */
static int host_is_loaded(void)
{
    double s[9];
    int i;
    for (i = 0; i < 9; ++i) {
        int64_t t0 = qpc();
        Sleep(1);
        s[i] = qpc_us(qpc() - t0);
    }
    qsort(s, 9, sizeof(double), cmp_dbl);
    return s[4] > 2500.0;
}

static void t_pacing(suite* S, pxb* b, srcimg* s, const char* name, uint32_t interval_us,
                     double p50_tolerance, double mean_multiplier)
{
    int loaded = host_is_loaded();
    uint32_t n = S->pacing_frames, i, late = 0;
    double* d = (double*)malloc(sizeof(double) * n);
    double* wake = (double*)malloc(sizeof(double) * n);
    double mean = 0, var = 0, wmean = 0, wmax = 0, mn = 1e300, mx = 0;
    int64_t prev = 0;
    uint64_t tok = 0, ptok = 0;
    int ok = 1, mono = 1, occluded = 0;
    pxb_plane p = mkplane(s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pxb_frame_statistics st, st0;
    get_stats(b, &st0);
    pxb_set_frame_interval(b, interval_us);
    pxb_schedule_frame_event(b, 0);
    for (i = 0; i < n + 1; ++i) {
        HRESULT hr = pxb_wait_frame_event(b, PXB_INFINITE, &tok);
        int64_t now = qpc();
        MSG m;
        while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); }
        if (hr != S_OK) { ok = 0; break; }
        if (tok <= ptok) mono = 0;
        ptok = tok;
        get_stats(b, &st);
        p.token = tok;
        hr = pxb_present_planes(b, 1, &p, 0);
        if (FAILED(hr)) { ok = 0; break; }
        if (hr == PXB_S_OCCLUDED || hr == DXGI_STATUS_OCCLUDED) occluded++;
        get_stats(b, &st);
        if (i > 0) {
            double dd = qpc_us(st.last_present_qpc - prev);
            d[i - 1] = dd;
            wake[i - 1] = qpc_us(now - st.last_frame_event_qpc);
            if (dd > 1.5 * interval_us) late++;
        }
        prev = st.last_present_qpc;
    }
    if (ok) {
        double sorted_p50, p95, p99;
        for (i = 0; i < n; ++i) { mean += d[i]; wmean += wake[i]; if (wake[i] > wmax) wmax = wake[i]; if (d[i] < mn) mn = d[i]; if (d[i] > mx) mx = d[i]; }
        mean /= n; wmean /= n;
        for (i = 0; i < n; ++i) var += (d[i] - mean) * (d[i] - mean);
        var /= (n > 1 ? n - 1 : 1);
        qsort(d, n, sizeof(double), cmp_dbl);
        sorted_p50 = d[n / 2]; p95 = d[(n * 95) / 100]; p99 = d[(n * 99) / 100 < n ? (n * 99) / 100 : n - 1];
        get_stats(b, &st);
        /* Soft check only (no hard real-time claim).  The median is the
         * primary statistic because a loaded host can deschedule the process
         * for hundreds of ms.  Windowed WARP/desktop composition gets a wide
         * advisory band; the bound still rejects systematic 2x pacing bugs. */
        ok = mono && (loaded ||
             (fabs(sorted_p50 - interval_us) < p50_tolerance * interval_us &&
              mean < mean_multiplier * interval_us));
        finish(S, name, ok,
               "frames=%u interval=%uus mean=%.1fus stddev=%.1fus min=%.1fus p50=%.1fus p95=%.1fus p99=%.1fus max=%.1fus "
               ">1.5x=%u missed_intervals=%llu wake_late_mean=%.1fus wake_late_max=%.1fus tokens_increasing=%d occluded=%d "
               "bridge_mean=%.1fus bridge_stddev=%.1fus dxgi_present_count=%u host_loaded=%d",
               n, interval_us, mean, sqrt(var), mn, sorted_p50, p95, p99, mx, late,
               (unsigned long long)(st.missed_intervals - st0.missed_intervals), wmean, wmax, mono, occluded,
               st.present_interval_mean_us, st.present_interval_stddev_us, st.dxgi_present_count, loaded);
        if (S->jl) {
            fprintf(S->jl, "{\"tag\":"); json_str(S->jl, S->tag);
            fprintf(S->jl, ",\"adapter\":\"%s\",\"pacing\":\"%s\",\"frames\":%u,\"interval_us\":%u,\"mean_us\":%.2f,\"stddev_us\":%.2f,"
                    "\"min_us\":%.2f,\"p50_us\":%.2f,\"p95_us\":%.2f,\"p99_us\":%.2f,\"max_us\":%.2f,\"over_1_5x\":%u,\"missed_intervals\":%llu,"
                    "\"wake_late_mean_us\":%.2f,\"wake_late_max_us\":%.2f,\"host_loaded\":%d}\n",
                    S->adapter_tag, name, n, interval_us, mean, sqrt(var), mn, sorted_p50, p95, p99, mx, late,
                    (unsigned long long)(st.missed_intervals - st0.missed_intervals), wmean, wmax, loaded);
        }
    } else {
        finish(S, name, 0, "wait/present failed at frame %u", i);
    }
    pxb_set_frame_interval(b, 0);
    free(d); free(wake);
}

static void t_pacing_headless(suite* S)
{
    srcimg s;
    pxb* b;
    make_source(&S->g, &s, DXGI_FORMAT_R16G16B16A16_FLOAT, 640, 360, 51, NULL, 0, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    b = mk_bridge(S, 640, 360, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS, NULL, 3, NULL);
    t_pacing(S, b, &s, "pacing.headless.16667us", 16667, 0.05, 2.0);
    pxb_destroy(b);
    free_source(&s);
}

/* Typed frame events: two types sharing one epoch at the same offset must
 * return the same scheduled QPC, hold independent pending slots and tokens,
 * and keep their tokens across interval reconfiguration. */
static void t_pacing_typed(suite* S)
{
    pxb* b = mk_bridge(S, 64, 64, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS, NULL, 2, NULL);
    uint64_t tok0 = 0, tok2 = 0, ptok0, ptok2;
    pxb_frame_statistics st2, st0;
    HRESULT hr;
    int ok;
    if (!b) { finish(S, "pacing.typed", 0, "pxb_create failed"); return; }

    pxb_set_frame_interval(b, 1000000);
    hr = pxb_schedule_frame_event_type(b, 0, 1000);
    if (hr == S_OK) hr = pxb_schedule_frame_event_type(b, 2, 1000);
    if (hr != S_OK) { finish(S, "pacing.typed", 0, "schedule hr=0x%08lX", (unsigned long)hr); pxb_destroy(b); return; }

    hr = pxb_wait_frame_event_type(b, 2, 250, &tok2);
    get_stats(b, &st2);
    ok = (hr == S_OK) && tok2 != 0;
    hr = pxb_wait_frame_event_type(b, 0, 0, &tok0);
    get_stats(b, &st0);
    ok = ok && (hr == S_OK) && tok0 != 0 &&
         st2.last_frame_event_qpc == st0.last_frame_event_qpc;
    ok = ok && pxb_wait_frame_event_type(b, 0, 0, &tok0) == PXB_S_TIMEOUT;
    ok = ok && pxb_wait_frame_event_type(b, 2, 0, &tok2) == PXB_S_TIMEOUT;
    finish(S, "pacing.typed", ok,
           "tok0=%llu tok2=%llu qpc0=%lld qpc2=%lld",
           (unsigned long long)tok0, (unsigned long long)tok2,
           (long long)st0.last_frame_event_qpc, (long long)st2.last_frame_event_qpc);

    ptok0 = tok0; ptok2 = tok2;
    hr = pxb_wait_frame_event(b, 1500, &tok0);
    get_stats(b, &st0);
    ok = (hr == S_OK) && tok0 > ptok0;
    hr = pxb_wait_frame_event_type(b, 2, 0, &tok2);
    {
        pxb_frame_statistics next;
        get_stats(b, &next);
        ok = ok && (hr == S_OK) && tok2 > ptok2 &&
             next.last_frame_event_qpc == st0.last_frame_event_qpc &&
             next.last_frame_event_qpc > st2.last_frame_event_qpc;
    }
    finish(S, "pacing.typed.next_period", ok, "tok0=%llu tok2=%llu",
           (unsigned long long)tok0, (unsigned long long)tok2);

    /* Reconfigure and schedule in the opposite order; tokens must keep
     * growing (per-type tokens survive set_frame_interval). */
    ptok0 = tok0; ptok2 = tok2;
    pxb_set_frame_interval(b, 1000000);
    hr = pxb_schedule_frame_event_type(b, 2, 1000);
    if (hr == S_OK) hr = pxb_schedule_frame_event_type(b, 0, 1000);
    ok = (hr == S_OK);
    hr = pxb_wait_frame_event_type(b, 2, 250, &tok2);
    ok = ok && (hr == S_OK) && tok2 > ptok2;
    hr = pxb_wait_frame_event_type(b, 0, 0, &tok0);
    ok = ok && (hr == S_OK) && tok0 > ptok0;
    finish(S, "pacing.typed.reversed", ok,
           "tok0=%llu->%llu tok2=%llu->%llu",
           (unsigned long long)ptok0, (unsigned long long)tok0,
           (unsigned long long)ptok2, (unsigned long long)tok2);

    pxb_set_frame_interval(b, 0);
    pxb_destroy(b);
}

/* ------------------------------------------------------------------ */
/* windowed tests                                                      */
/* ------------------------------------------------------------------ */
static void pump(DWORD ms)
{
    DWORD t0 = GetTickCount();
    do {
        MSG m;
        while (PeekMessageW(&m, NULL, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); }
        Sleep(1);
    } while (GetTickCount() - t0 < ms);
}

static int set_client_size(HWND hwnd, int w, int h)
{
    RECT r = { 0, 0, w, h }, c;
    AdjustWindowRect(&r, (DWORD)GetWindowLongW(hwnd, GWL_STYLE), FALSE);
    SetWindowPos(hwnd, NULL, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    pump(100);
    GetClientRect(hwnd, &c);
    return c.right == w && c.bottom == h;
}

static int accept_present(HRESULT hr) { return hr == S_OK || hr == DXGI_STATUS_OCCLUDED; }

static void t_windowed(suite* S, int with_pacing)
{
    const uint32_t W = 320, H = 240;
    size_t j;
    char detail[700];
    srcimg s[4], hdr;
    clear_rect cl[2];
    for (j = 0; j < 4; ++j) {
        std_clears(cl, W, H, TGT_FMTS[j] == DXGI_FORMAT_R16G16B16A16_FLOAT);
        make_source(&S->g, &s[j], TGT_FMTS[j], W, H, (uint32_t)(60 + j), cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    }
    make_source(&S->g, &hdr, DXGI_FORMAT_R16G16B16A16_FLOAT, W / 2, H / 2, 70, NULL, 0, D3D12_RESOURCE_STATE_COMMON);

    /* W1: each swap-chain format, own window, same-format copy (exact) + FP16 overlay blit */
    for (j = 0; j < 4; ++j) {
        char name[128];
        HRESULT hr;
        pxb* b = mk_bridge(S, W, H, TGT_FMTS[j], PXB_DESC_ENABLE_READBACK, NULL, 3, &hr);
        pxb_plane p = mkplane(&s[j], 0, 0, 0, 0, 0, 0, 0, 0, 0);
        ref_plane r = mkref(&s[j], 0, 0, (int32_t)W, (int32_t)H, 0, 0, (int32_t)W, (int32_t)H, 0);
        int ok;
        snprintf(name, sizeof name, "window.swapchain.%s.copy", fmt_name(TGT_FMTS[j]));
        if (!b) { finish(S, name, 0, "create hr=0x%08lX", (unsigned long)hr); continue; }
        pump(50);
        ok = present_check(S, b, name, &p, 1, &r, 1, 0, 0, detail, sizeof detail, 1, 0);
        finish(S, name, ok, "%s", detail);
        {
            pxb_plane q[2];
            ref_plane rr[2];
            int lsb; double fl;
            q[0] = p; rr[0] = r;
            q[1] = mkplane(&hdr, 0, 0, 0, 0, 40, 30, 200, 150, 0);
            rr[1] = mkref(&hdr, 0, 0, (int32_t)W / 2, (int32_t)H / 2, 40, 30, 200, 150, 0);
            tolerance_for(TF_RGBA16F, tfam(TGT_FMTS[j]), &lsb, &fl);
            snprintf(name, sizeof name, "window.swapchain.%s.fp16_overlay", fmt_name(TGT_FMTS[j]));
            /* FP16 swap chain: the FP16 overlay is same-family 1:1 -> copy as well */
            ok = present_check(S, b, name, q, 2, rr, 2, lsb, fl, detail, sizeof detail,
                               TGT_FMTS[j] == DXGI_FORMAT_R16G16B16A16_FLOAT ? 2 : 1,
                               TGT_FMTS[j] == DXGI_FORMAT_R16G16B16A16_FLOAT ? 0 : 1);
            finish(S, name, ok, "%s", detail);
        }
        {
            snprintf(name, sizeof name, "window.swapchain.%s.blank", fmt_name(TGT_FMTS[j]));
            ok = present_check(S, b, name, NULL, 0, NULL, 0, 0, 0, detail, sizeof detail, 0, 0);
            finish(S, name, ok, "%s", detail);
        }
        pxb_destroy(b);
    }

    /* W2: resize (own window) -> ResizeBuffers + letterbox mapping */
    {
        HRESULT hr;
        pxb* b = mk_bridge(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_ENABLE_READBACK, NULL, 2, &hr);
        pxb_plane p = mkplane(&s[0], 0, 0, 0, 0, 0, 0, 0, 0, 0);
        pxb_frame_statistics st;
        int ok = 0, sized;
        pump(50);
        pxb_present_planes(b, 1, &p, 0);
        sized = set_client_size(pxb_get_hwnd(b), (int)W * 2, (int)H * 2 + 40);
        if (sized) {
            ref_plane r = mkref(&s[0], 0, 0, (int32_t)W, (int32_t)H, 0, 20, (int32_t)W * 2, 20 + (int32_t)H * 2, 0);
            ok = present_check(S, b, "window.resize.letterbox", &p, 1, &r, 1, 0, 0, detail, sizeof detail, 0, 1);
            get_stats(b, &st);
            if (st.resize_count != 1 || st.target_width != W * 2 || st.target_height != H * 2 + 40) ok = 0;
            finish(S, "window.resize.letterbox", ok, "%s resize_count=%llu target=%ux%u", detail,
                   (unsigned long long)st.resize_count, st.target_width, st.target_height);
        } else finish(S, "window.resize.letterbox", 0, "could not size client area");

        /* W3: minimise -> PXB_S_OCCLUDED, restore -> S_OK */
        ShowWindow(pxb_get_hwnd(b), SW_MINIMIZE);
        pump(150);
        hr = pxb_present_planes(b, 1, &p, 0);
        ShowWindow(pxb_get_hwnd(b), SW_RESTORE);
        pump(150);
        {
            HRESULT hr2 = pxb_present_planes(b, 1, &p, 0);
            finish(S, "window.minimise.occluded", hr == PXB_S_OCCLUDED && accept_present(hr2),
                   "minimised hr=0x%08lX restored hr=0x%08lX", (unsigned long)hr, (unsigned long)hr2);
        }
        /* W4: user closes the window -> PXB_E_WINDOW_CLOSED */
        PostMessageW(pxb_get_hwnd(b), WM_CLOSE, 0, 0);
        pump(100);
        S->log.quiet = 1; S->log.errors = 0;
        hr = pxb_present_planes(b, 1, &p, 0);
        S->log.quiet = 0;
        finish(S, "window.close.reported", hr == PXB_E_WINDOW_CLOSED && S->log.errors > 0, "hr=0x%08lX", (unsigned long)hr);
        pxb_destroy(b);
    }

    /* W5: caller-owned HWND (pumped by the caller thread) */
    {
        WNDCLASSW wc;
        HWND hwnd;
        RECT r = { 0, 0, (LONG)W, (LONG)H };
        HRESULT hr;
        memset(&wc, 0, sizeof wc);
        wc.lpfnWndProc = DefWindowProcW; wc.hInstance = GetModuleHandleW(NULL); wc.lpszClassName = L"pxbTestCallerWindow";
        RegisterClassW(&wc);
        AdjustWindowRect(&r, WS_OVERLAPPEDWINDOW, FALSE);
        hwnd = CreateWindowW(wc.lpszClassName, L"pxb caller window", WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                             60, 60, r.right - r.left, r.bottom - r.top, NULL, NULL, wc.hInstance, NULL);
        pump(50);
        {
            pxb* b = mk_bridge(S, W, H, DXGI_FORMAT_B8G8R8A8_UNORM, PXB_DESC_ENABLE_READBACK, hwnd, 3, &hr);
            pxb_plane p = mkplane(&s[0], 0, 0, 0, 0, 0, 0, 0, 0, 0);   /* RGBA8 into BGRA8 swap chain -> blit, exact */
            ref_plane rr = mkref(&s[0], 0, 0, (int32_t)W, (int32_t)H, 0, 0, (int32_t)W, (int32_t)H, 0);
            int ok;
            if (!b) finish(S, "window.caller_hwnd.present", 0, "create hr=0x%08lX", (unsigned long)hr);
            else {
                ok = present_check(S, b, "window.caller_hwnd.present", &p, 1, &rr, 1, 0, 0, detail, sizeof detail, 0, 1);
                finish(S, "window.caller_hwnd.present", ok, "%s", detail);
                if (set_client_size(hwnd, (int)W * 3 + 30, (int)H * 3)) {
                    rr = mkref(&s[0], 0, 0, (int32_t)W, (int32_t)H, 15, 0, 15 + (int32_t)W * 3, (int32_t)H * 3, 0);
                    ok = present_check(S, b, "window.caller_hwnd.resize", &p, 1, &rr, 1, 0, 0, detail, sizeof detail, 0, 1);
                    finish(S, "window.caller_hwnd.resize", ok, "%s", detail);
                } else finish(S, "window.caller_hwnd.resize", 0, "could not size client area");
                pxb_destroy(b);
            }
        }
        DestroyWindow(hwnd);
        pump(20);
    }

    /* W6: windowed frame pacing */
    if (with_pacing) {
        HRESULT hr;
        pxb* b = mk_bridge(S, W * 2, H * 2, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_ALLOW_TEARING, NULL, 3, &hr);
        if (b) { pump(50); t_pacing(S, b, &hdr, "pacing.window.novsync.16667us", 16667, 0.75, 5.0); pxb_destroy(b); }
        else finish(S, "pacing.window.novsync.16667us", 0, "create hr=0x%08lX", (unsigned long)hr);
        b = mk_bridge(S, W * 2, H * 2, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_VSYNC, NULL, 3, &hr);
        if (b) { pump(50); t_pacing(S, b, &hdr, "pacing.window.vsync.16667us", 16667, 0.75, 5.0); pxb_destroy(b); }
        else finish(S, "pacing.window.vsync.16667us", 0, "create hr=0x%08lX", (unsigned long)hr);
    }
    for (j = 0; j < 4; ++j) free_source(&s[j]);
    free_source(&hdr);
}

/* ------------------------------------------------------------------ */
/* diagnostics: receipts, trace, window pump, DRED                     */
/* ------------------------------------------------------------------ */
static void make_black_source(gfx* g, srcimg* s, uint32_t w, uint32_t h)
{
    clear_rect c;
    memset(&c, 0, sizeof c);
    c.r.left = 0; c.r.top = 0; c.r.right = (LONG)w; c.r.bottom = (LONG)h;
    c.c.v[0] = c.c.v[1] = c.c.v[2] = 0; c.c.v[3] = 1;
    make_source(g, s, DXGI_FORMAT_R8G8B8A8_UNORM, w, h, 91, &c, 1,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
}

static int png_signature_ok(const char* path)
{
    static const uint8_t sig[8] = { 137, 80, 78, 71, 13, 10, 26, 10 };
    uint8_t got[8];
    FILE* f = fopen(path, "rb");
    int ok;
    if (!f) return 0;
    ok = fread(got, 1, 8, f) == 8 && memcmp(got, sig, 8) == 0;
    fclose(f);
    return ok;
}

static int count_substr(const char* text, const char* needle)
{
    int n = 0;
    const char* p;
    if (!text || !needle || !*needle) return 0;
    for (p = text; (p = strstr(p, needle)) != NULL; ++p) n++;
    return n;
}

static void narrow_path(const wchar_t* wide, char* out, size_t cap)
{
    WideCharToMultiByte(CP_UTF8, 0, wide, -1, out, (int)cap, NULL, NULL);
}

typedef struct destroy_job { pxb* b; } destroy_job;
static DWORD WINAPI destroy_job_thread(LPVOID p)
{
    pxb_destroy(((destroy_job*)p)->b);
    return 0;
}

static void t_diag_receipts(suite* S)
{
    const uint32_t W = 64, H = 48;
    srcimg pat, blk;
    clear_rect cl[2];
    wchar_t dir[260];
    char dir8[MAX_PATH + 320], detail[1200] = "";
    pxb* b;
    pxb_plane pp, pb, ps;
    pxb_frame_receipt r, r2;
    pxb_frame_info info;
    uint8_t h[32];
    char hash_hex[65], png8[MAX_PATH + 320];
    char* jsonl;
    HRESULT hr;
    int ok = 1, pngs, lines;

    std_clears(cl, W, H, 0);
    make_source(&S->g, &pat, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 101, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_black_source(&S->g, &blk, W, H);
    receipt_dir_for(S, "basic", dir, sizeof dir / sizeof dir[0]);
    narrow_path(dir, dir8, sizeof dir8);
    b = mk_bridge_ex(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM,
                     PXB_DESC_HEADLESS | PXB_DESC_ENABLE_RECEIPTS, NULL, 2, dir, 0, NULL, NULL, &hr);
    if (!b) { finish(S, "diag.receipt.basic", 0, "create hr=0x%08lX", (unsigned long)hr); return; }

    pp = mkplane(&pat, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pb = mkplane(&blk, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    memset(&r, 0, sizeof r); r.struct_size = sizeof r;

    /* frame 1: blank present -> black negative control */
    hr = pxb_present_planes(b, 0, NULL, 0);
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r))) ok = 0;
    if (r.frame_index != 1 || r.nonblack_pixels != 0 || r.nonblack_ratio != 0.0 || r.png_written != 0) ok = 0;
    pngs = count_files(dir8, "frame-*.png");

    /* frame 2: first non-black -> automatic PNG */
    hr = pxb_present_planes(b, 1, &pp, 0);
    memset(&r2, 0, sizeof r2); r2.struct_size = sizeof r2;
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r2))) ok = 0;
    if (FAILED(pxb_get_last_frame_hash(b, h, &info)) || memcmp(h, r2.sha256, 32) != 0) ok = 0;
    if (r2.frame_index != 2 || r2.plane_count != 1 || r2.planes[0].path != PXB_PLANE_PATH_COPY ||
        r2.planes[0].src_format != DXGI_FORMAT_R8G8B8A8_UNORM ||
        r2.planes[0].src_rect.right != (int32_t)W || r2.planes[0].dst_rect.bottom != (int32_t)H) ok = 0;
    if (r2.nonblack_ratio <= 0.0 || r2.nonblack_pixels == 0 || r2.png_written != 1) ok = 0;
    if (pngs != 0) ok = 0;
    narrow_path(r2.png_path, png8, sizeof png8);
    if (!png_signature_ok(png8)) ok = 0;
    if (count_files(dir8, "frame-*.png") != 1) ok = 0;

    /* frame 3: fully black source -> ratio 0 and no extra PNG */
    hr = pxb_present_planes(b, 1, &pb, 0);
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r))) ok = 0;
    if (r.nonblack_pixels != 0 || r.png_written != 0) ok = 0;
    if (count_files(dir8, "frame-*.png") != 1) ok = 0;

    /* frame 4: scaled plane -> blit path with resolved rects */
    ps = mkplane(&pat, 0, 0, 0, 0, 0, 0, W / 2, H / 2, 0);
    hr = pxb_present_planes(b, 1, &ps, 0);
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r))) ok = 0;
    if (r.planes[0].path != PXB_PLANE_PATH_BLIT ||
        r.planes[0].dst_rect.right != (int32_t)(W / 2) ||
        r.planes[0].dst_rect.bottom != (int32_t)(H / 2)) ok = 0;

    /* frame 5: copy again; explicit rects are recorded resolved */
    hr = pxb_present_planes(b, 1, &pp, 0);
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r))) ok = 0;
    if (r.frame_index != 5 || r.planes[0].path != PXB_PLANE_PATH_COPY) ok = 0;
    if (pxb_get_frame_counter(b) != 5) ok = 0;
    { pxb_frame_receipt bad; memset(&bad, 0, sizeof bad); bad.struct_size = 4;
      if (pxb_get_last_frame_receipt(b, &bad) != E_INVALIDARG) ok = 0; }

    hex32(r2.sha256, hash_hex);
    {
        char jpath[1024];
        snprintf(jpath, sizeof jpath, "%s\\receipts.jsonl", dir8);
        jsonl = slurp(jpath);
        lines = line_count(jsonl);
        if (!jsonl || lines != 5 || !strstr(jsonl, "\"frame\":2") || !strstr(jsonl, hash_hex)) ok = 0;
        free(jsonl);
    }
    snprintf(detail, sizeof detail,
             "frames=%llu pngs=%d ratio2=%.4f hash2=%s png2=%s lines=%d",
             (unsigned long long)pxb_get_frame_counter(b), count_files(dir8, "frame-*.png"),
             r2.nonblack_ratio, hash_hex, png8, lines);
    finish(S, "diag.receipt.basic", ok, "%s", detail);
    pxb_destroy(b);
    free_source(&pat);
    free_source(&blk);
}

static void t_diag_receipts_every(suite* S)
{
    const uint32_t W = 32, H = 24;
    srcimg pat, blk;
    clear_rect cl[2];
    wchar_t dir[260];
    char dir8[MAX_PATH + 320], jpath[1024], detail[800];
    pxb* b;
    pxb_plane pp, pb;
    pxb_frame_receipt r;
    char* jsonl;
    HRESULT hr;
    int ok = 1, i, got[6] = { 0 }, lines, empty_png;
    static const int expect[6] = { 1, 1, 0, 1, 0, 1 };

    std_clears(cl, W, H, 0);
    make_source(&S->g, &pat, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 102, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_black_source(&S->g, &blk, W, H);
    receipt_dir_for(S, "every2", dir, sizeof dir / sizeof dir[0]);
    narrow_path(dir, dir8, sizeof dir8);
    b = mk_bridge_ex(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM,
                     PXB_DESC_HEADLESS | PXB_DESC_ENABLE_RECEIPTS, NULL, 2, dir, 2, NULL, NULL, &hr);
    if (!b) { finish(S, "diag.receipt.every_n", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    pp = mkplane(&pat, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pb = mkplane(&blk, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    for (i = 0; i < 6; ++i) {
        hr = pxb_present_planes(b, 1, &pp, 0);
        memset(&r, 0, sizeof r); r.struct_size = sizeof r;
        if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r)) || r.png_written != expect[i]) ok = 0;
        got[i] = r.png_written;
    }
    if (count_files(dir8, "frame-*.png") != 4) ok = 0;
    for (i = 0; i < 2; ++i) {
        hr = pxb_present_planes(b, 1, &pb, 0);
        memset(&r, 0, sizeof r); r.struct_size = sizeof r;
        if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r)) || r.png_written != 0) ok = 0;
    }
    if (count_files(dir8, "frame-*.png") != 4) ok = 0;
    snprintf(jpath, sizeof jpath, "%s\\receipts.jsonl", dir8);
    jsonl = slurp(jpath);
    lines = line_count(jsonl);
    empty_png = count_substr(jsonl, "\"png\":\"\"");
    if (!jsonl || lines != 8 || empty_png != 4) ok = 0;
    snprintf(detail, sizeof detail, "png_written=%d%d%d%d%d%d files=%d lines=%d empty_png=%d",
             got[0], got[1], got[2], got[3], got[4], got[5],
             count_files(dir8, "frame-*.png"), lines, empty_png);
    finish(S, "diag.receipt.every_n", ok, "%s", detail);
    free(jsonl);
    pxb_destroy(b);
    free_source(&pat);
    free_source(&blk);
}

static void t_diag_black_negative(suite* S)
{
    const uint32_t W = 48, H = 32;
    srcimg blk, pat;
    clear_rect cl[2];
    wchar_t dir[260];
    char dir8[MAX_PATH + 320], detail[800];
    pxb* b;
    pxb_plane pb, pp;
    pxb_frame_receipt r;
    HRESULT hr;
    int ok = 1, i;

    std_clears(cl, W, H, 0);
    make_source(&S->g, &pat, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 103, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    make_black_source(&S->g, &blk, W, H);
    receipt_dir_for(S, "black", dir, sizeof dir / sizeof dir[0]);
    narrow_path(dir, dir8, sizeof dir8);
    b = mk_bridge_ex(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM,
                     PXB_DESC_HEADLESS | PXB_DESC_ENABLE_RECEIPTS, NULL, 2, dir, 1, NULL, NULL, &hr);
    if (!b) { finish(S, "diag.receipt.black_negative", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    pb = mkplane(&blk, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    pp = mkplane(&pat, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    for (i = 0; i < 3; ++i) {
        hr = pxb_present_planes(b, 1, &pb, 0);
        memset(&r, 0, sizeof r); r.struct_size = sizeof r;
        if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r)) ||
            r.nonblack_pixels != 0 || r.nonblack_ratio != 0.0 || r.png_written != 0) ok = 0;
    }
    hr = pxb_present_planes(b, 0, NULL, 0);
    memset(&r, 0, sizeof r); r.struct_size = sizeof r;
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r)) ||
        r.nonblack_pixels != 0 || r.png_written != 0) ok = 0;
    if (count_files(dir8, "frame-*.png") != 0) ok = 0;
    hr = pxb_present_planes(b, 1, &pp, 0);
    memset(&r, 0, sizeof r); r.struct_size = sizeof r;
    if (FAILED(hr) || FAILED(pxb_get_last_frame_receipt(b, &r)) ||
        r.nonblack_ratio <= 0.0 || r.png_written != 1) ok = 0;
    if (count_files(dir8, "frame-*.png") != 1) ok = 0;
    snprintf(detail, sizeof detail, "black_frames=4 pngs_before_nonblack=0 pngs_after=%d ratio=%.4f",
             count_files(dir8, "frame-*.png"), r.nonblack_ratio);
    finish(S, "diag.receipt.black_negative", ok, "%s", detail);
    pxb_destroy(b);
    free_source(&pat);
    free_source(&blk);
}

static void t_diag_trace(suite* S)
{
    const uint32_t W = 32, H = 24;
    srcimg s;
    clear_rect cl[2];
    tracecap tc;
    pxb* b;
    pxb_plane p;
    HRESULT hr;
    int ok;

    std_clears(cl, W, H, 0);
    make_source(&S->g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 104, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    tracecap_init(&tc);
    b = mk_bridge_ex(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM,
                     PXB_DESC_HEADLESS | PXB_DESC_ENABLE_READBACK, NULL, 2, NULL, 0,
                     tracecap_fn, &tc, &hr);
    if (!b) { finish(S, "diag.trace.events", 0, "create hr=0x%08lX", (unsigned long)hr); tracecap_free(&tc); return; }
    p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    hr = pxb_present_planes(b, 1, &p, PXB_PRESENT_READBACK);
    ok = SUCCEEDED(hr) && tracecap_has(&tc, "create") && tracecap_has(&tc, "present") &&
         tc.present_caller_ok && strstr(tc.present_detail, "frame=") != NULL;
    pxb_destroy(b);
    ok = ok && tracecap_has(&tc, "destroy.begin") && tracecap_has(&tc, "destroy.end");
    finish(S, "diag.trace.events", ok,
           "events=%d caller=%d present_detail=\"%s\"", tc.count, tc.present_caller_ok, tc.present_detail);
    tracecap_free(&tc);
    free_source(&s);
}

static void t_diag_dred(suite* S)
{
    pxb* b;
    pxb_dred_report rep;
    HRESULT hr, shr;
    int ok = 1;
    char detail[600];

    shr = pxb_enable_dred_settings(1, 1);
    b = mk_bridge(S, 32, 24, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS | PXB_DESC_ENABLE_DRED, NULL, 2, &hr);
    if (!b) {
        finish(S, "diag.dred.report", 0, "create hr=0x%08lX settings=0x%08lX", (unsigned long)hr, (unsigned long)shr);
        return;
    }
    memset(&rep, 0, sizeof rep);
    rep.struct_size = sizeof rep;
    hr = pxb_get_dred_report(b, &rep);
    if (hr != S_OK || rep.device_removed != 0) ok = 0;
    { pxb_dred_report bad; memset(&bad, 0, sizeof bad); bad.struct_size = 4;
      if (pxb_get_dred_report(b, &bad) != E_INVALIDARG) ok = 0; }
    snprintf(detail, sizeof detail,
             "settings=0x%08lX available=%u removed=0x%08lX page_fault_va=0x%llX breadcrumbs=%u",
             (unsigned long)shr, rep.available, (unsigned long)rep.removed_reason,
             (unsigned long long)rep.page_fault_va, rep.breadcrumb_nodes);
    finish(S, "diag.dred.report", ok, "%s", detail);
    pxb_destroy(b);

    b = mk_bridge(S, 32, 24, DXGI_FORMAT_R8G8B8A8_UNORM, PXB_DESC_HEADLESS, NULL, 2, NULL);
    memset(&rep, 0, sizeof rep);
    rep.struct_size = sizeof rep;
    hr = pxb_get_dred_report(b, &rep);
    finish(S, "diag.dred.not_enabled", hr == PXB_E_NO_DRED, "hr=0x%08lX want=0x%08lX",
           (unsigned long)hr, (unsigned long)PXB_E_NO_DRED);
    pxb_destroy(b);
}

static int run_dred_child(int warp)
{
    gfx g;
    srcimg s;
    clear_rect cl[2];
    pxb* b = NULL;
    pxb_desc d;
    pxb_plane p;
    pxb_dred_report rep;
    ID3D12Device5* d5 = NULL;
    HRESULT hr;
    int rc = 1, made = 0;

    memset(&g, 0, sizeof g);
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    if (FAILED(gfx_enable_debug(0))) return 2;
    (void)pxb_enable_dred_settings(1, 1);
    if (FAILED(gfx_create(&g, warp))) return 3;
    std_clears(cl, 32, 24, 0);
    if (!make_source(&g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, 32, 24, 107, cl, 2,
                     D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)) goto done;
    made = 1;
    memset(&d, 0, sizeof d);
    d.struct_size = sizeof d;
    d.width = 32; d.height = 24;
    d.format = DXGI_FORMAT_R8G8B8A8_UNORM;
    d.buffer_count = 2;
    d.flags = PXB_DESC_HEADLESS | PXB_DESC_ENABLE_DRED | PXB_DESC_ENABLE_READBACK;
    hr = pxb_create(g.dev, g.queue, &d, &b);
    if (FAILED(hr)) goto done;
    p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    if (FAILED(pxb_present_planes(b, 1, &p, PXB_PRESENT_READBACK))) goto done;
    if (FAILED(ID3D12Device_QueryInterface(g.dev, &IID_ID3D12Device5, (void**)&d5)) || !d5) { rc = 4; goto done; }
    ID3D12Device5_RemoveDevice(d5);
    memset(&rep, 0, sizeof rep);
    rep.struct_size = sizeof rep;
    hr = pxb_get_dred_report(b, &rep);
    printf("DRED child: available=%u removed=%u reason=0x%08lX page_fault_va=0x%llX breadcrumbs=%u\n",
           rep.available, rep.device_removed, (unsigned long)rep.removed_reason,
           (unsigned long long)rep.page_fault_va, rep.breadcrumb_nodes);
    if (SUCCEEDED(hr) && rep.device_removed && FAILED(rep.removed_reason)) rc = 0;
done:
    pxb_destroy(b);
    REL(d5);
    if (made) free_source(&s);
    gfx_destroy(&g);
    return rc;
}

static void t_diag_dred_removed(suite* S)
{
    char exe[MAX_PATH], cmd[MAX_PATH + 128];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    DWORD wr, code = 0;
    int ok;

    if (!S->g.debug_on) {
        finish(S, "diag.dred.device_removed", 1, "skipped: debug layer unavailable");
        return;
    }
    GetModuleFileNameA(NULL, exe, MAX_PATH);
    snprintf(cmd, sizeof cmd, "\"%s\" --dred-child --adapter %s", exe, S->adapter_tag);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    memset(&pi, 0, sizeof pi);
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        finish(S, "diag.dred.device_removed", 0, "CreateProcess failed %lu", (unsigned long)GetLastError());
        return;
    }
    wr = WaitForSingleObject(pi.hProcess, 30000);
    if (wr == WAIT_TIMEOUT) TerminateProcess(pi.hProcess, 1);
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    ok = wr == WAIT_OBJECT_0 && code == 0;
    finish(S, "diag.dred.device_removed", ok, "child_exit=%lu wait=%lu", (unsigned long)code, (unsigned long)wr);
}

static void t_diag_window(suite* S)
{
    const uint32_t W = 240, H = 180;
    srcimg s;
    clear_rect cl[2];
    tracecap tc;
    pxb* b;
    pxb_plane p;
    pxb_window_state ws;
    HWND hwnd;
    DWORD pid = 0, tid;
    DWORD_PTR smres = 0;
    HRESULT hr;
    int ok = 1, gone;
    char detail[1200];

    std_clears(cl, W, H, 0);
    make_source(&S->g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 105, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    tracecap_init(&tc);
    b = mk_bridge_ex(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM, 0, NULL, 3, NULL, 0,
                     tracecap_fn, &tc, &hr);
    if (!b) { finish(S, "diag.window.pump", 0, "create hr=0x%08lX", (unsigned long)hr); tracecap_free(&tc); return; }
    pump(100);
    hwnd = pxb_get_hwnd(b);
    tid = GetWindowThreadProcessId(hwnd, &pid);
    if (!hwnd || tid == GetCurrentThreadId() || pid != GetCurrentProcessId()) ok = 0;
    /* SendMessageTimeout blocks this thread until the window thread pumps. */
    if (!SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_ABORTIFHUNG, 2000, &smres)) ok = 0;
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    if (FAILED(pxb_get_window_state(b, &ws)) ||
        !(ws.flags & PXB_WINDOW_STATE_THREAD_ALIVE) || ws.message_count == 0) ok = 0;

    PostMessageW(hwnd, WM_SETFOCUS, 0, 0);
    pump(80);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (!(ws.flags & PXB_WINDOW_STATE_FOCUSED) || ws.focus_events == 0) ok = 0;
    PostMessageW(hwnd, WM_KILLFOCUS, 0, 0);
    pump(80);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (ws.flags & PXB_WINDOW_STATE_FOCUSED) ok = 0;

    p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    ShowWindow(hwnd, SW_MINIMIZE);
    pump(300);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (!(ws.flags & PXB_WINDOW_STATE_MINIMIZED) || ws.minimize_events == 0) ok = 0;
    hr = pxb_present_planes(b, 1, &p, 0);
    if (hr != PXB_S_OCCLUDED) ok = 0;
    ShowWindow(hwnd, SW_RESTORE);
    pump(300);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (ws.flags & PXB_WINDOW_STATE_MINIMIZED) ok = 0;
    hr = pxb_present_planes(b, 1, &p, 0);
    if (!accept_present(hr)) ok = 0;

    PostMessageW(hwnd, WM_POWERBROADCAST, PBT_APMSUSPEND, 0);
    pump(100);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (!(ws.flags & PXB_WINDOW_STATE_SUSPENDED) || ws.suspend_events == 0) ok = 0;
    hr = pxb_present_planes(b, 1, &p, 0);
    if (hr != PXB_S_OCCLUDED) ok = 0;
    PostMessageW(hwnd, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC, 0);
    pump(100);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (ws.flags & PXB_WINDOW_STATE_SUSPENDED) ok = 0;
    if (ws.resume_events == 0) ok = 0;
    hr = pxb_present_planes(b, 1, &p, 0);
    if (!accept_present(hr)) ok = 0;

    if (!tracecap_has(&tc, "window.thread.start") || !tracecap_has(&tc, "window.focus") ||
        !tracecap_has(&tc, "window.minimize") || !tracecap_has(&tc, "window.suspend") ||
        !tracecap_has(&tc, "window.resume")) ok = 0;
    snprintf(detail, sizeof detail,
             "hwnd=%p window_tid=%lu current_tid=%lu send_timeout=%llu state=0x%X msgs=%u focus=%u min=%u susp=%u resume=%u",
             (void*)hwnd, (unsigned long)tid, (unsigned long)GetCurrentThreadId(),
             (unsigned long long)smres, ws.flags, ws.message_count, ws.focus_events,
             ws.minimize_events, ws.suspend_events, ws.resume_events);
    pxb_destroy(b);
    gone = !IsWindow(hwnd);
    ok = ok && gone && tracecap_has(&tc, "window.thread.exit");
    finish(S, "diag.window.pump", ok, "%s destroyed=%d", detail, gone);
    tracecap_free(&tc);
    free_source(&s);
}

static void t_diag_window_shutdown(suite* S)
{
    const uint32_t W = 200, H = 150;
    srcimg s;
    clear_rect cl[2];
    pxb* b;
    pxb_plane p;
    pxb_window_state ws;
    HWND hwnd;
    HRESULT hr;
    destroy_job job;
    HANDLE th;
    ULONGLONG t0, elapsed;
    int ok = 1, gone;

    std_clears(cl, W, H, 0);
    make_source(&S->g, &s, DXGI_FORMAT_R8G8B8A8_UNORM, W, H, 106, cl, 2, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    b = mk_bridge(S, W, H, DXGI_FORMAT_R8G8B8A8_UNORM, 0, NULL, 2, &hr);
    if (!b) { finish(S, "diag.window.shutdown", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    pump(100);
    hwnd = pxb_get_hwnd(b);
    p = mkplane(&s, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    if (!accept_present(pxb_present_planes(b, 1, &p, 0))) ok = 0;

    /* WM_ENDSESSION is a clean-shutdown request: close flag + no more presents. */
    PostMessageW(hwnd, WM_ENDSESSION, TRUE, 0);
    pump(120);
    memset(&ws, 0, sizeof ws); ws.struct_size = sizeof ws;
    pxb_get_window_state(b, &ws);
    if (!(ws.flags & PXB_WINDOW_STATE_CLOSE_REQUESTED)) ok = 0;
    if (pxb_present_planes(b, 1, &p, 0) != PXB_E_WINDOW_CLOSED) ok = 0;

    /* Destroy from a different thread than the creator. */
    job.b = b;
    t0 = GetTickCount64();
    th = CreateThread(NULL, 0, destroy_job_thread, &job, 0, NULL);
    if (!th) ok = 0;
    else {
        if (WaitForSingleObject(th, 15000) != WAIT_OBJECT_0) ok = 0;
        CloseHandle(th);
    }
    elapsed = GetTickCount64() - t0;
    gone = !IsWindow(hwnd);
    ok = ok && gone && elapsed < 10000;
    finish(S, "diag.window.shutdown", ok,
           "close_flag=%d destroyed=%d elapsed_ms=%llu",
           (ws.flags & PXB_WINDOW_STATE_CLOSE_REQUESTED) != 0, gone, (unsigned long long)elapsed);
    free_source(&s);
}


int main(int argc, char** argv)
{
    const char* which = "all";
    const char* out = ".";
    const char* tag = "mingw";
    int gbv = 0, window = 1, allow_no_debug = 0, dred_child = 0, i, total_fail = 0, total_pass = 0;
    uint32_t frames = 150;
    char path[MAX_PATH];
    FILE* jl;
    FILE* dbg;
    DEVMODEW dm;
    HRESULT hr;

    for (i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--adapter") && i + 1 < argc) which = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out = argv[++i];
        else if (!strcmp(argv[i], "--tag") && i + 1 < argc) tag = argv[++i];
        else if (!strcmp(argv[i], "--frames") && i + 1 < argc) frames = (uint32_t)atoi(argv[++i]);
        else if (!strcmp(argv[i], "--gbv")) gbv = 1;
        else if (!strcmp(argv[i], "--no-window")) window = 0;
        else if (!strcmp(argv[i], "--allow-no-debug")) allow_no_debug = 1;
        else if (!strcmp(argv[i], "--dred-child")) dred_child = 1;
        else { printf("unknown arg %s\n", argv[i]); return 2; }
    }
    if (dred_child) return run_dred_child(!strcmp(which, "warp"));
    if (frames < 120) frames = 120;
    SetProcessDPIAware();
    CreateDirectoryA(out, NULL);
    hr = gfx_enable_debug(gbv);
    if (FAILED(hr) && allow_no_debug) {
        printf("WARNING: D3D12 debug layer unavailable (hr=0x%08lX); continuing because --allow-no-debug was given.\n"
               "         Install the 'Graphics Tools' optional feature (needs admin) to enable it.\n", (unsigned long)hr);
    } else if (FAILED(hr)) {
        printf("FATAL: D3D12 debug layer unavailable (hr=0x%08lX). The D3D12 SDK layers need the Windows\n"
               "       'Graphics Tools' optional feature (System32\\DXGIDebug.dll); install it or pass --allow-no-debug.\n",
               (unsigned long)hr);
        return 3;
    }
    snprintf(path, sizeof path, "%s\\results-%s.jsonl", out, tag);
    jl = fopen(path, "w");
    snprintf(path, sizeof path, "%s\\debuglog-%s.txt", out, tag);
    dbg = fopen(path, "w");
    memset(&dm, 0, sizeof dm); dm.dmSize = sizeof dm;
    EnumDisplaySettingsW(NULL, ENUM_CURRENT_SETTINGS, &dm);
    printf("presentx-bridge tests  tag=%s  debug_layer=%s gbv=%d  display=%lux%lu@%luHz\n", tag,
           g_debug_enabled ? "on" : "UNAVAILABLE", g_gbv_enabled,
           dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency);

    for (i = 0; i < 2; ++i) {
        suite S;
        int warp = i == 1;
        if (warp && !strcmp(which, "hw")) continue;
        if (!warp && !strcmp(which, "warp")) continue;
        memset(&S, 0, sizeof S);
        S.adapter_tag = warp ? "warp" : "hw";
        S.jl = jl; S.dbg = dbg;
        S.log.mirror = dbg;
        S.log.quiet = 1;
        S.pacing_frames = frames;
        snprintf(S.outdir, sizeof S.outdir, "%s", out);
        snprintf(S.tag, sizeof S.tag, "%s", tag);
        hr = gfx_create(&S.g, warp);
        if (FAILED(hr)) {
            printf("adapter %s: device creation failed hr=0x%08lX\n", S.adapter_tag, (unsigned long)hr);
            total_fail++;
            gfx_destroy(&S.g);
            continue;
        }
        printf("== adapter %s: %s (debug layer %s, GBV %s)\n", S.adapter_tag, S.g.adapter_name,
               S.g.debug_on ? "ACTIVE" : "MISSING", S.g.gbv_on ? "on" : "off");
        if (dbg) fprintf(dbg, "== adapter %s: %s\n", S.adapter_tag, S.g.adapter_name);
        S.log.quiet = 1;
        if (S.g.debug_on || !allow_no_debug)
            finish(&S, "env.debug_layer_active", S.g.debug_on, "ID3D12InfoQueue %s; display %lux%lu@%luHz",
               S.g.debug_on ? "available" : "missing", dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency);
        t_format_matrix(&S);
        t_rects(&S);
        t_multiplane(&S);
        t_blank(&S);
        t_hash(&S);
        t_large(&S);
        t_many_frames(&S);
        t_negative(&S);
        t_pacing_headless(&S);
        t_pacing_typed(&S);
        t_diag_receipts(&S);
        t_diag_receipts_every(&S);
        t_diag_black_negative(&S);
        t_diag_trace(&S);
        t_diag_dred(&S);
        t_diag_dred_removed(&S);
        if (window) {
            t_windowed(&S, 1);
            t_diag_window(&S);
            t_diag_window_shutdown(&S);
        }
        printf("== adapter %s: %d passed, %d failed (debug-layer errors %d, warnings %d)\n", S.adapter_tag, S.pass, S.fail,
               S.g.dbg_errors_total, S.g.dbg_warnings_total);
        if (jl) {
            fprintf(jl, "{\"tag\":"); json_str(jl, tag);
            fprintf(jl, ",\"adapter\":\"%s\",\"summary\":true,\"adapter_name\":", S.adapter_tag); json_str(jl, S.g.adapter_name);
            fprintf(jl, ",\"passed\":%d,\"failed\":%d,\"debug_layer_errors\":%d,\"debug_layer_warnings\":%d,\"gbv\":%d}\n",
                    S.pass, S.fail, S.g.dbg_errors_total, S.g.dbg_warnings_total, S.g.gbv_on);
        }
        total_pass += S.pass; total_fail += S.fail;
        gfx_destroy(&S.g);
    }
    printf("TOTAL: %d passed, %d failed\n", total_pass, total_fail);
    if (jl) fclose(jl);
    if (dbg) fclose(dbg);
    return total_fail ? 1 : 0;
}
