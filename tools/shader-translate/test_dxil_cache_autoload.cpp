// test_dxil_cache_autoload.cpp -- load <dir>/devicex-cache.pack into a real
// devicex proxy over a PC D3D12 device and report the measured cost.
//
//   test_dxil_cache_autoload <cache-dir> <absolute gdkhost_proxy.dll>
//
// Exit status reflects whether the pack installed (and the negative case
// behaved), never the wall-clock number: a correct but slower-than-300 ms
// load still exits 0 and reports its measured time.

#include <windows.h>
#include <d3d12.h>

#include <cstdio>
#include <cstring>

#include "devicex/devicex_proxy.h"
#include "dxil_cache_autoload.h"

typedef HRESULT (DEVICEX_CALL *fn_create)(void*, const devicex_config*, void**);
typedef void (DEVICEX_CALL *fn_destroy)(void*);
typedef uint64_t (DEVICEX_CALL *fn_shader_hash)(const void*, size_t);

static int g_set_calls = 0;

/* Negative-path setter: counts invocations and always refuses. */
static int DEVICEX_CALL counting_set(void*, const devicex_dxil_cache_entry*, uint32_t) {
    ++g_set_calls;
    return 0;
}

int main(int argc, char** argv) {
    if (argc < 3) {
        std::printf("usage: test_dxil_cache_autoload <cache-dir> <absolute gdkhost_proxy.dll>\n");
        return 2;
    }
    const char* dir = argv[1];
    const char* dll_path = argv[2];
    int failed = 0;

    ID3D12Device* device = nullptr;
    HRESULT hr = D3D12CreateDevice(nullptr, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device));
    if (FAILED(hr) || !device) {
        std::printf("D3D12CreateDevice failed 0x%08lx\n", (unsigned long)hr);
        return 3;
    }

    HMODULE dll = LoadLibraryExA(dll_path, nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    if (!dll) {
        std::printf("LoadLibraryExA(%s) failed %lu\n", dll_path, (unsigned long)GetLastError());
        device->Release();
        return 3;
    }

    fn_create create = (fn_create)(void*)GetProcAddress(dll, "devicex_proxy_create");
    fn_destroy destroy = (fn_destroy)(void*)GetProcAddress(dll, "devicex_proxy_destroy");
    devicex_dxil_cache_set_fn set_cache =
        (devicex_dxil_cache_set_fn)(void*)GetProcAddress(dll, "devicex_proxy_set_dxil_cache");
    fn_shader_hash shader_hash =
        (fn_shader_hash)(void*)GetProcAddress(dll, "devicex_shader_hash");
    if (!create || !destroy || !set_cache || !shader_hash) {
        std::printf("missing export(s): create=%p destroy=%p set_dxil_cache=%p shader_hash=%p\n",
                    (void*)create, (void*)destroy, (void*)set_cache, (void*)shader_hash);
        FreeLibrary(dll);
        device->Release();
        return 4;
    }

    const uint64_t abc = shader_hash("abc", 3);
    std::printf("devicex_shader_hash(\"abc\") = 0x%016llx\n", (unsigned long long)abc);
    if (abc != 0xe16801510db89efdull) {
        std::printf("FAIL: expected 0xe16801510db89efd\n");
        failed = 1;
    }

    devicex_config c = {};
    c.struct_size = sizeof(c);
    c.version = DEVICEX_CONFIG_VERSION;
    c.flags = DEVICEX_FLAG_IGNORE_ENV;
    void* proxy = nullptr;
    hr = create(device, &c, &proxy);
    if (FAILED(hr) || !proxy) {
        std::printf("devicex_proxy_create failed 0x%08lx\n", (unsigned long)hr);
        FreeLibrary(dll);
        device->Release();
        return 4;
    }

    devicex_dxil_cache_load_stats st;
    const int ok = devicex_dxil_cache_load_dir(proxy, dir, set_cache, &st);
    std::printf("load: %s\n", ok ? "ok" : "FAILED");
    std::printf("entries=%u logical_entries=%u replacement_bytes=%llu load_ms=%.1f\n",
                st.entries, st.logical_entries,
                (unsigned long long)st.replacement_bytes, st.load_ms);
    std::printf("target <300 ms: %s (reported, not gated)\n",
                ok && st.load_ms < 300.0 ? "met" : "exceeded/not-measured");
    if (!ok) failed = 1;

    /* Negative case: a nonexistent directory must install nothing and must
     * not reach the setter. */
    {
        char bogus[1024];
        devicex_dxil_cache_load_stats neg;
        int neg_rc;
        std::snprintf(bogus, sizeof(bogus), "%s/no-such-subdir-9f3a", dir);
        g_set_calls = 0;
        memset(&neg, 0xAA, sizeof(neg));
        neg_rc = devicex_dxil_cache_load_dir(proxy, bogus, counting_set, &neg);
        if (neg_rc != 0 || g_set_calls != 0 || neg.entries != 0 ||
            neg.replacement_bytes != 0 || neg.load_ms != 0.0) {
            std::printf("FAIL negative: rc=%d setter_calls=%d entries=%u bytes=%llu ms=%.1f\n",
                        neg_rc, g_set_calls, neg.entries,
                        (unsigned long long)neg.replacement_bytes, neg.load_ms);
            failed = 1;
        } else {
            std::printf("negative: refused without touching the setter\n");
        }
    }

    destroy(proxy);
    FreeLibrary(dll);
    device->Release();
    std::printf("result: %s\n", failed ? "FAIL" : "ok");
    return failed;
}
