/* sample_consumer.c -- benign consumer of the GDK/ERA stub layer.
 *
 * This is the compile/link/run proof for the deliverable.  It creates no GPU or
 * audio device (default tier), touches no package binary, and asserts that every
 * boundary API fails closed.
 */
#include "gdkabi/gdkabi.h"

#include <stdio.h>
#include <string.h>

static int failures = 0;
static int checks = 0;

static void expect(int cond, const char* what)
{
    checks++;
    if (!cond) {
        failures++;
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
}

int main(void)
{
    uint32_t run = 0, failed = 0;
    gdkabi_xmem_stats stats;
    void* p;

    printf("gdk-abi stub layer %s\n", gdkabi_version());
    printf("host backends: %s\n", GDKABI_ENABLE_HOST_BACKENDS ? "enabled" : "disabled");

    /* 1. internal consistency suite */
    expect(gdkabi_selftest(&run, &failed) == GDKABI_S_OK,
           "gdkabi_selftest returns S_OK");
    expect(failed == 0, "gdkabi_selftest reports zero failures");
    printf("      selftest: %u checks, %u failed\n", run, failed);

    /* 2. allocator */
    p = gdkabi_xmem_alloc(1024 * 1024, GDKABI_XMEM_ATTRIBUTE_DEFAULT);
    expect(p != NULL, "xmem alloc 1 MiB");
    if (p) {
        memset(p, 0x5A, 1024 * 1024);
        gdkabi_xmem_free(p, GDKABI_XMEM_ATTRIBUTE_DEFAULT);
    }
    expect(gdkabi_xmem_get_stats(&stats) == GDKABI_S_OK, "xmem stats");
    expect(stats.live_blocks == 0, "xmem live block count back to zero");
    expect(stats.total_allocations > 0, "xmem allocation counter advanced");
    printf("      peak=%llu bytes\n", (unsigned long long)stats.peak_bytes);

    /* 3. device availability is reported honestly */
    printf("      d3d12 host module: %s\n", gdkabi_d3d12_available() ? "present" : "absent");
    printf("      XAudio2_9 #1     : %s\n",
           gdkabi_xaudio2_available() ? "present" : "absent");

    /* 4. own-content mount */
    expect(gdkabi_xgame_runtime_initialize() == GDKABI_S_OK, "xgame init");
    expect(gdkabi_xgame_set_content_root(".") == GDKABI_S_OK, "content root");
    {
        gdkabi_XPackageMountHandle* m = NULL;
        char path[256];
        gdkabi_size used = 0;
        expect(gdkabi_xpackage_mount("port", &m) == GDKABI_S_OK, "package mount");
        expect(gdkabi_xpackage_get_mount_path(m, sizeof path, path, &used)
               == GDKABI_S_OK, "mount path");
        gdkabi_xpackage_unmount(m);
    }
    gdkabi_xgame_runtime_uninitialize();

    /* 5. boundary APIs must fail, never succeed */
    expect(gdkabi_era_start_vm("era.xvd", "pkg", "aumid", 0) == GDKABI_E_BOUNDARY,
           "StartEraVm refused");
    expect(gdkabi_era_sram_attach("pkg") == GDKABI_E_BOUNDARY,
           "SRAM attach refused");
    expect(gdkabi_xuser_add_async(0, NULL) == GDKABI_E_BOUNDARY,
           "XUserAddAsync refused");
    expect(gdkabi_xstore_query_entitlement("x", NULL) == GDKABI_E_BOUNDARY,
           "XStore query refused");
    expect(gdkabi_boundary_count() >= 8, "boundary table populated");

    /* 6. Xbox-only data format is explicitly unsupported */
    {
        gdkabi_bvh_builder* b = NULL;
        expect(gdkabi_bvh_create(NULL, 0, &b) == GDKABI_S_OK, "bvh create seam");
        expect(gdkabi_bvh_rehydrate(b, NULL, NULL, 0, NULL) == GDKABI_E_NOTIMPL,
               "BVH4 rehydrate unsupported");
        gdkabi_bvh_destroy(b);
    }

    /* 7. substituted components report absence rather than faking success */
    expect(gdkabi_xcurl_available() == 0, "XCurl not faked");
    expect(gdkabi_hc_is_initialized() == 0, "libHttpClient not faked");
    expect(gdkabi_ffx_available() == 0, "FidelityFX not faked");
    expect(gdkabi_bink_available() == 0, "Bink2 not faked");

    printf("\n%d checks, %d failure(s)\n", checks, failures);
    return failures ? 1 : 0;
}
