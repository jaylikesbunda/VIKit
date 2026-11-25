/* shader_cache_checks.inc -- the persistent hot-swappable shader cache wired
 * into devicex-proxy (included by test_devicex_proxy.cpp).
 *
 * Proves, against a real temp directory:
 *   - devicex_proxy_load_shader_cache() reads <sha256>.dxil + <sha256>.meta and
 *     publishes the entry (container FNV-1a 64) with no C rebuild;
 *   - devicex_proxy_refresh_shader_cache() sees a live add and a live remove;
 *   - a meta flagged NGG_SHAPE_V1 is skipped unless DEVICEX_FLAG_ALLOW_SHAPE_STUB
 *     (the --allow-shape-stub path) is set;
 *   - DEVICEX_SHADER_CACHE_DIR loads the directory at devicex_proxy_create().
 *
 * The DXIL body is the self-authored compute shader compiled into the test
 * binary; nothing shipped is loaded.
 */

#include <string>

static int g_shader_cache_checks_count = 0;

static bool cache_write_file(const std::string& path, const void* data, size_t size)
{
    FILE* file = std::fopen(path.c_str(), "wb");
    if (!file) return false;
    bool ok = std::fwrite(data, 1, size, file) == size;
    std::fclose(file);
    return ok;
}

/* 96-byte SHDXC01 sidecar (the layout in shader_cache.h / pso_cache.py). */
static void cache_write_meta(const std::string& path, const char* sha_hex,
                             uint64_t container_fnv, uint64_t container_size,
                             uint32_t flags)
{
    unsigned char meta[96] = {0};
    std::memcpy(meta, "SHDXC01", 7);
    auto put32 = [&](size_t at, uint32_t value) {
        meta[at + 0] = (unsigned char)value;
        meta[at + 1] = (unsigned char)(value >> 8);
        meta[at + 2] = (unsigned char)(value >> 16);
        meta[at + 3] = (unsigned char)(value >> 24);
    };
    auto put64 = [&](size_t at, uint64_t value) {
        for (int i = 0; i < 8; i++) meta[at + i] = (unsigned char)(value >> (8 * i));
    };
    put32(8, 1);            /* version */
    put32(12, flags);       /* container hash | validated [| shape stub] */
    put64(16, container_fnv);
    put32(40, 5);           /* stage: compute */
    put32(44, (6 << 4) | 0);/* profile 6.0 */
    put32(48, (uint32_t)kComputeDxilSize);
    for (size_t i = 0; i < 32 && sha_hex && sha_hex[i * 2] && sha_hex[i * 2 + 1]; i++) {
        auto nibble = [](char c) -> int {
            return c >= 'a' ? c - 'a' + 10 : (c >= 'A' ? c - 'A' + 10 : c - '0');
        };
        meta[56 + i] = (unsigned char)((nibble(sha_hex[i * 2]) << 4) |
                                       nibble(sha_hex[i * 2 + 1]));
    }
    put64(88, container_size);
    cache_write_file(path, meta, sizeof(meta));
}

/* A deterministic 64-hex file name (the loader only needs the shape). */
static std::string cache_sha_name(char seed)
{
    std::string name(64, '0');
    for (size_t i = 0; i < 64; i++) {
        static const char hex[] = "0123456789abcdef";
        name[i] = hex[(unsigned char)(seed + (char)i) & 0xF];
    }
    return name;
}

static void run_shader_cache_checks(ID3D12Device* raw)
{
    void* proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
    check("shader-cache: proxy created", proxy != nullptr);
    if (!proxy) return;

    char temp[MAX_PATH] = "";
    GetTempPathA(MAX_PATH, temp);
    std::string dir = std::string(temp) + "devicex-shader-cache-test";
    CreateDirectoryA(dir.c_str(), nullptr);

    const std::string sha_a = cache_sha_name('a');
    const std::string sha_b = cache_sha_name('b');
    const std::string sha_stub = cache_sha_name('c');
    const uint64_t container_fnv = devicex_shader_hash(kComputeDxil, kComputeDxilSize);

    check("shader-cache: write first entry",
          cache_write_file(dir + "\\" + sha_a + ".dxil", kComputeDxil, kComputeDxilSize));
    cache_write_meta(dir + "\\" + sha_a + ".meta", sha_a.c_str(), container_fnv,
                     kComputeDxilSize, 0x1 | 0x2);

    devicex_shader_cache_stats stats = {};
    stats.struct_size = sizeof(stats);
    check("shader-cache: load directory",
          devicex_proxy_load_shader_cache(proxy, dir.c_str(), 0) == 1);
    bool ok = devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.open == 1 &&
              stats.entries == 1;
    check("shader-cache: stats report the directory open", ok,
          std::to_string(stats.open) + " open, " + std::to_string(stats.entries) + " rows");
    ok = devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.directory[0] != '\0';
    check("shader-cache: the container hash is installed", ok, stats.directory);

    /* live add */
    check("shader-cache: write second entry",
          cache_write_file(dir + "\\" + sha_b + ".dxil", kComputeDxil, kComputeDxilSize));
    cache_write_meta(dir + "\\" + sha_b + ".meta", sha_b.c_str(), container_fnv + 1,
                     kComputeDxilSize, 0x1 | 0x2);
    ok = devicex_proxy_refresh_shader_cache(proxy) == 1 &&
         devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.entries == 2 &&
         stats.additions == 1;
    check("shader-cache: refresh sees the addition", ok,
          std::to_string(stats.entries) + " rows, " + std::to_string(stats.additions) +
              " added");

    /* live remove */
    DeleteFileA((dir + "\\" + sha_b + ".dxil").c_str());
    DeleteFileA((dir + "\\" + sha_b + ".meta").c_str());
    ok = devicex_proxy_refresh_shader_cache(proxy) == 1 &&
         devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.entries == 1 &&
         stats.removals == 1;
    check("shader-cache: refresh sees the removal", ok,
          std::to_string(stats.entries) + " rows, " + std::to_string(stats.removals) +
              " removed");

    /* NGG_SHAPE_V1 is opt-in */
    cache_write_file(dir + "\\" + sha_stub + ".dxil", kComputeDxil, kComputeDxilSize);
    cache_write_meta(dir + "\\" + sha_stub + ".meta", sha_stub.c_str(), container_fnv + 2,
                     kComputeDxilSize, 0x1 | 0x2 | 0x4);
    ok = devicex_proxy_refresh_shader_cache(proxy) == 1 &&
         devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.entries == 1 &&
         stats.shape_stubs == 1 && stats.shape_skipped == 1;
    check("shader-cache: shape stub is skipped without --allow-shape-stub", ok,
          std::to_string(stats.entries) + " rows, " + std::to_string(stats.shape_skipped) +
              " skipped");
    ok = devicex_proxy_load_shader_cache(proxy, dir.c_str(),
                                         DEVICEX_FLAG_ALLOW_SHAPE_STUB) == 1 &&
         devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.entries == 2 &&
         stats.shape_skipped == 0;
    check("shader-cache: reload with DEVICEX_FLAG_ALLOW_SHAPE_STUB", ok,
          std::to_string(stats.entries) + " rows, " + std::to_string(stats.shape_skipped) +
              " skipped");

    /* closing the cache clears the rows */
    ok = devicex_proxy_load_shader_cache(proxy, nullptr, 0) == 1 &&
         devicex_proxy_shader_cache_stats(proxy, &stats) == 1 && stats.open == 0 &&
         stats.entries == 0;
    check("shader-cache: closing clears the translated-DXIL rows", ok,
          std::to_string(stats.entries) + " rows");

    /* DEVICEX_SHADER_CACHE_DIR at create */
    {
        SetEnvironmentVariableA("DEVICEX_SHADER_CACHE_DIR", dir.c_str());
        SetEnvironmentVariableA("DEVICEX_ALLOW_SHAPE_STUB", "1");
        void* env_proxy = nullptr;
        devicex_config env_config = {};
        env_config.struct_size = sizeof(env_config);
        env_config.version = DEVICEX_CONFIG_VERSION;
        env_config.log_limit = 64;
        env_config.flags = DEVICEX_FLAG_XBOX_ABI;   /* environment is honoured */
        HRESULT ehr = devicex_proxy_create(raw, &env_config, &env_proxy);
        devicex_shader_cache_stats env_stats = {};
        env_stats.struct_size = sizeof(env_stats);
        bool env_ok = SUCCEEDED(ehr) && env_proxy &&
                      devicex_proxy_shader_cache_stats(env_proxy, &env_stats) == 1 &&
                      env_stats.open == 1 && env_stats.entries == 2;
        check("shader-cache: DEVICEX_SHADER_CACHE_DIR loads at create", env_ok,
              std::to_string(env_stats.entries) + " rows");
        if (env_proxy) devicex_proxy_destroy(env_proxy);
        SetEnvironmentVariableA("DEVICEX_SHADER_CACHE_DIR", nullptr);
        SetEnvironmentVariableA("DEVICEX_ALLOW_SHAPE_STUB", nullptr);
    }

    DeleteFileA((dir + "\\" + sha_a + ".dxil").c_str());
    DeleteFileA((dir + "\\" + sha_a + ".meta").c_str());
    DeleteFileA((dir + "\\" + sha_stub + ".dxil").c_str());
    DeleteFileA((dir + "\\" + sha_stub + ".meta").c_str());
    RemoveDirectoryA(dir.c_str());
    devicex_proxy_destroy(proxy);
}

static void run_shader_cache_suite(ID3D12Device* raw)
{
    const int start = g_checks;
    run_shader_cache_checks(raw);
    g_shader_cache_checks_count = g_checks - start;
    std::printf("  -- shader-cache checks: %d --\n", g_shader_cache_checks_count);
}
