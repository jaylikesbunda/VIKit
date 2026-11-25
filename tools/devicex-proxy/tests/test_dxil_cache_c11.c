#include "gdkhost/dxil_cache_autoload.h"

int main(int argc, char** argv) {
    devicex_dxil_cache_mmap cache = {0};
    const void* ptr = NULL;
    size_t size = 0;
    int logical = 0;
    if (argc == 2) {
        if (!devicex_dxil_cache_mmap_open(&cache, argv[1])) return 1;
        const uint64_t key = dxil_pack_u64(cache.index);
        if (!devicex_dxil_cache_mmap_find(&cache, key, &ptr, &size, &logical) || !ptr || !size) {
            devicex_dxil_cache_mmap_close(&cache);
            return 1;
        }
    } else if (argc != 1) return 2;
    devicex_dxil_cache_mmap_close(&cache);
    return cache.view || cache.index || cache.count;
}
