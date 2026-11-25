/* gdkhost/xgameruntime.h -- clean-room, source-level XGameRuntime /
 * package-mount / platform-services seam.
 *
 * WHAT THIS IS
 * ------------
 * A non-boundary host for the runtime plumbing that a port must own itself:
 *
 *   XGameRuntimeInitialize / XGameRuntimeUninitialize / IsInitialized
 *   XGameGetXboxTitleId
 *   XSystemGetAnalyticsInfo
 *   XErrorReport / XGameEvent* family (local log only, never uploaded)
 *   XPackageMount / XPackageGetMountPath / XPackageUnmount
 *
 * XErrorReport and XPackageUnmount have no exact public ABI, so their
 * import bindings in maps/hosted.json are REFUSED (no-argument E_NOTIMPL).
 * The functions below remain host diagnostics and are still used by the
 * runtime-provider seam and by gdkhost_xpackage_close_mount_handle().
 *
 * It is not a binary shim, not a loader and not a DRM path.  No package
 * binary is read, mounted, decrypted or executed.  A mount is a mapping from
 * a caller-supplied *local directory* to an opaque handle; the mount path is
 * a normal Win32 directory.
 *
 * WHAT IS NOT HERE
 * ----------------
 * XUser* (identity/sign-in), XStore* (licensing/entitlements), XGameSave*
 * (cloud saves), token/signature minting, achievements, Xbox Live identity,
 * ERA / GameOS / xvmctrl / SRAM / catalog / CIK and encrypted-package
 * support.  Those remain absent from this library and BLOCKED in
 * tools/gdk-abi.  Do not add them here.
 *
 * SIGNATURE EVIDENCE
 * ------------------
 *   XGameRuntimeInitialize(void)                    public GDK documentation
 *   XGameRuntimeUninitialize(void)                  public GDK documentation
 *   XGameRuntimeIsInitialized(void)                 public GDK documentation
 *   XGameGetXboxTitleId(uint32_t*)                  public GDK documentation
 *   XPackageMount(const char*, handle*)              GDK catalog, medium
 *   XPackageGetMountPath(handle, size_t, char*, size_t*)  GDK catalog, medium
 *   XPackageUnmount(handle)                          not a public GDK name;
 *                                                    diagnostic host form
 *                                                    only (import REFUSED)
 *   XSystemGetAnalyticsInfo(void) -> struct by value  public GDK docs +
 *                                                    XSystemAnalyticsInfo
 *   XGameEventWrite(user, scid, session, name,       public GDK docs
 *                   dims, meas) -> HRESULT
 *   XErrorReport(...)                                signature unrecovered;
 *                                                    host function has its
 *                                                    own explicit signature
 *   XGameTelemetry*                                  family unrecovered; host
 *                                                    function has its own
 *                                                    explicit signature
 *
 * Every struct in this header is HOST-DEFINED unless its name says otherwise.
 * None is claimed to be layout-compatible with the NDA GDK headers.  Where a
 * GDK struct is unknown, the host struct is named `gdkhost_*`, its use sites
 * say "host-defined", and the unmangled GDK name is not emitted.
 *
 * XTaskQueue
 * ----------
 * The catalog has no XTaskQueue entry and the ABI is not recoverable from the
 * shipped modules.  This header therefore defines no XTaskQueue function and
 * no callback type.  GDKHOST_HAS_XTASKQUEUE is 0.  A port brings its own
 * thread pool; XGameRuntimeInitialize does not create one.
 *
 * THREADING
 * ---------
 * All functions are safe to call concurrently.  The content-root getter
 * returns a library-owned pointer whose contents another thread may replace.
 * Initialisation is ref-counted: each successful initialize adds one
 * reference, each
 * uninitialize removes one, and the last uninitialize releases the content
 * root, unmounts every package and resets the title id.  A double
 * uninitialize is a no-op.  A failed initialize (invalid options) does not
 * change the reference count.
 */
#ifndef GDKHOST_XGAMERUNTIME_H
#define GDKHOST_XGAMERUNTIME_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ================================================================== */
/* 0. Result codes specific to this module                            */
/* ================================================================== */
/* CO_E_NOTINITIALIZED.  Returned by mount when the runtime is not
 * initialised.  Everything else uses the standard codes in types.h. */
#define GDKHOST_E_NOTINITIALIZED  ((gdkhost_hresult)0x800401F0)
/* E_ACCESSDENIED, the same code the gdk-abi boundary layer uses.  This
 * module never returns it; it is documented here so a port can map a
 * boundary refusal without a second header. */
#define GDKHOST_E_BOUNDARY        ((gdkhost_hresult)0x80070005)

/* ================================================================== */
/* 1. Runtime lifetime                                                */
/* ================================================================== */
/* Host-defined options.  This is NOT the GDK XGameRuntimeOptions layout.
 *
 * The fields are our contract.  `flags` has no known public meaning, so all
 * bits are treated as unknown: they are preserved in the runtime state and
 * logged, never interpreted.  `reserved` is preserved byte-for-byte.  A
 * caller may pass a larger struct; the tail is not read or written.  A
 * caller must not pass a smaller one. */
#define GDKHOST_XGAME_RUNTIME_OPTIONS_VERSION   1u
#define GDKHOST_XGAME_RUNTIME_OPTIONS_KNOWN_FLAGS 0u

typedef struct gdkhost_xgame_runtime_options {
    uint32_t struct_size;   /* 0 or >= sizeof(*this) */
    uint32_t version;       /* 0 or 1 */
    uint32_t flags;         /* unknown bits preserved, never guessed */
    uint32_t reserved0;
    uint64_t reserved[6];   /* preserved, never interpreted */
} gdkhost_xgame_runtime_options;

/* One initialise call.  Returns S_OK, E_INVALIDARG for an options struct
 * with a bad size/version, and never crashes on a NULL options pointer
 * (NULL means "defaults"). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_runtime_initialize(void);

GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_runtime_initialize_ex(
    const gdkhost_xgame_runtime_options* options);

/* Remove one reference.  On the last reference: unmount every package,
 * forget the content root, restore the synthetic title id and clear the
 * stored options.  The local error/event log is process-lifetime diagnostics
 * and survives; clear it explicitly if needed. */
GDKHOST_API void GDKHOST_CALL
gdkhost_xgame_runtime_uninitialize(void);

/* 1 while the reference count is non-zero. */
GDKHOST_API gdkhost_bool GDKHOST_CALL
gdkhost_xgame_runtime_is_initialized(void);

/* Host-defined diagnostics snapshot.  Does not expose GDK internals. */
#define GDKHOST_XGAME_RUNTIME_INFO_VERSION 1u

typedef struct gdkhost_xgame_runtime_info {
    uint32_t struct_size;
    uint32_t version;
    uint32_t is_initialized;
    uint32_t init_count;        /* current references */
    uint64_t init_total;        /* successful initialize calls */
    uint64_t uninit_total;      /* uninitialize calls, including no-ops */
    uint32_t title_id;
    uint32_t options_received;  /* an options struct was supplied */
    uint32_t options_flags;     /* preserved last flags word */
    uint32_t active_mounts;
    uint32_t mount_limit;       /* GDKHOST_XPACKAGE_MAX_MOUNTS */
    uint32_t reserved0;
    uint64_t options_reserved[6]; /* preserved last reserved[6] */
    uint64_t error_reports;
    uint64_t events;
    uint64_t log_total;
    uint64_t log_evicted;
} gdkhost_xgame_runtime_info;

GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_runtime_get_info(gdkhost_xgame_runtime_info* info);

/* ================================================================== */
/* 2. Port-owned title identity                                       */
/* ================================================================== */
/* Documentation-only marker: this is the retail TitleId.  No function in
 * this library returns it. */
#define GDKHOST_XGAME_RETAIL_TITLE_ID      ((uint32_t)0x7952987Au)
/* The port's synthetic identity: "GD61" in big-endian byte order.  This is
 * deliberately not a Microsoft title id and not the retail id. */
#define GDKHOST_XGAME_SYNTHETIC_TITLE_ID   ((uint32_t)0x47443631u)

/* Returns the configured title id, or the synthetic constant.  The retail
 * id and 0 are rejected by the setter. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_get_xbox_title_id(uint32_t* title_id);

/* Configure a port-owned id.  E_INVALIDARG for 0 or the retail id.  The
 * value is reset to GDKHOST_XGAME_SYNTHETIC_TITLE_ID by the last
 * uninitialize. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_set_xbox_title_id(uint32_t title_id);

/* ================================================================== */
/* 3. Content root and package mounts                                 */
/* ================================================================== */
/* A mount is a validated, normalised LOCAL directory.  No encrypted
 * package, XVC, catalog, CIK or entitlement path exists here: a retail
 * encrypted package cannot be mounted because there is no code to read it.
 * The package identifier is validated as a name only; it is never used as
 * a path relative to the root, so a mount always exposes exactly the
 * caller-supplied directory. */
#define GDKHOST_XPACKAGE_MAX_PATH        512u
#define GDKHOST_XPACKAGE_MAX_IDENTIFIER  128u
#define GDKHOST_XPACKAGE_MAX_MOUNTS      16u

/* Opaque and owned by the library.  Do not free, copy or dereference it;
 * only pass it back to gdkhost_xpackage_get_mount_path / _ex / _size or
 * gdkhost_xpackage_unmount / _close_mount_handle. */
typedef struct gdkhost_xpackage_mount_handle gdkhost_xpackage_mount_handle;

/* Set the directory used by gdkhost_xpackage_mount().  The path must be an
 * absolute drive-letter local directory.  UNC/device paths, traversal
 * components, a reparse point on the final component and remote drives are
 * rejected.  Ancestor reparse points are not resolved; the caller owns the
 * path it supplies.  A missing directory returns GDKHOST_E_HOST_MISSING; a
 * non-directory returns GDKHOST_E_INVALIDARG.  The stored path is normalised
 * with GetFullPathNameW and encoded as UTF-8.  Setting a new root does not
 * disturb existing mounts.  NULL returns GDKHOST_E_POINTER. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_set_content_root(const char* path);

/* Returns the stored UTF-8 path, or NULL when unset.  The pointer is owned
 * by the library and remains valid until the next set/uninitialize. */
GDKHOST_API const char* GDKHOST_CALL
gdkhost_xgame_get_content_root(void);

/* Mount the configured content root.  `package_identifier` is a name:
 * non-empty, at most GDKHOST_XPACKAGE_MAX_IDENTIFIER-1 bytes, no absolute
 * path, no "." or ".." component, no Windows-forbidden characters.  It is
 * recorded for diagnostics only.
 *
 * Returns:
 *   S_OK                  *out is a non-NULL opaque handle
 *   E_POINTER             out is NULL
 *   E_INVALIDARG          identifier is NULL/empty/malformed
 *   E_NOTINITIALIZED      runtime is not initialised
 *   E_FAIL                no content root is configured
 *   E_OUTOFMEMORY         the bounded mount/handle table is full
 *
 * At most GDKHOST_XPACKAGE_MAX_MOUNTS mounts are active at once.  Handles are
 * never reused, so a stale handle cannot address a newer mount; the process
 * is therefore bounded to 4096 successful mount operations from first use.
 * Exhaustion is an honest E_OUTOFMEMORY, not a silent reuse. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_mount(const char* package_identifier,
                       gdkhost_xpackage_mount_handle** out);

/* Same as gdkhost_xpackage_mount(), but uses an explicit local directory
 * instead of the configured content root.  This is the host-side "map a
 * caller-supplied content root" entry point.  The directory is validated
 * and normalised exactly like gdkhost_xgame_set_content_root(). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_mount_root(const char* package_identifier,
                            const char* content_root,
                            gdkhost_xpackage_mount_handle** out);

/* Copy the mount path as UTF-8.  `*used` excludes the terminating NUL.
 *
 * This is the HOST EXTENSION with a used-size out parameter.  It is not the
 * public XPackageGetMountPath ABI (which has no `used` argument); use
 * gdkhost_xpackage_get_mount_path() for the exact three-argument shape.
 *
 *   path != NULL, size >= used+1 : S_OK, *used = strlen(path)
 *   path == NULL, size == 0      : S_OK, *used = required bytes incl. NUL
 *   path == NULL, size != 0      : E_POINTER, *used = required
 *   size too small               : E_INVALIDARG, *used = required
 *   stale/invalid handle         : E_INVALIDARG, *used = 0
 *   used == NULL                 : E_POINTER
 */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_path_ex(gdkhost_xpackage_mount_handle* mount,
                                   gdkhost_size size, char* path,
                                   gdkhost_size* used);

/* Exact public XPackageGetMountPath(mount, size_t pathSize, char* path).
 * pathSize includes the terminating NUL (as returned by
 * gdkhost_xpackage_get_mount_path_size).  E_INVALIDARG for a short buffer or
 * a stale handle, E_POINTER for a NULL path. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_path(gdkhost_xpackage_mount_handle* mount,
                                gdkhost_size path_size, char* path);

/* Exact public XPackageGetMountPathSize(mount, size_t* pathSize).  The value
 * includes the terminating NUL. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_path_size(gdkhost_xpackage_mount_handle* mount,
                                     gdkhost_size* path_size);

/* Diagnostic host extension; the import binding is REFUSED because
 * XPackageUnmount is not a public GDK name.  NULL and already-unmounted
 * handles are no-ops, so a double unmount is safe.  A stale handle from an
 * earlier mount never unmounts a newer mount. */
GDKHOST_API void GDKHOST_CALL
gdkhost_xpackage_unmount(gdkhost_xpackage_mount_handle* mount);

/* Exact public XPackageCloseMountHandle(mount); same as unmount. */
GDKHOST_API void GDKHOST_CALL
gdkhost_xpackage_close_mount_handle(gdkhost_xpackage_mount_handle* mount);

/* Number of active mounts, for diagnostics and tests. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_mount_count(uint32_t* count);

/* ------------------------------------------------------------------ */
/* 3b. Exact public package-layout queries                            */
/* ------------------------------------------------------------------ */
/* XPackageGetUserLocale(size_t localeSize, char* locale).  The host returns
 * the current user locale (GetUserDefaultLocaleName).  No package locale is
 * inferred; a local-directory mount has no layout.xml. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_get_user_locale(gdkhost_size locale_size, char* locale);

/* XPackageChunkSelectorType (public enum : uint32_t). */
#define GDKHOST_XPACKAGE_SELECTOR_LANGUAGE 0u
#define GDKHOST_XPACKAGE_SELECTOR_TAG      1u
#define GDKHOST_XPACKAGE_SELECTOR_CHUNK    2u
#define GDKHOST_XPACKAGE_SELECTOR_FEATURE  3u

/* XPackageChunkSelector (public layout: uint32_t type, 4 bytes padding, a
 * union of two pointers / a uint32 chunk id / 8-byte value). */
typedef struct gdkhost_xpackage_chunk_selector {
    uint32_t type;
    uint32_t reserved;
    union {
        const char* language;
        const char* tag;
        const char* feature;
        uint32_t chunk_id;
        uint64_t value;
    } u;
} gdkhost_xpackage_chunk_selector;

/* XPackageChunkAvailability (public enum : uint32_t). */
#define GDKHOST_XPACKAGE_AVAILABILITY_READY       0u
#define GDKHOST_XPACKAGE_AVAILABILITY_PENDING     1u
#define GDKHOST_XPACKAGE_AVAILABILITY_INSTALLABLE 2u
#define GDKHOST_XPACKAGE_AVAILABILITY_UNAVAILABLE 3u

/* XPackageFeature (public layout). */
typedef struct gdkhost_xpackage_feature {
    const char* id;
    const char* display_name;
    const char* tags;
    uint8_t hidden;
    uint8_t reserved[3];
    uint32_t store_id_count;
    const char* const* store_ids;
} gdkhost_xpackage_feature;

/* XPackageFeatureEnumerationCallback returns true to continue. */
typedef gdkhost_bool (GDKHOST_CALL* gdkhost_xpackage_feature_callback)(
    void* context, const gdkhost_xpackage_feature* feature);

/* XPackageEnumerateFeatures(const char*, void*, callback*).  A local
 * directory has no layout features, so this succeeds and calls the callback
 * zero times. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_enumerate_features(
    const char* package_identifier, void* context,
    gdkhost_xpackage_feature_callback callback);

/* XPackageFindChunkAvailability(const char*, uint32_t selectorCount,
 * XPackageChunkSelector*, XPackageChunkAvailability*).  The mounted content
 * is a complete local directory, so every valid selector is Ready.  An
 * unknown selector type or a NULL selector value is E_INVALIDARG; nothing is
 * written in that case. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xpackage_find_chunk_availability(
    const char* package_identifier, uint32_t selector_count,
    const gdkhost_xpackage_chunk_selector* selectors,
    uint32_t* availability);

/* ================================================================== */
/* 4. Analytics (host data, never a Scarlett claim)                   */
/* ================================================================== */
/* HOST-DEFINED diagnostic struct for host callers.  The public GDK
 * XSystemAnalyticsInfo layout IS recovered and is modelled exactly in
 * section 4b; this richer struct is not the import binding.  device_type is
 * one of the host constants below; a host PC is never reported as a console
 * or a Scarlett. */
#define GDKHOST_XSYSTEM_ANALYTICS_INFO_VERSION 1u
#define GDKHOST_XSYSTEM_DEVICE_TYPE_UNKNOWN   0u
#define GDKHOST_XSYSTEM_DEVICE_TYPE_PC        1u
#define GDKHOST_XSYSTEM_DEVICE_TYPE_CONSOLE   2u
#define GDKHOST_XSYSTEM_DEVICE_TYPE_SCARLETT  3u /* never returned */

typedef struct gdkhost_xsystem_analytics_info {
    uint32_t struct_size;
    uint32_t version;
    uint32_t device_type;       /* HOST-DEFINED: PC */
    uint32_t is_console;        /* 0 on the host */
    uint32_t is_scarlett;       /* 0 on the host */
    uint32_t is_64bit;
    uint32_t os_major;
    uint32_t os_minor;
    uint32_t os_build;
    uint32_t os_revision;
    uint32_t process_id;
    uint32_t reserved0;
    char     os_version[64];    /* "major.minor.build" */
    char     sandbox_id[64];    /* "PC"; never an Xbox sandbox */
    char     device_id[64];     /* host process id, not a console serial */
    char     architecture[16];  /* "x64", "x86", "arm64" or "unknown" */
    uint64_t reserved[8];       /* zero; not interpreted */
} gdkhost_xsystem_analytics_info;

/* Fill host data.  struct_size 0 means sizeof(*info); version 0 or 1.
 * A larger struct is accepted and the tail is left untouched.  A smaller
 * struct or an unknown version returns E_INVALIDARG.  NULL returns
 * E_POINTER.  is_console and is_scarlett are always 0. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xsystem_get_analytics_info(gdkhost_xsystem_analytics_info* info);

/* ------------------------------------------------------------------ */
/* 4b. XSystemGetAnalyticsInfo -- exact console ABI                    */
/* ------------------------------------------------------------------ */
/* SOURCED: docs.xbox.com XSystemGetAnalyticsInfo and the public
 * XSystemAnalyticsInfo / XVersion structures (learn.microsoft.com
 * gdk-2510/gdk-2604/gdk-2610):
 *
 *     typedef struct XVersion {                     // XGameRuntimeTypes.h
 *         union {
 *             struct { uint16_t major, minor, build, revision; };
 *             uint64_t Value;
 *         };
 *     } XVersion;                                   // 8 bytes
 *
 *     typedef struct XSystemAnalyticsInfo {         // XSystem.h
 *         XVersion osVersion;                       // +0x00
 *         XVersion hostingOsVersion;                // +0x08
 *         char family[64];                          // +0x10
 *         char form[64];                            // +0x50
 *     } XSystemAnalyticsInfo;                       // 0x90 bytes
 *
 *     XSystemAnalyticsInfo XSystemGetAnalyticsInfo(void);
 *
 * The function takes no arguments and returns the structure BY VALUE.  On
 * x64 that is the Microsoft hidden-return-pointer form: the caller passes
 * the address of a 0x90-byte result buffer in RCX and the callee returns
 * that same pointer in RAX.  This is the form a retail title calls, and the
 * xvalkyrie testbed implements it the same way
 * (src/runtime/modules/gameruntime/system.cpp: analytics_info).
 *
 * gdkhost_xsystem_analytics_info_exact is layout-identical to the public
 * structure; gdkhost_xsystem_get_analytics_info_exact is the exact-ABI
 * entry point bound for XGameRuntime.dll!XSystemGetAnalyticsInfo.  The
 * host-defined gdkhost_xsystem_analytics_info / _get_analytics_info above
 * remain a richer local diagnostic for host callers and are not the import
 * binding.  The host fills family="Windows", form="PC"; it never claims an
 * Xbox family or form. */
typedef struct gdkhost_xversion {
    uint16_t major;
    uint16_t minor;
    uint16_t build;
    uint16_t revision;
} gdkhost_xversion;                              /* 8 bytes; XVersion */

typedef struct gdkhost_xsystem_analytics_info_exact {
    gdkhost_xversion os_version;         /* +0x00: XVersion osVersion */
    gdkhost_xversion hosting_os_version; /* +0x08: XVersion hostingOsVersion */
    char             family[64];         /* +0x10: device family */
    char             form[64];           /* +0x50: device form */
} gdkhost_xsystem_analytics_info_exact;          /* 0x90 bytes */

#define GDKHOST_XSYSTEM_ANALYTICS_INFO_EXACT_SIZE 0x90u

/* Exact console ABI: no parameters, returns the structure by value.  The
 * returned pointer (RAX) is the hidden result pointer the caller supplied
 * in RCX.  Never fails and never touches a network, identity or Store
 * surface. */
GDKHOST_API gdkhost_xsystem_analytics_info_exact GDKHOST_CALL
gdkhost_xsystem_get_analytics_info_exact(void);

/* ================================================================== */
/* 5. Error report and event/telemetry log (local only)               */
/* ================================================================== */
#define GDKHOST_XGAME_LOG_CAPACITY   64u
#define GDKHOST_XGAME_LOG_NAME_MAX   64u
#define GDKHOST_XGAME_LOG_DETAIL_MAX 192u

#define GDKHOST_XGAME_LOG_KIND_ERROR   1u
#define GDKHOST_XGAME_LOG_KIND_EVENT   2u

typedef struct gdkhost_xgame_log_entry {
    uint64_t sequence;       /* 1-based, never reused */
    uint32_t kind;           /* GDKHOST_XGAME_LOG_KIND_* */
    uint32_t level;          /* 0=error 3=trace */
    gdkhost_hresult hr;
    uint32_t thread_id;
    uint32_t reserved;
    uint64_t tick_ms;        /* GetTickCount64 */
    char     name[GDKHOST_XGAME_LOG_NAME_MAX];
    char     detail[GDKHOST_XGAME_LOG_DETAIL_MAX];
} gdkhost_xgame_log_entry;

#define GDKHOST_XGAME_LOG_STATS_VERSION 1u

typedef struct gdkhost_xgame_log_stats {
    uint32_t struct_size;
    uint32_t version;
    uint32_t capacity;
    uint32_t count;          /* retained entries */
    uint64_t total;          /* entries ever recorded */
    uint64_t evicted;        /* overwritten when the ring was full */
    uint64_t error_reports;
    uint64_t events;
    uint64_t next_sequence;
} gdkhost_xgame_log_stats;

/* Record a fatal error locally.  `context` may be NULL.  Never uploads,
 * never opens a network handle, never writes a file.  This is a diagnostic
 * host form: the XErrorReport import binding is REFUSED because its public
 * signature is unrecovered. */
GDKHOST_API void GDKHOST_CALL
gdkhost_xerror_report(gdkhost_hresult hr, const char* context);

/* Record an event/telemetry item locally.  `name` must be non-NULL;
 * `payload` may be NULL.  Never uploaded.  Returns E_POINTER for a NULL
 * name and records nothing in that case. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_event_emit(const char* name, const char* json_payload);

/* Alias with the catalogued name shape.  Same local-only behaviour. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_telemetry_event(const char* name, const char* json_payload);

/* XGameEventWrite -- exact console ABI.
 * SOURCED: docs.xbox.com XGameEventWrite (XGameEvent.h):
 *
 *     HRESULT XGameEventWrite(
 *         XUserHandle user,
 *         const char* serviceConfigId,
 *         const char* playSessionId,
 *         const char* eventName,
 *         const char* dimensionsJson,
 *         const char* measurementsJson);
 *
 * XUserHandle is an opaque pointer (8 bytes), so the x64 call is six
 * pointer-sized arguments in RCX, RDX, R8, R9, [rsp+0x28], [rsp+0x30] and
 * an HRESULT in EAX.  The host records the event in the local ring buffer
 * (name + a compact dimension/measurement summary) and returns S_OK.  It
 * never uploads and never opens a network handle.  A NULL eventName is
 * E_POINTER and records nothing. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xgame_event_write(
    void* user, const char* service_config_id, const char* play_session_id,
    const char* event_name, const char* dimensions_json,
    const char* measurements_json);

GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xerror_report_count(uint64_t* count);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_event_count(uint64_t* count);

/* 0 = oldest retained entry.  Returns S_FALSE when index >= count. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_log_get(uint32_t index, gdkhost_xgame_log_entry* entry);

GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_log_stats_get(gdkhost_xgame_log_stats* stats);

/* Drop retained entries and reset every counter.  Does not touch runtime
 * lifetime or mounts. */
GDKHOST_API void GDKHOST_CALL
gdkhost_xgame_log_clear(void);

/* ================================================================== */
/* 6. Documented absent surface                                       */
/* ================================================================== */
/* XTaskQueue/XAsync/XThread are NOT declared in this header.  They now live
 * in gdkhost/xtaskqueue.h (clean-room implementation) and are reached by the
 * package DLLs through the recovered runtime provider protocol in
 * gdkhost/xgameruntime_provider.h (QueryApiImpl, interface 073B7DCB-...),
 * not through import names.  Evidence: tools/gdk-abi/thunks and
 * extract/vice-parity/runtime-thunks/thunk-abi.md.  The statement in the
 * file header above predates that recovery. */
#define GDKHOST_HAS_XTASKQUEUE 1

/* No XUser*, XStore*, XGameSave*, token, achievement, ERA, GameOS, xvmctrl,
 * SRAM, catalog, CIK or entitlement function is declared.  A port that
 * needs one must supply its own lawful service or drop the feature. */

/* ================================================================== */
/* 7. Optional unmangled names for relinked clean-room code            */
/* ================================================================== */
/* Only signatures whose shape is public/catalogued are aliased.  There is
 * still deliberately no `XErrorReport` or `XGameTelemetry*` alias: their
 * signatures are not recovered.  XSystemGetAnalyticsInfo and XGameEventWrite
 * ARE public, so their exact-ABI forms are aliased here.  These names do not
 * make a prebuilt retail PE work; its import table still asks for the
 * console module. */
#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
long GDKHOST_CALL XGameRuntimeInitialize(void);
void GDKHOST_CALL XGameRuntimeUninitialize(void);
int  GDKHOST_CALL XGameRuntimeIsInitialized(void);
long GDKHOST_CALL XGameGetXboxTitleId(uint32_t* title_id);
/* Exact public ABI: no parameters, returns the structure by value. */
gdkhost_xsystem_analytics_info_exact GDKHOST_CALL XSystemGetAnalyticsInfo(void);
/* Exact public ABI: six pointer-sized arguments, HRESULT return. */
long GDKHOST_CALL XGameEventWrite(void* user, const char* service_config_id,
                                  const char* play_session_id,
                                  const char* event_name,
                                  const char* dimensions_json,
                                  const char* measurements_json);
long GDKHOST_CALL XPackageMount(const char* package_identifier,
                                gdkhost_xpackage_mount_handle** out);
/* Exact public ABI: no used-size out parameter. */
long GDKHOST_CALL XPackageGetMountPath(gdkhost_xpackage_mount_handle* mount,
                                       gdkhost_size path_size, char* path);
long GDKHOST_CALL XPackageGetMountPathSize(gdkhost_xpackage_mount_handle* mount,
                                           gdkhost_size* path_size);
void GDKHOST_CALL XPackageCloseMountHandle(
    gdkhost_xpackage_mount_handle* mount);
long GDKHOST_CALL XPackageGetUserLocale(gdkhost_size locale_size, char* locale);
long GDKHOST_CALL XPackageEnumerateFeatures(
    const char* package_identifier, void* context,
    gdkhost_xpackage_feature_callback callback);
long GDKHOST_CALL XPackageFindChunkAvailability(
    const char* package_identifier, uint32_t selector_count,
    const gdkhost_xpackage_chunk_selector* selectors, uint32_t* availability);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XGAMERUNTIME_H */
