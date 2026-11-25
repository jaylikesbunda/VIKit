/*
 * pxb_common.h - shared helpers for the presentx-bridge tests and demo
 * (device + D3D12 debug layer, info-queue draining, authored source
 * producer, format encode/decode, CPU reference).  Single-TU static helpers.
 */
#ifndef PXB_COMMON_H
#define PXB_COMMON_H
#ifndef COBJMACROS
#define COBJMACROS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <initguid.h>
#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_6.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>
#include <string.h>
#include <math.h>
#include "presentx_bridge.h"

#define REL(p) do { if (p) { (p)->lpVtbl->Release(p); (p) = NULL; } } while (0)

/* ------------------------------------------------------------------ */
/* log capture                                                         */
/* ------------------------------------------------------------------ */
typedef struct logcap {
    int errors, warnings, infos;
    int quiet;
    char last[512];
    FILE* mirror;
} logcap;

static void logcap_fn(void* user, pxb_log_level lvl, HRESULT hr, const char* msg)
{
    logcap* l = (logcap*)user;
    static const char* names[] = { "debug", "info", "warn", "error" };
    if (lvl == PXB_LOG_ERROR) l->errors++;
    else if (lvl == PXB_LOG_WARN) l->warnings++;
    else l->infos++;
    snprintf(l->last, sizeof l->last, "%s", msg);
    if (!l->quiet || lvl >= PXB_LOG_WARN)
        printf("    [pxb %s] %s\n", names[lvl & 3], msg);
    if (l->mirror) fprintf(l->mirror, "[pxb %s hr=0x%08lX] %s\n", names[lvl & 3], (unsigned long)hr, msg);
    (void)hr;
}

/* ------------------------------------------------------------------ */
/* gfx context                                                         */
/* ------------------------------------------------------------------ */
typedef struct gfx {
    IDXGIFactory6* factory;
    IDXGIAdapter1* adapter;
    ID3D12Device* dev;
    ID3D12CommandQueue* queue;
    ID3D12CommandAllocator* alloc;
    ID3D12GraphicsCommandList* cl;
    ID3D12Fence* fence;
    uint64_t fence_value;
    HANDLE ev;
    ID3D12InfoQueue* iq;
    char adapter_name[128];
    int is_warp;
    int debug_on;
    int gbv_on;
    int dbg_errors_total, dbg_warnings_total;
} gfx;

static int g_debug_enabled = 0;
static int g_gbv_enabled = 0;

static HRESULT gfx_enable_debug(int gbv)
{
    ID3D12Debug* d = NULL;
    ID3D12Debug1* d1 = NULL;
    HRESULT hr = D3D12GetDebugInterface(&IID_ID3D12Debug, (void**)&d);
    if (FAILED(hr)) return hr;
    ID3D12Debug_EnableDebugLayer(d);
    g_debug_enabled = 1;
    if (gbv && SUCCEEDED(ID3D12Debug_QueryInterface(d, &IID_ID3D12Debug1, (void**)&d1))) {
        ID3D12Debug1_SetEnableGPUBasedValidation(d1, TRUE);
        g_gbv_enabled = 1;
        REL(d1);
    }
    REL(d);
    return S_OK;
}

static HRESULT gfx_create(gfx* g, int warp)
{
    HRESULT hr;
    DXGI_ADAPTER_DESC1 ad;
    memset(g, 0, sizeof *g);
    g->is_warp = warp;
    hr = CreateDXGIFactory2(0, &IID_IDXGIFactory6, (void**)&g->factory);
    if (FAILED(hr)) { printf("CreateDXGIFactory2 failed\n"); return hr; }
    if (warp) {
        hr = IDXGIFactory6_EnumWarpAdapter(g->factory, &IID_IDXGIAdapter1, (void**)&g->adapter);
        if (FAILED(hr)) return hr;
    } else {
        UINT i;
        for (i = 0;; ++i) {
            IDXGIAdapter1* a = NULL;
            if (FAILED(IDXGIFactory6_EnumAdapterByGpuPreference(g->factory, i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                                               &IID_IDXGIAdapter1, (void**)&a))) break;
            IDXGIAdapter1_GetDesc1(a, &ad);
            if (!(ad.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) { g->adapter = a; break; }
            REL(a);
        }
        if (!g->adapter) return DXGI_ERROR_NOT_FOUND;
    }
    IDXGIAdapter1_GetDesc1(g->adapter, &ad);
    WideCharToMultiByte(CP_UTF8, 0, ad.Description, -1, g->adapter_name, sizeof g->adapter_name, NULL, NULL);
    hr = D3D12CreateDevice((IUnknown*)g->adapter, D3D_FEATURE_LEVEL_11_0, &IID_ID3D12Device, (void**)&g->dev);
    if (FAILED(hr)) { printf("D3D12CreateDevice failed\n"); return hr; }
    if (SUCCEEDED(ID3D12Device_QueryInterface(g->dev, &IID_ID3D12InfoQueue, (void**)&g->iq))) {
        g->debug_on = 1;
        g->gbv_on = g_gbv_enabled;
        ID3D12InfoQueue_SetMessageCountLimit(g->iq, 4096);
        ID3D12InfoQueue_ClearStoredMessages(g->iq);
    }
    {
        D3D12_COMMAND_QUEUE_DESC qd;
        memset(&qd, 0, sizeof qd);
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        hr = ID3D12Device_CreateCommandQueue(g->dev, &qd, &IID_ID3D12CommandQueue, (void**)&g->queue);
        if (FAILED(hr)) return hr;
    }
    hr = ID3D12Device_CreateCommandAllocator(g->dev, D3D12_COMMAND_LIST_TYPE_DIRECT, &IID_ID3D12CommandAllocator, (void**)&g->alloc);
    if (FAILED(hr)) return hr;
    hr = ID3D12Device_CreateCommandList(g->dev, 0, D3D12_COMMAND_LIST_TYPE_DIRECT, g->alloc, NULL,
                                        &IID_ID3D12GraphicsCommandList, (void**)&g->cl);
    if (FAILED(hr)) return hr;
    hr = ID3D12Device_CreateFence(g->dev, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void**)&g->fence);
    if (FAILED(hr)) return hr;
    g->ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    return S_OK;
}

static void gfx_wait_idle(gfx* g)
{
    ++g->fence_value;
    ID3D12CommandQueue_Signal(g->queue, g->fence, g->fence_value);
    if (ID3D12Fence_GetCompletedValue(g->fence) < g->fence_value) {
        ID3D12Fence_SetEventOnCompletion(g->fence, g->fence_value, g->ev);
        WaitForSingleObject(g->ev, INFINITE);
    }
}

/* close + execute + wait + reset the helper command list */
static HRESULT gfx_submit(gfx* g)
{
    ID3D12CommandList* l[1];
    HRESULT hr = ID3D12GraphicsCommandList_Close(g->cl);
    if (FAILED(hr)) return hr;
    l[0] = (ID3D12CommandList*)g->cl;
    ID3D12CommandQueue_ExecuteCommandLists(g->queue, 1, l);
    gfx_wait_idle(g);
    hr = ID3D12CommandAllocator_Reset(g->alloc);
    if (FAILED(hr)) return hr;
    return ID3D12GraphicsCommandList_Reset(g->cl, g->alloc, NULL);
}

/* Drain the debug-layer info queue. Returns the number of ERROR/CORRUPTION messages. */
static int gfx_drain(gfx* g, const char* where, FILE* mirror)
{
    UINT64 n, i;
    int errs = 0;
    if (!g->iq) return 0;
    n = ID3D12InfoQueue_GetNumStoredMessages(g->iq);
    for (i = 0; i < n; ++i) {
        SIZE_T len = 0;
        D3D12_MESSAGE* m;
        ID3D12InfoQueue_GetMessage(g->iq, i, NULL, &len);
        m = (D3D12_MESSAGE*)malloc(len);
        if (!m) continue;
        if (SUCCEEDED(ID3D12InfoQueue_GetMessage(g->iq, i, m, &len))) {
            const char* sev = "info";
            if (m->Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION) { sev = "CORRUPTION"; errs++; }
            else if (m->Severity == D3D12_MESSAGE_SEVERITY_ERROR) { sev = "ERROR"; errs++; }
            else if (m->Severity == D3D12_MESSAGE_SEVERITY_WARNING) { sev = "warning"; g->dbg_warnings_total++; }
            if (m->Severity <= D3D12_MESSAGE_SEVERITY_WARNING) {
                printf("    [d3d12 %s @%s] id=%d %s\n", sev, where, (int)m->ID, m->pDescription);
                if (mirror) fprintf(mirror, "[d3d12 %s @%s] id=%d %s\n", sev, where, (int)m->ID, m->pDescription);
            }
        }
        free(m);
    }
    ID3D12InfoQueue_ClearStoredMessages(g->iq);
    g->dbg_errors_total += errs;
    return errs;
}

static void gfx_destroy(gfx* g)
{
    if (g->queue && g->fence) gfx_wait_idle(g);
    REL(g->cl); REL(g->alloc); REL(g->fence); REL(g->queue); REL(g->iq);
    REL(g->dev); REL(g->adapter); REL(g->factory);
    if (g->ev) CloseHandle(g->ev);
    g->ev = NULL;
}

/* ------------------------------------------------------------------ */
/* formats                                                             */
/* ------------------------------------------------------------------ */
typedef struct f4 { double v[4]; } f4;

enum { TF_RGBA8 = 1, TF_BGRA8, TF_RGB10A2, TF_RGBA16F };

static int tfam(DXGI_FORMAT f)
{
    switch (f) {
    case DXGI_FORMAT_R8G8B8A8_TYPELESS: case DXGI_FORMAT_R8G8B8A8_UNORM: case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB: return TF_RGBA8;
    case DXGI_FORMAT_B8G8R8A8_TYPELESS: case DXGI_FORMAT_B8G8R8A8_UNORM: case DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: return TF_BGRA8;
    case DXGI_FORMAT_R10G10B10A2_TYPELESS: case DXGI_FORMAT_R10G10B10A2_UNORM: return TF_RGB10A2;
    case DXGI_FORMAT_R16G16B16A16_TYPELESS: case DXGI_FORMAT_R16G16B16A16_FLOAT: return TF_RGBA16F;
    default: return 0;
    }
}
static DXGI_FORMAT tfam_view(int fam)
{
    return fam == TF_RGBA8 ? DXGI_FORMAT_R8G8B8A8_UNORM : fam == TF_BGRA8 ? DXGI_FORMAT_B8G8R8A8_UNORM :
           fam == TF_RGB10A2 ? DXGI_FORMAT_R10G10B10A2_UNORM : DXGI_FORMAT_R16G16B16A16_FLOAT;
}
static uint32_t tbpp(int fam) { return fam == TF_RGBA16F ? 8u : 4u; }

static const char* fmt_name(DXGI_FORMAT f)
{
    switch (f) {
    case DXGI_FORMAT_R8G8B8A8_UNORM: return "R8G8B8A8_UNORM";
    case DXGI_FORMAT_R8G8B8A8_UNORM_SRGB: return "R8G8B8A8_UNORM_SRGB";
    case DXGI_FORMAT_R8G8B8A8_TYPELESS: return "R8G8B8A8_TYPELESS";
    case DXGI_FORMAT_B8G8R8A8_UNORM: return "B8G8R8A8_UNORM";
    case DXGI_FORMAT_B8G8R8A8_UNORM_SRGB: return "B8G8R8A8_UNORM_SRGB";
    case DXGI_FORMAT_R10G10B10A2_UNORM: return "R10G10B10A2_UNORM";
    case DXGI_FORMAT_R16G16B16A16_FLOAT: return "R16G16B16A16_FLOAT";
    case DXGI_FORMAT_R32G32B32A32_FLOAT: return "R32G32B32A32_FLOAT";
    case DXGI_FORMAT_R16G16_FLOAT: return "R16G16_FLOAT";
    default: return "?";
    }
}

static uint16_t f2h(float f)
{
    union { float f; uint32_t u; } v;
    uint32_t sign, mant, exp;
    v.f = f;
    sign = (v.u >> 16) & 0x8000u;
    exp = (v.u >> 23) & 0xFF;
    mant = v.u & 0x7FFFFFu;
    if (exp == 0xFF) return (uint16_t)(sign | 0x7C00u | (mant ? 0x200u : 0));
    {
        int e = (int)exp - 127 + 15;
        if (e >= 31) return (uint16_t)(sign | 0x7C00u);
        if (e <= 0) {
            uint32_t m, shift, r, half;
            if (e < -10) return (uint16_t)sign;
            m = mant | 0x800000u;
            shift = (uint32_t)(14 - e);
            r = m >> shift;
            half = 1u << (shift - 1);
            if ((m & ((1u << shift) - 1)) > half || ((m & ((1u << shift) - 1)) == half && (r & 1))) r++;
            return (uint16_t)(sign | r);
        } else {
            uint32_t r = ((uint32_t)e << 10) | (mant >> 13);
            uint32_t low = mant & 0x1FFFu;
            if (low > 0x1000u || (low == 0x1000u && (r & 1))) r++;
            return (uint16_t)(sign | r);
        }
    }
}

static float h2f(uint16_t h)
{
    uint32_t sign = (uint32_t)(h & 0x8000u) << 16, exp = (h >> 10) & 0x1F, mant = h & 0x3FFu, u;
    union { float f; uint32_t u; } v;
    if (exp == 0) {
        if (mant == 0) u = sign;
        else {
            int e = -1;
            do { e++; mant <<= 1; } while (!(mant & 0x400u));
            u = sign | ((uint32_t)(127 - 15 - e) << 23) | ((mant & 0x3FFu) << 13);
        }
    } else if (exp == 31) u = sign | 0x7F800000u | (mant << 13);
    else u = sign | ((exp + 127 - 15) << 23) | (mant << 13);
    v.u = u;
    return v.f;
}

static double sat(double x) { return x < 0 ? 0 : (x > 1 ? 1 : x); }
static uint32_t qn(double x, uint32_t maxv) { return (uint32_t)floor(sat(x) * maxv + 0.5); }

static void encode_texel(int fam, f4 c, uint8_t* out)
{
    switch (fam) {
    case TF_RGBA8: out[0] = (uint8_t)qn(c.v[0], 255); out[1] = (uint8_t)qn(c.v[1], 255); out[2] = (uint8_t)qn(c.v[2], 255); out[3] = (uint8_t)qn(c.v[3], 255); break;
    case TF_BGRA8: out[2] = (uint8_t)qn(c.v[0], 255); out[1] = (uint8_t)qn(c.v[1], 255); out[0] = (uint8_t)qn(c.v[2], 255); out[3] = (uint8_t)qn(c.v[3], 255); break;
    case TF_RGB10A2: {
        uint32_t u = qn(c.v[0], 1023) | (qn(c.v[1], 1023) << 10) | (qn(c.v[2], 1023) << 20) | (qn(c.v[3], 3) << 30);
        memcpy(out, &u, 4); break;
    }
    case TF_RGBA16F: {
        uint16_t h[4]; int i;
        for (i = 0; i < 4; ++i) h[i] = f2h((float)c.v[i]);
        memcpy(out, h, 8); break;
    }
    default: break;
    }
}

static f4 decode_texel(int fam, const uint8_t* in)
{
    f4 c;
    switch (fam) {
    case TF_RGBA8: c.v[0] = in[0] / 255.0; c.v[1] = in[1] / 255.0; c.v[2] = in[2] / 255.0; c.v[3] = in[3] / 255.0; break;
    case TF_BGRA8: c.v[0] = in[2] / 255.0; c.v[1] = in[1] / 255.0; c.v[2] = in[0] / 255.0; c.v[3] = in[3] / 255.0; break;
    case TF_RGB10A2: {
        uint32_t u; memcpy(&u, in, 4);
        c.v[0] = (u & 1023) / 1023.0; c.v[1] = ((u >> 10) & 1023) / 1023.0; c.v[2] = ((u >> 20) & 1023) / 1023.0; c.v[3] = (u >> 30) / 3.0; break;
    }
    default: {
        uint16_t h[4]; int i; memcpy(h, in, 8);
        for (i = 0; i < 4; ++i) c.v[i] = h2f(h[i]);
        break;
    }
    }
    return c;
}

/* quantise a value to what the format stores and back */
static f4 requant(int fam, f4 c)
{
    uint8_t t[8];
    encode_texel(fam, c, t);
    return decode_texel(fam, t);
}

static double srgb_enc(double c) { c = sat(c); return c <= 0.0031308 ? c * 12.92 : 1.055 * pow(c, 1.0 / 2.4) - 0.055; }
static double srgb_dec(double c) { return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4); }

/* ------------------------------------------------------------------ */
/* authored producer                                                   */
/* ------------------------------------------------------------------ */
typedef struct srcimg {
    ID3D12Resource* res;
    DXGI_FORMAT fmt;
    int fam;
    uint32_t w, h;
    D3D12_RESOURCE_STATES state;
    f4* ref;          /* decoded texel values (what an SRV through the UNORM view reads) */
} srcimg;

/* deterministic pattern; seed varies the content; kind 1 adds out-of-range floats */
static f4 pattern_value(uint32_t x, uint32_t y, uint32_t w, uint32_t h, uint32_t seed, int hdr)
{
    f4 c;
    double fx = (x + 0.5) / w, fy = (y + 0.5) / h;
    c.v[0] = fmod(fx * 3.0 + seed * 0.137, 1.0);
    c.v[1] = (double)(((x * 7u) ^ (y * 13u) ^ seed) & 63u) / 63.0;
    c.v[2] = fy;
    c.v[3] = (double)((x + 2u * y + seed) % 7u) / 6.0;
    if (((x / 8u) + (y / 8u) + seed) % 5u == 0) { c.v[0] = 1.0; c.v[1] = 1.0; c.v[2] = 1.0; }
    if (hdr) {
        c.v[0] = c.v[0] * 1.6 - 0.2;   /* -0.2 .. 1.4 */
        c.v[1] = c.v[1] * 2.5;         /*  0   .. 2.5 */
    }
    return c;
}

/* clear rectangles drawn by the GPU on top of the uploaded pattern */
typedef struct clear_rect { D3D12_RECT r; f4 c; } clear_rect;

static void barrier1(ID3D12GraphicsCommandList* cl, ID3D12Resource* r, D3D12_RESOURCE_STATES a, D3D12_RESOURCE_STATES b)
{
    D3D12_RESOURCE_BARRIER rb;
    if (a == b) return;
    memset(&rb, 0, sizeof rb);
    rb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    rb.Transition.pResource = r;
    rb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    rb.Transition.StateBefore = a;
    rb.Transition.StateAfter = b;
    ID3D12GraphicsCommandList_ResourceBarrier(cl, 1, &rb);
}

static ID3D12Resource* make_buffer(gfx* g, D3D12_HEAP_TYPE type, uint64_t size, D3D12_RESOURCE_STATES st)
{
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC bd;
    ID3D12Resource* r = NULL;
    memset(&hp, 0, sizeof hp); hp.Type = type;
    memset(&bd, 0, sizeof bd);
    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; bd.Width = size; bd.Height = 1; bd.DepthOrArraySize = 1;
    bd.MipLevels = 1; bd.SampleDesc.Count = 1; bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    if (FAILED(ID3D12Device_CreateCommittedResource(g->dev, &hp, D3D12_HEAP_FLAG_NONE, &bd, st, NULL, &IID_ID3D12Resource, (void**)&r)))
        return NULL;
    return r;
}

/* Create a source texture with the authored pattern (upload) + GPU clears, left in final_state. */
static int make_source(gfx* g, srcimg* s, DXGI_FORMAT fmt, uint32_t w, uint32_t h, uint32_t seed,
                       const clear_rect* clears, int nclears, D3D12_RESOURCE_STATES final_state)
{
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC rd;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp;
    UINT64 total = 0;
    ID3D12Resource* up;
    uint8_t* map = NULL;
    uint32_t x, y, bpp;
    int i;
    memset(s, 0, sizeof *s);
    s->fmt = fmt; s->fam = tfam(fmt); s->w = w; s->h = h;
    bpp = tbpp(s->fam);
    memset(&hp, 0, sizeof hp); hp.Type = D3D12_HEAP_TYPE_DEFAULT;
    memset(&rd, 0, sizeof rd);
    rd.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D; rd.Width = w; rd.Height = h; rd.DepthOrArraySize = 1;
    rd.MipLevels = 1; rd.Format = fmt; rd.SampleDesc.Count = 1; rd.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    if (FAILED(ID3D12Device_CreateCommittedResource(g->dev, &hp, D3D12_HEAP_FLAG_NONE, &rd, D3D12_RESOURCE_STATE_COPY_DEST,
                                                    NULL, &IID_ID3D12Resource, (void**)&s->res))) return 0;
    ID3D12Device_GetCopyableFootprints(g->dev, &rd, 0, 1, 0, &fp, NULL, NULL, &total);
    up = make_buffer(g, D3D12_HEAP_TYPE_UPLOAD, total, D3D12_RESOURCE_STATE_GENERIC_READ);
    if (!up) return 0;
    s->ref = (f4*)malloc(sizeof(f4) * w * h);
    ID3D12Resource_Map(up, 0, NULL, (void**)&map);
    for (y = 0; y < h; ++y)
        for (x = 0; x < w; ++x) {
            f4 c = pattern_value(x, y, w, h, seed, s->fam == TF_RGBA16F);
            uint8_t* t = map + fp.Offset + (size_t)y * fp.Footprint.RowPitch + (size_t)x * bpp;
            encode_texel(s->fam, c, t);
            s->ref[y * w + x] = decode_texel(s->fam, t);
        }
    ID3D12Resource_Unmap(up, 0, NULL);
    {
        D3D12_TEXTURE_COPY_LOCATION dl, sl;
        memset(&dl, 0, sizeof dl); memset(&sl, 0, sizeof sl);
        dl.pResource = s->res; dl.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        sl.pResource = up; sl.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT; sl.PlacedFootprint = fp;
        ID3D12GraphicsCommandList_CopyTextureRegion(g->cl, &dl, 0, 0, 0, &sl, NULL);
    }
    barrier1(g->cl, s->res, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_RENDER_TARGET);
    if (nclears) {
        ID3D12DescriptorHeap* heap = NULL;
        D3D12_DESCRIPTOR_HEAP_DESC hd;
        D3D12_CPU_DESCRIPTOR_HANDLE hnd;
        D3D12_RENDER_TARGET_VIEW_DESC rv;
        memset(&hd, 0, sizeof hd); hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV; hd.NumDescriptors = 1;
        ID3D12Device_CreateDescriptorHeap(g->dev, &hd, &IID_ID3D12DescriptorHeap, (void**)&heap);
        heap->lpVtbl->GetCPUDescriptorHandleForHeapStart(heap, &hnd);
        memset(&rv, 0, sizeof rv); rv.Format = tfam_view(s->fam); rv.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
        ID3D12Device_CreateRenderTargetView(g->dev, s->res, &rv, hnd);
        for (i = 0; i < nclears; ++i) {
            f4 q = requant(s->fam, clears[i].c);
            float col[4] = { (float)q.v[0], (float)q.v[1], (float)q.v[2], (float)q.v[3] };
            ID3D12GraphicsCommandList_ClearRenderTargetView(g->cl, hnd, col, 1, &clears[i].r);
            for (y = (uint32_t)clears[i].r.top; y < (uint32_t)clears[i].r.bottom; ++y)
                for (x = (uint32_t)clears[i].r.left; x < (uint32_t)clears[i].r.right; ++x)
                    s->ref[y * w + x] = q;
        }
        barrier1(g->cl, s->res, D3D12_RESOURCE_STATE_RENDER_TARGET, final_state);
        gfx_submit(g);
        REL(heap);
    } else {
        barrier1(g->cl, s->res, D3D12_RESOURCE_STATE_RENDER_TARGET, final_state);
        gfx_submit(g);
    }
    REL(up);
    s->state = final_state;
    return 1;
}

static void free_source(srcimg* s) { REL(s->res); free(s->ref); s->ref = NULL; }

/* Read the source texture back (barrier from its claimed state, so the debug
 * layer validates that the bridge preserved it) and compare to the reference. */
static int verify_source_intact(gfx* g, srcimg* s, char* why, size_t whylen)
{
    D3D12_RESOURCE_DESC rd;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp;
    UINT64 total = 0;
    ID3D12Resource* rb;
    uint8_t* map = NULL;
    uint32_t x, y, bad = 0;
    D3D12_RESOURCE_STATES need = D3D12_RESOURCE_STATE_COPY_SOURCE;
    int same = (s->state & need) == need;
    s->res->lpVtbl->GetDesc(s->res, &rd);
    ID3D12Device_GetCopyableFootprints(g->dev, &rd, 0, 1, 0, &fp, NULL, NULL, &total);
    rb = make_buffer(g, D3D12_HEAP_TYPE_READBACK, total, D3D12_RESOURCE_STATE_COPY_DEST);
    if (!rb) { snprintf(why, whylen, "readback alloc failed"); return 0; }
    if (!same) barrier1(g->cl, s->res, s->state, need);
    {
        D3D12_TEXTURE_COPY_LOCATION dl, sl;
        memset(&dl, 0, sizeof dl); memset(&sl, 0, sizeof sl);
        dl.pResource = rb; dl.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT; dl.PlacedFootprint = fp;
        sl.pResource = s->res; sl.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        ID3D12GraphicsCommandList_CopyTextureRegion(g->cl, &dl, 0, 0, 0, &sl, NULL);
    }
    if (!same) barrier1(g->cl, s->res, need, s->state);
    gfx_submit(g);
    ID3D12Resource_Map(rb, 0, NULL, (void**)&map);
    for (y = 0; y < s->h; ++y)
        for (x = 0; x < s->w; ++x) {
            f4 a = decode_texel(s->fam, map + fp.Offset + (size_t)y * fp.Footprint.RowPitch + (size_t)x * tbpp(s->fam));
            f4 e = s->ref[y * s->w + x];
            if (memcmp(&a, &e, sizeof a) != 0) bad++;
        }
    ID3D12Resource_Unmap(rb, 0, NULL);
    REL(rb);
    if (bad) { snprintf(why, whylen, "source modified: %u texels differ", bad); return 0; }
    return 1;
}

/* ------------------------------------------------------------------ */
/* CPU reference compositor                                            */
/* ------------------------------------------------------------------ */
typedef struct ref_plane {
    const srcimg* s;
    int32_t sx0, sy0, sx1, sy1;
    int32_t tx0, ty0, tx1, ty1;   /* target pixels (already mapped) */
    uint32_t flags;
} ref_plane;

static f4 ref_sample(const ref_plane* p, double px, double py)
{
    const srcimg* s = p->s;
    double t, u, sx, sy;
    f4 c;
    int i;
    t = (px - p->tx0) / (double)(p->tx1 - p->tx0);
    u = (py - p->ty0) / (double)(p->ty1 - p->ty0);
    sx = p->sx0 + t * (p->sx1 - p->sx0);
    sy = p->sy0 + u * (p->sy1 - p->sy0);
    if (!(p->flags & PXB_PLANE_FILTER_LINEAR)) {
        int ix = (int)floor(sx), iy = (int)floor(sy);
        if (ix < p->sx0) ix = p->sx0;
        if (ix > p->sx1 - 1) ix = p->sx1 - 1;
        if (iy < p->sy0) iy = p->sy0;
        if (iy > p->sy1 - 1) iy = p->sy1 - 1;
        return s->ref[iy * (int)s->w + ix];
    } else {
        double lx, ly, fx, fy;
        int x0, y0, x1, y1;
        if (sx < p->sx0 + 0.5) sx = p->sx0 + 0.5;
        if (sx > p->sx1 - 0.5) sx = p->sx1 - 0.5;
        if (sy < p->sy0 + 0.5) sy = p->sy0 + 0.5;
        if (sy > p->sy1 - 0.5) sy = p->sy1 - 0.5;
        lx = sx - 0.5; ly = sy - 0.5;
        x0 = (int)floor(lx); y0 = (int)floor(ly);
        fx = lx - x0; fy = ly - y0;
        x1 = x0 + 1; y1 = y0 + 1;
        if (x1 > (int)s->w - 1) x1 = (int)s->w - 1;
        if (y1 > (int)s->h - 1) y1 = (int)s->h - 1;
        for (i = 0; i < 4; ++i) {
            double a = s->ref[y0 * (int)s->w + x0].v[i], b = s->ref[y0 * (int)s->w + x1].v[i];
            double cc = s->ref[y1 * (int)s->w + x0].v[i], d = s->ref[y1 * (int)s->w + x1].v[i];
            c.v[i] = (a * (1 - fx) + b * fx) * (1 - fy) + (cc * (1 - fx) + d * fx) * fy;
        }
        return c;
    }
}

/* canvas: tw*th values in target space, initialised to opaque black by caller. */
static void ref_compose(f4* canvas, uint32_t tw, uint32_t th, int tfm, const ref_plane* planes, int n)
{
    int k, i;
    int32_t x, y;
    (void)th;
    for (k = 0; k < n; ++k) {
        const ref_plane* p = &planes[k];
        int sl = p->s->fam == TF_RGBA16F, dl = tfm == TF_RGBA16F;
        for (y = p->ty0; y < p->ty1; ++y)
            for (x = p->tx0; x < p->tx1; ++x) {
                f4 c = ref_sample(p, x + 0.5, y + 0.5), o;
                f4* d = &canvas[(uint32_t)y * tw + (uint32_t)x];
                if (sl && !dl) { for (i = 0; i < 3; ++i) c.v[i] = srgb_enc(c.v[i]); c.v[3] = sat(c.v[3]); }
                else if (!sl && dl) { for (i = 0; i < 3; ++i) c.v[i] = srgb_dec(c.v[i]); }
                if (!dl) for (i = 0; i < 4; ++i) c.v[i] = sat(c.v[i]);
                if (p->flags & PXB_PLANE_BLEND_PREMUL) {
                    for (i = 0; i < 4; ++i) o.v[i] = c.v[i] + d->v[i] * (1 - c.v[3]);
                } else if (p->flags & PXB_PLANE_BLEND_STRAIGHT) {
                    for (i = 0; i < 3; ++i) o.v[i] = c.v[i] * c.v[3] + d->v[i] * (1 - c.v[3]);
                    o.v[3] = c.v[3] + d->v[3] * (1 - c.v[3]);
                } else o = c;
                *d = requant(tfm, o);
            }
    }
}

typedef struct cmp_result { uint32_t bad; double max_lsb; double max_f; int32_t bx, by; } cmp_result;

/* Compare actual (tight raw rows of fam) against expected canvas.
 * tol_lsb: allowed difference in LSB for UNORM channels (2-bit alpha allows
 * min(tol_lsb,1), for cross-format quantization/blending only); tol_f:
 * relative tolerance for FP16. Copy tests always use zero tolerance. */
static cmp_result compare_frame(const uint8_t* actual, int fam, uint32_t w, uint32_t h, const f4* exp, int tol_lsb, double tol_f)
{
    cmp_result r;
    uint32_t x, y;
    int i;
    memset(&r, 0, sizeof r);
    r.bx = r.by = -1;
    for (y = 0; y < h; ++y)
        for (x = 0; x < w; ++x) {
            f4 a = decode_texel(fam, actual + ((size_t)y * w + x) * tbpp(fam));
            f4 e = exp[y * w + x];
            int bad = 0;
            for (i = 0; i < 4; ++i) {
                if (fam == TF_RGBA16F) {
                    double ev = (double)h2f(f2h((float)e.v[i]));
                    double d = fabs(a.v[i] - ev), lim = tol_f * (fabs(ev) > 1 ? fabs(ev) : 1);
                    if (d > r.max_f) r.max_f = d;
                    if (d > lim) bad = 1;
                } else {
                    double maxv = (fam == TF_RGB10A2) ? (i == 3 ? 3.0 : 1023.0) : 255.0;
                    double d = fabs(floor(a.v[i] * maxv + 0.5) - floor(sat(e.v[i]) * maxv + 0.5));
                    int lim = (fam == TF_RGB10A2 && i == 3 && tol_lsb > 0) ? 1 : tol_lsb;
                    if (d > r.max_lsb) r.max_lsb = d;
                    if (d > lim) bad = 1;
                }
            }
            if (bad) { if (!r.bad) { r.bx = (int32_t)x; r.by = (int32_t)y; } r.bad++; }
        }
    return r;
}

/* raw target pixels -> RGBA8 for PNG dumps (FP16: sRGB-encoded, clamped) */
static void to_rgba8(const uint8_t* raw, int fam, uint32_t w, uint32_t h, uint8_t* out)
{
    uint32_t i;
    for (i = 0; i < w * h; ++i) {
        f4 c = decode_texel(fam, raw + (size_t)i * tbpp(fam));
        int k;
        if (fam == TF_RGBA16F) for (k = 0; k < 3; ++k) c.v[k] = srgb_enc(c.v[k]);
        for (k = 0; k < 4; ++k) out[i * 4 + k] = (uint8_t)qn(c.v[k], 255);
        out[i * 4 + 3] = 255;
    }
}

static double qpc_us(int64_t d)
{
    static LARGE_INTEGER f;
    if (!f.QuadPart) QueryPerformanceFrequency(&f);
    return (double)d * 1e6 / (double)f.QuadPart;
}

static int64_t qpc(void) { LARGE_INTEGER t; QueryPerformanceCounter(&t); return t.QuadPart; }

#endif
