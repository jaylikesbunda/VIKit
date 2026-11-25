/* xtaskqueue_internal.h -- private interfaces between xtaskqueue.c,
 * xasync.c, xthread.c and xgameruntime_provider.c. */
#ifndef GDKHOST_XTASKQUEUE_INTERNAL_H
#define GDKHOST_XTASKQUEUE_INTERNAL_H

#include "internal.h"
#include "gdkhost/xtaskqueue.h"

/* Mutation-control builds (tests only).  0 = correct behaviour.
 *   1  XAsync completion callbacks are routed to the WORK port
 *   2  XAsync completion callback runs before the DoWork callback returns
 *      (delivered inline from XAsyncComplete instead of through the queue)
 *   3  manual ports dispatch LIFO instead of FIFO */
#ifndef GDKHOST_XTQ_MUTATION
#define GDKHOST_XTQ_MUTATION 0
#endif

/* Resolve a user handle (NULL -> process queue) and take a reference on
 * the result.  Returns E_NO_TASK_QUEUE / E_INVALIDARG on failure.  The
 * caller closes the returned handle with gdkhost_xtaskqueue_close_handle. */
gdkhost_hresult gdkhost__xtq_resolve(gdkhost_xtaskqueue_handle in,
                                     gdkhost_xtaskqueue_handle* out);

/* 1 if `h` looks like a live queue handle. */
int gdkhost__xtq_valid(gdkhost_xtaskqueue_handle h);

/* Submit with an internal callback.  Same semantics as
 * gdkhost_xtaskqueue_submit_delayed_callback. */
gdkhost_hresult gdkhost__xtq_submit(gdkhost_xtaskqueue_handle queue,
                                    gdkhost_xtaskqueue_port port,
                                    uint32_t delay_ms, void* context,
                                    gdkhost_xtaskqueue_callback* callback);

/* Counters for gdkhost_xtaskqueue_get_stats. */
void gdkhost__xasync_count(LONG64 delta);
LONG64 gdkhost__xasync_live(void);

#endif /* GDKHOST_XTASKQUEUE_INTERNAL_H */
