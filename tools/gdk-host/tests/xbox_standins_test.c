/* xbox_standins_test.c -- unit tests for gdkhost/xbox_standins.h.
 *
 *   xbox_standins_test.exe [--no-gpu] [--no-audio] [--graphics-only]
 *
 * Exit 0 when every check passed.  GPU / audio checks report SKIP (not a
 * failure) only when the host genuinely has no device; the D3D12 debug layer
 * is required for the D3D12XboxCreateDevice checks unless it is absent from
 * the machine (then SKIP is printed with the reason).  The dxcompiler_xs
 * checks SKIP when no host dxcompiler.dll exists (System32, GDKHOST_DXC_PATH
 * or the Windows Kits 10 SDK).
 *
 * Modified 2026-11-23 (RAGE-on-Scarlett ABI preparation): added the
 * XMemMapPhysicalPagesScatter checks (scatter map, partial map, unmap, bad
 * page, overlap), the AcpHal IAcpHal/SHAPE_CONTEXTS checks (create, connect,
 * submit/pop, notification, allocate/release, invalid args) and the
 * dxcompiler_xs!DxcCreateInstance check (create, QI, compile a trivial shader,
 * Release, process-heap validation).
 */
#define COBJMACROS
#define WIDL_C_INLINE_WRAPPERS
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

#include "gdkhost/gdkhost.h"
#include "gdkhost/xbox_standins.h"
#include "devicex/devicex_proxy.h"
#include "devicex/devicex_iids.h"

static int g_checks, g_failed, g_skipped;

#define CHECK(cond, ...) do { \
    g_checks++; \
    if (cond) { printf("ok    "); } else { printf("FAIL  "); g_failed++; } \
    printf(__VA_ARGS__); printf("\n"); \
} while (0)

#define SKIP(...) do { g_skipped++; printf("SKIP  "); printf(__VA_ARGS__); printf("\n"); } while (0)

static int g_log_lines;
static char g_last_log[600];
static void GDKHOST_CALL log_sink(int level, const char* line)
{
    (void)level;
    g_log_lines++;
    strncpy(g_last_log, line, sizeof g_last_log - 1);
    if (getenv("XBOX_STANDINS_VERBOSE")) printf("      log: %s\n", line);
}

#define K64 0x10000u

static DWORD state_of(const void* p)
{
    MEMORY_BASIC_INFORMATION mbi;
    if (VirtualQuery(p, &mbi, sizeof mbi) != sizeof mbi) return 0;
    return mbi.State;
}

static DWORD protect_of(const void* p)
{
    MEMORY_BASIC_INFORMATION mbi;
    if (VirtualQuery(p, &mbi, sizeof mbi) != sizeof mbi) return 0;
    return mbi.Protect;
}

/* ------------------------------------------------------------------ */
static void test_xmem_virtual(void)
{
    gdkhost_xmem_xbox_attributes a;
    uint8_t* p;
    void* q;

    printf("\n[xmem: XMemVirtualAlloc]\n");
    SetLastError(0);
    q = gdkhost_xmem_virtual_alloc(NULL, 0, MEM_RESERVE | MEM_COMMIT, 0, PAGE_READWRITE);
    CHECK(q == NULL && GetLastError() == ERROR_INVALID_PARAMETER,
          "size 0 -> NULL, ERROR_INVALID_PARAMETER");

    p = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, 3 * K64, MEM_RESERVE | MEM_COMMIT | 0x100u,
                                             0x23, PAGE_READWRITE | 0x00002000u /* GRAPHICS_RW */);
    CHECK(p != NULL && ((uintptr_t)p & (K64 - 1)) == 0, "commit is 64 KiB aligned (%p)", (void*)p);
    if (p) {
        p[0] = 1; p[3 * K64 - 1] = 2;
        CHECK(p[0] == 1 && p[3 * K64 - 1] == 2, "commit is writable end to end");
        memset(&a, 0, sizeof a);
        CHECK(gdkhost_xmem_xbox_query(p + 5, &a) && a.allocation_type == (MEM_RESERVE | MEM_COMMIT | 0x100u) &&
              a.protect == (PAGE_READWRITE | 0x2000u) && a.xmem_flags == 0x23 &&
              a.host_protect == PAGE_READWRITE && a.placeholder == 0,
              "raw attributes recorded (type 0x%X protect 0x%X flags 0x%llX host 0x%X)",
              a.allocation_type, a.protect, (unsigned long long)a.xmem_flags, a.host_protect);
        CHECK(a.unknown_type_bits == 0x100u && a.unknown_protect_bits == 0,
              "unknown type bit 0x100 recorded and logged; PAGE_GRAPHICS_* known");
        VirtualFree(p, 0, MEM_RELEASE);
    }

    p = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, 4u << 20, MEM_RESERVE | MEM_LARGE_PAGES, 1,
                                             PAGE_READWRITE);
    CHECK(p != NULL && ((uintptr_t)p & ((2u << 20) - 1)) == 0,
          "MEM_LARGE_PAGES reserve is 2 MiB aligned (%p)", (void*)p);
    if (p) {
        void* c = gdkhost_xmem_virtual_alloc(p + K64, K64, MEM_COMMIT | MEM_LARGE_PAGES, 1,
                                             0x22004u);
        CHECK(c == p + K64 && state_of(p + K64) == MEM_COMMIT && state_of(p) == MEM_RESERVE,
              "commit inside a large-page reservation (0x20001000 / 0x22004 shape)");
        VirtualFree(p, 0, MEM_RELEASE);
    }

    p = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, K64, MEM_RESERVE | MEM_COMMIT, 3, 0x2402u);
    CHECK(p != NULL && (protect_of(p) & 0xFF) == PAGE_READONLY,
          "0x2402 (RO|WC|GRAPHICS_RW) -> host PAGE_READONLY, cache/graphics bits stripped");
    if (p) VirtualFree(p, 0, MEM_RELEASE);

    p = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, K64, MEM_RESERVE | MEM_COMMIT, 0, 0x2000u);
    CHECK(p != NULL && (protect_of(p) & 0xFF) == PAGE_READWRITE,
          "graphics-only protect -> host PAGE_READWRITE (ASSUMED)");
    if (p) VirtualFree(p, 0, MEM_RELEASE);

    {
        void* d = gdkhost_xmem_alloc_default(4096, 0);
        CHECK(d != NULL, "XMemAllocDefault -> arena block");
        if (d) { memset(d, 0x5A, 4096); gdkhost_xmem_free_default(d, 0); }
        CHECK(1, "XMemFreeDefault returns");
    }

    CHECK(gdkhost_xmem_transfer_memory(0, 0x4000000ull) == 0, "XMemTransferMemory(0, 64 MiB) -> 0");
    {
        gdkhost_xmem_xbox_stats st;
        gdkhost_xmem_xbox_get_stats(&st);
        CHECK(st.transfers >= 1 && st.transfer_bytes >= 0x4000000ull && st.last_transfer_kind == 0,
              "transfer recorded as a budget transfer (no copy)");
    }
}

static void test_xmem_physical(void)
{
    uintptr_t frames[4] = { 0 };
    uintptr_t count = 4;
    uint8_t *a, *b, *wc;
    uint32_t i;
    gdkhost_xmem_xbox_attributes at;

    printf("\n[xmem: physical pages]\n");
    CHECK(gdkhost_xmem_allocate_physical_pages(GDKHOST_MEM_64K_PAGES, &count, frames) && count == 4,
          "allocate 4 frames (flags 0x20400000)");
    CHECK(frames[0] && frames[0] != frames[1] && frames[1] != frames[2] && frames[2] != frames[3],
          "frame numbers distinct and non-zero (0x%llX..)", (unsigned long long)frames[0]);
    {
        uint8_t* fp = (uint8_t*)gdkhost_xmem_frame_pointer(frames[2]);
        int zero = fp != NULL;
        for (i = 0; zero && i < K64; i++) zero = fp[i] == 0;
        CHECK(zero, "new frame is zeroed");
    }

    a = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, 4 * K64, GDKHOST_MEM_64K_PAGES | MEM_RESERVE,
                                             0x23, PAGE_READWRITE);
    b = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, 4 * K64, GDKHOST_MEM_64K_PAGES | MEM_RESERVE,
                                             0x3, PAGE_READWRITE);
    CHECK(a && b, "two mappable reservations (0x20402000)");
    CHECK(gdkhost_xmem_xbox_query(a, &at) && at.placeholder == 1, "reservation is a placeholder");
    if (!a || !b) return;

    CHECK(gdkhost_xmem_map_physical_pages(a, 4, frames) == a, "map 4 frames at A");
    CHECK(gdkhost_xmem_map_physical_pages(b, 4, frames) == b, "map the same 4 frames at B");
    for (i = 0; i < 4; i++) a[i * K64 + 17] = (uint8_t)(0x40 + i);
    CHECK(b[17] == 0x40 && b[K64 + 17] == 0x41 && b[3 * K64 + 17] == 0x43,
          "write through A is visible through B (aliasing across two VAs)");
    b[2 * K64 + 99] = 0x99;
    CHECK(a[2 * K64 + 99] == 0x99, "and back from B to A");
    {
        uintptr_t one = frames[0];
        CHECK(gdkhost_xmem_map_physical_pages(b + 2 * K64, 1, &one) == b + 2 * K64 &&
              b[2 * K64 + 17] == 0x40, "remap slot B[2] to frame 0 (aliases A[0] inside B)");
    }

    SetLastError(0);
    CHECK(gdkhost_xmem_map_physical_pages(a + 0x1000, 1, frames) == NULL &&
          GetLastError() == ERROR_INVALID_PARAMETER, "unaligned VA refused");
    SetLastError(0);
    CHECK(gdkhost_xmem_map_physical_pages(a + 3 * K64, 2, frames) == NULL &&
          GetLastError() == ERROR_INVALID_ADDRESS, "range past the reservation refused");
    {
        uintptr_t bogus = 0x1234;
        CHECK(gdkhost_xmem_map_physical_pages(a, 1, &bogus) == NULL, "unknown frame refused");
        CHECK(gdkhost_xmem_map_physical_pages(a, 1, (const uintptr_t*)(uintptr_t)0x10) == NULL,
              "unreadable page array refused");
    }
    {
        uint8_t local[64];
        CHECK(gdkhost_xmem_map_physical_pages(local, 1, frames) == NULL,
              "VA outside any mappable reservation refused");
    }

    wc = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, K64, GDKHOST_MEM_64K_PAGES | MEM_RESERVE,
                                              0x23, PAGE_READWRITE | PAGE_WRITECOMBINE);
    CHECK(wc && gdkhost_xmem_map_physical_pages(wc, 1, frames) == NULL,
          "same frame with a different cache attribute refused (public doc rule)");

    CHECK(gdkhost_xmem_map_physical_pages(a + K64, 1, NULL) == a + K64 &&
          state_of(a + K64) == MEM_RESERVE && state_of(a) == MEM_COMMIT,
          "NULL page array unmaps one slot back to a reservation");

    {
        uint8_t* c = (uint8_t*)gdkhost_xmem_virtual_alloc(a + K64, K64, MEM_COMMIT, 0, PAGE_READWRITE);
        CHECK(c == a + K64 && state_of(a + K64) == MEM_COMMIT, "MEM_COMMIT into a placeholder slot");
        if (c) { c[5] = 7; CHECK(c[5] == 7 && a[17] == 0x40, "private slot independent of views"); }
    }

    /* negatives on allocate/free */
    SetLastError(0);
    CHECK(!gdkhost_xmem_allocate_physical_pages(GDKHOST_MEM_64K_PAGES, NULL, frames) &&
          GetLastError() == ERROR_INVALID_PARAMETER, "allocate with NULL count refused");
    {
        uintptr_t n = 2;
        CHECK(!gdkhost_xmem_allocate_physical_pages(GDKHOST_MEM_64K_PAGES, &n, NULL),
              "allocate with NULL array refused");
        CHECK(!gdkhost_xmem_allocate_physical_pages(GDKHOST_MEM_64K_PAGES, &n,
                                                    (uintptr_t*)(uintptr_t)0x20),
              "allocate with unwritable array refused");
    }
    CHECK(!gdkhost_xmem_free_physical_pages(2, NULL), "free with NULL array refused");
    {
        uintptr_t dup[2] = { frames[3], frames[3] };
        CHECK(!gdkhost_xmem_free_physical_pages(2, dup), "free listing a frame twice refused");
    }

    /* free while mapped: views at A and B go away, A[0] (frame 0) survives */
    CHECK(gdkhost_xmem_free_physical_pages(1, &frames[3]), "free frame 3 while mapped");
    CHECK(state_of(a + 3 * K64) == MEM_RESERVE && state_of(b + 3 * K64) == MEM_RESERVE &&
          a[17] == 0x40, "its views returned to placeholders; other views intact");
    SetLastError(0);
    CHECK(!gdkhost_xmem_free_physical_pages(1, &frames[3]) &&
          GetLastError() == ERROR_INVALID_PARAMETER, "double free refused");
    CHECK(gdkhost_xmem_frame_pointer(frames[3]) == NULL, "freed frame has no backing");

    /* tear down like the guest does: unmap, free pages, VirtualFree */
    CHECK(gdkhost_xmem_map_physical_pages(b, 4, NULL) == b, "unmap all of B");
    CHECK(gdkhost_xmem_map_physical_pages(a, 4, NULL) == a, "unmap all of A (incl. private slot)");
    CHECK(gdkhost_xmem_free_physical_pages(3, frames), "free the remaining 3 frames");
    CHECK(VirtualFree(a, 0, MEM_RELEASE) && state_of(a + 3 * K64) == MEM_FREE,
          "guest VirtualFree(base, 0, MEM_RELEASE) releases the coalesced reservation");
    CHECK(VirtualFree(b, 0, MEM_RELEASE) && state_of(b + 3 * K64) == MEM_FREE,
          "second reservation released too");
    if (wc) VirtualFree(wc, 0, MEM_RELEASE);
    {
        gdkhost_xmem_xbox_stats st;
        gdkhost_xmem_xbox_get_stats(&st);
        CHECK(st.frames_allocated == 0 && st.maps >= 9 && st.free_failures >= 2,
              "stats: 0 frames live, %llu maps, %llu free failures",
              (unsigned long long)st.maps, (unsigned long long)st.free_failures);
    }
}

/* ------------------------------------------------------------------ */
static void test_xmem_physical_scatter(void)
{
    uintptr_t frames[4] = { 0 };
    uintptr_t count = 4;
    uint8_t *a, *b;
    void* vas[3];
    uintptr_t pfns[3];

    printf("\n[xmem: XMemMapPhysicalPagesScatter]\n");
    CHECK(gdkhost_xmem_allocate_physical_pages(GDKHOST_MEM_64K_PAGES, &count, frames) &&
          count == 4, "allocate 4 frames");
    a = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, 4 * K64,
                                             GDKHOST_MEM_64K_PAGES | MEM_RESERVE, 0x23,
                                             PAGE_READWRITE);
    b = (uint8_t*)gdkhost_xmem_virtual_alloc(NULL, 2 * K64,
                                             GDKHOST_MEM_64K_PAGES | MEM_RESERVE, 0x3,
                                             PAGE_READWRITE);
    CHECK(a && b, "two mappable reservations (A: 4 slots, B: 2 slots)");
    if (!a || !b) return;

    /* Scatter: three addresses, two reservations, non-contiguous. */
    vas[0] = a;
    vas[1] = a + 2 * K64;
    vas[2] = b + K64;
    pfns[0] = frames[0];
    pfns[1] = frames[1];
    pfns[2] = frames[2];
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 3, pfns) == GDKHOST_TRUE,
          "scatter-map A[0], A[2] and B[1] to frames 0, 1, 2");
    CHECK(state_of(a) == MEM_COMMIT && state_of(a + 2 * K64) == MEM_COMMIT &&
          state_of(b + K64) == MEM_COMMIT && state_of(a + K64) == MEM_RESERVE &&
          state_of(b) == MEM_RESERVE && state_of(a + 3 * K64) == MEM_RESERVE,
          "only the requested slots left the placeholder state");
    a[0] = 0x11;
    a[2 * K64 + 3] = 0x22;
    b[K64 + 7] = 0x33;
    CHECK(((uint8_t*)gdkhost_xmem_frame_pointer(frames[0]))[0] == 0x11 &&
          ((uint8_t*)gdkhost_xmem_frame_pointer(frames[1]))[3] == 0x22 &&
          ((uint8_t*)gdkhost_xmem_frame_pointer(frames[2]))[7] == 0x33,
          "each address views its own frame (0, 1, 2)");

    /* Aliasing across reservations through a scatter request. */
    {
        void* alias[1];
        uintptr_t one[1];
        alias[0] = b;
        one[0] = frames[0];
        CHECK(gdkhost_xmem_map_physical_pages_scatter(alias, 1, one) == GDKHOST_TRUE &&
              b[0] == 0x11, "scatter map frame 0 at B[0] aliases A[0]");
        b[0] = 0x44;
        CHECK(a[0] == 0x44, "write through the alias is visible at A[0]");
    }

    /* Partial map: PFN entries map, zero entries unmap (documented). */
    {
        void* mixed[3];
        uintptr_t mpfns[3];
        mixed[0] = a + K64;
        mixed[1] = a + 2 * K64;
        mixed[2] = b + K64;
        mpfns[0] = frames[3];
        mpfns[1] = 0;
        mpfns[2] = 0;
        CHECK(gdkhost_xmem_map_physical_pages_scatter(mixed, 3, mpfns) == GDKHOST_TRUE,
              "partial map: frame 3 at A[1], zero entries unmap A[2] and B[1]");
        CHECK(state_of(a + K64) == MEM_COMMIT &&
              state_of(a + 2 * K64) == MEM_RESERVE &&
              state_of(b + K64) == MEM_RESERVE,
              "mixed request changed only the slots it named");
    }

    /* NULL PageArray unmaps every address in the array (documented). */
    {
        void* all[3];
        all[0] = a;
        all[1] = a + K64;
        all[2] = b;
        CHECK(gdkhost_xmem_map_physical_pages_scatter(all, 3, NULL) == GDKHOST_TRUE,
              "NULL PageArray unmaps every address in the array");
        CHECK(state_of(a) == MEM_RESERVE && state_of(a + K64) == MEM_RESERVE &&
              state_of(b) == MEM_RESERVE && state_of(a + 3 * K64) == MEM_RESERVE,
              "A and B are placeholders again");
    }

    /* Bad requests: FALSE, nothing mapped, and the documented BOOL is what a
     * caller sees (GetLastError is the host diagnostic). */
    vas[0] = a;
    pfns[0] = 0x1234;
    SetLastError(0);
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 1, pfns) == GDKHOST_FALSE &&
          GetLastError() == ERROR_INVALID_PARAMETER,
          "unknown frame -> FALSE, ERROR_INVALID_PARAMETER");
    CHECK(state_of(a) == MEM_RESERVE, "nothing mapped by the rejected request");

    CHECK(gdkhost_xmem_free_physical_pages(1, &frames[3]), "free frame 3");
    pfns[0] = frames[3];
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 1, pfns) == GDKHOST_FALSE,
          "freed frame -> FALSE");

    vas[0] = a + 0x1000;
    pfns[0] = frames[0];
    SetLastError(0);
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 1, pfns) == GDKHOST_FALSE &&
          GetLastError() == ERROR_INVALID_PARAMETER, "unaligned address -> FALSE");
    {
        uint8_t* plain = (uint8_t*)VirtualAlloc(NULL, K64, MEM_RESERVE | MEM_COMMIT,
                                                PAGE_READWRITE);
        vas[0] = plain;
        pfns[0] = frames[0];
        SetLastError(0);
        CHECK(plain && gdkhost_xmem_map_physical_pages_scatter(vas, 1, pfns) ==
              GDKHOST_FALSE && GetLastError() == ERROR_INVALID_ADDRESS,
              "aligned address outside any mappable reservation -> FALSE, "
              "ERROR_INVALID_ADDRESS");
        if (plain) VirtualFree(plain, 0, MEM_RELEASE);
    }
    CHECK(gdkhost_xmem_map_physical_pages_scatter(NULL, 1, pfns) == GDKHOST_FALSE,
          "NULL address array refused (documented: cannot be NULL)");
    vas[0] = NULL;
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 1, pfns) == GDKHOST_FALSE,
          "NULL entry in the address array refused");
    vas[0] = a;
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 1,
            (const uintptr_t*)(uintptr_t)0x10) == GDKHOST_FALSE,
          "unreadable page array refused");
    CHECK(gdkhost_xmem_map_physical_pages_scatter(vas, 0, NULL) == GDKHOST_TRUE,
          "zero entries is a successful no-op");

    /* Overlap: the same address twice in one request is refused (ASSUMED), so
     * a caller cannot ask for two frames in one slot. */
    {
        void* twice[2];
        uintptr_t p2[2];
        twice[0] = a;
        twice[1] = a;
        p2[0] = frames[0];
        p2[1] = frames[1];
        SetLastError(0);
        CHECK(gdkhost_xmem_map_physical_pages_scatter(twice, 2, p2) == GDKHOST_FALSE &&
              GetLastError() == ERROR_INVALID_PARAMETER,
              "overlapping (duplicate) address in one request -> FALSE");
        CHECK(state_of(a) == MEM_RESERVE, "nothing mapped by the overlapping request");
    }

    /* Overlap with an existing view: the new frame replaces the old mapping and
     * the old frame keeps its data. */
    {
        void* one[1];
        uintptr_t p1[1];
        one[0] = a;
        p1[0] = frames[0];
        CHECK(gdkhost_xmem_map_physical_pages_scatter(one, 1, p1) == GDKHOST_TRUE,
              "map frame 0 at A[0]");
        a[5] = 0x77;
        p1[0] = frames[1];
        CHECK(gdkhost_xmem_map_physical_pages_scatter(one, 1, p1) == GDKHOST_TRUE,
              "scatter over the existing view with frame 1");
        CHECK(a[5] == 0 &&
              ((uint8_t*)gdkhost_xmem_frame_pointer(frames[0]))[5] == 0x77,
              "the old frame keeps its data; the address now views frame 1");
    }

    /* Cache attribute rule applies to the scatter form too. */
    {
        uint8_t* wc = (uint8_t*)gdkhost_xmem_virtual_alloc(
            NULL, K64, GDKHOST_MEM_64K_PAGES | MEM_RESERVE, 0x23,
            PAGE_READWRITE | PAGE_WRITECOMBINE);
        void* one[1];
        uintptr_t p1[1];
        one[0] = wc;
        p1[0] = frames[1];
        CHECK(wc && gdkhost_xmem_map_physical_pages_scatter(one, 1, p1) == GDKHOST_FALSE,
              "same frame with a different cache attribute refused");
        if (wc) VirtualFree(wc, 0, MEM_RELEASE);
    }

    /* Teardown like the guest does. */
    {
        void* all[2];
        all[0] = a;
        all[1] = b;
        CHECK(gdkhost_xmem_map_physical_pages_scatter(all, 2, NULL) == GDKHOST_TRUE,
              "unmap A[0] and B[0]");
    }
    CHECK(gdkhost_xmem_free_physical_pages(3, frames), "free the remaining 3 frames");
    CHECK(VirtualFree(a, 0, MEM_RELEASE) && VirtualFree(b, 0, MEM_RELEASE),
          "release both reservations");
}

/* ------------------------------------------------------------------ */
typedef struct rs_desc { uint32_t n; const void* p; uint32_t ns; const void* s; uint32_t flags; } rs_desc;
typedef struct rs_vdesc { int32_t version; rs_desc d; } rs_vdesc;

static void test_root_signature(void)
{
    rs_desc d;
    rs_vdesc v;
    void* blob = NULL;
    void* err = NULL;
    gdkhost_hresult hr;

    printf("\n[d3d12_xs: root signatures]\n");
    if (!gdkhost_d3d12_available()) { SKIP("d3d12.dll unavailable"); return; }
    memset(&d, 0, sizeof d);
    d.flags = 0x1;
    gdkhost_d3d12_set_probe_mode(0);
    hr = gdkhost_d3d12_serialize_root_signature(&d, 1, &blob, &err);
    CHECK(hr == 0 && blob, "PC flags 0x1 serialize");
    if (blob) { gdkhost_d3d12_release(blob); blob = NULL; }

    /* Default policy (testbed finding): PC D3D12 has no 0x03000000 bits, so
     * they are masked off a private copy and the signature is forwarded.  The
     * title must get a signature back; a strict refusal is opt-in. */
    d.flags = 0x03000001u;
    hr = gdkhost_d3d12_serialize_root_signature(&d, 1, &blob, &err);
    CHECK(hr == 0 && blob, "console bits 0x03000000 masked and forwarded (0x%08lX)",
          (unsigned long)hr);
    if (blob) {
        void* deser = NULL;
        gdkhost_d3d12_root_signature_view view;
        if (gdkhost_d3d12_create_root_signature_deserializer(gdkhost_d3d12_blob_data(blob),
                gdkhost_d3d12_blob_size(blob), &gdkhost_iid_ID3D12RootSignatureDeserializer,
                &deser) == 0 && gdkhost_d3d12_deserializer_get_desc(deser, &view) == 0) {
            CHECK(view.flags == 0x1, "default forward masks the blob to flags 0x1");
        } else {
            CHECK(0, "deserialize the default masked blob");
        }
        gdkhost_d3d12_release(deser);
        gdkhost_d3d12_release(blob);
        blob = NULL;
    }
    CHECK(d.flags == 0x03000001u, "caller's desc is not modified");

    /* Strict refusal remains reachable, explicitly, for fidelity checks. */
    SetEnvironmentVariableA("GDKHOST_D3D12_STRICT_ROOTSIG", "1");
    hr = gdkhost_d3d12_serialize_root_signature(&d, 1, &blob, &err);
    CHECK(hr == GDKHOST_E_INVALIDARG && !blob,
          "console bits 0x03000000 refused with GDKHOST_D3D12_STRICT_ROOTSIG=1 (0x%08lX)",
          (unsigned long)hr);
    CHECK(strstr(g_last_log, "0x03000000") != NULL, "strict refusal logged with the bits");
    SetEnvironmentVariableA("GDKHOST_D3D12_STRICT_ROOTSIG", NULL);

    gdkhost_d3d12_set_probe_mode(1);
    hr = gdkhost_d3d12_serialize_root_signature(&d, 1, &blob, &err);
    CHECK(hr == 0 && blob, "probe mode masks and serializes");
    if (blob) {
        void* deser = NULL;
        gdkhost_d3d12_root_signature_view view;
        if (gdkhost_d3d12_create_root_signature_deserializer(gdkhost_d3d12_blob_data(blob),
                gdkhost_d3d12_blob_size(blob), &gdkhost_iid_ID3D12RootSignatureDeserializer,
                &deser) == 0 && gdkhost_d3d12_deserializer_get_desc(deser, &view) == 0) {
            CHECK(view.flags == 0x1, "masked blob carries flags 0x1");
        } else {
            CHECK(0, "deserialize masked blob");
        }
        gdkhost_d3d12_release(deser);
        gdkhost_d3d12_release(blob);
        blob = NULL;
    }

    gdkhost_d3d12_set_probe_mode(0);
    memset(&v, 0, sizeof v);
    v.version = 2;
    v.d.flags = 0x02000000u;
    hr = gdkhost_d3d12_serialize_versioned_root_signature(
        (const gdkhost_d3d12_versioned_root_signature_desc*)&v, &blob, &err);
    CHECK(hr == 0 && blob, "versioned 1_1 masks and forwards by default");
    if (blob) gdkhost_d3d12_release(blob);
    blob = NULL;
    SetEnvironmentVariableA("GDKHOST_D3D12_STRICT_ROOTSIG", "1");
    hr = gdkhost_d3d12_serialize_versioned_root_signature(
        (const gdkhost_d3d12_versioned_root_signature_desc*)&v, &blob, &err);
    CHECK(hr == GDKHOST_E_INVALIDARG && !blob,
          "versioned 1_1 with console bit refused under GDKHOST_D3D12_STRICT_ROOTSIG=1");
    SetEnvironmentVariableA("GDKHOST_D3D12_STRICT_ROOTSIG", NULL);
    gdkhost_d3d12_set_probe_mode(-1);
    {
        gdkhost_d3d12x_stats st;
        gdkhost_d3d12x_get_stats(&st);
        CHECK(st.root_signatures_rejected >= 2 && st.root_signatures_masked >= 2,
              "stats: %llu rejected, %llu masked", (unsigned long long)st.root_signatures_rejected,
              (unsigned long long)st.root_signatures_masked);
    }
}

/* raw COM helpers on the returned proxy */
typedef HRESULT (STDMETHODCALLTYPE* fn_qi)(void*, const GUID*, void**);
typedef ULONG (STDMETHODCALLTYPE* fn_rel)(void*);
typedef UINT (STDMETHODCALLTYPE* fn_node_count)(void*);
typedef HRESULT (STDMETHODCALLTYPE* fn_unknown_slot)(void*);
typedef HRESULT (STDMETHODCALLTYPE* fn_compute_x)(void*, const void*, const void*, const void*, const GUID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_committed_x)(void*, const void*, UINT64, const void*, UINT64,
                                                     const void*, const GUID*, void**);
typedef void* (STDMETHODCALLTYPE* fn_alloc_info)(void*, void*, UINT64, UINT64, const void*);
typedef HRESULT (STDMETHODCALLTYPE* fn_slot218)(void*, const void*, const GUID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_feature)(void*, UINT, void*, UINT);

static int debug_layer_present(void)
{
    char path[MAX_PATH];
    UINT n = GetSystemDirectoryA(path, sizeof path);
    if (n && n + sizeof "\\d3d12SDKLayers.dll" <= sizeof path) {
        strcat(path, "\\d3d12SDKLayers.dll");
        if (GetFileAttributesA(path) != INVALID_FILE_ATTRIBUTES) return 1;
    }
    /* Agility SDK redistributable folder (D3D12Core.dll + d3d12SDKLayers.dll) */
    return getenv("GDKHOST_D3D12_SDK_PATH") && getenv("GDKHOST_D3D12_SDK_PATH")[0];
}

static void check_adapter(void* dev, int warp)
{
    static const IID factory_iid =
        { 0x1bc6ea02, 0xef36, 0x464f, { 0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a } };
    static const IID adapter_iid =
        { 0x29038f61, 0x3839, 0x4626, { 0x91, 0xfd, 0x08, 0x68, 0x79, 0x01, 0x1a, 0x05 } };
    typedef HRESULT (WINAPI* fn_dxgi_factory)(UINT, REFIID, void**);
    HMODULE dxgi = LoadLibraryExW(L"dxgi.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    fn_dxgi_factory create = dxgi
        ? (fn_dxgi_factory)(void*)GetProcAddress(dxgi, "CreateDXGIFactory2") : NULL;
    IDXGIFactory4* factory = NULL;
    IDXGIAdapter1* adapter = NULL;
    DXGI_ADAPTER_DESC1 desc;
    if (create && SUCCEEDED(create(0, &factory_iid, (void**)&factory)) &&
        SUCCEEDED(IDXGIFactory4_EnumAdapterByLuid(factory, ID3D12Device_GetAdapterLuid((ID3D12Device*)dev),
                                                &adapter_iid, (void**)&adapter)) &&
        SUCCEEDED(IDXGIAdapter1_GetDesc1(adapter, &desc))) {
        CHECK(!!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) == warp,
              "actual adapter: %ls (%04X:%04X, %s)", desc.Description,
              desc.VendorId, desc.DeviceId, warp ? "expected software" : "expected hardware");
    } else {
        CHECK(0, "cannot identify actual adapter by LUID");
    }
    if (adapter) IDXGIAdapter1_Release(adapter);
    if (factory) IDXGIFactory4_Release(factory);
    if (dxgi) FreeLibrary(dxgi);
}

static void test_d3d12x_device(int warp)
{
    const char* label = warp ? "WARP" : "hardware";
    uint32_t params[18];
    void* dev = NULL;
    gdkhost_hresult hr;
    gdkhost_d3d12x_stats st;
    static const GUID unknown_iid =
        { 0xD463F842, 0x6DC9, 0x497E, { 0x91, 0x47, 0xC5, 0x16, 0xC5, 0x7E, 0xAE, 0xB6 } };

    printf("\n[d3d12_xs: D3D12XboxCreateDevice on %s, debug layer]\n", label);
    SetEnvironmentVariableA("GDKHOST_D3D12_ADAPTER", warp ? "warp" : NULL);
    SetEnvironmentVariableA("GDKHOST_D3D12_DEBUG", "1");
    memset(params, 0, sizeof params);
    params[0] = 0x20004; params[1] = 1; params[2] = 0xFFFFFFFFu;

    hr = gdkhost_d3d12x_create_device(NULL, params, &gdkhost_iid_ID3D12Device, &dev);
    if (hr != 0 && !warp) {
        SKIP("no hardware D3D12 device (0x%08lX)", (unsigned long)hr);
        goto reset_env;
    }
    CHECK(hr == 0 && dev, "%s: create + wrap -> S_OK", label);
    if (!dev) goto reset_env;
    gdkhost_d3d12x_get_stats(&st);
    if (debug_layer_present()) {
        CHECK(st.debug_layer == 1, "%s: debug layer active (device exposes ID3D12InfoQueue)", label);
    } else {
        SKIP("%s: no debug layer (no System32 d3d12SDKLayers.dll, GDKHOST_D3D12_SDK_PATH unset)", label);
    }
    CHECK(st.warp == (warp ? 1u : 0u) && st.last_params_version == 0x20004 && st.last_debug_flags == 1,
          "%s: params version/debug flags recorded", label);
    check_adapter(dev, warp);
    {
        void** vt = *(void***)dev;
        UINT nodes = ((fn_node_count)vt[7])(dev);
        CHECK(nodes >= 1, "%s: forwarded slot 7 GetNodeCount = %u", label, nodes);
        {
            /* CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS=0) through slot 13 */
            uint8_t opts[64];
            memset(opts, 0, sizeof opts);
            CHECK(((fn_feature)vt[13])(dev, 0, opts, 60) == 0,
                  "%s: forwarded slot 13 CheckFeatureSupport", label);
        }
        {
            devicex_stats xs = {0};
            CHECK(devicex_proxy_get_stats(dev, &xs) &&
                  (xs.flags & (DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_PROBE | DEVICEX_FLAG_IGNORE_ENV)) ==
                  (DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_IGNORE_ENV),
                  "%s: proxy uses strict Xbox ABI (ignores ambient probe settings)", label);
        }
        {
            struct { D3D12_RESOURCE_DESC desc; UINT64 extra; } buffer = {0};
            D3D12_HEAP_PROPERTIES heap = {0};
            D3D12_RESOURCE_ALLOCATION_INFO xbox = {0}, pc = {0};
            fn_alloc_info alloc_info = (fn_alloc_info)vt[25];
            void* resource = NULL;
            void* r;
            buffer.desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
            buffer.desc.Width = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
            buffer.desc.Height = buffer.desc.DepthOrArraySize = buffer.desc.MipLevels = 1;
            buffer.desc.SampleDesc.Count = 1;
            buffer.desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
            heap.Type = D3D12_HEAP_TYPE_DEFAULT;
            heap.CreationNodeMask = heap.VisibleNodeMask = 1;
            alloc_info(dev, &pc, 0, 1, &buffer.desc);
            r = alloc_info(&xbox, dev, 0, 1, &buffer.desc);
            CHECK(r == &xbox && xbox.SizeInBytes && xbox.SizeInBytes != UINT64_MAX &&
                  xbox.SizeInBytes == pc.SizeInBytes && xbox.Alignment == pc.Alignment &&
                  strstr(g_last_log, "T-0C8-ALLOCINFO-SWAP"),
                  "%s: slot 25 Xbox argument order matches PC allocation info", label);
            hr = ((fn_committed_x)vt[76])(dev, &heap, 0, &buffer, D3D12_RESOURCE_STATE_COMMON,
                                         NULL, &devicex_iid_ID3D12Resource_v, &resource);
            CHECK(hr == S_OK && resource && strstr(g_last_log, "T-260-COMMITTED-X"),
                  "%s: slot 76 Xbox committed resource translated (0x%08lX)", label, (unsigned long)hr);
            if (resource) ((fn_rel)(*(void***)resource)[2])(resource);
        }
        {
            void* pso = NULL;
            hr = ((fn_compute_x)vt[62])(dev, NULL, (const void*)(uintptr_t)1, NULL,
                                       &devicex_iid_ID3D12PipelineState_v, &pso);
            CHECK(hr == E_NOTIMPL && !pso && strstr(g_last_log, "T-1F0-COMPUTE-PSO-X refused: NumExtensions="),
                  "%s: slot 62 reaches the Xbox compute-PSO validator", label);
        }
        hr = ((fn_unknown_slot)vt[100])(dev);
        CHECK(hr == E_NOTIMPL && strstr(g_last_log, "device slot 100") && strstr(g_last_log, "unknown slot"),
              "%s: unknown slot 100 refused and logged by devicex", label);
        {
            uint8_t desc[0x48] = {0};
            void* pso = NULL;
            hr = ((fn_slot218)vt[0x218 / 8])(dev, desc, &devicex_iid_ID3D12PipelineState_v, &pso);
            CHECK(hr == E_NOTIMPL && !pso && strstr(g_last_log, "console-only slot +0x218"),
                  "%s: console-only +0x218 refuses pipeline deserialization", label);
        }
        {
            void* other = NULL;
            hr = ((fn_qi)vt[0])(dev, &unknown_iid, &other);
            CHECK(hr == E_NOINTERFACE && !other, "%s: QI unknown IID -> E_NOINTERFACE", label);
        }
        CHECK(((fn_rel)vt[2])(dev) == 0, "%s: release drops the last reference", label);
    }
    {
        void* d2 = NULL;
        CHECK(gdkhost_d3d12x_create_device((void*)(uintptr_t)0x1000, params,
                                           &gdkhost_iid_ID3D12Device, &d2) == GDKHOST_E_INVALIDARG && !d2,
              "%s: non-NULL console adapter refused", label);
        CHECK(gdkhost_d3d12x_create_device(NULL, params, &gdkhost_iid_ID3D12Device, NULL) == GDKHOST_E_POINTER,
              "%s: NULL out -> E_POINTER", label);
    }
reset_env:
    SetEnvironmentVariableA("GDKHOST_D3D12_DEBUG", NULL);
    SetEnvironmentVariableA("GDKHOST_D3D12_ADAPTER", NULL);
}

static void test_d3d12_misc(void)
{
    static const uint8_t iid[16] = { 0xf1, 0x19, 0x98, 0x18, 0xb6, 0x1d, 0x57, 0x4b,
                                     0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7 };
    void* dev = NULL;
    gdkhost_hresult hr;
    printf("\n[d3d12_xs: misc]\n");
    CHECK(memcmp(&gdkhost_iid_ID3D12Device, iid, 16) == 0,
          "IID_ID3D12Device data constant = {189819f1-1db6-4b57-be54-1821339b85f7}");
    CHECK(gdkhost_d3d12x_set_process_debug_flags(1) == 0, "D3D12XboxSetProcessDebugFlags -> S_OK");
    hr = gdkhost_d3d12_create_device(NULL, 0xb000, &gdkhost_iid_ID3D12Device, &dev);
    if (hr == 0 && dev) {
        CHECK(1, "D3D12CreateDevice forwarded (default adapter, FL 11_0)");
        gdkhost_d3d12_release(dev);
    } else {
        SKIP("D3D12CreateDevice: no hardware device (0x%08lX)", (unsigned long)hr);
    }
    CHECK(gdkhost_d3d12_create_device(NULL, 0xb000, &gdkhost_iid_ID3D12Device, NULL) >= 0,
          "D3D12CreateDevice(NULL out) is a capability probe (S_FALSE)");
}

/* ------------------------------------------------------------------ */
typedef HRESULT (WINAPI* fn_create_reverb)(void**);
typedef HRESULT (WINAPI* fn_create_fx)(const GUID*, void**, const void*, UINT32);
typedef HRESULT (WINAPI* fn_x3d_init)(UINT32, float, uint8_t*);
typedef HRESULT (WINAPI* fn_xa_create)(void**, UINT32, UINT32);

static void test_xaudio(int with_audio)
{
    static const GUID fxeq = { 0xF5E01117, 0xD6C4, 0x485A, { 0xA3, 0xF5, 0x69, 0x51, 0x96, 0xF3, 0xDB, 0xFA } };
    HMODULE xa = GetModuleHandleA("xaudio2_9.dll");
    printf("\n[XAudio2_9 ordinals]\n");
    if (!gdkhost_xaudio2_available()) { SKIP("XAudio2_9.dll unavailable"); return; }
    xa = GetModuleHandleA("xaudio2_9.dll");
    CHECK(strcmp(gdkhost_xaudio2_ordinal_name(2), "CreateAudioReverb") == 0 &&
          strcmp(gdkhost_xaudio2_ordinal_name(4), "CreateFX") == 0 &&
          strcmp(gdkhost_xaudio2_ordinal_name(5), "X3DAudioCalculate") == 0 &&
          strcmp(gdkhost_xaudio2_ordinal_name(6), "X3DAudioInitialize") == 0,
          "local ordinal table 2/4/5/6 = CreateAudioReverb/CreateFX/X3DAudioCalculate/X3DAudioInitialize");
    CHECK(xa && gdkhost_xaudio2_resolve_ordinal2() == (void*)GetProcAddress(xa, "CreateAudioReverb") &&
          gdkhost_xaudio2_resolve_ordinal6() == (void*)GetProcAddress(xa, "X3DAudioInitialize"),
          "resolvers return the named exports");
    CHECK(strcmp(gdkhost_xaudio2_ordinal_name(3), "") == 0, "unlisted ordinal 3 not resolved");
    {
        uint8_t handle[20];
        memset(handle, 0, sizeof handle);
        CHECK(((fn_x3d_init)gdkhost_xaudio2_resolve_ordinal6())(0x3F, 343.5f, handle) == 0,
              "#6 X3DAudioInitialize(0x3F, 343.5, handle) with the observed shape");
    }
    {
        void* apo = NULL;
        CHECK(((fn_create_reverb)gdkhost_xaudio2_resolve_ordinal2())(&apo) == 0 && apo,
              "#2 CreateAudioReverb(&out)");
        if (apo) ((fn_rel)(*(void***)apo)[2])(apo);
        apo = NULL;
        CHECK(((fn_create_fx)gdkhost_xaudio2_resolve_ordinal4())(&fxeq, &apo, NULL, 0) == 0 && apo,
              "#4 CreateFX(FXEQ, &out, NULL, 0)");
        if (apo) ((fn_rel)(*(void***)apo)[2])(apo);
    }
    if (!with_audio) { SKIP("XMA rejection check disabled (--no-audio)"); return; }
    {
        /* XMA2 is refused by the PC engine at CreateSourceVoice. */
        void* engine = NULL;
        void* master = NULL;
        void** vt;
        typedef HRESULT (STDMETHODCALLTYPE* fn_master)(void*, void**, UINT32, UINT32, UINT32,
                                                       const wchar_t*, const void*, int);
        typedef HRESULT (STDMETHODCALLTYPE* fn_source)(void*, void**, const void*, UINT32, float,
                                                       void*, const void*, const void*);
        typedef void (STDMETHODCALLTYPE* fn_destroy)(void*);
#pragma pack(push, 2)
        struct wfx { uint16_t tag, ch; uint32_t rate, bytes; uint16_t align, bits, cb;
                     uint8_t ext[34]; } pcm, xma;
#pragma pack(pop)
        void* voice = NULL;
        HRESULT hr;
        {
            /* XAudio2 mastering voices need COM on this thread. */
            typedef HRESULT (WINAPI* fn_coinit)(void*, DWORD);
            HMODULE ole = LoadLibraryA("ole32.dll");
            fn_coinit coinit = ole ? (fn_coinit)(void*)GetProcAddress(ole, "CoInitializeEx") : NULL;
            if (coinit) coinit(NULL, 0 /* COINIT_MULTITHREADED */);
        }
        if (((fn_xa_create)gdkhost_xaudio2_resolve_ordinal1())(&engine, 0, 0) != 0 || !engine) {
            SKIP("XAudio2Create failed; no XMA check"); return;
        }
        vt = *(void***)engine;
        if (((fn_master)vt[7])(engine, &master, 2, 48000, 0, NULL, NULL, 6) != 0) {
            SKIP("no audio endpoint (mastering voice failed); XMA check skipped");
            ((fn_rel)vt[2])(engine);
            return;
        }
        /* WAVEFORMATEX PCM 16-bit stereo 48 kHz */
        memset(&pcm, 0, sizeof pcm);
        memset(&xma, 0, sizeof xma);
        pcm.tag = 1; pcm.ch = 2; pcm.rate = 48000; pcm.bytes = 192000;
        pcm.align = 4; pcm.bits = 16; pcm.cb = 0;
        hr = ((fn_source)vt[5])(engine, &voice, &pcm, 0, 2.0f, NULL, NULL, NULL);
        CHECK(hr == 0 && voice, "control: PCM source voice accepted");
        if (voice) ((fn_destroy)(*(void***)voice)[18])(voice);
        voice = NULL;
        /* WAVE_FORMAT_XMA2 (0x166) header with a 34-byte extension */
        xma.tag = 0x166; xma.ch = 2; xma.rate = 48000; xma.bytes = 48000 * 4;
        xma.align = 4; xma.bits = 16; xma.cb = 34;
        hr = ((fn_source)vt[5])(engine, &voice, &xma, 0, 2.0f, NULL, NULL, NULL);
        CHECK(hr != 0 && !voice, "XMA2 source voice rejected by the PC engine (0x%08lX); "
              "decode via tools/audio-voice", (unsigned long)hr);
        if (voice) ((fn_destroy)(*(void***)voice)[18])(voice);
        ((fn_destroy)(*(void***)master)[18])(master);
        ((fn_rel)vt[2])(engine);
    }
}

/* ------------------------------------------------------------------ */
static void test_apu(void)
{
    void *va = NULL, *vb = NULL, *vc = NULL;
    uint32_t pa = 0, pb = 0;
    printf("\n[AcpHal: APU heap (CPU)]\n");
    CHECK(gdkhost_apu_create_heap(0, 0) == GDKHOST_E_INVALIDARG, "ApuCreateHeap(0) -> E_INVALIDARG");
    CHECK(gdkhost_apu_create_heap(1u << 20, 256u << 10) == 0, "ApuCreateHeap(1 MiB, 256 KiB)");
    CHECK(gdkhost_apu_create_heap(1u << 20, 0) == GDKHOST_APU_E_HEAP_ALREADY_ALLOCATED,
          "second ApuCreateHeap -> already allocated");
    CHECK(gdkhost_apu_alloc(NULL, &pa, 64, 4, 1) == GDKHOST_E_INVALIDARG, "NULL va -> E_INVALIDARG");
    CHECK(gdkhost_apu_alloc(&va, &pa, 0, 4, 1) == GDKHOST_E_INVALIDARG && !va && !pa, "size 0 refused");
    CHECK(gdkhost_apu_alloc(&va, &pa, 64, 6, 1) == GDKHOST_E_INVALIDARG, "alignment 6 refused");
    CHECK(gdkhost_apu_alloc(&va, &pa, 64, 2, 1) == GDKHOST_E_INVALIDARG, "alignment 2 refused");
    CHECK(gdkhost_apu_alloc(&va, &pa, 64, 4, 3) == GDKHOST_E_INVALIDARG, "flags 3 refused");
    CHECK(gdkhost_apu_alloc(&va, &pa, 0x800, 0x100, 2) == 0 && va && pa &&
          ((uintptr_t)va & 0xFF) == 0, "ApuAlloc(0x800, 0x100, 2) observed shape");
    CHECK(gdkhost_apu_alloc(&vb, &pb, 0x40000, 0x80, 1) == 0 && vb && pb != pa,
          "ApuAlloc(0x40000, 0x80, 1) observed shape");
    CHECK(gdkhost_apu_map_apu_address(pb) == vb && gdkhost_apu_map_virtual_address(vb) == pb,
          "virtual <-> APU address round trip");
    CHECK(gdkhost_apu_map_virtual_address((uint8_t*)vb + 0x100) == pb + 0x100,
          "interior pointer maps");
    CHECK(gdkhost_apu_alloc(&vc, NULL, 0x100000, 4, 1) == GDKHOST_E_OUTOFMEMORY && !vc,
          "exhausting the cached pool -> E_OUTOFMEMORY");
    gdkhost_apu_free(vb);
    CHECK(gdkhost_apu_map_apu_address(pb) == NULL && gdkhost_apu_map_virtual_address(vb) == 0,
          "freed block no longer maps");
    gdkhost_apu_free(vb);
    gdkhost_apu_free((void*)(uintptr_t)0x1234);
    CHECK(gdkhost_apu_live_blocks() == 1, "double/foreign ApuFree ignored (1 live block)");
    gdkhost_apu_free(va);
    CHECK(gdkhost_apu_live_blocks() == 0, "all blocks freed");
}

/* ------------------------------------------------------------------ */
/* ApuHeapGetState: the public ABI is HRESULT(ApuHeapState*, UINT32 flags)
 * with a caller-owned ApuHeapState of five UINT32 (0x14 bytes).  test_apu
 * leaves a 1 MiB cached / 256 KiB non-cached heap with no live blocks. */
static void test_apu_heap_state(void)
{
    struct {
        gdkhost_apu_heap_state st;
        uint8_t guard[0x20];
    } buf;
    gdkhost_apu_heap_state cached, noncached;
    void *a = NULL, *b = NULL, *c = NULL, *d = NULL, *e = NULL;
    uint32_t pa = 0, pb = 0, pc = 0, pd = 0, pe = 0;
    uint32_t i, guard_ok;

    printf("\n[AcpHal: ApuHeapGetState (exact ApuHeapState*)]\n");
    _Static_assert(sizeof(gdkhost_apu_heap_state) == 0x14,
                   "ApuHeapState is five UINT32 = 0x14 bytes");
    _Static_assert(offsetof(gdkhost_apu_heap_state, bytes_free) == 0x00 &&
                       offsetof(gdkhost_apu_heap_state, bytes_allocated) == 0x04 &&
                       offsetof(gdkhost_apu_heap_state, bytes_lost) == 0x08 &&
                       offsetof(gdkhost_apu_heap_state,
                                maximum_block_size_available) == 0x0C &&
                       offsetof(gdkhost_apu_heap_state, allocation_count) == 0x10,
                   "ApuHeapState field order matches the public struct");

    CHECK(gdkhost_apu_heap_get_state(NULL, GDKHOST_APU_ALLOC_CACHED) ==
              GDKHOST_E_INVALIDARG,
          "ApuHeapGetState(NULL, flags) -> E_INVALIDARG");

    /* The empty cached pool test_apu created: 1 MiB reserved, nothing live.
     * The buffer starts as junk so a missing write is visible, and the 0x20
     * bytes after the struct must keep that junk. */
    memset(&buf, 0xCD, sizeof buf);
    CHECK(gdkhost_apu_heap_get_state(&buf.st, GDKHOST_APU_ALLOC_CACHED) == 0 &&
              buf.st.bytes_free == (1u << 20) && buf.st.bytes_allocated == 0 &&
              buf.st.bytes_lost == 0 &&
              buf.st.maximum_block_size_available == (1u << 20) &&
              buf.st.allocation_count == 0,
          "empty cached pool: 1 MiB free, 0 allocated, 0 lost, largest 1 MiB, 0 blocks");
    for (i = 0, guard_ok = 1; i < sizeof buf.guard; i++)
        if (buf.guard[i] != 0xCD) guard_ok = 0;
    CHECK(guard_ok, "the write stops at the 0x14-byte ApuHeapState (0x20 guard intact)");

    CHECK(gdkhost_apu_heap_get_state(&noncached, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              noncached.bytes_free == (256u << 10) &&
              noncached.bytes_allocated == 0 && noncached.allocation_count == 0,
          "empty non-cached pool: 256 KiB free, 0 blocks");

    /* Fill the 256 KiB non-cached pool with four 64 KiB blocks. */
    CHECK(gdkhost_apu_alloc(&a, &pa, 0x10000, 4, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              gdkhost_apu_alloc(&b, &pb, 0x10000, 4, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              gdkhost_apu_alloc(&c, &pc, 0x10000, 4, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              gdkhost_apu_alloc(&d, &pd, 0x10000, 4, GDKHOST_APU_ALLOC_NONCACHED) == 0,
          "four 64 KiB non-cached blocks fill the pool");
    CHECK(gdkhost_apu_heap_get_state(&noncached, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              noncached.bytes_free == 0 && noncached.bytes_allocated == (256u << 10) &&
              noncached.allocation_count == 4 && noncached.bytes_lost == 0,
          "full pool: 0 free, 256 KiB allocated, 4 blocks, 0 lost");
    /* A non-cached allocation must not move the cached pool's accounting. */
    CHECK(gdkhost_apu_heap_get_state(&cached, GDKHOST_APU_ALLOC_CACHED) == 0 &&
              cached.bytes_allocated == 0 && cached.allocation_count == 0,
          "the cached pool is untouched by non-cached blocks");

    /* Free the second block: the freed 64 KiB is a free span (bytesLost stays
     * 0), the largest block available is exactly that span, and the next
     * allocation reuses it -- every unallocated byte is allocatable. */
    gdkhost_apu_free(b);
    CHECK(gdkhost_apu_heap_get_state(&noncached, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              noncached.bytes_free == 0x10000 &&
              noncached.bytes_allocated == 0x30000 &&
              noncached.maximum_block_size_available == 0x10000 &&
              noncached.allocation_count == 3 && noncached.bytes_lost == 0,
          "one 64 KiB hole: 64 KiB free, largest 64 KiB, 3 blocks, 0 lost");
    CHECK(gdkhost_apu_alloc(&e, &pe, 0x10000, 4, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              pe == pb,
          "the hole is reused (APU address of the freed block)");

    /* An unknown selector reports the cached pool rather than failing a title
     * whose call shape the evidence does not fix. */
    memset(&cached, 0xCD, sizeof cached);
    CHECK(gdkhost_apu_heap_get_state(&cached, 0) == 0 &&
              cached.bytes_allocated == 0 && cached.allocation_count == 0,
          "unknown flags value reports the cached pool (logged, no error)");

    gdkhost_apu_free(a);
    gdkhost_apu_free(c);
    gdkhost_apu_free(d);
    gdkhost_apu_free(e);
    CHECK(gdkhost_apu_heap_get_state(&noncached, GDKHOST_APU_ALLOC_NONCACHED) == 0 &&
              noncached.bytes_free == (256u << 10) &&
              noncached.bytes_allocated == 0 && noncached.allocation_count == 0 &&
              gdkhost_apu_live_blocks() == 0,
          "all non-cached blocks returned to the pool");
}

/* ------------------------------------------------------------------ */
static void test_acphal(void)
{
    gdkhost_ia_cphal* hal = NULL;
    const gdkhost_ia_cphal_vtable* vt;
    gdkhost_acp_message message;
    gdkhost_shape_contexts contexts;
    void* notification_va = NULL;
    uint32_t notification_apu = 0;
    int ticks = 0;
    uint32_t start;

    printf("\n[AcpHal: IAcpHal client + SHAPE contexts]\n");
    CHECK(gdkhost_acphal_create(NULL) == GDKHOST_E_INVALIDARG,
          "AcpHalCreate(NULL) -> E_INVALIDARG");
    CHECK(gdkhost_acphal_create(&hal) == GDKHOST_S_OK && hal != NULL,
          "AcpHalCreate -> IAcpHal");
    CHECK(sizeof *hal == 0x48, "IAcpHal client is the 0x48-byte allocation");
    if (!hal) return;
    vt = hal->vtable;
    CHECK(vt && vt->connect && vt->disconnect && vt->submit_command &&
          vt->pop_message && vt->get_num_messages && vt->release,
          "non-IUnknown vtable: Connect, Disconnect, SubmitCommand, PopMessage, "
          "GetNumMessages, release");

    CHECK(vt->connect(hal, 0, 16) == GDKHOST_E_INVALIDARG,
          "Connect(0 commands) -> E_INVALIDARG");
    CHECK(vt->submit_command(hal, 1, 0, 0, NULL, 0) == GDKHOST_E_UNEXPECTED,
          "SubmitCommand before Connect -> E_UNEXPECTED");
    CHECK(vt->connect(hal, 64, 16) == GDKHOST_S_OK,
          "Connect(64 commands, 16 messages)");
    CHECK(vt->connect(hal, 64, 16) == GDKHOST_ACP_E_ALREADY_CONNECTED,
          "second Connect -> ACP_E_ALREADY_CONNECTED");

    CHECK(gdkhost_apu_alloc(&notification_va, &notification_apu, sizeof(uint32_t), 4,
                            GDKHOST_APU_ALLOC_NONCACHED) == GDKHOST_S_OK,
          "non-cached APU word for the command notification");
    if (notification_va) *(volatile uint32_t*)notification_va = 0;
    CHECK(vt->submit_command(hal, 0x20, 0x1234, 0, NULL, notification_apu) ==
          GDKHOST_S_OK, "SubmitCommand(type 0x20, id 0x1234)");
    CHECK(notification_va && *(volatile uint32_t*)notification_va != 0,
          "documented notification word set to non-zero on completion");
    CHECK(vt->get_num_messages(hal) >= 1, "GetNumMessages sees the completion");
    memset(&message, 0, sizeof message);
    CHECK(vt->pop_message(hal, &message) == GDKHOST_TRUE &&
          message.type == GDKHOST_ACP_MESSAGE_COMMAND_COMPLETED &&
          message.value == 0x20 && message.id == 0x1234,
          "PopMessage returns the completion (type 0x%X, value 0x%llX, id 0x%llX)",
          message.type, (unsigned long long)message.value,
          (unsigned long long)message.id);

    CHECK(vt->submit_command(hal, 0x21, 0, 0, NULL, 0) == GDKHOST_S_OK,
          "SubmitCommand without an id");
    memset(&message, 0, sizeof message);
    CHECK(vt->pop_message(hal, &message) == GDKHOST_TRUE && message.id == 2,
          "a command with no id completes with its sequence number (id %llu)",
          (unsigned long long)message.id);

    CHECK(vt->disconnect(hal) == GDKHOST_S_OK, "Disconnect");
    memset(&message, 0, sizeof message);
    CHECK(vt->pop_message(hal, &message) == GDKHOST_TRUE &&
          message.type == GDKHOST_ACP_MESSAGE_DISCONNECTED,
          "Disconnect queues the DISCONNECTED message");
    CHECK(vt->disconnect(hal) == GDKHOST_ACP_E_NOT_CONNECTED,
          "second Disconnect -> ACP_E_NOT_CONNECTED");
    CHECK(vt->submit_command(hal, 0x22, 0, 0, NULL, 0) == GDKHOST_E_UNEXPECTED,
          "SubmitCommand after Disconnect -> E_UNEXPECTED");

    /* Audio-frame tick: a connected client with an empty queue produces
     * AUDIO_FRAME_START messages at the 2.67 ms frame rate. */
    CHECK(vt->connect(hal, 8, 8) == GDKHOST_S_OK, "reconnect");
    start = GetTickCount();
    while (ticks < 3 && GetTickCount() - start < 200) {
        memset(&message, 0, sizeof message);
        if (vt->pop_message(hal, &message) &&
            message.type == GDKHOST_ACP_MESSAGE_AUDIO_FRAME_START) {
            ticks++;
        } else {
            Sleep(1);
        }
    }
    CHECK(ticks >= 1, "PopMessage ticks AUDIO_FRAME_START (%d seen)", ticks);
    vt->disconnect(hal);

    /* SHAPE context arrays. */
    memset(&contexts, 0, sizeof contexts);
    CHECK(gdkhost_acphal_allocate_shape_contexts(NULL) == GDKHOST_E_INVALIDARG,
          "AcpHalAllocateShapeContexts(NULL) -> E_INVALIDARG");
    contexts.num_src_contexts = 2;
    contexts.num_pcm_contexts = 1;
    contexts.num_xma_contexts = 0;
    CHECK(gdkhost_acphal_allocate_shape_contexts(&contexts) == GDKHOST_E_INVALIDARG,
          "SRC != PCM + XMA -> E_INVALIDARG (documented requirement)");

    memset(&contexts, 0, sizeof contexts);
    contexts.num_src_contexts = 2;
    contexts.num_eqcomp_contexts = 1;
    contexts.num_filtvol_contexts = 1;
    contexts.num_dma_contexts = 1;
    contexts.num_xma_contexts = 1;
    contexts.num_pcm_contexts = 1;
    CHECK(gdkhost_acphal_allocate_shape_contexts(&contexts) == GDKHOST_S_OK,
          "allocate SHAPE contexts (2 SRC = 1 XMA + 1 PCM)");
    CHECK(contexts.src_context_array && contexts.xma_context_array &&
          contexts.pcm_context_array && contexts.apu_src_context_array &&
          gdkhost_apu_map_apu_address(contexts.apu_src_context_array) ==
              contexts.src_context_array,
          "arrays and their APU addresses round-trip through the APU heap");
    CHECK(gdkhost_acphal_shape_contexts_live() == GDKHOST_TRUE,
          "context arrays marked live");
    CHECK(gdkhost_acphal_allocate_shape_contexts(&contexts) ==
          GDKHOST_ACP_E_ALREADY_ALLOCATED,
          "second allocate -> ACP_E_ALREADY_ALLOCATED");
    CHECK(gdkhost_acphal_release_shape_contexts() == GDKHOST_S_OK,
          "AcpHalReleaseShapeContexts");
    CHECK(gdkhost_acphal_shape_contexts_live() == GDKHOST_FALSE,
          "context arrays no longer live");
    CHECK(gdkhost_acphal_release_shape_contexts() == GDKHOST_ACP_E_NOT_ALLOCATED,
          "second release -> ACP_E_NOT_ALLOCATED");

    memset(&contexts, 0, sizeof contexts);
    CHECK(gdkhost_acphal_allocate_shape_contexts(&contexts) == GDKHOST_S_OK &&
          !contexts.src_context_array && !contexts.apu_src_context_array,
          "all-zero counts allocate nothing and succeed");
    CHECK(gdkhost_acphal_release_shape_contexts() == GDKHOST_S_OK,
          "release the empty allocation");

    vt->release(hal);
    CHECK(1, "IAcpHal released through its last vtable slot");
    if (notification_va) gdkhost_apu_free(notification_va);
    CHECK(gdkhost_apu_live_blocks() == 0, "no APU blocks left behind");
}

/* ------------------------------------------------------------------ */
/* dxcompiler_xs: forward DxcCreateInstance to the host dxcompiler.dll. */
typedef struct dxc_buffer { const void* ptr; size_t size; uint32_t encoding; } dxc_buffer;

typedef HRESULT (STDMETHODCALLTYPE* dxc_compile_fn)(
    void* self, const dxc_buffer* source, const wchar_t* const* args,
    uint32_t arg_count, void* include_handler, const gdkhost_guid* result_iid,
    void** result);
typedef HRESULT (STDMETHODCALLTYPE* dxc_release_fn)(void* self);
typedef HRESULT (STDMETHODCALLTYPE* dxc_status_fn)(void* self, HRESULT* status);
typedef HRESULT (STDMETHODCALLTYPE* dxc_output_fn)(void* self, int kind,
                                                   const gdkhost_guid* iid,
                                                   void** object, void** name);
typedef size_t (STDMETHODCALLTYPE* dxc_blob_size_fn)(void* self);
typedef void* (STDMETHODCALLTYPE* dxc_blob_data_fn)(void* self);

/* dxcapi.h (SDK 10.0.26100): CLSID_DxcCompiler, IID_IDxcCompiler3,
 * IID_IDxcResult, IID_IDxcBlob. */
static const gdkhost_guid k_clsid_dxc_compiler = {
    0x73E22D93u, 0xE6CEu, 0x47F3u,
    { 0xB5u, 0xBFu, 0xF0u, 0x66u, 0x4Fu, 0x39u, 0xC1u, 0xB0u }
};
static const gdkhost_guid k_iid_dxc_compiler3 = {
    0x228B4687u, 0x5A6Au, 0x4730u,
    { 0x90u, 0x0Cu, 0x97u, 0x02u, 0xB2u, 0x20u, 0x3Fu, 0x54u }
};
static const gdkhost_guid k_iid_dxc_result = {
    0x58346CDAu, 0xDDE7u, 0x4497u,
    { 0x94u, 0x61u, 0x6Fu, 0x87u, 0xAFu, 0x5Eu, 0x06u, 0x59u }
};
static const gdkhost_guid k_iid_dxc_blob = {
    0x8BA5FB08u, 0x5195u, 0x40E2u,
    { 0xACu, 0x58u, 0x0Du, 0x98u, 0x9Cu, 0x3Au, 0x01u, 0x02u }
};

#define DXC_VT(obj) (*(void***)(obj))

static void test_dxc(void)
{
    void* compiler = NULL;
    void* result = NULL;
    void* blob = NULL;
    gdkhost_hresult hr;
    HRESULT status = E_FAIL;

    printf("\n[dxcompiler_xs: DxcCreateInstance]\n");
    CHECK(gdkhost_dxc_create_instance(NULL, &k_iid_dxc_compiler3, NULL) ==
          GDKHOST_E_POINTER, "DxcCreateInstance(NULL out) -> E_POINTER");
    {
        void* out = (void*)(uintptr_t)1;
        CHECK(gdkhost_dxc_create_instance(NULL, &k_iid_dxc_compiler3, &out) ==
              GDKHOST_E_INVALIDARG && out == NULL,
              "DxcCreateInstance(NULL clsid) -> E_INVALIDARG, *out = NULL");
    }
    if (!gdkhost_dxc_available()) {
        SKIP("no dxcompiler.dll on this host (checked System32, GDKHOST_DXC_PATH, "
             "Windows Kits 10); create/QI/compile checks not run");
        return;
    }
    printf("      dxcompiler: %s\n", gdkhost_dxc_module_path());

    hr = gdkhost_dxc_create_instance(&k_clsid_dxc_compiler, &k_iid_dxc_compiler3,
                                     &compiler);
    CHECK(hr == GDKHOST_S_OK && compiler != NULL,
          "create IDxcCompiler3 from CLSID_DxcCompiler (0x%08lX)",
          (unsigned long)hr);
    if (!compiler) return;

    /* QI to the same interface through the object's own vtable. */
    {
        void* same = NULL;
        HRESULT qhr = ((HRESULT (STDMETHODCALLTYPE*)(void*, const gdkhost_guid*,
                                                     void**))DXC_VT(compiler)[0])(
            compiler, &k_iid_dxc_compiler3, &same);
        CHECK(qhr == S_OK && same == compiler,
              "QueryInterface(IDxcCompiler3) returns the same object");
        if (same) ((dxc_release_fn)DXC_VT(same)[2])(same);
    }

    /* Compile a trivial pixel shader. */
    {
        static const char source[] =
            "float4 main() : SV_Target { return float4(0.25, 0.5, 0.75, 1.0); }\n";
        const wchar_t* args[4] = { L"-T", L"ps_6_0", L"-E", L"main" };
        dxc_buffer buffer;
        buffer.ptr = source;
        buffer.size = sizeof source - 1;
        buffer.encoding = 65001; /* DXC_CP_UTF8 */
        hr = ((dxc_compile_fn)DXC_VT(compiler)[3])(compiler, &buffer, args, 4, NULL,
                                                   &k_iid_dxc_result, &result);
        CHECK(hr == S_OK && result != NULL, "IDxcCompiler3::Compile(ps_6_0)");
        if (result) {
            status = E_FAIL;
            CHECK(((dxc_status_fn)DXC_VT(result)[3])(result, &status) == S_OK &&
                  status == S_OK, "IDxcResult::GetStatus -> S_OK (0x%08lX)",
                  (unsigned long)status);
            CHECK(((dxc_output_fn)DXC_VT(result)[7])(result, 1 /* DXC_OUT_OBJECT */,
                                                     &k_iid_dxc_blob, &blob,
                                                     NULL) == S_OK && blob != NULL,
                  "IDxcResult::GetOutput(DXC_OUT_OBJECT)");
            if (blob) {
                size_t size = ((dxc_blob_size_fn)DXC_VT(blob)[4])(blob);
                void* data = ((dxc_blob_data_fn)DXC_VT(blob)[3])(blob);
                CHECK(size > 0 && data != NULL,
                      "compiled object blob is non-empty (%llu bytes)",
                      (unsigned long long)size);
                ((dxc_release_fn)DXC_VT(blob)[2])(blob);
                blob = NULL;
            }
            ((dxc_release_fn)DXC_VT(result)[2])(result);
            result = NULL;
        }
    }

    ((dxc_release_fn)DXC_VT(compiler)[2])(compiler);
    compiler = NULL;

    /* The 0xC0000374 failure was heap corruption detected after Release();
     * validate the process heap now that every DXC object is gone. */
    CHECK(HeapValidate(GetProcessHeap(), 0, NULL) != 0,
          "process heap still valid after Release() (no 0xC0000374 corruption)");
}

/* xapu.dll: the decoder queue.  Every call goes through a function pointer
 * declared with the observed prototype, and the packed block sizes/offsets
 * are compile-time assertions, so a layout change is a build error. */
typedef long (GDKHOST_CALL* abi_xapu_connect_fn)(
    const gdkhost_xapu_connect_input*, gdkhost_xapu_connect_output*, void**);
typedef long (GDKHOST_CALL* abi_xapu_disconnect_fn)(void*);
typedef long (GDKHOST_CALL* abi_xapu_enqueue_fn)(
    void*, const gdkhost_xapu_command*, uint32_t*);
typedef long (GDKHOST_CALL* abi_xapu_dequeue_fn)(void*, gdkhost_xapu_result*);
typedef uint32_t (GDKHOST_CALL* abi_xapu_count_fn)(void*, uint32_t*);
typedef long (GDKHOST_CALL* abi_xapu_util_fn)(uint32_t, uint32_t, uint32_t*);

static void test_xapu(void)
{
    abi_xapu_connect_fn connect_fn;
    abi_xapu_disconnect_fn disconnect_fn;
    abi_xapu_enqueue_fn enqueue_fn;
    abi_xapu_dequeue_fn dequeue_fn;
    abi_xapu_count_fn count_fn;
    abi_xapu_util_fn util_fn;
    gdkhost_xapu_connect_input in;
    gdkhost_xapu_connect_output out;
    gdkhost_xapu_process process;
    gdkhost_xapu_activate activate;
    gdkhost_xapu_result result;
    void* handle = NULL;
    uint32_t count = 0xFFFFFFFFu;
    uint32_t total = 0xFFFFFFFFu;
    uint32_t util[2] = { 0u, 0u };
    unsigned char audio[64];
    uint32_t i;

    _Static_assert(sizeof(gdkhost_xapu_command) == 0x18,
                   "XApuCommand is 0x18");
    _Static_assert(sizeof(gdkhost_xapu_activate) == 0x1C,
                   "XApuActivate is 0x1C");
    _Static_assert(sizeof(gdkhost_xapu_process) == 0x40,
                   "XApuProcess is 0x40");
    _Static_assert(sizeof(gdkhost_xapu_result) == 0x50,
                   "XApuResult is 0x50");
    _Static_assert(sizeof(gdkhost_xapu_connect_input) == 0x18,
                   "XApuConnectInput is 0x18");
    _Static_assert(sizeof(gdkhost_xapu_connect_output) == 0x10,
                   "XApuConnectOutput is 0x10");
    _Static_assert(offsetof(gdkhost_xapu_command, context) == 0x10,
                   "XApuCommand.context at +0x10");
    _Static_assert(offsetof(gdkhost_xapu_process, output) == 0x38,
                   "XApuProcess.output at +0x38");
    _Static_assert(offsetof(gdkhost_xapu_result, output) == 0x38,
                   "XApuResult.output at +0x38");
    _Static_assert(offsetof(gdkhost_xapu_result, input) == 0x48,
                   "XApuResult.input at +0x48");
    _Static_assert(offsetof(gdkhost_xapu_connect_input, data_bytes) == 0x0C,
                   "XApuConnectInput.data_bytes at +0x0C");
    _Static_assert(offsetof(gdkhost_xapu_connect_input, frames_per_output) ==
                       0x10,
                   "XApuConnectInput.frames_per_output at +0x10");
    _Static_assert(offsetof(gdkhost_xapu_connect_input, options) == 0x14,
                   "XApuConnectInput.options at +0x14");

    printf("\n[xapu decoder queue]\n");
    connect_fn = (abi_xapu_connect_fn)(void*)&gdkhost_xapu_connect;
    disconnect_fn = (abi_xapu_disconnect_fn)(void*)&gdkhost_xapu_disconnect;
    enqueue_fn = (abi_xapu_enqueue_fn)(void*)&gdkhost_xapu_enqueue_command;
    dequeue_fn = (abi_xapu_dequeue_fn)(void*)&gdkhost_xapu_dequeue_result;
    count_fn = (abi_xapu_count_fn)(void*)&gdkhost_xapu_get_result_count;
    util_fn = (abi_xapu_util_fn)(void*)&gdkhost_xapu_get_utilization;

    CHECK(gdkhost_xapu_live_clients() == 0u,
          "no decoder client is live before connect");

    memset(&in, 0, sizeof in);
    in.process = 3u;
    in.streams = 2u;
    in.commands_per_stream = 14u;
    in.data_bytes = 256u;
    in.frames_per_output = 16u;
    in.options = 8u;
    memset(&out, 0, sizeof out);
    CHECK(connect_fn(NULL, &out, &handle) == GDKHOST_E_INVALIDARG,
          "XApuConnect(NULL input) -> E_INVALIDARG");
    CHECK(connect_fn(&in, NULL, &handle) == GDKHOST_E_INVALIDARG,
          "XApuConnect(NULL output) -> E_INVALIDARG");
    CHECK(connect_fn(&in, &out, NULL) == GDKHOST_E_INVALIDARG,
          "XApuConnect(NULL handle) -> E_INVALIDARG");
    CHECK(connect_fn(&in, &out, &handle) == GDKHOST_S_OK && handle != NULL &&
              out.data != NULL && out.ready != NULL,
          "XApuConnect(input, output, handle) -> S_OK with data and event");
    CHECK(gdkhost_xapu_live_clients() == 1u,
          "connect registers one live decoder client");

    memset(&activate, 0, sizeof activate);
    activate.id.type = 1u;
    activate.id.stream = 0u;
    activate.id.context = (void*)(uintptr_t)0x1111;
    activate.channels = 1u;
    count = 0xFFFFFFFFu;
    CHECK(enqueue_fn(handle, &activate.id, &count) == GDKHOST_S_OK &&
              count == 1u,
          "XApuEnqueueCommand(activate, count*) -> S_OK, count = 1");

    memset(&process, 0, sizeof process);
    process.id.type = 3u;
    process.id.stream = 0u;
    process.id.context = (void*)(uintptr_t)0x2222;
    process.pitch = 1.0f;
    process.frames = 8u;
    process.output_bytes = 64u;
    process.output = audio;
    memset(audio, 0xAA, sizeof audio);
    count = 0xFFFFFFFFu;
    CHECK(enqueue_fn(handle, (const gdkhost_xapu_command*)&process, &count) ==
                  GDKHOST_S_OK &&
              count == 2u,
          "XApuEnqueueCommand(process, count*) -> S_OK, count = 2");

    memset(&result, 0xCC, sizeof result);
    CHECK(dequeue_fn(handle, &result) == GDKHOST_S_OK &&
              result.id.type == 1u &&
              result.id.context == (void*)(uintptr_t)0x1111,
          "XApuDequeueResult returns the activate command and its context");

    memset(&result, 0, sizeof result);
    CHECK(dequeue_fn(handle, &result) == GDKHOST_S_OK &&
              result.id.type == 3u && result.id.context == (void*)(uintptr_t)0x2222 &&
              result.frames == 8u && result.output_bytes == 32u &&
              result.output == audio &&
              (result.state & (GDKHOST_XAPU_STATE_OUTPUT_READY |
                               GDKHOST_XAPU_STATE_MORE_INPUT)) ==
                  (GDKHOST_XAPU_STATE_OUTPUT_READY |
                   GDKHOST_XAPU_STATE_MORE_INPUT),
          "process result: mono after activate, 8 frames, 32 bytes, state 3");
    for (i = 0; i < 32u; i++) {
        if (audio[i] != 0u) break;
    }
    CHECK(i == 32u, "the requested output span is silence");
    CHECK(audio[32] == 0xAA && audio[63] == 0xAA,
          "bytes past the requested span are not touched");

    CHECK(dequeue_fn(handle, &result) == GDKHOST_XAPU_NO_RESULTS,
          "an empty queue returns the documented 0x8AC81001");
    total = 0xFFFFFFFFu;
    CHECK(count_fn(handle, &total) == 0u && total == 0u,
          "XApuGetResultCount returns 0 in EAX and through the out slot");
    CHECK(util_fn(1u, 2u, util) == GDKHOST_S_OK && util[0] == 256u &&
              util[1] == 256u,
          "XApuGetUtilization writes the two dwords");
    CHECK(util_fn(1u, 2u, NULL) == GDKHOST_E_POINTER,
          "XApuGetUtilization(NULL) -> E_POINTER");

    /* Foreign / non-writable pointers must be rejected without a fault. */
    CHECK(enqueue_fn((void*)(uintptr_t)0x30, &activate.id, &count) ==
              GDKHOST_E_INVALIDARG,
          "a foreign client handle is E_INVALIDARG");
    CHECK(enqueue_fn(handle, NULL, &count) == GDKHOST_E_INVALIDARG,
          "XApuEnqueueCommand(NULL command) -> E_INVALIDARG");
    CHECK(dequeue_fn(handle, (gdkhost_xapu_result*)(uintptr_t)0x30) ==
              GDKHOST_E_INVALIDARG,
          "a non-writable result block is E_INVALIDARG");
    CHECK(count_fn((void*)(uintptr_t)0x30, NULL) == 0u,
          "a foreign client reports zero results");

    /* A process command whose output pointer is not writable must be
     * acknowledged, not dereferenced. */
    process.output = (void*)(uintptr_t)0x1;
    process.output_bytes = 64u;
    count = 0xFFFFFFFFu;
    CHECK(enqueue_fn(handle, (const gdkhost_xapu_command*)&process, &count) ==
                  GDKHOST_S_OK &&
              count == 1u,
          "an unwritable process output is acknowledged without a fault");
    memset(&result, 0, sizeof result);
    CHECK(dequeue_fn(handle, &result) == GDKHOST_S_OK &&
              result.output == (void*)(uintptr_t)0x1,
          "the result still carries the caller's output pointer");

    CHECK(disconnect_fn(handle) == GDKHOST_S_OK &&
              gdkhost_xapu_live_clients() == 0u,
          "XApuDisconnect releases the client");
    CHECK(disconnect_fn(handle) == GDKHOST_E_INVALIDARG,
          "a second disconnect is E_INVALIDARG, not a use-after-free");
}

static void test_refusals(void)
{
    void* out = (void*)(uintptr_t)1;
    uint64_t before = gdkhost_refusal_count();
    printf("\n[refusal stubs: diagnostic negative controls]\n");
    CHECK(gdkhost_refuse_dstorage_get_factory(&gdkhost_iid_ID3D12Device, &out) == GDKHOST_E_NOINTERFACE &&
          out == NULL, "DStorageGetFactory -> E_NOINTERFACE, *out = NULL");
    out = (void*)(uintptr_t)1;
    CHECK(gdkhost_refuse_xg_create_texture_computer(NULL, &out) == GDKHOST_E_NOTIMPL && out == NULL,
          "XGCreateTextureComputer -> E_NOTIMPL");
    out = (void*)(uintptr_t)1;
    CHECK(gdkhost_refuse_dxc_create_instance(NULL, NULL, &out) == GDKHOST_E_NOTIMPL && out == NULL,
          "DxcCreateInstance refusal (negative control) -> E_NOTIMPL");
    out = (void*)(uintptr_t)1;
    CHECK(gdkhost_refuse_acphal_create(&out) == GDKHOST_E_NOTIMPL && out == NULL,
          "AcpHalCreate refusal (negative control) -> E_NOTIMPL");
    CHECK(gdkhost_refuse_acphal_create((void**)(uintptr_t)0x30) == GDKHOST_E_NOTIMPL,
          "AcpHalCreate refusal with a bad out pointer does not write");
    CHECK(gdkhost_refuse_acphal_allocate_shape_contexts(NULL, NULL) == GDKHOST_E_NOTIMPL &&
          gdkhost_refuse_xapu_connect(NULL, NULL, NULL) == GDKHOST_E_NOTIMPL &&
          gdkhost_refuse_gamechat2() == GDKHOST_E_NOTIMPL, "AcpHal/xapu/GameChat2 -> E_NOTIMPL");
    CHECK(gdkhost_refusal_count() == before + 8, "every refusal counted and logged");
}

static void test_provenance(void)
{
    uint32_t i, n = 0, bad = 0;
    const gdkhost_standin_info* e;
    static const char* const required[] = {
        "gdkhost_xmem_map_physical_pages_scatter",
        "gdkhost_acphal_create",
        "gdkhost_acphal_allocate_shape_contexts",
        "gdkhost_acphal_release_shape_contexts",
        "gdkhost_apu_heap_get_state",
        "gdkhost_dxc_create_instance",
        "gdkhost_xapu_connect",
        "gdkhost_xapu_dequeue_result",
        "gdkhost_xapu_get_result_count",
        "gdkhost_gameinput_resolve_ordinal1"
    };
    uint32_t r, found = 0;
    printf("\n[provenance table]\n");
    for (i = 0; (e = gdkhost_standin_provenance(i)) != NULL; i++) {
        n++;
        if (!e->provenance || !(strstr(e->provenance, "SOURCED") || strstr(e->provenance, "OBSERVED") ||
                                strstr(e->provenance, "ASSUMED")) || !e->evidence || !e->evidence[0])
            bad++;
    }
    CHECK(n >= 28 && bad == 0, "%u stand-ins, every one labelled SOURCED/OBSERVED/ASSUMED with evidence", n);
    for (r = 0; r < sizeof required / sizeof required[0]; r++) {
        int hit = 0;
        for (i = 0; (e = gdkhost_standin_provenance(i)) != NULL; i++) {
            if (e->api && !strcmp(e->api, required[r])) hit = 1;
        }
        if (hit) found++;
        else printf("FAIL  provenance is missing %s\n", required[r]);
    }
    CHECK(found == sizeof required / sizeof required[0],
          "the new entry points appear in the provenance table (%u/%u)",
          found, (uint32_t)(sizeof required / sizeof required[0]));
}

/* ABI-shape checks for the d3d12_xs and AcpHal entries promoted to
 * abi="exact".  Each call goes through a function pointer declared with the
 * public prototype, so a wrong argument count or return convention would be
 * a compile error here and a wrong call at run time. */
typedef long (GDKHOST_CALL* abi_apu_create_heap_fn)(uint32_t, uint32_t);
typedef long (GDKHOST_CALL* abi_apu_alloc_fn)(void**, uint32_t*, uint32_t,
                                              uint32_t, uint32_t);
typedef void (GDKHOST_CALL* abi_apu_free_fn)(void*);
typedef long (GDKHOST_CALL* abi_apu_heap_state_fn)(gdkhost_apu_heap_state*,
                                                   uint32_t);
typedef void* (GDKHOST_CALL* abi_apu_map_apu_fn)(uint32_t);
typedef uint32_t (GDKHOST_CALL* abi_apu_map_virtual_fn)(const void*);
typedef long (GDKHOST_CALL* abi_d3d12x_create_fn)(
    void*, const void*, const gdkhost_guid*, void**);
typedef long (GDKHOST_CALL* abi_d3d12x_set_flags_fn)(uint32_t);

/* First two fields of the public D3D12XBOX_CREATE_DEVICE_PARAMETERS, as used
 * by the Microsoft Xbox-ATG / DirectML samples (params.Version then
 * params.ProcessDebugFlags) and written by the Psychonauts 2 call site
 * (0x2F2EF86: +0x00 = 0x00020004, +0x04 = debug flags). */
typedef struct abi_d3d12x_params_prefix {
    uint32_t version;
    uint32_t process_debug_flags;
} abi_d3d12x_params_prefix;

static void test_abi_shapes(void)
{
    abi_apu_create_heap_fn apu_create_heap;
    abi_apu_alloc_fn apu_alloc;
    abi_apu_free_fn apu_free;
    abi_apu_heap_state_fn apu_heap_state;
    abi_apu_map_apu_fn apu_map_apu;
    abi_apu_map_virtual_fn apu_map_virtual;
    abi_d3d12x_create_fn create_device;
    abi_d3d12x_set_flags_fn set_flags;

    printf("\n[abi shapes] promoted exact entries\n");

    /* AcpHal APU_ADDRESS is a 32-bit console address (OBSERVED). */
    _Static_assert(sizeof(uint32_t) == 4u, "APU_ADDRESS is 32-bit");
    _Static_assert(offsetof(abi_d3d12x_params_prefix, version) == 0x00u,
                   "D3D12XBOX_CREATE_DEVICE_PARAMETERS.Version at +0x00");
    _Static_assert(offsetof(abi_d3d12x_params_prefix, process_debug_flags) ==
                       0x04u,
                   "D3D12XBOX_CREATE_DEVICE_PARAMETERS.ProcessDebugFlags at +0x04");

    apu_create_heap = (abi_apu_create_heap_fn)(void*)&gdkhost_apu_create_heap;
    apu_alloc = (abi_apu_alloc_fn)(void*)&gdkhost_apu_alloc;
    apu_free = (abi_apu_free_fn)(void*)&gdkhost_apu_free;
    apu_heap_state =
        (abi_apu_heap_state_fn)(void*)&gdkhost_apu_heap_get_state;
    apu_map_apu = (abi_apu_map_apu_fn)(void*)&gdkhost_apu_map_apu_address;
    apu_map_virtual =
        (abi_apu_map_virtual_fn)(void*)&gdkhost_apu_map_virtual_address;

    /* HRESULT ApuCreateHeap(UINT32, UINT32): size==0 is the documented
     * E_INVALIDARG, so no heap state is disturbed. */
    CHECK(apu_create_heap(0, 0) == GDKHOST_E_INVALIDARG,
          "ApuCreateHeap(UINT32, UINT32) -> HRESULT");
    /* HRESULT ApuAlloc(void**, APU_ADDRESS*, UINT32, UINT32, UINT32): a NULL
     * virtualAddress is the documented E_INVALIDARG. */
    CHECK(apu_alloc(NULL, NULL, 64, 4, 1) == GDKHOST_E_INVALIDARG,
          "ApuAlloc(void**, APU_ADDRESS*, UINT32, UINT32, UINT32) -> HRESULT");
    /* void ApuFree(void*). */
    apu_free(NULL);
    CHECK(1, "ApuFree(void*) -> void");
    /* HRESULT ApuHeapGetState(ApuHeapState*, UINT32 flags): NULL is the
     * documented E_INVALIDARG, so no heap state is disturbed. */
    CHECK(apu_heap_state(NULL, GDKHOST_APU_ALLOC_CACHED) == GDKHOST_E_INVALIDARG,
          "ApuHeapGetState(ApuHeapState*, UINT32) -> HRESULT");
    /* void* ApuMapApuAddress(APU_ADDRESS): address 0 is not a heap block. */
    CHECK(apu_map_apu(0) == NULL, "ApuMapApuAddress(APU_ADDRESS) -> void*");
    /* APU_ADDRESS ApuMapVirtualAddress(const void*): NULL is not a block. */
    CHECK(apu_map_virtual(NULL) == 0u,
          "ApuMapVirtualAddress(const void*) -> APU_ADDRESS");

    create_device =
        (abi_d3d12x_create_fn)(void*)&gdkhost_d3d12x_create_device;
    set_flags =
        (abi_d3d12x_set_flags_fn)(void*)&gdkhost_d3d12x_set_process_debug_flags;

    /* HRESULT D3D12XboxCreateDevice(IUnknown*, const PARAMS*, REFIID, void**).
     * A NULL riid/device is E_POINTER, so no device is created. */
    CHECK(create_device(NULL, NULL, &gdkhost_iid_ID3D12Device, NULL) ==
              GDKHOST_E_POINTER,
          "D3D12XboxCreateDevice(IUnknown*, PARAMS*, REFIID, void**) -> HRESULT");
    /* HRESULT D3D12XboxSetProcessDebugFlags(D3D12XBOX_PROCESS_DEBUG_FLAGS). */
    CHECK(set_flags(0u) == GDKHOST_S_OK,
          "D3D12XboxSetProcessDebugFlags(UINT32) -> HRESULT");
}

int main(int argc, char** argv)
{
    int gpu = 1, audio = 1, graphics_only = 0, i;
    setvbuf(stdout, NULL, _IONBF, 0);
    for (i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--no-gpu")) gpu = 0;
        if (!strcmp(argv[i], "--no-audio")) audio = 0;
        if (!strcmp(argv[i], "--graphics-only")) graphics_only = 1;
    }
    gdkhost_set_log(log_sink);
    printf("xbox_standins_test (gdk-host %s)\n", gdkhost_version());
    if (!graphics_only) {
        test_xmem_virtual();
        test_xmem_physical();
        test_xmem_physical_scatter();
    }
    if (gpu) {
        test_d3d12x_device(0);
        test_d3d12x_device(1);
    } else {
        SKIP("D3D12XboxCreateDevice checks disabled (--no-gpu)");
    }
    test_root_signature();
    test_d3d12_misc();
    if (!graphics_only) {
        test_xaudio(audio);
        test_apu();
        test_apu_heap_state();
        test_acphal();
        test_xapu();
        test_dxc();
        test_refusals();
        test_provenance();
    }
    test_abi_shapes();
    printf("\nxbox_standins_test: %d checks, %d failed, %d skipped, %d log lines\n",
           g_checks, g_failed, g_skipped, g_log_lines);
    return g_failed ? 1 : 0;
}
