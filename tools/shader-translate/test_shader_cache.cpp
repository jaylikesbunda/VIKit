// test_shader_cache.cpp - self-authored unit controls for shader_cache.c.
//
// Builds synthetic DXIL containers (no shipped data, no dxc needed), then
// exercises the hot-swap loader: open, lookup by SHA-256, lookup by container
// FNV-1a, live add/change/remove, metadata, blocking-opcode detection and the
// devicex-proxy entry bridge.
#include "shader_cache.h"

#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <string>
#include <vector>
#include <chrono>
#include <thread>

#if defined(_WIN32)
#  include <windows.h>
#  include <direct.h>
#else
#  include <sys/stat.h>
#  include <unistd.h>
#endif

static int g_pass = 0, g_fail = 0;

static void check(bool condition, const char* what) {
    if (condition) { g_pass++; std::printf("ok   %s\n", what); }
    else { g_fail++; std::printf("FAIL %s\n", what); }
}

static void put32(std::vector<unsigned char>& b, size_t at, uint32_t v) {
    b[at + 0] = (unsigned char)v;
    b[at + 1] = (unsigned char)(v >> 8);
    b[at + 2] = (unsigned char)(v >> 16);
    b[at + 3] = (unsigned char)(v >> 24);
}

static void put16(std::vector<unsigned char>& b, size_t at, uint16_t v) {
    b[at + 0] = (unsigned char)v;
    b[at + 1] = (unsigned char)(v >> 8);
}

// Minimal MD5 so the test does not need OpenSSL.
static void md5(const unsigned char* data, size_t size, unsigned char out[16]) {
    uint32_t h[4] = {0x67452301u, 0xefcdab89u, 0x98badcfeu, 0x10325476u};
    static const uint32_t K[64] = {
        0xd76aa478u,0xe8c7b756u,0x242070dbu,0xc1bdceeeu,0xf57c0fafu,0x4787c62au,0xa8304613u,0xfd469501u,
        0x698098d8u,0x8b44f7afu,0xffff5bb1u,0x895cd7beu,0x6b901122u,0xfd987193u,0xa679438eu,0x49b40821u,
        0xf61e2562u,0xc040b340u,0x265e5a51u,0xe9b6c7aau,0xd62f105du,0x02441453u,0xd8a1e681u,0xe7d3fbc8u,
        0x21e1cde6u,0xc33707d6u,0xf4d50d87u,0x455a14edu,0xa9e3e905u,0xfcefa3f8u,0x676f02d9u,0x8d2a4c8au,
        0xfffa3942u,0x8771f681u,0x6d9d6122u,0xfde5380cu,0xa4beea44u,0x4bdecfa9u,0xf6bb4b60u,0xbebfbc70u,
        0x289b7ec6u,0xeaa127fau,0xd4ef3085u,0x04881d05u,0xd9d4d039u,0xe6db99e5u,0x1fa27cf8u,0xc4ac5665u,
        0xf4292244u,0x432aff97u,0xab9423a7u,0xfc93a039u,0x655b59c3u,0x8f0ccc92u,0xffeff47du,0x85845dd1u,
        0x6fa87e4fu,0xfe2ce6e0u,0xa3014314u,0x4e0811a1u,0xf7537e82u,0xbd3af235u,0x2ad7d2bbu,0xeb86d391u};
    static const int S[64] = {7,12,17,22,7,12,17,22,7,12,17,22,7,12,17,22,
                              5,9,14,20,5,9,14,20,5,9,14,20,5,9,14,20,
                              4,11,16,23,4,11,16,23,4,11,16,23,4,11,16,23,
                              6,10,15,21,6,10,15,21,6,10,15,21,6,10,15,21};
    std::vector<unsigned char> buf(data, data + size);
    size_t original = size;
    buf.push_back(0x80);
    while (buf.size() % 64 != 56) buf.push_back(0);
    uint64_t bits = (uint64_t)original * 8u;
    for (int i = 0; i < 8; i++) buf.push_back((unsigned char)(bits >> (8 * i)));
    for (size_t at = 0; at < buf.size(); at += 64) {
        uint32_t M[16], a = h[0], b = h[1], c = h[2], d = h[3];
        for (int i = 0; i < 16; i++)
            M[i] = (uint32_t)buf[at + i * 4] | ((uint32_t)buf[at + i * 4 + 1] << 8) |
                   ((uint32_t)buf[at + i * 4 + 2] << 16) | ((uint32_t)buf[at + i * 4 + 3] << 24);
        for (int i = 0; i < 64; i++) {
            uint32_t f, tmp; int g;
            if (i < 16) { f = (b & c) | (~b & d); g = i; }
            else if (i < 32) { f = (d & b) | (~d & c); g = (5 * i + 1) & 15; }
            else if (i < 48) { f = b ^ c ^ d; g = (3 * i + 5) & 15; }
            else { f = c ^ (b | ~d); g = (7 * i) & 15; }
            tmp = d; d = c; c = b;
            uint32_t r = a + f + K[i] + M[g];
            b = b + ((r << S[i]) | (r >> (32 - S[i])));
            a = tmp;
        }
        h[0] += a; h[1] += b; h[2] += c; h[3] += d;
    }
    for (int i = 0; i < 4; i++) {
        out[i * 4] = (unsigned char)h[i];
        out[i * 4 + 1] = (unsigned char)(h[i] >> 8);
        out[i * 4 + 2] = (unsigned char)(h[i] >> 16);
        out[i * 4 + 3] = (unsigned char)(h[i] >> 24);
    }
}

// Build a DXBC container with one DXIL part.  `stage` 7 = mesh.  `names` is
// appended to the bitcode so the blocking scan has something to find.
static std::vector<unsigned char> make_container(uint32_t stage, uint32_t major,
                                                 uint32_t minor,
                                                 const std::string& names,
                                                 bool nobc = false,
                                                 bool duplicate_part = false) {
    std::string bitcode = nobc ? std::string("NOBC") : std::string("BC\xc0\xde", 4);
    bitcode += names;
    while (bitcode.size() % 4) bitcode.push_back('\0');
    uint32_t part_data = 24 + (uint32_t)bitcode.size();
    uint32_t part_count = duplicate_part ? 3 : 2;
    uint32_t table = 32 + 4 * part_count;
    uint32_t dxil_offset = table;
    uint32_t psv0_offset = dxil_offset + 8 + part_data;
    uint32_t size = psv0_offset + 8 + 4;
    std::vector<unsigned char> b(size, 0);
    std::memcpy(&b[0], "DXBC", 4);
    put16(b, 20, 1); put16(b, 22, 0);
    put32(b, 24, size);
    put32(b, 28, part_count);
    put32(b, 32, dxil_offset);
    put32(b, 36, psv0_offset);
    if (duplicate_part) put32(b, 40, psv0_offset);
    // DXIL part
    std::memcpy(&b[dxil_offset], "DXIL", 4);
    put32(b, dxil_offset + 4, part_data);
    uint32_t version = (stage << 16) | (major << 4) | minor;
    put32(b, dxil_offset + 8, version);
    put32(b, dxil_offset + 12, part_data / 4);
    std::memcpy(&b[dxil_offset + 16], "DXIL", 4);
    put32(b, dxil_offset + 20, 0);
    put32(b, dxil_offset + 24, 16);                 // bitcode offset (from +8)
    put32(b, dxil_offset + 28, (uint32_t)bitcode.size());
    std::memcpy(&b[dxil_offset + 32], bitcode.data(), bitcode.size());
    // PSV0 part
    std::memcpy(&b[psv0_offset], "PSV0", 4);
    put32(b, psv0_offset + 4, 4);
    put32(b, psv0_offset + 8, 0);
    unsigned char digest[16];
    md5(b.data(), b.size(), digest);
    std::memcpy(&b[4], digest, 16);
    return b;
}

static bool write_file(const std::string& path, const void* data, size_t size) {
    FILE* f = std::fopen(path.c_str(), "wb");
    if (!f) return false;
    bool ok = std::fwrite(data, 1, size, f) == size;
    std::fclose(f);
    return ok;
}

static std::string make_dir() {
#if defined(_WIN32)
    char tmp[MAX_PATH];
    GetTempPathA(MAX_PATH, tmp);
    char path[MAX_PATH];
    GetTempFileNameA(tmp, "sc", 0, path);
    DeleteFileA(path);
    CreateDirectoryA(path, NULL);
    return std::string(path);
#else
    char pattern[] = "/tmp/shader-cache-XXXXXX";
    char* path = mkdtemp(pattern);
    return path ? std::string(path) : std::string();
#endif
}

static void remove_dir(const std::string& dir) {
#if defined(_WIN32)
    std::string pattern = dir + "\\*";
    WIN32_FIND_DATAA found;
    HANDLE h = FindFirstFileA(pattern.c_str(), &found);
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (!(found.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) {
                DeleteFileA((dir + "\\" + found.cFileName).c_str());
            }
        } while (FindNextFileA(h, &found));
        FindClose(h);
    }
    RemoveDirectoryA(dir.c_str());
#else
    std::string cmd = "rm -rf '" + dir + "'";
    if (std::system(cmd.c_str())) {}
#endif
}

static void write_meta(const std::string& path, const std::string& sha,
                       const std::vector<unsigned char>& container,
                       uint32_t flags = (SC_META_FLAG_CONTAINER_HASH |
                                         SC_META_FLAG_VALIDATED)) {
    unsigned char meta[SC_META_SIZE] = {0};
    std::memcpy(meta, "SHDXC01", 7);
    auto set32 = [&](size_t at, uint32_t v) {
        meta[at + 0] = (unsigned char)v;
        meta[at + 1] = (unsigned char)(v >> 8);
        meta[at + 2] = (unsigned char)(v >> 16);
        meta[at + 3] = (unsigned char)(v >> 24);
    };
    set32(8, 1);          // version
    set32(12, flags);     // container hash + validated (+ shape stub)
    uint64_t fnv = sc_fnv1a64(container.data(), container.size());
    for (int i = 0; i < 8; i++) meta[16 + i] = (unsigned char)(fnv >> (8 * i));
    set32(40, 13);        // ms
    set32(44, (6 << 4) | 6);
    set32(48, 0);
    for (size_t i = 0; i < 32 && i < sha.size(); i++) {
        int hi = sha[i] >= 'a' ? sha[i] - 'a' + 10 : sha[i] - '0';
        if (i % 2 == 0) meta[56 + i / 2] = (unsigned char)(hi << 4);
        else meta[56 + i / 2] |= (unsigned char)hi;
    }
    for (int i = 0; i < 8; i++) meta[88 + i] = (unsigned char)((uint64_t)container.size() >> (8 * i));
    write_file(path, meta, sizeof(meta));
}

// Probe mode: test_shader_cache.exe <cache-dir> prints one line per entry and
// exits non-zero when any entry is invalid.  Used by test_pso_cache.py to
// prove the C loader agrees with the Python validator on real DXIL.
static int probe(const char* directory) {
    sc_cache cache;
    if (sc_cache_open(&cache, directory, 0) != 0) {
        std::printf("probe: cannot open %s\n", directory);
        return 2;
    }
    int bad = 0;
    for (uint32_t i = 0; i < cache.count; i++) {
        const sc_entry* e = &cache.entries[i];
        std::printf("%s %s stage=%u profile=%u.%u xbox=%u ops=%u blocking=%u",
                    sc_entry_status(e), e->sha256, e->validation.stage,
                    e->validation.profile_major, e->validation.profile_minor,
                    e->validation.xbox_count, e->validation.dxil_op_count,
                    e->validation.blocking_count);
        if (e->validation.blocking_count)
            std::printf(" first=%s", e->validation.first_blocking);
        if (!e->validation.valid) {
            bad++;
            std::printf(" error=%s:%s", e->validation.first_error_code,
                        e->validation.first_error);
        }
        std::printf("\n");
    }
    std::printf("probe: %u entries, %d invalid\n", cache.count, bad);
    sc_cache_close(&cache);
    return bad ? 1 : 0;
}

int main(int argc, char** argv) {
    if (argc > 1) return probe(argv[1]);
    std::string dir = make_dir();
    if (dir.empty()) { std::printf("FAIL no temp dir\n"); return 1; }
    std::printf("temp dir: %s\n", dir.c_str());

    // ---- validation controls -------------------------------------------
    std::vector<unsigned char> good = make_container(13, 6, 6, "dx.op.setMeshOutputCounts");
    sc_validation v;
    check(sc_validate_dxil(good.data(), good.size(), &v, SC_FLAG_CHECK_CHECKSUM) == 1,
          "valid ms container validates with checksum");
    check(v.valid == 1 && v.checksum_ok == 1 && v.stage == 13 &&
          v.profile_major == 6 && v.profile_minor == 6,
          "valid container reports stage 13 / profile 6.6 / checksum ok");
    check(v.blocking_count == 0, "mesh container has no blocking opcodes");

    std::vector<unsigned char> xbox = make_container(13, 6, 6, "xbox.psv xbox.rawBufferLoad");
    check(sc_validate_dxil(xbox.data(), xbox.size(), &v, SC_FLAG_CHECK_CHECKSUM) == 0,
          "xbox.* container is rejected");
    check(v.blocking_count >= 1 && std::strstr(v.first_blocking, "xbox.") != NULL,
          "xbox.* is reported as the first blocking opcode");

    std::vector<unsigned char> nobc = make_container(13, 6, 6, "", true);
    check(sc_validate_dxil(nobc.data(), nobc.size(), &v, SC_FLAG_CHECK_CHECKSUM) == 0,
          "NOBC (shipped) container is rejected");
    check(std::strcmp(v.first_error_code, "dxil.not_bitcode") == 0,
          "NOBC refusal names dxil.not_bitcode");

    std::vector<unsigned char> duplicate = make_container(13, 6, 6, "", false, true);
    check(sc_validate_dxil(duplicate.data(), duplicate.size(), &v, SC_FLAG_CHECK_CHECKSUM) == 0,
          "duplicate part is rejected");

    std::vector<unsigned char> corrupt = good;
    corrupt[corrupt.size() - 3] ^= 0x5A;
    check(sc_validate_dxil(corrupt.data(), corrupt.size(), &v, SC_FLAG_CHECK_CHECKSUM) == 1 &&
          v.checksum_ok == 0,
          "a corrupt offset-4 field is reported but does not gate validity");
    check(sc_validate_dxil(corrupt.data(), corrupt.size(), &v, 0) == 1 && v.checksum_ok == -1,
          "the checksum is not computed unless requested");

    check(sc_validate_dxil(good.data(), 8, &v, 0) == 0 &&
          std::strcmp(v.first_error_code, "container.truncated") == 0,
          "truncated container is rejected");

    // ---- cache open + hot swap -----------------------------------------
    std::string sha1(64, 'a');
    std::string p1 = dir + "/" + sha1 + ".dxil";
    check(write_file(p1, good.data(), good.size()), "write first cache entry");
    write_meta(dir + "/" + sha1 + ".meta", sha1, good);
    sc_cache cache;
    check(sc_cache_open(&cache, dir.c_str(), SC_FLAG_CHECK_CHECKSUM) == 0,
          "sc_cache_open succeeds");
    check(cache.count == 1, "one entry after open");
    check(sc_cache_lookup_sha(&cache, sha1.c_str()) != NULL,
          "lookup by SHA-256 hits");
    check(sc_cache_lookup_sha(&cache, "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff") == NULL,
          "lookup of an absent SHA-256 misses");
    check(sc_cache_lookup_container(&cache, good.data(), good.size()) != NULL,
          "lookup by container FNV-1a hits");
    check(std::strcmp(sc_entry_status(sc_cache_lookup_sha(&cache, sha1.c_str())), "hit") == 0,
          "entry status is hit");

    sc_devicex_entry rows[4];
    uint32_t filled = sc_cache_fill_devicex(&cache, rows, 4);
    check(filled == 1 && rows[0].shader_hash == sc_fnv1a64(good.data(), good.size()) &&
          rows[0].replacement_size == good.size(),
          "devicex entry bridge fills the container hash and replacement");

    // ---- NGG_SHAPE_V1 shape stub is opt-in ------------------------------
    {
        std::vector<unsigned char> stub = make_container(13, 6, 6, "");
        std::string sha_stub(64, 'e');
        check(write_file(dir + "/" + sha_stub + ".dxil", stub.data(), stub.size()),
              "write a shape-stub cache entry");
        write_meta(dir + "/" + sha_stub + ".meta", sha_stub, stub,
                   SC_META_FLAG_CONTAINER_HASH | SC_META_FLAG_VALIDATED |
                       SC_META_FLAG_SHAPE_STUB);
        check(sc_cache_refresh(&cache) == 1, "refresh sees the shape-stub entry");
        check(cache.shape_stubs == 1, "the shape-stub entry is counted");
        sc_devicex_entry stub_rows[4];
        uint32_t stub_filled = sc_cache_fill_devicex(&cache, stub_rows, 4);
        check(stub_filled == 1 && stub_rows[0].shader_hash ==
                  sc_fnv1a64(good.data(), good.size()),
              "fill_devicex skips the shape stub by default");
        check(sc_cache_skipped_shape_stubs(&cache) == 1,
              "the skipped shape stub is reported");
        check(sc_cache_lookup_sha(&cache, sha_stub.c_str()) == NULL,
              "lookup by SHA hides the shape stub by default");
        sc_cache stub_cache;
        check(sc_cache_open(&stub_cache, dir.c_str(),
                            SC_FLAG_ALLOW_SHAPE_STUB) == 0,
              "reopen with SC_FLAG_ALLOW_SHAPE_STUB");
        check(sc_cache_lookup_sha(&stub_cache, sha_stub.c_str()) != NULL,
              "lookup by SHA returns the shape stub when allowed");
        sc_devicex_entry allowed[4];
        uint32_t allowed_filled = sc_cache_fill_devicex(&stub_cache, allowed, 4);
        check(allowed_filled == 2 && sc_cache_skipped_shape_stubs(&stub_cache) == 0,
              "fill_devicex returns the shape stub when allowed");
        sc_cache_close(&stub_cache);
        std::remove((dir + "/" + sha_stub + ".dxil").c_str());
        std::remove((dir + "/" + sha_stub + ".meta").c_str());
        check(sc_cache_refresh(&cache) == 1 && cache.shape_stubs == 0,
              "removing the shape stub clears the counter");
    }

    // live add
    std::vector<unsigned char> second = make_container(13, 6, 5, "dx.op.setMeshOutputCounts");
    std::string sha2(64, 'b');
    std::this_thread::sleep_for(std::chrono::milliseconds(30));
    check(write_file(dir + "/" + sha2 + ".dxil", second.data(), second.size()),
          "write a second entry while the cache is open");
    check(sc_cache_refresh(&cache) == 1, "refresh sees exactly one addition");
    check(cache.count == 2 && sc_cache_lookup_sha(&cache, sha2.c_str()) != NULL,
          "the added entry is live without reopening");

    // live meta-only change: the sidecar carries the container hash
    std::this_thread::sleep_for(std::chrono::milliseconds(30));
    write_meta(dir + "/" + sha2 + ".meta", sha2, second);
    check(sc_cache_refresh(&cache) == 1, "refresh sees a meta-only change");
    check(sc_cache_lookup_container(&cache, second.data(), second.size()) != NULL,
          "the new container hash is live without touching the .dxil file");

    // live change (different bytes, same name)
    std::vector<unsigned char> changed = make_container(13, 6, 6, "dx.op.setMeshOutputCounts xbox.psv");
    std::this_thread::sleep_for(std::chrono::milliseconds(30));
    check(write_file(dir + "/" + sha2 + ".dxil", changed.data(), changed.size()),
          "replace the second entry in place");
    check(sc_cache_refresh(&cache) == 1, "refresh sees exactly one change");
    {
        const sc_entry* entry = sc_cache_lookup_sha(&cache, sha2.c_str());
        check(entry == NULL, "a replaced entry with a blocking opcode becomes a miss");
        sc_entry* raw = NULL;
        for (uint32_t i = 0; i < cache.count; i++)
            if (!std::strcmp(cache.entries[i].sha256, sha2.c_str())) raw = &cache.entries[i];
        check(raw && raw->validation.blocking_count >= 1,
              "the changed entry records its blocking opcode");
    }

    // live remove
    std::this_thread::sleep_for(std::chrono::milliseconds(30));
    std::remove((dir + "/" + sha1 + ".dxil").c_str());
    check(sc_cache_refresh(&cache) == 1, "refresh sees exactly one removal");
    check(cache.count == 1 && sc_cache_lookup_sha(&cache, sha1.c_str()) == NULL,
          "the removed entry is gone");

    sc_cache_close(&cache);
    check(cache.count == 0 && cache.entries == NULL, "close frees every entry");

    remove_dir(dir);
    std::printf("%d passed, %d failed\n", g_pass, g_fail);
    return g_fail == 0 ? 0 : 1;
}
