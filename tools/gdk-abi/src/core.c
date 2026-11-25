/* core.c -- logging, version, spin lock, and the stub-layer self test. */
#include "gdkabi_internal.h"

#include <stdarg.h>

/* ------------------------------------------------------------------ */
/* logging                                                            */
/* ------------------------------------------------------------------ */
static gdkabi_log_fn g_log_fn = NULL;

void GDKABI_CALL gdkabi_set_log(gdkabi_log_fn fn) { g_log_fn = fn; }

void GDKABI_CALL gdkabi_log(int level, const char* message)
{
    char line[1024];
    if (!message) return;
    if (g_log_fn) { g_log_fn(level, message); return; }
#if GDKABI_ENABLE_DIAGNOSTICS
    (void)snprintf(line, sizeof line, "[gdkabi:%d] %s\n", level, message);
    fputs(line, stderr);
#else
    (void)level; (void)line;
#endif
}

const char* GDKABI_CALL gdkabi_version(void) { return "1.0.0"; }

/* ------------------------------------------------------------------ */
/* spin lock                                                          */
/* ------------------------------------------------------------------ */
#if defined(_WIN32)
static volatile long g_spin = 0;
void gdkabi_lock(void)
{
    while (InterlockedCompareExchange(&g_spin, 1, 0) != 0) { Sleep(0); }
}
void gdkabi_unlock(void) { InterlockedExchange(&g_spin, 0); }
#else
static volatile int g_spin = 0;
void gdkabi_lock(void)
{
    while (__sync_lock_test_and_set(&g_spin, 1)) { /* spin */ }
}
void gdkabi_unlock(void) { __sync_lock_release(&g_spin); }
#endif

/* ------------------------------------------------------------------ */
/* host module loading (never the package directory)                  */
/* ------------------------------------------------------------------ */
void* gdkabi_host_load(const char* module_name)
{
#if defined(_WIN32)
    /* 0x0800 == LOAD_LIBRARY_SEARCH_SYSTEM32 */
    return (void*)LoadLibraryExA(module_name, NULL, 0x0800);
#else
    (void)module_name;
    return NULL;
#endif
}

void* gdkabi_host_symbol(void* module, const char* name)
{
#if defined(_WIN32)
    return (void*)GetProcAddress((HMODULE)module, name);
#else
    (void)module; (void)name;
    return NULL;
#endif
}

void* gdkabi_host_symbol_ordinal(void* module, unsigned ordinal)
{
#if defined(_WIN32)
    return (void*)GetProcAddress((HMODULE)module, (LPCSTR)(ULONG_PTR)ordinal);
#else
    (void)module; (void)ordinal;
    return NULL;
#endif
}

void gdkabi_host_unload(void* module)
{
#if defined(_WIN32)
    if (module) FreeLibrary((HMODULE)module);
#else
    (void)module;
#endif
}

void gdkabi_com_release(void* object)
{
    typedef unsigned long (GDKABI_CALL *release_fn)(void*);
    void** vtbl;
    if (!object) return;
    vtbl = *(void***)object;
    if (vtbl && vtbl[2]) {
        ((release_fn)vtbl[2])(object);
    }
}

/* ------------------------------------------------------------------ */
/* self test                                                          */
/* ------------------------------------------------------------------ */
#define CHECK(cond)                                                           \
    do {                                                                      \
        run++;                                                                \
        if (!(cond)) {                                                        \
            failed++;                                                         \
            gdkabi_log(0, "selftest failed: " #cond);                         \
        }                                                                     \
    } while (0)

gdkabi_hresult GDKABI_CALL gdkabi_selftest(uint32_t* out_run,
                                           uint32_t* out_failed)
{
    uint32_t run = 0, failed = 0;
    void* block;

    /* ---- allocator ---- */
    block = gdkabi_xmem_alloc(4096, GDKABI_XMEM_ATTRIBUTE_DEFAULT);
    CHECK(block != NULL);
    if (block) {
        memset(block, 0xA5, 4096);
        CHECK(((unsigned char*)block)[0] == 0xA5);
        CHECK(((unsigned char*)block)[4095] == 0xA5);
        gdkabi_xmem_free(block, GDKABI_XMEM_ATTRIBUTE_DEFAULT);
    }

    /* ---- xgame lifecycle ---- */
    CHECK(gdkabi_xgame_runtime_initialize() == GDKABI_S_OK);
    CHECK(gdkabi_xgame_runtime_is_initialized() != 0);
    {
        uint32_t title_id = 0xDEADBEEF;
        CHECK(gdkabi_xgame_get_xbox_title_id(&title_id) == GDKABI_S_OK);
        CHECK(title_id != 0x7952987Au); /* must never impersonate the retail title */
    }

    /* ---- own-content mount ---- */
    CHECK(gdkabi_xgame_set_content_root(".") == GDKABI_S_OK);
    {
        gdkabi_XPackageMountHandle* mount = NULL;
        char path[512];
        gdkabi_size used = 0;
        CHECK(gdkabi_xpackage_mount("port-content", &mount) == GDKABI_S_OK);
        CHECK(mount != NULL);
        CHECK(gdkabi_xpackage_get_mount_path(mount, sizeof path, path, &used)
              == GDKABI_S_OK);
        CHECK(used > 0);
        gdkabi_xpackage_unmount(mount);
    }
    gdkabi_xgame_runtime_uninitialize();
    CHECK(gdkabi_xgame_runtime_is_initialized() == 0);

    /* ---- tier: with host backends off, device creation must not happen ---- */
#if !GDKABI_ENABLE_HOST_BACKENDS
    {
        void* device = NULL;
        gdkabi_guid iid = {0, 0, 0, {0}};
        CHECK(gdkabi_d3d12_create_device(NULL, GDKABI_D3D_FEATURE_LEVEL_12_0,
                                         &iid, &device) == GDKABI_E_NOTIMPL);
        CHECK(device == NULL);

        {
            gdkabi_IXAudio2* engine = NULL;
            CHECK(gdkabi_xaudio2_create(&engine, 0,
                                        GDKABI_XAUDIO2_DEFAULT_PROCESSOR)
                  == GDKABI_E_NOTIMPL);
            CHECK(engine == NULL);
        }
    }
#endif

    /* ---- BVH: rehydrate must always be refused ---- */
    {
        gdkabi_bvh_builder* b = NULL;
        CHECK(gdkabi_bvh_create(NULL, 0, &b) == GDKABI_S_OK);
        CHECK(b != NULL);
        CHECK(gdkabi_bvh_rehydrate(b, NULL, NULL, 0, NULL) == GDKABI_E_NOTIMPL);
        gdkabi_bvh_destroy(b);
    }

    /* ---- boundary APIs must fail closed ---- */
    CHECK(gdkabi_era_start_vm("x", "y", "z", 0) == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_era_setup_and_launch_game("x", "y") == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_era_activate_app() == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_era_sram_attach("x") == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_xuser_add_async(0, NULL) == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_xuser_get_token_and_signature_async(NULL, "GET", "/", NULL,
                                                     0, NULL, NULL)
          == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_xstore_query_entitlement("x", NULL) == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_xgamesave_initialize("x", NULL) == GDKABI_E_BOUNDARY);
    CHECK(gdkabi_boundary_count() >= 8);
    CHECK(gdkabi_boundary_table() != NULL);

    if (out_run) *out_run = run;
    if (out_failed) *out_failed = failed;
    return failed ? GDKABI_E_FAIL : GDKABI_S_OK;
}
