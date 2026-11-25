/* gdkabi/xmem.h -- xmem.dll replacement surface.
 *
 * xmem.dll is an Xbox system module (title memory manager).  It does not exist
 * on Windows, and both observed importers (Bink2Scarlett, FidelityFX upscaler)
 * import it at load time, so such a PE cannot even start on a PC.
 *
 * Strategy: reimplement allocation on top of the port's own title-memory arena.
 * The attribute word is treated as a hint because its bit values are not
 * recoverable from the shipped binaries.  See maps/gdk-abi.csv for the evidence
 * grade of each symbol.
 */
#ifndef GDKABI_XMEM_H
#define GDKABI_XMEM_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Default attribute word used by the stubs when a caller passes 0. */
#define GDKABI_XMEM_ATTRIBUTE_DEFAULT 0x00000000u

/* -- recovered shape (public Xbox memory-manager documentation) ----------- */
GDKABI_API void* GDKABI_CALL gdkabi_xmem_alloc(gdkabi_size size, uint32_t attributes);
GDKABI_API void  GDKABI_CALL gdkabi_xmem_free(void* p, uint32_t attributes);

/* Arena statistics owned by this stub layer (not an Xbox API). */
typedef struct gdkabi_xmem_stats {
    gdkabi_u64 live_bytes;
    gdkabi_u64 peak_bytes;
    gdkabi_u64 total_allocations;
    gdkabi_u64 failed_allocations;
    gdkabi_u64 live_blocks;
} gdkabi_xmem_stats;

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xmem_get_stats(gdkabi_xmem_stats* out);
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xmem_reset_stats(void);

#if GDKABI_ENABLE_UNRECOVERED
/* ------------------------------------------------------------------------
 * UNRECOVERED ABI -- argument shapes below are community-documented analogues
 * of VirtualQuery / working-set queries, NOT recovered from these binaries.
 * The Xbox structures have additional title-memory fields whose layout is
 * unknown.  Do not pass these buffers to third-party middleware.
 * ------------------------------------------------------------------------ */
GDKABI_API gdkabi_size GDKABI_CALL gdkabi_xmem_virtual_query(
    const void* address, void* out_region, gdkabi_size region_size);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xmem_get_working_set_statistics(
    void* out_statistics);
#endif /* GDKABI_ENABLE_UNRECOVERED */

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_XMEM_H */
