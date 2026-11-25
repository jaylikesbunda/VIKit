/* xtitleprofile.c -- the fixed console environment a title is launched into.
 * See gdkhost/xtitleprofile.h.  Opt-in: nothing here changes a module's
 * answer until gdkhost_title_profile_apply() has been called. */
#include "internal.h"
#include "gdkhost/xtitleprofile.h"

static SRWLOCK g_profile_lock = SRWLOCK_INIT;
static gdkhost_title_profile g_profile;
static int g_profile_active;

static void copy_text(char* dst, size_t capacity, const char* src)
{
    size_t n;
    if (!dst || capacity == 0) return;
    if (!src) src = "";
    n = strlen(src);
    if (n >= capacity) n = capacity - 1u;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

gdkhost_hresult GDKHOST_CALL gdkhost_title_profile_default(
    gdkhost_title_profile* profile)
{
    if (!profile) return GDKHOST_E_POINTER;
    memset(profile, 0, sizeof *profile);
    profile->struct_size = (uint32_t)sizeof *profile;
    profile->version = GDKHOST_TITLE_PROFILE_VERSION;
    copy_text(profile->name, sizeof profile->name, "Anaconda-Advanced");
    profile->memory_class = GDKHOST_TITLE_MEMORY_CLASS_ADVANCED;
    profile->cores = GDKHOST_XBOX_SERIES_CORES;
    profile->threads = GDKHOST_XBOX_SERIES_THREADS;
    copy_text(profile->locale, sizeof profile->locale, "en-US");
    profile->launch_chunk_first = 1000u;
    profile->launch_chunk_last = 1014u;
    profile->extra_chunk_first = 3000u;
    profile->extra_chunk_last = 3009u;
    profile->launch_marker_chunk = 3009u;
    profile->title_memory_bytes = GDKHOST_TITLE_MEMORY_ADVANCED_BYTES;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_title_profile_apply(
    const gdkhost_title_profile* profile)
{
    gdkhost_title_profile local;

    if (profile) {
        if (profile->struct_size != 0 &&
            profile->struct_size < (uint32_t)sizeof local) {
            return GDKHOST_E_INVALIDARG;
        }
        if (profile->version != 0 &&
            profile->version > GDKHOST_TITLE_PROFILE_VERSION) {
            return GDKHOST_E_INVALIDARG;
        }
        local = *profile;
        if (local.cores == 0u || local.threads == 0u) {
            return GDKHOST_E_INVALIDARG;
        }
        if (local.threads < local.cores) return GDKHOST_E_INVALIDARG;
        if (!local.locale[0]) return GDKHOST_E_INVALIDARG;
        local.locale[sizeof local.locale - 1u] = '\0';
        local.name[sizeof local.name - 1u] = '\0';
        if (local.launch_chunk_last < local.launch_chunk_first) {
            return GDKHOST_E_INVALIDARG;
        }
        if (local.extra_chunk_last < local.extra_chunk_first) {
            return GDKHOST_E_INVALIDARG;
        }
        if (local.title_memory_bytes == 0u) {
            return GDKHOST_E_INVALIDARG;
        }
        local.struct_size = (uint32_t)sizeof local;
        if (local.version == 0u) local.version = GDKHOST_TITLE_PROFILE_VERSION;
    } else {
        (void)gdkhost_title_profile_default(&local);
    }

    AcquireSRWLockExclusive(&g_profile_lock);
    g_profile = local;
    g_profile_active = 1;
    ReleaseSRWLockExclusive(&g_profile_lock);

    /* The XMem arena enforces the title budget; 0 would mean unlimited. */
    (void)gdkhost_xmem_set_title_budget(local.title_memory_bytes);

    {
        char line[160];
        snprintf(line, sizeof line,
                 "title profile applied: %s, %.2f GiB, %uc/%ut, locale %s, "
                 "launch chunks %u..%u and %u..%u (marker %u)",
                 local.name,
                 (double)local.title_memory_bytes / (1024.0 * 1024.0 * 1024.0),
                 local.cores, local.threads, local.locale,
                 local.launch_chunk_first, local.launch_chunk_last,
                 local.extra_chunk_first, local.extra_chunk_last,
                 local.launch_marker_chunk);
        gdkhost_log(2, line);
    }
    return GDKHOST_S_OK;
}

void GDKHOST_CALL gdkhost_title_profile_clear(void)
{
    AcquireSRWLockExclusive(&g_profile_lock);
    memset(&g_profile, 0, sizeof g_profile);
    g_profile_active = 0;
    ReleaseSRWLockExclusive(&g_profile_lock);
    (void)gdkhost_xmem_set_title_budget(0u);
}

gdkhost_hresult GDKHOST_CALL gdkhost_title_profile_active(
    gdkhost_title_profile* profile)
{
    int active;
    if (!profile) return GDKHOST_E_POINTER;
    AcquireSRWLockShared(&g_profile_lock);
    active = g_profile_active;
    if (active) *profile = g_profile;
    else memset(profile, 0, sizeof *profile);
    ReleaseSRWLockShared(&g_profile_lock);
    return active ? GDKHOST_S_OK : GDKHOST_S_FALSE;
}

gdkhost_bool GDKHOST_CALL gdkhost_title_profile_chunk_ready(uint32_t chunk_id)
{
    int active;
    int ready = 1;

    AcquireSRWLockShared(&g_profile_lock);
    active = g_profile_active;
    if (active) {
        ready = ((chunk_id >= g_profile.launch_chunk_first &&
                  chunk_id <= g_profile.launch_chunk_last) ||
                 (chunk_id >= g_profile.extra_chunk_first &&
                  chunk_id <= g_profile.extra_chunk_last)) ? 1 : 0;
    }
    ReleaseSRWLockShared(&g_profile_lock);
    return ready ? GDKHOST_TRUE : GDKHOST_FALSE;
}

const char* GDKHOST_CALL gdkhost_title_profile_locale(void)
{
    /* Returns a pointer into the static profile, which only changes under the
     * exclusive lock; callers copy it immediately. */
    const char* result = NULL;
    AcquireSRWLockShared(&g_profile_lock);
    if (g_profile_active && g_profile.locale[0]) result = g_profile.locale;
    ReleaseSRWLockShared(&g_profile_lock);
    return result;
}

gdkhost_bool GDKHOST_CALL gdkhost_title_profile_cpu_view(uint32_t* cores,
                                                         uint32_t* threads)
{
    int active;
    AcquireSRWLockShared(&g_profile_lock);
    active = g_profile_active;
    if (active) {
        if (cores) *cores = g_profile.cores;
        if (threads) *threads = g_profile.threads;
    } else {
        if (cores) *cores = 0u;
        if (threads) *threads = 0u;
    }
    ReleaseSRWLockShared(&g_profile_lock);
    return active ? GDKHOST_TRUE : GDKHOST_FALSE;
}

uint32_t GDKHOST_CALL gdkhost_title_profile_launch_marker(void)
{
    uint32_t marker = 0u;
    AcquireSRWLockShared(&g_profile_lock);
    if (g_profile_active) marker = g_profile.launch_marker_chunk;
    ReleaseSRWLockShared(&g_profile_lock);
    return marker;
}
