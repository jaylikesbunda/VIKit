/* gdkhost/xpersistentlocalstorage.h -- Persistent Local Storage (PLS).
 *
 * SOURCED: learn.microsoft.com / docs.xbox.com GDK reference
 * `system/xpersistentlocalstorage` (gdk-2510 / gdk-2604 / gdk-2610).  The six
 * public entry points and their parameter lists are documented:
 *
 *   HRESULT XPersistentLocalStorageGetPathSize(size_t* pathSize);
 *   HRESULT XPersistentLocalStorageGetPath(size_t pathSize, char* path,
 *                                          size_t* pathUsed);
 *   HRESULT XPersistentLocalStorageGetSpaceInfo(
 *               XPersistentLocalStorageSpaceInfo* info);
 *   HRESULT XPersistentLocalStorageMountForPackage(
 *               const char* packageIdentifier,
 *               XPackageMountHandle* mountHandle);
 *   HRESULT XPersistentLocalStoragePromptUserForSpaceAsync(
 *               uint64_t requestedBytes, XAsyncBlock* asyncBlock);
 *   HRESULT XPersistentLocalStoragePromptUserForSpaceResult(
 *               XAsyncBlock* asyncBlock);
 *
 * The host backs PLS with a writable local directory.  On a console PLS is a
 * provisioned, encrypted, integrity-checked XVD; here it is an ordinary
 * directory whose provisioning is *checked* rather than assumed:
 *
 *   * the directory must exist or be creatable,
 *   * a probe file must be written and deleted (so a read-only or
 *     policy-blocked location is refused, not reported as usable),
 *   * the volume must report at least GDKHOST_PLS_MIN_FREE_BYTES free.
 *
 * Lost on the host: encryption, tamper resistance, the console's guaranteed
 * provisioning (so the free-space check can still fail at any later write),
 * and cross-title shareable PLS (only the local title's PLS exists, so
 * XPersistentLocalStorageMountForPackage fails with
 * HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) for any other package).
 *
 * PLS is documented as *not implemented on PC*; PromptUserForSpace therefore
 * completes immediately with E_ABORT ("the user took no action") instead of
 * opening a shell UI.  That is a documented result, not a guess.
 */
#ifndef GDKHOST_XPERSISTENTLOCALSTORAGE_H
#define GDKHOST_XPERSISTENTLOCALSTORAGE_H

#include "types.h"
#include "xtaskqueue.h"

#ifdef __cplusplus
extern "C" {
#endif

#define GDKHOST_PLS_MAX_PATH 512u
#define GDKHOST_PLS_MAX_IDENTIFIER 128u

/* The provisioning floor: a PLS root with less free space than this is
 * refused (HRESULT_FROM_WIN32(ERROR_DISK_FULL)). */
#define GDKHOST_PLS_MIN_FREE_BYTES (2ull * 1024ull * 1024ull * 1024ull)

/* What a console title is provisioned with by default in this host. */
#define GDKHOST_PLS_DEFAULT_BYTES  (2ull * 1024ull * 1024ull * 1024ull)

/* Public struct (four uint64_t, 32 bytes). */
typedef struct gdkhost_pls_space_info {
    uint64_t available_free_bytes;
    uint64_t total_free_bytes;
    uint64_t used_bytes;
    uint64_t total_bytes;
} gdkhost_pls_space_info;

/* Host diagnostic view of the backing directory. */
typedef struct gdkhost_pls_info {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    char     path[GDKHOST_PLS_MAX_PATH];
    char     title_identifier[GDKHOST_PLS_MAX_IDENTIFIER];
    uint32_t provisioned;          /* directory created + write probe ok */
    uint32_t write_verified;       /* the probe file round-tripped */
    uint64_t total_bytes;          /* provisioned PLS size */
    uint64_t used_bytes;           /* bytes of files under the root */
    uint64_t available_free_bytes; /* min(total - used, volume free) */
    uint64_t total_free_bytes;     /* volume free */
    uint64_t volume_free_bytes;
    uint64_t min_free_required;
    uint32_t last_win32_error;
    uint32_t reserved;
} gdkhost_pls_info;

#define GDKHOST_PLS_INFO_VERSION 1u

/* Host extension: choose the PLS root (default %LOCALAPPDATA%\gdkhost\pls,
 * override GDKHOST_PLS_ROOT) and the local title identifier.  Both reset the
 * provisioned state, so the next call re-provisions. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_set_root(
    const char* path);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_set_title_identifier(
    const char* identifier);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_set_total_bytes(
    uint64_t total_bytes);
GDKHOST_API void GDKHOST_CALL gdkhost_pls_reset(void);

/* Host extension: provision now (create + write probe + free-space check) and
 * report the state.  The public entry points provision lazily. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_provision(void);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_info(
    gdkhost_pls_info* info);

/* The six exact public entry points. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_path_size(
    size_t* path_size);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_path(
    size_t path_size, char* path, size_t* path_used);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_space_info(
    gdkhost_pls_space_info* info);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_pls_mount_for_package(
    const char* package_identifier, void** mount_handle);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_pls_prompt_user_for_space_async(uint64_t requested_bytes,
                                        gdkhost_xasync_block* async_block);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_pls_prompt_user_for_space_result(gdkhost_xasync_block* async_block);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XPERSISTENTLOCALSTORAGE_H */
