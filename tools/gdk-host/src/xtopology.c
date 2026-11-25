/* xtopology.c -- Xbox Series CPU clamp, affinity and QPC/RDTSC audit. */
#include "internal.h"
#include "gdkhost/xtopology.h"

#include <stdlib.h>

#if defined(__x86_64__) || defined(__i386__) || defined(_M_X64) || \
    defined(_M_IX86)
#  define GDKHOST_X86 1
#  if defined(__GNUC__)
#    include <cpuid.h>
#  endif
#endif

static uint32_t popcount64(uint64_t value)
{
#if defined(__GNUC__) || defined(__clang__)
    return (uint32_t)__builtin_popcountll(value);
#else
    uint32_t count = 0;
    while (value) {
        count += (uint32_t)(value & 1u);
        value >>= 1;
    }
    return count;
#endif
}

static uint32_t count_host_topology(uint32_t* cores, uint32_t* threads,
                                    uint32_t* groups)
{
    DWORD length = 0;
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX* buffer;
    DWORD offset = 0;
    DWORD error;

    *cores = 0;
    *threads = 0;
    *groups = (uint32_t)GetActiveProcessorGroupCount();
    if (*groups == 0u) *groups = 1u;

    if (!GetLogicalProcessorInformationEx(RelationProcessorCore, NULL,
                                          &length)) {
        error = GetLastError();
        if (error != ERROR_INSUFFICIENT_BUFFER) return 0u;
    }
    if (length == 0) return 0u;
    buffer = (SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX*)malloc(length);
    if (!buffer) return 0u;
    if (!GetLogicalProcessorInformationEx(RelationProcessorCore, buffer,
                                          &length)) {
        free(buffer);
        return 0u;
    }
    while (offset < length) {
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX* entry =
            (SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX*)((uint8_t*)buffer +
                                                       offset);
        if (entry->Relationship == RelationProcessorCore) {
            WORD group;
            (*cores)++;
            for (group = 0; group < entry->Processor.GroupCount; ++group) {
                *threads += popcount64((uint64_t)
                    entry->Processor.GroupMask[group].Mask);
            }
        }
        if (entry->Size == 0u) break;
        offset += entry->Size;
    }
    free(buffer);
    return 1u;
}

static uint64_t compute_xbox_mask(uint64_t* process_mask_out)
{
    DWORD_PTR process_mask = 0;
    DWORD_PTR system_mask = 0;
    uint64_t mask;
    uint32_t group0_count;

    if (!GetProcessAffinityMask(GetCurrentProcess(), &process_mask,
                                &system_mask)) {
        process_mask = 0;
        system_mask = 0;
    }
    if (process_mask_out) *process_mask_out = (uint64_t)process_mask;
    mask = (uint64_t)process_mask;
    if (mask == 0u) mask = (uint64_t)system_mask;

    group0_count = GetActiveProcessorCount(0);
    if (group0_count == 0u) group0_count = 64u;
    if (group0_count < GDKHOST_XBOX_SERIES_THREADS) {
        mask &= ((uint64_t)1u << group0_count) - 1u;
    } else {
        mask &= ((uint64_t)1u << GDKHOST_XBOX_SERIES_THREADS) - 1u;
    }
    if (mask == 0u) {
        /* Process affinity may only have bits above the first 14; keep the
         * lowest one instead of returning an unusable empty mask. */
        uint64_t source = (uint64_t)process_mask;
        if (source == 0u) source = (uint64_t)system_mask;
        if (source != 0u) mask = source & (~source + 1u);
        else mask = 1u;
    }
    return mask;
}

gdkhost_hresult GDKHOST_CALL gdkhost_get_xbox_topology(
    gdkhost_cpu_topology* topology)
{
    uint32_t cores = 0;
    uint32_t threads = 0;
    uint32_t groups = 1;
    uint64_t process_mask = 0;

    if (!topology) return GDKHOST_E_POINTER;
    if (topology->struct_size != 0u &&
        topology->struct_size < (uint32_t)sizeof *topology) {
        return GDKHOST_E_INVALIDARG;
    }
    if (topology->version > 2u) return GDKHOST_E_INVALIDARG;

    if (!count_host_topology(&cores, &threads, &groups)) {
        /* Fall back to the flat SYSTEM_INFO count; still clamped below. */
        SYSTEM_INFO info;
        GetSystemInfo(&info);
        cores = info.dwNumberOfProcessors ? info.dwNumberOfProcessors : 1u;
        threads = cores;
        groups = 1u;
    }
    if (cores == 0u) cores = 1u;
    if (threads == 0u) threads = 1u;

    memset(topology, 0, sizeof *topology);
    topology->struct_size = (uint32_t)sizeof *topology;
    topology->version = 2u;
    topology->source_cores = cores;
    topology->source_threads = threads;
    topology->xbox_cores = cores < GDKHOST_XBOX_SERIES_CORES
                               ? cores : GDKHOST_XBOX_SERIES_CORES;
    topology->xbox_threads = threads < GDKHOST_XBOX_SERIES_THREADS
                                 ? threads : GDKHOST_XBOX_SERIES_THREADS;
    /* A console title sees one fixed model (7 cores / 14 threads).  When a
     * title profile is applied the host presents it, still clamped to what
     * the machine really has so nothing is over-promised. */
    {
        uint32_t profile_cores = 0u;
        uint32_t profile_threads = 0u;
        if (gdkhost_title_profile_cpu_view(&profile_cores, &profile_threads)) {
            topology->profile_applied = 1u;
            if (profile_cores != 0u) {
                topology->xbox_cores = cores < profile_cores
                                           ? cores : profile_cores;
            }
            if (profile_threads != 0u) {
                topology->xbox_threads = threads < profile_threads
                                             ? threads : profile_threads;
            }
        }
    }
    if (topology->xbox_cores == 0u) topology->xbox_cores = 1u;
    if (topology->xbox_threads == 0u) topology->xbox_threads = 1u;
    topology->clamped = (cores > GDKHOST_XBOX_SERIES_CORES ||
                         threads > GDKHOST_XBOX_SERIES_THREADS) ? 1u : 0u;
    topology->group_count = groups;
    topology->xbox_mask = compute_xbox_mask(&process_mask);
    topology->process_mask = process_mask;
    return GDKHOST_S_OK;
}

uint64_t GDKHOST_CALL gdkhost_clamp_xbox_affinity(uint64_t requested_mask)
{
    uint64_t allowed = compute_xbox_mask(NULL);
    uint64_t result = requested_mask & allowed;
    if (result == 0u) result = allowed;
    return result;
}

gdkhost_hresult GDKHOST_CALL gdkhost_apply_xbox_affinity(void* thread_handle)
{
    HANDLE thread = thread_handle ? (HANDLE)thread_handle : GetCurrentThread();
    GROUP_AFFINITY affinity;
    uint64_t mask = compute_xbox_mask(NULL);

    memset(&affinity, 0, sizeof affinity);
    affinity.Group = 0;
    affinity.Mask = (KAFFINITY)mask;
    if (!SetThreadGroupAffinity(thread, &affinity, NULL)) {
        return (gdkhost_hresult)HRESULT_FROM_WIN32(GetLastError());
    }
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* timing                                                             */
/* ------------------------------------------------------------------ */
static void cpu_features(uint32_t* has_tsc, uint32_t* invariant)
{
    *has_tsc = 0u;
    *invariant = 0u;
#if defined(GDKHOST_X86) && defined(__GNUC__)
    {
        unsigned int eax = 0, ebx = 0, ecx = 0, edx = 0;
        unsigned int max_extended = __get_cpuid_max(0x80000000u, NULL);

        if (__get_cpuid(1u, &eax, &ebx, &ecx, &edx) != 0 &&
            (edx & (1u << 4)) != 0u) {
            *has_tsc = 1u;
        }
        if (max_extended >= 0x80000007u &&
            __get_cpuid(0x80000007u, &eax, &ebx, &ecx, &edx) != 0 &&
            (edx & (1u << 8)) != 0u) {
            *invariant = 1u;
        }
    }
#endif
}

static uint64_t read_tsc(void)
{
#if defined(GDKHOST_X86) && defined(__GNUC__)
    uint32_t low = 0, high = 0;
    __asm__ __volatile__("rdtsc" : "=a"(low), "=d"(high));
    return ((uint64_t)high << 32) | low;
#else
    return 0u;
#endif
}

gdkhost_bool GDKHOST_CALL gdkhost_rdtsc_supported(void)
{
    uint32_t has_tsc = 0;
    uint32_t invariant = 0;
    cpu_features(&has_tsc, &invariant);
    return (has_tsc && invariant) ? GDKHOST_TRUE : GDKHOST_FALSE;
}

uint64_t GDKHOST_CALL gdkhost_rdtsc_ticks(void)
{
    if (!gdkhost_rdtsc_supported()) return 0u;
    return read_tsc();
}

gdkhost_hresult GDKHOST_CALL gdkhost_timing_query(gdkhost_timing_info* info)
{
    LARGE_INTEGER frequency;
    LARGE_INTEGER start;
    LARGE_INTEGER end;
    uint32_t has_tsc = 0;
    uint32_t invariant = 0;

    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0u &&
        info->struct_size < (uint32_t)sizeof *info) {
        return GDKHOST_E_INVALIDARG;
    }
    if (info->version > 1u) return GDKHOST_E_INVALIDARG;

    memset(info, 0, sizeof *info);
    info->struct_size = (uint32_t)sizeof *info;
    info->version = 1u;

    if (!QueryPerformanceFrequency(&frequency) || frequency.QuadPart <= 0) {
        return GDKHOST_E_FAIL;
    }
    QueryPerformanceCounter(&start);
    QueryPerformanceCounter(&end);
    info->qpc_frequency = (uint64_t)frequency.QuadPart;
    info->qpc_start = (uint64_t)start.QuadPart;
    info->qpc_end = (uint64_t)end.QuadPart;
    info->qpc_delta = (uint64_t)(end.QuadPart - start.QuadPart);
    info->qpc_stable = (end.QuadPart >= start.QuadPart) ? 1u : 0u;

    cpu_features(&has_tsc, &invariant);
    info->invariant_tsc = invariant;
    info->rdtsc_supported = (has_tsc && invariant) ? 1u : 0u;
    if (info->rdtsc_supported) {
        LARGE_INTEGER before;
        LARGE_INTEGER after;
        uint64_t tsc_before;
        uint64_t tsc_after;

        QueryPerformanceCounter(&before);
        tsc_before = read_tsc();
        Sleep(10);
        tsc_after = read_tsc();
        QueryPerformanceCounter(&after);
        info->tsc_start = tsc_before;
        info->tsc_end = tsc_after;
        if (after.QuadPart > before.QuadPart && tsc_after > tsc_before) {
            uint64_t qpc_delta = (uint64_t)(after.QuadPart - before.QuadPart);
            info->tsc_per_second_estimate =
                ((tsc_after - tsc_before) * (uint64_t)frequency.QuadPart) /
                qpc_delta;
        }
    }
    return GDKHOST_S_OK;
}
