/* gdkabi/gdkabi.h -- umbrella header for the GDK/ERA recompilation stub layer.
 *
 * SCOPE
 *   Source-level seam for a clean-room reimplementation of the Xbox/Scarlett
 *   platform layer.  Headers + a small static library + a PE audit tool.
 *
 * NOT IN SCOPE (and never provided here)
 *   - loading, patching, hooking or re-importing a retail game executable,
 *   - emulating an ERA VM, the Xbox hypervisor, or the GameOS,
 *   - decrypting XVD/XVC, unwrapping CIKs, mounting EraOS,
 *   - forging licences, entitlements, tokens, achievements or package catalogs,
 *   - shipping Microsoft's console binaries on PC.
 *
 * TIERS
 *   GDKABI_ENABLE_HOST_BACKENDS=0 (default)
 *       No GPU/audio device is touched.  Anything needing a live device
 *       returns E_NOTIMPL.  Use this for analysis and unit tests.
 *   GDKABI_ENABLE_HOST_BACKENDS=1
 *       d3d12.dll / XAudio2_9.dll are resolved with GetProcAddress and calls
 *       are forwarded.  Still no Xbox-only behaviour is emulated.
 *   GDKABI_ENABLE_UNRECOVERED=1
 *       Opt-in declarations whose argument shapes could not be recovered.
 *       Loudly marked; do not use them with third-party middleware.
 */
#ifndef GDKABI_GDKABI_H
#define GDKABI_GDKABI_H

#include "types.h"
#include "xmem.h"
#include "d3d12_xs.h"
#include "xaudio2_9.h"
#include "xgameruntime.h"
#include "xcurl.h"
#include "libhttpclient.h"
#include "fidelityfx.h"
#include "bink2.h"
#include "bvh.h"
#include "era_boundary.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Runs the stub layer's internal consistency checks.  Returns S_OK and fills
 * *checks_run / *checks_failed.  Never calls a boundary API for real: it checks
 * that they FAIL with GDKABI_E_BOUNDARY, which is the required behaviour. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_selftest(
    uint32_t* checks_run, uint32_t* checks_failed);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_GDKABI_H */
