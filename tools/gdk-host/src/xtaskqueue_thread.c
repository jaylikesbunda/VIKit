/* xtaskqueue_thread.c -- clean-room XThread time-sensitivity for gdk-host.
 *
 * Public Learn reference: XThreadIsTimeSensitive, XThreadSetTimeSensitive,
 * XThreadAssertNotTimeSensitive.  The flag is per thread.  Where the GDK's
 * debug runtime asserts, the host counts the violation and logs a warning;
 * it never breaks into a debugger or terminates.
 */
#include "xtaskqueue_internal.h"

static GDKHOST_THREADLOCAL int t_time_sensitive;
static volatile LONG64 g_violations;

GDKHOST_API bool GDKHOST_CALL gdkhost_xthread_is_time_sensitive(void)
{
    return t_time_sensitive != 0;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xthread_set_time_sensitive(
    bool is_time_sensitive_thread)
{
    t_time_sensitive = is_time_sensitive_thread ? 1 : 0;
    return GDKHOST_S_OK;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xthread_assert_not_time_sensitive(void)
{
    if (t_time_sensitive) {
        InterlockedIncrement64(&g_violations);
        gdkhost_log(1, "XThreadAssertNotTimeSensitive: called on a time-sensitive thread");
    }
}

GDKHOST_API uint64_t GDKHOST_CALL gdkhost_xthread_time_sensitive_violations(void)
{
    return (uint64_t)g_violations;
}
