/* cpp_consumer.cpp -- C++17 header/link check for gdk-host. */
#include "gdkhost/gdkhost.h"

#include <cstdio>
#include <cstring>

#if defined(_WIN64)
static_assert(sizeof(gdkhost_d3d12_root_signature_desc) == 40,
              "D3D12_ROOT_SIGNATURE_DESC layout");
static_assert(sizeof(gdkhost_d3d12_versioned_root_signature_desc) == 48,
              "D3D12_VERSIONED_ROOT_SIGNATURE_DESC layout");
static_assert(sizeof(gdkhost_guid) == 16, "GUID layout");
static_assert(offsetof(gdkhost_xmem_basic_information, state) == 0x20,
              "observed XMEM_BASIC_INFORMATION State offset");
static_assert(offsetof(gdkhost_xmem_basic_information, protect) == 0x24,
              "observed XMEM_BASIC_INFORMATION Protect offset");
static_assert(offsetof(gdkhost_xmem_basic_information, gpu_access) == 0x30,
              "observed XMEM_BASIC_INFORMATION GPU-access offset");
static_assert(GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE == 0x40,
              "console-visible XMEM_BASIC_INFORMATION prefix");
static_assert(sizeof(gdkhost_xgame_runtime_options) == 64,
              "host-defined XGameRuntime options");
static_assert(offsetof(gdkhost_xgame_runtime_options, reserved) == 16,
              "host-defined options reserved prefix");
static_assert(sizeof(gdkhost_xgame_runtime_info) == 136,
              "host-defined XGameRuntime info");
static_assert(sizeof(gdkhost_xsystem_analytics_info) == 320,
              "host-defined XSystem analytics info");
static_assert(sizeof(gdkhost_xgame_log_entry) == 296,
              "local error/event ring entry");
static_assert(sizeof(gdkhost_xgame_log_stats) == 56,
              "local error/event ring stats");
#endif

int main()
{
    gdkhost_xmem_stats stats{};
    gdkhost_xmem_basic_information info{};
    gdkhost_xgame_runtime_info runtime_info{};
    uint32_t title_id = 0;
    void* p = gdkhost_xmem_alloc(4096, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    int rc = 0;

    if (gdkhost_xgame_runtime_initialize() != GDKHOST_S_OK ||
        !gdkhost_xgame_runtime_is_initialized() ||
        gdkhost_xgame_get_xbox_title_id(&title_id) != GDKHOST_S_OK ||
        title_id == GDKHOST_XGAME_RETAIL_TITLE_ID) {
        std::printf("FAIL  C++ XGameRuntime lifetime/title\n");
        rc = 1;
    }
    runtime_info.struct_size = sizeof runtime_info;
    if (gdkhost_xgame_runtime_get_info(&runtime_info) != GDKHOST_S_OK ||
        runtime_info.init_count != 1u) {
        std::printf("FAIL  C++ XGameRuntime info\n");
        rc = 1;
    }
    gdkhost_xgame_runtime_uninitialize();

    if (!p) {
        std::printf("FAIL  C++ xmem alloc\n");
        return 1;
    }
    std::memset(p, 0x3C, 4096);
    info.struct_size = sizeof info;
    if (gdkhost_xmem_virtual_query_ex(nullptr, p, &info, sizeof info) != GDKHOST_TRUE ||
        info.is_owned != 1u) {
        std::printf("FAIL  C++ VirtualQuery\n");
        rc = 1;
    }
    gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    if (gdkhost_xmem_get_stats(&stats) != GDKHOST_S_OK ||
        stats.live_blocks != 0) {
        std::printf("FAIL  C++ stats\n");
        rc = 1;
    }
    std::printf("C++17 consumer: gdk-host %s %s\n", gdkhost_version(),
                rc ? "FAIL" : "PASS");
    return rc;
}
