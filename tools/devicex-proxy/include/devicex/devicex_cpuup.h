/* devicex_cpuup.h -- CPU-written guest texture memory -> native shadow textures.
 *
 * Adapted for devicex-proxy from <testbed>/psychonauts2/graphics-prep/cpu-upload
 * (cpuup.h / cpuup.c).  License: GPL-3.0.  The upload recording pattern (UPLOAD
 * ring, placed-footprint CopyTextureRegion, fence-guarded reuse) is adapted from
 * xvalkyrie src/runtime/modules/d3d12x/device.cpp upload_placements_d3d12, whose
 * project LICENSE is GPL-3.0.  See LICENSES/GPL-3.0.txt in this tree.
 *
 * This file is a MODIFIED copy (devicex_ prefix, C++ interface calls, an explicit
 * resting-state update and a tracked-entry query).  Modifications are marked
 * "devicex-proxy change".  Provenance: xvalkyrie / psychonauts2 graphics-prep,
 * NOT target title evidence.
 *
 * Contract: guest memory of a tracked texture holds data laid out exactly as
 * ID3D12Device::GetCopyableFootprints reports for the native shadow's
 * description (base offset 0): subresource i starts at fp[i].Offset (512-byte
 * aligned) with RowPitch fp[i].Footprint.RowPitch (256-byte aligned).  No
 * detiling here: an Xbox-tiled source must be detiled first (devicex_texboot).
 *
 * Threading: all entry points take one process-wide lock.  Single device only.
 */
#ifndef DEVICEX_CPUUP_H
#define DEVICEX_CPUUP_H

#include <stddef.h>
#include <stdint.h>
#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct devicex_cpuup_stats {
    uint64_t tracked;               /* successful devicex_cpuup_track calls */
    uint64_t untracked;             /* entries removed */
    uint64_t flushes;               /* devicex_cpuup_flush calls that reached hashing */
    uint64_t submissions;           /* command lists executed */
    uint64_t subresources_uploaded; /* subresources copied to the shadow */
    uint64_t bytes_uploaded;        /* bytes copied into the UPLOAD ring */
    uint64_t bytes_hashed;          /* guest bytes read for change detection */
    uint64_t gpu_fed_skips;         /* flushes skipped for GPU-fed textures */
    uint64_t gpu_fed_resyncs;       /* GPU-fed textures whose guest bytes changed */
    uint64_t ring_waits;            /* blocking waits for the GPU to free ring space */
    uint64_t skipped_too_large;     /* subresource larger than the ring: not uploaded */
    uint64_t track_rejects;         /* devicex_cpuup_track refusals */
} devicex_cpuup_stats;

/* One tracked entry, for the proxy's resource records and the acceptance test. */
typedef struct devicex_cpuup_entry {
    void*    shadow;                /* ID3D12Resource* the module tracks */
    void*    guest;                 /* guest linear base */
    uint64_t span;                  /* guest span in bytes */
    uint32_t resting;               /* state between the module's own uses */
    uint32_t subresources;
    uint64_t footprint_total;       /* GetCopyableFootprints total */
    uint32_t gpu_fed;               /* 1 = GPU wrote it, uploads suppressed */
} devicex_cpuup_entry;

/* Ring size for the UPLOAD buffer. Call before the first track; later calls
 * return E_FAIL. Rounded up to 64 KiB. Default 32 MiB. */
HRESULT devicex_cpuup_configure(size_t ring_bytes);

/* Start tracking `shadow` (a placed, non-RT/DS/UAV, 2D or 3D, single-sample
 * texture) whose guest memory is [guest_base, guest_base + span).
 * native_desc may be NULL (shadow->GetDesc() is used); if given it must match
 * the shadow's dimensions, format, mip and array counts.
 * resting_state: the state the shadow is in between the host's own uses; the
 * copy barriers go resting -> COPY_DEST -> resting.
 * The first flush uploads every subresource. Returns E_INVALIDARG for a
 * refused texture (RT/DS/UAV flags, multisampled, buffer, span too small). */
HRESULT devicex_cpuup_track(void* device, void* shadow, void* guest_base, size_t span,
                            const void* native_desc, uint32_t resting_state);

/* Stop tracking. Releases the reference taken by track. Safe to call for an
 * untracked shadow (returns S_FALSE). */
HRESULT devicex_cpuup_untrack(void* shadow);

/* Mark `shadow` as written by GPU work (the title's own copies into it). */
HRESULT devicex_cpuup_note_gpu_write(void* shadow);
/* Mark `shadow` as static-once: after its initial upload succeeds, subsequent
 * flushes skip re-hashing its guest bytes (0 ms/frame). */
HRESULT devicex_cpuup_mark_static(void* shadow);

/* devicex-proxy change: update the resting state the copy barriers use.  The
 * proxy's own barrier tracker is the authority on the resource's PC state, so
 * it calls this before each flush to keep the two in step. */
HRESULT devicex_cpuup_note_state(void* shadow, uint32_t resting_state);

/* Call on a DIRECT queue before the title's command lists for that queue.
 * Hashes each tracked texture's guest bytes, records barrier/copy/barrier for
 * changed subresources on the module's own list, executes it on
 * `direct_queue` and signals the module's fence. Does not wait for the GPU.
 * Returns E_INVALIDARG for a non-DIRECT queue or a different device. */
HRESULT devicex_cpuup_flush(void* direct_queue);

/* Compare guest offsets (e.g. the loader's layout row) against
 * GetCopyableFootprints for `desc` on `device`.  Returns the number of
 * mismatched offsets (count must equal the subresource count), or 0xFFFFFFFF. */
uint32_t devicex_cpuup_verify_offsets(void* device, const void* desc,
                                      const uint64_t* offsets, uint32_t count);

/* devicex-proxy change: query the tracked entry for a shadow (1 = found). */
int devicex_cpuup_entry_get(void* shadow, devicex_cpuup_entry* out);
/* devicex-proxy change: number of tracked entries. */
uint32_t devicex_cpuup_entry_count(void);

void devicex_cpuup_get_stats(devicex_cpuup_stats* out);

/* Waits for all submitted uploads, releases every entry, the ring, the list,
 * allocators and fence. Entries are dropped without upload. */
void devicex_cpuup_shutdown(void);

#ifdef __cplusplus
}
#endif

#endif /* DEVICEX_CPUUP_H */
