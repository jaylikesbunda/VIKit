/* xtaskqueue_names.c -- optional unmangled public names for the gdk-host
 * XTaskQueue / XAsync / XThread implementation.
 *
 * Empty unless built with -DGDKHOST_XTQ_NAMES=1 (the differential scenario
 * runner and relinked clean-room code).  Kept out of the default library so
 * the guest-loader proxy DLL (which exports every symbol) does not grow an
 * XTaskQueue* export surface by accident.  Like gdk_names.c, these names do
 * not make a prebuilt PE work: the package DLLs reach this API through the
 * runtime provider (gdkhost/xgameruntime_provider.h), not by import name.
 */
#if defined(GDKHOST_XTQ_NAMES) && GDKHOST_XTQ_NAMES
#define GDKHOST_ENABLE_GDK_NAMES 1
#include "xtaskqueue_internal.h"

long GDKHOST_CALL XTaskQueueCreate(uint32_t w, uint32_t c, gdkhost_xtaskqueue_handle* q)
{ return gdkhost_xtaskqueue_create(w, c, q); }
long GDKHOST_CALL XTaskQueueGetPort(gdkhost_xtaskqueue_handle q, uint32_t p, gdkhost_xtaskqueue_port_handle* ph)
{ return gdkhost_xtaskqueue_get_port(q, p, ph); }
long GDKHOST_CALL XTaskQueueCreateComposite(gdkhost_xtaskqueue_port_handle w, gdkhost_xtaskqueue_port_handle c,
                                            gdkhost_xtaskqueue_handle* q)
{ return gdkhost_xtaskqueue_create_composite(w, c, q); }
bool GDKHOST_CALL XTaskQueueDispatch(gdkhost_xtaskqueue_handle q, uint32_t p, uint32_t t)
{ return gdkhost_xtaskqueue_dispatch(q, p, t); }
void GDKHOST_CALL XTaskQueueCloseHandle(gdkhost_xtaskqueue_handle q)
{ gdkhost_xtaskqueue_close_handle(q); }
long GDKHOST_CALL XTaskQueueTerminate(gdkhost_xtaskqueue_handle q, bool w, void* c,
                                      gdkhost_xtaskqueue_terminated_callback* cb)
{ return gdkhost_xtaskqueue_terminate(q, w, c, cb); }
long GDKHOST_CALL XTaskQueueSubmitCallback(gdkhost_xtaskqueue_handle q, uint32_t p, void* c,
                                           gdkhost_xtaskqueue_callback* cb)
{ return gdkhost_xtaskqueue_submit_callback(q, p, c, cb); }
long GDKHOST_CALL XTaskQueueSubmitDelayedCallback(gdkhost_xtaskqueue_handle q, uint32_t p, uint32_t d,
                                                  void* c, gdkhost_xtaskqueue_callback* cb)
{ return gdkhost_xtaskqueue_submit_delayed_callback(q, p, d, c, cb); }
long GDKHOST_CALL XTaskQueueRegisterWaiter(gdkhost_xtaskqueue_handle q, uint32_t p, gdkhost_wait_handle h,
                                           void* c, gdkhost_xtaskqueue_callback* cb,
                                           gdkhost_xtaskqueue_registration_token* t)
{ return gdkhost_xtaskqueue_register_waiter(q, p, h, c, cb, t); }
void GDKHOST_CALL XTaskQueueUnregisterWaiter(gdkhost_xtaskqueue_handle q, gdkhost_xtaskqueue_registration_token t)
{ gdkhost_xtaskqueue_unregister_waiter(q, t); }
long GDKHOST_CALL XTaskQueueDuplicateHandle(gdkhost_xtaskqueue_handle q, gdkhost_xtaskqueue_handle* d)
{ return gdkhost_xtaskqueue_duplicate_handle(q, d); }
long GDKHOST_CALL XTaskQueueRegisterMonitor(gdkhost_xtaskqueue_handle q, void* c,
                                            gdkhost_xtaskqueue_monitor_callback* cb,
                                            gdkhost_xtaskqueue_registration_token* t)
{ return gdkhost_xtaskqueue_register_monitor(q, c, cb, t); }
void GDKHOST_CALL XTaskQueueUnregisterMonitor(gdkhost_xtaskqueue_handle q, gdkhost_xtaskqueue_registration_token t)
{ gdkhost_xtaskqueue_unregister_monitor(q, t); }
bool GDKHOST_CALL XTaskQueueGetCurrentProcessTaskQueue(gdkhost_xtaskqueue_handle* q)
{ return gdkhost_xtaskqueue_get_current_process_task_queue(q); }
void GDKHOST_CALL XTaskQueueSetCurrentProcessTaskQueue(gdkhost_xtaskqueue_handle q)
{ gdkhost_xtaskqueue_set_current_process_task_queue(q); }
long GDKHOST_CALL XAsyncGetStatus(gdkhost_xasync_block* b, bool w)
{ return gdkhost_xasync_get_status(b, w); }
long GDKHOST_CALL XAsyncGetResultSize(gdkhost_xasync_block* b, size_t* s)
{ return gdkhost_xasync_get_result_size(b, s); }
void GDKHOST_CALL XAsyncCancel(gdkhost_xasync_block* b)
{ gdkhost_xasync_cancel(b); }
long GDKHOST_CALL XAsyncRun(gdkhost_xasync_block* b, gdkhost_xasync_work* w)
{ return gdkhost_xasync_run(b, w); }
long GDKHOST_CALL XAsyncBegin(gdkhost_xasync_block* b, void* c, const void* i, const char* n,
                              gdkhost_xasync_provider* p)
{ return gdkhost_xasync_begin(b, c, i, n, p); }
long GDKHOST_CALL XAsyncSchedule(gdkhost_xasync_block* b, uint32_t d)
{ return gdkhost_xasync_schedule(b, d); }
void GDKHOST_CALL XAsyncComplete(gdkhost_xasync_block* b, long r, size_t s)
{ gdkhost_xasync_complete(b, (gdkhost_hresult)r, s); }
long GDKHOST_CALL XAsyncGetResult(gdkhost_xasync_block* b, const void* i, size_t s, void* buf, size_t* u)
{ return gdkhost_xasync_get_result(b, i, s, buf, u); }
bool GDKHOST_CALL XThreadIsTimeSensitive(void)
{ return gdkhost_xthread_is_time_sensitive(); }
long GDKHOST_CALL XThreadSetTimeSensitive(bool t)
{ return gdkhost_xthread_set_time_sensitive(t); }
void GDKHOST_CALL XThreadAssertNotTimeSensitive(void)
{ gdkhost_xthread_assert_not_time_sensitive(); }
#else
/* keep the translation unit non-empty */
typedef int gdkhost_xtaskqueue_names_disabled;
#endif
