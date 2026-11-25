/* gdkhost/gdkhost.h -- umbrella header for the gdk-host host layer.
 *
 * Modules:
 *   gdkhost/xmem.h        xmem.dll        -> CPU arena + D3D12-backed
 *                                            GPU-visible allocations
 *   gdkhost/d3d12_xs.h    d3d12_xs.dll    -> d3d12.dll forwards
 *   gdkhost/xaudio2_9.h   XAudio2_9!#1    -> XAudio2Create ordinal forwarder
 *   gdkhost/xgameruntime.h XGameRuntime    -> runtime lifetime, title id,
 *                                            host analytics, local error/event
 *                                            log, local-directory package mount
 *   gdkhost/xcrdapi.h     XCRDAPI.dll      -> real DStorage factory over
 *                                            Win32 overlapped IO + zlib/BCPK
 *   gdkhost/xinput_bridge.h XInput/GameInput -> XInput System32 forwarder,
 *                                            host IGameInput live readings
 *   gdkhost/xtopology.h   CPU/timing       -> 7-core/14-thread clamp, QPC/RDTSC
 *   gdkhost/xoffline.h    startup probes   -> explicit offline-only policy
 *   gdkhost/xtitleprofile.h console model  -> Anaconda Advanced: 13.5 GiB,
 *                                            7c/14t, en-US, launch chunks
 *   gdkhost/xpersistentlocalstorage.h PLS  -> the six public
 *                                            XPersistentLocalStorage* calls
 *                                            over a writable local directory
 *   gdkhost/roactivation.h combase detour -> C++/CX (vccorlib140) activation
 *
 * Boundaries deliberately NOT present: ERA VM launch, Gamerscore/achievement
 * forgery, XUser identity, XStore licensing/entitlements, XGameSave cloud
 * saves, EraOS/CIK.  Those remain refused by tools/gdk-abi/src/era_boundary.c
 * and are never hosted by maps/hosted.json.
 */
#ifndef GDKHOST_GDKHOST_H
#define GDKHOST_GDKHOST_H

#include "types.h"
#include "xmem.h"
#include "d3d12_xs.h"
#include "xaudio2_9.h"
#include "xgameruntime.h"
#include "xcrdapi.h"
#include "xinput_bridge.h"
#include "xtopology.h"
#include "xoffline.h"
#include "xtitleprofile.h"
#include "xpersistentlocalstorage.h"
#include "roactivation.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Small internal consistency suite.  Returns S_OK and sets *checks and
 * *failed.  It exercises allocation, free, VirtualQuery, working-set stats and
 * module/export resolution; it creates no GPU or audio device. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_selftest(
    uint32_t* checks, uint32_t* failed);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_GDKHOST_H */
