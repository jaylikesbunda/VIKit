/* xgameruntime_internal.h -- state shared by xgameruntime.c and xpackage.c.
 *
 * One exclusive SRW lock protects every mutable object in the XGameRuntime
 * seam.  Public functions take it once and never call another public
 * function while holding it, so there is no lock-order inversion.
 */
#ifndef GDKHOST_XGAMERUNTIME_INTERNAL_H
#define GDKHOST_XGAMERUNTIME_INTERNAL_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

void gdkhost__xgame_lock(void);
void gdkhost__xgame_unlock(void);

/* Callers already hold gdkhost__xgame_lock(). */
int gdkhost__xgame_initialized_locked(void);
void gdkhost__xpackage_reset_locked(void);
uint32_t gdkhost__xpackage_active_count_locked(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XGAMERUNTIME_INTERNAL_H */
