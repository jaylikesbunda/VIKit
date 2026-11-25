/* devicex_cpuup.cpp -- CPU-written guest texture memory -> native shadow textures.
 *
 * Adapted from <testbed>/psychonauts2/graphics-prep/cpu-upload/cpuup.c.
 * License: GPL-3.0 (the upload recording pattern is adapted from xvalkyrie,
 * src/runtime/modules/d3d12x/device.cpp upload_placements_d3d12, whose project
 * LICENSE is GPL-3.0).  See LICENSES/GPL-3.0.txt in this tree.
 *
 * MODIFIED for devicex-proxy: devicex_ prefix and extern "C" API, direct C++
 * interface calls instead of COBJMACROS, an explicit resting-state update
 * (devicex_cpuup_note_state) and tracked-entry queries.  Change detection stays
 * a per-subresource 128-bit non-cryptographic hash of the guest bytes the GPU
 * copy reads, compared at each flush (no guard pages).
 *
 * Provenance: xvalkyrie / psychonauts2 graphics-prep, NOT target title evidence.
 */
#include <windows.h>
#include <d3d12.h>
#include <stdlib.h>
#include <string.h>

#include "devicex/devicex_cpuup.h"

#define CPUUP_ALIGN 512u
#define CPUUP_RING_MIN (64u << 10)
#define CPUUP_RING_DEFAULT (32u << 20)
#define CPUUP_RING_MAX (1u << 30)
#define CPUUP_WAIT_MS 10000u
#define CPUUP_MAX_ENTRIES 4096u
#define CPUUP_MAX_SUBS 4096u
#define CPUUP_MAX_ALLOCS 64u
#define CPUUP_MAX_RECS 256u

typedef struct sub {
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp; /* Offset relative to guest base */
    UINT rows;
    UINT64 row_size;
    UINT64 copy_bytes;                     /* (depth*rows - 1) * pitch + row_size */
    uint64_t h1, h2;                       /* hash committed at last upload */
    uint64_t nh1, nh2;                     /* hash computed by the current flush */
    int valid;
    int dirty;
} sub;

typedef struct entry {
    ID3D12Resource *shadow; /* one reference of ours */
    uint8_t *guest;
    size_t span;
    UINT resting;
    UINT nsub;
    sub *subs;
    int gpu_fed;
    int static_once;
    int in_chunk;
    UINT64 footprint_total;
} entry;

typedef struct rec {
    UINT64 fence;
    uint64_t end;
    ID3D12CommandAllocator *alloc;
} rec;

typedef struct job {
    entry *e;
    UINT sub;
} job;

static SRWLOCK g_lock = SRWLOCK_INIT;
static int g_inited;
static ID3D12Device *g_dev;
static ID3D12Fence *g_fence;
static HANDLE g_event;
static UINT64 g_fence_value;
static size_t g_ring_cap = CPUUP_RING_DEFAULT;
static ID3D12Resource *g_ring_res;
static uint8_t *g_ring_map;
static uint64_t g_head, g_tail; /* absolute byte positions */
static rec g_recs[CPUUP_MAX_RECS];
static unsigned g_rec_head, g_rec_count;
static ID3D12CommandAllocator *g_free_allocs[CPUUP_MAX_ALLOCS];
static unsigned g_nfree, g_nalloc_total;
static ID3D12GraphicsCommandList *g_list;
static ID3D12CommandAllocator *g_cur_alloc; /* allocator of the open chunk */
static entry *g_entries[CPUUP_MAX_ENTRIES];
static unsigned g_nentries;
static devicex_cpuup_stats g_stats;

/* Per-flush chunk bookkeeping (valid while a chunk is open). */
static entry *g_open[CPUUP_MAX_ENTRIES];
static unsigned g_nopen;
static job *g_chunk_jobs;
static unsigned g_chunk_n;

#define CPUUP_MIX(a, b, w)                                   \
    do {                                                     \
        (a) = ((a) ^ (w)) * 0xff51afd7ed558ccdull;           \
        (a) ^= (a) >> 32;                                    \
        (b) = ((b) + (w)) * 0xc4ceb9fe1a85ec53ull;           \
        (b) ^= (b) >> 29;                                    \
    } while (0)

static void hash_bytes(const uint8_t *p, size_t n, uint64_t *o1, uint64_t *o2)
{
    uint64_t a = 0x9E3779B97F4A7C15ull ^ (uint64_t)n;
    uint64_t b = 0xC2B2AE3D27D4EB4Full ^ ((uint64_t)n << 17);
    uint64_t c = 0x165667B19E3779F9ull ^ ((uint64_t)n << 33);
    uint64_t d = 0x85EBCA77C2B2AE63ull ^ ((uint64_t)n >> 7);
    size_t i = 0;
    uint64_t w0, w1, w2, w3;
    /* 4-way unrolled 32-byte full-coverage hash: hashes 100% of bytes (so tiny
     * 12x12 glyphs written into a 2048x2048 A8_UNORM atlas can never fall
     * between stride probes) while staying ~8x faster than scalar hashing. */
    for (i = 0; i + 32 <= n; i += 32u) {
        memcpy(&w0, p + i, 8);
        memcpy(&w1, p + i + 8, 8);
        memcpy(&w2, p + i + 16, 8);
        memcpy(&w3, p + i + 24, 8);
        a = (a ^ w0) * 0xff51afd7ed558ccdull;
        b = (b + w1) * 0xc4ceb9fe1a85ec53ull;
        c = (c ^ w2) * 0xff51afd7ed558ccdull;
        d = (d + w3) * 0xc4ceb9fe1a85ec53ull;
    }
    for (; i + 8 <= n; i += 8) {
        memcpy(&w0, p + i, 8);
        CPUUP_MIX(a, b, w0);
    }
    if (i < n) {
        w0 = 0;
        memcpy(&w0, p + i, n - i);
        CPUUP_MIX(a, b, w0);
    }
    a ^= c ^ (c >> 27);
    b ^= d ^ (d >> 31);
    a ^= a >> 33; a *= 0xff51afd7ed558ccdull; a ^= a >> 33;
    b ^= b >> 31; b *= 0xc4ceb9fe1a85ec53ull; b ^= b >> 33;
    *o1 = a;
    *o2 = b;
}

static uint64_t align_up(uint64_t v, uint64_t a) { return (v + a - 1) & ~(a - 1); }

static void release_front(void)
{
    rec *r = &g_recs[g_rec_head];
    g_tail = r->end;
    g_free_allocs[g_nfree++] = r->alloc;
    g_rec_head = (g_rec_head + 1) % CPUUP_MAX_RECS;
    g_rec_count--;
}

/* Frees every submission the GPU has finished with. */
static void reclaim_completed(void)
{
    while (g_rec_count && g_fence->GetCompletedValue() >= g_recs[g_rec_head].fence)
        release_front();
}

/* Blocks until the oldest submission completes. 0 on timeout (nothing freed). */
static int reclaim_one(void)
{
    rec *r;
    if (!g_rec_count)
        return 0;
    r = &g_recs[g_rec_head];
    if (g_fence->GetCompletedValue() < r->fence) {
        g_fence->SetEventOnCompletion(r->fence, g_event);
        if (WaitForSingleObject(g_event, CPUUP_WAIT_MS) != WAIT_OBJECT_0)
            return 0;
        g_stats.ring_waits++;
    }
    release_front();
    return 1;
}

static int ring_alloc(uint64_t size, uint64_t *off)
{
    uint64_t pos, in;
    if (size > g_ring_cap)
        return 0;
    pos = align_up(g_head, CPUUP_ALIGN);
    in = pos % g_ring_cap;
    if (in + size > g_ring_cap)
        pos += g_ring_cap - in; /* wrap: g_ring_cap is a multiple of 64 KiB */
    if (pos + size - g_tail > g_ring_cap)
        return 0;
    g_head = pos + size;
    *off = pos % g_ring_cap;
    return 1;
}

static void barrier(ID3D12Resource *res, D3D12_RESOURCE_STATES before,
                    D3D12_RESOURCE_STATES after)
{
    D3D12_RESOURCE_BARRIER b;
    memset(&b, 0, sizeof b);
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition.pResource = res;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = before;
    b.Transition.StateAfter = after;
    g_list->ResourceBarrier(1, &b);
}

static HRESULT take_allocator(ID3D12CommandAllocator **out)
{
    HRESULT hr;
    if (g_nfree) {
        *out = g_free_allocs[--g_nfree];
        return S_OK;
    }
    if (g_nalloc_total < CPUUP_MAX_ALLOCS) {
        hr = g_dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                           __uuidof(ID3D12CommandAllocator),
                                           (void **)out);
        if (SUCCEEDED(hr))
            g_nalloc_total++;
        return hr;
    }
    if (!reclaim_one())
        return E_FAIL;
    *out = g_free_allocs[--g_nfree];
    return S_OK;
}

static HRESULT chunk_begin(void)
{
    HRESULT hr;
    while (g_rec_count >= CPUUP_MAX_RECS)
        if (!reclaim_one())
            return E_FAIL;
    hr = take_allocator(&g_cur_alloc);
    if (FAILED(hr))
        return hr;
    hr = g_list->Reset(g_cur_alloc, NULL);
    if (FAILED(hr)) {
        g_free_allocs[g_nfree++] = g_cur_alloc;
        g_cur_alloc = NULL;
    }
    return hr;
}

/* Drops the open chunk without executing it (nothing was sent to the GPU). */
static void chunk_abort(void)
{
    unsigned i;
    for (i = 0; i < g_nopen; i++)
        g_open[i]->in_chunk = 0;
    g_nopen = 0;
    g_chunk_n = 0;
    if (g_cur_alloc) {
        g_free_allocs[g_nfree++] = g_cur_alloc;
        g_cur_alloc = NULL;
    }
}

static HRESULT chunk_submit(ID3D12CommandQueue *q)
{
    unsigned i;
    HRESULT hr;
    ID3D12CommandList *lists[1];
    for (i = 0; i < g_nopen; i++) {
        barrier(g_open[i]->shadow, D3D12_RESOURCE_STATE_COPY_DEST, (D3D12_RESOURCE_STATES)g_open[i]->resting);
        g_open[i]->in_chunk = 0;
    }
    hr = g_list->Close();
    if (FAILED(hr)) {
        chunk_abort();
        return hr;
    }
    lists[0] = (ID3D12CommandList *)g_list;
    q->ExecuteCommandLists(1, lists);
    g_fence_value++;
    hr = q->Signal(g_fence, g_fence_value);
    g_recs[(g_rec_head + g_rec_count) % CPUUP_MAX_RECS].fence = g_fence_value;
    g_recs[(g_rec_head + g_rec_count) % CPUUP_MAX_RECS].end = g_head;
    g_recs[(g_rec_head + g_rec_count) % CPUUP_MAX_RECS].alloc = g_cur_alloc;
    g_rec_count++;
    for (i = 0; i < g_chunk_n; i++) {
        sub *s = &g_chunk_jobs[i].e->subs[g_chunk_jobs[i].sub];
        s->h1 = s->nh1;
        s->h2 = s->nh2;
        s->valid = 1;
        s->dirty = 0;
        g_stats.subresources_uploaded++;
        g_stats.bytes_uploaded += s->copy_bytes;
    }
    g_stats.submissions++;
    g_chunk_n = 0;
    g_nopen = 0;
    g_cur_alloc = NULL;
    return SUCCEEDED(hr) ? S_OK : hr;
}

static HRESULT init_device(ID3D12Device *dev)
{
    HRESULT hr;
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC rd;
    ID3D12CommandAllocator *a0 = NULL;
    void *map = NULL;

    if (g_inited)
        return dev == g_dev ? S_OK : E_INVALIDARG;
    hr = dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, __uuidof(ID3D12Fence),
                          (void **)&g_fence);
    if (FAILED(hr))
        return hr;
    g_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!g_event)
        return E_FAIL;

    memset(&hp, 0, sizeof hp);
    hp.Type = D3D12_HEAP_TYPE_UPLOAD;
    memset(&rd, 0, sizeof rd);
    rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    rd.Width = g_ring_cap;
    rd.Height = 1;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = 1;
    rd.SampleDesc.Count = 1;
    rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    hr = dev->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &rd,
                                      D3D12_RESOURCE_STATE_GENERIC_READ, NULL,
                                      __uuidof(ID3D12Resource), (void **)&g_ring_res);
    if (FAILED(hr))
        return hr;
    hr = g_ring_res->Map(0, NULL, &map);
    if (FAILED(hr))
        return hr;
    g_ring_map = (uint8_t *)map;

    hr = dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                     __uuidof(ID3D12CommandAllocator), (void **)&a0);
    if (FAILED(hr))
        return hr;
    g_nalloc_total = 1;
    hr = dev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, a0, NULL,
                                __uuidof(ID3D12GraphicsCommandList), (void **)&g_list);
    if (FAILED(hr))
        return hr;
    g_list->Close();
    g_free_allocs[g_nfree++] = a0;

    dev->AddRef();
    g_dev = dev;
    g_inited = 1;
    return S_OK;
}

static unsigned find_entry(ID3D12Resource *shadow)
{
    unsigned i;
    for (i = 0; i < g_nentries; i++)
        if (g_entries[i]->shadow == shadow)
            return i;
    return g_nentries;
}

static void free_entry(entry *e)
{
    e->shadow->Release();
    free(e->subs);
    free(e);
}

static void remove_entry(unsigned index)
{
    free_entry(g_entries[index]);
    g_entries[index] = g_entries[--g_nentries];
}

HRESULT devicex_cpuup_configure(size_t ring_bytes)
{
    HRESULT hr = S_OK;
    AcquireSRWLockExclusive(&g_lock);
    if (g_inited) {
        hr = E_FAIL;
    } else if (ring_bytes > CPUUP_RING_MAX) {
        hr = E_INVALIDARG;
    } else {
        size_t r = ring_bytes < CPUUP_RING_MIN ? CPUUP_RING_MIN : ring_bytes;
        g_ring_cap = (r + CPUUP_RING_MIN - 1) & ~((size_t)CPUUP_RING_MIN - 1);
    }
    ReleaseSRWLockExclusive(&g_lock);
    return hr;
}

HRESULT devicex_cpuup_track(void *device_raw, void *shadow_raw, void *guest_base, size_t span,
                            const void *native_desc, uint32_t resting_state)
{
    HRESULT hr = S_OK;
    ID3D12Device *device = (ID3D12Device *)device_raw;
    ID3D12Resource *shadow = (ID3D12Resource *)shadow_raw;
    D3D12_RESOURCE_DESC desc, sd;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT *fp = NULL;
    UINT *rows = NULL;
    UINT64 *rowsz = NULL;
    UINT64 total = 0;
    UINT nsub, i, mips;
    entry *e = NULL;
    sub *subs = NULL;
    unsigned idx;

    if (!device || !shadow || !guest_base || !span)
        return E_INVALIDARG;
    sd = shadow->GetDesc();
    desc = native_desc ? *(const D3D12_RESOURCE_DESC *)native_desc : sd;

    AcquireSRWLockExclusive(&g_lock);
    if (desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D &&
        desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE3D)
        goto refuse;
    if (desc.SampleDesc.Count != 1 ||
        (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET |
                       D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL |
                       D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)))
        goto refuse;
    if (native_desc && (((const D3D12_RESOURCE_DESC *)native_desc)->Width != sd.Width ||
                        ((const D3D12_RESOURCE_DESC *)native_desc)->Height != sd.Height ||
                        ((const D3D12_RESOURCE_DESC *)native_desc)->DepthOrArraySize != sd.DepthOrArraySize ||
                        ((const D3D12_RESOURCE_DESC *)native_desc)->MipLevels != sd.MipLevels ||
                        ((const D3D12_RESOURCE_DESC *)native_desc)->Format != sd.Format))
        goto refuse;
    mips = desc.MipLevels ? desc.MipLevels : 1;
    nsub = mips * (desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D
                       ? 1u : (desc.DepthOrArraySize ? desc.DepthOrArraySize : 1u));
    if (nsub > CPUUP_MAX_SUBS)
        goto refuse;
    desc.MipLevels = (UINT16)mips;

    hr = init_device(device);
    if (FAILED(hr))
        goto refuse;

    idx = find_entry(shadow);
    if (idx < g_nentries)
        remove_entry(idx);
    if (g_nentries >= CPUUP_MAX_ENTRIES)
        goto refuse;

    fp = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT *)calloc(nsub, sizeof *fp);
    rows = (UINT *)calloc(nsub, sizeof *rows);
    rowsz = (UINT64 *)calloc(nsub, sizeof *rowsz);
    subs = (sub *)calloc(nsub, sizeof *subs);
    e = (entry *)calloc(1, sizeof *e);
    if (!fp || !rows || !rowsz || !subs || !e) {
        hr = E_OUTOFMEMORY;
        goto done;
    }
    device->GetCopyableFootprints(&desc, 0, nsub, 0, fp, rows, rowsz, &total);
    if (!total || total > span) {
        hr = E_INVALIDARG;
        goto done;
    }
    for (i = 0; i < nsub; i++) {
        UINT64 depth = fp[i].Footprint.Depth ? fp[i].Footprint.Depth : 1;
        UINT64 cb = (depth * rows[i] - 1) * fp[i].Footprint.RowPitch + rowsz[i];
        if (fp[i].Footprint.RowPitch % 256 || fp[i].Offset % CPUUP_ALIGN || rows[i] == 0 ||
            rowsz[i] > fp[i].Footprint.RowPitch || fp[i].Offset + cb > span) {
            hr = E_INVALIDARG;
            goto done;
        }
        subs[i].fp = fp[i];
        subs[i].rows = rows[i];
        subs[i].row_size = rowsz[i];
        subs[i].copy_bytes = cb;
        subs[i].valid = 0;
        subs[i].dirty = 1;
    }

    shadow->AddRef();
    e->shadow = shadow;
    e->guest = (uint8_t *)guest_base;
    e->span = span;
    e->resting = resting_state;
    e->nsub = nsub;
    e->subs = subs;
    e->footprint_total = total;
    subs = NULL;
    g_entries[g_nentries++] = e;
    e = NULL;
    g_stats.tracked++;
    hr = S_OK;

done:
    free(fp);
    free(rows);
    free(rowsz);
    free(subs);
    free(e);
    ReleaseSRWLockExclusive(&g_lock);
    return hr;

refuse:
    g_stats.track_rejects++;
    ReleaseSRWLockExclusive(&g_lock);
    return E_INVALIDARG;
}

HRESULT devicex_cpuup_untrack(void *shadow_raw)
{
    HRESULT hr = S_FALSE;
    unsigned idx;
    ID3D12Resource *shadow = (ID3D12Resource *)shadow_raw;
    AcquireSRWLockExclusive(&g_lock);
    idx = find_entry(shadow);
    if (idx < g_nentries) {
        remove_entry(idx);
        g_stats.untracked++;
        hr = S_OK;
    }
    ReleaseSRWLockExclusive(&g_lock);
    return hr;
}

HRESULT devicex_cpuup_note_gpu_write(void *shadow_raw)
{
    HRESULT hr = S_FALSE;
    unsigned idx;
    ID3D12Resource *shadow = (ID3D12Resource *)shadow_raw;
    AcquireSRWLockExclusive(&g_lock);
    idx = find_entry(shadow);
    if (idx < g_nentries) {
        g_entries[idx]->gpu_fed = 1;
        hr = S_OK;
    }
    ReleaseSRWLockExclusive(&g_lock);
    return hr;
}

HRESULT devicex_cpuup_mark_static(void *shadow_raw)
{
    HRESULT hr = S_FALSE;
    unsigned idx;
    ID3D12Resource *shadow = (ID3D12Resource *)shadow_raw;
    AcquireSRWLockExclusive(&g_lock);
    idx = find_entry(shadow);
    if (idx < g_nentries) {
        g_entries[idx]->static_once = 1;
        hr = S_OK;
    }
    ReleaseSRWLockExclusive(&g_lock);
    return hr;
}

HRESULT devicex_cpuup_note_state(void *shadow_raw, uint32_t resting_state)
{
    HRESULT hr = S_FALSE;
    unsigned idx;
    ID3D12Resource *shadow = (ID3D12Resource *)shadow_raw;
    AcquireSRWLockExclusive(&g_lock);
    idx = find_entry(shadow);
    if (idx < g_nentries) {
        g_entries[idx]->resting = resting_state;
        hr = S_OK;
    }
    ReleaseSRWLockExclusive(&g_lock);
    return hr;
}

HRESULT devicex_cpuup_flush(void *queue_raw)
{
    HRESULT hr = S_OK;
    ID3D12CommandQueue *q = (ID3D12CommandQueue *)queue_raw;
    D3D12_COMMAND_QUEUE_DESC qd;
    ID3D12Device *qdev = NULL;
    job *jobs = NULL;
    unsigned cap = 0, nj = 0, i, j, it;

    if (!q)
        return E_INVALIDARG;
    qd = q->GetDesc();
    if (qd.Type != D3D12_COMMAND_LIST_TYPE_DIRECT)
        return E_INVALIDARG;

    AcquireSRWLockExclusive(&g_lock);
    if (!g_inited || !g_nentries)
        goto out;
    q->GetDevice(__uuidof(ID3D12Device), (void **)&qdev);
    if (qdev != g_dev) {
        if (qdev)
            qdev->Release();
        hr = E_INVALIDARG;
        goto out;
    }
    qdev->Release();

    reclaim_completed();
    g_stats.flushes++;

    for (i = 0; i < g_nentries; i++)
        cap += g_entries[i]->nsub;
    jobs = (job *)malloc((size_t)(cap ? cap : 1) * sizeof *jobs);
    g_chunk_jobs = (job *)malloc((size_t)(cap ? cap : 1) * sizeof *jobs);
    if (!jobs || !g_chunk_jobs) {
        hr = E_OUTOFMEMORY;
        goto out;
    }

    /* Phase 1: hash every tracked texture's guest bytes; pick what changed. */
    for (i = 0; i < g_nentries; i++) {
        entry *e = g_entries[i];
        int any = 0;
        if (e->static_once) {
            int all_valid = 1;
            for (j = 0; j < e->nsub; j++) {
                if (!e->subs[j].valid) { all_valid = 0; break; }
            }
            if (all_valid) continue;
        }
        for (j = 0; j < e->nsub; j++) {
            sub *s = &e->subs[j];
            hash_bytes(e->guest + s->fp.Offset, (size_t)s->copy_bytes, &s->nh1, &s->nh2);
            g_stats.bytes_hashed += s->copy_bytes;
            s->dirty = !s->valid || s->nh1 != s->h1 || s->nh2 != s->h2;
            any |= s->dirty;
        }
        if (e->gpu_fed) {
            if (!any) {
                g_stats.gpu_fed_skips++;
                continue;
            }
            /* guest bytes changed: the GPU's writes are stale, resync everything */
            e->gpu_fed = 0;
            g_stats.gpu_fed_resyncs++;
            for (j = 0; j < e->nsub; j++)
                e->subs[j].dirty = 1;
        }
        for (j = 0; j < e->nsub; j++)
            if (e->subs[j].dirty) {
                jobs[nj].e = e;
                jobs[nj].sub = j;
                nj++;
            }
    }

    /* Phase 2: record copies in chunks; a chunk is submitted when the ring is full. */
    for (it = 0; it < nj; it++) {
        entry *e = jobs[it].e;
        sub *s = &e->subs[jobs[it].sub];
        uint64_t size = align_up(s->copy_bytes, CPUUP_ALIGN), off = 0;

        if (size > g_ring_cap) {
            g_stats.skipped_too_large++;
            continue;
        }
        for (;;) {
            if (!g_cur_alloc) {
                hr = chunk_begin();
                if (FAILED(hr))
                    goto fail;
            }
            if (ring_alloc(size, &off))
                break;
            if (g_chunk_n) {
                hr = chunk_submit(q);
                if (FAILED(hr))
                    goto fail;
                continue;
            }
            if (!reclaim_one()) {
                hr = E_FAIL;
                goto fail;
            }
        }

        if (!e->in_chunk) {
            e->in_chunk = 1;
            g_open[g_nopen++] = e;
            barrier(e->shadow, (D3D12_RESOURCE_STATES)e->resting, D3D12_RESOURCE_STATE_COPY_DEST);
        }
        memcpy(g_ring_map + off, e->guest + s->fp.Offset, (size_t)s->copy_bytes);
        {
            D3D12_TEXTURE_COPY_LOCATION dst, src;
            D3D12_PLACED_SUBRESOURCE_FOOTPRINT f = s->fp;
            memset(&dst, 0, sizeof dst);
            memset(&src, 0, sizeof src);
            dst.pResource = e->shadow;
            dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
            dst.SubresourceIndex = jobs[it].sub;
            f.Offset = off;
            src.pResource = g_ring_res;
            src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
            src.PlacedFootprint = f;
            g_list->CopyTextureRegion(&dst, 0, 0, 0, &src, NULL);
        }
        g_chunk_jobs[g_chunk_n++] = jobs[it];
    }

    if (g_chunk_n) {
        hr = chunk_submit(q);
        if (FAILED(hr))
            goto fail;
    } else if (g_cur_alloc) {
        chunk_abort();
    }
    free(jobs);
    free(g_chunk_jobs);
    g_chunk_jobs = NULL;
    goto out;

fail:
    chunk_abort();
    free(jobs);
    free(g_chunk_jobs);
    g_chunk_jobs = NULL;
out:
    ReleaseSRWLockExclusive(&g_lock);
    return hr;
}

uint32_t devicex_cpuup_verify_offsets(void *device_raw, const void *desc_raw,
                                      const uint64_t *offsets, uint32_t count)
{
    ID3D12Device *device = (ID3D12Device *)device_raw;
    const D3D12_RESOURCE_DESC *desc = (const D3D12_RESOURCE_DESC *)desc_raw;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT *fp;
    UINT *rows;
    UINT64 *rowsz, total = 0;
    UINT i, mips, want, mism = 0;

    if (!device || !desc || !offsets || !count || count > CPUUP_MAX_SUBS)
        return 0xFFFFFFFFu;
    mips = desc->MipLevels ? desc->MipLevels : 1;
    want = mips * (desc->Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D
                       ? 1u : (desc->DepthOrArraySize ? desc->DepthOrArraySize : 1u));
    if (want != count)
        return 0xFFFFFFFFu;
    fp = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT *)calloc(count, sizeof *fp);
    rows = (UINT *)calloc(count, sizeof *rows);
    rowsz = (UINT64 *)calloc(count, sizeof *rowsz);
    if (!fp || !rows || !rowsz) {
        mism = 0xFFFFFFFFu;
    } else {
        device->GetCopyableFootprints(desc, 0, count, 0, fp, rows, rowsz, &total);
        for (i = 0; i < count; i++)
            if (fp[i].Offset != offsets[i])
                mism++;
    }
    free(fp);
    free(rows);
    free(rowsz);
    return mism;
}

int devicex_cpuup_entry_get(void *shadow_raw, devicex_cpuup_entry *out)
{
    unsigned idx;
    ID3D12Resource *shadow = (ID3D12Resource *)shadow_raw;
    if (!out)
        return 0;
    memset(out, 0, sizeof(*out));
    AcquireSRWLockExclusive(&g_lock);
    idx = find_entry(shadow);
    if (idx < g_nentries) {
        entry *e = g_entries[idx];
        out->shadow = e->shadow;
        out->guest = e->guest;
        out->span = e->span;
        out->resting = e->resting;
        out->subresources = e->nsub;
        out->footprint_total = e->footprint_total;
        out->gpu_fed = e->gpu_fed ? 1u : 0u;
        ReleaseSRWLockExclusive(&g_lock);
        return 1;
    }
    ReleaseSRWLockExclusive(&g_lock);
    return 0;
}

uint32_t devicex_cpuup_entry_count(void)
{
    uint32_t n;
    AcquireSRWLockExclusive(&g_lock);
    n = g_nentries;
    ReleaseSRWLockExclusive(&g_lock);
    return n;
}

void devicex_cpuup_get_stats(devicex_cpuup_stats *out)
{
    if (!out)
        return;
    AcquireSRWLockExclusive(&g_lock);
    *out = g_stats;
    ReleaseSRWLockExclusive(&g_lock);
}

void devicex_cpuup_shutdown(void)
{
    unsigned i;
    AcquireSRWLockExclusive(&g_lock);
    if (g_inited) {
        if (g_cur_alloc)
            chunk_abort();
        if (g_rec_count) {
            g_fence->SetEventOnCompletion(
                g_recs[(g_rec_head + g_rec_count - 1) % CPUUP_MAX_RECS].fence, g_event);
            WaitForSingleObject(g_event, CPUUP_WAIT_MS);
        }
        while (g_rec_count)
            release_front();
        for (i = 0; i < g_nfree; i++)
            g_free_allocs[i]->Release();
        g_nfree = 0;
        g_nalloc_total = 0;
        for (i = 0; i < g_nentries; i++)
            free_entry(g_entries[i]);
        g_nentries = 0;
        g_list->Release();
        g_list = NULL;
        g_ring_res->Unmap(0, NULL);
        g_ring_res->Release();
        g_ring_res = NULL;
        g_ring_map = NULL;
        g_fence->Release();
        g_fence = NULL;
        CloseHandle(g_event);
        g_event = NULL;
        g_dev->Release();
        g_dev = NULL;
        g_head = g_tail = 0;
        g_rec_head = 0;
        g_fence_value = 0;
        g_inited = 0;
    }
    ReleaseSRWLockExclusive(&g_lock);
}
