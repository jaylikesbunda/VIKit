/* gdkhost/xtitleprofile.h -- the console environment a title is launched into.
 *
 * The host can present several PC hosts, but a title compiled for Xbox Series
 * X (Scarlett / "Anaconda") expects one fixed console model.  This module
 * records that model explicitly instead of letting it fall out of whatever PC
 * the process happens to run on:
 *
 *   memory class      Advanced title memory, ~13.5 GiB of the 16 GiB pool
 *   CPU view          7 physical cores / 14 hardware threads (SMT)
 *   locale            en-US
 *   launch chunks     1000..1014 and 3000..3009, launch marker 3009
 *
 * Applying a profile wires it into the modules that answer those questions:
 * gdkhost_get_xbox_topology() (cores/threads and the affinity mask),
 * gdkhost_xpackage_get_user_locale(), gdkhost_xpackage_find_chunk_availability()
 * and the XMem title budget (gdkhost_xmem_set_title_budget()).
 *
 * It is deliberately opt-in: without gdkhost_title_profile_apply() every
 * module keeps reporting the host truth, so nothing silently claims to be a
 * console.  `cores`/`threads` are still clamped to what the host actually has;
 * a 4-thread PC never claims 14 threads.
 */
#ifndef GDKHOST_XTITLEPROFILE_H
#define GDKHOST_XTITLEPROFILE_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Advanced title memory on Xbox Series X: 13.5 GiB of the 16 GiB pool. */
#define GDKHOST_TITLE_MEMORY_ADVANCED_BYTES (13824ull * 1024ull * 1024ull)
/* The full console pool, for reference: 16 GiB. */
#define GDKHOST_TITLE_MEMORY_TOTAL_BYTES    (16384ull * 1024ull * 1024ull)

#define GDKHOST_TITLE_MEMORY_CLASS_STANDARD 0u
#define GDKHOST_TITLE_MEMORY_CLASS_ADVANCED 1u

#define GDKHOST_TITLE_PROFILE_VERSION 1u

typedef struct gdkhost_title_profile {
    uint32_t struct_size;
    uint32_t version;               /* 1 */
    char     name[32];              /* "Anaconda-Advanced" */
    uint32_t memory_class;          /* GDKHOST_TITLE_MEMORY_CLASS_* */
    uint32_t cores;                 /* 7 */
    uint32_t threads;               /* 14 */
    char     locale[16];            /* "en-US" */
    uint32_t launch_chunk_first;    /* 1000 */
    uint32_t launch_chunk_last;     /* 1014 */
    uint32_t extra_chunk_first;     /* 3000 */
    uint32_t extra_chunk_last;      /* 3009 */
    uint32_t launch_marker_chunk;   /* 3009 */
    uint32_t reserved;
    uint64_t title_memory_bytes;    /* 13.5 GiB */
} gdkhost_title_profile;

/* Fill the Anaconda / Advanced defaults described above. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_title_profile_default(
    gdkhost_title_profile* profile);

/* Apply a profile (NULL = the default).  Returns E_INVALIDARG for a profile
 * whose chunk ranges are inverted or whose locale is empty. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_title_profile_apply(
    const gdkhost_title_profile* profile);

/* Forget the profile: every module reports the host truth again. */
GDKHOST_API void GDKHOST_CALL gdkhost_title_profile_clear(void);

/* S_FALSE when no profile is applied; *profile is then zeroed. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_title_profile_active(
    gdkhost_title_profile* profile);

/* 1 when chunk_id is part of the applied launch set (or when no profile is
 * applied, where every chunk of a complete local mount is present). */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_title_profile_chunk_ready(
    uint32_t chunk_id);

/* The profile locale, or NULL when no profile is applied. */
GDKHOST_API const char* GDKHOST_CALL gdkhost_title_profile_locale(void);

/* CPU view override for gdkhost_get_xbox_topology(): 0 when no profile is
 * applied, else the profile's cores/threads. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_title_profile_cpu_view(
    uint32_t* cores, uint32_t* threads);

/* The launch marker chunk (3009 for the default profile), 0 when none. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_title_profile_launch_marker(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XTITLEPROFILE_H */
