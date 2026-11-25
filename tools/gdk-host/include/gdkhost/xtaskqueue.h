/* gdkhost/xtaskqueue.h -- clean-room XTaskQueue / XAsync / XThread for the
 * gdk-host source-level host layer.
 *
 * WHAT THIS IS
 * ------------
 * An independent implementation of the public GDK asynchronous programming
 * model, written from the Microsoft Learn reference pages:
 *
 *   XTaskQueue.h     https://learn.microsoft.com/gaming/gdk/_content/gc/reference/system/xtaskqueue/xtaskqueue_members
 *   XAsync.h         https://learn.microsoft.com/gaming/gdk/_content/gc/reference/system/xasync/xasync_members
 *   XAsyncProvider.h https://learn.microsoft.com/gaming/gdk/_content/gc/reference/system/xasyncprovider/xasyncprovider_members
 *   XThread.h        https://learn.microsoft.com/gaming/gdk/_content/gc/reference/system/xthread/xthread_members
 *   "Asynchronous Programming Model" / "Task queue design" conceptual pages
 *
 * No Microsoft or libHttpClient implementation code is used.  libHttpClient
 * (MIT) is used only as a black-box differential oracle under
 * extract/vice-parity/runtime-thunks/oracle; nothing from it is compiled
 * into gdk-host.
 *
 * ABI
 * ---
 * Every type below is layout-identical to the public header type named in
 * its comment, and every function has the public parameter list, so the
 * unmangled names (GDKHOST_ENABLE_GDK_NAMES, defined in src/gdk_names.c)
 * are call-compatible with code compiled against the GDK headers.  The
 * layouts are verified against the oracle's public headers by
 * tests/xtaskqueue_layout_check.cpp (sizeof/offsetof/enum values).
 *
 *   gdkhost_xasync_block          == XAsyncBlock          (56 bytes on x64)
 *   gdkhost_xasync_provider_data  == XAsyncProviderData   (32 bytes on x64)
 *   gdkhost_xtaskqueue_registration_token == XTaskQueueRegistrationToken (8)
 *   dispatch mode / port / async op are 32-bit enums, passed as uint32_t
 *   bool parameters/results are C11 _Bool (1 byte), as C++ bool
 *
 * The same functions are reachable through the recovered runtime provider
 * protocol (gdkhost/xgameruntime_provider.h): interface 073B7DCB-...,
 * vtable slots 3..30, as recovered by tools/gdk-abi/thunks.
 */
#ifndef GDKHOST_XTASKQUEUE_H
#define GDKHOST_XTASKQUEUE_H

#include "types.h"

#ifndef __cplusplus
#include <stdbool.h>
#endif

#ifdef __cplusplus
extern "C" {
#endif

/* ================================================================== */
/* Result codes used by this module                                   */
/* ================================================================== */
#define GDKHOST_E_PENDING              ((gdkhost_hresult)0x8000000A)
#define GDKHOST_E_ABORT                ((gdkhost_hresult)0x80004004)
/* HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER) */
#define GDKHOST_E_NOT_SUFFICIENT_BUFFER ((gdkhost_hresult)0x8007007A)
/* E_ILLEGAL_METHOD_CALL */
#define GDKHOST_E_ILLEGAL_METHOD_CALL  ((gdkhost_hresult)0x8000000E)
/* No queue supplied and no process task queue set:
 * HRESULT_FROM_WIN32(ERROR_NO_TASK_QUEUE = 427). */
#define GDKHOST_E_NO_TASK_QUEUE        ((gdkhost_hresult)0x800701AB)

/* ================================================================== */
/* XTaskQueue                                                         */
/* ================================================================== */
typedef struct gdkhost_xtaskqueue_object* gdkhost_xtaskqueue_handle;        /* XTaskQueueHandle */
typedef struct gdkhost_xtaskqueue_port_object* gdkhost_xtaskqueue_port_handle; /* XTaskQueuePortHandle */

/* XTaskQueueDispatchMode (enum class : uint32_t) */
typedef uint32_t gdkhost_xtaskqueue_dispatch_mode;
#define GDKHOST_XTASKQUEUE_MODE_MANUAL                0u
#define GDKHOST_XTASKQUEUE_MODE_THREAD_POOL           1u
#define GDKHOST_XTASKQUEUE_MODE_SERIALIZED_THREAD_POOL 2u
#define GDKHOST_XTASKQUEUE_MODE_IMMEDIATE             3u

/* XTaskQueuePort (enum class : uint32_t) */
typedef uint32_t gdkhost_xtaskqueue_port;
#define GDKHOST_XTASKQUEUE_PORT_WORK        0u
#define GDKHOST_XTASKQUEUE_PORT_COMPLETION  1u

/* XTaskQueueRegistrationToken */
typedef struct gdkhost_xtaskqueue_registration_token {
    uint64_t token;
} gdkhost_xtaskqueue_registration_token;

/* XTaskQueueCallback / XTaskQueueMonitorCallback / XTaskQueueTerminatedCallback */
typedef void GDKHOST_CALL gdkhost_xtaskqueue_callback(void* context, bool canceled);
typedef void GDKHOST_CALL gdkhost_xtaskqueue_monitor_callback(
    void* context, gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port);
typedef void GDKHOST_CALL gdkhost_xtaskqueue_terminated_callback(void* context);

/* Win32 HANDLE, kept opaque so this header needs no windows.h. */
typedef void* gdkhost_wait_handle;

/* Delay/timeout "forever" (INFINITE). */
#define GDKHOST_XTASKQUEUE_INFINITE 0xFFFFFFFFu

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_create(
    gdkhost_xtaskqueue_dispatch_mode work_mode,
    gdkhost_xtaskqueue_dispatch_mode completion_mode,
    gdkhost_xtaskqueue_handle* queue);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_get_port(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    gdkhost_xtaskqueue_port_handle* port_handle);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_create_composite(
    gdkhost_xtaskqueue_port_handle work_port,
    gdkhost_xtaskqueue_port_handle completion_port,
    gdkhost_xtaskqueue_handle* queue);

GDKHOST_API bool GDKHOST_CALL gdkhost_xtaskqueue_dispatch(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    uint32_t timeout_ms);

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_close_handle(
    gdkhost_xtaskqueue_handle queue);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_terminate(
    gdkhost_xtaskqueue_handle queue, bool wait, void* callback_context,
    gdkhost_xtaskqueue_terminated_callback* callback);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_submit_callback(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    void* callback_context, gdkhost_xtaskqueue_callback* callback);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_submit_delayed_callback(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    uint32_t delay_ms, void* callback_context,
    gdkhost_xtaskqueue_callback* callback);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_register_waiter(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    gdkhost_wait_handle wait_handle, void* callback_context,
    gdkhost_xtaskqueue_callback* callback,
    gdkhost_xtaskqueue_registration_token* token);

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_unregister_waiter(
    gdkhost_xtaskqueue_handle queue,
    gdkhost_xtaskqueue_registration_token token);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_duplicate_handle(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_handle* duplicated);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_register_monitor(
    gdkhost_xtaskqueue_handle queue, void* callback_context,
    gdkhost_xtaskqueue_monitor_callback* callback,
    gdkhost_xtaskqueue_registration_token* token);

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_unregister_monitor(
    gdkhost_xtaskqueue_handle queue,
    gdkhost_xtaskqueue_registration_token token);

GDKHOST_API bool GDKHOST_CALL gdkhost_xtaskqueue_get_current_process_task_queue(
    gdkhost_xtaskqueue_handle* queue);

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_set_current_process_task_queue(
    gdkhost_xtaskqueue_handle queue);

/* Unregister either a waiter or a monitor.  Tokens of both kinds come from
 * one counter, so a token identifies its registration unambiguously.  The
 * runtime provider uses this for vtable slots 21 and 24, whose order between
 * UnregisterWaiter/UnregisterMonitor is not recovered. */
GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_unregister_any(
    gdkhost_xtaskqueue_handle queue,
    gdkhost_xtaskqueue_registration_token token);

/* ================================================================== */
/* XAsync / XAsyncProvider                                            */
/* ================================================================== */
struct gdkhost_xasync_block;
typedef void GDKHOST_CALL gdkhost_xasync_completion_routine(
    struct gdkhost_xasync_block* async_block);

/* XAsyncBlock */
typedef struct gdkhost_xasync_block {
    gdkhost_xtaskqueue_handle queue;
    void* context;
    gdkhost_xasync_completion_routine* callback;
    unsigned char internal[sizeof(void*) * 4];
} gdkhost_xasync_block;

/* XAsyncWork */
typedef gdkhost_hresult GDKHOST_CALL gdkhost_xasync_work(gdkhost_xasync_block* async_block);

/* XAsyncOp (enum class : uint32_t) */
typedef uint32_t gdkhost_xasync_op;
#define GDKHOST_XASYNC_OP_BEGIN      0u
#define GDKHOST_XASYNC_OP_DO_WORK    1u
#define GDKHOST_XASYNC_OP_GET_RESULT 2u
#define GDKHOST_XASYNC_OP_CANCEL     3u
#define GDKHOST_XASYNC_OP_CLEANUP    4u

/* XAsyncProviderData */
typedef struct gdkhost_xasync_provider_data {
    gdkhost_xasync_block* async;
    size_t bufferSize;     /* public field names kept for source compatibility */
    void* buffer;
    void* context;
} gdkhost_xasync_provider_data;

/* XAsyncProvider */
typedef gdkhost_hresult GDKHOST_CALL gdkhost_xasync_provider(
    gdkhost_xasync_op op, const gdkhost_xasync_provider_data* data);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_get_status(
    gdkhost_xasync_block* async_block, bool wait);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_get_result_size(
    gdkhost_xasync_block* async_block, size_t* buffer_size);

GDKHOST_API void GDKHOST_CALL gdkhost_xasync_cancel(gdkhost_xasync_block* async_block);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_run(
    gdkhost_xasync_block* async_block, gdkhost_xasync_work* work);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_begin(
    gdkhost_xasync_block* async_block, void* context, const void* identity,
    const char* identity_name, gdkhost_xasync_provider* provider);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_schedule(
    gdkhost_xasync_block* async_block, uint32_t delay_ms);

GDKHOST_API void GDKHOST_CALL gdkhost_xasync_complete(
    gdkhost_xasync_block* async_block, gdkhost_hresult result,
    size_t required_buffer_size);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_get_result(
    gdkhost_xasync_block* async_block, const void* identity,
    size_t buffer_size, void* buffer, size_t* buffer_used);

/* ================================================================== */
/* XThread                                                            */
/* ================================================================== */
GDKHOST_API bool GDKHOST_CALL gdkhost_xthread_is_time_sensitive(void);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xthread_set_time_sensitive(
    bool is_time_sensitive_thread);
/* The GDK asserts in debug runtimes; the host counts and logs instead. */
GDKHOST_API void GDKHOST_CALL gdkhost_xthread_assert_not_time_sensitive(void);
GDKHOST_API uint64_t GDKHOST_CALL gdkhost_xthread_time_sensitive_violations(void);

/* ================================================================== */
/* Diagnostics (host-defined)                                         */
/* ================================================================== */
typedef struct gdkhost_xtaskqueue_stats {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    uint64_t queues_live;          /* queue objects not yet destroyed */
    uint64_t ports_live;
    uint64_t callbacks_submitted;
    uint64_t callbacks_dispatched;
    uint64_t callbacks_canceled;
    uint64_t asyncs_live;
} gdkhost_xtaskqueue_stats;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_get_stats(
    gdkhost_xtaskqueue_stats* stats);

/* ================================================================== */
/* Optional unmangled public names (src/gdk_names.c)                  */
/* ================================================================== */
#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES && \
    !defined(GDKHOST_NO_XTASKQUEUE_TYPES)
typedef gdkhost_xtaskqueue_handle XTaskQueueHandle;
typedef gdkhost_xtaskqueue_port_handle XTaskQueuePortHandle;
typedef gdkhost_xtaskqueue_dispatch_mode XTaskQueueDispatchMode;
typedef gdkhost_xtaskqueue_port XTaskQueuePort;
typedef gdkhost_xasync_op XAsyncOp;
typedef gdkhost_xtaskqueue_registration_token XTaskQueueRegistrationToken;
typedef gdkhost_xtaskqueue_callback XTaskQueueCallback;
typedef gdkhost_xtaskqueue_monitor_callback XTaskQueueMonitorCallback;
typedef gdkhost_xtaskqueue_terminated_callback XTaskQueueTerminatedCallback;
typedef gdkhost_xasync_block XAsyncBlock;
typedef gdkhost_xasync_completion_routine XAsyncCompletionRoutine;
typedef gdkhost_xasync_work XAsyncWork;
typedef gdkhost_xasync_provider_data XAsyncProviderData;
typedef gdkhost_xasync_provider XAsyncProvider;
#endif

#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
long GDKHOST_CALL XTaskQueueCreate(uint32_t work_mode, uint32_t completion_mode,
                                   gdkhost_xtaskqueue_handle* queue);
long GDKHOST_CALL XTaskQueueGetPort(gdkhost_xtaskqueue_handle queue, uint32_t port,
                                    gdkhost_xtaskqueue_port_handle* port_handle);
long GDKHOST_CALL XTaskQueueCreateComposite(gdkhost_xtaskqueue_port_handle work_port,
                                            gdkhost_xtaskqueue_port_handle completion_port,
                                            gdkhost_xtaskqueue_handle* queue);
bool GDKHOST_CALL XTaskQueueDispatch(gdkhost_xtaskqueue_handle queue, uint32_t port,
                                     uint32_t timeout_ms);
void GDKHOST_CALL XTaskQueueCloseHandle(gdkhost_xtaskqueue_handle queue);
long GDKHOST_CALL XTaskQueueTerminate(gdkhost_xtaskqueue_handle queue, bool wait,
                                      void* callback_context,
                                      gdkhost_xtaskqueue_terminated_callback* callback);
long GDKHOST_CALL XTaskQueueSubmitCallback(gdkhost_xtaskqueue_handle queue, uint32_t port,
                                           void* callback_context,
                                           gdkhost_xtaskqueue_callback* callback);
long GDKHOST_CALL XTaskQueueSubmitDelayedCallback(gdkhost_xtaskqueue_handle queue,
                                                  uint32_t port, uint32_t delay_ms,
                                                  void* callback_context,
                                                  gdkhost_xtaskqueue_callback* callback);
long GDKHOST_CALL XTaskQueueRegisterWaiter(gdkhost_xtaskqueue_handle queue, uint32_t port,
                                           gdkhost_wait_handle wait_handle,
                                           void* callback_context,
                                           gdkhost_xtaskqueue_callback* callback,
                                           gdkhost_xtaskqueue_registration_token* token);
void GDKHOST_CALL XTaskQueueUnregisterWaiter(gdkhost_xtaskqueue_handle queue,
                                             gdkhost_xtaskqueue_registration_token token);
long GDKHOST_CALL XTaskQueueDuplicateHandle(gdkhost_xtaskqueue_handle queue,
                                            gdkhost_xtaskqueue_handle* duplicated);
long GDKHOST_CALL XTaskQueueRegisterMonitor(gdkhost_xtaskqueue_handle queue,
                                            void* callback_context,
                                            gdkhost_xtaskqueue_monitor_callback* callback,
                                            gdkhost_xtaskqueue_registration_token* token);
void GDKHOST_CALL XTaskQueueUnregisterMonitor(gdkhost_xtaskqueue_handle queue,
                                              gdkhost_xtaskqueue_registration_token token);
bool GDKHOST_CALL XTaskQueueGetCurrentProcessTaskQueue(gdkhost_xtaskqueue_handle* queue);
void GDKHOST_CALL XTaskQueueSetCurrentProcessTaskQueue(gdkhost_xtaskqueue_handle queue);
long GDKHOST_CALL XAsyncGetStatus(gdkhost_xasync_block* async_block, bool wait);
long GDKHOST_CALL XAsyncGetResultSize(gdkhost_xasync_block* async_block, size_t* buffer_size);
void GDKHOST_CALL XAsyncCancel(gdkhost_xasync_block* async_block);
long GDKHOST_CALL XAsyncRun(gdkhost_xasync_block* async_block, gdkhost_xasync_work* work);
long GDKHOST_CALL XAsyncBegin(gdkhost_xasync_block* async_block, void* context,
                              const void* identity, const char* identity_name,
                              gdkhost_xasync_provider* provider);
long GDKHOST_CALL XAsyncSchedule(gdkhost_xasync_block* async_block, uint32_t delay_ms);
void GDKHOST_CALL XAsyncComplete(gdkhost_xasync_block* async_block, long result,
                                 size_t required_buffer_size);
long GDKHOST_CALL XAsyncGetResult(gdkhost_xasync_block* async_block, const void* identity,
                                  size_t buffer_size, void* buffer, size_t* buffer_used);
bool GDKHOST_CALL XThreadIsTimeSensitive(void);
long GDKHOST_CALL XThreadSetTimeSensitive(bool is_time_sensitive_thread);
void GDKHOST_CALL XThreadAssertNotTimeSensitive(void);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XTASKQUEUE_H */
