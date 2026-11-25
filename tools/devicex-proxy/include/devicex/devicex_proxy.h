/* devicex_proxy.h -- a self-written COM proxy around a real PC ID3D12Device.
 *
 * The proxy forwards every public vtable slot to the wrapped device through a
 * generated thunk.  The one Xbox device-extension slot observed in the shipped
 * FSR4 upscaler (+0x218, DeserializeComputePipelineStateX) is intercepted,
 * validated and refused with a documented HRESULT instead of being forwarded
 * into an unrelated PC method.
 *
 * Contract:
 *   - QueryInterface(IID_IUnknown / IID_ID3D12Device) returns the proxy.
 *   - QueryInterface for any IID the wrapped device accepts returns the proxy
 *     (the proxy vtable covers the wrapped device's full vtable).
 *   - QueryInterface for an unknown or console-only IID returns E_NOINTERFACE.
 *   - Slot +0x218 with IID_ID3D12PipelineState logs the call and returns
 *     E_NOTIMPL.  An unknown IID on that slot returns E_NOINTERFACE.
 *   - No path dereferences an unvalidated pointer.
 *
 * Version 2 adds Xbox-shape translations (STRICT / PROBE tiers), Xbox-ABI
 * child adapters and per-translation provenance; see README.md.
 *
 * This is a clean-room source file.  It contains no Microsoft or AMD code.
 */
#ifndef DEVICEX_PROXY_H
#define DEVICEX_PROXY_H

#include <stdint.h>
#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(DEVICEX_BUILD_DLL) && defined(_WIN32)
#define DEVICEX_API __declspec(dllexport)
#else
#define DEVICEX_API
#endif
#define DEVICEX_CALL __stdcall

#define DEVICEX_CONFIG_VERSION 1u
#define DEVICEX_LOG_VERSION 1u
/* Device vtable coverage.  The Xbox device block runs past slot 88 (SPEC
 * section 2 lists 89+ as unmeasured), so the proxy covers 256 entries and
 * refuses everything it does not translate: a slot beyond this bound would be
 * an out-of-bounds read, which is why the bound is generous rather than tight. */
#define DEVICEX_VTABLE_SLOTS 256u

/* The console extension slot observed in amd_fidelityfx_upscaler_xbox.dll. */
#define DEVICEX_CONSOLE_SLOT_OFFSET 0x218u

/* Flags for devicex_config.flags. */
#define DEVICEX_FLAG_LOG_STDERR 0x00000001u
/* Refuse every call on +0x218, including the public PC method that shares the
 * slot.  By default a known protected-resource-session IID is forwarded. */
#define DEVICEX_FLAG_REFUSE_ALL_SLOT_218 0x00000002u

/* Xbox-caller mode.  The caller of the proxy (and of every child object it
 * returns) is Xbox-compiled code:
 *   - device slots 44+ follow the Xbox layout (SPEC.md section 1): only the
 *     translated slots (+0x1F0, +0x218, +0x260) are handled, every other slot
 *     at or above +0x160 is refused with E_NOTIMPL and logged;
 *   - child objects (descriptor heaps, resources, queues, allocators, command
 *     lists, fences) get a devicex vtable: Xbox return-convention adapters
 *     where proven (descriptor-heap slots 9/10 return the handle in RAX), PC
 *     entries elsewhere, and logged E_NOTIMPL stubs beyond the PC interface.
 * Off by default: a PC caller must not see Xbox return conventions.  The
 * environment variable DEVICEX_XBOX_ABI=1 also enables it. */
#define DEVICEX_FLAG_XBOX_ABI 0x00000004u
/* PROBE tier: additionally enable single-source / assumed translations (each
 * logged as "probe").  Default is STRICT.  DEVICEX_PROBE=1 also enables it. */
#define DEVICEX_FLAG_PROBE 0x00000008u
/* Ignore DEVICEX_PROBE / DEVICEX_XBOX_ABI from the environment. */
#define DEVICEX_FLAG_IGNORE_ENV 0x00000010u
/* Dump every PSO whose shader blob needs translation (cache miss) to
 * DEVICEX_DUMP_DIR / devicex_proxy_set_dump_dir().  On by default when a dump
 * directory is set; this flag additionally dumps PSOs that were accepted. */
#define DEVICEX_FLAG_PSO_DUMP 0x00000020u
/* Debug only: substitute a clearly labelled diagnostic fallback compute
 * shader when the translated-DXIL cache misses.  A frame whose PSOs used the
 * fallback is counted as a diagnostic frame, never as a rendered frame. */
#define DEVICEX_FLAG_DIAG_FALLBACK_SHADER 0x00000040u
/* PresentX: create the presentx-bridge headless (no window, offscreen
 * target).  DEVICEX_PRESENTX_HEADLESS=1 also enables it. */
#define DEVICEX_FLAG_PRESENTX_HEADLESS 0x00000080u
/* PresentX: allow the bridge to present with vsync.  Default is non-vsync. */
#define DEVICEX_FLAG_PRESENTX_VSYNC 0x00000100u
/* PresentX: ask the bridge for a readback of every presented frame (frame hash
 * and pixels).  Costs a GPU wait per present; DEVICEX_PRESENTX_READBACK=1 also
 * enables it. */
#define DEVICEX_FLAG_PRESENTX_READBACK 0x00000200u
/* Descriptor shadow heaps (GPL-3.0 xdesc module): CBV_SRV_UAV and SAMPLER heaps
 * get shadow memory below 4 GiB with the console stride, the console handle is
 * the shadow address, and ExecuteCommandLists decodes dirty slots with
 * GetWriteWatch.  DEVICEX_DESC_SHADOW=1 also enables it. */
#define DEVICEX_FLAG_DESC_SHADOW 0x00000400u
/* DXGI device/adapter/output facade (dxgi-prep module): QueryInterface for
 * IDXGIDevice1 / IDXGIDevice / IDXGIObject returns a facade over the native
 * adapter, with EnumOutputs and GetParent(IDXGIFactory1) served through it.
 * DEVICEX_DXGI_FACADE=1 also enables it. */
#define DEVICEX_FLAG_DXGI_FACADE 0x00000800u
/* CPU upload for placed shadow textures (GPL-3.0 cpu-upload module): a
 * non-RT/DS/UAV texture placed at a raw VA becomes a committed DEFAULT shadow
 * that is uploaded from guest memory before ExecuteCommandLists.
 * DEVICEX_CPU_UPLOAD=1 also enables it. */
#define DEVICEX_FLAG_CPU_UPLOAD 0x00001000u
/* Xbox-tiled placed textures: an Xbox swizzled texture gets a native DEFAULT
 * shadow plus a host detile callback (tools/texture-boot) before upload.
 * Requires DEVICEX_FLAG_CPU_UPLOAD.  DEVICEX_TILED_TEXTURES=1 also enables it. */
#define DEVICEX_FLAG_TILED_TEXTURES 0x00002000u
/* Opt-in console feature floor: CheckFeatureSupport (device slot 13) reports
 * D3D12_RAYTRACING_TIER_NOT_SUPPORTED, D3D12_MESH_SHADER_TIER_NOT_SUPPORTED and
 * D3D12_VARIABLE_SHADING_RATE_TIER_NOT_SUPPORTED so a title takes its non-RT /
 * non-mesh / non-VRS fallback.  Every other feature query is forwarded
 * unchanged.  DEVICEX_SAFE_FEATURES=1 also enables it. */
#define DEVICEX_FLAG_SAFE_FEATURES 0x00004000u
/* Let the persistent shader cache (tools/shader-translate/shader_cache.c) hand
 * over entries the producer marked as an NGG shape stub (META_FLAG_SHAPE_STUB,
 * "NGG_SHAPE_V1" / semantic_equivalence=false).  A shape stub is a PSO/shape
 * path, not a semantic translation of the shipped arithmetic, so it is refused
 * unless this flag is set.  DEVICEX_ALLOW_SHAPE_STUB=1 also enables it; the
 * test host exposes it as --allow-shape-stub. */
#define DEVICEX_FLAG_ALLOW_SHAPE_STUB 0x00008000u
/* Host-side Space 0..7 logical-HLSL binder (include/devicex/devicex_logical.h).
 * When set, a PSO rebuilt from a translated-DXIL cache entry that is flagged
 * DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL is created with the binder's unified
 * root signature instead of the guest's, and devicex_proxy_logical_binder()
 * hands the host the binder so it can publish the %va_map / %va_heap /
 * %user_data / %desc_map tables and the spaces 0..6 descriptor tables.
 * DEVICEX_LOGICAL_HLSL=1 also enables it. */
#define DEVICEX_FLAG_LOGICAL_HLSL 0x00010000u

/* Tier of a translation (devicex_translation_info.tier). */
#define DEVICEX_TIER_STRICT 1u
#define DEVICEX_TIER_PROBE 2u
#define DEVICEX_TIER_REFUSE 3u   /* never translated; documented refusal */

/* Validation bitmask in devicex_log_entry.validation. */
#define DEVICEX_VALID_DESC_READABLE 0x00000001u
#define DEVICEX_VALID_DESC_SIZE 0x00000002u
#define DEVICEX_VALID_IID_READABLE 0x00000004u
#define DEVICEX_VALID_OUT_WRITABLE 0x00000008u
#define DEVICEX_VALID_BLOB_READABLE 0x00000010u

typedef struct devicex_config {
    uint32_t struct_size;
    uint32_t version;
    uint32_t log_limit;
    uint32_t flags;
    void (DEVICEX_CALL* log_sink)(void* context, const char* line);
    void* log_context;
} devicex_config;

typedef struct devicex_log_entry {
    uint32_t struct_size;
    uint32_t version;
    uint32_t slot_offset;
    uint32_t validation;
    HRESULT hr;
    uint32_t reserved;
    uint64_t return_address;   /* module-relative RVA when module is known */
    uint64_t absolute_address; /* raw return address */
    uint64_t blob_size;
    uint64_t blob_hash;        /* FNV-1a 64 over the first min(size, 4096) bytes */
    uint32_t blob_first_bytes_len;
    uint8_t  blob_first_bytes[64];
    char     iid[40];           /* lower-case hyphenated GUID, or "" */
    char     module[64];        /* caller module base name, or "" */
    char     message[256];
} devicex_log_entry;

/* Create a proxy for real_device.  The proxy AddRef()s the real device once.
 * On success *out_proxy is a COM pointer whose IUnknown/ID3D12Device
 * implementation is the proxy.  Returns S_OK, E_POINTER or E_OUTOFMEMORY. */
DEVICEX_API HRESULT DEVICEX_CALL devicex_proxy_create(
    void* real_device, const devicex_config* config, void** out_proxy);

/* Release one reference.  Safe with NULL. */
DEVICEX_API void DEVICEX_CALL devicex_proxy_destroy(void* proxy);

DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_log_count(void* proxy);
DEVICEX_API int DEVICEX_CALL devicex_proxy_log_get(
    void* proxy, uint32_t index, devicex_log_entry* out);
DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_refusals(void* proxy);
DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_refcount(void* proxy);
DEVICEX_API void DEVICEX_CALL devicex_proxy_clear_log(void* proxy);

/* ---- version 2 additions (backward compatible) ------------------------- */

typedef struct devicex_stats {
    uint32_t struct_size;
    uint32_t version;              /* DEVICEX_STATS_VERSION */
    uint32_t flags;                /* effective DEVICEX_FLAG_* (after env) */
    uint32_t translations;         /* Xbox shape forwarded to a PC method */
    uint32_t probe_translations;   /* subset of translations that needed PROBE */
    uint32_t refusals;             /* every refusal (same as devicex_proxy_refusals) */
    uint32_t unknown_slot_refusals;/* device/child slots with no PC equivalent */
    uint32_t heap_rax_returns;     /* descriptor-heap slot 9/10 Xbox-ABI returns */
    uint32_t children_adapted;     /* child objects given a devicex vtable */
    uint32_t layout_records;       /* Xbox texture layouts recorded */
    uint32_t log_dropped;
    /* version 2 (appended; a caller built against version 1 still works) */
    uint32_t children_wrapped;     /* child objects replaced by a COM wrapper */
    uint32_t wrapper_live;         /* wrappers alive at query time */
    uint32_t placed_resources;     /* CreatePlacedResourceX (slot 44) accepted */
    uint32_t xmem_flushes;         /* staging flushes before ExecuteCommandLists */
    uint32_t barriers_translated;  /* resource barriers rewritten */
    uint32_t descriptors_adjusted; /* views offset for a placed allocation */
    uint32_t psos_captured;        /* PSOs whose shader blobs were hashed */
    uint32_t psos_substituted;     /* PSOs rebuilt from the translated-DXIL cache */
    uint32_t pso_cache_misses;     /* PSOs dumped for translation */
    uint32_t presents;             /* PresentX calls dispatched to the bridge */
    uint32_t diag_fallback_presents; /* presents that used the diagnostic shader */
    uint32_t diag_fallback_psos;   /* PSOs that used the diagnostic shader */
    /* version 3 (same size as the version-2 record: named fields replace the
     * reserved words, so an older caller keeps working) */
    uint32_t allocator_oom_callbacks; /* allocator slot 9 (SetOutOfMemoryCallback) */
    uint32_t list_qi_answers;      /* command-list QueryInterface answered with the wrapper */
    uint32_t list_qi_refusals;     /* command-list QueryInterface refused (unknown / DMA) */
    uint32_t layout_capacity;      /* grown capacity of the layout record array */
    uint32_t pso_capacity;         /* grown capacity of the PSO record array */
    uint32_t pending_capacity;     /* grown capacity of the flush-pending array */
    uint32_t cache_capacity;       /* size of the translated-DXIL cache */
    uint32_t logical_psos;         /* PSOs created with the logical-HLSL root signature */
} devicex_stats;
#define DEVICEX_STATS_VERSION 3u

/* An Xbox texture layout observed in a resource-create call.  The resource was
 * created on PC with pc_layout; CPU-side uploads that assumed the Xbox layout
 * must go through tools/detile. */
typedef struct devicex_layout_record {
    uint32_t struct_size;
    uint32_t slot_offset;          /* device slot of the create call */
    void*    resource;             /* returned PC resource (may be released) */
    uint32_t xbox_layout;          /* e.g. 0x101 */
    uint32_t pc_layout;            /* D3D12_TEXTURE_LAYOUT used on PC */
    uint32_t dimension;
    uint32_t format;
    uint64_t width;
    uint32_t height;
    uint16_t depth_or_array_size;
    uint16_t mip_levels;
    uint32_t heap_type;
    uint32_t ext_0x34;             /* dword the caller wrote at desc+0x34 */
    uint64_t ext_0x38;             /* qword the caller wrote at desc+0x38 */
    uint32_t tier;                 /* DEVICEX_TIER_* that allowed it */
    HRESULT  hr;
} devicex_layout_record;

typedef struct devicex_translation_info {
    const char* id;                /* "T-260-COMMITTED", ... */
    uint32_t slot_offset;          /* device slot offset, or child slot offset */
    const char* object;            /* "device", "descriptor_heap", ... */
    const char* xbox_shape;
    const char* pc_target;
    const char* provenance;        /* OBSERVED / SPEC / DOC / ASSUMED + citation */
    uint32_t tier;                 /* DEVICEX_TIER_* */
} devicex_translation_info;

DEVICEX_API int DEVICEX_CALL devicex_proxy_get_stats(void* proxy, devicex_stats* out);
/* Guest-visible object layout of every wrapper (struct devicex_wrap).
 *
 * A console title treats a device/queue/list/allocator/PSO object as a
 * 0x600-byte console record whose tail carries inline PM4 state, and it may
 * write that state itself (SetPipelineState copies 32 bytes at +0x540).  The
 * proxy keeps the console area zeroed and inert and stores the PC object at
 * +0x600, so the numbers below are a contract, not an implementation detail:
 * the tests assert them instead of duplicating the private struct. */
typedef struct devicex_wrap_layout {
    uint32_t struct_size;
    uint32_t vtable_offset;        /* +0x00: the guest's COM vtable pointer */
    uint32_t console_pad_offset;   /* +0x08: first byte of the console record */
    uint32_t console_pad_size;     /* 0x600 - 0x08: zeroed and never interpreted */
    uint32_t inline_state_offset;  /* +0x540: the 32-byte inline PM4 block */
    uint32_t inline_state_size;    /* 32 */
    uint32_t real_offset;          /* +0x600: the PC object pointer */
    uint32_t reserved;
} devicex_wrap_layout;

/* Fills *out with the layout above.  Returns 1 on success, 0 for a NULL or
 * undersized struct (set struct_size first). */
DEVICEX_API int DEVICEX_CALL devicex_proxy_wrap_layout(devicex_wrap_layout* out);
DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_layout_count(void* proxy);
DEVICEX_API int DEVICEX_CALL devicex_proxy_layout_get(void* proxy, uint32_t index,
                                                       devicex_layout_record* out);
DEVICEX_API uint32_t DEVICEX_CALL devicex_translation_count(void);
DEVICEX_API const devicex_translation_info* DEVICEX_CALL devicex_translation_get(uint32_t index);

/* Xbox-only root-signature flag bits 0x01000000 / 0x02000000 / 0x80000000
 * (SPEC.md section 0: values MULTI, semantics SINGLE).  Policy helper for whoever hosts D3D12Serialize*RootSignature:
 *   S_OK         flags are PC-valid, *out_flags = flags
 *   S_FALSE      PROBE: Xbox bits masked off, *out_flags = masked copy
 *   E_INVALIDARG STRICT refusal (or unknown non-Xbox bits), *out_flags = flags
 * The proxy variant uses the proxy's tier and logs; proxy may be NULL, then
 * `probe` decides. */
#define DEVICEX_ROOTSIG_XBOX_BITS 0x83000000u
#define DEVICEX_ROOTSIG_PC_BITS   0x00000FFFu
DEVICEX_API HRESULT DEVICEX_CALL devicex_root_signature_flags(
    void* proxy, uint32_t flags, int probe, uint32_t* out_flags);

/* Scan a DXBC container's DXIL part (LLVM bitcode) for Xbox-only intrinsic
 * declarations ("xbox.*").  Returns 1 (found; first name and count filled),
 * 0 (DXIL without Xbox intrinsics) or -1 (no DXIL part / not parseable). */
DEVICEX_API int DEVICEX_CALL devicex_dxil_xbox_intrinsics(
    const void* container, size_t size, char* first_name, size_t first_size,
    uint32_t* count);

/* The exact IID used by the shipped upscaler (public d3d12.h). */
DEVICEX_API const GUID* DEVICEX_CALL devicex_iid_pipeline_state(void);
/* The public PC IID that shares slot +0x218 on a PC device. */
DEVICEX_API const GUID* DEVICEX_CALL devicex_iid_protected_resource_session1(void);

/* ---- version 3: real COM wrappers, XMem placement, PresentX ------------- */

#define DEVICEX_WRAP_VERSION 1u
#define DEVICEX_HOST_VERSION 1u

/* The proxy never links gdk-host or presentx-bridge.  A host supplies the two
 * services it needs through this struct (see devicex_proxy_set_host), or the
 * proxy binds them at runtime from gdkhost.dll / presentx_bridge.dll when those
 * modules are loadable.  Every pointer is optional; a feature whose service is
 * missing refuses with E_NOTIMPL and logs, it never guesses.
 *
 * The xmem_* signatures are exactly gdkhost/xmem.h's GPU registry:
 *   gdkhost_hresult gdkhost_xmem_gpu_resolve(const void*, void**, uint64_t*,
 *                                            uint64_t*);
 *   gdkhost_hresult gdkhost_xmem_gpu_flush(void*, gdkhost_size);
 *   gdkhost_hresult gdkhost_xmem_gpu_refresh(void*, gdkhost_size);
 *   gdkhost_hresult gdkhost_xmem_gpu_set_state(void*, uint32_t);
 * gdkhost_hresult is int32_t and GDKHOST_S_OK is 0. */
typedef int32_t (DEVICEX_CALL* devicex_xmem_resolve_fn)(
    const void* address, void** resource, uint64_t* gpu_va,
    uint64_t* offset_in_resource);
typedef int32_t (DEVICEX_CALL* devicex_xmem_flush_fn)(void* address, size_t size);
typedef int32_t (DEVICEX_CALL* devicex_xmem_refresh_fn)(void* address, size_t size);
typedef int32_t (DEVICEX_CALL* devicex_xmem_set_state_fn)(void* address,
                                                          uint32_t d3d12_state);
/* Optional: report the backing kind so the proxy knows whether a CPU mirror
 * needs a staging flush.  backend: 0 none, 1 staging, 2 CPU-visible/ReBAR. */
typedef int32_t (DEVICEX_CALL* devicex_xmem_backend_fn)(
    const void* address, uint32_t* backend, uint32_t* cpu_visible,
    uint64_t* size, uint64_t* resource_size);

/* PresentX bridge (presentx_bridge.h).  The desc/plane structs below mirror
 * pxb_desc / pxb_plane field for field, including the version-2 append-only
 * tail, so a pointer can be handed to pxb_create / pxb_present_planes
 * unchanged.  presentx-bridge's own header stays the source of truth: a host
 * that links a different bridge version reports the size it expects through
 * devicex_host_services.pxb_desc_size, and the proxy fills exactly that many
 * bytes of this mirror (never more than sizeof(devicex_presentx_desc)). */
typedef struct devicex_presentx_desc {
    uint32_t struct_size;
    void* hwnd;
    uint32_t width;
    uint32_t height;
    uint32_t format;              /* DXGI_FORMAT */
    uint32_t buffer_count;
    uint32_t flags;               /* PXB_DESC_* */
    const wchar_t* window_title;
    void (DEVICEX_CALL* log_fn)(void* user, uint32_t level, long hr,
                                const char* message);
    void* log_user;
    /* version 2 tail (zero-init) */
    const wchar_t* receipt_dir;
    uint32_t receipt_png_every;
    uint32_t receipt_flags;
    void (DEVICEX_CALL* trace_fn)(void* user, const char* event, long hr);
    void* trace_user;
} devicex_presentx_desc;

typedef struct devicex_presentx_rect { int32_t left, top, right, bottom; } devicex_presentx_rect;

typedef struct devicex_presentx_plane {
    void* src;                    /* ID3D12Resource* (PC object) */
    uint32_t src_state;           /* D3D12_RESOURCE_STATES of subresource 0 */
    devicex_presentx_rect src_rect;
    devicex_presentx_rect dst_rect;
    uint32_t flags;               /* PXB_PLANE_* */
    uint64_t token;
} devicex_presentx_plane;

typedef long (DEVICEX_CALL* devicex_pxb_create_fn)(
    void* device, void* direct_queue, const devicex_presentx_desc* desc, void** out);
typedef long (DEVICEX_CALL* devicex_pxb_destroy_fn)(void* bridge);
typedef long (DEVICEX_CALL* devicex_pxb_present_fn)(
    void* bridge, uint32_t plane_count, const devicex_presentx_plane* planes,
    uint32_t flags);
typedef long (DEVICEX_CALL* devicex_pxb_wait_idle_fn)(void* bridge);
typedef long (DEVICEX_CALL* devicex_pxb_set_interval_fn)(void* bridge,
                                                         uint32_t interval_us);
typedef long (DEVICEX_CALL* devicex_pxb_schedule_fn)(void* bridge, uint32_t offset_us);
typedef long (DEVICEX_CALL* devicex_pxb_wait_fn)(void* bridge, uint32_t timeout_ms,
                                                 uint64_t* token);
typedef long (DEVICEX_CALL* devicex_pxb_stats_fn)(void* bridge, void* out,
                                                  size_t out_size);

/* Mirror of presentx-bridge's pxb_frame_statistics (version 1, 152 bytes).  The
 * proxy passes this record to devicex_host_services.pxb_stats
 * (pxb_get_frame_statistics) to answer device slot 81 GetFrameStatisticsX.
 * presentx-bridge's header stays the source of truth: a bridge whose record
 * size differs returns E_INVALIDARG and the proxy refuses the call. */
typedef struct devicex_pxb_frame_statistics {
    uint32_t struct_size;              /* = sizeof(devicex_pxb_frame_statistics) */
    uint32_t interval_us;
    int64_t  qpc_frequency;
    uint64_t present_count;
    int64_t  last_present_qpc;
    uint64_t last_present_token;
    uint64_t frame_event_count;
    int64_t  last_frame_event_qpc;
    uint64_t last_frame_event_token;
    uint64_t missed_intervals;
    double   present_interval_mean_us;
    double   present_interval_min_us;
    double   present_interval_max_us;
    double   present_interval_stddev_us;
    uint64_t copy_planes;
    uint64_t blit_planes;
    uint64_t resize_count;
    uint32_t target_width;
    uint32_t target_height;
    uint32_t dxgi_present_count;
    uint32_t dxgi_present_refresh_count;
    int64_t  dxgi_sync_qpc;
} devicex_pxb_frame_statistics;

typedef struct devicex_host_services {
    uint32_t struct_size;
    uint32_t version;
    devicex_xmem_resolve_fn xmem_resolve;
    devicex_xmem_flush_fn xmem_flush;
    devicex_xmem_refresh_fn xmem_refresh;
    devicex_xmem_set_state_fn xmem_set_state;
    devicex_xmem_backend_fn xmem_backend;
    devicex_pxb_create_fn pxb_create;
    devicex_pxb_destroy_fn pxb_destroy;
    devicex_pxb_present_fn pxb_present;
    devicex_pxb_wait_idle_fn pxb_wait_idle;
    devicex_pxb_set_interval_fn pxb_set_interval;
    devicex_pxb_schedule_fn pxb_schedule;
    devicex_pxb_wait_fn pxb_wait;
    devicex_pxb_stats_fn pxb_stats;
    /* sizeof(pxb_desc) of the bridge the host linked; 0 = sizeof the mirror
     * above.  presentx-bridge validates desc.struct_size exactly. */
    uint32_t pxb_desc_size;
    uint32_t reserved;
    const char* source;           /* free-form, recorded in the log */
} devicex_host_services;
#define DEVICEX_HOST_VERSION_1 1u

/* Install/replace the host services for one proxy.  The struct is copied.
 * Pass NULL to clear.  Returns S_OK or E_INVALIDARG. */
DEVICEX_API HRESULT DEVICEX_CALL devicex_proxy_set_host(
    void* proxy, const devicex_host_services* services);
DEVICEX_API int DEVICEX_CALL devicex_proxy_get_host(
    void* proxy, devicex_host_services* out);

/* guest -> PC: the real object behind a devicex wrapper (or the pointer itself
 * when it is not a wrapper).  pc -> guest: the wrapper for a real object of
 * this proxy, or NULL.  Both are lock-free-safe lookups on a per-process
 * registry; the returned guest pointer is borrowed (no AddRef). */
DEVICEX_API void* DEVICEX_CALL devicex_proxy_unwrap(const void* guest);
DEVICEX_API void* DEVICEX_CALL devicex_proxy_lookup_guest(void* proxy,
                                                          const void* real);
DEVICEX_API int DEVICEX_CALL devicex_proxy_is_wrapper(const void* guest,
                                                      uint32_t* kind);

/* Per-resource PC state (the proxy's own tracking; the guest's layout and XMem
 * backing range are recorded here). */
#define DEVICEX_RESOURCE_KIND_COMMITTED 0u
#define DEVICEX_RESOURCE_KIND_PLACED_X  1u
#define DEVICEX_RESOURCE_KIND_VIEW      2u  /* wrapper over an XMem backing resource */

typedef struct devicex_resource_record {
    uint32_t struct_size;
    uint32_t kind;                /* DEVICEX_RESOURCE_KIND_* */
    void*    guest;               /* wrapper pointer */
    void*    pc;                  /* real ID3D12Resource* */
    uint64_t pc_gpu_va;           /* pc->GetGPUVirtualAddress() + xmem_offset */
    uint64_t xmem_gpu_va;         /* guest GPU VA of the allocation start, 0 if none */
    uint64_t xmem_offset;         /* offset of the allocation in the backing resource */
    uint64_t xmem_size;           /* guest-visible size, 0 if none */
    void*    xmem_cpu;            /* guest CPU pointer (XMemAlloc result) */
    void*    xmem_backing;        /* PC ID3D12Resource* that owns the memory */
    uint32_t xmem_backend;        /* 0 none, 1 staging, 2 CPU-visible */
    uint32_t xmem_cpu_visible;
    uint32_t pc_state;            /* tracked D3D12_RESOURCE_STATES */
    uint32_t initial_state;       /* state the guest asked for */
    uint32_t state_known;
    uint32_t xbox_layout;         /* desc.Layout as the guest supplied it */
    uint32_t pc_layout;           /* desc.Layout used on PC */
    uint32_t dimension;
    uint32_t format;
    uint64_t width;
    uint32_t height;
    uint32_t flags;
    uint32_t subresource_states;  /* 1 = tracked per resource only */
    /* 0 = write-watch not probed, 1 = GetWriteWatch is available on the guest
     * span (dirty-page staging flushes), 2 = unavailable (whole-resource
     * flush).  Set by the proxy on the first ExecuteCommandLists. */
    uint32_t reserved;
} devicex_resource_record;

DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_resource_count(void* proxy);
DEVICEX_API int DEVICEX_CALL devicex_proxy_resource_get(
    void* proxy, uint32_t index, devicex_resource_record* out);

/* PSO capture records: every PSO whose shader blob was hashed. */
#define DEVICEX_PSO_SOURCE_COMPUTE    0u
#define DEVICEX_PSO_SOURCE_GRAPHICS   1u
#define DEVICEX_PSO_SOURCE_STREAM     2u
#define DEVICEX_PSO_SOURCE_COMPUTE_X  3u   /* device +0x1F0 */
#define DEVICEX_PSO_SOURCE_DESER_CS_X 4u   /* device +0x218 */
#define DEVICEX_PSO_SOURCE_DESER_GFX_X 5u  /* device +0x1C8 */

typedef struct devicex_pso_record {
    uint32_t struct_size;
    uint32_t source;              /* DEVICEX_PSO_SOURCE_* */
    uint32_t slot_offset;         /* device slot offset of the create call */
    uint32_t cache_hit;           /* 1 = rebuilt from the translated-DXIL cache */
    uint32_t diag_fallback;       /* 1 = the diagnostic fallback shader was used */
    uint32_t needs_translation;   /* 1 = the blob is not PC-consumable as-is */
    uint32_t stage_count;         /* shader stages hashed */
    uint32_t logical_hlsl;        /* 1 = the logical-HLSL root signature was used */
    uint64_t shader_hash;         /* FNV-1a 64 over the first stage blob */
    uint64_t shader_size;
    uint64_t shader_hash_all;     /* FNV-1a 64 over every stage blob + stage id */
    uint64_t caller_rva;
    uint64_t absolute_address;
    void*    pso;                 /* returned ID3D12PipelineState* (may be NULL) */
    void*    root_signature;
    HRESULT  hr;
    char     stage[16];           /* "CS", "VS+PS", ... */
    char     module[64];
    char     dump_path[260];      /* directory the miss was dumped to, or "" */
    uint8_t  md5[16];             /* MD5 of the first stage container */
} devicex_pso_record;

DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_pso_count(void* proxy);
DEVICEX_API int DEVICEX_CALL devicex_proxy_pso_get(void* proxy, uint32_t index,
                                                   devicex_pso_record* out);

/* Translated-DXIL cache: shader_hash (devicex_shader_hash over the container)
 * -> replacement container bytes.  The proxy copies the bytes.  An entry with
 * replacement == NULL is a recorded "known miss" (the blob is refused). */
typedef struct devicex_dxil_cache_entry {
    uint64_t shader_hash;
    const void* replacement;
    size_t replacement_size;
    const char* label;            /* provenance, recorded in the log */
    /* Appended (version 3.5): DEVICEX_DXIL_CACHE_FLAG_*.  A caller built
     * against the older 4-field shape passes 0 and keeps the strict behaviour. */
    uint32_t flags;
    uint32_t reserved;
} devicex_dxil_cache_entry;

/* The replacement container was produced by leonida_hlsl.py --logical-hlsl, so
 * it declares the space-7 %va_map/%va_heap/%user_data/%desc_map ABI and needs
 * the unified logical root signature (devicex_logical.h). */
#define DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL 0x1u

DEVICEX_API int DEVICEX_CALL devicex_proxy_set_dxil_cache(
    void* proxy, const devicex_dxil_cache_entry* entries, uint32_t count);
/* Directory that receives the miss dumps (rs/desc/shader/md5/json).  The proxy
 * copies the string; NULL restores the default (DEVICEX_DUMP_DIR or none). */
DEVICEX_API int DEVICEX_CALL devicex_proxy_set_dump_dir(void* proxy,
                                                        const char* path);

/* Persistent hot-swappable shader cache (tools/shader-translate/shader_cache.c).
 *
 * devicex_proxy_load_shader_cache(proxy, dir, flags) opens `<dir>`, reads every
 * `<sha256>.dxil` + `<sha256>.meta`, and installs the valid entries that carry a
 * shipped-container hash as the translated-DXIL cache.  `flags` accepts
 * DEVICEX_FLAG_ALLOW_SHAPE_STUB.  A NULL/empty `dir` closes the cache and
 * clears the translated-DXIL rows.  Returns 1 on success, 0 on failure.
 *
 * devicex_proxy_refresh_shader_cache(proxy) re-scans the directory now (the
 * automatic path also re-scans at most every 250 ms before a PSO capture), so
 * adding, replacing or deleting a file is picked up without a rebuild.
 *
 * devicex_proxy_create() reads DEVICEX_SHADER_CACHE_DIR (and
 * DEVICEX_ALLOW_SHAPE_STUB) when DEVICEX_FLAG_IGNORE_ENV is not set.
 */
typedef struct devicex_shader_cache_stats {
    uint32_t struct_size;
    uint32_t version;
    uint32_t open;              /* 1 = a directory is loaded */
    uint32_t entries;           /* rows currently in the translated-DXIL cache */
    uint32_t refreshes;         /* refreshes that changed the entry set */
    uint32_t additions;
    uint32_t changes;
    uint32_t removals;
    uint32_t shape_stubs;       /* shape-stub entries seen in the directory */
    uint32_t shape_skipped;     /* shape stubs skipped (flag not set) */
    uint32_t flags;             /* effective DEVICEX_FLAG_ALLOW_SHAPE_STUB */
    uint32_t generation;
    uint64_t last_refresh_ms;   /* GetTickCount64 of the last scan */
    char     directory[260];
} devicex_shader_cache_stats;

DEVICEX_API int DEVICEX_CALL devicex_proxy_load_shader_cache(
    void* proxy, const char* directory, uint32_t flags);
DEVICEX_API int DEVICEX_CALL devicex_proxy_refresh_shader_cache(void* proxy);
DEVICEX_API int DEVICEX_CALL devicex_proxy_shader_cache_stats(
    void* proxy, devicex_shader_cache_stats* out);

/* FNV-1a 64 over a shader container, and MD5 over any byte range. */
DEVICEX_API uint64_t DEVICEX_CALL devicex_shader_hash(const void* data, size_t size);
DEVICEX_API void DEVICEX_CALL devicex_md5(const void* data, size_t size,
                                          uint8_t out[16]);
/* DXBC container checksum helpers: a DXBC container stores the MD5 of itself
 * (with bytes 4..20 zeroed) at offset 4.  devicex_dxbc_rehash rewrites it.
 * Returns 1 on success, 0 when the blob is not a DXBC container. */
DEVICEX_API int DEVICEX_CALL devicex_dxbc_md5(const void* container, size_t size,
                                              uint8_t out[16]);
DEVICEX_API int DEVICEX_CALL devicex_dxbc_rehash(void* container, size_t size);

/* PresentX counters (the bridge's own statistics stay in presentx-bridge). */
typedef struct devicex_presentx_stats {
    uint32_t struct_size;
    uint32_t version;
    uint32_t present_calls;       /* PresentX calls that reached the bridge */
    uint32_t blank_presents;      /* PresentX(0, NULL, ...) */
    uint32_t planes_presented;
    uint32_t frame_interval_calls;
    uint32_t schedule_calls;
    uint32_t wait_calls;
    uint32_t wait_timeouts;
    uint32_t refusals;
    uint32_t diag_frames;         /* presents whose PSOs used the diagnostic shader */
    uint64_t last_token;
    uint32_t bridge_created;
    uint32_t reserved;
} devicex_presentx_stats;
#define DEVICEX_PRESENTX_STATS_VERSION 1u
DEVICEX_API int DEVICEX_CALL devicex_proxy_presentx_stats_get(
    void* proxy, devicex_presentx_stats* out);

/* ---- version 3.1: command-list interface identity ---------------------- */

/* Every command-list interface the proxy recognises in QueryInterface.  The
 * public levels (ID3D12GraphicsCommandList .. List10) are answered only when
 * the wrapped PC object supports them; the Xbox-only entries are answered by
 * the proxy itself (or refused, when the method set is not implemented), so a
 * console caller never receives the bare PC object. */
#define DEVICEX_LIST_IID_PUBLIC    0u  /* public ID3D12GraphicsCommandListN */
#define DEVICEX_LIST_IID_XBOX_DMA  1u  /* IID_ID3D12XboxDmaCommandList (measured) */
#define DEVICEX_LIST_IID_XBOX_HOST 2u  /* host-registered Xbox list IID */

typedef struct devicex_list_iid_info {
    const GUID* iid;
    const char* name;
    uint32_t slots;             /* PC slots of that interface level */
    uint32_t class_id;          /* DEVICEX_LIST_IID_* */
    uint32_t answered_locally;  /* 1 = answered with the wrapper, no real QI */
    uint32_t refused;           /* 1 = recognised and refused (fail closed) */
} devicex_list_iid_info;

DEVICEX_API uint32_t DEVICEX_CALL devicex_proxy_list_iid_count(void);
DEVICEX_API const devicex_list_iid_info* DEVICEX_CALL devicex_proxy_list_iid_get(
    uint32_t index);

/* Register the Xbox ID3D12GraphicsCommandList6 IID.  The value is not in our
 * evidence (the only measured Xbox list IID is the DMA list), so the proxy does
 * not guess it: a host that measures it registers it here and QueryInterface
 * then answers it with the wrapper (the PC List6 chain is served; Xbox-only
 * extension slots still refuse).  Pass NULL to clear.  Returns 1 on success. */
DEVICEX_API int DEVICEX_CALL devicex_proxy_set_xbox_list_iid(void* proxy,
                                                             const GUID* iid);
DEVICEX_API int DEVICEX_CALL devicex_proxy_get_xbox_list_iid(void* proxy,
                                                             GUID* out);

/* ---- version 3.2: descriptor shadows, CPU upload, tiled textures -------- */

/* The host detile contract.  The plan is devicex_texboot_plan
 * (include/devicex/devicex_texboot.h).  `tiled` points at the guest span and
 * `linear` is plan->footprint_total bytes; the host fills rows at the PC
 * RowPitch, normally by calling tools/texture-boot (boot.plan / boot.detile) or
 * tools/detile.  Return 0 on success.  Without a callback, an Xbox-tiled placed
 * texture is refused with E_NOTIMPL (fail closed). */
struct devicex_texboot_plan;
typedef int32_t (DEVICEX_CALL* devicex_detile_fn)(
    void* user, const struct devicex_texboot_plan* plan, const void* tiled,
    void* linear);
DEVICEX_API int DEVICEX_CALL devicex_proxy_set_detile(void* proxy,
                                                      devicex_detile_fn fn,
                                                      void* user);
DEVICEX_API int DEVICEX_CALL devicex_proxy_get_detile(void* proxy,
                                                      devicex_detile_fn* fn,
                                                      void** user);

/* The Xbox device flag byte at +0x18 (the byte the title checks before taking
 * its inline CreateConstantBufferView / CopyDescriptorsSimple paths).  The
 * proxy keeps it nonzero when descriptor shadows are on, so those paths call
 * the device methods instead of writing shadow memory behind the proxy. */
DEVICEX_API int DEVICEX_CALL devicex_proxy_set_device_flag_byte(void* proxy,
                                                                uint8_t value);
DEVICEX_API int DEVICEX_CALL devicex_proxy_get_device_flag_byte(void* proxy,
                                                                uint8_t* out);

/* Counters for the modules integrated in version 3.2. */
typedef struct devicex_integration_stats {
    uint32_t struct_size;
    uint32_t version;               /* DEVICEX_INTEGRATION_STATS_VERSION */
    uint32_t desc_shadow_heaps;     /* descriptor heaps given shadow memory */
    uint32_t desc_flushes;          /* ExecuteCommandLists descriptor flushes */
    uint32_t desc_decoded;          /* native views decoded from raw slots */
    uint32_t desc_traced;           /* non-buffer T#/S# words traced (not assumed) */
    uint32_t cpu_upload_tracks;     /* placed textures tracked for upload */
    uint32_t cpu_upload_flushes;    /* cpuup_flush calls before ExecuteCommandLists */
    uint32_t cpu_upload_untracks;   /* tracked shadows untracked on release */
    uint32_t cpu_upload_gpu_writes; /* GPU writes noted on tracked shadows */
    uint32_t tiled_shadows;         /* Xbox-tiled placed textures given a shadow */
    uint32_t tiled_refusals;        /* tiled textures refused (no detile service) */
    uint32_t dxgi_facades;          /* IDXGIDevice1 facades returned */
    uint32_t dxgi_outputs;          /* output facades returned */
    uint32_t device_flag_byte;      /* current +0x18 byte */
    uint32_t reserved[3];
    /* version 2 (appended): dirty-page staging flushes */
    uint32_t xmem_dirty_flushes;    /* GetWriteWatch range flushes */
    uint32_t xmem_dirty_ranges;     /* merged dirty page ranges flushed */
    uint32_t xmem_write_watch_fallbacks; /* whole-resource flushes (no write watch) */
    uint32_t safe_feature_queries;  /* CheckFeatureSupport calls patched */
} devicex_integration_stats;
#define DEVICEX_INTEGRATION_STATS_VERSION 2u
DEVICEX_API int DEVICEX_CALL devicex_proxy_integration_stats_get(
    void* proxy, devicex_integration_stats* out);

/* ---- version 3.5: host-side Space 0..7 logical-HLSL binder ------------- */

/* The binder for this proxy (include/devicex/devicex_logical.h), created on
 * first use over the wrapped PC device.  Requires DEVICEX_FLAG_LOGICAL_HLSL.
 * The proxy owns it; the pointer stays valid until devicex_proxy_destroy().
 * Returns 1 on success, 0 when the flag is off or the binder could not be
 * created.  The host fills the tables and calls devicex_logical_bind() on its
 * command list; the proxy only creates PSOs with the binder's root signature. */
struct devicex_logical_binder;
DEVICEX_API int DEVICEX_CALL devicex_proxy_logical_binder(
    void* proxy, struct devicex_logical_binder** out);

/* Install a host-built root signature for logical PSOs instead of the binder's
 * (e.g. a signature that also covers a stage-specific register).  The proxy
 * AddRef()s it.  NULL restores the binder's own signature.  Returns 1 on
 * success. */
DEVICEX_API int DEVICEX_CALL devicex_proxy_set_logical_root_signature(
    void* proxy, void* root_signature);
/* 1 when a logical root signature is installed (binder or host), 0 otherwise. */
DEVICEX_API int DEVICEX_CALL devicex_proxy_logical_root_signature_get(
    void* proxy, void** out);

#ifdef __cplusplus
}
#endif

#endif /* DEVICEX_PROXY_H */
