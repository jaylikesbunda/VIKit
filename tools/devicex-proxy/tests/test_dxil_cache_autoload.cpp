// test_dxil_cache_autoload.cpp -- mmap-benchmark a devicex-cache.pack
// snapshot and verify its payloads against the loose .dxil files.
//
//   test_dxil_cache_autoload <cache-dir> <manifest-tsv>
//
// Manifest lines (no header):
//   <hash64 hex ASCII>\t<original SHA-256>\t<size decimal>\t<flags decimal>
//
// The open and lookup loops are timed separately and gated (open < 50 ms,
// open+lookup < 300 ms); no blob faults are timed.  Content verification
// reads every distinct <sha>.dxil from disk outside the timer so the
// comparison is not a same-snapshot tautology.

#include <windows.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <string>
#include <unordered_map>
#include <vector>

#include "../../gdk-host/include/gdkhost/dxil_cache_autoload.h"

struct ManifestRow {
    uint64_t hash;
    std::string sha;
    uint64_t size;
    uint32_t flags;
};

struct LookupResult {
    const void* data;
    size_t size;
    int logical;
};

static double ms_between(const LARGE_INTEGER& a, const LARGE_INTEGER& b,
                         const LARGE_INTEGER& freq) {
    return (double)(b.QuadPart - a.QuadPart) * 1000.0 / (double)freq.QuadPart;
}

int main(int argc, char** argv) {
    if (argc < 3) {
        std::printf("usage: test_dxil_cache_autoload <cache-dir> <manifest-tsv>\n");
        return 2;
    }
    const char* dir = argv[1];
    const char* manifest = argv[2];
    int failed = 0;
    std::setvbuf(stdout, nullptr, _IONBF, 0);

    /* Missing-directory negative first: nothing mapped, all fields zero. */
    {
        devicex_dxil_cache_mmap neg = {};
        char bogus[1024];
        std::snprintf(bogus, sizeof(bogus), "%s/no-such-subdir-9f3a", dir);
        if (devicex_dxil_cache_mmap_open(&neg, bogus) != 0 ||
            neg.view != NULL || neg.index != NULL || neg.count != 0) {
            std::printf("FAIL negative: open on missing dir did not refuse cleanly\n");
            failed = 1;
        } else {
            std::printf("negative: missing dir refused, handle zeroed\n");
        }
    }

    std::vector<ManifestRow> rows;
    {
        std::ifstream in(manifest);
        if (!in) {
            std::printf("cannot open manifest %s\n", manifest);
            return 3;
        }
        std::string line;
        while (std::getline(in, line)) {
            if (line.empty()) continue;
            ManifestRow r = {};
            char sha[256] = {};
            unsigned long long hash = 0, size = 0;
            unsigned flags = 0;
            if (std::sscanf(line.c_str(), "%llx\t%255[^\t]\t%llu\t%u",
                            &hash, sha, &size, &flags) != 4) {
                std::printf("FAIL: malformed manifest line: %s\n", line.c_str());
                return 3;
            }
            r.hash = (uint64_t)hash;
            r.sha = sha;
            r.size = size;
            r.flags = flags;
            rows.push_back(r);
        }
    }
    std::printf("manifest: %zu rows\n", rows.size());
    for (size_t i = 1; i < rows.size(); ++i) {
        if (rows[i].hash <= rows[i - 1].hash) {
            std::printf("FAIL: manifest key %llu not strictly ascending at row %zu\n",
                        (unsigned long long)rows[i].hash, i);
            failed = 1;
            break;
        }
    }

    std::vector<LookupResult> results(rows.size());
    LARGE_INTEGER freq, t0, t1, t2;
    QueryPerformanceFrequency(&freq);

    devicex_dxil_cache_mmap cache = {};
    QueryPerformanceCounter(&t0);
    const int opened = devicex_dxil_cache_mmap_open(&cache, dir);
    QueryPerformanceCounter(&t1);
    if (!opened) {
        std::printf("FAIL: mmap_open refused %s/devicex-cache.pack\n", dir);
        return 1;
    }
    if (cache.count != rows.size()) {
        std::printf("FAIL: pack count %u != manifest rows %zu\n", cache.count, rows.size());
        failed = 1;
    }
    if (cache.count <= 12000) {
        std::printf("FAIL: expected >12000 entries on this run, got %u\n", cache.count);
        failed = 1;
    }

    uint32_t misses = 0;
    for (size_t i = 0; i < rows.size(); ++i) {
        const void* data = NULL;
        size_t size = 0;
        int logical = 0;
        if (!devicex_dxil_cache_mmap_find(&cache, rows[i].hash, &data, &size, &logical)) {
            ++misses;
            continue;
        }
        results[i].data = data;
        results[i].size = size;
        results[i].logical = logical;
    }
    QueryPerformanceCounter(&t2);

    const double open_ms = ms_between(t0, t1, freq);
    const double lookup_ms = ms_between(t1, t2, freq);
    std::printf("open_ms=%.2f lookup_ms=%.2f combined_ms=%.2f count=%u\n",
                open_ms, lookup_ms, open_ms + lookup_ms, cache.count);
    if (misses) {
        std::printf("FAIL: %u manifest keys missing from the pack\n", misses);
        failed = 1;
    }
    if (open_ms >= 50.0) {
        std::printf("FAIL gate: open_ms %.2f >= 50\n", open_ms);
        failed = 1;
    }
    if (open_ms + lookup_ms >= 300.0) {
        std::printf("FAIL gate: combined %.2f >= 300\n", open_ms + lookup_ms);
        failed = 1;
    }

    for (size_t i = 0; i < rows.size(); ++i) {
        if (results[i].size != (size_t)rows[i].size ||
            results[i].logical != ((rows[i].flags & DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL) ? 1 : 0)) {
            std::printf("FAIL: metadata mismatch row %zu (size %zu vs %llu, logical %d vs flags %u)\n",
                        i, results[i].size, (unsigned long long)rows[i].size,
                        results[i].logical, rows[i].flags);
            failed = 1;
            break;
        }
    }

    /* Aliases: manifest rows sharing one SHA-256 must resolve to the same
     * pointer, size and flag. */
    {
        std::unordered_map<std::string, size_t> first;
        for (size_t i = 0; i < rows.size(); ++i) {
            auto it = first.find(rows[i].sha);
            if (it == first.end()) {
                first[rows[i].sha] = i;
                continue;
            }
            const LookupResult& a = results[it->second];
            const LookupResult& b = results[i];
            if (a.data != b.data || a.size != b.size || a.logical != b.logical) {
                std::printf("FAIL: alias rows %zu/%zu for %s disagree\n",
                            it->second, i, rows[i].sha.c_str());
                failed = 1;
                break;
            }
        }
        std::printf("aliases: %zu unique payloads across %zu rows verified\n",
                    first.size(), rows.size());
    }

    /* Miss must clear every requested output. */
    {
        uint64_t absent = 0;
        for (const auto& row : rows) {
            if (row.hash != absent) break;
            ++absent;
        }
        const void* data = (const void*)1;
        size_t size = 77;
        int logical = 9;
        if (devicex_dxil_cache_mmap_find(&cache, absent, &data, &size, &logical) != 0 ||
            data != NULL || size != 0 || logical != 0) {
            std::printf("FAIL: miss did not return 0 / clear outputs\n");
            failed = 1;
        } else {
            std::printf("miss: absent key refused, outputs zeroed\n");
        }
    }

    /* Content verification outside the timer: every distinct SHA's loose
     * .dxil file must byte-match the mapped payload. */
    {
        std::unordered_map<std::string, size_t> seen;
        std::vector<char> file_bytes;
        uint64_t unique_bytes = 0;
        size_t checked = 0;
        LARGE_INTEGER io0, io1;
        QueryPerformanceCounter(&io0);
        for (size_t i = 0; i < rows.size(); ++i) {
            if (seen.count(rows[i].sha)) continue;
            seen[rows[i].sha] = i;
            std::string path = std::string(dir) + "/" + rows[i].sha + ".dxil";
            std::ifstream f(path, std::ios::binary);
            if (!f) {
                std::printf("FAIL: cannot open %s\n", path.c_str());
                failed = 1;
                break;
            }
            f.seekg(0, std::ios::end);
            const std::streamoff len = f.tellg();
            if (len < 0 || (uint64_t)len != rows[i].size ||
                results[i].size != rows[i].size || !results[i].data) {
                std::printf("FAIL: invalid file or mapped size for %s\n", path.c_str());
                failed = 1;
                break;
            }
            f.seekg(0, std::ios::beg);
            file_bytes.resize((size_t)len);
            if (len > 0) f.read(file_bytes.data(), len);
            if (!f && len > 0) {
                std::printf("FAIL: short read on %s\n", path.c_str());
                failed = 1;
                break;
            }
            if (std::memcmp(file_bytes.data(), results[i].data, (size_t)len) != 0) {
                std::printf("FAIL: payload mismatch for %s (file %lld vs mapped %zu)\n",
                            rows[i].sha.c_str(), (long long)len, results[i].size);
                failed = 1;
                break;
            }
            unique_bytes += (uint64_t)len;
            ++checked;
        }
        QueryPerformanceCounter(&io1);
        std::printf("content: %zu unique payloads verified, %llu bytes, io_ms=%.1f\n",
                    checked, (unsigned long long)unique_bytes,
                    ms_between(io0, io1, freq));
    }

    devicex_dxil_cache_mmap_close(&cache);
    if (cache.view != NULL || cache.index != NULL || cache.count != 0) {
        std::printf("FAIL: close left handle non-zero\n");
        failed = 1;
    }

    std::printf("result: %s\n", failed ? "FAIL" : "ok");
    return failed;
}
