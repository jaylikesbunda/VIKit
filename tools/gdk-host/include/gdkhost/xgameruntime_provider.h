/* gdkhost/xgameruntime_provider.h -- host side of the recovered GDK runtime
 * provider protocol (the "QueryApiImpl" path).
 *
 * EVIDENCE (static, read-only; tools/gdk-abi/thunks, receipts in
 * extract/vice-parity/runtime-thunks/thunk-abi.{json,md})
 * --------------------------------------------------------------------
 * libHttpClient.GDK.dll and XCurl.dll statically link a thunk layer that
 *   1. LoadLibraryExW(L"xgameruntime.dll", NULL, 0x800 | optional 0x200)
 *   2. GetProcAddress: QueryApiImpl, InitializeApiImpl, InitializeApiImplEx,
 *      InitializeApiImplEx2, UninitializeApiImpl, XErrorReport (cached)
 *   3. InitializeApiImplEx2(0x0000633600002712, 0x000065F400001832, flags,
 *      options) / InitializeApiImplEx(v1, v2, flags) /
 *      InitializeApiImpl(0x6336, 0x2712), newest available first
 *   4. per public API: QueryApiImpl(&CLSID, &IID, &obj); obj->vtbl[slot](obj,
 *      args...); obj->vtbl[2](obj) (Release).  A REGDB_E_CLASSNOTREG result
 *      is reported through XErrorReport(0x89240107, "XGameRuntime is
 *      missing required dependencies...").
 * XAsync/XTaskQueue/XThread are one interface,
 *   CLSID = IID = {073B7DCB-1FCF-4030-94BE-E3C9EB623428}, slots 3..30.
 * Only that interface is served.  Every other CLSID/IID (XUser, XStore,
 * XGameSave, networking, ...) returns E_NOINTERFACE: boundary services stay
 * fail-closed and unknown ones are not guessed.
 *
 * Slot map served (confidence from thunk-abi.json):
 *   3 XAsyncGetStatus        12 XTaskQueueCreate             21 Unregister(any)*
 *   4 XAsyncGetResultSize**  13 XTaskQueueCreateComposite    22 XTaskQueueTerminate
 *   5 XAsyncCancel           14 XTaskQueueGetPort            23 XTaskQueueRegisterMonitor
 *   6 E_NOTIMPL (unknown)    15 XTaskQueueDuplicateHandle    24 Unregister(any)*
 *   7 XAsyncBegin            16 XTaskQueueDispatch           25 XTaskQueueGetCurrentProcessTaskQueue
 *   8 E_NOTIMPL (no thunk)   17 XTaskQueueCloseHandle        26 XTaskQueueSetCurrentProcessTaskQueue
 *   9 XAsyncSchedule         18 XTaskQueueSubmitCallback     27 XThreadSetTimeSensitive
 *  10 XAsyncComplete         19 XTaskQueueSubmitDelayedCallback 28 E_NOTIMPL (unknown)
 *  11 XAsyncGetResult        20 XTaskQueueRegisterWaiter     29 XThreadAssertNotTimeSensitive
 *                                                            30 XThreadIsTimeSensitive
 *  * slots 21/24 are UnregisterWaiter/UnregisterMonitor in an unrecovered
 *    order; both use gdkhost_xtaskqueue_unregister_any, which is correct
 *    for either because waiter and monitor tokens share one counter.
 *  ** slot 4 is unknown in the target title scan (no call site); declaration order
 *    suggests XAsyncGetResultSize and the Psychonauts 2 testbed calls it as
 *    (XAsyncBlock*, &size_t).  Served as XAsyncGetResultSize, refusing with
 *    E_NOTIMPL if the out pointer is in executable memory.
 *  Slots 6, 8 and 28 have no call site in any scanned binary: E_NOTIMPL.
 *
 * All functions use the x64 Microsoft calling convention (GDKHOST_CALL is
 * __stdcall on x86, nothing on x64) and can be handed out verbatim from a
 * sandboxed loader's GetProcAddress hook for "xgameruntime.dll".
 */
#ifndef GDKHOST_XGAMERUNTIME_PROVIDER_H
#define GDKHOST_XGAMERUNTIME_PROVIDER_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* {073B7DCB-1FCF-4030-94BE-E3C9EB623428} */
#define GDKHOST_RT_XASYNC_TASKQUEUE_GUID_INIT \
    { 0x073B7DCBu, 0x1FCFu, 0x4030u, { 0x94, 0xBE, 0xE3, 0xC9, 0xEB, 0x62, 0x34, 0x28 } }

#define GDKHOST_RT_XASYNC_FIRST_SLOT 3u
#define GDKHOST_RT_XASYNC_LAST_SLOT  30u

/* QueryApiImpl(const GUID* clsid, const GUID* iid, void** out).
 * S_OK + a static, never-freed object for the served interface;
 * E_NOINTERFACE (and *out = NULL) for anything else; E_POINTER for NULLs. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_query_api_impl(
    const gdkhost_guid* clsid, const gdkhost_guid* iid, void** out);

/* InitializeApiImpl(uint32 a, uint32 b) -- observed (0x6336, 0x2712). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_initialize_api_impl(
    uint64_t version_a, uint64_t version_b);
/* InitializeApiImplEx(v1, v2, flags) */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_initialize_api_impl_ex(
    uint64_t version_1, uint64_t version_2, uint64_t flags);
/* InitializeApiImplEx2(v1, v2, flags, options) -- options is opaque */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_initialize_api_impl_ex2(
    uint64_t version_1, uint64_t version_2, uint64_t flags, const void* options);
/* UninitializeApiImpl(void) */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_uninitialize_api_impl(void);
/* XErrorReport(HRESULT, const char*) -- shape recovered from the thunk
 * layer's own call; recorded in the local gdk-host error ring only. */
GDKHOST_API void GDKHOST_CALL gdkhost_rt_xerror_report(gdkhost_hresult hr, const char* message);

/* Map an entry-point name the thunk layer asks GetProcAddress for to the
 * host function above.  NULL for any other name (including every ApiImpl
 * name the scan did not observe, e.g. GetApiVersionImpl/RestartApiImpl of
 * the separate gameplatformservices.dll layer in XCurl). */
GDKHOST_API void* GDKHOST_CALL gdkhost_rt_get_proc(const char* name);

/* Host-defined diagnostics. */
typedef struct gdkhost_rt_provider_stats {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    uint64_t queries_served;
    uint64_t queries_refused;
    uint64_t initialize_calls;
    uint64_t uninitialize_calls;
    uint64_t unknown_slot_calls;   /* slots 4, 6, 8, 28 */
    uint64_t last_version_1;
    uint64_t last_version_2;
    uint64_t last_flags;
} gdkhost_rt_provider_stats;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_provider_get_stats(
    gdkhost_rt_provider_stats* stats);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XGAMERUNTIME_PROVIDER_H */
