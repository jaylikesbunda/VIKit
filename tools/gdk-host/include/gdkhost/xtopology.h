/* gdkhost/xtopology.h -- Xbox Series topology clamp, affinity and timing.
 *
 * The console exposes a 7-core / 14-thread CPU to a title (8 cores / 16
 * threads with one core reserved for the system).  A PC host can have more
 * or fewer; this module reports the host truth and the clamped Xbox view,
 * and applies an affinity mask that never exceeds 14 logical processors.
 *
 * QPC is the wall clock.  RDTSC is only reported as usable when CPUID says
 * the TSC exists and is invariant; it is a cycle counter, not a time base.
 */
#ifndef GDKHOST_XTOPOLOGY_H
#define GDKHOST_XTOPOLOGY_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

#define GDKHOST_XBOX_SERIES_CORES   7u
#define GDKHOST_XBOX_SERIES_THREADS 14u

typedef struct gdkhost_cpu_topology {
    uint32_t struct_size;
    uint32_t version;              /* 2 */
    uint32_t source_cores;         /* host physical cores seen */
    uint32_t source_threads;       /* host logical processors seen */
    uint32_t xbox_cores;           /* min(source_cores, profile or 7) */
    uint32_t xbox_threads;         /* min(source_threads, profile or 14) */
    uint32_t clamped;              /* 1 when the host exceeded the Xbox model */
    uint32_t group_count;          /* processor groups */
    uint64_t process_mask;         /* group-0 process affinity */
    uint64_t xbox_mask;            /* process mask clamped to <= 14 bits */
    /* version 2: 1 when a title profile supplied the cores/threads view. */
    uint32_t profile_applied;
    uint32_t reserved;
} gdkhost_cpu_topology;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_get_xbox_topology(
    gdkhost_cpu_topology* topology);

/* Intersect a requested mask with the Xbox view.  A zero intersection falls
 * back to the full Xbox mask, so the result is never zero. */
GDKHOST_API uint64_t GDKHOST_CALL gdkhost_clamp_xbox_affinity(
    uint64_t requested_mask);

/* Apply the clamped mask to a thread (NULL = current thread).  Uses group 0
 * so a >64-processor host is still handled.  Fails closed with E_NOTIMPL if
 * the group affinity API is unavailable. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_apply_xbox_affinity(
    void* thread_handle);

typedef struct gdkhost_timing_info {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    uint64_t qpc_frequency;
    uint64_t qpc_start;
    uint64_t qpc_end;
    uint64_t qpc_delta;
    uint32_t qpc_stable;
    uint32_t rdtsc_supported;      /* TSC present and invariant */
    uint32_t invariant_tsc;
    uint32_t reserved0;
    uint64_t tsc_per_second_estimate;
    uint64_t tsc_start;
    uint64_t tsc_end;
} gdkhost_timing_info;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_timing_query(
    gdkhost_timing_info* info);

/* 0 when RDTSC is not usable on this host; never a fabricated value. */
GDKHOST_API uint64_t GDKHOST_CALL gdkhost_rdtsc_ticks(void);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_rdtsc_supported(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XTOPOLOGY_H */
