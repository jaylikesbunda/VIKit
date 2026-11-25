/* gdk_names.c -- optional unmangled GDK names for relinked clean-room code.
 *
 * Build this file with GDKHOST_ENABLE_GDK_NAMES=1 to get XMemAlloc,
 * XMemFree, XMemVirtualQuery, XMemGetWorkingSetStatistics,
 * D3D12SerializeVersionedRootSignature, D3D12CreateRootSignatureDeserializer,
 * XAudio2Create and the recovered XGameRuntime/XPackage plumbing names
 * (including XSystemGetAnalyticsInfo and XGameEventWrite) in the static
 * library.
 *
 * This does NOT make a prebuilt retail PE work: its import table still asks
 * for xmem.dll / d3d12_xs.dll / XAudio2_9.dll#1.  The names exist so a
 * recompiled source tree can keep its call sites.  Never build a DLL named
 * xmem.dll or d3d12_xs.dll from this object.
 */
#define GDKHOST_ENABLE_GDK_NAMES 1
#include "internal.h"

void* GDKHOST_CALL XMemAlloc(gdkhost_size size, uint64_t attributes)
{
    return gdkhost_xmem_alloc(size, attributes);
}

void GDKHOST_CALL XMemFree(void* p, uint64_t attributes)
{
    gdkhost_xmem_free(p, attributes);
}

/* The public XMEMALLOC_ROUTINE page names these as the default routines.
 * On the host the arena is always the default; expose the names so relinked
 * code that installs XMemSetAllocationHooks() still links. */
void* GDKHOST_CALL XMemAllocDefault(gdkhost_size size, uint64_t attributes)
{
    return gdkhost_xmem_alloc(size, attributes);
}

void GDKHOST_CALL XMemFreeDefault(void* p, uint64_t attributes)
{
    gdkhost_xmem_free(p, attributes);
}

gdkhost_bool GDKHOST_CALL XMemVirtualQuery(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer)
{
    return gdkhost_xmem_virtual_query(process, address, buffer);
}

gdkhost_bool GDKHOST_CALL XMemGetWorkingSetStatistics(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics)
{
    return gdkhost_xmem_get_working_set_statistics(working_set_flags,
                                                   statistics);
}

long GDKHOST_CALL D3D12SerializeVersionedRootSignature(
    const gdkhost_d3d12_versioned_root_signature_desc* desc,
    void** blob, void** error_blob)
{
    return (long)gdkhost_d3d12_serialize_versioned_root_signature(
        desc, blob, error_blob);
}

long GDKHOST_CALL D3D12CreateRootSignatureDeserializer(
    const void* data, gdkhost_size size,
    const gdkhost_guid* riid, void** out)
{
    return (long)gdkhost_d3d12_create_root_signature_deserializer(
        data, size, riid, out);
}

long GDKHOST_CALL XAudio2Create(gdkhost_IXAudio2** out, uint32_t flags,
                               uint32_t processor)
{
    return (long)gdkhost_xaudio2_create(out, flags, processor);
}

/* XGameRuntime plumbing.  These aliases exist only for the recovered
 * signatures; the XErrorReport/XGameTelemetry signatures deliberately have
 * no alias.  XSystemGetAnalyticsInfo and XGameEventWrite are public and use
 * their exact recovered forms. */
long GDKHOST_CALL XGameRuntimeInitialize(void)
{
    return (long)gdkhost_xgame_runtime_initialize();
}

void GDKHOST_CALL XGameRuntimeUninitialize(void)
{
    gdkhost_xgame_runtime_uninitialize();
}

int GDKHOST_CALL XGameRuntimeIsInitialized(void)
{
    return (int)gdkhost_xgame_runtime_is_initialized();
}

long GDKHOST_CALL XGameGetXboxTitleId(uint32_t* title_id)
{
    return (long)gdkhost_xgame_get_xbox_title_id(title_id);
}

/* XSystem.h: XSystemAnalyticsInfo XSystemGetAnalyticsInfo(void).  Exact
 * console ABI -- the structure is returned by value. */
gdkhost_xsystem_analytics_info_exact GDKHOST_CALL XSystemGetAnalyticsInfo(void)
{
    return gdkhost_xsystem_get_analytics_info_exact();
}

/* XGameEvent.h: HRESULT XGameEventWrite(user, scid, session, name, dims,
 * meas).  Exact console ABI -- six pointer-sized arguments. */
long GDKHOST_CALL XGameEventWrite(void* user, const char* service_config_id,
                                  const char* play_session_id,
                                  const char* event_name,
                                  const char* dimensions_json,
                                  const char* measurements_json)
{
    return (long)gdkhost_xgame_event_write(user, service_config_id,
                                           play_session_id, event_name,
                                           dimensions_json, measurements_json);
}

long GDKHOST_CALL XPackageMount(const char* package_identifier,
                                gdkhost_xpackage_mount_handle** out)
{
    return (long)gdkhost_xpackage_mount(package_identifier, out);
}

long GDKHOST_CALL XPackageGetMountPath(gdkhost_xpackage_mount_handle* mount,
                                       gdkhost_size path_size, char* path)
{
    return (long)gdkhost_xpackage_get_mount_path(mount, path_size, path);
}

long GDKHOST_CALL XPackageGetMountPathSize(gdkhost_xpackage_mount_handle* mount,
                                           gdkhost_size* path_size)
{
    return (long)gdkhost_xpackage_get_mount_path_size(mount, path_size);
}

void GDKHOST_CALL XPackageCloseMountHandle(gdkhost_xpackage_mount_handle* mount)
{
    gdkhost_xpackage_close_mount_handle(mount);
}

long GDKHOST_CALL XPackageGetUserLocale(gdkhost_size locale_size, char* locale)
{
    return (long)gdkhost_xpackage_get_user_locale(locale_size, locale);
}

long GDKHOST_CALL XPackageEnumerateFeatures(
    const char* package_identifier, void* context,
    gdkhost_xpackage_feature_callback callback)
{
    return (long)gdkhost_xpackage_enumerate_features(package_identifier,
                                                     context, callback);
}

long GDKHOST_CALL XPackageFindChunkAvailability(
    const char* package_identifier, uint32_t selector_count,
    const gdkhost_xpackage_chunk_selector* selectors, uint32_t* availability)
{
    return (long)gdkhost_xpackage_find_chunk_availability(
        package_identifier, selector_count, selectors, availability);
}

/* XCRDAPI.dll!DStorageGetFactory. */
long GDKHOST_CALL DStorageGetFactory(const gdkhost_guid* riid, void** ppv)
{
    return (long)gdkhost_dstorage_get_factory(riid, ppv);
}

/* XSystem.h!XSystemGetDeviceType. */
uint32_t GDKHOST_CALL XSystemGetDeviceType(void)
{
    return gdkhost_xsystem_get_device_type();
}

/* ------------------------------------------------------------------ */
/* XPersistentLocalStorage.h -- the six public PLS entry points       */
/* ------------------------------------------------------------------ */
/* SOURCED: learn.microsoft.com GDK reference
 * system/xpersistentlocalstorage/functions (gdk-2510/2604/2610).  Every
 * signature below matches the documented parameter list exactly; the
 * XAsyncBlock is the public block already declared by xtaskqueue.h. */
long GDKHOST_CALL XPersistentLocalStorageGetPathSize(size_t* path_size)
{
    return (long)gdkhost_pls_get_path_size(path_size);
}

long GDKHOST_CALL XPersistentLocalStorageGetPath(size_t path_size, char* path,
                                                 size_t* path_used)
{
    return (long)gdkhost_pls_get_path(path_size, path, path_used);
}

long GDKHOST_CALL XPersistentLocalStorageGetSpaceInfo(
    gdkhost_pls_space_info* info)
{
    return (long)gdkhost_pls_get_space_info(info);
}

long GDKHOST_CALL XPersistentLocalStorageMountForPackage(
    const char* package_identifier, gdkhost_xpackage_mount_handle** mount)
{
    return (long)gdkhost_pls_mount_for_package(package_identifier,
                                               (void**)mount);
}

long GDKHOST_CALL XPersistentLocalStoragePromptUserForSpaceAsync(
    uint64_t requested_bytes, gdkhost_xasync_block* async_block)
{
    return (long)gdkhost_pls_prompt_user_for_space_async(requested_bytes,
                                                         async_block);
}

long GDKHOST_CALL XPersistentLocalStoragePromptUserForSpaceResult(
    gdkhost_xasync_block* async_block)
{
    return (long)gdkhost_pls_prompt_user_for_space_result(async_block);
}
