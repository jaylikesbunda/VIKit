/* xpackage.c -- clean-room local-directory package mounts.
 *
 * This is deliberately not a package container reader.  A mount is a
 * validated local directory plus a diagnostic identifier.  There is no XVC,
 * catalog, CIK, entitlement or encrypted-content path here, so a retail
 * encrypted package cannot be mounted: the code to read one does not exist.
 */
#include "internal.h"
#include "xgameruntime_internal.h"

#include <wchar.h>

#define GDKHOST_XPACKAGE_HANDLE_MAGIC 0x58504B48u /* "XPKH" */
#define GDKHOST_XPACKAGE_HANDLE_POOL  4096u
#define GDKHOST_XPACKAGE_WIDE_PATH    2048u
#define GDKHOST_XPACKAGE_UTF8_PATH    8192u

struct gdkhost_xpackage_mount_handle {
    uint32_t magic;
    uint32_t slot;
    uint32_t generation;
    uint32_t active;
};

typedef struct mount_slot {
    uint32_t active;
    uint32_t generation;
    gdkhost_xpackage_mount_handle* handle;
    char root[GDKHOST_XPACKAGE_MAX_PATH];
    char identifier[GDKHOST_XPACKAGE_MAX_IDENTIFIER];
} mount_slot;

static mount_slot g_slots[GDKHOST_XPACKAGE_MAX_MOUNTS];
static gdkhost_xpackage_mount_handle g_handles[GDKHOST_XPACKAGE_HANDLE_POOL];
static uint32_t g_handle_cursor;
static uint32_t g_slot_generation = 1u;

static char g_content_root[GDKHOST_XPACKAGE_MAX_PATH];

/* ------------------------------------------------------------------ */
/* path / identifier validation                                       */
/* ------------------------------------------------------------------ */
static int ascii_alpha(char c)
{
    return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z');
}

static int has_dot_component(const char* text)
{
    const char* p = text;

    while (*p) {
        const char* start;
        size_t length;

        while (*p == '/' || *p == '\\') p++;
        if (!*p) break;
        start = p;
        while (*p && *p != '/' && *p != '\\') p++;
        length = (size_t)(p - start);
        if (length == 1u && start[0] == '.') return 1;
        if (length == 2u && start[0] == '.' && start[1] == '.') return 1;
    }
    return 0;
}

static int valid_path_text(const char* text)
{
    size_t i;

    if (!text || !text[0]) return 0;
    if (text[0] == '\\' && text[1] == '\\' &&
        (text[2] == '?' || text[2] == '.')) {
        return 0; /* device namespace, not a normal local directory */
    }

    for (i = 0; text[i]; ++i) {
        unsigned char c = (unsigned char)text[i];

        if (c < 0x20u || c == 0x7Fu) return 0;
        if (c == '<' || c == '>' || c == '"' || c == '|' ||
            c == '?' || c == '*') {
            return 0;
        }
        if (c == ':') {
            if (i != 1u || !ascii_alpha(text[0])) return 0;
            if (text[2] != '\\' && text[2] != '/') return 0;
        }
    }
    return !has_dot_component(text);
}

static int valid_identifier(const char* text)
{
    size_t i;
    size_t length;

    if (!text || !text[0]) return 0;
    length = strlen(text);
    if (length >= GDKHOST_XPACKAGE_MAX_IDENTIFIER) return 0;
    if (text[0] == '/' || text[0] == '\\') return 0;
    if (length >= 2u && text[1] == ':' && ascii_alpha(text[0])) return 0;

    for (i = 0; text[i]; ++i) {
        unsigned char c = (unsigned char)text[i];
        if (c < 0x20u || c == 0x7Fu) return 0;
        if (c == '<' || c == '>' || c == '"' || c == '|' ||
            c == '?' || c == '*' || c == ':') {
            return 0;
        }
    }
    return !has_dot_component(text);
}

static int absolute_wide_path(const wchar_t* path)
{
    if (!path || !path[0]) return 0;

    /* Only drive-letter absolute paths are accepted.  UNC and device paths
     * are rejected here; the caller's drive is checked for DRIVE_REMOTE
     * later.  Ancestor reparse points are not resolved. */
    if (path[1] == L':' && (path[2] == L'\\' || path[2] == L'/')) {
        return ascii_alpha((char)path[0]) ? 1 : 0;
    }
    return 0;
}

static gdkhost_hresult normalize_directory(const char* path, char* out,
                                           gdkhost_size out_size)
{
    wchar_t wide[GDKHOST_XPACKAGE_WIDE_PATH];
    wchar_t full[GDKHOST_XPACKAGE_WIDE_PATH];
    char utf8[GDKHOST_XPACKAGE_UTF8_PATH];
    DWORD attributes;
    DWORD length;
    int converted;
    size_t trimmed;

    if (!path || !out || out_size == 0u) return GDKHOST_E_POINTER;
    if (!path[0]) return GDKHOST_E_INVALIDARG;
    if (strlen(path) >= GDKHOST_XPACKAGE_MAX_PATH) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!valid_path_text(path)) return GDKHOST_E_INVALIDARG;

    converted = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1,
                                    wide, (int)GDKHOST_COUNTOF(wide));
    if (converted <= 0) return GDKHOST_E_INVALIDARG;
    if (!absolute_wide_path(wide)) return GDKHOST_E_INVALIDARG;

    length = GetFullPathNameW(wide, (DWORD)GDKHOST_COUNTOF(full), full, NULL);
    if (length == 0 || length >= (DWORD)GDKHOST_COUNTOF(full)) {
        return GDKHOST_E_INVALIDARG;
    }

    /* GetFullPathNameW resolves "." and ".." but never leaves a rooted
     * absolute path.  Trim trailing separators except a drive root. */
    trimmed = wcslen(full);
    while (trimmed > 0u &&
           (full[trimmed - 1u] == L'\\' || full[trimmed - 1u] == L'/')) {
        if (trimmed == 3u && full[1] == L':') break;
        full[trimmed - 1u] = L'\0';
        trimmed--;
    }

    {
        wchar_t drive_root[4];
        UINT drive_type;

        drive_root[0] = full[0];
        drive_root[1] = L':';
        drive_root[2] = L'\\';
        drive_root[3] = L'\0';
        drive_type = GetDriveTypeW(drive_root);
        if (drive_type == DRIVE_REMOTE || drive_type == DRIVE_NO_ROOT_DIR) {
            return GDKHOST_E_INVALIDARG;
        }
    }

    attributes = GetFileAttributesW(full);
    if (attributes == INVALID_FILE_ATTRIBUTES) {
        DWORD error = GetLastError();
        if (error == ERROR_FILE_NOT_FOUND || error == ERROR_PATH_NOT_FOUND) {
            return GDKHOST_E_HOST_MISSING;
        }
        return GDKHOST_E_FAIL;
    }
    if ((attributes & FILE_ATTRIBUTE_DIRECTORY) == 0u) {
        return GDKHOST_E_INVALIDARG;
    }
    /* A junction/symlink could point at content outside the supplied
     * directory (including a network share).  Refuse it instead of silently
     * widening the mount. */
    if ((attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0u) {
        return GDKHOST_E_INVALIDARG;
    }

    converted = WideCharToMultiByte(CP_UTF8, 0, full, -1, utf8,
                                    (int)sizeof utf8, NULL, NULL);
    if (converted <= 0 || (size_t)converted > (size_t)out_size) {
        return GDKHOST_E_INVALIDARG;
    }
    memcpy(out, utf8, (size_t)converted);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* handle table helpers                                               */
/* ------------------------------------------------------------------ */
static int handle_index(const gdkhost_xpackage_mount_handle* handle)
{
    uintptr_t value = (uintptr_t)handle;
    uintptr_t base = (uintptr_t)&g_handles[0];
    uintptr_t end = base + sizeof g_handles;
    uintptr_t offset;

    if (value < base || value >= end) return -1;
    offset = value - base;
    if ((offset % sizeof g_handles[0]) != 0u) return -1;
    return (int)(offset / sizeof g_handles[0]);
}

/* Caller holds the lock. */
static mount_slot* slot_for_handle_locked(
    gdkhost_xpackage_mount_handle* handle)
{
    gdkhost_xpackage_mount_handle* stored;
    mount_slot* slot;
    int index;

    index = handle_index(handle);
    if (index < 0) return NULL;
    stored = &g_handles[index];
    if (stored->magic != GDKHOST_XPACKAGE_HANDLE_MAGIC) return NULL;
    if (stored->active != 1u) return NULL;
    if (stored->slot >= GDKHOST_XPACKAGE_MAX_MOUNTS) return NULL;
    slot = &g_slots[stored->slot];
    if (slot->active != 1u) return NULL;
    if (slot->handle != stored) return NULL;
    if (slot->generation != stored->generation) return NULL;
    return slot;
}

/* Caller holds the lock.  root must already be normalised. */
static gdkhost_hresult mount_locked(const char* identifier, const char* root,
                                    gdkhost_xpackage_mount_handle** out)
{
    mount_slot* slot = NULL;
    gdkhost_xpackage_mount_handle* handle;
    uint32_t i;
    size_t root_length;
    size_t identifier_length;

    if (!gdkhost__xgame_initialized_locked()) {
        return GDKHOST_E_NOTINITIALIZED;
    }
    if (!identifier || !valid_identifier(identifier)) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!root || !root[0]) return GDKHOST_E_FAIL;

    root_length = strlen(root);
    if (root_length >= sizeof g_slots[0].root) return GDKHOST_E_INVALIDARG;
    identifier_length = strlen(identifier);
    if (identifier_length >= sizeof g_slots[0].identifier) {
        return GDKHOST_E_INVALIDARG;
    }

    for (i = 0; i < GDKHOST_XPACKAGE_MAX_MOUNTS; ++i) {
        if (g_slots[i].active == 0u) {
            slot = &g_slots[i];
            break;
        }
    }
    if (!slot) return GDKHOST_E_OUTOFMEMORY;

    /* Handles are never reused, so an old handle can never be mistaken for
     * a newer mount.  The pool is bounded; exhaustion is honest failure. */
    if (g_handle_cursor >= GDKHOST_XPACKAGE_HANDLE_POOL) {
        return GDKHOST_E_OUTOFMEMORY;
    }
    handle = &g_handles[g_handle_cursor++];

    g_slot_generation++;
    if (g_slot_generation == 0u) g_slot_generation++;

    memset(slot, 0, sizeof *slot);
    slot->active = 1u;
    slot->generation = g_slot_generation;
    slot->handle = handle;
    memcpy(slot->root, root, root_length + 1u);
    memcpy(slot->identifier, identifier, identifier_length + 1u);

    memset(handle, 0, sizeof *handle);
    handle->magic = GDKHOST_XPACKAGE_HANDLE_MAGIC;
    handle->slot = i;
    handle->generation = slot->generation;
    handle->active = 1u;

    *out = handle;
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* public surface                                                     */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_set_content_root(const char* path)
{
    char normalized[GDKHOST_XPACKAGE_MAX_PATH];
    gdkhost_hresult hr;

    hr = normalize_directory(path, normalized, sizeof normalized);
    if (GDKHOST_FAILED(hr)) return hr;

    gdkhost__xgame_lock();
    memcpy(g_content_root, normalized, strlen(normalized) + 1u);
    gdkhost__xgame_unlock();
    gdkhost_log(2, "XGameRuntime content root set");
    return GDKHOST_S_OK;
}

const char* GDKHOST_CALL
gdkhost_xgame_get_content_root(void)
{
    const char* result;

    gdkhost__xgame_lock();
    result = g_content_root[0] ? g_content_root : NULL;
    gdkhost__xgame_unlock();
    return result;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_mount(const char* package_identifier,
                       gdkhost_xpackage_mount_handle** out)
{
    char root_copy[GDKHOST_XPACKAGE_MAX_PATH];
    char normalized[GDKHOST_XPACKAGE_MAX_PATH];
    gdkhost_hresult hr;
    size_t length;

    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!package_identifier || !valid_identifier(package_identifier)) {
        return GDKHOST_E_INVALIDARG;
    }

    gdkhost__xgame_lock();
    if (!gdkhost__xgame_initialized_locked()) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_NOTINITIALIZED;
    }
    if (!g_content_root[0]) {
        gdkhost__xgame_unlock();
        gdkhost_log(1, "XPackageMount: no content root configured");
        return GDKHOST_E_FAIL;
    }
    length = strlen(g_content_root);
    if (length >= sizeof root_copy) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_FAIL;
    }
    memcpy(root_copy, g_content_root, length + 1u);
    gdkhost__xgame_unlock();

    /* Revalidate the configured root at mount time: a directory that was
     * removed after it was configured is an honest E_HOST_MISSING, not a
     * successful mount to a path that cannot be opened. */
    hr = normalize_directory(root_copy, normalized, sizeof normalized);
    if (GDKHOST_FAILED(hr)) return hr;

    gdkhost__xgame_lock();
    hr = mount_locked(package_identifier, normalized, out);
    gdkhost__xgame_unlock();
    return hr;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_mount_root(const char* package_identifier,
                            const char* content_root,
                            gdkhost_xpackage_mount_handle** out)
{
    char normalized[GDKHOST_XPACKAGE_MAX_PATH];
    gdkhost_hresult hr;

    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!package_identifier || !content_root) return GDKHOST_E_POINTER;
    if (!valid_identifier(package_identifier)) return GDKHOST_E_INVALIDARG;

    /* Give "runtime not initialised" precedence over path validation, then
     * check again under the lock after the file-system work. */
    gdkhost__xgame_lock();
    if (!gdkhost__xgame_initialized_locked()) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_NOTINITIALIZED;
    }
    gdkhost__xgame_unlock();

    hr = normalize_directory(content_root, normalized, sizeof normalized);
    if (GDKHOST_FAILED(hr)) return hr;

    gdkhost__xgame_lock();
    hr = mount_locked(package_identifier, normalized, out);
    gdkhost__xgame_unlock();
    return hr;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_path_ex(gdkhost_xpackage_mount_handle* mount,
                                   gdkhost_size size, char* path,
                                   gdkhost_size* used)
{
    mount_slot* slot;
    size_t required;
    size_t length;

    if (!used) return GDKHOST_E_POINTER;
    *used = 0;
    if (!mount) return GDKHOST_E_INVALIDARG;

    gdkhost__xgame_lock();
    slot = slot_for_handle_locked(mount);
    if (!slot) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_INVALIDARG;
    }

    length = strlen(slot->root);
    required = length + 1u;

    if (!path) {
        *used = required;
        gdkhost__xgame_unlock();
        return (size == 0u) ? GDKHOST_S_OK : GDKHOST_E_POINTER;
    }
    if (size < required) {
        *used = required;
        gdkhost__xgame_unlock();
        return GDKHOST_E_INVALIDARG;
    }

    memcpy(path, slot->root, required);
    *used = length;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

/* Exact public XPackageGetMountPath(mount, pathSize, path). */
gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_path(gdkhost_xpackage_mount_handle* mount,
                                gdkhost_size path_size, char* path)
{
    mount_slot* slot;
    size_t required;

    if (!mount) return GDKHOST_E_INVALIDARG;
    if (!path) return GDKHOST_E_POINTER;

    gdkhost__xgame_lock();
    slot = slot_for_handle_locked(mount);
    if (!slot) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_INVALIDARG;
    }
    required = strlen(slot->root) + 1u;
    if (path_size < required) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_INVALIDARG;
    }
    memcpy(path, slot->root, required);
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

/* Exact public XPackageGetMountPathSize(mount, pathSize). */
gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_path_size(gdkhost_xpackage_mount_handle* mount,
                                     gdkhost_size* path_size)
{
    mount_slot* slot;

    if (!path_size) return GDKHOST_E_POINTER;
    *path_size = 0u;
    if (!mount) return GDKHOST_E_INVALIDARG;

    gdkhost__xgame_lock();
    slot = slot_for_handle_locked(mount);
    if (!slot) {
        gdkhost__xgame_unlock();
        return GDKHOST_E_INVALIDARG;
    }
    *path_size = strlen(slot->root) + 1u;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

void GDKHOST_CALL
gdkhost_xpackage_unmount(gdkhost_xpackage_mount_handle* mount)
{
    mount_slot* slot;
    gdkhost_xpackage_mount_handle* stored;

    if (!mount) return;

    gdkhost__xgame_lock();
    slot = slot_for_handle_locked(mount);
    if (slot) {
        stored = slot->handle;
        slot->active = 0u;
        slot->handle = NULL;
        memset(slot->root, 0, sizeof slot->root);
        memset(slot->identifier, 0, sizeof slot->identifier);
        if (stored) stored->active = 0u;
    }
    gdkhost__xgame_unlock();
}

void GDKHOST_CALL
gdkhost_xpackage_close_mount_handle(gdkhost_xpackage_mount_handle* mount)
{
    gdkhost_xpackage_unmount(mount);
}

/* ------------------------------------------------------------------ */
/* exact public package-layout queries                                */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_user_locale(gdkhost_size locale_size, char* locale)
{
    wchar_t wide[LOCALE_NAME_MAX_LENGTH];
    char utf8[LOCALE_NAME_MAX_LENGTH * 4];
    int length;
    int converted;
    const char* profile_locale;

    if (!locale) return GDKHOST_E_POINTER;
    if (locale_size == 0u) return GDKHOST_E_INVALIDARG;

    /* A title launched with a console profile sees the console locale, not
     * whatever the PC desktop is set to. */
    profile_locale = gdkhost_title_profile_locale();
    if (profile_locale && profile_locale[0]) {
        size_t required = strlen(profile_locale) + 1u;
        if (required > (size_t)locale_size) return GDKHOST_E_INVALIDARG;
        memcpy(locale, profile_locale, required);
        return GDKHOST_S_OK;
    }

    length = GetUserDefaultLocaleName(wide,
                                      (int)(sizeof wide / sizeof wide[0]));
    if (length <= 0) {
        /* A host without a locale still gets a stable ASCII fallback. */
        if (locale_size < sizeof "en-US") return GDKHOST_E_INVALIDARG;
        memcpy(locale, "en-US", sizeof "en-US");
        gdkhost_log(1, "XPackageGetUserLocale: no host locale; using en-US");
        return GDKHOST_S_OK;
    }
    converted = WideCharToMultiByte(CP_UTF8, 0, wide, -1, utf8,
                                    (int)sizeof utf8, NULL, NULL);
    if (converted <= 0) return GDKHOST_E_FAIL;
    if ((size_t)converted > (size_t)locale_size) {
        return GDKHOST_E_INVALIDARG;
    }
    memcpy(locale, utf8, (size_t)converted);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_enumerate_features(
    const char* package_identifier, void* context,
    gdkhost_xpackage_feature_callback callback)
{
    (void)context;
    if (!package_identifier || !package_identifier[0]) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!callback) return GDKHOST_E_POINTER;
    /* A local-directory mount has no layout.xml, so there are zero features.
     * The callback is never invoked; that is an empty enumeration, not a
     * guessed layout. */
    gdkhost_log(2, "XPackageEnumerateFeatures: local-directory mount has no "
                   "layout features (0 enumerated)");
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_find_chunk_availability(
    const char* package_identifier, uint32_t selector_count,
    const gdkhost_xpackage_chunk_selector* selectors,
    uint32_t* availability)
{
    uint32_t index;
    uint32_t worst = GDKHOST_XPACKAGE_AVAILABILITY_READY;

    if (!availability) return GDKHOST_E_POINTER;
    if (!package_identifier || !package_identifier[0]) {
        return GDKHOST_E_INVALIDARG;
    }
    if (selector_count != 0u && !selectors) return GDKHOST_E_INVALIDARG;
    for (index = 0; index < selector_count; ++index) {
        switch (selectors[index].type) {
        case GDKHOST_XPACKAGE_SELECTOR_LANGUAGE:
            if (!selectors[index].u.language) return GDKHOST_E_INVALIDARG;
            break;
        case GDKHOST_XPACKAGE_SELECTOR_TAG:
            if (!selectors[index].u.tag) return GDKHOST_E_INVALIDARG;
            break;
        case GDKHOST_XPACKAGE_SELECTOR_FEATURE:
            if (!selectors[index].u.feature) return GDKHOST_E_INVALIDARG;
            break;
        case GDKHOST_XPACKAGE_SELECTOR_CHUNK:
            /* A console launch installs a known chunk set.  When a title
             * profile is applied, only that set is present; without a
             * profile every chunk of a complete local mount is present. */
            if (!gdkhost_title_profile_chunk_ready(
                    selectors[index].u.chunk_id)) {
                worst = GDKHOST_XPACKAGE_AVAILABILITY_UNAVAILABLE;
            }
            break;
        default:
            /* Refuse an unknown selector type rather than guessing. */
            return GDKHOST_E_INVALIDARG;
        }
    }
    /* The host mount is a complete local directory: every selected chunk that
     * is part of the launch set is present and readable. */
    *availability = worst;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_count(uint32_t* count)
{
    if (!count) return GDKHOST_E_POINTER;
    gdkhost__xgame_lock();
    *count = gdkhost__xpackage_active_count_locked();
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* lifecycle hooks used by xgameruntime.c                             */
/* ------------------------------------------------------------------ */
void gdkhost__xpackage_reset_locked(void)
{
    uint32_t i;

    memset(g_slots, 0, sizeof g_slots);
    for (i = 0; i < GDKHOST_XPACKAGE_HANDLE_POOL; ++i) {
        g_handles[i].active = 0u;
    }
    g_content_root[0] = '\0';
    /* g_handle_cursor is intentionally not reset: a handle from before
     * uninitialize must never alias a handle created afterwards. */
}

uint32_t gdkhost__xpackage_active_count_locked(void)
{
    uint32_t i;
    uint32_t count = 0u;

    for (i = 0; i < GDKHOST_XPACKAGE_MAX_MOUNTS; ++i) {
        if (g_slots[i].active != 0u) count++;
    }
    return count;
}
