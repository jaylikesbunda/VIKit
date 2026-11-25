/* hosttest.c -- synthetic exercise of every gdk-host shim.
 *
 * No game data, no package binary, no retail process.  The only modules
 * loaded are the host's System32 d3d12.dll and XAudio2_9.dll.  XAudio2Create
 * is not called unless --audio-create is passed.
 */
#include "gdkhost/gdkhost.h"

#include <windows.h>
#include <stdio.h>
#include <string.h>

static LONG g_checks = 0;
static LONG g_failures = 0;
static LONG g_worker_failures = 0;
static int g_audio_create = 0;

static void check(int condition, const char* what)
{
    InterlockedIncrement(&g_checks);
    if (!condition) {
        InterlockedIncrement(&g_failures);
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
}

static void check_hr(gdkhost_hresult hr, gdkhost_hresult expected,
                     const char* what)
{
    if (hr != expected) {
        printf("FAIL  %s (hr=0x%08lX expected 0x%08lX)\n", what,
               (unsigned long)(uint32_t)hr, (unsigned long)(uint32_t)expected);
        InterlockedIncrement(&g_checks);
        InterlockedIncrement(&g_failures);
    } else {
        check(1, what);
    }
}

static int stats_zero(gdkhost_xmem_stats* s)
{
    memset(s, 0, sizeof(*s));
    return gdkhost_xmem_get_stats(s) == GDKHOST_S_OK;
}

static void test_xmem_basic(void)
{
    gdkhost_xmem_stats s;
    gdkhost_xmem_basic_information info;
    void* p;

    printf("\n[xmem] allocation, alignment and statistics\n");
    (void)gdkhost_xmem_reset_stats();
    check(stats_zero(&s), "stats read after reset");
    check(s.live_blocks == 0 && s.live_bytes == 0 && s.total_allocations == 0,
          "stats start at zero");

    p = gdkhost_xmem_alloc(1024u * 1024u, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    check(p != NULL, "alloc 1 MiB");
    if (!p) return;
    check(((uintptr_t)p & (64u * 1024u - 1u)) == 0,
          "default allocation is 64 KiB aligned");
    memset(p, 0xA5, 1024u * 1024u);
    check(((unsigned char*)p)[0] == 0xA5 &&
          ((unsigned char*)p)[1024u * 1024u - 1u] == 0xA5,
          "allocation is writable");

    check(stats_zero(&s), "stats read with one live block");
    check(s.live_blocks == 1 && s.live_bytes == 1024u * 1024u,
          "live block count and bytes");
    check(s.total_allocations == 1 && s.peak_bytes >= 1024u * 1024u,
          "allocation counter and peak");
    check(s.reserved_bytes >= 1024u * 1024u &&
          s.committed_bytes >= 1024u * 1024u,
          "reserved/committed accounting");

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check(gdkhost_xmem_virtual_query_ex(NULL, p, &info, sizeof info) == GDKHOST_TRUE,
          "VirtualQuery on owned block");
    check(info.is_owned == 1 && info.state == MEM_COMMIT &&
          info.region_size >= 1024u * 1024u,
          "owned block is committed and region-sized");
    check(info.allocation_base != NULL &&
          (unsigned char*)p >= (unsigned char*)info.allocation_base,
          "allocation base encloses the user pointer");
    check(info.gpu_access == 0 && info.is_gpu_visible == 0,
          "CPU allocation is not GPU-readable");

    gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_OK, "free reports success");
    check(stats_zero(&s), "stats read after free");
    check(s.live_blocks == 0 && s.live_bytes == 0,
          "free returns live counters to zero");
    check(s.peak_bytes >= 1024u * 1024u, "peak survives free");

    p = gdkhost_xmem_alloc_aligned(4096u, 256u * 1024u,
                                   GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    check(p != NULL, "explicit aligned alloc");
    if (p) {
        check(((uintptr_t)p & (256u * 1024u - 1u)) == 0,
              "explicit 256 KiB alignment honoured");
        gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    }
}

static void test_xmem_attributes(void)
{
    gdkhost_xmem_stats s;
    gdkhost_xmem_basic_information info;
    uint64_t attrs;
    void* p;

    printf("\n[xmem] host attribute encoding and opaque console words\n");
    (void)gdkhost_xmem_reset_stats();

    attrs = GDKHOST_MAKE_XALLOC_ATTRIBUTES(
        7u, GDKHOST_XALLOC_FLAG_ZERO, GDKHOST_XMEM_MEMTYPE_DEFAULT,
        GDKHOST_XMEM_PAGESIZE_64K, GDKHOST_XMEM_ALIGN_1M) |
        GDKHOST_XALLOC_POOL(GDKHOST_XMEM_POOL_TITLE);
    p = gdkhost_xmem_alloc(64u * 1024u, attrs);
    check(p != NULL, "alloc with host XALLOC attributes");
    if (p) {
        check(((uintptr_t)p & (1024u * 1024u - 1u)) == 0,
              "alignment code 1 MiB honoured");
        memset(&info, 0, sizeof info);
        info.struct_size = (uint32_t)sizeof info;
        check(gdkhost_xmem_virtual_query_ex(NULL, p, &info, sizeof info) == GDKHOST_TRUE,
              "query attributed block");
        check(info.attributes == attrs, "raw attributes preserved");
        check(info.allocator_id == 7u, "allocator id decoded");
        check(info.pool == GDKHOST_XMEM_POOL_TITLE, "pool decoded");
        check(stats_zero(&s), "stats read for attributed block");
        check(s.pool_bytes[GDKHOST_XMEM_POOL_TITLE] == 64u * 1024u,
              "pool accounting");
        gdkhost_xmem_free(p, attrs);
    }

    /* Write-combine is a host page-protection approximation, not GPU
     * coherency.  It is still useful to prove the memtype selector is wired. */
    attrs = GDKHOST_MAKE_XALLOC_ATTRIBUTES(
        0u, 0, GDKHOST_XMEM_MEMTYPE_WRITECOMBINE,
        GDKHOST_XMEM_PAGESIZE_DEFAULT, GDKHOST_XMEM_ALIGN_DEFAULT);
    p = gdkhost_xmem_alloc(4096u, attrs);
    check(p != NULL, "alloc with write-combine memtype");
    if (p) {
        MEMORY_BASIC_INFORMATION mbi;
        memset(&mbi, 0, sizeof mbi);
        check(VirtualQuery(p, &mbi, sizeof mbi) != 0 &&
              mbi.State == MEM_COMMIT,
              "write-combine allocation remains committed/queryable");
        gdkhost_xmem_free(p, attrs);
    }

    /* A console attribute word has bits outside our host encoding.  It must
     * be treated as opaque rather than misdecoded. */
    attrs = 0x8000000000000001ull;
    p = gdkhost_xmem_alloc(4096u, attrs);
    check(p != NULL, "alloc with opaque console attribute word");
    if (p) {
        memset(&info, 0, sizeof info);
        info.struct_size = (uint32_t)sizeof info;
        check(gdkhost_xmem_virtual_query_ex(NULL, p, &info, sizeof info) == GDKHOST_TRUE,
              "query opaque block");
        check(info.attributes == attrs, "opaque attributes preserved");
        check(info.allocator_id == 0u, "opaque word is not misdecoded");
        check(((uintptr_t)p & (64u * 1024u - 1u)) == 0,
              "opaque word falls back to 64 KiB alignment");
        gdkhost_xmem_free(p, attrs);
    }
}

static void test_xmem_console_attributes(void)
{
    gdkhost_xalloc_decoded d;
    gdkhost_xmem_basic_information info;
    uint64_t made;
    void* p;

    printf("\n[xmem] recovered console XALLOC words and GPU-visibility contract\n");

    check(gdkhost_xalloc_decode(GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
                                &d) == GDKHOST_TRUE,
          "decode the FSR4/ACO staging word");
    check(d.is_known_word == 1u, "FSR4 word is a known shipped word");
    check(d.allocator_id == 0u && d.allocator_class == 0u,
          "FSR4 allocator 0 is the game range");
    check(d.page_size_code == GDKHOST_XALLOC_PAGESIZE_64KB &&
          d.page_size_bytes == 65536u,
          "FSR4 page size is 64 KiB");
    check(d.alignment_code == 8u && d.alignment_bytes == 256u,
          "FSR4 alignment is 256 bytes (log2 code 8)");
    check(d.memory_type == GDKHOST_XALLOC_MEMTYPE_GRAPHICS_5,
          "FSR4 memory type is GRAPHICS_5");
    check(d.gpu_visible == 1u && d.cpu_visible == 1u,
          "FSR4 word is GPU-visible and CPU-addressable");
    check(d.reserved_bits_nonzero == 0u, "FSR4 reserved bits are zero");

    check(gdkhost_xalloc_decode(GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP,
                                &d) == GDKHOST_TRUE,
          "decode the Bink/RAD heap word");
    check(d.is_known_word == 1u, "Bink word is a known shipped word");
    check(d.allocator_id == 0xE5u && d.allocator_class == 2u,
          "Bink allocator 229 is in the middleware range");
    check(d.page_size_code == GDKHOST_XALLOC_PAGESIZE_4KB &&
          d.page_size_bytes == 4096u,
          "Bink page size is 4 KiB");
    check(d.alignment_code == 5u && d.alignment_bytes == 32u,
          "Bink alignment is 32 bytes (log2 code 5)");
    check(d.memory_type == GDKHOST_XALLOC_MEMTYPE_HEAP,
          "Bink memory type is HEAP");
    check(d.gpu_visible == 0u, "Bink word is not GPU-visible");

    made = gdkhost_xalloc_make_attributes(229, GDKHOST_XALLOC_MEMTYPE_HEAP,
                                          GDKHOST_XALLOC_PAGESIZE_4KB,
                                          32, 0);
    check(made == GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP,
          "attribute encoder reproduces the Bink word");
    made = gdkhost_xalloc_make_attributes(0,
                                          GDKHOST_XALLOC_MEMTYPE_GRAPHICS_5,
                                          GDKHOST_XALLOC_PAGESIZE_64KB,
                                          256, 0);
    check(made == GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
          "attribute encoder reproduces the FSR4 word");

    check(gdkhost_xalloc_decode(0x8000000000000001ull, &d) == GDKHOST_TRUE &&
          d.reserved_bits_nonzero == 1u,
          "reserved bits mark a word as outside the recovered layout");

    /* A console HEAP word is ordinary CPU memory and must not claim GPU
     * readability. */
    p = gdkhost_xmem_alloc(64u * 1024u, GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP);
    check(p != NULL, "alloc with the Bink HEAP word");
    if (p) {
        memset(&info, 0, sizeof info);
        info.struct_size = (uint32_t)sizeof info;
        check(gdkhost_xmem_virtual_query_ex(NULL, p, &info, sizeof info) == GDKHOST_TRUE &&
              info.gpu_access == 0 && info.is_gpu_visible == 0,
              "Bink HEAP word is reported not GPU-readable");
        check(info.allocator_id == 0xE5u && info.memory_type == 0u,
              "Bink allocator id and memory type are reported");
        gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP);
    }

    /* Without an installed device a GPU-visible word must fail rather than
     * silently pretend the memory is GPU-readable. */
    gdkhost_xmem_gpu_set_auto_init(GDKHOST_FALSE);
    p = gdkhost_xmem_alloc_ex(4096u, 0,
                              GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
                              GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
    check(p == NULL, "GPU-visible word without a device fails");
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_NO_GPU_DEVICE,
          "no-device reason is honest");
    gdkhost_xmem_gpu_set_auto_init(GDKHOST_TRUE);
}

static void test_xmem_failures(void)
{
    gdkhost_xmem_stats s;
    gdkhost_xmem_basic_information info;
    gdkhost_xmem_working_set_statistics ws;
    void* p;
    int local = 0;
    int err;

    printf("\n[xmem] failure modes\n");
    (void)gdkhost_xmem_reset_stats();
    (void)stats_zero(&s);

    p = gdkhost_xmem_alloc(0, 0);
    check(p == NULL, "zero-size allocation fails");
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_INVALID_SIZE,
          "zero-size reason is invalid size");

    p = gdkhost_xmem_alloc((gdkhost_size)-1, 0);
    check(p == NULL, "absurd-size allocation fails");
    err = gdkhost_xmem_last_error();
    check(err == GDKHOST_XMEM_ERR_INVALID_SIZE ||
          err == GDKHOST_XMEM_ERR_OUT_OF_MEMORY,
          "absurd-size reason is invalid/out-of-memory");

    (void)stats_zero(&s);
    check(s.failed_allocations >= 2u, "failed allocations are counted");

    gdkhost_xmem_free(NULL, 0);
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_OK,
          "free(NULL) is a no-op success");

    p = gdkhost_xmem_alloc(4096u, 0);
    check(p != NULL, "alloc for double-free test");
    if (p) {
        gdkhost_xmem_free(p, 0);
        gdkhost_xmem_free(p, 0);
        err = gdkhost_xmem_last_error();
        check(err == GDKHOST_XMEM_ERR_FOREIGN_POINTER ||
              err == GDKHOST_XMEM_ERR_DOUBLE_FREE,
              "double free is rejected safely");
    }

    gdkhost_xmem_free(&local, 0);
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_FOREIGN_POINTER,
          "foreign pointer is rejected safely");

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check(gdkhost_xmem_virtual_query_ex(NULL, &local, &info, sizeof info) == GDKHOST_TRUE,
          "VirtualQuery on foreign committed memory");
    check(info.is_owned == 0 && info.state == MEM_COMMIT,
          "foreign memory is committed but not owned");
    check(info.gpu_access == 0,
          "foreign memory is reported not GPU-readable");

    /* Freed XMem memory must be rejected, not reported as free-but-usable. */
    p = gdkhost_xmem_alloc(4096u, 0);
    check(p != NULL, "alloc for freed-query control");
    if (p) {
        gdkhost_xmem_free(p, 0);
        memset(&info, 0, sizeof info);
        info.struct_size = (uint32_t)sizeof info;
        check(gdkhost_xmem_virtual_query_ex(NULL, p, &info, sizeof info) == GDKHOST_FALSE,
              "VirtualQuery rejects freed memory");
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_FREED,
              "freed-memory reason is recorded");
    }

    check(gdkhost_xmem_virtual_query_ex(NULL, &local, &info, 4) == GDKHOST_FALSE,
          "VirtualQuery rejects a short struct");
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_NOT_OWNED,
          "short-struct reason recorded");

    {
        /* Console callers pass a 0x40-byte buffer; junk after it must stay. */
        unsigned char guard[0x40 + 0x80];
        size_t k;
        int intact = 1;
        memset(guard, 0xFF, sizeof guard);
        check(gdkhost_xmem_virtual_query(NULL, &local,
                  (gdkhost_xmem_basic_information*)guard) == GDKHOST_TRUE,
              "console-sized VirtualQuery succeeds with junk after the buffer");
        for (k = 0x40; k < sizeof guard; ++k)
            if (guard[k] != 0xFF) intact = 0;
        check(intact, "console-sized VirtualQuery writes nothing past 0x40");
    }

    memset(&info, 0, sizeof info);
    check(gdkhost_xmem_virtual_query_ex((gdkhost_handle)(uintptr_t)0x1234,
                                     &local, &info, sizeof info) == GDKHOST_FALSE,
          "VirtualQuery rejects a remote process handle");
    check(GetLastError() == ERROR_INVALID_HANDLE,
          "remote-handle error is ERROR_INVALID_HANDLE");

    check(gdkhost_xmem_get_working_set_statistics(0, NULL) == GDKHOST_FALSE,
          "working-set stats reject NULL");
    /* The console ABI reads nothing, so it cannot reject a tag it never
     * looks at.  The bounded host form, which asks for the host extension,
     * is what validates struct_size/version. */
    memset(&ws, 0, sizeof ws);
    ws.struct_size = 4;
    check(gdkhost_xmem_get_working_set_statistics_ex(0, &ws, sizeof ws) ==
              GDKHOST_FALSE,
          "working-set stats reject a short struct");
    memset(&ws, 0, sizeof ws);
    ws.version = 99;
    check(gdkhost_xmem_get_working_set_statistics_ex(0, &ws, sizeof ws) ==
              GDKHOST_FALSE,
          "working-set stats reject a bad version");
    memset(&ws, 0, sizeof ws);
    check(gdkhost_xmem_get_working_set_statistics(0, &ws) == GDKHOST_TRUE,
          "the console form accepts an untagged buffer");
}

static void test_xmem_protection(void)
{
    MEMORY_BASIC_INFORMATION mbi;
    void* p;

    printf("\n[xmem] page protection requests\n");
    (void)gdkhost_xmem_reset_stats();

    p = gdkhost_xmem_alloc(
        8192u, GDKHOST_MAKE_XALLOC_ATTRIBUTES(
                   0u, 0, GDKHOST_XMEM_MEMTYPE_DEFAULT,
                   GDKHOST_XMEM_PAGESIZE_DEFAULT, GDKHOST_XMEM_ALIGN_DEFAULT) |
               GDKHOST_XALLOC_PROTECT(GDKHOST_XMEM_PROTECT_READONLY));
    check(p != NULL, "read-only allocation");
    if (p) {
        check(VirtualQuery(p, &mbi, sizeof mbi) != 0 &&
              mbi.Protect == PAGE_READONLY,
              "read-only allocation has PAGE_READONLY user pages");
        gdkhost_xmem_free(p, 0);
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_OK,
              "read-only allocation frees cleanly");
    }

    p = gdkhost_xmem_alloc(
        8192u, GDKHOST_MAKE_XALLOC_ATTRIBUTES(
                   0u, 0, GDKHOST_XMEM_MEMTYPE_DEFAULT,
                   GDKHOST_XMEM_PAGESIZE_DEFAULT, GDKHOST_XMEM_ALIGN_DEFAULT) |
               GDKHOST_XALLOC_PROTECT(GDKHOST_XMEM_PROTECT_NOACCESS));
    check(p != NULL, "no-access allocation");
    if (p) {
        check(VirtualQuery(p, &mbi, sizeof mbi) != 0 &&
              mbi.Protect == PAGE_NOACCESS,
              "no-access allocation has PAGE_NOACCESS user pages");
        gdkhost_xmem_free(p, 0);
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_OK,
              "no-access allocation frees cleanly");
    }
}

static void test_xmem_working_set(void)
{
    gdkhost_xmem_working_set_statistics ws;
    gdkhost_xmem_stats s;
    void* p;

    printf("\n[xmem] working-set statistics\n");
    (void)gdkhost_xmem_reset_stats();
    p = gdkhost_xmem_alloc(1024u * 1024u, 0);
    check(p != NULL, "alloc for working-set test");

    memset(&ws, 0, sizeof ws);
    /* The host extension (flags_used, partitions_available, v2 GPU fields)
     * lives past the 0x80-byte console prefix, so the bounded form is used. */
    check(gdkhost_xmem_get_working_set_statistics_ex(
              GDKHOST_XMEM_WORKING_SET_ALL, &ws, sizeof ws) == GDKHOST_TRUE,
          "ALL working-set stats succeed");
    check(ws.struct_size == sizeof ws && ws.version ==
          GDKHOST_XMEM_WORKING_SET_STATISTICS_VERSION,
          "working-set struct is tagged");
    check(ws.working_set_size > 0, "process working set is non-zero");
    check((ws.partitions_available & GDKHOST_XMEM_WS_HAVE_PROCESS) != 0,
          "process partition is available");
    check(ws.title_working_set >= 1024u * 1024u,
          "title working set includes the block");
    check(ws.title_commit >= 1024u * 1024u,
          "title commit includes the block");
    check(ws.total_commit_limit == 0 || ws.total_commit_limit >=
          ws.total_commit_used,
          "commit limit is sane when reported");

    (void)stats_zero(&s);
    check(ws.title_working_set == s.live_bytes,
          "title working set matches arena stats");

    memset(&ws, 0, sizeof ws);
    check(gdkhost_xmem_get_working_set_statistics_ex(
              GDKHOST_XMEM_WORKING_SET_TITLE, &ws, sizeof ws) == GDKHOST_TRUE,
          "TITLE-only working-set stats succeed");
    check(ws.working_set_size == 0, "TITLE-only does not query the process");
    check((ws.partitions_available & GDKHOST_XMEM_WS_HAVE_PROCESS) == 0,
          "TITLE-only reports only the title partition");

    gdkhost_xmem_free(p, 0);
}

static void test_xmem_reset_live(void)
{
    gdkhost_xmem_stats s;
    void* p;

    printf("\n[xmem] statistics reset with a live block\n");
    (void)gdkhost_xmem_reset_stats();
    p = gdkhost_xmem_alloc(4096u, 0);
    check(p != NULL, "alloc before stats reset");
    check(gdkhost_xmem_reset_stats() == GDKHOST_S_OK, "stats reset");
    (void)stats_zero(&s);
    check(s.live_blocks == 1 && s.live_bytes == 4096u,
          "reset preserves live counters");
    check(s.total_allocations == 0, "reset clears lifetime counters");
    check(s.peak_bytes == s.live_bytes, "reset sets peak to live");
    gdkhost_xmem_free(p, 0);
}

typedef struct worker_arg {
    int id;
} worker_arg;

static DWORD WINAPI worker_main(LPVOID parameter)
{
    worker_arg* arg = (worker_arg*)parameter;
    int i;
    (void)arg;
    for (i = 0; i < 500; ++i) {
        void* p = gdkhost_xmem_alloc(4096u, 0);
        if (!p) {
            InterlockedIncrement(&g_worker_failures);
            return 1;
        }
        memset(p, (unsigned char)i, 4096u);
        gdkhost_xmem_free(p, 0);
    }
    return 0;
}

static void test_xmem_threads(void)
{
    HANDLE threads[4];
    worker_arg args[4];
    int i;
    gdkhost_xmem_stats s;

    printf("\n[xmem] concurrent allocation/free\n");
    (void)gdkhost_xmem_reset_stats();
    memset(threads, 0, sizeof threads);
    for (i = 0; i < 4; ++i) {
        args[i].id = i;
        threads[i] = CreateThread(NULL, 0, worker_main, &args[i], 0, NULL);
        check(threads[i] != NULL, "worker thread created");
    }
    for (i = 0; i < 4; ++i) {
        if (threads[i]) {
            WaitForSingleObject(threads[i], INFINITE);
            CloseHandle(threads[i]);
        }
    }
    check(g_worker_failures == 0, "worker threads had no allocation failure");
    (void)stats_zero(&s);
    check(s.live_blocks == 0 && s.live_bytes == 0,
          "thread stress leaves no live blocks");
    check(s.total_allocations >= 2000u, "thread stress counted allocations");
}

static void test_d3d12(void)
{
    gdkhost_d3d12_info info;
    gdkhost_d3d12_versioned_root_signature_desc desc;
    gdkhost_d3d12_root_signature_view view;
    void* blob = NULL;
    void* error_blob = NULL;
    void* deserializer = NULL;
    gdkhost_hresult hr;

    printf("\n[d3d12_xs] export probe and root-signature round-trip\n");
#if !GDKHOST_ENABLE_HOST_BACKENDS
    (void)info;
    (void)view;
    (void)hr;
    {
        unsigned char fake_blob[4] = { 'R', 'T', 'S', '0' };
        check(gdkhost_d3d12_available() == GDKHOST_FALSE,
              "hermetic build reports d3d12 unavailable");
        memset(&desc, 0, sizeof desc);
        desc.version = GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_0;
        blob = NULL;
        error_blob = NULL;
        check(gdkhost_d3d12_serialize_versioned_root_signature(
                  &desc, &blob, &error_blob) == GDKHOST_E_NOTIMPL,
              "hermetic d3d12 serialization returns E_NOTIMPL");
        check(blob == NULL && error_blob == NULL,
              "hermetic d3d12 serialization produces no blob");
        deserializer = NULL;
        check(gdkhost_d3d12_create_root_signature_deserializer(
                  fake_blob, sizeof fake_blob,
                  &gdkhost_iid_ID3D12RootSignatureDeserializer,
                  &deserializer) == GDKHOST_E_NOTIMPL,
              "hermetic d3d12 deserialization returns E_NOTIMPL");
        check(deserializer == NULL,
              "hermetic d3d12 deserialization produces no object");
    }
    return;
#else
    check(gdkhost_d3d12_available() == GDKHOST_TRUE,
          "d3d12 host module is available");

    memset(&info, 0, sizeof info);
    check(gdkhost_d3d12_get_info(&info) == GDKHOST_S_OK, "d3d12 info");
    check(info.module_loaded == 1u, "d3d12.dll loaded from System32");
    check(info.serialize_versioned_root_signature == 1u,
          "D3D12SerializeVersionedRootSignature present");
    check(info.create_root_signature_deserializer == 1u,
          "D3D12CreateRootSignatureDeserializer present");
    check(info.create_device == 1u, "D3D12CreateDevice present");
    check(info.get_debug_interface == 1u, "D3D12GetDebugInterface present");
    check(info.get_interface == 1u, "D3D12GetInterface present");

    memset(&desc, 0, sizeof desc);
    desc.version = GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_0;
    hr = gdkhost_d3d12_serialize_versioned_root_signature(
        &desc, &blob, &error_blob);
    check_hr(hr, GDKHOST_S_OK, "serialize empty 1.0 root signature");
    check(blob != NULL, "serialization returned a blob");
    check(blob && gdkhost_d3d12_blob_data(blob) != NULL,
          "blob data pointer is non-NULL");
    check(blob && gdkhost_d3d12_blob_size(blob) >= 4u,
          "blob size is non-trivial");
    if (blob && gdkhost_d3d12_blob_size(blob) >= 4u) {
        const unsigned char* data =
            (const unsigned char*)gdkhost_d3d12_blob_data(blob);
        printf("      blob magic: %.4s size=%llu\n", (const char*)data,
               (unsigned long long)gdkhost_d3d12_blob_size(blob));
        check(data[0] == 'D' && data[1] == 'X' && data[2] == 'B' &&
              data[3] == 'C',
              "blob is a DXBC container (D3D12 serialized root signature)");
    }

    hr = gdkhost_d3d12_create_root_signature_deserializer(
        gdkhost_d3d12_blob_data(blob), gdkhost_d3d12_blob_size(blob),
        &gdkhost_iid_ID3D12RootSignatureDeserializer, &deserializer);
    check_hr(hr, GDKHOST_S_OK, "deserialize the serialized blob");
    check(deserializer != NULL, "deserializer object is non-NULL");
    if (deserializer) {
        memset(&view, 0, sizeof view);
        check_hr(gdkhost_d3d12_deserializer_get_desc(
                     deserializer, &view), GDKHOST_S_OK,
                 "read the deserialized descriptor");
        check(view.num_parameters == 0u,
              "round-trip descriptor has zero parameters");
        check(view.num_static_samplers == 0u,
              "round-trip descriptor has zero static samplers");
        gdkhost_d3d12_release(deserializer);
    }
    gdkhost_d3d12_release(blob);
    gdkhost_d3d12_release(error_blob);
    gdkhost_d3d12_release(NULL);
    check(1, "COM release helpers are NULL-safe");

    /* 1.1 has the same host desc layout; serialization exercises the forward
     * without needing a device. */
    memset(&desc, 0, sizeof desc);
    desc.version = GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_1;
    blob = NULL;
    error_blob = NULL;
    check_hr(gdkhost_d3d12_serialize_versioned_root_signature(
                 &desc, &blob, &error_blob), GDKHOST_S_OK,
             "serialize empty 1.1 root signature");
    check(blob != NULL, "1.1 serialization returned a blob");
    gdkhost_d3d12_release(blob);
    gdkhost_d3d12_release(error_blob);

    blob = (void*)0x1;
    error_blob = (void*)0x1;
    check_hr(gdkhost_d3d12_serialize_versioned_root_signature(
                 NULL, &blob, &error_blob), GDKHOST_E_INVALIDARG,
             "NULL desc is rejected");
    check(blob == NULL && error_blob == NULL,
          "rejected serialization clears output pointers");

    deserializer = (void*)0x1;
    check_hr(gdkhost_d3d12_create_root_signature_deserializer(
                 NULL, 0, &gdkhost_iid_ID3D12RootSignatureDeserializer,
                 &deserializer), GDKHOST_E_INVALIDARG,
             "NULL/zero-size deserializer input is rejected");
    check(deserializer == NULL,
          "rejected deserialization clears the output pointer");
#endif
}

static void test_xaudio2(void)
{
    gdkhost_xaudio2_info info;
    void* ordinal1;
    void* named;
    void* createfx;
    gdkhost_IXAudio2* engine = NULL;
    gdkhost_hresult hr;

    printf("\n[XAudio2_9] ordinal 1 mapping\n");
#if !GDKHOST_ENABLE_HOST_BACKENDS
    (void)info;
    (void)ordinal1;
    (void)named;
    (void)createfx;
    (void)hr;
    check(gdkhost_xaudio2_available() == GDKHOST_FALSE,
          "hermetic build reports XAudio2 unavailable");
    check(gdkhost_xaudio2_create(&engine, 0,
                                 GDKHOST_XAUDIO2_DEFAULT_PROCESSOR)
              == GDKHOST_E_NOTIMPL,
          "hermetic XAudio2Create returns E_NOTIMPL");
    check(engine == NULL, "hermetic XAudio2Create produces no engine");
    return;
#else
    check(gdkhost_xaudio2_available() == GDKHOST_TRUE,
          "XAudio2_9 host module is available");

    memset(&info, 0, sizeof info);
    check(gdkhost_xaudio2_get_info(&info) == GDKHOST_S_OK, "XAudio2 info");
    check(info.module_loaded == 1u, "XAudio2_9.dll loaded from System32");
    check(info.ordinal1_resolved == 1u, "ordinal 1 resolves");
    check(info.named_create_resolved == 1u, "named XAudio2Create resolves");
    check(info.ordinal1_matches_named == 1u,
          "ordinal 1 pointer == named XAudio2Create pointer");
    check(info.ordinal1_name && strcmp(info.ordinal1_name, "XAudio2Create") == 0,
          "ordinal 1 name is XAudio2Create");

    ordinal1 = gdkhost_xaudio2_resolve_ordinal1();
    named = gdkhost_xaudio2_resolve_named("XAudio2Create");
    check(ordinal1 != NULL, "resolve ordinal 1 returns a pointer");
    check(ordinal1 == named, "ordinal resolver and named resolver agree");

    createfx = gdkhost_xaudio2_resolve_named("CreateFX");
    check(createfx != NULL, "CreateFX (ordinal 4) resolves by name");

    if (g_audio_create) {
        printf("      --audio-create: calling XAudio2Create\n");
        hr = gdkhost_xaudio2_create(&engine, 0,
                                    GDKHOST_XAUDIO2_DEFAULT_PROCESSOR);
        printf("      XAudio2Create hr=0x%08lX engine=%p\n",
               (unsigned long)(uint32_t)hr, (void*)engine);
        if (hr == GDKHOST_S_OK) {
            check(engine != NULL, "XAudio2Create returned an engine");
            gdkhost_xaudio2_release(engine);
            check(1, "IXAudio2 release is NULL-safe after creation");
        } else {
            /* A headless session may legitimately have no audio endpoint. */
            check(engine == NULL, "failed XAudio2Create leaves engine NULL");
        }
    } else {
        printf("      XAudio2Create not called (pass --audio-create to "
               "exercise device creation)\n");
    }
#endif
}

static void test_selftest(void)
{
    uint32_t checks = 0;
    uint32_t failed = 0;
    printf("\n[library] gdkhost_selftest\n");
    check_hr(gdkhost_selftest(&checks, &failed), GDKHOST_S_OK,
             "gdkhost_selftest returns S_OK");
    printf("      internal checks: %u, failed: %u\n", checks, failed);
    check(failed == 0, "gdkhost_selftest reports zero failures");
}

int main(int argc, char** argv)
{
    int i;
    for (i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--audio-create") == 0) g_audio_create = 1;
        else if (strcmp(argv[i], "--help") == 0) {
            printf("usage: hosttest [--audio-create]\n");
            return 0;
        } else {
            printf("unknown argument: %s\n", argv[i]);
            return 2;
        }
    }

    printf("gdk-host %s host test\n", gdkhost_version());
    printf("host backends: %s\n",
           GDKHOST_ENABLE_HOST_BACKENDS ? "enabled" : "disabled");

    test_selftest();
    test_xmem_basic();
    test_xmem_attributes();
    test_xmem_console_attributes();
    test_xmem_failures();
    test_xmem_protection();
    test_xmem_working_set();
    test_xmem_reset_live();
    test_xmem_threads();
    test_d3d12();
    test_xaudio2();

    printf("\n--- summary ---\n");
    printf("checks: %ld  failures: %ld\n", (long)g_checks, (long)g_failures);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
