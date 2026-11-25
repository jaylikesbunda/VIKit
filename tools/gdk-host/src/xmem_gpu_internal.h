/* xmem_gpu_internal.h -- private bridge between the xmem arena and the D3D12
 * backing store.  Not installed. */
#ifndef GDKHOST_XMEM_GPU_INTERNAL_H
#define GDKHOST_XMEM_GPU_INTERNAL_H

#include "internal.h"
#include "gdkhost/xmem.h"

/* Opaque allocation handle owned by xmem_gpu.c. */
typedef struct gdkhost_gpu_alloc gdkhost_gpu_alloc;

/* Create/destroy a GPU-backed allocation.  On success *out_cpu is a valid
 * CPU pointer of at least size bytes and *out_handle is the registry key.
 * flags are GDKHOST_XMEM_ALLOC_*; attributes are the decoded console word. */
gdkhost_hresult gdkhost__gpu_alloc(gdkhost_size size, gdkhost_size alignment,
                                   uint32_t flags, uint64_t attributes,
                                   uint32_t memory_type, uint32_t allocator_id,
                                   void** out_cpu,
                                   gdkhost_gpu_alloc** out_handle);
void gdkhost__gpu_free(gdkhost_gpu_alloc* alloc);

/* True when a device is installed or can be created.  Does not create one. */
gdkhost_bool gdkhost__gpu_device_ready(void);

/* Account for an allocation without touching the D3D12 device (used by the
 * arena stats). */
uint64_t gdkhost__gpu_committed_bytes(const gdkhost_gpu_alloc* alloc);

/* Registry lookups used by XMemVirtualQuery and the public GPU API. */
gdkhost_bool gdkhost__gpu_lookup(const void* address,
                                 gdkhost_gpu_alloc** out_alloc,
                                 uint64_t* out_delta);

/* Copy the GPU counters into an arena statistics record.  The caller holds
 * no lock; xmem_gpu.c takes its own. */
void gdkhost__gpu_counters(gdkhost_xmem_stats* dst);
void gdkhost__gpu_ws_counters(gdkhost_xmem_working_set_statistics* dst);

#endif /* GDKHOST_XMEM_GPU_INTERNAL_H */
