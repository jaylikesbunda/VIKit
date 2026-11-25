/* devicex_proxy.c -- self-written COM proxy for ID3D12Device.
 *
 * See include/devicex/devicex_proxy.h for the contract.  The implementation
 * generates one small x86-64 thunk per vtable slot:
 *
 *     mov rax, [rcx+8]      ; real device
 *     mov rcx, rax          ; this = real device
 *     mov rax, [rax]        ; real vtable
 *     mov rax, [rax+slot]   ; real method
 *     jmp rax
 *
 * That preserves every argument register, XMM register and stack argument.
 *
 * Version 2 adds evidence-driven translation of Xbox-only call shapes onto PC
 * D3D12.  Every translation is listed in g_translations[] with its provenance
 * (OBSERVED / SPEC / DOC / ASSUMED) and tier:
 *
 *   STRICT (default)       OBSERVED or DOC evidence, or SPEC.md facts at MULTI
 *                          (verified-by-multiple) confidence.
 *   PROBE (DEVICEX_PROBE=1 or DEVICEX_FLAG_PROBE)
 *                          additionally single-source / assumed translations,
 *                          each logged with "probe".
 *
 * Unknown slots always refuse (E_NOTIMPL / E_NOINTERFACE) with a log line; a
 * call whose argument shape does not match the PC slot is never forwarded.
 *
 * Child objects are adapted, not wrapped: in Xbox-ABI mode the vtable pointer
 * of a returned descriptor heap / resource / queue / allocator / list / fence
 * is redirected to a devicex-owned copy.  The object pointer stays the real PC
 * object, so it can be passed to any PC method, array or struct without an
 * unwrap step.  The copy keeps the original PC entries except where an Xbox
 * return convention is proven (descriptor-heap slots 9/10 return the handle in
 * RAX) and appends logged E_NOTIMPL stubs beyond the PC interface.
 *
 * This is a clean-room source file.  It contains no Microsoft or AMD code.
 *
 * Version 3.2 calls four opt-in modules: devicex_xdesc (descriptor shadow
 * heaps) and devicex_cpuup (CPU upload) are GPL-3.0, adapted from the private
 * psychonauts2 graphics-prep tree (see LICENSES/PROVENANCE.md and
 * LICENSES/GPL-3.0.txt); devicex_dxgi (DXGI facade) and devicex_texboot
 * (tiled-texture planning) are adapted/original as documented there.  Their
 * provenance is separate from the target title evidence.
 */

/* MSVC deprecation warnings for the C runtime file helpers are not useful
 * here: the proxy uses fopen/fwrite only to dump PSO capture artefacts. */
#if defined(_MSC_VER) && !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS 1
#endif

#include "devicex/devicex_proxy.h"
#include "devicex/devicex_iids.h"
#include "devicex/devicex_diag_dxil.h"
#include "devicex/devicex_diag_gfx.h"
#include "devicex/devicex_xdesc.h"
#include "devicex/devicex_cpuup.h"
#include "devicex/devicex_dxgi.h"
#include "devicex/devicex_texboot.h"
#include "../../gdk-host/include/gdkhost/dxil_cache_autoload.h"
/* Host-side Space 0..7 binder for a --logical-hlsl module (devicex_logical.cpp).
 * Optional in the same way as the shader cache: a host that does not compile it
 * keeps every other path and devicex_proxy_logical_binder() reports 0. */
#if defined(DEVICEX_HAVE_LOGICAL)
#include "devicex/devicex_logical.h"
#endif
/* The persistent shader cache lives in tools/shader-translate (compiled into
 * this host by build.ps1).  It is optional so gdk-host, which #includes this
 * file, still compiles without the sibling tree: without the define the
 * DEVICEX_SHADER_CACHE_DIR / load / refresh entry points are no-ops. */
#if defined(DEVICEX_HAVE_SHADER_CACHE)
#include "shader_cache.h"
#endif
/* Crash-safe JSONL trace (tools/runtime-trace).  Optional, like the shader
 * cache: without the define every trace_* helper below is a no-op and the
 * proxy has no file dependency.  guest-loader/build.ps1 and build.ps1 here
 * define DEVICEX_HAVE_RUNTIME_TRACE and link src/runtime_trace.c, which is
 * what makes `--trace <path>` produce trace.jsonl. */
#if defined(DEVICEX_HAVE_RUNTIME_TRACE)
#include "runtime_trace.h"
#endif

#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <intrin.h>

/* Caller address of the current function, for both MSVC and GCC/Clang. */
#if defined(_MSC_VER) && !defined(__clang__)
#pragma intrinsic(_ReturnAddress)
#define DEVICEX_RETADDR() _ReturnAddress()
#else
#define DEVICEX_RETADDR() __builtin_return_address(0)
#endif

#ifndef E_NOTIMPL
#define E_NOTIMPL ((HRESULT)0x80004001L)
#endif
#ifndef E_NOINTERFACE
#define E_NOINTERFACE ((HRESULT)0x80004002L)
#endif
#ifndef E_POINTER
#define E_POINTER ((HRESULT)0x80004003L)
#endif
#ifndef E_OUTOFMEMORY
#define E_OUTOFMEMORY ((HRESULT)0x8007000EL)
#endif
#ifndef E_INVALIDARG
#define E_INVALIDARG ((HRESULT)0x80070057L)
#endif

/* C11 spells the compile-time assert _Static_assert, C++ spells it
 * static_assert, and this translation unit is compiled both ways (gcc for the
 * proxy, g++ for the acceptance binary). */
#if defined(__cplusplus)
#define DEVICEX_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#else
#define DEVICEX_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#endif

#define DEVICEX_THUNK_STRIDE 32u
#define DEVICEX_THUNK_BYTES (DEVICEX_VTABLE_SLOTS * DEVICEX_THUNK_STRIDE)
#define DEVICEX_DESC_MIN_SIZE 0x38u
#define DEVICEX_BLOB_HASH_LIMIT 4096u
#define DEVICEX_LAYOUT_LIMIT 1024u

/* Device slot indices (public d3d12.h order; SPEC.md section 1 for 44+). */
#define SLOT_CREATE_COMMAND_QUEUE      8u
#define SLOT_CREATE_COMMAND_ALLOCATOR  9u
#define SLOT_CREATE_GRAPHICS_PSO       10u
#define SLOT_CREATE_COMPUTE_PSO       11u
/* ID3D12Device2::CreatePipelineState.  The Xbox stream entry is device slot 86
 * (+0x2B0), but the wrapped PC device takes the same descriptor at this slot. */
#define SLOT_CREATE_PIPELINE_STATE    47u
#define SLOT_CREATE_COMMAND_LIST      12u
#define SLOT_CREATE_DESCRIPTOR_HEAP   14u
#define SLOT_CREATE_ROOT_SIGNATURE    16u
#define SLOT_CREATE_COMMITTED         27u
#define SLOT_CREATE_PLACED            29u
#define SLOT_CREATE_FENCE             36u
#define SLOT_GET_DEVICE_REMOVED_REASON 37u
#define SLOT_GET_COPYABLE_FOOTPRINTS  38u
#define SLOT_GET_ADAPTER_LUID         43u
#define SLOT_GET_RESOURCE_ALLOC_INFO  25u
#define SLOT_GET_CUSTOM_HEAP_PROPERTIES 26u
#define SLOT_GET_RESOURCE_ALLOC_INFO2 68u   /* PC ID3D12Device8 (Xbox +0x360) */
#define SLOT_XBOX_ALLOC_INFO2_X      108u   /* +0x360 */
#define SLOT_XBOX_LAYOUT_BEGIN        44u   /* SPEC.md s1: Xbox layout diverges */
#define SLOT_XBOX_PLACED_X            44u   /* +0x160 */
#define SLOT_XBOX_QUEUE_X             48u   /* +0x180 */
#define SLOT_XBOX_GRAPHICS_PSO_X      60u   /* +0x1E0 */
#define SLOT_XBOX_PSO_CLONE_X         55u   /* +0x1B8 */
#define SLOT_XBOX_DESERIALIZE_GS_X    57u   /* +0x1C8 */
#define SLOT_XBOX_COMPUTE_PSO_X       62u   /* +0x1F0 */
#define SLOT_XBOX_DESERIALIZE_CS_X    67u   /* +0x218 */
#define SLOT_XBOX_CREATE_LIST_X       73u   /* +0x248 */
#define SLOT_XBOX_COMMITTED_X         76u   /* +0x260 */
#define SLOT_XBOX_FRAME_INTERVAL_X    78u   /* +0x270 */
#define SLOT_XBOX_SCHEDULE_EVENT_X    79u   /* +0x278 */
#define SLOT_XBOX_WAIT_EVENT_X        80u   /* +0x280 */
#define SLOT_XBOX_FRAME_STATISTICS_X  81u   /* +0x288 */
#define SLOT_CREATE_PSO_STREAM        86u   /* +0x2B0 */

/* Child kinds. */
enum {
    KIND_DEVICE = 0,
    KIND_HEAP,
    KIND_RESOURCE,
    KIND_QUEUE,
    KIND_ALLOCATOR,
    KIND_LIST,
    KIND_FENCE,
    KIND_PIPELINE,
    KIND_COUNT
};
static const char* const g_kind_names[KIND_COUNT] = {
    "device", "descriptor_heap", "resource", "command_queue",
    "command_allocator", "command_list", "fence", "pipeline_state"
};

typedef HRESULT (STDMETHODCALLTYPE* fn_qi)(void*, const IID*, void**);
typedef ULONG (STDMETHODCALLTYPE* fn_addref)(void*);
typedef ULONG (STDMETHODCALLTYPE* fn_release)(void*);
typedef HRESULT (STDMETHODCALLTYPE* fn_slot218)(void*, const void*, const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_create3)(void*, const void*, const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_create_list)(void*, UINT, UINT, void*, void*,
                                                    const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_create_fence)(void*, UINT64, UINT, const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_create_rootsig)(void*, UINT, const void*, SIZE_T,
                                                       const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_committed)(void*, const void*, UINT64, const void*,
                                                  UINT64, const void*, const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_placed)(void*, void*, UINT64, const void*, UINT64,
                                               const void*, const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_committed3)(void*, const void*, UINT64, const void*,
                                                   UINT64, const void*, const void*, UINT64,
                                                   const void*, const IID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_state_object)(void*, const void*, const IID*, void**);
typedef void (STDMETHODCALLTYPE* fn_footprints)(void*, const void*, UINT, UINT, UINT64,
                                                void*, UINT*, UINT64*, UINT64*);
/* Methods that return an aggregate on PC: hidden return pointer after this. */
typedef void* (STDMETHODCALLTYPE* fn_ret_ptr)(void*, void*);

struct devicex_proxy;

struct devicex_stub_info {
    struct devicex_proxy* volatile proxy;
    uint32_t kind;
    uint32_t slot;
};


/* A real COM wrapper for one child object.  The wrapper is the pointer the
 * guest sees; `real` is the PC object.  PC slots are generated x86-64 thunks
 * that replace `this` with `real`; translated slots are C handlers; slots past
 * the PC interface are logged E_NOTIMPL stubs.  Unlike the version-2 in-place
 * vtable redirection, the PC object keeps its own vtable, so the PC runtime may
 * keep calling its own slots on it.
 *
 * Nothing here is capped by a fixed object count: the per-list reference array
 * and the proxy's pending array grow on demand (RAGE allocates 1,344+ command
 * lists and 1,280+ command allocators during boot). */
#define DEVICEX_WRAP_EXTRA_SLOTS 48u
/* Xbox command-list extension slots run to 148 (SPEC section 5.3), so a list
 * wrapper always covers at least this many entries and refuses the rest. */
#define DEVICEX_LIST_MIN_SLOTS   160u
#define DEVICEX_LIST_USED_INITIAL 16u
#define DEVICEX_PENDING_INITIAL   32u

/* Retained slot-0 vertex input layout, captured from a lazy PSO's INPUT_LAYOUT
 * subobject for the bounded RECTLIST expansion: per-element {offset, format}.
 * n=0 means absent or unsupported (multi-slot, instanced, or odd formats). */
struct devicex_rect_layout {
    uint32_t n;
    struct { uint32_t offset, format; } elements[8];
};

#define DEVICEX_PSO_INITIAL       32u
#define DEVICEX_LAYOUT_INITIAL    64u
#define DEVICEX_ROOT_BLOB_INITIAL 8u
#define DEVICEX_ROOT_BLOB_LIMIT  4096u
/* Per-list logical draw slots.  With the shared %va_heap and shared upload
 * staging pools the per-slot cost is descriptor tables (~128 MiB at 2048
 * slots), so a frame can sustain 2,048+ draws with bounded VRAM. */
#define DEVICEX_LOGICAL_DRAW_SLOTS 2048u

struct ia_defer_copy {
    unsigned char* dst;      /* CPU pointer into the IA ring */
    uint64_t src_va;         /* guest bytes to copy at submit */
    uint32_t size;
    uint32_t isz;            /* VB range check: index size (0 = none) */
    uint64_t ib_src;         /* VB range check: guest index bytes */
    uint32_t idx_count;
    int32_t  base_vtx;
    int64_t  start_v, end_v; /* reserved vertex range [start_v, end_v) */
};

struct devicex_wrap {
    void** vtable;                  /* +0x00: COM object pointer (guest) */
    /* Xbox Series command lists are >= 0x560 bytes and write inline PM4 state
     * at +0x18/+0x20/+0x28/+0x30, with SetPipelineState copying 32 bytes at
     * +0x540.  Keep that console layout zeroed and inert before proxy fields. */
    uint8_t console_inline_pad[0x600 - sizeof(void*)];
    void* real;                     /* +0x600: PC object (see emit_thunk) */
    struct devicex_proxy* volatile proxy;
    uint32_t kind;
    uint32_t pc_slots;
    uint32_t total_slots;
    volatile LONG refcount;
    unsigned char* thunks;
    struct devicex_stub_info* infos;
    struct devicex_wrap* next_proxy; /* proxy's list */
    struct devicex_wrap* next_va;    /* proxy's placed-buffer VA list */
    struct devicex_wrap* next_res;   /* proxy's KIND_RESOURCE list */
    struct devicex_wrap* next_all;   /* process-wide list */
    /* O(1) unlink: back links for the four lists, membership flags, and the
     * hash chains behind wrap_from_guest / wrap_from_real. */
    struct devicex_wrap* prev_proxy;
    struct devicex_wrap* prev_va;
    struct devicex_wrap* prev_res;
    struct devicex_wrap* prev_all;
    uint8_t in_proxy, in_va, in_res, in_all, in_tracked;
    struct devicex_wrap* next_hg;    /* guest-pointer hash chain */
    struct devicex_wrap* next_hr;    /* real-pointer hash chain */
    struct devicex_wrap* next_trk;   /* proxy's shadow-tracked texture list */
    struct devicex_wrap* prev_trk;
    uint32_t list_type;              /* KIND_LIST: D3D12_COMMAND_LIST_TYPE */
    uint32_t list_closed;
    uint32_t queue_type;             /* KIND_QUEUE */
    uint32_t reserved0;
    uint64_t pso_hash;               /* KIND_PIPELINE */
    /* KIND_ALLOCATOR: the Xbox slot-9 out-of-memory callback (recorded, never
     * invoked: the PC device reports OOM through HRESULTs) and the number of
     * command lists currently open on it (the PC runtime allows one). */
    void* oom_callback;
    void* oom_context;
    uint32_t open_lists;
    uint32_t reserved1;
    struct devicex_wrap* allocator;   /* KIND_LIST: the allocator it was opened on */
    devicex_resource_record res;     /* KIND_RESOURCE / KIND_VIEW */
    uint32_t res_first_use;
    uint32_t res_pending_flush;
    struct devicex_wrap** used;      /* grown on demand */
    uint32_t used_count;
    uint32_t used_capacity;
    /* version 3.2: descriptor shadows, CPU upload, tiled textures */
    void* xdesc_heap;                /* KIND_HEAP: shadow-heap record */
    uint64_t xdesc_console_addr;     /* registry key registered with xdesc, 0 if none */
    void* shadow_real;               /* KIND_RESOURCE: committed DEFAULT shadow (placed texture) */
    void* linear_upload;             /* detiled linear buffer owned by the proxy */
    void* map_fallback_cpu;          /* KIND_RESOURCE: lazy CPU shadow for Xbox UMA Map() */
    uint64_t map_fallback_size;
    uint64_t shadow_detile_hash;     /* KIND_RESOURCE: last detiled guest_va hash */
    uint32_t shadow_tracked;         /* 1 = devicex_cpuup_track succeeded */
    uint32_t shadow_last_state;      /* last pc_state pushed to devicex_cpuup_note_state */
    uint32_t shadow_tiled;           /* 1 = detile service produced linear_upload */
    uint8_t shadow_buf_owned;        /* 1 = CreatePlacedResourceX DEFAULT shadow buffer (not in XMem GPU table) */
    void* gfx_root_sig;              /* KIND_LIST: bound graphics root signature (real) */
    void* compute_root_sig;          /* KIND_LIST: bound compute root signature (real) */
    const void* guest_heaps[2];      /* KIND_LIST: last SetDescriptorHeaps (real) */
    UINT guest_heap_count;           /* KIND_LIST: count of guest_heaps */
    uint64_t fence_value;            /* KIND_FENCE: live completed value for Xbox +0x58/+0x60 */
    uint32_t bound_pso_kind;         /* KIND_LIST: 0=guest, 1=logical-HLSL, 2=diag */
    uint32_t bound_pso_valid;        /* KIND_LIST: 1 if a non-NULL real PSO is bound */
    void* bound_pso_real;            /* KIND_LIST: last bound PC ID3D12PipelineState* */
    void* bound_pso_guest;           /* KIND_LIST: last bound guest PSO pointer (draw.log) */
    uint8_t rec_slots[64];           /* KIND_LIST: diagnostic slot history */
    uint32_t rec_count;
    struct {
        uint32_t vtx;
        uint32_t inst;
        uint32_t pso_kind;
        uint32_t topo;
        uint64_t rt0;
        uint64_t vb0;
        uint64_t rtv;
    } rec_draws[8];
    uint32_t rec_draw_count;
    uint64_t last_gfx_rt0;           /* KIND_LIST: last SetGraphicsRootDescriptorTable(0) */
    uint64_t last_gfx_rt1;           /* KIND_LIST: last SetGraphicsRootDescriptorTable(1) */
    uint64_t last_gfx_rt[8];         /* KIND_LIST: SetGraphicsRootDescriptorTable(0..7) */
    uint64_t last_cs_rt[8];          /* KIND_LIST: SetComputeRootDescriptorTable(0..7) */
    uint64_t last_gfx_rtv;           /* KIND_LIST: OM-set RTV[0] handle, 0 = none */
    uint64_t last_gfx_dsv;           /* KIND_LIST: OM-set DSV handle, 0 = none */
    uint32_t last_gfx_topology;      /* KIND_LIST: last IASetPrimitiveTopology value */
    float last_vp[6];                /* KIND_LIST: last RSSetViewports[0] */
    int32_t last_sc[4];              /* KIND_LIST: last RSSetScissorRects[0] */
    /* Recorded slot-0 vertex buffer (guest view + post-translation view) and
     * the bound PSO's retained input layout, for the opt-in RECTLIST->2xTRI
     * normalization experiment. */
    struct devicex_rect_layout rect_layout;
    uint64_t vb0_guest_va;
    uint32_t vb0_guest_size;
    uint32_t vb0_guest_stride;
    uint64_t vb0_real_va;
    uint32_t vb0_real_size;
    uint32_t vb0_real_stride;
    uint64_t gfx_srv0;               /* last SetGraphicsRootShaderResourceView(0) guest VA */
    int bound_boot_fetch;            /* bound PSO is the proven boot fetch-shader VS */
#if defined(DEVICEX_HAVE_LOGICAL)
    /* Per-draw logical binder snapshots: each graphics pass that opts in gets
     * its own binder (descriptor state is committed at record time, so several
     * draws on one list must not share one binder).  logical_draw_srv[] holds
     * the AddRef'd real texture resource bridged into that draw's descriptor
     * map; logical_inflight counts submissions so Reset only reuses slots
     * after the GPU drained them. */
    devicex_logical_binder* logical_draw[DEVICEX_LOGICAL_DRAW_SLOTS];
    void* logical_draw_srv[DEVICEX_LOGICAL_DRAW_SLOTS];
    uint32_t logical_draw_next;
    uint32_t dbg_resets, dbg_execs;
    volatile LONG logical_inflight;
    uint64_t ib_guest_va;
    uint64_t ib_pc_va;
    uint32_t ib_size;
    uint32_t ib_fmt;
    uint64_t vb0_pc_va;
    uint8_t ib_deferred;
    uint8_t vb0_deferred;
    /* Diagnostic offscreen readback (DEVICEX_LOGICAL_OFFSCREEN_READBACK): a
     * retained READBACK buffer filled by a copy recorded between the guest's
     * offscreen draws; counted once after the submission fence drains. */
    void* logical_capture;
    uint32_t logical_capture_w, logical_capture_h, logical_capture_pitch;
    int logical_capture_reported;
    void* logical_rect_vb[DEVICEX_LOGICAL_DRAW_SLOTS]; /* per-snapshot expanded VBs */
#endif
    /* Xbox command-list slot 148 (+0x4A0) AllocateUpload: a list-owned bump
     * arena.  Every returned pointer stays valid until Reset, as the guest
     * contract requires. */
    unsigned char* upload_arena;
    size_t upload_arena_size;
    size_t upload_arena_used;
    void** upload_blocks;
    uint32_t upload_block_count;
    uint32_t upload_block_cap;
    /* 1 while this resource sits in proxy->pending[] (O(1) dedupe for
     * wrap_mark_pending; guarded by proxy->wrap_lock). */
    volatile LONG in_pending;
    /* 1 once any command list recorded this wrapper in its used[] (lets
     * wrap_forget skip the all-lists walk for never-used resources). */
    volatile LONG ever_used;
    /* KIND_LIST: IA ring copies reserved at record time and filled at submit
     * (the console GPU reads dynamic VB/IB memory when the list executes, not
     * when the draw is recorded). */
    struct ia_defer_copy* ia_defer;
    uint32_t ia_defer_count;
    uint32_t ia_defer_cap;
    /* KIND_RESOURCE: byte-exact copy of the tiled guest bytes last detiled
     * (CPU-written atlases); compared in full, at most once per submit. */
    unsigned char* tiled_shadow;
    size_t tiled_shadow_size;
    LONG tiled_sync_epoch;
    /* O(1) list_mark_used dedupe: the list (and its reset generation) that
     * last recorded this resource.  Best effort -- two lists recording the
     * same resource concurrently may add a duplicate, which is harmless. */
    struct devicex_wrap* used_by;
    uint32_t used_gen;
    uint32_t reset_gen;              /* KIND_LIST: bumped on every Reset */
};

/* The console record layout is a contract, not an implementation detail:
 * emit_thunk hard-codes +0x600 into every generated PC-slot thunk, and a title
 * writes inline PM4 state (32 bytes at +0x540) straight into the object.  A
 * field inserted before `real` would silently move the PC pointer; these
 * asserts make that a compile error instead. */
DEVICEX_STATIC_ASSERT(offsetof(struct devicex_wrap, vtable) == 0x00,
                      "the guest COM vtable pointer must stay at +0x00");
DEVICEX_STATIC_ASSERT(
    offsetof(struct devicex_wrap, console_inline_pad) == 0x08,
    "the zeroed console record starts at +0x08");
DEVICEX_STATIC_ASSERT(sizeof(((struct devicex_wrap*)0)->console_inline_pad) ==
                          (0x600u - 0x08u),
                      "the console record covers +0x08..+0x5FF");
DEVICEX_STATIC_ASSERT(offsetof(struct devicex_wrap, real) == 0x600,
                      "the PC object pointer must stay at +0x600 (emit_thunk)");
DEVICEX_STATIC_ASSERT(0x540u + 32u <= 0x600u,
                      "the 32-byte inline PM4 block at +0x540 stays inside "
                      "the console record");

struct devicex_root_blob {
    void* root_signature;
    uint32_t size;
    unsigned char bytes[DEVICEX_ROOT_BLOB_LIMIT];
};

/* One installed generation of the translated-DXIL cache.  The entries array and
 * every replacement blob live in one allocation; blocks are retired on destroy,
 * never freed while a capture could still be reading them. */
struct devicex_cache_block {
    struct devicex_cache_block* next;
    devicex_dxil_cache_entry* entries;
    uint32_t count;
};

struct devicex_proxy {
    void** vtable;                 /* +0x00 must stay first: COM object pointer */
    void* real;                    /* +0x08 */
    void** real_vtable;            /* +0x10 */
    /* +0x18: the Xbox device flag byte.  The title checks this byte before it
     * takes its inline CreateConstantBufferView / CopyDescriptorsSimple paths;
     * the proxy keeps it nonzero when descriptor shadows are on.  Keeping it
     * at exactly +0x18 is the whole point of this layout. */
    volatile uint8_t device_flag_byte;
    uint8_t device_flag_pad[3];
    uint32_t real_slots;           /* +0x1C */
    uint32_t flags;                /* +0x20 */
    volatile LONG refcount;
    volatile LONG refusals;
    uint32_t log_limit;
    uint32_t log_count;
    uint32_t log_dropped;
    devicex_log_entry* logs;
    SRWLOCK lock;
    void* thunk_mem;
    void (DEVICEX_CALL* sink)(void*, const char*);
    void* sink_context;
    /* version 2 */
    struct devicex_stub_info* stub_infos;   /* DEVICEX_VTABLE_SLOTS entries */
    unsigned char* stub_mem;
    volatile LONG translations;
    volatile LONG probe_translations;
    volatile LONG unknown_slot_refusals;
    volatile LONG heap_rax_returns;
    volatile LONG children_adapted;
    volatile LONG heap_rax_logged;
    volatile LONG heap_props_logged;
    uint32_t list_x_desc_last[4];      /* last CreateCommandListX descriptor */
    volatile LONG list_x_desc_seen;
    devicex_layout_record* layouts;
    uint32_t layout_count;
    uint32_t layout_capacity;
    /* version 3 */
    devicex_host_services host;
    uint32_t host_bound;
    struct devicex_wrap* wraps;
    SRWLOCK wrap_lock;
    volatile LONG wrappers_live;
    volatile LONG children_wrapped;
    volatile LONG placed_resources;
    volatile LONG xmem_flushes;
    volatile LONG barriers_translated;
    volatile LONG descriptors_adjusted;
    volatile LONG psos_captured;
    volatile LONG psos_substituted;
    volatile LONG pso_cache_misses;
    volatile LONG presents;
    volatile LONG diag_presents;
    volatile LONG diag_psos;
    devicex_pso_record* psos;
    uint32_t pso_count;
    uint32_t pso_capacity;
    devicex_dxil_cache_entry* cache;
    uint32_t cache_count;
    /* Every installed cache generation stays alive until destroy, so a capture
     * that is mid-read never sees freed replacement bytes. */
    struct devicex_cache_block* cache_blocks;
    devicex_dxil_cache_mmap mmap_cache;
    char dump_dir[260];
#if defined(DEVICEX_HAVE_LOGICAL)
    /* Host-side Space 0..7 binder (devicex_logical.h).  Created on first use
     * over the wrapped PC device; a logical-HLSL PSO is created with its root
     * signature (or with host_root_signature when a host installed one). */
    devicex_logical_binder* logical;
    void* logical_host_root;
    SRWLOCK logical_lock;
    volatile LONG logical_psos;
#endif
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    /* Persistent hot-swappable shader cache (shader_cache.c). */
    sc_cache shader_cache;
    int shader_cache_open;
    uint32_t shader_cache_flags;
    char shader_cache_dir[260];
    SRWLOCK shader_cache_lock;
    uint64_t shader_cache_last_ms;
    uint32_t shader_cache_generation;
    uint32_t shader_cache_published;   /* 1 = the current generation is installed */
    volatile LONG shader_cache_refreshes;
    volatile LONG shader_cache_added;
    volatile LONG shader_cache_changed;
    volatile LONG shader_cache_removed;
    volatile LONG shader_cache_shape_stubs;
    volatile LONG shader_cache_shape_skipped;
#endif
    /* Crash-safe runtime trace (tools/runtime-trace).  Opened from
     * RUNTIME_TRACE_PATH/PSOX_TRACE_PATH/RT_TRACE_PATH at create time; the
     * loader owns the same file and appends its own events to it. */
#if defined(DEVICEX_HAVE_RUNTIME_TRACE)
    rt_trace* trace;
    char trace_path[260];
    volatile LONG trace_events;
#endif
    /* root-signature blobs, so a PSO miss can dump the signature it used */
    struct devicex_root_blob* root_blobs;
    uint32_t root_blob_count;
    uint32_t root_blob_capacity;
    /* host-registered Xbox command-list IID (devicex_proxy_set_xbox_list_iid) */
    GUID xbox_list_iid;
    uint32_t xbox_list_iid_set;
    volatile LONG list_qi_answers;
    volatile LONG list_qi_refusals;
    volatile LONG allocator_oom_callbacks;
    volatile LONG oom_logged;
    volatile LONG list_qi_logged;
    /* PresentX */
    void* present_bridge;
    void* present_queue;
    HWND  present_hwnd;
    uint32_t present_width;
    uint32_t present_height;
    uint32_t present_format;
    uint32_t present_created;
    uint32_t present_refusals;
    devicex_presentx_stats pxstats;
    int is_uma;
    struct devicex_wrap** pending;   /* grown on demand */
    uint32_t pending_count;
    uint32_t pending_capacity;
    /* version 3.2: descriptor shadows, CPU upload, tiled textures, DXGI */
    devicex_detile_fn detile;
    void* detile_user;
    volatile LONG desc_shadow_heaps;
    volatile LONG desc_flushes;
    volatile LONG desc_decoded;
    volatile LONG desc_traced;
    volatile LONG cpu_upload_tracks;
    volatile LONG cpu_upload_flushes;
    volatile LONG cpu_upload_untracks;
    volatile LONG cpu_upload_gpu_writes;
    volatile LONG tiled_shadows;
    volatile LONG tiled_refusals;
    volatile LONG dxgi_facades;
    volatile LONG dxgi_outputs;
    int xdesc_ready;
    /* version 3.3: dirty-page staging flushes, frame pacing, safe features */
    volatile LONG xmem_dirty_flushes;
    volatile LONG xmem_dirty_ranges;
    volatile LONG xmem_watch_fallbacks;
    volatile LONG safe_feature_queries;
    void** flip_events;              /* owned duplicate HANDLEs (display flip) */
    uint32_t flip_event_count;
    SRWLOCK ia_ring_lock;
    void* ia_ring_res;
    unsigned char* ia_ring_cpu;
    uint64_t ia_ring_gpu_va;
    uint64_t ia_ring_size;
    uint64_t ia_ring_off;
    uint32_t flip_event_capacity;
    SRWLOCK exec_sync_lock;
    void* exec_fence;
    HANDLE exec_event;
    uint64_t exec_fence_val;
    SRWLOCK rtv_map_lock;
    struct {
        uint64_t handle;
        struct devicex_wrap* res;
    } rtv_map[2048];
    uint32_t rtv_map_count;
    SRWLOCK dsv_map_lock;
    struct {
        uint64_t handle;
        struct devicex_wrap* res;
    } dsv_map[512];
    uint32_t dsv_map_count;
    SRWLOCK cmdsig_lock;
    struct {
        void* sig;
        uint32_t stride;
        uint32_t arg0_type;
        uint32_t arg_mask;           /* bit per D3D12_INDIRECT_ARGUMENT_TYPE present */
        void* root_sig;              /* real root signature it was created against */
    } cmdsig_map[128];
    uint32_t cmdsig_count;
    struct devicex_wrap* va_wraps;   /* placed buffers with xmem_gpu_va && pc_gpu_va */
    struct devicex_wrap* res_wraps;  /* KIND_RESOURCE wraps only (for fast RS2T lookup) */
    struct devicex_wrap* trk_wraps;  /* wraps with shadow_tracked (invalidate_texture_pages) */
    SRWLOCK trk_lock;                /* guards trk_wraps (callers may hold wrap_lock) */
    /* translate_va index: entries sorted by guest base (sizes <= VA_IDX_SMALL),
     * plus an unsorted list for the few huge buffers.  Guarded by wrap_lock. */
    struct va_idx_ent* va_idx;
    uint32_t va_idx_n, va_idx_cap;
    struct va_idx_ent* va_big;
    uint32_t va_big_n, va_big_cap;
    uint64_t va_seq;
    SRWLOCK plt2_lock;
    struct {
        uint64_t va;
        uint32_t width, height, fmt, xbox_layout, array_size, mips, view_dim, comp_map;
        void* real;
        void* linear_upload;
        uint32_t pc_state;
        uint32_t retry_tick;
        uint8_t occupied;
        uint8_t tracked;
        uint8_t failed;
    } plt2_cache[4096];
    uint32_t plt2_count;
    uint32_t present_period;         /* SetFrameIntervalX period (default 1) */
    uint32_t present_period_set;
    uint64_t last_present_token;     /* token of the last successful PresentX */
    uint64_t present_serial;         /* monotonic present count (token 0 frames) */
    uint64_t last_present_qpc;       /* QPC right after the last successful present */
};

/* ---- translation / provenance table ------------------------------------ */

/* Forward declarations: the version-3 wrapper layer is defined before the
 * device handlers it calls into. */
static struct devicex_proxy* live_find(const void* p);
static void emit_stub(unsigned char* code, const void* info, const void* handler);
static void emit_thunk(unsigned char* code, uint32_t slot);
static int env_flag(const char* name);
static uint32_t child_pc_slots(void* object, uint32_t kind);
static int kind_from_iid(const GUID* riid);
static int looks_like_com_object(const void* p);
static void wrap_install(struct devicex_wrap* wrap);
static int bytecode_has_pc_part(const void* code, uint64_t size, char* what,
                                size_t what_size);
static HRESULT STDMETHODCALLTYPE stub_refuse(void* self_pointer,
                                             const struct devicex_stub_info* info);
static HRESULT create_compute_pso_common(struct devicex_proxy* self, const void* desc,
                                         const IID* riid, void** out,
                                         uint32_t slot_offset, uint32_t source, void* ret);
static void wrap_record_resource(struct devicex_proxy* self, void** out,
                                 const void* desc, uint64_t state, uint32_t kind);
static void flip_events_signal(struct devicex_proxy* self);
static void flip_events_free(struct devicex_proxy* self);
static SRWLOCK g_live_lock;
static struct devicex_proxy** g_live;
static uint32_t g_live_count;
static uint32_t g_live_capacity;

/* Grow a heap array of `element_size` objects to at least `needed` entries.
 * Returns 1 on success; new bytes are zeroed.  Callers hold their own lock. */
static int grow_array(void** data, uint32_t* capacity, uint32_t needed,
                      size_t element_size)
{
    uint32_t target;
    void* grown;
    if (!data || !capacity || !element_size) return 0;
    if (needed <= *capacity) return 1;
    target = *capacity ? *capacity : 8u;
    while (target < needed) {
        if (target > 0x40000000u) return 0;
        target *= 2u;
    }
    grown = realloc(*data, (size_t)target * element_size);
    if (!grown) return 0;
    memset((unsigned char*)grown + (size_t)(*capacity) * element_size, 0,
           (size_t)(target - *capacity) * element_size);
    *data = grown;
    *capacity = target;
    return 1;
}

static const devicex_translation_info g_translations[] = {
    { "T-218-DESERIALIZE-CS-X", 0x218, "device",
      "(pState, riid=IID_ID3D12PipelineState, ppv); pState+0x28/+0x30 = native-ISA code part",
      "none: refused with E_NOTIMPL (ppv cleared) so the title's NewBE fallback runs",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll call RVA 0x56D9 (r8=IID_ID3D12PipelineState) + string RVA 0x48140 "
      "'DeserializeComputePipelineStateX FAILED ... falling back to NewBE'; SPEC s0 row 3 (MULTI)",
      DEVICEX_TIER_REFUSE },
    { "T-1F0-COMPUTE-PSO-X", 0x1F0, "device",
      "(pDesc=D3D12_COMPUTE_PIPELINE_STATE_DESC, NumExt=0, pExt=NULL, riid, ppv)",
      "PC slot 11 CreateComputePipelineState(pDesc, riid, ppv); refused when NumExt/pExt non-zero or CS has no DXIL part",
      "OBSERVED XboxBvhBuilder.dll RVA 0xC470..0xC4E1 and amd_fidelityfx_upscaler_xbox.dll RVA 0x57D9..0x5825 "
      "(desc built as rootsig@0, CS{ptr,len}@8, zeros @0x18..0x37; r8=r9=0; [rsp+20]=IID_ID3D12PipelineState; [rsp+28]=ppv); "
      "SPEC s0 row 2 / s1 slot 62 (MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-1F0-DXIL-XBOX-INTRINSICS", 0x1F0, "device",
      "CS bytecode is DXIL that calls Xbox-only intrinsics (xbox.global_load_dword_with_cache, xbox.LaneSwizzle, ...)",
      "STRICT: refused (E_NOTIMPL); PROBE: forwarded to PC slot 11 and logged (PC behaviour undefined)",
      "OBSERVED XboxBvhBuilder.dll: 43 of 52 embedded DXIL containers declare xbox.* functions (dxc -dumpbin, "
      "receipt static/bvh-shader/bvh-dxil-xbox-intrinsics.json); RTX 3060 rejects LeafRehydration (E_OUTOFMEMORY), WARP accepts",
      DEVICEX_TIER_PROBE },
    { "T-260-COMMITTED-X", 0x260, "device",
      "(pHeapProps, HeapFlags, pDesc, InitialState, pClear, riid, ppv) -- 7 args, PC slot-27 shape",
      "PC slot 27 CreateCommittedResource with a 0x38-byte PC desc copy",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll RVA 0x3333..0x33CC (7 args, [rsp+30]=IID_ID3D12Resource); "
      "InitialState is D3D12_RESOURCE_STATES (state switch RVA 0x3253..0x329B yields 0x8C3/0x8/0xC0/0x40/0x80/0x800/0x200); "
      "SPEC s0 row 1 / s1 slot 76 (MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-260-DESC-EXT", 0x260, "device",
      "desc+0x34 dword (FSR4 writes constant 3) and desc+0x38 qword (FSR4 writes 0)",
      "dropped (not part of the PC desc)",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll RVA 0x33BF (mov dword [desc+0x34],3) and 0x339B (qword [desc+0x38]=0); "
      "meaning unknown, not in SPEC (SPEC s3 says the desc is 0x38 bytes, SINGLE) -> ASSUMED droppable",
      DEVICEX_TIER_PROBE },
    { "T-LAYOUT-XBOX-TEXTURE-GPU", 0, "device",
      "desc.Layout >= 0x100 (Xbox layout, e.g. 0x101) on a texture in a GPU-only heap",
      "D3D12_TEXTURE_LAYOUT_UNKNOWN (driver layout); recorded for tools/detile",
      "OBSERVED FSR4 RVA 0x31FA (layout = cond ? 0x101 : desc.Layout), heap type DEFAULT; "
      "DOC https://learn.microsoft.com/windows/win32/api/d3d12/ne-d3d12-d3d12_texture_layout (UNKNOWN = adapter layout) and "
      "https://learn.microsoft.com/windows/win32/api/d3d12/ne-d3d12-d3d12_heap_type (DEFAULT: no CPU access, so the layout is not CPU-visible); "
      "SPEC s0 row 6 (SINGLE, partial MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-LAYOUT-XBOX-BUFFER", 0, "device",
      "desc.Layout >= 0x100 on a buffer",
      "D3D12_TEXTURE_LAYOUT_ROW_MAJOR",
      "DOC https://learn.microsoft.com/windows/win32/api/d3d12/ne-d3d12-d3d12_texture_layout (buffers must be ROW_MAJOR); SPEC s0 row 6 (SINGLE)",
      DEVICEX_TIER_STRICT },
    { "T-LAYOUT-XBOX-TEXTURE-CPU", 0, "device",
      "desc.Layout >= 0x100 on a texture in a CPU-visible or unknown heap",
      "D3D12_TEXTURE_LAYOUT_UNKNOWN; CPU data would need tools/detile",
      "SPEC s0 row 6 (SINGLE); ASSUMED that the title does not read the bytes directly",
      DEVICEX_TIER_PROBE },
    { "T-DESC-FLAGS-XBOX", 0, "device",
      "desc.Flags bits outside the PC set 0x1FF",
      "masked to the PC set",
      "SPEC s3 (SINGLE: OMK keeps the low 8 bits)",
      DEVICEX_TIER_PROBE },
    { "T-DESC-ALIGNMENT", 0, "device",
      "desc.Alignment not in {0, 4K, 64K, 4M}",
      "0",
      "SPEC s0 row 6 (SINGLE: alignment zeroed)",
      DEVICEX_TIER_PROBE },
    { "T-130-FOOTPRINTS-XBOX-LAYOUT", 0x130, "device",
      "GetCopyableFootprints with desc.Layout >= 0x100",
      "PC slot 38 with Layout = UNKNOWN (linear copy footprints)",
      "SPEC s1 slot 38 (MULTI that the slot is PC-shaped; the desc fix is SINGLE); ASSUMED the title fills the buffer per the returned footprint",
      DEVICEX_TIER_PROBE },
    { "T-HEAP-START-RAX", 0x48, "descriptor_heap",
      "GetCPUDescriptorHandleForHeapStart(this) -> handle in RAX (no hidden return pointer)",
      "PC heap slot 9 called with a hidden return pointer; value returned in RAX",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll RVA 0x377C/0x36EF/0x372E (rdx not set, rax used as handle base for device +0x90/+0x98); "
      "15 of 22 heap +0x48 sites set no rdx; the probe-mode crash at RVA 0x377F; SPEC s0 row 5 (MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-HEAP-GPU-START-RAX", 0x50, "descriptor_heap",
      "GetGPUDescriptorHandleForHeapStart(this) -> handle in RAX",
      "PC heap slot 10 called with a hidden return pointer; value returned in RAX",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll RVA 0x5A75/0x6241/0x62C6/0x71FA (no rdx, rax consumed, followed by device +0x78); SPEC s0 row 5 (MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-AGGREGATE-HIDDEN-PTR", 0, "all",
      ">8-byte aggregate returns (heap GetDesc, resource GetDesc, GetResourceAllocationInfo, ...)",
      "unchanged: hidden return pointer in RDX on both sides",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll RVA 0x3432 (resource +0x50 GetDesc with rdx = &buf, then reads buf+0x20 Format); "
      "SPEC s8 (resource GetDesc MULTI, heap/queue GetDesc SINGLE). Exception: device slot 25, see T-0C8-ALLOCINFO-SWAP",
      DEVICEX_TIER_STRICT },
    { "T-158-ADAPTER-LUID", 0x158, "device",
      "GetAdapterLuid(this, pResult) -- hidden result pointer after this (PC convention)",
      "unchanged (forwarded)",
      "SPEC s8 / s2 slot 43 (SINGLE [TUX]); no Xbox caller observed by us. An earlier analogy-only RAX adapter was removed "
      "because the SPEC contradicts it",
      DEVICEX_TIER_STRICT },
    { "T-0C8-ALLOCINFO-SWAP", 0xC8, "device",
      "GetResourceAllocationInfo(pResult /*RCX*/, this /*RDX*/, visibleMask, numDescs, pDescs) -> pResult",
      "PC slot 25 (this, pResult, ...) with the two first arguments swapped; `this` is identified as the live proxy",
      "OBSERVED Psychonauts2-XSX-Shipping.exe RVA 0x2F64C61 and 0x2F7471E (rcx = lea [frame], rdx = device object, "
      "r8 = 0, r9 = count, [rsp+20] = descs; result read through rax); SPEC s8 / s2 slot 25 (MULTI-TB)",
      DEVICEX_TIER_STRICT },
    { "T-0D0-HEAPPROPS-SWAP", 0xD0, "device",
      "GetCustomHeapProperties(pResult /*RCX*/, this /*RDX*/, nodeMask, heapType) -> pResult",
      "PC slot 26 (this, pResult, nodeMask, heapType) with the two leading arguments swapped; "
      "the 24-byte D3D12_HEAP_PROPERTIES is written to the result pointer and that pointer is "
      "returned in RAX",
      "OBSERVED target-title guest RVA 0x2478703..0x247874D (rcx = lea rsp+0xD0, rdx = device object, "
      "r8d = 1, r9d = 1/2/3, three consecutive calls, then call *0xd0(%rax) faults on the "
      "unimplemented slot); SPEC s8 / s2 slot 26 (MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-360-ALLOCINFO2-SWAP", 0x360, "device",
      "GetResourceAllocationInfo2(pResult /*RCX*/, this /*RDX*/, visibleMask, numDescs, pDescs, pInfo1)",
      "PC slot 68 (ID3D12Device8) with the two leading arguments swapped; the 16-byte "
      "D3D12_RESOURCE_ALLOCATION_INFO plus the per-descriptor "
      "D3D12_RESOURCE_ALLOCATION_INFO1 array go to the caller's buffers, and a device without "
      "slot 68 is answered one descriptor at a time from slot 25",
      "SPEC s2 (Xbox device slots 44+ diverge from PC, so +0x360 is not PC slot 108); the "
      "pResult/this swap follows the OBSERVED slot-25 shape (T-0C8-ALLOCINFO-SWAP), ASSUMED "
      "for this slot until a caller is measured",
      DEVICEX_TIER_PROBE },
    { "T-118-EXECUTE-X", 0x118, "command_queue",
      "ExecuteCommandListsX(count, lists, type) with the console DMA submission type 16",
      "PC queue slot 10 ExecuteCommandLists with every list unwrapped; type 16 is the DMA "
      "(copy) submission, which PC D3D12 submits as D3D12_COMMAND_LIST_TYPE_COPY (3)",
      "SPEC s3.2 (the Xbox queue slots above 30 are unmeasured, so the submission stays the PC "
      "slot-10 path); the type 16 -> COPY 3 mapping is SINGLE-source (XCL) and is only logged, "
      "the type field is never dereferenced",
      DEVICEX_TIER_STRICT },
    { "T-1B8-PSO-CLONE", 0x1B8, "device",
      "CreatePipelineStateCloneX(pParent, riid, ppv)",
      "the parent pipeline state is returned with a new reference, so the clone never recompiles",
      "SPEC s6 (the console clone shares the parent's compiled state); the argument shape is "
      "guarded (riid must be an ID3D12PipelineState IID and ppv must be writable), so any other "
      "shape refuses with E_INVALIDARG instead of writing through an argument",
      DEVICEX_TIER_STRICT },
    { "T-1C8-DESERIALIZE-GS-X", 0x1C8, "device",
      "DeserializeGraphicsPipelineStateX(pDesc, riid, ppv); the 0x108-byte descriptor carries "
      "{pCode, codeSize} at +0x28 (PS), +0x48 (VS), +0x68 (NGG) and +0xe8 (FETCH)",
      "every shader part is hashed and looked up in the translated-DXIL cache first; the "
      "serialized state around them is not parsed, so the call refuses with E_NOTIMPL (ppv "
      "cleared) and the title's fallback runs",
      "SPEC s6 (console-only deserialize slot; the same disposition as the measured "
      "+0x218 DeserializeComputePipelineStateX); the cache lookup is the same "
      "fnv1a64{pCode, codeSize} key the PSO capture path uses",
      DEVICEX_TIER_REFUSE },
    { "T-ROOTSIG-XBOX-FLAGS", 0x80, "device",
      "root-signature flags 0x01000000 / 0x02000000 / 0x80000000 (Xbox-only)",
      "STRICT: refused (E_INVALIDARG); PROBE: masked on a copy",
      "OBSERVED XboxBvhBuilder.dll RVA 0xC30E (or dword [desc+0x28], 0x3000000 before D3D12SerializeVersionedRootSignature); "
      "SPEC s0 row 5 (values MULTI; names/semantics SINGLE [OMK]: FORCE_MEMORY_BASED_ABI, compute-2 spill area, "
      "driver-discarded) -- semantics not verified by multiple sources, so not proven safe to drop in STRICT",
      DEVICEX_TIER_PROBE },
    { "T-XBOX-SLOTS-44PLUS", 0x160, "device",
      "device slots 44+ other than 62/67/76 (Xbox layout diverges from PC Device1+)",
      "refused with E_NOTIMPL (Xbox-ABI mode)",
      "SPEC s1 (slot 44+ diverge; rows SINGLE/MULTI); OBSERVED: FSR4/BVH call only +0x1F0/+0x218/+0x260 above +0x158",
      DEVICEX_TIER_REFUSE },
    { "T-CHILD-UNKNOWN-SLOTS", 0, "child",
      "child slot beyond the PC interface of the object",
      "refused with E_NOTIMPL and logged",
      "design rule; SPEC s6 (queue PresentX at slot 30, SINGLE) is one such slot",
      DEVICEX_TIER_REFUSE },
    { "T-WRAP-COM", 0, "all",
      "Xbox caller receives a devicex COM wrapper for every created child object",
      "the wrapper is the guest pointer; PC slots are forwarding thunks, translated slots "
      "are handlers, slots past the PC interface refuse; a bidirectional registry maps "
      "guest <-> PC",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll RVA 0x377C/0x5A75 (heap slots 9/10 with no "
      "hidden pointer) and the FSR4 probe AV in D3D12Core when a PC heap is handed to console "
      "code; SPEC s5.1 (the console list object is wider than its vtable, so the object pointer "
      "cannot be the PC object)",
      DEVICEX_TIER_STRICT },
    { "T-LIST-XBOX-SLOTS", 0x100, "command_list",
      "Xbox 28-31 = PC 52-55 (BeginQuery, EndQuery, ResolveQueryData, SetPredication); "
      "Xbox 32-55 = PC 28-51",
      "dispatch by guest slot, forward to the PC slot",
      "SPEC s5.2 (slot map; OMK/XCL/TUX/SCX agree, MULTI); the query methods are at the wrong "
      "index for a PC device, so a plain forward records the wrong command",
      DEVICEX_TIER_STRICT },
    { "T-LIST-XBOX-SLOTS-56", 0x1C0, "command_list",
      "Xbox 56-59 (SetMarker, BeginEvent, EndEvent, ExecuteIndirect)",
      "PROBE: forwarded to PC 56-59; STRICT: refused",
      "SPEC s5.3: the GTA-VI-era layout may have shifted these by +2 (SPEC confidence), so the "
      "position is not proven for our target",
      DEVICEX_TIER_PROBE },
    { "T-160-PLACED-X", 0x160, "device",
      "CreatePlacedResourceX(pDesc, va, ...): a buffer placed at the title's GPU VA "
      "(XMem graphics memory; console GPU VA == CPU VA)",
      "resolve the VA through gdkhost_xmem_gpu_resolve, return a wrapper over the backing "
      "resource with the allocation offset recorded; a texture gets a committed DEFAULT "
      "shadow detiled by tools/texture-boot (0x105 SW_4KB_S and the other modelled modes)",
      "SPEC s2 slot 44 / s4.3 (MULTI-TB: OMK, TUX heap::place_virtual, XCL HANDOFF:568-572); "
      "gdkhost_xmem_gpu_resolve is the gdk-host D3D-layer translation (gdk-host README)",
      DEVICEX_TIER_STRICT },
    { "T-XMEM-STAGING-FLUSH", 0, "command_queue",
      "CPU writes into an XMem graphics allocation whose host backing is a staging mirror",
      "gdkhost_xmem_gpu_flush before ExecuteCommandLists (and before PresentX), copying only "
      "the GetWriteWatch dirty-page ranges when the span was allocated with MEM_WRITE_WATCH "
      "and the whole allocation otherwise; skipped when CPU-visible (ReBAR) or UMA",
      "DOC gdk-host README 'What GPU-readable means on the host' (staging backend needs "
      "flush/refresh); the observed RTX 3060 is discrete, so a flush is required",
      DEVICEX_TIER_STRICT },
    { "T-180-CREATE-QUEUE-X", 0x180, "device",
      "CreateCommandQueueX(pDescX, riid, ppv): 16-byte desc, dword 0 = Type",
      "PC slot 8 with Type copied and the remaining fields defaulted",
      "SPEC s2 slot 48 / s3.1 (MULTI that the slot exists; the field order of dwords 1..3 is "
      "disputed, so only Type is used)",
      DEVICEX_TIER_STRICT },
    { "T-248-CREATELIST-X", 0x248, "device",
      "CreateCommandListX(pDesc /*16 B*/, pAllocator, pInitialState, riid, ppCommandList): "
      "desc dword 0 = D3D12_COMMAND_LIST_TYPE, dwords 1/2 console-only, dword 3 zero",
      "PC slot 12 CreateCommandList(nodeMask 0, type, allocator, initialState, riid, ppv) with "
      "the allocator and the initial state unwrapped; the list is wrapped as KIND_LIST even "
      "when the IID is the Xbox one, and the measured Xbox list IID is created as the base PC "
      "list because the PC device cannot answer a console IID",
      "OBSERVED target-title guest RVA 0x2478B35..0x2478B7C (rcx = device, rdx = lea rsp+0xD0 holding "
      ".rdata 0x14615C190 = {0, 2, 1, 0}, r8 = the allocator from slot 9, r9 = 0, "
      "[rsp+0x20] = riid 0x1461E0668, [rsp+0x28] = ppCommandList; test eax,eax / jns / int3) "
      "and the measured IID C3827890-4024-474C-98CF-645B51DC4874; dword 0 is the list type "
      "because the allocator was created with type 0 (DIRECT) and D3D12 requires the list type "
      "to match its allocator",
      DEVICEX_TIER_STRICT },
    { "T-1E0-GRAPHICS-PSO-X", 0x1E0, "device",
      "CreateGraphicsPipelineStateX(pDesc, NumExtensions, pExtensions, riid, ppv)",
      "PC slot 10 when NumExtensions == 0; shader blobs go through the PSO capture/cache path",
      "SPEC s2 slot 60 (MULTI-TB: TUX device/graphics.rs, OMK, XCL)",
      DEVICEX_TIER_STRICT },
    { "T-PSO-CAPTURE", 0, "device",
      "every PSO whose shader blob is not PC-consumable (no DXIL/SHEX/SHDR part, or DXIL that "
      "calls xbox.* intrinsics)",
      "hash the blob, look up the translated-DXIL cache, substitute on a hit; on a miss dump "
      "root signature + PSO desc + raw blob + caller RVA and refuse (E_NOTIMPL) so the title's "
      "fallback runs",
      "OBSERVED amd_fidelityfx_upscaler_xbox.dll (DXBC with ACCC and no DXIL) and "
      "XboxBvhBuilder.dll (43 of 52 containers declare xbox.* intrinsics, dxc -dumpbin); "
      "SPEC s6.3",
      DEVICEX_TIER_STRICT },
    { "T-PSO-DIAG-FALLBACK", 0, "device",
      "a PSO cache miss with DEVICEX_FLAG_DIAG_FALLBACK_SHADER set",
      "substitute the authored diagnostic compute shader, mark the PSO and every frame it "
      "produces as diagnostic (never counted as rendered)",
      "ASSUMED: a debugging aid only; the shader is self-authored "
      "(tests/shaders/diag.hlsl) and is never the title's shader",
      DEVICEX_TIER_PROBE },
    { "T-2B0-PSO-STREAM", 0x2B0, "device",
      "CreatePipelineState(stream): Xbox AS/MS tags are 23/24 and the Xbox stencil extension is "
      "tag 26",
      "STRICT: refuse tags 23/24 (they collide with PC subobjects); lower tag 26 to PC "
      "DEPTH_STENCIL1 (tag 21) and remove a duplicate DEPTH_STENCIL (tag 11); shader blobs go "
      "through the PSO capture/cache path",
      "SPEC s6.4 (SINGLE source TUX for the tag values; the slot is MULTI-TB)",
      DEVICEX_TIER_PROBE },
    { "T-QUEUE-SIGNAL-X", 23 * 8, "command_queue",
      "SignalX(pFence, value, flags); flags 0 and 0x08000000 observed",
      "PC queue slot 14 Signal",
      "SPEC s3 slot 23 (MULTI-TB: TUX commands.rs:964-974, OMK present.rs:601)",
      DEVICEX_TIER_STRICT },
    { "T-QUEUE-WAIT-X", 15 * 8, "command_queue",
      "WaitX(pFence, value[, flags])",
      "PC queue slot 15 Wait; the Xbox slot is unmeasured, so only the PC shape is accepted",
      "SPEC s3: queue slots 19-22 and 24-29 are unknown, so no Xbox WaitX slot is assumed",
      DEVICEX_TIER_PROBE },
    { "T-PRESENTX", 30 * 8, "command_queue",
      "PresentX(planeCount, pPlanes, pParams); plane = {token @0, ResourceCount @8, "
      "ppResources @0x10} (72 bytes)",
      "presentx-bridge pxb_present_planes with the PC resource, its tracked state, the token, "
      "the D3D12_RECT source view and the normalised D3D12XBOX_VIEW_RECT destination; blank "
      "presents map to a 0-plane present",
      "SPEC s7.2 (MULTI: TUX commands.rs:976-1000, XCL HANDOFF:545, WBN names); presentx-bridge "
      "README step 2 assigns this decoding to the proxy",
      DEVICEX_TIER_STRICT },
    { "T-270-FRAME-INTERVAL", 0x270, "device",
      "SetFrameIntervalX(pOutput, intervalMicroseconds, period, flags)",
      "presentx-bridge pxb_set_frame_interval; the output's adapter LUID is verified",
      "SPEC s7.1 (MULTI; SCX observed (output, 16667, 2, 0)); presentx-bridge README step 4",
      DEVICEX_TIER_STRICT },
    { "T-278-SCHEDULE-FRAME-EVENT", 0x278, "device",
      "ScheduleFrameEventX(event, offsetMicroseconds, pSignals, flags); event 0 = origin",
      "presentx-bridge pxb_schedule_frame_event for event 0; flags 1 (unschedule) turns pacing "
      "off; event 2 (display flip) keeps the title's HANDLE list and PresentX signals it after "
      "the bridge presents, so a WaitForSingleObject on the flip object returns",
      "SPEC s7.1 (MULTI: SCX, TUX, XCL, WBN); presentx-bridge README step 4",
      DEVICEX_TIER_STRICT },
    { "T-ALLOC-OOM-CALLBACK", 0x48, "command_allocator",
      "SetOutOfMemoryCallback(pCallback, pContext) on Xbox ID3D12CommandAllocator "
      "slot 9 (+0x48); RAGE calls it once per allocator, 1,280+ times at boot",
      "recorded per allocator and returned S_OK; never forwarded (PC slot 9 is "
      "ID3D12CommandAllocator1::SetBackgroundProcessingMode, a different method) and "
      "never invoked (the PC device reports OOM through E_OUTOFMEMORY)",
      "OBSERVED console title Series X Enhanced boot: allocator slot +0x48 called ~1,280 times "
      "during allocator-pool init; the (callback, context) shape is SINGLE-source and the "
      "handler only records it and returns S_OK, so a different shape cannot corrupt "
      "anything (nothing is dereferenced or invoked)",
      DEVICEX_TIER_STRICT },
    { "T-LIST-QI", 0, "command_list",
      "QueryInterface for ID3D12GraphicsCommandList1..6 (and the host-registered Xbox "
      "list IID) on a list the proxy returned",
      "answered with the same devicex wrapper when the wrapped PC object supports that "
      "level (the wrapper covers the Xbox list extension block); an unknown IID falls "
      "through to the PC object and fails closed; the Xbox DMA-list IID is refused "
      "because its slot map differs",
      "OBSERVED console title Series X Enhanced boot: RAGE queries CommandList1..6; SPEC s5.2 "
      "(Xbox list slot map) and s1 (IID_ID3D12XboxDmaCommandList = "
      "30bc77b9-8379-4b25-95de-b8588c42275d, MULTI)",
      DEVICEX_TIER_STRICT },
    { "T-280-WAIT-FRAME-EVENT", 0x280, "device",
      "WaitFrameEventX(event, timeoutMs, pAncillary, flags, pToken)",
      "presentx-bridge pxb_wait_frame_event; PXB_S_TIMEOUT maps to S_FALSE with token 0",
      "SPEC s7.1 (MULTI: SCX observed (0, INFINITE, NULL, 0, &tok)); presentx-bridge README step 4",
      DEVICEX_TIER_STRICT },
    { "T-288-GET-FRAME-STATISTICS", 0x288, "device",
      "GetFrameStatisticsX(token, kinds, pCount in/out, pRecords)",
      "0x38-byte records built from presentx-bridge pxb_get_frame_statistics; token 0 is "
      "E_INVALIDARG, an unknown token is S_FALSE, bits outside 0x00111103 are E_INVALIDARG, "
      "and the GPU-duration kind is partial (S_FALSE)",
      "SPEC s7.1 (MULTI-TB: TUX frame_events.rs:276-345, XCL; record stride 0x38 and kind "
      "values 0/0x100/0x10000/0x10100); the QPCs come from the bridge's last present",
      DEVICEX_TIER_STRICT },
    { "T-QUEUE-EXT-NOOP", 19 * 8, "command_queue",
      "Xbox queue slots 19-22, 24-25 (PIX capture, SuspendX, ResumeX, InsertWaitOnPresentX "
      "family) and 31 (SetHDRToneMapperX); slot 26 is GetDesc",
      "slots 19-22/24-25/31 return S_OK without dereferencing an argument; slot 31 is also the "
      "GetFrameStatisticsX shape, so its in/out record count is zeroed when that pointer is "
      "writable and the record pointer is NULL or readable; slot 26 forwards to the PC GetDesc "
      "at slot 18; slots 27-29 (page mapping) keep refusing",
      "xvalkyrie-src src/runtime/modules/d3d12x/device.cpp queue_vtable_of (S_OK no-op for "
      "18/19/20/21/22/24/25, queue_get_desc at 26, PresentX at 30, SetHDRToneMapperX at 31); "
      "SPEC s3 says 19-22/24-29 are unknown and OMK warns the PC runtime calls its own slots "
      "19-24 on the real queue",
      DEVICEX_TIER_STRICT },
    { "T-SAFE-FEATURES", 13 * 8, "device",
      "CheckFeatureSupport(D3D12_OPTIONS5/6/7) with DEVICEX_SAFE_FEATURES=1",
      "query the real device, then overwrite RaytracingTier / VariableShadingRateTier / "
      "MeshShaderTier with NOT_SUPPORTED; every other feature query is forwarded unchanged",
      "DOC d3d12.h D3D12_FEATURE_DATA_D3D12_OPTIONS5/6/7 tier fields; opt-in so a caller that "
      "sets no flag keeps the device's own answer",
      DEVICEX_TIER_STRICT },
};

/* ---- small helpers ------------------------------------------------------ */

static int guid_equal(const GUID* a, const GUID* b)
{
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static int is_device_family_iid(const GUID* iid)
{
    size_t i;
    for (i = 0; devicex_device_family_iids[i] != NULL; i++) {
        if (guid_equal(iid, devicex_device_family_iids[i])) return 1;
    }
    return 0;
}

static void guid_to_text(const GUID* guid, char* out, size_t out_size)
{
    if (!out || out_size < 40) return;
    snprintf(out, out_size,
             "%08lx-%04x-%04x-%02x%02x-%02x%02x%02x%02x%02x%02x",
             (unsigned long)guid->Data1, (unsigned)guid->Data2,
             (unsigned)guid->Data3,
             guid->Data4[0], guid->Data4[1],
             guid->Data4[2], guid->Data4[3], guid->Data4[4],
             guid->Data4[5], guid->Data4[6], guid->Data4[7]);
}

#if defined(GDKHOST_BUILD_DLL)
extern uint64_t __cdecl gdkhost_xmem_unmap_generation(void);
extern int __cdecl gdkhost_xmem_map_alias(uint64_t to_va, uint64_t from_va,
                                          uint64_t len, int repeat_first);
#endif

typedef struct rr_cache_entry {
    uintptr_t base;
    uintptr_t end;
} rr_cache_entry;

static SRWLOCK g_rr_lock = SRWLOCK_INIT;
static rr_cache_entry g_rr_cache[64];
static uint32_t g_rr_next = 0u;
#if defined(GDKHOST_BUILD_DLL)
static uint64_t g_rr_gen = 0ull;
#endif

static void range_readable_invalidate(void)
{
    AcquireSRWLockExclusive(&g_rr_lock);
    memset(g_rr_cache, 0, sizeof(g_rr_cache));
    g_rr_next = 0u;
#if defined(GDKHOST_BUILD_DLL)
    g_rr_gen = gdkhost_xmem_unmap_generation();
#endif
    ReleaseSRWLockExclusive(&g_rr_lock);
}

static int range_readable(const void* pointer, size_t size)
{
    uintptr_t start;
    uintptr_t current;
    uintptr_t end;
    uint32_t i;
    if (!pointer || size == 0) return 0;
    start = (uintptr_t)pointer;
    current = start;
    end = current + size;
    if (end < current) return 0;
#if defined(GDKHOST_BUILD_DLL)
    {
        uint64_t gen = gdkhost_xmem_unmap_generation();
        if (gen != g_rr_gen) {
            AcquireSRWLockExclusive(&g_rr_lock);
            if (gen != g_rr_gen) {
                memset(g_rr_cache, 0, sizeof(g_rr_cache));
                g_rr_next = 0u;
                g_rr_gen = gen;
            }
            ReleaseSRWLockExclusive(&g_rr_lock);
        }
    }
#endif
    AcquireSRWLockShared(&g_rr_lock);
    for (i = 0u; i < 64u; i++) {
        if (g_rr_cache[i].end && start >= g_rr_cache[i].base && end <= g_rr_cache[i].end) {
            ReleaseSRWLockShared(&g_rr_lock);
            return 1;
        }
    }
    ReleaseSRWLockShared(&g_rr_lock);
    while (current < end) {
        MEMORY_BASIC_INFORMATION info;
        uintptr_t region_base;
        uintptr_t region_end;
        DWORD protect;
        if (VirtualQuery((LPCVOID)current, &info, sizeof(info)) == 0) return 0;
        if (info.State != MEM_COMMIT) return 0;
        protect = info.Protect;
        if (protect & (PAGE_NOACCESS | PAGE_GUARD)) return 0;
        if (!(protect & (PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY |
                         PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE |
                         PAGE_EXECUTE_WRITECOPY))) return 0;
        region_base = (uintptr_t)info.BaseAddress;
        region_end = region_base + info.RegionSize;
        if (region_end <= current) return 0;
        if (region_base <= start && end <= region_end) {
            AcquireSRWLockExclusive(&g_rr_lock);
            g_rr_cache[g_rr_next & 63u].base = region_base;
            g_rr_cache[g_rr_next & 63u].end = region_end;
            g_rr_next++;
            ReleaseSRWLockExclusive(&g_rr_lock);
        }
        current = region_end;
    }
    return 1;
}

static int range_writable(const void* pointer, size_t size)
{
    uintptr_t current;
    uintptr_t end;
    if (!pointer || size == 0) return 0;
    current = (uintptr_t)pointer;
    end = current + size;
    if (end < current) return 0;
    while (current < end) {
        MEMORY_BASIC_INFORMATION info;
        uintptr_t region_end;
        DWORD protect;
        if (VirtualQuery((LPCVOID)current, &info, sizeof(info)) == 0) return 0;
        if (info.State != MEM_COMMIT) return 0;
        protect = info.Protect;
        if (protect & (PAGE_NOACCESS | PAGE_GUARD)) return 0;
        if (!(protect & (PAGE_READWRITE | PAGE_WRITECOPY |
                         PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY))) return 0;
        region_end = (uintptr_t)info.BaseAddress + info.RegionSize;
        if (region_end <= current) return 0;
        current = region_end;
    }
    return 1;
}

static void caller_location(void* return_address, char* module, size_t module_size,
                            uint64_t* rva, uint64_t* absolute)
{
    HMODULE handle = NULL;
    if (absolute) *absolute = (uint64_t)(uintptr_t)return_address;
    if (rva) *rva = 0;
    if (!module || module_size == 0) return;
    module[0] = '\0';
    if (GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                           GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                           (LPCWSTR)return_address, &handle) && handle) {
        wchar_t path[MAX_PATH];
        DWORD length = GetModuleFileNameW(handle, path, MAX_PATH);
        if (length) {
            wchar_t* base = wcsrchr(path, L'\\');
            base = base ? base + 1 : path;
            WideCharToMultiByte(CP_UTF8, 0, base, -1, module,
                                (int)module_size, NULL, NULL);
        }
        if (rva) *rva = (uint64_t)((uintptr_t)return_address - (uintptr_t)handle);
    }
}

static uint64_t fnv1a64(const void* data, size_t size)
{
    const unsigned char* bytes = (const unsigned char*)data;
    uint64_t hash = 1469598103934665603ULL;
    size_t i;
    for (i = 0; i < size; i++) {
        hash ^= bytes[i];
        hash *= 1099511628211ULL;
    }
    return hash;
}

/* ====================================================================== */
/* runtime trace (tools/runtime-trace)                                    */
/* ====================================================================== */
/* `--trace <path>` in guest-loader sets RUNTIME_TRACE_PATH before this DLL is
 * loaded.  The proxy opens the same path with RT_FLAG_APPEND so its events
 * land beside the loader's in one trace.jsonl.  Nothing here allocates on the
 * crash path: the writer in runtime_trace.c does one WriteFile per line.
 *
 * Crash flush: the loader owns the process-wide VEH/UEF and calls rt_flush()
 * from both, which flushes the whole file (FlushFileBuffers is per-file, not
 * per-handle).  The proxy additionally flushes on device-removed, on a
 * PresentX/ExecuteCommandLists failure and every 32 events, and on destroy. */
#if defined(DEVICEX_HAVE_RUNTIME_TRACE)
static void log_event(struct devicex_proxy* self, uint32_t slot_offset, HRESULT hr,
                      void* return_address, const GUID* iid, const char* format, ...);
static void trace_emit(struct devicex_proxy* self, const char* event,
                       uint64_t caller_address, const char* fmt, ...);

static void trace_open(struct devicex_proxy* self)
{
    rt_config config;
    char path[MAX_PATH];
    const char* names[3];
    HRESULT hr;
    DWORD n = 0;
    uint32_t i;

    if (!self || self->trace) return;
    /* GetEnvironmentVariableA, not getenv: the CRT snapshots the environment
     * at startup, and the loader (and the acceptance binary) set
     * RUNTIME_TRACE_PATH after that. */
    names[0] = "RUNTIME_TRACE_PATH";
    names[1] = "PSOX_TRACE_PATH";
    names[2] = "RT_TRACE_PATH";
    path[0] = '\0';
    for (i = 0; i < 3 && !path[0]; i++) {
        n = GetEnvironmentVariableA(names[i], path, (DWORD)sizeof(path));
        if (n == 0 || n >= (DWORD)sizeof(path)) path[0] = '\0';
    }
    if (!path[0]) return;
    memset(&config, 0, sizeof(config));
    config.struct_size = sizeof(config);
    config.path = path;
    config.default_layer = "devicex-proxy";
    config.flags = RT_FLAG_APPEND;
    config.flush_interval_ms = 0;   /* no worker thread inside a DLL */
    hr = rt_create(&config, &self->trace);
    if (FAILED(hr) || !self->trace) {
        self->trace = NULL;
        log_event(self, 0, hr, NULL, NULL,
                  "runtime trace could not be opened (%s), HRESULT 0x%08lX",
                  path, (unsigned long)hr);
        return;
    }
    snprintf(self->trace_path, sizeof(self->trace_path), "%s", path);
    trace_emit(self, "proxy.create", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
               "flags=0x%X slots=%u uma=%d dump_dir=%s trace=%s",
               self->flags, self->real_slots, self->is_uma,
               self->dump_dir[0] ? self->dump_dir : "(none)", self->trace_path);
}

static void trace_flush(struct devicex_proxy* self)
{
    if (self && self->trace) rt_flush(self->trace);
}

/* Emit one event.  caller_address == 0 means "unknown" (no module/rva). */
static void trace_emit(struct devicex_proxy* self, const char* event,
                       uint64_t caller_address, const char* fmt, ...)
{
    char detail[RT_DETAIL_MAX];
    va_list args;
    if (!self || !self->trace || !event) return;
    detail[0] = '\0';
    if (fmt) {
        va_start(args, fmt);
        vsnprintf(detail, sizeof(detail), fmt, args);
        va_end(args);
    }
    rt_event_at(self->trace, "devicex-proxy", event, caller_address, detail);
    /* Flush in small batches so a kill -9 / watchdog kill still leaves the
     * events that explain the run. */
    if ((InterlockedIncrement(&self->trace_events) & 31) == 0) trace_flush(self);
}

static void trace_close(struct devicex_proxy* self)
{
    if (!self || !self->trace) return;
    rt_flush(self->trace);
    rt_destroy(self->trace);
    self->trace = NULL;
}
#else  /* !DEVICEX_HAVE_RUNTIME_TRACE: built without tools/runtime-trace */
static void trace_open(struct devicex_proxy* self) { (void)self; }
static void trace_flush(struct devicex_proxy* self) { (void)self; }
static void trace_close(struct devicex_proxy* self) { (void)self; }
static void trace_emit(struct devicex_proxy* self, const char* event,
                       uint64_t caller_address, const char* fmt, ...)
{
    (void)self;
    (void)event;
    (void)caller_address;
    (void)fmt;
}
#endif /* DEVICEX_HAVE_RUNTIME_TRACE */

/* DXGI_ERROR_DEVICE_REMOVED: not pulled in from dxgi.h because this file is
 * also compiled where only d3d12.h is available. */
#ifndef DEVICEX_DXGI_ERROR_DEVICE_REMOVED
#define DEVICEX_DXGI_ERROR_DEVICE_REMOVED ((HRESULT)0x887A0005L)
#endif
#ifndef DEVICEX_DXGI_ERROR_DEVICE_RESET
#define DEVICEX_DXGI_ERROR_DEVICE_RESET ((HRESULT)0x887A0007L)
#endif

static int is_device_lost(HRESULT hr)
{
    return hr == DEVICEX_DXGI_ERROR_DEVICE_REMOVED ||
           hr == DEVICEX_DXGI_ERROR_DEVICE_RESET;
}

/* One device-removed line, emitted wherever the removal is first observed. */
static void trace_device_removed(struct devicex_proxy* self, uint32_t slot_offset,
                                 HRESULT hr, uint64_t caller_address,
                                 const char* what)
{
    trace_emit(self, "device.removed", caller_address,
               "slot=+0x%X hr=0x%08lX at=%s", slot_offset,
               (unsigned long)hr, what ? what : "?");
    trace_flush(self);
}

static void proxy_log(struct devicex_proxy* proxy,
                      const devicex_log_entry* entry,
                      const char* line)
{
    if (!proxy) return;
    AcquireSRWLockExclusive(&proxy->lock);
    if (proxy->log_count < proxy->log_limit) {
        proxy->logs[proxy->log_count++] = *entry;
    } else {
        proxy->log_dropped++;
    }
    ReleaseSRWLockExclusive(&proxy->lock);
    if (proxy->sink) proxy->sink(proxy->sink_context, line);
    if (proxy->flags & DEVICEX_FLAG_LOG_STDERR) fprintf(stderr, "%s\n", line);
    /* Every refusal and translation the proxy makes passes through here, so
     * this is the single place slot refusals are traced. */
    {
        const char* event = "slot.translate";
        if (FAILED(entry->hr) || strstr(entry->message, "refus") != NULL ||
            strstr(entry->message, "Refus") != NULL ||
            strstr(entry->message, "rejected") != NULL) {
            event = "slot.refuse";
        }
        trace_emit(proxy, event,
                   entry->absolute_address
                       ? (uint64_t)(uintptr_t)entry->absolute_address : 0,
                   "slot=+0x%X hr=0x%08lX module=%s %s",
                   entry->slot_offset, (unsigned long)entry->hr,
                   entry->module[0] ? entry->module : "?", entry->message);
        if (is_device_lost(entry->hr)) {
            trace_device_removed(proxy, entry->slot_offset, entry->hr,
                                 entry->absolute_address
                                     ? (uint64_t)(uintptr_t)entry->absolute_address : 0,
                                 "log_event");
        }
    }
}

static int is_probe(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_PROBE) != 0;
}

static int is_xbox(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_XBOX_ABI) != 0;
}

/* Version 3.2 integration gates (all opt-in). */
static int desc_shadow_on(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_DESC_SHADOW) != 0;
}

static int dxgi_facade_on(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_DXGI_FACADE) != 0;
}

static int cpu_upload_on(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_CPU_UPLOAD) != 0;
}

static int tiled_textures_on(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_TILED_TEXTURES) != 0 &&
           (self->flags & DEVICEX_FLAG_CPU_UPLOAD) != 0;
}

/* One log line for a translation / refusal event. */
static void log_event(struct devicex_proxy* self, uint32_t slot_offset, HRESULT hr,
                      void* return_address, const GUID* iid, const char* format, ...)
{
    devicex_log_entry entry;
    char line[512];
    va_list args;
    if (!self) return;
    memset(&entry, 0, sizeof(entry));
    entry.struct_size = sizeof(entry);
    entry.version = DEVICEX_LOG_VERSION;
    entry.slot_offset = slot_offset;
    entry.hr = hr;
    caller_location(return_address, entry.module, sizeof(entry.module),
                    &entry.return_address, &entry.absolute_address);
    if (iid && range_readable(iid, sizeof(GUID))) {
        guid_to_text(iid, entry.iid, sizeof(entry.iid));
        entry.validation |= DEVICEX_VALID_IID_READABLE;
    }
    va_start(args, format);
    vsnprintf(entry.message, sizeof(entry.message), format, args);
    va_end(args);
    snprintf(line, sizeof(line), "devicex: +0x%X %s -> 0x%08lX (caller %s+0x%llX)",
             slot_offset, entry.message, (unsigned long)hr,
             entry.module[0] ? entry.module : "?",
             (unsigned long long)entry.return_address);
    proxy_log(self, &entry, line);
}

static HRESULT refuse(struct devicex_proxy* self, uint32_t slot_offset, HRESULT hr,
                      void* return_address, const GUID* iid, void** out,
                      const char* format, ...)
{
    char message[256];
    va_list args;
    if (out && range_writable(out, sizeof(void*))) *out = NULL;
    va_start(args, format);
    vsnprintf(message, sizeof(message), format, args);
    va_end(args);
    if (self) InterlockedIncrement(&self->refusals);
    log_event(self, slot_offset, hr, return_address, iid, "%s", message);
    return hr;
}

static const char* tier_tag(int probe_needed)
{
    return probe_needed ? "probe" : "strict";
}

/* ====================================================================== */
/* version 3: MD5 / DXBC checksum                                         */
/* ====================================================================== */

/* MD5, written from the public algorithm description (RFC 1321).  Used for
 * the DXBC container checksum: a DXBC blob stores the MD5 of itself, with the
 * 16 checksum bytes at +4 zeroed, at +4.  Patching the RTS0 flags invalidates
 * that checksum, so the proxy rewrites it. */
typedef struct md5_ctx {
    uint32_t h[4];
    uint64_t length;
    unsigned char block[64];
    uint32_t used;
} md5_ctx;

static uint32_t md5_rotl(uint32_t value, uint32_t shift)
{
    return (value << shift) | (value >> (32u - shift));
}

static void md5_init(md5_ctx* ctx)
{
    ctx->h[0] = 0x67452301u;
    ctx->h[1] = 0xefcdab89u;
    ctx->h[2] = 0x98badcfeu;
    ctx->h[3] = 0x10325476u;
    ctx->length = 0;
    ctx->used = 0;
    memset(ctx->block, 0, sizeof(ctx->block));
}

static void md5_block(md5_ctx* ctx, const unsigned char* p)
{
    static const uint32_t k[64] = {
        0xd76aa478u, 0xe8c7b756u, 0x242070dbu, 0xc1bdceeeu,
        0xf57c0fafu, 0x4787c62au, 0xa8304613u, 0xfd469501u,
        0x698098d8u, 0x8b44f7afu, 0xffff5bb1u, 0x895cd7beu,
        0x6b901122u, 0xfd987193u, 0xa679438eu, 0x49b40821u,
        0xf61e2562u, 0xc040b340u, 0x265e5a51u, 0xe9b6c7aau,
        0xd62f105du, 0x02441453u, 0xd8a1e681u, 0xe7d3fbc8u,
        0x21e1cde6u, 0xc33707d6u, 0xf4d50d87u, 0x455a14edu,
        0xa9e3e905u, 0xfcefa3f8u, 0x676f02d9u, 0x8d2a4c8au,
        0xfffa3942u, 0x8771f681u, 0x6d9d6122u, 0xfde5380cu,
        0xa4beea44u, 0x4bdecfa9u, 0xf6bb4b60u, 0xbebfbc70u,
        0x289b7ec6u, 0xeaa127fau, 0xd4ef3085u, 0x04881d05u,
        0xd9d4d039u, 0xe6db99e5u, 0x1fa27cf8u, 0xc4ac5665u,
        0xf4292244u, 0x432aff97u, 0xab9423a7u, 0xfc93a039u,
        0x655b59c3u, 0x8f0ccc92u, 0xffeff47du, 0x85845dd1u,
        0x6fa87e4fu, 0xfe2ce6e0u, 0xa3014314u, 0x4e0811a1u,
        0xf7537e82u, 0xbd3af235u, 0x2ad7d2bbu, 0xeb86d391u
    };
    uint32_t m[16];
    uint32_t a = ctx->h[0], b = ctx->h[1], c = ctx->h[2], d = ctx->h[3];
    uint32_t i;
    for (i = 0; i < 16; i++) {
        m[i] = (uint32_t)p[i * 4] | ((uint32_t)p[i * 4 + 1] << 8) |
               ((uint32_t)p[i * 4 + 2] << 16) | ((uint32_t)p[i * 4 + 3] << 24);
    }
    for (i = 0; i < 64; i++) {
        uint32_t f, g, temp;
        if (i < 16) { f = (b & c) | (~b & d); g = i; }
        else if (i < 32) { f = (d & b) | (~d & c); g = (5u * i + 1u) & 15u; }
        else if (i < 48) { f = b ^ c ^ d; g = (3u * i + 5u) & 15u; }
        else { f = c ^ (b | ~d); g = (7u * i) & 15u; }
        temp = d;
        d = c;
        c = b;
        {
            /* RFC 1321 shift schedule: each 16-step round cycles four amounts. */
            static const uint32_t shifts[4][4] = {
                { 7u, 12u, 17u, 22u },
                { 5u,  9u, 14u, 20u },
                { 4u, 11u, 16u, 23u },
                { 6u, 10u, 15u, 21u }
            };
            b = b + md5_rotl(a + f + k[i] + m[g], shifts[i >> 4][i & 3u]);
        }
        a = temp;
    }
    ctx->h[0] += a;
    ctx->h[1] += b;
    ctx->h[2] += c;
    ctx->h[3] += d;
}

static void md5_update(md5_ctx* ctx, const void* data, size_t size)
{
    const unsigned char* p = (const unsigned char*)data;
    ctx->length += (uint64_t)size;
    while (size) {
        uint32_t room = 64u - ctx->used;
        uint32_t take = size < room ? (uint32_t)size : room;
        memcpy(ctx->block + ctx->used, p, take);
        ctx->used += take;
        p += take;
        size -= take;
        if (ctx->used == 64u) {
            md5_block(ctx, ctx->block);
            ctx->used = 0;
        }
    }
}

static void md5_final(md5_ctx* ctx, unsigned char out[16])
{
    uint64_t bits = ctx->length * 8u;
    unsigned char pad = 0x80;
    unsigned char zero = 0;
    unsigned char length_bytes[8];
    uint32_t i;
    md5_update(ctx, &pad, 1);
    while (ctx->used != 56u) md5_update(ctx, &zero, 1);
    for (i = 0; i < 8; i++) length_bytes[i] = (unsigned char)(bits >> (8u * i));
    md5_update(ctx, length_bytes, 8);
    for (i = 0; i < 4; i++) {
        out[i * 4] = (unsigned char)(ctx->h[i]);
        out[i * 4 + 1] = (unsigned char)(ctx->h[i] >> 8);
        out[i * 4 + 2] = (unsigned char)(ctx->h[i] >> 16);
        out[i * 4 + 3] = (unsigned char)(ctx->h[i] >> 24);
    }
}

void DEVICEX_CALL devicex_md5(const void* data, size_t size, uint8_t out[16])
{
    md5_ctx ctx;
    if (!out) return;
    memset(out, 0, 16);
    if (!data && size) return;
    md5_init(&ctx);
    if (size) md5_update(&ctx, data, size);
    md5_final(&ctx, out);
}

/* The DXBC checksum is the MD5 of the whole container with bytes 4..20 zeroed. */
static int dxbc_checksum(const void* container, size_t size, unsigned char out[16])
{
    unsigned char* copy;
    int ok = 0;
    if (!container || size < 20 || size > (size_t)0x1000000u) return 0;
    if (memcmp(container, "DXBC", 4) != 0) return 0;
    if (!range_readable(container, size)) return 0;
    copy = (unsigned char*)malloc(size);
    if (!copy) return 0;
    memcpy(copy, container, size);
    memset(copy + 4, 0, 16);
    devicex_md5(copy, size, out);
    free(copy);
    ok = 1;
    return ok;
}

int DEVICEX_CALL devicex_dxbc_md5(const void* container, size_t size, uint8_t out[16])
{
    unsigned char digest[16];
    if (!out) return 0;
    memset(out, 0, 16);
    if (!dxbc_checksum(container, size, digest)) return 0;
    memcpy(out, digest, 16);
    return 1;
}

int DEVICEX_CALL devicex_dxbc_rehash(void* container, size_t size)
{
    unsigned char digest[16];
    if (!container || !range_writable(container, size)) return 0;
    if (!dxbc_checksum(container, size, digest)) return 0;
    memcpy((unsigned char*)container + 4, digest, 16);
    return 1;
}

uint64_t DEVICEX_CALL devicex_shader_hash(const void* data, size_t size)
{
    return fnv1a64(data, size);
}

/* ====================================================================== */
/* version 3: host services (gdk-host XMem GPU registry, presentx-bridge)  */
/* ====================================================================== */

static void host_clear(devicex_host_services* host)
{
    if (!host) return;
    memset(host, 0, sizeof(*host));
    host->struct_size = sizeof(*host);
    host->version = DEVICEX_HOST_VERSION;
}

/* Bind whatever the process already has loaded.  Nothing is loaded unless
 * DEVICEX_AUTOLOAD_HOST=1, so a plain PC caller never gets a surprise
 * LoadLibrary. */
static void host_bind_loaded(devicex_host_services* host)
{
    HMODULE module;
    const char* autoload = getenv("DEVICEX_AUTOLOAD_HOST");
    int may_load = autoload && autoload[0] && autoload[0] != '0';

    host_clear(host);
    module = GetModuleHandleA("gdkhost.dll");
    if (!module) module = GetModuleHandleA("gdkhost_proxy.dll");
    if (!module && may_load) module = LoadLibraryA("gdkhost.dll");
    if (module) {
        host->xmem_resolve = (devicex_xmem_resolve_fn)(void*)GetProcAddress(
            module, "gdkhost_xmem_gpu_resolve");
        host->xmem_flush = (devicex_xmem_flush_fn)(void*)GetProcAddress(
            module, "gdkhost_xmem_gpu_flush");
        host->xmem_refresh = (devicex_xmem_refresh_fn)(void*)GetProcAddress(
            module, "gdkhost_xmem_gpu_refresh");
        host->xmem_set_state = (devicex_xmem_set_state_fn)(void*)GetProcAddress(
            module, "gdkhost_xmem_gpu_set_state");
        if (host->xmem_resolve) host->source = "gdkhost.dll";
    }
    module = GetModuleHandleA("presentx_bridge.dll");
    if (!module && may_load) module = LoadLibraryA("presentx_bridge.dll");
    if (module) {
        host->pxb_create = (devicex_pxb_create_fn)(void*)GetProcAddress(module, "pxb_create");
        host->pxb_destroy = (devicex_pxb_destroy_fn)(void*)GetProcAddress(module, "pxb_destroy");
        host->pxb_present = (devicex_pxb_present_fn)(void*)GetProcAddress(module, "pxb_planes" /* not used */);
        if (!host->pxb_present) host->pxb_present = (devicex_pxb_present_fn)(void*)GetProcAddress(
            module, "pxb_present_planes");
        host->pxb_wait_idle = (devicex_pxb_wait_idle_fn)(void*)GetProcAddress(module, "pxb_wait_idle");
        host->pxb_set_interval = (devicex_pxb_set_interval_fn)(void*)GetProcAddress(
            module, "pxb_set_frame_interval");
        host->pxb_schedule = (devicex_pxb_schedule_fn)(void*)GetProcAddress(
            module, "pxb_schedule_frame_event");
        host->pxb_wait = (devicex_pxb_wait_fn)(void*)GetProcAddress(
            module, "pxb_wait_frame_event");
        host->pxb_stats = (devicex_pxb_stats_fn)(void*)GetProcAddress(
            module, "pxb_get_frame_statistics");
        if (host->pxb_create) host->source = host->source ? "gdkhost.dll+presentx_bridge.dll"
                                                         : "presentx_bridge.dll";
    }
}

/* ====================================================================== */
/* version 3: D3D12 layouts the proxy touches directly                    */
/* ====================================================================== */

/* The proxy does not include d3d12.h: it maps the few records it rewrites. */
typedef struct devicex_barrier {
    uint32_t type;
    uint32_t flags;
    void* p_resource;      /* +0x08 */
    uint64_t u0;           /* +0x10: Subresource | StateBefore, pResourceAfter, Offset */
    uint64_t u1;           /* +0x18: StateAfter, Size */
} devicex_barrier;

#define DX_BARRIER_TRANSITION 0u
#define DX_BARRIER_ALIASING   1u
#define DX_BARRIER_UAV        2u

typedef struct devicex_copy_location {
    void* p_resource;      /* +0x00 */
    uint32_t type;         /* +0x08: 0 = footprint, 1 = subresource index */
    uint32_t pad;
    unsigned char rest[0x20];
} devicex_copy_location;   /* sizeof(D3D12_TEXTURE_COPY_LOCATION) == 0x30 */

typedef struct devicex_cpu_handle { size_t ptr; } devicex_cpu_handle;
typedef struct devicex_gpu_handle { uint64_t ptr; } devicex_gpu_handle;

typedef struct devicex_index_view {
    uint64_t buffer_location;
    uint32_t size_in_bytes;
    uint32_t format;
} devicex_index_view;

typedef struct devicex_vertex_view {
    uint64_t buffer_location;
    uint32_t size_in_bytes;
    uint32_t stride_in_bytes;
} devicex_vertex_view;

typedef struct devicex_stream_view {
    uint64_t buffer_location;
    uint64_t size_in_bytes;
    uint64_t filled_size_location;
} devicex_stream_view;

typedef struct devicex_cbv_desc {
    uint64_t buffer_location;
    uint32_t size_in_bytes;
    uint32_t pad;
} devicex_cbv_desc;

typedef struct devicex_srv_desc {
    uint32_t format;
    uint32_t dimension;
    uint32_t component_mapping;
    uint32_t pad;
    uint64_t first_element;     /* buffer view union */
    uint32_t num_elements;
    uint32_t structure_stride;
    uint32_t flags;
    uint32_t pad2;
} devicex_srv_desc;

typedef struct devicex_uav_desc {
    uint32_t format;
    uint32_t dimension;
    uint64_t first_element;
    uint32_t num_elements;
    uint32_t structure_stride;
    uint64_t counter_offset;
    uint32_t flags;
    uint32_t pad;
} devicex_uav_desc;

typedef struct devicex_stream_desc {
    uint64_t size_in_bytes;
    void* p_stream;
} devicex_stream_desc;

#define DX_VIEW_DIMENSION_BUFFER 1u

/* Bytes per element for the DXGI formats a *buffer* view can use (public
 * dxgiformat.h values).  0 = not a buffer format: the caller then refuses
 * rather than guessing. */
static uint32_t dxgi_format_bytes(uint32_t format)
{
    if (format >= 1u && format <= 4u) return 16u;    /* R32G32B32A32_* */
    if (format >= 5u && format <= 8u) return 12u;    /* R32G32B32_* */
    if (format >= 9u && format <= 13u) return 8u;    /* R16G16B16A16_* */
    if (format >= 14u && format <= 18u) return 8u;   /* R32G32_* */
    if (format >= 19u && format <= 22u) return 8u;   /* R32G8X24_* */
    if (format >= 23u && format <= 26u) return 4u;   /* R10G10B10A2_*, R11G11B10 */
    if (format >= 27u && format <= 32u) return 4u;   /* R8G8B8A8_* */
    if (format >= 33u && format <= 38u) return 4u;   /* R16G16_* */
    if (format >= 39u && format <= 43u) return 4u;   /* R32_* */
    if (format >= 44u && format <= 47u) return 4u;   /* R24G8_*, R24_UNORM_X8 */
    if (format >= 48u && format <= 52u) return 2u;   /* R8G8_* */
    if (format >= 53u && format <= 59u) return 1u;   /* R8_*, R1_UNORM */
    if (format >= 60u && format <= 64u) return 1u;   /* R8_* (TYPELESS..SINT) */
    if (format == 65u) return 1u;                    /* A8_UNORM */
    if (format == 67u) return 4u;                    /* R9G9B9E5_SHAREDEXP */
    if (format == 68u || format == 69u) return 4u;   /* R8G8_B8G8, G8R8_G8B8 */
    if (format == 85u || format == 86u) return 2u;   /* B5G6R5, B5G5R5A1 */
    if (format == 87u || format == 91u || format == 93u) return 4u; /* B8G8R8A8/X8 */
    if (format == 115u) return 4u;                   /* B4G4R4A4_UNORM */
    return 0u;
}

/* ====================================================================== */
/* version 3: wrapper registry (bidirectional guest <-> PC lookup)        */
/* ====================================================================== */

static SRWLOCK g_wrap_lock = SRWLOCK_INIT;
static struct devicex_wrap* g_wrap_all;

/* Wrapper registry hash (was a linear walk of every wrapper ever created on
 * every call -- tens of thousands during world loading).  The guest-pointer
 * hash uses only the low 32 bits so RS2T descriptors, which store a wrapper's
 * low dword, can use the same chains.  Guarded by g_wrap_lock. */
#define WH_BITS 16u
#define WH_BUCKETS (1u << WH_BITS)
static struct devicex_wrap* g_wh_guest[WH_BUCKETS];
static struct devicex_wrap* g_wh_real[WH_BUCKETS];
static uint32_t wh_lo32(uint32_t lo) { return (lo * 2654435761u) >> (32u - WH_BITS); }
static uint32_t wh_ptr(const void* p)
{
    uint64_t v = (uint64_t)(uintptr_t)p;
    v ^= v >> 29;
    v *= 0xBF58476D1CE4E5B9ull;
    return (uint32_t)(v >> (64u - WH_BITS));
}

static struct devicex_wrap* wrap_from_guest(const void* guest)
{
    struct devicex_wrap* walk;
    if (!guest) return NULL;
    AcquireSRWLockShared(&g_wrap_lock);
    for (walk = g_wh_guest[wh_lo32((uint32_t)(uintptr_t)guest)]; walk; walk = walk->next_hg)
        if ((const void*)walk == guest) break;
    ReleaseSRWLockShared(&g_wrap_lock);
    return walk;
}

static struct devicex_wrap* wrap_from_real(void* real)
{
    struct devicex_wrap* walk;
    if (!real) return NULL;
    AcquireSRWLockShared(&g_wrap_lock);
    for (walk = g_wh_real[wh_ptr(real)]; walk; walk = walk->next_hr)
        if (walk->real == real) break;
    ReleaseSRWLockShared(&g_wrap_lock);
    return walk;
}

/* g_wrap_lock held exclusive */
static void wrap_registry_add(struct devicex_wrap* wrap)
{
    uint32_t hg = wh_lo32((uint32_t)(uintptr_t)wrap);
    wrap->next_all = g_wrap_all;
    wrap->prev_all = NULL;
    if (g_wrap_all) g_wrap_all->prev_all = wrap;
    g_wrap_all = wrap;
    wrap->in_all = 1;
    wrap->next_hg = g_wh_guest[hg];
    g_wh_guest[hg] = wrap;
    if (wrap->real) {
        uint32_t hr = wh_ptr(wrap->real);
        wrap->next_hr = g_wh_real[hr];
        g_wh_real[hr] = wrap;
    }
}

/* ---- translate_va index ---------------------------------------------------- */
struct va_idx_ent { uint64_t base, size, seq; struct devicex_wrap* wrap; };
#define VA_IDX_SMALL (64ull << 20)

static int va_idx_grow(struct va_idx_ent** a, uint32_t* cap, uint32_t need)
{
    struct va_idx_ent* g;
    uint32_t nc;
    if (need <= *cap) return 1;
    nc = *cap ? *cap * 2u : 1024u;
    while (nc < need) nc *= 2u;
    g = (struct va_idx_ent*)realloc(*a, (size_t)nc * sizeof(**a));
    if (!g) return 0;
    *a = g;
    *cap = nc;
    return 1;
}

/* first index with base > v */
static uint32_t va_idx_upper(const struct devicex_proxy* self, uint64_t v)
{
    uint32_t lo = 0, hi = self->va_idx_n;
    while (lo < hi) {
        uint32_t mid = lo + (hi - lo) / 2u;
        if (self->va_idx[mid].base <= v) lo = mid + 1u; else hi = mid;
    }
    return lo;
}

/* wrap_lock held exclusive */
static void va_idx_add(struct devicex_proxy* self, struct devicex_wrap* w)
{
    struct va_idx_ent e;
    e.base = w->res.xmem_gpu_va;
    e.size = w->res.xmem_size;
    e.seq = ++self->va_seq;
    e.wrap = w;
    if (e.size > VA_IDX_SMALL) {
        if (va_idx_grow(&self->va_big, &self->va_big_cap, self->va_big_n + 1u))
            self->va_big[self->va_big_n++] = e;
        return;
    }
    if (va_idx_grow(&self->va_idx, &self->va_idx_cap, self->va_idx_n + 1u)) {
        uint32_t at = va_idx_upper(self, e.base);
        memmove(&self->va_idx[at + 1u], &self->va_idx[at],
                (size_t)(self->va_idx_n - at) * sizeof(e));
        self->va_idx[at] = e;
        self->va_idx_n++;
    }
}

/* wrap_lock held exclusive */
static void va_idx_remove(struct devicex_proxy* self, struct devicex_wrap* w)
{
    uint32_t i;
    for (i = 0; i < self->va_big_n; i++) {
        if (self->va_big[i].wrap == w) {
            self->va_big[i] = self->va_big[--self->va_big_n];
            return;
        }
    }
    {
        uint32_t at = va_idx_upper(self, w->res.xmem_gpu_va);
        while (at > 0u && self->va_idx[at - 1u].base == w->res.xmem_gpu_va) {
            at--;
            if (self->va_idx[at].wrap == w) {
                memmove(&self->va_idx[at], &self->va_idx[at + 1u],
                        (size_t)(self->va_idx_n - at - 1u) * sizeof(self->va_idx[0]));
                self->va_idx_n--;
                return;
            }
        }
        /* base changed after insertion: fall back to a scan */
        for (i = 0; i < self->va_idx_n; i++) {
            if (self->va_idx[i].wrap == w) {
                memmove(&self->va_idx[i], &self->va_idx[i + 1u],
                        (size_t)(self->va_idx_n - i - 1u) * sizeof(self->va_idx[0]));
                self->va_idx_n--;
                return;
            }
        }
    }
}

/* wrap_lock held (shared ok): newest live wrapper containing va, or NULL. */
static struct devicex_wrap* va_idx_find(const struct devicex_proxy* self, uint64_t va)
{
    struct devicex_wrap* best = NULL;
    uint64_t best_seq = 0;
    uint32_t i = va_idx_upper(self, va);
    while (i > 0u) {
        const struct va_idx_ent* e = &self->va_idx[--i];
        if (e->base + VA_IDX_SMALL <= va) break;      /* nothing further down can reach va */
        if (va - e->base < e->size && e->seq > best_seq) { best = e->wrap; best_seq = e->seq; }
    }
    for (i = 0; i < self->va_big_n; i++) {
        const struct va_idx_ent* e = &self->va_big[i];
        if (va >= e->base && va - e->base < e->size && e->seq > best_seq) { best = e->wrap; best_seq = e->seq; }
    }
    return best;
}

/* ---- shadow-tracked list ---------------------------------------------------- */
static void trk_list_add(struct devicex_wrap* w)
{
    struct devicex_proxy* p = w ? w->proxy : NULL;
    if (!p) return;
    AcquireSRWLockExclusive(&p->trk_lock);
    if (!w->in_tracked) {
        w->next_trk = p->trk_wraps;
        w->prev_trk = NULL;
        if (p->trk_wraps) p->trk_wraps->prev_trk = w;
        p->trk_wraps = w;
        w->in_tracked = 1;
    }
    ReleaseSRWLockExclusive(&p->trk_lock);
}

#define DLIST_UNLINK(HEAD, W, NEXT, PREV, FLAG)                       \
    do {                                                              \
        if ((W)->FLAG) {                                              \
            if ((W)->PREV) (W)->PREV->NEXT = (W)->NEXT;               \
            else if ((HEAD) == (W)) (HEAD) = (W)->NEXT;               \
            if ((W)->NEXT) (W)->NEXT->PREV = (W)->PREV;               \
            (W)->NEXT = (W)->PREV = NULL;                             \
            (W)->FLAG = 0;                                            \
        }                                                             \
    } while (0)

static void wrap_unlink(struct devicex_wrap* wrap)
{
    AcquireSRWLockExclusive(&g_wrap_lock);
    DLIST_UNLINK(g_wrap_all, wrap, next_all, prev_all, in_all);
    {
        struct devicex_wrap** slot;
        for (slot = &g_wh_guest[wh_lo32((uint32_t)(uintptr_t)wrap)]; *slot; slot = &(*slot)->next_hg)
            if (*slot == wrap) { *slot = wrap->next_hg; break; }
        if (wrap->real) {
            for (slot = &g_wh_real[wh_ptr(wrap->real)]; *slot; slot = &(*slot)->next_hr)
                if (*slot == wrap) { *slot = wrap->next_hr; break; }
        }
    }
    ReleaseSRWLockExclusive(&g_wrap_lock);
    if (wrap->proxy) {
        struct devicex_proxy* p = wrap->proxy;
        AcquireSRWLockExclusive(&p->wrap_lock);
        DLIST_UNLINK(p->wraps, wrap, next_proxy, prev_proxy, in_proxy);
        if (wrap->in_va) va_idx_remove(p, wrap);
        DLIST_UNLINK(p->va_wraps, wrap, next_va, prev_va, in_va);
        DLIST_UNLINK(p->res_wraps, wrap, next_res, prev_res, in_res);
        ReleaseSRWLockExclusive(&p->wrap_lock);
        AcquireSRWLockExclusive(&p->trk_lock);
        DLIST_UNLINK(p->trk_wraps, wrap, next_trk, prev_trk, in_tracked);
        ReleaseSRWLockExclusive(&p->trk_lock);
    }
}

static void list_upload_release_all(struct devicex_wrap* wrap)
{
    uint32_t i;
    if (!wrap) return;
    for (i = 0u; i < wrap->upload_block_count; i++) {
        if (wrap->upload_blocks[i])
            VirtualFree(wrap->upload_blocks[i], 0, MEM_RELEASE);
    }
    free(wrap->upload_blocks);
    wrap->upload_blocks = NULL;
    wrap->upload_block_count = 0;
    wrap->upload_block_cap = 0;
    wrap->upload_arena = NULL;
    wrap->upload_arena_size = 0;
    wrap->upload_arena_used = 0;
}

/* Xbox command-list slot 148 (+0x4A0): AllocateUpload(size, alignment) returns
 * a list-owned, zeroed CPU pointer in RAX.  The 2020-era PROBE stub returned
 * S_OK (0) here, which target title's BVH builder treats as a NULL buffer. */
static void* STDMETHODCALLTYPE list_allocate_upload(void* self_pointer, UINT64 size,
                                                    UINT32 alignment)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    uint64_t align = alignment ? (uint64_t)alignment : 16ull;
    uint64_t need, off;
    if (!wrap || !size || size > (64ull << 20)) return NULL;
    if (align < 16ull) align = 16ull;
    if ((align & (align - 1ull)) != 0ull) align = 64ull;
    if (align > 65536ull) align = 65536ull;
    need = size + align;
    if (!wrap->upload_arena ||
        (uint64_t)wrap->upload_arena_used + need > (uint64_t)wrap->upload_arena_size) {
        size_t block = need > (1u << 20) ? (size_t)need : (1u << 20);
        unsigned char* p = (unsigned char*)VirtualAlloc(NULL, block,
                                                        MEM_COMMIT | MEM_RESERVE,
                                                        PAGE_READWRITE);
        if (!p) return NULL;
        if (!grow_array((void**)&wrap->upload_blocks, &wrap->upload_block_cap,
                        wrap->upload_block_count + 1u, sizeof(void*))) {
            VirtualFree(p, 0, MEM_RELEASE);
            return NULL;
        }
        wrap->upload_blocks[wrap->upload_block_count++] = p;
        wrap->upload_arena = p;
        wrap->upload_arena_size = block;
        wrap->upload_arena_used = 0;
    }
    off = (uint64_t)(uintptr_t)wrap->upload_arena + (uint64_t)wrap->upload_arena_used;
    off = (off + align - 1ull) & ~(align - 1ull);
    wrap->upload_arena_used = (size_t)(off - (uint64_t)(uintptr_t)wrap->upload_arena) +
                              (size_t)size;
    return (void*)(uintptr_t)off;
}

static void wrap_free(struct devicex_wrap* wrap)
{
    if (!wrap) return;
    list_upload_release_all(wrap);
    if (wrap->thunks) VirtualFree(wrap->thunks, 0, MEM_RELEASE);
    free(wrap->infos);
    free(wrap->vtable);
    free(wrap->used);
    free(wrap->ia_defer);
#if defined(DEVICEX_HAVE_LOGICAL)
    {
        uint32_t i;
        for (i = 0; i < sizeof(wrap->logical_draw) / sizeof(wrap->logical_draw[0]); i++) {
            if (wrap->logical_draw[i])
                devicex_logical_destroy(wrap->logical_draw[i]);
            if (wrap->logical_draw_srv[i])
                ((ULONG (STDMETHODCALLTYPE*)(void*))
                     (*(void***)wrap->logical_draw_srv[i])[2])(wrap->logical_draw_srv[i]);
            if (wrap->logical_rect_vb[i])
                ((ULONG (STDMETHODCALLTYPE*)(void*))
                     (*(void***)wrap->logical_rect_vb[i])[2])(wrap->logical_rect_vb[i]);
        }
        if (wrap->logical_capture)
            ((ULONG (STDMETHODCALLTYPE*)(void*))
                 (*(void***)wrap->logical_capture)[2])(wrap->logical_capture);
    }
#endif
    free(wrap);
}

static HRESULT STDMETHODCALLTYPE wrap_qi(void* self_pointer, const IID* riid, void** out);
static ULONG STDMETHODCALLTYPE wrap_addref(void* self_pointer);
static ULONG STDMETHODCALLTYPE wrap_release(void* self_pointer);

/* ---- small helpers shared by the wrappers ------------------------------- */

static void wrap_mark_pending(struct devicex_proxy* self, struct devicex_wrap* resource)
{
    if (!self || !resource || !resource->res.xmem_backing) return;
    /* flush_pending_xmem skips these unconditionally (static per resource),
     * so queueing them only grows the list. */
    if (!resource->res.xmem_cpu || resource->res.xmem_cpu_visible ||
        resource->res.xmem_backend == 2u || self->is_uma)
        return;
    /* Unlocked fast path: already queued (the flag only drops to 0 under the
     * exclusive lock in flush/forget, which then re-checks below). */
    if (resource->in_pending) return;
    AcquireSRWLockExclusive(&self->wrap_lock);
    if (!resource->in_pending &&
        grow_array((void**)&self->pending, &self->pending_capacity,
                   self->pending_count + 1u, sizeof(self->pending[0]))) {
        self->pending[self->pending_count++] = resource;
        resource->in_pending = 1;
    }
    ReleaseSRWLockExclusive(&self->wrap_lock);
}

static volatile LONG g_mark_used_calls, g_mark_used_adds;
static volatile LONG g_list_gen;   /* globally unique list generations (never 0) */
static void list_mark_used(struct devicex_wrap* list, struct devicex_wrap* resource)
{
    if (!list || !resource) return;
    InterlockedIncrement(&g_mark_used_calls);
    if (!list->reset_gen) list->reset_gen = (uint32_t)InterlockedIncrement(&g_list_gen);
    if (resource->used_by == list && resource->used_gen == list->reset_gen) return;
    if (grow_array((void**)&list->used, &list->used_capacity,
                   list->used_count + 1u, sizeof(list->used[0]))) {
        list->used[list->used_count++] = resource;
        resource->ever_used = 1;
        resource->used_by = list;
        resource->used_gen = list->reset_gen;
        InterlockedIncrement(&g_mark_used_adds);
    }
}

/* Unwrap one guest object argument (a wrapper, the device proxy, or a plain PC
 * pointer). */
static void* unwrap_arg(const void* guest)
{
    return devicex_proxy_unwrap(guest);
}

/* Guest GPU VA -> PC GPU VA.  Returns 0 when the VA is not in a placed XMem
 * range (then the caller must treat it as an already-PC VA). */
static uint64_t translate_va(struct devicex_proxy* self, uint64_t va,
                             struct devicex_wrap** out_resource)
{
    struct devicex_wrap* walk;
    uint64_t translated = 0;
    if (out_resource) *out_resource = NULL;
    if (!self || !va) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    walk = va_idx_find(self, va);
    if (walk && walk->res.xmem_gpu_va && walk->res.pc_gpu_va && walk->res.xmem_size &&
        va >= walk->res.xmem_gpu_va && va - walk->res.xmem_gpu_va < walk->res.xmem_size) {
        translated = walk->res.pc_gpu_va + (va - walk->res.xmem_gpu_va);
        if (out_resource) *out_resource = walk;
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return translated;
}

static void resource_note_state(struct devicex_wrap* resource, uint32_t after)
{
    if (!resource) return;
    resource->res.pc_state = after;
    resource->res.state_known = 1;
    resource->res_first_use = 0;
    if (resource->shadow_tracked && resource->shadow_real) {
        devicex_cpuup_note_state(resource->shadow_real, after);
    }
}

/* Map a console CPU descriptor handle to the native slot the host writes into.
 * When descriptor shadows are off, or the handle is not a shadow slot, the
 * handle is returned unchanged (it is already a host handle). */
static devicex_cpu_handle map_desc_handle(struct devicex_proxy* self, devicex_cpu_handle handle)
{
    devicex_cpu_handle out = handle;
    size_t native = 0;
    if (!desc_shadow_on(self)) return handle;
    if (devicex_xdesc_native_cpu_write((uint64_t)handle.ptr, &native)) {
        out.ptr = native;
        InterlockedIncrement(&self->desc_decoded);
    }
    return out;
}

/* ====================================================================== */
/* version 3: PSO capture, translated-DXIL cache, miss dumps              */
/* ====================================================================== */

typedef struct pso_stage {
    const char* name;
    const void* data;
    uint64_t size;
} pso_stage;

static int bytecode_has_pc_part(const void* code, uint64_t size, char* what,
                                size_t what_size);

/* 1 = the blob cannot be handed to a PC device unchanged. */
static int stage_needs_translation(const pso_stage* stage, char* why, size_t why_size)
{
    char parts[64];
    char first[64];
    uint32_t count = 0;
    int scan;
    if (!stage || !stage->data || !stage->size) return 0;
    if (!bytecode_has_pc_part(stage->data, stage->size, parts, sizeof(parts))) {
        snprintf(why, why_size, "%.8s: no DXIL/SHEX/SHDR part (%.48s)", stage->name, parts);
        return 1;
    }
    scan = devicex_dxil_xbox_intrinsics(stage->data, (size_t)stage->size, first,
                                        sizeof(first), &count);
    if (scan == -2) {
        snprintf(why, why_size,
                 "%.8s: shipped XDAT/NOBC native console container (no DXIL bitcode)",
                 stage->name);
        return 1;
    }
    if (scan != 0) {
        snprintf(why, why_size, "%.8s: %.24s%.40s (%u Xbox intrinsic%s)", stage->name,
                 scan > 0 ? "DXIL calls " : "DXIL could not be scanned",
                 scan > 0 ? first : "", count, count == 1 ? "" : "s");
        return 1;
    }
    return 0;
}

static const devicex_dxil_cache_entry* cache_find(struct devicex_proxy* self,
                                                  uint64_t hash)
{
    uint32_t i;
    if (!self) return NULL;
    if (self->mmap_cache.view) {
        const void* ptr = NULL;
        size_t sz = 0;
        int is_logical = 0;
        if (devicex_dxil_cache_mmap_find(&self->mmap_cache, hash, &ptr, &sz, &is_logical)) {
            static __thread devicex_dxil_cache_entry tls_entry;
            memset(&tls_entry, 0, sizeof(tls_entry));
            tls_entry.shader_hash = hash;
            tls_entry.replacement = ptr;
            tls_entry.replacement_size = (uint64_t)sz;
            tls_entry.flags = is_logical ? DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL : 0u;
            return &tls_entry;
        }
    }
    if (!self->cache) return NULL;
    for (i = 0; i < self->cache_count; i++) {
        if (self->cache[i].shader_hash == hash) return &self->cache[i];
    }
    return NULL;
}

static void ensure_dump_dir(struct devicex_proxy* self)
{
    if (!self) return;
    if (self->dump_dir[0]) return;
    {
        const char* env = getenv("DEVICEX_DUMP_DIR");
        if (env && env[0]) {
            snprintf(self->dump_dir, sizeof(self->dump_dir), "%s", env);
        } else {
            snprintf(self->dump_dir, sizeof(self->dump_dir), "devicex-dumps");
        }
    }
    CreateDirectoryA(self->dump_dir, NULL);
}

static void dump_write(const char* dir, const char* name, const void* data,
                       size_t size)
{
    char path[320];
    FILE* file;
    if (!dir || !dir[0] || !name) return;
    snprintf(path, sizeof(path), "%s\\%s", dir, name);
    file = fopen(path, "wb");
    if (!file) return;
    if (data && size) fwrite(data, 1, size, file);
    fclose(file);
}

static void root_blob_remember(struct devicex_proxy* self, void* root_signature,
                               const void* blob, size_t size)
{
    uint32_t i;
    if (!self || !root_signature || !blob || size == 0 ||
        size > DEVICEX_ROOT_BLOB_LIMIT || !range_readable(blob, size)) return;
    AcquireSRWLockExclusive(&self->wrap_lock);
    if (grow_array((void**)&self->root_blobs, &self->root_blob_capacity,
                   self->root_blob_count + 1u, sizeof(self->root_blobs[0]))) {
        struct devicex_root_blob* slot = NULL;
        for (i = 0; i < self->root_blob_count; i++) {
            if (self->root_blobs[i].root_signature == root_signature) {
                slot = &self->root_blobs[i];
                break;
            }
        }
        if (!slot) {
            for (i = 0; i < self->root_blob_capacity; i++) {
                if (!self->root_blobs[i].root_signature) {
                    slot = &self->root_blobs[i];
                    if (i >= self->root_blob_count) self->root_blob_count = i + 1u;
                    break;
                }
            }
        }
        if (slot) {
            slot->root_signature = root_signature;
            slot->size = (uint32_t)size;
            memcpy(slot->bytes, blob, size);
        }
    }
    ReleaseSRWLockExclusive(&self->wrap_lock);
}

static const struct devicex_root_blob* root_blob_find(struct devicex_proxy* self,
                                                       void* root_signature)
{
    const struct devicex_root_blob* found = NULL;
    uint32_t i;
    if (!self || !root_signature || !self->root_blobs) return NULL;
    AcquireSRWLockShared(&self->wrap_lock);
    for (i = 0; i < self->root_blob_count; i++) {
        if (self->root_blobs[i].root_signature == root_signature) {
            found = &self->root_blobs[i];
            break;
        }
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return found;
}

/* Copy a remembered root-signature blob under the lock (root_blob_find returns
 * a pointer that a concurrent grow could invalidate). */
static int root_blob_copy(struct devicex_proxy* self, void* root_signature,
                          unsigned char* out, uint32_t* out_size)
{
    uint32_t i;
    int found = 0;
    if (!self || !root_signature || !out || !out_size || !self->root_blobs) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    for (i = 0; i < self->root_blob_count; i++) {
        if (self->root_blobs[i].root_signature == root_signature) {
            memcpy(out, self->root_blobs[i].bytes, self->root_blobs[i].size);
            *out_size = self->root_blobs[i].size;
            found = 1;
            break;
        }
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return found;
}

static void pso_record_add(struct devicex_proxy* self, const devicex_pso_record* record)
{
    if (!self || !record) return;
    AcquireSRWLockExclusive(&self->wrap_lock);
    if (grow_array((void**)&self->psos, &self->pso_capacity,
                   self->pso_count + 1u, sizeof(self->psos[0]))) {
        self->psos[self->pso_count++] = *record;
    }
    ReleaseSRWLockExclusive(&self->wrap_lock);
}

/* Dump root signature + desc + raw shader blobs + caller RVA for a miss. */
static void pso_dump(struct devicex_proxy* self, uint32_t source,
                     uint32_t slot_offset, uint64_t caller_rva,
                     const pso_stage* stages, uint32_t stage_count,
                     const void* desc, size_t desc_size, void* root_signature,
                     const char* why, char* out_path, size_t out_path_size)
{
    char name[96];
    char manifest[1024];
    const struct devicex_root_blob* root;
    uint64_t hash = 0;
    uint32_t i;
    size_t used;
    unsigned char digest[16];
    if (out_path && out_path_size) out_path[0] = '\0';
    if (!self || !stages || !stage_count) return;
    ensure_dump_dir(self);
    if (!self->dump_dir[0]) return;
    if (stages[0].data && stages[0].size) hash = fnv1a64(stages[0].data, (size_t)stages[0].size);
    snprintf(name, sizeof(name), "pso-%016llx.shader.bin", (unsigned long long)hash);
    dump_write(self->dump_dir, name, stages[0].data, (size_t)stages[0].size);
    for (i = 1; i < stage_count; i++) {
        snprintf(name, sizeof(name), "pso-%016llx.%s.bin", (unsigned long long)hash,
                 stages[i].name);
        dump_write(self->dump_dir, name, stages[i].data, (size_t)stages[i].size);
    }
    snprintf(name, sizeof(name), "pso-%016llx.desc.bin", (unsigned long long)hash);
    dump_write(self->dump_dir, name, desc, desc_size);
    root = root_blob_find(self, root_signature);
    if (root && root->size) {
        snprintf(name, sizeof(name), "pso-%016llx.rs.bin", (unsigned long long)hash);
        dump_write(self->dump_dir, name, root->bytes, root->size);
    }
    if (stages[0].data && stages[0].size &&
        dxbc_checksum(stages[0].data, (size_t)stages[0].size, digest)) {
        snprintf(name, sizeof(name), "pso-%016llx.md5.txt", (unsigned long long)hash);
        {
            char text[64];
            snprintf(text, sizeof(text),
                     "%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x%02x\n",
                     digest[0], digest[1], digest[2], digest[3], digest[4], digest[5],
                     digest[6], digest[7], digest[8], digest[9], digest[10], digest[11],
                     digest[12], digest[13], digest[14], digest[15]);
            dump_write(self->dump_dir, name, text, strlen(text));
        }
    }
    used = (size_t)snprintf(manifest, sizeof(manifest),
                            "{\n  \"schema\": \"devicex-proxy/pso-miss/1\",\n"
                            "  \"shader_hash\": \"0x%016llx\",\n"
                            "  \"source\": %u,\n  \"slot_offset\": %u,\n"
                            "  \"caller_rva\": \"0x%llx\",\n"
                            "  \"stage\": \"%s\",\n  \"shader_bytes\": %llu,\n"
                            "  \"root_signature\": \"%p\",\n  \"root_blob_bytes\": %u,\n"
                            "  \"reason\": \"%s\"\n}\n",
                            (unsigned long long)hash, source, slot_offset,
                            (unsigned long long)caller_rva, stages[0].name,
                            (unsigned long long)stages[0].size, root_signature,
                            root ? root->size : 0u, why ? why : "");
    if (used < sizeof(manifest)) {
        snprintf(name, sizeof(name), "pso-%016llx.json", (unsigned long long)hash);
        dump_write(self->dump_dir, name, manifest, strlen(manifest));
    }
    if (out_path && out_path_size) {
        snprintf(out_path, out_path_size, "%s", self->dump_dir);
    }
}

/* ====================================================================== */
/* version 3: PresentX / frame events (presentx-bridge dispatch)          */
/* ====================================================================== */

#define PXB_DESC_HEADLESS        0x0001u
#define PXB_DESC_VSYNC           0x0002u
#define PXB_DESC_ALLOW_TEARING   0x0004u
#define PXB_DESC_ENABLE_READBACK 0x0008u
#define PXB_PRESENT_READBACK     0x0001u
#define PXB_PLANE_BLEND_PREMUL   0x0001u
#define PXB_PLANE_BLEND_STRAIGHT 0x0002u
#define PXB_PLANE_FILTER_LINEAR  0x0010u
#define PXB_S_OCCLUDED           ((HRESULT)0x087A0001L)
#define PXB_S_TIMEOUT            ((HRESULT)0x00040205L)
#define PXB_E_WINDOW_CLOSED      ((HRESULT)0x80040201L)
#define PXB_INFINITE_TIMEOUT     0xFFFFFFFFu

static void presentx_stats_reset(devicex_presentx_stats* stats)
{
    if (!stats) return;
    memset(stats, 0, sizeof(*stats));
    stats->struct_size = sizeof(*stats);
    stats->version = DEVICEX_PRESENTX_STATS_VERSION;
}

/* Create the bridge on first use.  The bridge always receives the *underlying
 * PC* device and queue, never a proxy (presentx-bridge requirement). */
typedef struct { int idx; int target; RECT rc; int found; const char* name; } pxb_mon_ctx;
static BOOL CALLBACK pxb_mon_enum(HMONITOR hm, HDC hdc, LPRECT lprc, LPARAM data)
{
    pxb_mon_ctx* c = (pxb_mon_ctx*)data;
    (void)hm; (void)hdc;
    c->idx++;
    if (c->name && c->name[0]) {
        /* name match: EDID device id (e.g. "MEIA096" = Panasonic) or string */
        MONITORINFOEXA mi;
        DISPLAY_DEVICEA dd;
        memset(&mi, 0, sizeof mi);
        mi.cbSize = sizeof mi;
        if (GetMonitorInfoA(hm, (LPMONITORINFO)&mi)) {
            DWORD k;
            for (k = 0; ; k++) {
                memset(&dd, 0, sizeof dd);
                dd.cb = sizeof dd;
                if (!EnumDisplayDevicesA(mi.szDevice, k, &dd, 0)) break;
                if ((strstr(dd.DeviceID, c->name) || strstr(dd.DeviceString, c->name)) && lprc) {
                    c->rc = *lprc; c->found = 1; return FALSE;
                }
            }
        }
        return TRUE;
    }
    if (c->idx == c->target && lprc) { c->rc = *lprc; c->found = 1; return FALSE; }
    return TRUE;
}

static HRESULT presentx_ensure(struct devicex_proxy* self, void* queue_real,
                               uint32_t width, uint32_t height, uint32_t format)
{
    devicex_presentx_desc desc;
    void* bridge = NULL;
    long hr;
    if (!self) return E_POINTER;
    if (self->present_bridge) return S_OK;
    if (!self->host.pxb_create || !self->host.pxb_present) {
        return refuse(self, 0, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "PresentX needs the presentx-bridge host services "
                      "(pxb_create/pxb_present_planes); none are bound");
    }
    if (!queue_real) {
        return refuse(self, 0, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "PresentX has no DIRECT queue: create one through the proxy first");
    }
    memset(&desc, 0, sizeof(desc));
    /* presentx-bridge validates struct_size exactly; a host that links a
     * different bridge version reports its sizeof(pxb_desc). */
    desc.struct_size = self->host.pxb_desc_size ? self->host.pxb_desc_size
                                               : (uint32_t)sizeof(desc);
    if (desc.struct_size > sizeof(desc)) desc.struct_size = sizeof(desc);
    desc.hwnd = NULL;
    desc.width = width ? width : 1920u;
    desc.height = height ? height : 1080u;
    desc.format = format ? format : 28u;   /* DXGI_FORMAT_R8G8B8A8_UNORM */
    desc.buffer_count = 2u;
    desc.flags = 0;
    if ((self->flags & DEVICEX_FLAG_PRESENTX_HEADLESS) ||
        env_flag("DEVICEX_PRESENTX_HEADLESS")) {
        desc.flags |= PXB_DESC_HEADLESS;
    }
    if (self->flags & DEVICEX_FLAG_PRESENTX_VSYNC) desc.flags |= PXB_DESC_VSYNC;
    if (((self->flags & DEVICEX_FLAG_PRESENTX_READBACK) ||
        env_flag("DEVICEX_PRESENTX_READBACK")) &&
        !env_flag("DEVICEX_PRESENTX_NO_RECEIPTS")) {
        desc.flags |= PXB_DESC_ENABLE_READBACK;
    }
    {
        static wchar_t frame_dir_buf[512];
        DWORD n = GetEnvironmentVariableW(L"DEVICEX_PRESENTX_FRAME_DIR", frame_dir_buf,
                                          (DWORD)(sizeof(frame_dir_buf) / sizeof(frame_dir_buf[0])));
        if (n > 0 && n < (DWORD)(sizeof(frame_dir_buf) / sizeof(frame_dir_buf[0])) &&
            !env_flag("DEVICEX_PRESENTX_NO_RECEIPTS")) {
            desc.flags |= PXB_DESC_ENABLE_READBACK | 0x0020u; /* PXB_DESC_ENABLE_RECEIPTS */
            desc.receipt_dir = frame_dir_buf;
            {
                const char* pe = getenv("DEVICEX_PRESENTX_PNG_EVERY");
                desc.receipt_png_every = (pe && *pe) ? (uint32_t)strtoul(pe, NULL, 10) : 1u;
            }
        }
    }
    desc.window_title = L"VIKit - target title";
    hr = self->host.pxb_create(self->real, queue_real, &desc, &bridge);
    if (FAILED(hr) || !bridge) {
        return refuse(self, 0, (HRESULT)hr, DEVICEX_RETADDR(), NULL, NULL,
                      "PresentX: pxb_create failed (0x%08lX)", (unsigned long)hr);
    }
    self->present_bridge = bridge;
    self->present_queue = queue_real;
    {
        /* When launched from a hidden-startup runner (SW_HIDE), Windows ignores
         * the first ShowWindow() inside presentx-bridge; call ShowWindow a
         * second time so the PresentX window actually appears on screen. */
        HMODULE pxm = GetModuleHandleA("presentx_bridge.dll");
        if (pxm && !env_flag("DEVICEX_PRESENTX_HEADLESS")) {
            typedef HWND (*fn_pxb_get_hwnd)(void*);
            fn_pxb_get_hwnd get_hwnd = (fn_pxb_get_hwnd)(void*)GetProcAddress(pxm, "pxb_get_hwnd");
            if (get_hwnd) {
                HWND hw = get_hwnd(bridge);
                if (hw) {
                    self->present_hwnd = hw;
                    const char* mon = getenv("DEVICEX_PRESENTX_MONITOR");
                    if (mon && mon[0]) {
                        /* digit: 1-based EnumDisplayMonitors index; text: match
                         * the monitor's EDID id/string (e.g. "MEI" = Panasonic) */
                        pxb_mon_ctx mc = { 0, (mon[0] >= '1' && mon[0] <= '9') ? mon[0] - '0' : 0,
                                           {0,0,0,0}, 0,
                                           (mon[0] >= '1' && mon[0] <= '9') ? NULL : mon };
                        EnumDisplayMonitors(NULL, NULL, pxb_mon_enum, (LPARAM)&mc);
                        if (mc.found) {
                            SetWindowPos(hw, HWND_TOP, mc.rc.left, mc.rc.top,
                                         mc.rc.right - mc.rc.left, mc.rc.bottom - mc.rc.top,
                                         SWP_SHOWWINDOW);
                        }
                    }
                    ShowWindow(hw, SW_SHOWNORMAL);
                    SetForegroundWindow(hw);
                    {
                        HWND am = FindWindowW(NULL, L"americas");
                        if (am && am != hw) ShowWindow(am, SW_HIDE);
                    }
                }
            }
        }
    }
    self->present_width = desc.width;
    self->present_height = desc.height;
    self->present_format = desc.format;
    self->present_created = 1;
    self->pxstats.bridge_created++;
    InterlockedIncrement(&self->translations);
    log_event(self, 0, S_OK, DEVICEX_RETADDR(), NULL,
              "[strict] T-PRESENTX-BRIDGE: presentx-bridge created (%ux%u fmt %u%s)",
              desc.width, desc.height, desc.format,
              (desc.flags & PXB_DESC_HEADLESS) ? ", headless" : "");
    return S_OK;
}

/* ====================================================================== */
/* version 3: wrapper creation                                            */
/* ====================================================================== */

static uint32_t child_pc_slots(void* object, uint32_t kind);
static void emit_thunk(unsigned char* code, uint32_t slot);
static void wrap_install(struct devicex_wrap* wrap);

static struct devicex_wrap* wrap_create(struct devicex_proxy* proxy, void* real,
                                        uint32_t kind)
{
    void** original;
    uint32_t pc_slots;
    uint32_t total;
    uint32_t i;
    struct devicex_wrap* wrap;
    void** vtable;
    if (!proxy || !real) return NULL;
    if (!range_readable(real, sizeof(void*))) return NULL;
    original = *(void***)real;
    pc_slots = child_pc_slots(real, kind);
    if (!range_readable(original, pc_slots * sizeof(void*))) return NULL;
    total = pc_slots + DEVICEX_WRAP_EXTRA_SLOTS;
    if (kind == KIND_LIST && total < DEVICEX_LIST_MIN_SLOTS) total = DEVICEX_LIST_MIN_SLOTS;
    wrap = (struct devicex_wrap*)calloc(1, sizeof(*wrap));
    vtable = (void**)calloc(total, sizeof(void*));
    if (wrap) wrap->infos = (struct devicex_stub_info*)calloc(total, sizeof(*wrap->infos));
    if (wrap) wrap->thunks = (unsigned char*)VirtualAlloc(
        NULL, (SIZE_T)total * DEVICEX_THUNK_STRIDE, MEM_COMMIT | MEM_RESERVE,
        PAGE_EXECUTE_READWRITE);
    if (!wrap || !vtable || !wrap->infos || !wrap->thunks) {
        if (wrap) wrap_free(wrap);
        free(vtable);
        return NULL;
    }
    wrap->vtable = vtable;
    wrap->real = real;
    wrap->proxy = proxy;
    wrap->kind = kind;
    wrap->pc_slots = pc_slots;
    wrap->total_slots = total;
    wrap->refcount = 1;
    wrap->res.struct_size = sizeof(wrap->res);
    wrap->res.guest = wrap;
    wrap->res.pc = real;
    wrap->res.kind = DEVICEX_RESOURCE_KIND_COMMITTED;
    for (i = 0; i < total; i++) {
        wrap->infos[i].proxy = proxy;
        wrap->infos[i].kind = kind;
        wrap->infos[i].slot = i;
        if (i == 0) {
            vtable[i] = (void*)wrap_qi;
        } else if (i == 1) {
            vtable[i] = (void*)wrap_addref;
        } else if (i == 2) {
            vtable[i] = (void*)wrap_release;
        } else if (i < pc_slots) {
            unsigned char* code = wrap->thunks + (size_t)i * DEVICEX_THUNK_STRIDE;
            emit_thunk(code, i);
            vtable[i] = code;
        } else {
            unsigned char* code = wrap->thunks + (size_t)i * DEVICEX_THUNK_STRIDE;
            emit_stub(code, &wrap->infos[i], (const void*)stub_refuse);
            vtable[i] = code;
        }
    }
    wrap_install(wrap);
    FlushInstructionCache(GetCurrentProcess(), wrap->thunks,
                          (SIZE_T)total * DEVICEX_THUNK_STRIDE);
    ((fn_addref)original[1])(real);
    AcquireSRWLockExclusive(&g_wrap_lock);
    wrap_registry_add(wrap);
    ReleaseSRWLockExclusive(&g_wrap_lock);
    AcquireSRWLockExclusive(&proxy->wrap_lock);
    wrap->next_proxy = proxy->wraps;
    wrap->prev_proxy = NULL;
    if (proxy->wraps) proxy->wraps->prev_proxy = wrap;
    proxy->wraps = wrap;
    wrap->in_proxy = 1;
    if (kind == KIND_RESOURCE) {
        wrap->next_res = proxy->res_wraps;
        wrap->prev_res = NULL;
        if (proxy->res_wraps) proxy->res_wraps->prev_res = wrap;
        proxy->res_wraps = wrap;
        wrap->in_res = 1;
    }
    ReleaseSRWLockExclusive(&proxy->wrap_lock);
    InterlockedIncrement(&proxy->wrappers_live);
    InterlockedIncrement(&proxy->children_wrapped);
    InterlockedIncrement(&proxy->children_adapted);
    return wrap;
}

/* Drop every wrapper's proxy back-pointer so a late guest call refuses instead
 * of dereferencing a freed proxy. */
static void wrap_detach_proxy(struct devicex_proxy* proxy)
{
    struct devicex_wrap* walk;
    uint32_t i;
    if (!proxy) return;
    AcquireSRWLockExclusive(&g_wrap_lock);
    for (walk = g_wrap_all; walk; walk = walk->next_all) {
        if (walk->proxy != proxy) continue;
        walk->proxy = NULL;
        for (i = 0; i < walk->total_slots; i++) walk->infos[i].proxy = NULL;
    }
    ReleaseSRWLockExclusive(&g_wrap_lock);
}

/* ---- command-list interface identity -----------------------------------
 *
 * A console caller queries ID3D12GraphicsCommandList1..6 (and the Xbox list
 * IIDs) on a list it received from the proxy.  Every public level is answered
 * with the same wrapper - the wrapper's vtable is the real chain and is sized
 * to cover the Xbox list extension block - but only when the wrapped PC object
 * really supports that level, so a level the device lacks still fails closed.
 *
 * The Xbox DMA-list IID is recognised and refused: its console slot map (fill
 * at 23, timestamp at 24) is not the public map, so answering it would hand the
 * caller a wrapper whose slots mean something else.
 *
 * The Xbox ID3D12GraphicsCommandList6 IID value is not in our evidence (the
 * measured Xbox list IIDs are the DMA list and 907882C3-2440-4C47-98CF-
 * 645B51DC4874 / C3827890-4024-474C-98CF-645B51DC4874), so it is host-registered
 * via devicex_proxy_set_xbox_list_iid rather than guessed. */

/* Measured Xbox command-list IIDs: 907882C3-2440-4C47-98CF-645B51DC4874 is the
 * value the live CreateCommandListX call passes (guest r15 / 0x1461E0668), and
 * C3827890-4024-474C-98CF-645B51DC4874 is the List6-shaped variant seen in this
 * tree.  Neither is a public PC level, so the wrapper answers them itself. */
static const GUID devicex_iid_ID3D12GraphicsCommandList_Xbox_v =
    DEVICEX_GUID(907882c3,2440,4c47,98,cf,64,5b,51,dc,48,74);
static const GUID devicex_iid_ID3D12GraphicsCommandList6_Xbox_v =
    DEVICEX_GUID(c3827890,4024,474c,98,cf,64,5b,51,dc,48,74);

static int is_console_list_iid(const GUID* riid)
{
    return riid && (guid_equal(riid, &devicex_iid_ID3D12GraphicsCommandList_Xbox_v) ||
                    guid_equal(riid, &devicex_iid_ID3D12GraphicsCommandList6_Xbox_v));
}

static const devicex_list_iid_info g_list_iids[] = {
    { &devicex_iid_ID3D12GraphicsCommandList_Xbox_v, "ID3D12GraphicsCommandList_Xbox",
      DEVICEX_LIST_MIN_SLOTS, DEVICEX_LIST_IID_PUBLIC, 1, 0 },
    { &devicex_iid_ID3D12GraphicsCommandList6_Xbox_v, "ID3D12GraphicsCommandList6_Xbox",
      DEVICEX_LIST_MIN_SLOTS, DEVICEX_LIST_IID_PUBLIC, 1, 0 },
    { &devicex_list_levels[0].iid, "ID3D12GraphicsCommandList10", 86,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[1].iid, "ID3D12GraphicsCommandList9", 84,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[2].iid, "ID3D12GraphicsCommandList8", 82,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[3].iid, "ID3D12GraphicsCommandList7", 81,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[4].iid, "ID3D12GraphicsCommandList6", 80,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[5].iid, "ID3D12GraphicsCommandList5", 79,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[6].iid, "ID3D12GraphicsCommandList4", 77,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[7].iid, "ID3D12GraphicsCommandList3", 68,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[8].iid, "ID3D12GraphicsCommandList2", 67,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[9].iid, "ID3D12GraphicsCommandList1", 66,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_list_levels[10].iid, "ID3D12GraphicsCommandList", 60,
      DEVICEX_LIST_IID_PUBLIC, 0, 0 },
    { &devicex_iid_ID3D12XboxDmaCommandList_v, "IID_ID3D12XboxDmaCommandList", 0,
      DEVICEX_LIST_IID_XBOX_DMA, 0, 1 }
};

uint32_t DEVICEX_CALL devicex_proxy_list_iid_count(void)
{
    return (uint32_t)(sizeof(g_list_iids) / sizeof(g_list_iids[0]));
}

const devicex_list_iid_info* DEVICEX_CALL devicex_proxy_list_iid_get(uint32_t index)
{
    return index < devicex_proxy_list_iid_count() ? &g_list_iids[index] : NULL;
}

/* Classify a command-list IID for one proxy.  Returns 1 when recognised. */
static int list_iid_classify(const struct devicex_proxy* self, const GUID* riid,
                             const char** name, uint32_t* slots, int* answer_local,
                             int* refuse)
{
    uint32_t i;
    *name = NULL;
    *slots = 0;
    *answer_local = 0;
    *refuse = 0;
    if (!riid) return 0;
    for (i = 0; i < devicex_proxy_list_iid_count(); i++) {
        if (!guid_equal(riid, g_list_iids[i].iid)) continue;
        *name = g_list_iids[i].name;
        *slots = g_list_iids[i].slots;
        *answer_local = g_list_iids[i].answered_locally;
        *refuse = g_list_iids[i].refused;
        return 1;
    }
    if (self && self->xbox_list_iid_set && guid_equal(riid, &self->xbox_list_iid)) {
        *name = "ID3D12GraphicsCommandList6 (Xbox, host-registered)";
        *slots = 80u;
        *answer_local = 1;
        *refuse = 0;
        return 1;
    }
    return 0;
}

int DEVICEX_CALL devicex_proxy_set_xbox_list_iid(void* proxy, const GUID* iid)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    AcquireSRWLockExclusive(&self->wrap_lock);
    if (iid && range_readable(iid, sizeof(GUID))) {
        self->xbox_list_iid = *iid;
        self->xbox_list_iid_set = 1;
    } else {
        memset(&self->xbox_list_iid, 0, sizeof(self->xbox_list_iid));
        self->xbox_list_iid_set = 0;
    }
    ReleaseSRWLockExclusive(&self->wrap_lock);
    return 1;
}

int DEVICEX_CALL devicex_proxy_get_xbox_list_iid(void* proxy, GUID* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    int set;
    if (!self || !out) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    set = (int)self->xbox_list_iid_set;
    if (set) *out = self->xbox_list_iid;
    ReleaseSRWLockShared(&self->wrap_lock);
    return set;
}

static HRESULT STDMETHODCALLTYPE wrap_qi(void* self_pointer, const IID* riid, void** out)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    void* other = NULL;
    HRESULT hr;
    if (!out) return E_POINTER;
    *out = NULL;
    if (!riid) return E_POINTER;
    if (!wrap || !wrap->real) return E_NOINTERFACE;
    if (wrap->kind == KIND_LIST) {
        const char* name = NULL;
        uint32_t slots = 0;
        int answer_local = 0;
        int refuse_iid = 0;
        struct devicex_proxy* self = wrap->proxy;
        if (list_iid_classify(self, riid, &name, &slots, &answer_local, &refuse_iid)) {
            if (refuse_iid) {
                if (self) InterlockedIncrement(&self->list_qi_refusals);
                if (self) {
                    log_event(self, 0, E_NOINTERFACE, DEVICEX_RETADDR(), riid,
                              "T-LIST-QI refused %s: the console slot map differs from the "
                              "public one, so the wrapper cannot serve it", name);
                }
                return E_NOINTERFACE;
            }
            if (!answer_local) {
                /* Public level: answer only if the wrapped PC object really has
                 * it, so a level the device lacks still fails closed. */
                hr = ((fn_qi)(*(void***)wrap->real)[0])(wrap->real, riid, &other);
                if (FAILED(hr) || !other) {
                    if (self) InterlockedIncrement(&self->list_qi_refusals);
                    return E_NOINTERFACE;
                }
                ((fn_release)(*(void***)wrap->real)[2])(other);
            }
            /* The wrapper covers the Xbox list extension block, so the same
             * pointer serves every list level the PC object supports. */
            ((fn_addref)(*(void***)wrap->real)[1])(wrap->real);
            InterlockedIncrement(&wrap->refcount);
            if (self) {
                InterlockedIncrement(&self->list_qi_answers);
                if (InterlockedCompareExchange(&self->list_qi_logged, 1, 0) == 0) {
                    log_event(self, 0, S_OK, DEVICEX_RETADDR(), riid,
                              "[strict] T-LIST-QI: QueryInterface(%s, %u slots) answered "
                              "with the devicex wrapper%s; later calls counted only",
                              name, slots,
                              answer_local ? " (Xbox IID answered locally)" : "");
                }
            }
            *out = wrap;
            return S_OK;
        }
        /* Unknown IID: fall through to the wrapped object; a rejection is
         * E_NOINTERFACE (fail closed) and is counted as a list QI refusal. */
        hr = ((fn_qi)(*(void***)wrap->real)[0])(wrap->real, riid, &other);
        if (FAILED(hr) || !other) {
            if (wrap->proxy) InterlockedIncrement(&wrap->proxy->list_qi_refusals);
            return E_NOINTERFACE;
        }
        ((fn_release)(*(void***)wrap->real)[2])(other);
        ((fn_addref)(*(void***)wrap->real)[1])(wrap->real);
        InterlockedIncrement(&wrap->refcount);
        *out = wrap;
        return S_OK;
    }
    hr = ((fn_qi)(*(void***)wrap->real)[0])(wrap->real, riid, &other);
    if (FAILED(hr) || !other) return E_NOINTERFACE;
    ((fn_release)(*(void***)wrap->real)[2])(other);
    /* The wrapper's vtable is the real object's chain, so one pointer serves
     * every interface the object supports. */
    ((fn_addref)(*(void***)wrap->real)[1])(wrap->real);
    InterlockedIncrement(&wrap->refcount);
    *out = wrap;
    return S_OK;
}

static ULONG STDMETHODCALLTYPE wrap_addref(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap) return 0;
    if (wrap->real) ((fn_addref)(*(void***)wrap->real)[1])(wrap->real);
    return (ULONG)InterlockedIncrement(&wrap->refcount);
}

/* Drop a wrapper from every place the proxy remembers it, so a released
 * resource can never be dereferenced by a later flush or list replay. */
static void wrap_forget(struct devicex_wrap* wrap)
{
    struct devicex_proxy* proxy;
    struct devicex_wrap* walk;
    uint32_t i;
    if (!wrap) return;
    proxy = wrap->proxy;
    if (!proxy) return;
    AcquireSRWLockExclusive(&proxy->wrap_lock);
    for (i = 0; wrap->in_pending && i < proxy->pending_count; i++) {
        if (proxy->pending[i] == wrap) {
            uint32_t k;
            for (k = i; k + 1 < proxy->pending_count; k++) {
                proxy->pending[k] = proxy->pending[k + 1];
            }
            proxy->pending_count--;
            break;
        }
    }
    for (walk = (wrap->ever_used || wrap->kind == KIND_ALLOCATOR) ? proxy->wraps : NULL;
         walk; walk = walk->next_proxy) {
        uint32_t k;
        if (walk->allocator == wrap) walk->allocator = NULL;
        {
            /* remove every occurrence: list_mark_used's O(1) dedupe is best
             * effort, so a resource can appear more than once */
            uint32_t m = 0;
            for (k = 0; k < walk->used_count; k++)
                if (walk->used[k] != wrap) walk->used[m++] = walk->used[k];
            walk->used_count = m;
        }
    }
    ReleaseSRWLockExclusive(&proxy->wrap_lock);
}

static ULONG STDMETHODCALLTYPE wrap_release(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* proxy;
    void* real;
    LONG count;
    if (!wrap) return 0;
    count = InterlockedDecrement(&wrap->refcount);
    if (count > 0) return (ULONG)count;
    proxy = wrap->proxy;
    real = wrap->real;
    /* version 3.2 cleanup, before the wrapper record is freed. */
    if (wrap->xdesc_heap) {
        devicex_xdesc_destroy_heap((devicex_xdesc_heap*)wrap->xdesc_heap);
        wrap->xdesc_heap = NULL;
    }
    if (wrap->xdesc_console_addr) {
        devicex_xdesc_unregister(wrap->xdesc_console_addr);
        wrap->xdesc_console_addr = 0;
    }
    if (wrap->shadow_tracked && wrap->shadow_real) {
        devicex_cpuup_untrack(wrap->shadow_real);
        wrap->shadow_tracked = 0;
        if (proxy) InterlockedIncrement(&proxy->cpu_upload_untracks);
    }
    if (wrap->linear_upload) {
        free(wrap->linear_upload);
        wrap->linear_upload = NULL;
    }
    if (wrap->tiled_shadow) {
        free(wrap->tiled_shadow);
        wrap->tiled_shadow = NULL;
        wrap->tiled_shadow_size = 0;
    }
    if (wrap->map_fallback_cpu) {
        VirtualFree(wrap->map_fallback_cpu, 0, MEM_RELEASE);
        wrap->map_fallback_cpu = NULL;
        wrap->map_fallback_size = 0;
    }
    wrap_forget(wrap);
    wrap_unlink(wrap);
    wrap_free(wrap);
    if (proxy) InterlockedDecrement(&proxy->wrappers_live);
    if (real) ((fn_release)(*(void***)real)[2])(real);
    return 0;
}

void* DEVICEX_CALL devicex_proxy_unwrap(const void* guest)
{
    struct devicex_wrap* wrap = wrap_from_guest(guest);
    if (wrap) return wrap->real;
    {
        struct devicex_proxy* proxy = live_find(guest);
        if (proxy) return proxy->real;
    }
    return (void*)guest;
}

void* DEVICEX_CALL devicex_proxy_lookup_guest(void* proxy, const void* real)
{
    struct devicex_wrap* wrap = wrap_from_real((void*)real);
    if (wrap && (!proxy || wrap->proxy == (struct devicex_proxy*)proxy)) return wrap;
    if (real) {
        uint32_t i;
        AcquireSRWLockShared(&g_live_lock);
        for (i = 0; i < g_live_count; i++) {
            if (g_live[i] && g_live[i]->real == real &&
                (!proxy || g_live[i] == (struct devicex_proxy*)proxy)) {
                void* guest = (void*)g_live[i];
                ReleaseSRWLockShared(&g_live_lock);
                return guest;
            }
        }
        ReleaseSRWLockShared(&g_live_lock);
    }
    return NULL;
}

int DEVICEX_CALL devicex_proxy_is_wrapper(const void* guest, uint32_t* kind)
{
    struct devicex_wrap* wrap = wrap_from_guest(guest);
    if (wrap) {
        if (kind) *kind = wrap->kind;
        return 1;
    }
    if (live_find(guest)) {
        if (kind) *kind = KIND_DEVICE;
        return 1;
    }
    if (kind) *kind = 0xFFFFFFFFu;
    return 0;
}

HRESULT DEVICEX_CALL devicex_proxy_set_host(void* proxy,
                                            const devicex_host_services* services)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return E_POINTER;
    if (services) {
        if (services->struct_size && services->struct_size < sizeof(*services)) {
            return E_INVALIDARG;
        }
        if (services->version && services->version != DEVICEX_HOST_VERSION) {
            return E_INVALIDARG;
        }
    }
    AcquireSRWLockExclusive(&self->wrap_lock);
    if (services) {
        self->host = *services;
        self->host.struct_size = sizeof(self->host);
        self->host.version = DEVICEX_HOST_VERSION;
        self->host_bound = 1;
    } else {
        host_clear(&self->host);
        self->host_bound = 0;
    }
    ReleaseSRWLockExclusive(&self->wrap_lock);
    return S_OK;
}

int DEVICEX_CALL devicex_proxy_get_host(void* proxy, devicex_host_services* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < sizeof(*out)) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    *out = self->host;
    ReleaseSRWLockShared(&self->wrap_lock);
    out->struct_size = sizeof(*out);
    out->version = DEVICEX_HOST_VERSION;
    return 1;
}

/* ---- version 3.2: detile, device flag byte, integration stats ---------- */

int DEVICEX_CALL devicex_proxy_set_detile(void* proxy, devicex_detile_fn fn, void* user)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    if (!fn && tiled_textures_on(self)) {
        /* Clearing the host callback restores the built-in tools/texture-boot
         * model (fail closed when the tiled-texture flag is off). */
        fn = devicex_texboot_detile_default;
        user = self;
    }
    AcquireSRWLockExclusive(&self->wrap_lock);
    self->detile = fn;
    self->detile_user = user;
    ReleaseSRWLockExclusive(&self->wrap_lock);
    return 1;
}

int DEVICEX_CALL devicex_proxy_get_detile(void* proxy, devicex_detile_fn* fn, void** user)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    if (fn) *fn = self->detile;
    if (user) *user = self->detile_user;
    ReleaseSRWLockShared(&self->wrap_lock);
    return 1;
}

int DEVICEX_CALL devicex_proxy_set_device_flag_byte(void* proxy, uint8_t value)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    self->device_flag_byte = value;
    return 1;
}

int DEVICEX_CALL devicex_proxy_get_device_flag_byte(void* proxy, uint8_t* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self || !out) return 0;
    *out = self->device_flag_byte;
    return 1;
}

int DEVICEX_CALL devicex_proxy_integration_stats_get(void* proxy,
                                                     devicex_integration_stats* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    devicex_xdesc_stats xs;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < sizeof(*out)) return 0;
    memset(out, 0, sizeof(*out));
    out->struct_size = sizeof(*out);
    out->version = DEVICEX_INTEGRATION_STATS_VERSION;
    out->desc_shadow_heaps = (uint32_t)InterlockedCompareExchange(&self->desc_shadow_heaps, 0, 0);
    out->desc_flushes = (uint32_t)InterlockedCompareExchange(&self->desc_flushes, 0, 0);
    out->desc_decoded = (uint32_t)InterlockedCompareExchange(&self->desc_decoded, 0, 0);
    out->desc_traced = (uint32_t)InterlockedCompareExchange(&self->desc_traced, 0, 0);
    out->cpu_upload_tracks = (uint32_t)InterlockedCompareExchange(&self->cpu_upload_tracks, 0, 0);
    out->cpu_upload_flushes = (uint32_t)InterlockedCompareExchange(&self->cpu_upload_flushes, 0, 0);
    out->cpu_upload_untracks = (uint32_t)InterlockedCompareExchange(&self->cpu_upload_untracks, 0, 0);
    out->cpu_upload_gpu_writes = (uint32_t)InterlockedCompareExchange(&self->cpu_upload_gpu_writes, 0, 0);
    out->tiled_shadows = (uint32_t)InterlockedCompareExchange(&self->tiled_shadows, 0, 0);
    out->tiled_refusals = (uint32_t)InterlockedCompareExchange(&self->tiled_refusals, 0, 0);
    out->dxgi_facades = (uint32_t)InterlockedCompareExchange(&self->dxgi_facades, 0, 0);
    out->device_flag_byte = self->device_flag_byte;
    out->xmem_dirty_flushes = (uint32_t)InterlockedCompareExchange(&self->xmem_dirty_flushes, 0, 0);
    out->xmem_dirty_ranges = (uint32_t)InterlockedCompareExchange(&self->xmem_dirty_ranges, 0, 0);
    out->xmem_write_watch_fallbacks =
        (uint32_t)InterlockedCompareExchange(&self->xmem_watch_fallbacks, 0, 0);
    out->safe_feature_queries =
        (uint32_t)InterlockedCompareExchange(&self->safe_feature_queries, 0, 0);
    /* Fold in the module counters so a caller sees decodes/traces even when
     * they happened inside devicex_xdesc. */
    if (self->xdesc_ready) {
        memset(&xs, 0, sizeof(xs));
        devicex_xdesc_get_stats(&xs);
        out->desc_decoded += (uint32_t)(xs.decoded_cbv + xs.decoded_srv + xs.decoded_uav);
        out->desc_traced += (uint32_t)(xs.traced_image + xs.traced_sampler);
    }
    return 1;
}

/* Deep-copy `entries` and every replacement blob into one cache block, publish
 * it as the current translated-DXIL cache, and keep older blocks until destroy
 * (a capture that already looked an entry up may still be reading its bytes). */
static int cache_install(struct devicex_proxy* self,
                         const devicex_dxil_cache_entry* entries, uint32_t count)
{
    struct devicex_cache_block* block;
    devicex_dxil_cache_entry* copy;
    unsigned char* blobs;
    size_t bytes = (size_t)count * sizeof(devicex_dxil_cache_entry);
    uint32_t i;
    if (!self) return 0;
    for (i = 0; i < count; i++) {
        if (entries && entries[i].replacement && entries[i].replacement_size)
            bytes += entries[i].replacement_size;
    }
    block = (struct devicex_cache_block*)calloc(1, sizeof(*block) + bytes);
    if (!block) return 0;
    copy = (devicex_dxil_cache_entry*)(block + 1);
    blobs = (unsigned char*)(copy + count);
    for (i = 0; i < count; i++) {
        copy[i].shader_hash = entries[i].shader_hash;
        copy[i].label = entries[i].label;
        copy[i].flags = entries[i].flags;
        copy[i].replacement_size = 0;
        copy[i].replacement = NULL;
        if (entries[i].replacement && entries[i].replacement_size) {
            memcpy(blobs, entries[i].replacement, entries[i].replacement_size);
            copy[i].replacement = blobs;
            copy[i].replacement_size = entries[i].replacement_size;
            blobs += entries[i].replacement_size;
        }
    }
    block->entries = copy;
    block->count = count;
    AcquireSRWLockExclusive(&self->wrap_lock);
    block->next = self->cache_blocks;
    self->cache_blocks = block;
    self->cache = copy;
    self->cache_count = count;
    ReleaseSRWLockExclusive(&self->wrap_lock);
    return 1;
}

int DEVICEX_CALL devicex_proxy_set_dxil_cache(void* proxy,
                                              const devicex_dxil_cache_entry* entries,
                                              uint32_t count)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    return cache_install(self, entries, count);
}

int DEVICEX_CALL devicex_proxy_set_dump_dir(void* proxy, const char* path)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    AcquireSRWLockExclusive(&self->wrap_lock);
    self->dump_dir[0] = '\0';
    if (path && path[0]) snprintf(self->dump_dir, sizeof(self->dump_dir), "%s", path);
    ReleaseSRWLockExclusive(&self->wrap_lock);
    if (self->dump_dir[0]) CreateDirectoryA(self->dump_dir, NULL);
    return 1;
}

/* ---- persistent hot-swappable shader cache ------------------------------ */

/* Re-scan the cache directory and publish the valid entries as the
 * translated-DXIL cache.  `force` bypasses the 250 ms throttle the automatic
 * path uses before a PSO capture.  Adding, replacing or deleting a
 * <sha256>.dxil + <sha256>.meta pair is picked up here; no rebuild. */
static void shader_cache_publish(struct devicex_proxy* self, int force)
{
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    sc_devicex_entry* rows = NULL;
    devicex_dxil_cache_entry* out = NULL;
    uint32_t n, used = 0, i;
    int events;
    if (!self || !self->shader_cache_open) return;
    if (!force && self->shader_cache_last_ms &&
        GetTickCount64() - self->shader_cache_last_ms < 250u)
        return;
    AcquireSRWLockExclusive(&self->shader_cache_lock);
    events = sc_cache_refresh(&self->shader_cache);
    self->shader_cache_last_ms = GetTickCount64();
    if (events > 0) {
        InterlockedIncrement(&self->shader_cache_refreshes);
        self->shader_cache_added += (LONG)self->shader_cache.last_added;
        self->shader_cache_changed += (LONG)self->shader_cache.last_changed;
        self->shader_cache_removed += (LONG)self->shader_cache.last_removed;
        self->shader_cache_generation = self->shader_cache.generation;
    }
    if (!force && self->shader_cache_published &&
        self->shader_cache_generation == self->shader_cache.generation) {
        /* Nothing changed since the last scan: keep the installed block (each
         * publish retires a block until destroy, so do not allocate needlessly). */
        self->shader_cache_shape_stubs = (LONG)self->shader_cache.shape_stubs;
        self->shader_cache_shape_skipped =
            (LONG)sc_cache_skipped_shape_stubs(&self->shader_cache);
        ReleaseSRWLockExclusive(&self->shader_cache_lock);
        return;
    }
    n = self->shader_cache.count;
    if (n) {
        rows = (sc_devicex_entry*)calloc(n, sizeof(*rows));
        out = (devicex_dxil_cache_entry*)calloc(n, sizeof(*out));
    }
    if (n == 0 || (rows && out)) {
        used = n ? sc_cache_fill_devicex(&self->shader_cache, rows, n) : 0;
        for (i = 0; i < used; i++) {
            out[i].shader_hash = rows[i].shader_hash;
            out[i].replacement = rows[i].replacement;
            out[i].replacement_size = rows[i].replacement_size;
            out[i].label = rows[i].label;
            out[i].flags = rows[i].flags;
        }
        cache_install(self, out, used);
        self->shader_cache_published = 1;
        self->shader_cache_shape_stubs = (LONG)self->shader_cache.shape_stubs;
        self->shader_cache_shape_skipped =
            (LONG)sc_cache_skipped_shape_stubs(&self->shader_cache);
    }
    free(rows);
    free(out);
    ReleaseSRWLockExclusive(&self->shader_cache_lock);
#else
    (void)self;
    (void)force;
#endif
}

int DEVICEX_CALL devicex_proxy_load_shader_cache(void* proxy, const char* directory,
                                                 uint32_t flags)
{
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    uint32_t sc_flags = SC_FLAG_CHECK_CHECKSUM;
    if (!self) return 0;
    if (flags & DEVICEX_FLAG_ALLOW_SHAPE_STUB) sc_flags |= SC_FLAG_ALLOW_SHAPE_STUB;
    AcquireSRWLockExclusive(&self->shader_cache_lock);
    if (self->shader_cache_open) {
        sc_cache_close(&self->shader_cache);
        self->shader_cache_open = 0;
    }
    self->shader_cache_dir[0] = '\0';
    self->shader_cache_flags = 0;
    self->shader_cache_last_ms = 0;
    self->shader_cache_published = 0;
    self->shader_cache_generation = 0;
    if (!directory || !directory[0]) {
        ReleaseSRWLockExclusive(&self->shader_cache_lock);
        cache_install(self, NULL, 0);
        return 1;
    }
    if (sc_cache_open(&self->shader_cache, directory, sc_flags) != 0) {
        ReleaseSRWLockExclusive(&self->shader_cache_lock);
        return 0;
    }
    self->shader_cache_open = 1;
    self->shader_cache_flags = sc_flags;
    snprintf(self->shader_cache_dir, sizeof(self->shader_cache_dir), "%s", directory);
    ReleaseSRWLockExclusive(&self->shader_cache_lock);
    shader_cache_publish(self, 1);
    return 1;
#else
    (void)proxy;
    (void)directory;
    (void)flags;
    return 0;
#endif
}

int DEVICEX_CALL devicex_proxy_refresh_shader_cache(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    if (!self->shader_cache_open) return 0;
    shader_cache_publish(self, 1);
    return 1;
#else
    return 0;
#endif
}

int DEVICEX_CALL devicex_proxy_shader_cache_stats(void* proxy,
                                                  devicex_shader_cache_stats* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < sizeof(*out)) return 0;
    memset(out, 0, sizeof(*out));
    out->struct_size = sizeof(*out);
    out->version = 1;
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    AcquireSRWLockShared(&self->shader_cache_lock);
    out->open = (uint32_t)self->shader_cache_open;
    out->entries = self->shader_cache_open ? self->shader_cache.count : 0;
    out->flags = self->shader_cache_flags;
    out->generation = self->shader_cache_generation;
    out->last_refresh_ms = self->shader_cache_last_ms;
    snprintf(out->directory, sizeof(out->directory), "%s", self->shader_cache_dir);
    ReleaseSRWLockShared(&self->shader_cache_lock);
    out->refreshes = (uint32_t)InterlockedCompareExchange(&self->shader_cache_refreshes, 0, 0);
    out->additions = (uint32_t)InterlockedCompareExchange(&self->shader_cache_added, 0, 0);
    out->changes = (uint32_t)InterlockedCompareExchange(&self->shader_cache_changed, 0, 0);
    out->removals = (uint32_t)InterlockedCompareExchange(&self->shader_cache_removed, 0, 0);
    out->shape_stubs = (uint32_t)InterlockedCompareExchange(&self->shader_cache_shape_stubs, 0, 0);
    out->shape_skipped = (uint32_t)InterlockedCompareExchange(&self->shader_cache_shape_skipped, 0, 0);
    /* Report the rows actually published (not the raw directory count). */
    out->entries = self->cache_count;
#else
    (void)self;
#endif
    return 1;
}


/* ---- refusal stubs (device slots without a PC equivalent, child slots
 *      beyond the PC interface) ------------------------------------------ */

static HRESULT STDMETHODCALLTYPE stub_refuse(void* self_pointer,
                                             const struct devicex_stub_info* info)
{
    void* ret = DEVICEX_RETADDR();
    struct devicex_proxy* proxy = info ? info->proxy : NULL;
    (void)self_pointer;
    if (proxy) {
        if (is_probe(proxy) &&
            (info->kind == KIND_LIST || info->kind == KIND_QUEUE ||
             (info->kind == KIND_DEVICE && info->slot != SLOT_XBOX_DESERIALIZE_CS_X))) {
            static volatile LONG unimpl_log = 0;
            if (InterlockedIncrement(&unimpl_log) <= 16) {
                log_event(proxy, info->slot * 8u, S_OK, ret, NULL,
                          "[probe] %s slot %u (+0x%X) unimplemented -> S_OK",
                          g_kind_names[info->kind < KIND_COUNT ? info->kind : 0],
                          info->slot, info->slot * 8u);
            }
            return S_OK;
        }
        InterlockedIncrement(&proxy->unknown_slot_refusals);
        InterlockedIncrement(&proxy->refusals);
        log_event(proxy, info->slot * 8u, E_NOTIMPL, ret, NULL,
                  "%s slot %u (+0x%X) has no PC equivalent: refused (unknown slot)",
                  g_kind_names[info->kind < KIND_COUNT ? info->kind : 0],
                  info->slot, info->slot * 8u);
    }
    return E_NOTIMPL;
}

/* mov rdx, info ; mov rax, stub_refuse ; jmp rax */
static void emit_stub(unsigned char* code, const void* info, const void* handler)
{
    memset(code, 0xCC, DEVICEX_THUNK_STRIDE);
    code[0] = 0x48; code[1] = 0xBA;
    memcpy(code + 2, &info, sizeof(info));
    code[10] = 0x48; code[11] = 0xB8;
    memcpy(code + 12, &handler, sizeof(handler));
    code[20] = 0xFF; code[21] = 0xE0;
}

/* ---- child wrappers ------------------------------------------------------ */

/* Xbox-ABI descriptor-heap start handles: value in RAX, no hidden pointer.
 * T-HEAP-START-RAX / T-HEAP-GPU-START-RAX. */
static void note_heap_rax(struct devicex_wrap* wrap, uint32_t slot, void* ret)
{
    struct devicex_proxy* proxy = wrap ? wrap->proxy : NULL;
    if (!proxy) return;
    InterlockedIncrement(&proxy->heap_rax_returns);
    if (InterlockedCompareExchange(&proxy->heap_rax_logged, 1, 0) == 0) {
        log_event(proxy, slot * 8u, S_OK, ret, NULL,
                  "[strict] T-HEAP-START-RAX: descriptor-heap slot %u returned in RAX "
                  "(Xbox convention; first call, later calls counted only)", slot);
    }
}

static UINT64 STDMETHODCALLTYPE heap_cpu_start_rax(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    UINT64 handle = 0;
    if (!wrap || !wrap->real) return 0;
    if (wrap->xdesc_heap) {
        /* Console handle = the address of the shadow memory. */
        handle = devicex_xdesc_cpu_start((devicex_xdesc_heap*)wrap->xdesc_heap);
        note_heap_rax(wrap, 9, DEVICEX_RETADDR());
        return handle;
    }
    ((fn_ret_ptr)(*(void***)wrap->real)[9])(wrap->real, &handle);
    note_heap_rax(wrap, 9, DEVICEX_RETADDR());
    return handle;
}

static UINT64 STDMETHODCALLTYPE heap_gpu_start_rax(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    UINT64 handle = 0;
    if (!wrap || !wrap->real) return 0;
    if (wrap->xdesc_heap) {
        handle = devicex_xdesc_gpu_start((devicex_xdesc_heap*)wrap->xdesc_heap);
        note_heap_rax(wrap, 10, DEVICEX_RETADDR());
        return handle;
    }
    ((fn_ret_ptr)(*(void***)wrap->real)[10])(wrap->real, &handle);
    note_heap_rax(wrap, 10, DEVICEX_RETADDR());
    return handle;
}

static uint32_t child_pc_slots(void* object, uint32_t kind)
{
    void** vtable = *(void***)object;
    fn_qi qi = (fn_qi)vtable[0];
    fn_release release = (fn_release)vtable[2];
    void* other = NULL;
    size_t i;
    switch (kind) {
    case KIND_HEAP: return 11;
    case KIND_ALLOCATOR: return 9;
    case KIND_QUEUE: return 19;
    case KIND_PIPELINE: return 8;
    case KIND_RESOURCE:
        if (SUCCEEDED(qi(object, &devicex_iid_ID3D12Resource2_v, &other)) && other) {
            release(other); return 17;
        }
        if (SUCCEEDED(qi(object, &devicex_iid_ID3D12Resource1_v, &other)) && other) {
            release(other); return 16;
        }
        return 15;
    case KIND_FENCE:
        if (SUCCEEDED(qi(object, &devicex_iid_ID3D12Fence1_v, &other)) && other) {
            release(other); return 12;
        }
        return 11;
    case KIND_LIST:
        for (i = 0; i < sizeof(devicex_list_levels) / sizeof(devicex_list_levels[0]); i++) {
            other = NULL;
            if (SUCCEEDED(qi(object, &devicex_list_levels[i].iid, &other)) && other) {
                release(other);
                return devicex_list_levels[i].slots;
            }
        }
        return 9;
    }
    return 3;
}

/* ---- resource view offset handling ------------------------------------- */

/* A placed-at-VA resource is a view of the host's XMem backing resource at
 * xmem_offset.  A buffer view's FirstElement is relative to the allocation, so
 * it must be shifted by the allocation offset in the backing resource. */
static HRESULT adjust_buffer_view(struct devicex_wrap* resource, uint32_t dimension,
                                  uint32_t format, uint64_t* first_element,
                                  uint32_t* num_elements, uint32_t structure_stride,
                                  const char* what)
{
    uint64_t offset = resource->res.xmem_offset;
    uint64_t shift;
    uint32_t element_bytes;
    (void)num_elements;
    if (!resource || offset == 0) return S_OK;
    if (dimension != DX_VIEW_DIMENSION_BUFFER) {
        return refuse(resource->proxy, 0, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "%s refused: the resource is placed at guest VA 0x%llX inside its "
                      "backing resource (+0x%llX) and is not a buffer view",
                      what, (unsigned long long)resource->res.xmem_gpu_va,
                      (unsigned long long)offset);
    }
    element_bytes = structure_stride ? structure_stride : dxgi_format_bytes(format);
    if (!element_bytes) {
        return refuse(resource->proxy, 0, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "%s refused: the buffer view format %u has no element size, so the "
                      "allocation offset cannot be applied", what, format);
    }
    if (offset % element_bytes) {
        return refuse(resource->proxy, 0, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "%s refused: allocation offset 0x%llX is not a multiple of the "
                      "%u-byte element", what, (unsigned long long)offset, element_bytes);
    }
    shift = offset / element_bytes;
    if (*first_element > ~(uint64_t)0 - shift) {
        return refuse(resource->proxy, 0, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                      "%s refused: FirstElement overflow", what);
    }
    *first_element += shift;
    InterlockedIncrement(&resource->proxy->descriptors_adjusted);
    return S_FALSE;
}

static void wrap_install_resource(struct devicex_wrap* wrap);
static void wrap_install_heap(struct devicex_wrap* wrap);
static void wrap_install_allocator(struct devicex_wrap* wrap);
static void wrap_install_queue(struct devicex_wrap* wrap);
static void wrap_install_list(struct devicex_wrap* wrap);

static uint64_t* STDMETHODCALLTYPE fence_completed_ptr(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap) return NULL;
    if (wrap->real) {
        typedef UINT64 (STDMETHODCALLTYPE* fn_get_val)(void*);
        UINT64 v = ((fn_get_val)(*(void***)wrap->real)[8])(wrap->real);
        if (v > wrap->fence_value) wrap->fence_value = v;
    }
    return &wrap->fence_value;
}

static HRESULT STDMETHODCALLTYPE fence_cpu_signal(void* self_pointer, UINT64 value)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    HRESULT hr;
    if (!wrap || !wrap->real) return E_POINTER;
    hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, UINT64))(*(void***)wrap->real)[10])(
        wrap->real, value);
    if (SUCCEEDED(hr) && value > wrap->fence_value) wrap->fence_value = value;
    return hr;
}

static void wrap_install_fence(struct devicex_wrap* wrap)
{
    if (!wrap || !wrap->proxy || !is_xbox(wrap->proxy)) return;
    if (wrap->total_slots > 10u) wrap->vtable[10] = (void*)fence_cpu_signal;
    if (wrap->total_slots > 11u) wrap->vtable[11] = (void*)fence_completed_ptr;
    if (wrap->total_slots > 12u) wrap->vtable[12] = (void*)fence_completed_ptr;
}

static void wrap_install(struct devicex_wrap* wrap)
{
    if (!wrap) return;
    switch (wrap->kind) {
    case KIND_HEAP: wrap_install_heap(wrap); break;
    case KIND_ALLOCATOR: wrap_install_allocator(wrap); break;
    case KIND_RESOURCE: wrap_install_resource(wrap); break;
    case KIND_QUEUE: wrap_install_queue(wrap); break;
    case KIND_LIST: wrap_install_list(wrap); break;
    case KIND_FENCE: wrap_install_fence(wrap); break;
    default: break;
    }
}

/* ---- ID3D12Resource wrapper -------------------------------------------- */

static HRESULT STDMETHODCALLTYPE res_map(void* self_pointer, UINT subresource,
                                         const void* read_range, void** data)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    HRESULT hr;
    void* mapped = NULL;
    if (!wrap || !wrap->real) return E_POINTER;
    if (wrap->map_fallback_cpu) {
        if (data) *data = wrap->map_fallback_cpu;
        wrap->res_pending_flush = 1;
        wrap_mark_pending(self, wrap);
        return S_OK;
    }
    hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, UINT, const void*, void**))
              (*(void***)wrap->real)[8])(wrap->real, subresource, read_range, data ? &mapped : NULL);
    if (FAILED(hr) || (data && !mapped)) {
        if (wrap->res.xmem_cpu && range_readable(wrap->res.xmem_cpu, 16)) {
            if (data) *data = wrap->res.xmem_cpu;
            wrap->res_pending_flush = 1;
            wrap_mark_pending(self, wrap);
            return S_OK;
        }
        /* Xbox Scarlett UMA allows ID3D12Resource::Map() on DEFAULT/committed/
         * placed textures & buffers (e.g., Bink Y/cR/cB planes locked via
         * grcTexture::LockRect before BinkRegisterFrameBuffers).  PC D3D12
         * refuses Map() on non-CPU-accessible heaps.  Lazily back the resource
         * with a persistent RW CPU shadow buffer and track it via cpuup. */
        if (self && self->real && self->real_vtable) {
            uint64_t size = 0;
            uint64_t desc_buf[8];
            memset(desc_buf, 0, sizeof(desc_buf));
            ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[10])(
                wrap->real, desc_buf);
            if (self->real_slots > SLOT_GET_RESOURCE_ALLOC_INFO &&
                self->real_vtable[SLOT_GET_RESOURCE_ALLOC_INFO]) {
                uint64_t alloc_info[2] = { 0, 0 };
                ((void* (STDMETHODCALLTYPE*)(void*, void*, UINT64, UINT64, const void*))
                     self->real_vtable[SLOT_GET_RESOURCE_ALLOC_INFO])(
                    self->real, alloc_info, 0, 1, desc_buf);
                size = alloc_info[0];
            }
            if (self->real_slots > SLOT_GET_COPYABLE_FOOTPRINTS &&
                self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS]) {
                uint64_t fp_total = 0;
                uint16_t mips = 1u, depth = 1u;
                uint32_t dim = 0u, nsub;
                memcpy(&dim, (const unsigned char*)desc_buf + 0, 4);
                memcpy(&depth, (const unsigned char*)desc_buf + 0x1c, 2);
                memcpy(&mips, (const unsigned char*)desc_buf + 0x1e, 2);
                if (!mips) mips = 1u;
                if (!depth) depth = 1u;
                nsub = (dim == 4u) ? (uint32_t)mips : ((uint32_t)mips * (uint32_t)depth);
                if (nsub > 0u && nsub <= 4096u) {
                    ((void (STDMETHODCALLTYPE*)(void*, const void*, UINT, UINT, UINT64,
                                                void*, void*, void*, UINT64*))
                         self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS])(
                        self->real, desc_buf, 0, nsub, 0, NULL, NULL, NULL, &fp_total);
                    if (fp_total > size && fp_total <= (256ull << 20)) size = fp_total;
                }
            }
            if (read_range && range_readable(read_range, 16)) {
                uint64_t rr_end = 0;
                memcpy(&rr_end, (const unsigned char*)read_range + 8, 8);
                if (rr_end > size && rr_end <= (256ull << 20)) size = rr_end;
            }
            if (size == 0) {
                uint64_t w = wrap->res.width ? wrap->res.width : 1ull;
                uint64_t h = wrap->res.height ? (uint64_t)wrap->res.height : 1ull;
                size = w * h * 4ull;
            }
            if (size < 65536ull) size = 65536ull;
            if (size <= (256ull << 20)) {
                void* cpu = VirtualAlloc(NULL, (SIZE_T)size, MEM_COMMIT | MEM_RESERVE,
                                         PAGE_READWRITE);
                if (cpu) {
                    void* prev = InterlockedCompareExchangePointer(&wrap->map_fallback_cpu, cpu, NULL);
                    if (prev) {
                        VirtualFree(cpu, 0, MEM_RELEASE);
                        cpu = prev;
                    } else {
                        int tracked = 0;
                        wrap->map_fallback_size = size;
                        if (cpu_upload_on(self) && wrap->res.dimension >= 2u &&
                            !(wrap->res.flags & 7u) && !wrap->shadow_tracked) {
                            if (SUCCEEDED(devicex_cpuup_track(self->real, wrap->real, cpu,
                                                              (size_t)size, NULL,
                                                              wrap->res.pc_state))) {
                                wrap->shadow_real = wrap->real;
                                wrap->shadow_tracked = 1;
                                trk_list_add(wrap);
                                wrap->shadow_last_state = wrap->res.pc_state;
                                tracked = 1;
                                InterlockedIncrement(&self->cpu_upload_tracks);
                            }
                        }
                        {
                            static volatile LONG mlog = 0;
                            LONG n = InterlockedIncrement(&mlog);
                            if (n <= 32) {
                                log_event(self, 8u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                                          "res_map.uma_fallback #%ld: dim=%u %llux%u fmt=%u flags=0x%x "
                                          "sub=%u size=0x%llx pc_hr=0x%08lX tracked=%d -> %p",
                                          (long)n, wrap->res.dimension,
                                          (unsigned long long)wrap->res.width,
                                          wrap->res.height, wrap->res.format,
                                          wrap->res.flags, subresource,
                                          (unsigned long long)size, (unsigned long)hr,
                                          tracked, cpu);
                            }
                        }
                    }
                    if (data) *data = cpu;
                    wrap->res_pending_flush = 1;
                    wrap_mark_pending(self, wrap);
                    return S_OK;
                }
            }
        }
        if (data) *data = mapped;
        return hr;
    }
    if (data) {
        *data = (unsigned char*)mapped + (size_t)wrap->res.xmem_offset;
    }
    wrap->res_pending_flush = 1;
    wrap_mark_pending(self, wrap);
    return hr;
}

static HRESULT STDMETHODCALLTYPE res_unmap(void* self_pointer, UINT subresource,
                                           const void* written_range)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    if (!wrap || !wrap->real) return E_POINTER;
    wrap->res_pending_flush = 1;
    wrap_mark_pending(self, wrap);
    if (wrap->map_fallback_cpu) return S_OK;
    return ((HRESULT (STDMETHODCALLTYPE*)(void*, UINT, const void*))
                (*(void***)wrap->real)[9])(wrap->real, subresource, written_range);
}

static UINT64 STDMETHODCALLTYPE res_gpu_va(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return 0;
    if (wrap->res.xmem_gpu_va) return wrap->res.xmem_gpu_va;
    {
        UINT64 va = ((UINT64 (STDMETHODCALLTYPE*)(void*))(*(void***)wrap->real)[11])(wrap->real);
        if (!va && wrap->res.dimension != 1u && wrap->proxy) {
            /* PC returns 0 for textures; the console returns the address the
             * title then hands to CPU code (e.g. Bink planes). */
            static volatile LONG zlog = 0;
            if (InterlockedIncrement(&zlog) <= 40)
                log_event(wrap->proxy, 11u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                          "res.gpu_va.zero #%ld: texture dim=%u %llux%u fmt=%u flags=0x%x pc_va=0 "
                          "(console would return a CPU-visible VA)",
                          (long)zlog, wrap->res.dimension, (unsigned long long)wrap->res.width,
                          wrap->res.height, wrap->res.format, wrap->res.flags);
        }
        return va;
    }
}

static void wrap_install_resource(struct devicex_wrap* wrap)
{
    wrap->vtable[8] = (void*)res_map;
    wrap->vtable[9] = (void*)res_unmap;
    wrap->vtable[11] = (void*)res_gpu_va;
}

/* ---- ID3D12DescriptorHeap wrapper -------------------------------------- */

static void wrap_install_heap(struct devicex_wrap* wrap)
{
    struct devicex_proxy* self = wrap->proxy;
    if (is_xbox(self)) {
        wrap->vtable[9] = (void*)heap_cpu_start_rax;
        wrap->vtable[10] = (void*)heap_gpu_start_rax;
    }
}

/* ---- ID3D12CommandAllocator wrapper ------------------------------------ */

/* Xbox ID3D12CommandAllocator slot 9 (+0x48) = SetOutOfMemoryCallback.
 * RAGE calls it once per allocator while it builds its allocator pool
 * (1,280+ calls at boot), so a generic refusal is not acceptable.
 *
 * PC slot 9 of the same object is ID3D12CommandAllocator1::
 * SetBackgroundProcessingMode - a different method with a different argument -
 * so the call is NEVER forwarded.  The handler records the callback and its
 * context per allocator and returns S_OK.  The callback is never invoked: the
 * PC device reports allocation failure through E_OUTOFMEMORY, and invoking an
 * unmeasured console callback signature would be a guess.  That makes this a
 * safe no-op with the Xbox argument shape (callback, context). */
static HRESULT STDMETHODCALLTYPE alloc_set_oom_callback(void* self_pointer,
                                                        void* callback, void* context)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    if (!wrap || !wrap->real) return E_POINTER;
    wrap->oom_callback = callback;
    wrap->oom_context = context;
    if (self) {
        InterlockedIncrement(&self->allocator_oom_callbacks);
        if (InterlockedCompareExchange(&self->oom_logged, 1, 0) == 0) {
            log_event(self, 9u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                      "[strict] T-ALLOC-OOM-CALLBACK: allocator slot 9 recorded "
                      "(callback %p, context %p) on the first of many calls; recorded, "
                      "never invoked (the PC device reports OOM through HRESULTs)",
                      callback, context);
        }
    }
    return S_OK;
}

static void wrap_install_allocator(struct devicex_wrap* wrap)
{
    /* Slot 9 is past the base PC ID3D12CommandAllocator interface, so it was a
     * refusal stub; replace it with the Xbox OOM-callback handler. */
    wrap->vtable[9] = (void*)alloc_set_oom_callback;
}

/* ---- ID3D12PipelineState wrapper --------------------------------------- */

/* Pipeline state has no object arguments; the generated thunks forward every
 * PC slot.  The wrapper still exists so the proxy can record and look up PSOs
 * by their guest pointer. */

/* ---- ID3D12CommandQueue wrapper ---------------------------------------- */

/* Dirty-page staging flush.  A guest span allocated with MEM_WRITE_WATCH lets
 * GetWriteWatch name the pages the title wrote since the last submission, so
 * only those allocation-relative ranges are copied to the GPU mirror.  When
 * write watch is unavailable (the allocation was not made with it, or the
 * span is larger than the page-list bound) the whole allocation is flushed,
 * which is the version-3 behaviour. */
#define DEVICEX_WRITE_WATCH_MAX_PAGES 65536u

static int xmem_flush_one(struct devicex_proxy* self, struct devicex_wrap* resource)
{
    void* cpu = resource->res.xmem_cpu;
    size_t size = (size_t)resource->res.xmem_size;
    SYSTEM_INFO si;
    uint64_t page, base, end, span;
    ULONG_PTR max_pages;
    void** addrs;
    ULONG_PTR count;
    DWORD gran = 0;
    uint32_t ranges = 0;
    int failed = 0;

    if (!cpu || !size || !self->host.xmem_flush) return 0;
    if (resource->res.reserved == 2u) {
        /* Write watch was already found unavailable: whole-resource flush. */
        return self->host.xmem_flush(cpu, size) == 0 ? 1 : 0;
    }
    GetSystemInfo(&si);
    page = si.dwPageSize ? (uint64_t)si.dwPageSize : 4096u;
    base = (uint64_t)(uintptr_t)cpu & ~(page - 1u);
    end = (uint64_t)(uintptr_t)cpu + size;
    span = end - base;
    max_pages = (ULONG_PTR)((span + page - 1u) / page);
    if (max_pages == 0) max_pages = 1;
    if (max_pages > DEVICEX_WRITE_WATCH_MAX_PAGES) {
        /* A page list this large costs more than the copy; use the
         * whole-resource path and say so once per resource. */
        resource->res.reserved = 2u;
        InterlockedIncrement(&self->xmem_watch_fallbacks);
        return self->host.xmem_flush(cpu, size) == 0 ? 1 : 0;
    }
    addrs = (void**)malloc((size_t)max_pages * sizeof(void*));
    if (!addrs) return self->host.xmem_flush(cpu, size) == 0 ? 1 : 0;
    count = max_pages;
    if (GetWriteWatch(WRITE_WATCH_FLAG_RESET, (void*)(uintptr_t)base, (SIZE_T)span,
                      addrs, &count, &gran) != 0) {
        /* The guest span was not allocated with MEM_WRITE_WATCH. */
        resource->res.reserved = 2u;
        InterlockedIncrement(&self->xmem_watch_fallbacks);
        free(addrs);
        return self->host.xmem_flush(cpu, size) == 0 ? 1 : 0;
    }
    resource->res.reserved = 1u;
    {
        ULONG_PTR i = 0;
        while (i < count) {
            uint64_t rstart = (uint64_t)(uintptr_t)addrs[i];
            uint64_t rend = rstart + (gran ? gran : page);
            ULONG_PTR j = i + 1;
            while (j < count) {
                uint64_t a = (uint64_t)(uintptr_t)addrs[j];
                uint64_t aend = a + (gran ? gran : page);
                if (a > rend) break;
                if (aend > rend) rend = aend;
                j++;
            }
            if (rstart < (uint64_t)(uintptr_t)cpu) rstart = (uint64_t)(uintptr_t)cpu;
            if (rend > end) rend = end;
            if (rend > rstart) {
                if (self->host.xmem_flush((void*)(uintptr_t)rstart,
                                          (size_t)(rend - rstart)) == 0) {
                    ranges++;
                } else {
                    failed = 1;
                }
            }
            i = j;
        }
    }
    free(addrs);
    if (ranges) {
        InterlockedIncrement(&self->xmem_dirty_flushes);
        InterlockedAdd(&self->xmem_dirty_ranges, (LONG)ranges);
    }
    if (failed) {
        /* A range flush failed after the dirty list was reset: redo the whole
         * span so no guest write is lost. */
        if (self->host.xmem_flush(cpu, size) == 0) ranges++;
        InterlockedIncrement(&self->xmem_watch_fallbacks);
    }
    return (int)ranges;
}

/* Flush every pending XMem staging resource before GPU work.  Returns S_OK, or
 * E_NOTIMPL when a flush is needed but no host service is bound. */
static volatile LONGLONG g_perf_cpuup_qpc = 0;
static volatile LONGLONG g_perf_prep_qpc = 0;
static volatile LONGLONG g_perf_gpuwait_qpc = 0;
static volatile LONGLONG g_perf_draw_qpc = 0;
static volatile LONGLONG g_perf_ia_qpc = 0;
static volatile LONGLONG g_perf_va_qpc = 0;
static volatile LONGLONG g_perf_d3d_qpc = 0;
static volatile LONGLONG g_perf_pres_qpc = 0;
static volatile LONGLONG g_perf_xmem_qpc = 0;
static volatile LONGLONG g_perf_xdesc_qpc = 0;
static volatile LONGLONG g_perf_note_qpc = 0;
static volatile LONGLONG g_perf_exec_qpc = 0;
static volatile LONGLONG g_perf_mark_qpc = 0;
static volatile LONGLONG g_perf_defer_qpc = 0;
static volatile LONGLONG g_perf_submit_qpc = 0;
static volatile LONGLONG g_perf_tail_qpc = 0;
static volatile LONG g_perf_exec_calls = 0;
static volatile LONG g_a8_rt_seen = 0;

static HRESULT flush_pending_xmem(struct devicex_proxy* self, uint32_t slot_offset)
{
    uint32_t pending = 0;
    uint32_t flushed = 0;
    uint32_t k;
    if (!self) return E_POINTER;
    AcquireSRWLockShared(&self->wrap_lock);
    pending = self->pending_count;
    ReleaseSRWLockShared(&self->wrap_lock);
    if (!pending) return S_OK;
    AcquireSRWLockExclusive(&self->wrap_lock);
    for (k = 0; k < self->pending_count; k++) {
        struct devicex_wrap* resource = self->pending[k];
        resource->in_pending = 0;
        if (!resource->res.xmem_cpu) continue;
        if (resource->res.xmem_cpu_visible || resource->res.xmem_backend == 2u) continue;
        if (self->is_uma) continue;
        if (!self->host.xmem_flush) {
            ReleaseSRWLockExclusive(&self->wrap_lock);
            return refuse(self, slot_offset, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                          "ExecuteCommandLists refused: %u XMem staging resource(s) need a "
                          "CPU->GPU flush but no xmem_flush host service is bound", pending);
        }
        if (self->host.xmem_set_state) {
            self->host.xmem_set_state(resource->res.xmem_cpu, resource->res.pc_state);
        }
        flushed += (uint32_t)xmem_flush_one(self, resource);
        resource->res_pending_flush = 0;
    }
    self->pending_count = 0;
    ReleaseSRWLockExclusive(&self->wrap_lock);
    if (flushed) {
        InterlockedAdd(&self->xmem_flushes, (LONG)flushed);
        log_event(self, slot_offset, S_OK, DEVICEX_RETADDR(), NULL,
                  "[strict] T-XMEM-STAGING-FLUSH: %u CPU->GPU flush(es) before the GPU work "
                  "(staging backend, not ReBAR/UMA; dirty-page ranges when write watch is "
                  "available)", flushed);
    }
    return S_OK;
}

extern void devicex_capture_info_queue(void* device, const char* path);
extern void devicex_capture_info_queue_force(void* device, const char* path);
extern void devicex_capture_dred(void* device, const char* path);

/* Debug-layer dump: at a successful native wait, drain the info queue to
 * <DEVICEX_PRESENTX_FRAME_DIR>/d3d12-debug.log (bounded call count; the
 * helper itself stops accepting lines process-wide). */
static void debug_info_queue_dump(struct devicex_proxy* self)
{
    static volatile LONG iq_calls = 0;
    const char* dbg_dir;
    char iqpath[300];
    int wn;
    if (!env_flag("GDKHOST_D3D12_DEBUG")) return;
    dbg_dir = getenv("DEVICEX_PRESENTX_FRAME_DIR");
    if (!dbg_dir) return;
    if (InterlockedIncrement(&iq_calls) > 16) return;
    wn = snprintf(iqpath, sizeof(iqpath), "%s/d3d12-debug.log", dbg_dir);
    if (wn > 0 && (size_t)wn < sizeof(iqpath))
        devicex_capture_info_queue(self->real, iqpath);
}

/* One-shot forced dump on a device removal: bypasses both the call counter
 * and the helper's line cap so the messages around the failing submit are
 * always captured. */
static void debug_info_queue_dump_removed(struct devicex_proxy* self)
{
    static volatile LONG did = 0;
    const char* dbg_dir;
    char iqpath[300];
    int wn;
    if (InterlockedCompareExchange(&did, 1, 0) != 0) return;
    dbg_dir = getenv("DEVICEX_PRESENTX_FRAME_DIR");
    if (!dbg_dir) return;
    wn = snprintf(iqpath, sizeof(iqpath), "%s/d3d12-debug.log", dbg_dir);
    if (wn > 0 && (size_t)wn < sizeof(iqpath)) {
        log_event(self, 40u * 8u, S_OK, NULL, NULL,
                  "debug.infoqueue: forced dump after device removal");
        if (env_flag("GDKHOST_D3D12_DRED"))
            devicex_capture_dred(self->real, iqpath);
        devicex_capture_info_queue_force(self->real, iqpath);
    }
}

#if defined(DEVICEX_HAVE_LOGICAL)
static void logical_offscreen_report(const void* const* lists, UINT count);

/* Track submissions that recorded per-draw logical snapshot binders.  A list's
 * snapshot descriptors stay alive until the queue's fence wait drains them;
 * list_reset only reuses slots while logical_inflight is zero. */
static void logical_inflight_add(const void* const* lists, UINT count, LONG delta)
{
    UINT i;
    for (i = 0; i < count; i++) {
        struct devicex_wrap* lw = wrap_from_guest(lists[i]);
        if (!lw) continue;
        if (delta > 0) lw->dbg_execs++;
        if (delta > 0) {
            if (lw->logical_draw_next != 0)
                InterlockedExchangeAdd(&lw->logical_inflight, delta);
        } else if (InterlockedCompareExchange(&lw->logical_inflight, 0, 0) > 0) {
            /* decrement even if a racing reset already rewound the slots */
            InterlockedExchangeAdd(&lw->logical_inflight, delta);
        }
    }
}
#endif

/* Throttled record of a skipped stand-in (kind 2) draw: which target it would
 * have written, so a missing composite/blit pass (e.g. Bink -> backbuffer) is
 * visible in the trace.  First 64, then every 256th. */
/* Per-draw log for a window of present serials (DEVICEX_DRAWLOG=a-b, default
 * 200-700: the intro movies).  pso= matches the pso= of `pso.create`. */
static void drawlog_emit(struct devicex_wrap* wrap, const char* op, UINT count, UINT inst,
                         UINT start, INT base)
{
    /* DEVICEX_DRAWLOG=a-b (present serials, default 1-3000), capped at
     * DEVICEX_DRAWLOG_MAX lines (default 60000).  One line per draw plus one
     * per root-table descriptor slot and one for the render target, each
     * short enough for the trace's per-event detail limit. */
    static int lo = -1, hi = -1;
    static LONG cap = -1;
    static volatile LONG n = 0;
    uint32_t serial;
    int k;
    if (!wrap || !wrap->proxy) return;
    if (lo < 0) {
        const char* e = getenv("DEVICEX_DRAWLOG");
        const char* m = getenv("DEVICEX_DRAWLOG_MAX");
        lo = 1; hi = 3000;
        if (e && sscanf(e, "%d-%d", &lo, &hi) != 2) { lo = 1; hi = 0; }
        cap = m ? atol(m) : 60000;
    }
    serial = (uint32_t)wrap->proxy->present_serial;
    if ((int)serial < lo || (int)serial > hi) return;
    if (InterlockedIncrement(&n) > cap) return;
    log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
              "draw.log s=%u %s n=%u i=%u st=%u b=%d pso=%p k=%u v=%u rtv=%llx rt0=%llx vb=%llx vs=%u t=%u",
              serial, op, count, inst, start, base, wrap->bound_pso_guest,
              wrap->bound_pso_kind, wrap->bound_pso_valid,
              (unsigned long long)wrap->last_gfx_rtv, (unsigned long long)wrap->last_gfx_rt0,
              (unsigned long long)wrap->vb0_guest_va, wrap->vb0_guest_stride,
              wrap->last_gfx_topology);
    for (k = 0; k < 6 && wrap->last_gfx_rt0; k++) {
        uint32_t w[8];
        const void* p = (const void*)(uintptr_t)(wrap->last_gfx_rt0 + (uint64_t)k * 32u);
        if (!range_readable(p, 32u)) break;
        memcpy(w, p, 32u);
        if (!(w[0] | w[1] | w[2] | w[3] | w[4] | w[5] | w[6] | w[7])) continue;
        log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                  "draw.desc s=%u d%d=%08x %08x %08x %08x %08x %08x %08x %08x",
                  serial, k, w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]);
    }
    if (wrap->last_gfx_rtv) {
        uint32_t i;
        struct devicex_wrap* rr = NULL;
        AcquireSRWLockShared(&wrap->proxy->rtv_map_lock);
        for (i = 0; i < wrap->proxy->rtv_map_count; i++)
            if (wrap->proxy->rtv_map[i].handle == wrap->last_gfx_rtv) { rr = wrap->proxy->rtv_map[i].res; break; }
        ReleaseSRWLockShared(&wrap->proxy->rtv_map_lock);
        if (rr)
            log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                      "draw.rt s=%u rtv=%llx res=%p low32=%08x %llux%u fmt=%u gva=%llx",
                      serial, (unsigned long long)wrap->last_gfx_rtv, (void*)rr,
                      (uint32_t)(uintptr_t)rr, (unsigned long long)rr->res.width,
                      rr->res.height, rr->res.format, (unsigned long long)rr->res.xmem_gpu_va);
    }
}

static void diag_skip_note(struct devicex_wrap* wrap, int site)
{
    static volatile LONG n_skip = 0;
    LONG n = InterlockedIncrement(&n_skip);
    if (!wrap || !wrap->proxy) return;
    if (n > 64 && (n & 255) != 0) return;
    log_event(wrap->proxy, 12u * 8u, S_FALSE, NULL, NULL,
              "diag.skip_draw #%ld site=%d serial=%u rtv=0x%llx rt0=0x%llx vb0=0x%llx topo=%u",
              (long)n, site, (unsigned)wrap->proxy->present_serial,
              (unsigned long long)wrap->last_gfx_rtv,
              (unsigned long long)wrap->last_gfx_rt0,
              (unsigned long long)wrap->vb0_guest_va,
              (unsigned)wrap->last_gfx_topology);
}

static void ia_defer_flush(struct devicex_wrap* list);
struct devicex_proxy;
static void pso_async_frame(struct devicex_proxy* self, int emit);
/* CPU addresses of the A8 glyph atlases seen (for DEVICEX_DUMP_A8). */
static void* seen_a8[16];
static volatile LONG seen_a8_n = 0;

/* DEVICEX_DUMP_A8=s1,s2,... : at those present serials write each A8 glyph
 * atlas's guest bytes (2048x2048) as a PGM in DEVICEX_PRESENTX_FRAME_DIR. */
static void a8_atlas_dump(uint32_t serial)
{
    static char list[256];
    static int init = 0;
    const char* dir = getenv("DEVICEX_PRESENTX_FRAME_DIR");
    char key[32], path[400];
    LONG k, n;
    if (!init) {
        const char* e = getenv("DEVICEX_DUMP_A8");
        init = 1;
        snprintf(list, sizeof list, ",%s,", e ? e : "");
    }
    if (list[1] == ',' || !dir) return;
    n = InterlockedCompareExchange(&seen_a8_n, 0, 0);
    if (strstr(list, ",auto,")) {
        /* 30, 90 and 180 presents after the first glyph atlas appears */
        static uint32_t first = 0;
        if (!n) return;
        if (!first) first = serial;
        if (serial - first != 30u && serial - first != 90u && serial - first != 180u) return;
    } else {
        snprintf(key, sizeof key, ",%u,", serial);
        if (!strstr(list, key)) return;
    }
    for (k = 0; k < n && k < 16; k++) {
        FILE* f;
        if (!seen_a8[k] || !range_readable(seen_a8[k], 2048u * 2048u)) continue;
        snprintf(path, sizeof path, "%s/a8atlas_s%u_%ld.pgm", dir, serial, (long)k);
        f = fopen(path, "wb");
        if (!f) continue;
        fprintf(f, "P5\n2048 2048\n255\n");
        fwrite(seen_a8[k], 1, 2048u * 2048u, f);
        fclose(f);
    }
}
static volatile LONG g_submit_epoch = 1;
static volatile LONG g_ia_defer_copies, g_ia_defer_range_miss, g_ia_defer_unreadable;
static volatile LONG g_fs_draws, g_fs_drop_slot, g_fs_drop_bind, g_fs_kind2, g_fs_invalid, g_fs_exec;
static HRESULT STDMETHODCALLTYPE queue_execute(void* self_pointer, UINT count,
                                               const void* const* lists)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    const void** unwrapped;
    UINT i;
    uint32_t k;
    HRESULT hr;
    HRESULT entry_reason = S_OK;
    LARGE_INTEGER eq0, eq1;
    QueryPerformanceCounter(&eq0);
    InterlockedIncrement(&g_submit_epoch);
    if (!wrap || !wrap->real) return E_POINTER;
    if (!self) return E_FAIL;
    if (count && !lists) return E_INVALIDARG;
    if (self->real && self->real_vtable) {
        entry_reason = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
        if (FAILED(entry_reason)) {
            trace_emit(self, "cmdlist.entry.removed", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                       "queue_type=%u lists=%u reason=0x%08lX",
                       (unsigned)wrap->queue_type, (unsigned)count, (unsigned long)entry_reason);
            debug_info_queue_dump_removed(self);
        }
    }
    unwrapped = count ? (const void**)calloc(count, sizeof(void*)) : NULL;
    if (count && !unwrapped) return E_OUTOFMEMORY;
    LARGE_INTEGER mk0, mk1;
    QueryPerformanceCounter(&mk0);
    for (i = 0; i < count; i++) {
        struct devicex_wrap* list = wrap_from_guest(lists[i]);
        unwrapped[i] = list ? list->real : lists[i];
        if (list) {
            for (k = 0; k < list->used_count; k++) {
                wrap_mark_pending(self, list->used[k]);
            }
        }
    }
    {
        LARGE_INTEGER df0, df1;
        QueryPerformanceCounter(&df0);
        for (i = 0; i < count; i++) {
            struct devicex_wrap* list = wrap_from_guest(lists[i]);
            if (list) ia_defer_flush(list);
        }
        QueryPerformanceCounter(&df1);
        InterlockedAdd64(&g_perf_defer_qpc, df1.QuadPart - df0.QuadPart);
    }
    QueryPerformanceCounter(&mk1);
    InterlockedAdd64(&g_perf_mark_qpc, mk1.QuadPart - mk0.QuadPart);
    /* CPU -> GPU staging flush for XMem-backed resources whose host backing is
     * a staging mirror (not ReBAR/UMA).  Fail closed if the host cannot do it.
     * The flush copies only the dirty page ranges when the guest span was
     * allocated with MEM_WRITE_WATCH, and the whole resource otherwise. */
    {
        LARGE_INTEGER xm0, xm1;
        QueryPerformanceCounter(&xm0);
        hr = flush_pending_xmem(self, 0);
        QueryPerformanceCounter(&xm1);
        InterlockedAdd64(&g_perf_xmem_qpc, xm1.QuadPart - xm0.QuadPart);
    }
    if (FAILED(hr)) {
        free(unwrapped);
        return hr;
    }
    /* Descriptor shadow heaps: decode every slot the title wrote since the last
     * submission (GetWriteWatch over each shadow heap).  Runs before the host
     * lists so the native views are current. */
    if (desc_shadow_on(self)) {
        LARGE_INTEGER xd0, xd1;
        QueryPerformanceCounter(&xd0);
        devicex_xdesc_flush(NULL, 0);
        QueryPerformanceCounter(&xd1);
        InterlockedAdd64(&g_perf_xdesc_qpc, xd1.QuadPart - xd0.QuadPart);
        InterlockedIncrement(&self->desc_flushes);
        {
            static volatile LONG xds_log = 0;
            if (self->desc_flushes == 4 || self->desc_flushes == 6) {
                if (InterlockedIncrement(&xds_log) <= 4) {
                    devicex_xdesc_stats xs;
                    memset(&xs, 0, sizeof(xs));
                    devicex_xdesc_get_stats(&xs);
                    log_event(self, 40u * 8u, S_OK, NULL, NULL,
                              "xdesc.live #%ld: cbv=%llu srv=%llu uav=%llu img=%llu samp=%llu nat=%llu unk=%llu null=%llu",
                              (long)self->desc_flushes,
                              (unsigned long long)xs.decoded_cbv, (unsigned long long)xs.decoded_srv,
                              (unsigned long long)xs.decoded_uav, (unsigned long long)xs.decoded_image,
                              (unsigned long long)xs.decoded_sampler, (unsigned long long)xs.native_writes,
                              (unsigned long long)xs.unknown, (unsigned long long)xs.nulls);
                    for (i = 0; i < count; i++) {
                        struct devicex_wrap* lw = wrap_from_guest(lists[i]);
                        if (lw && lw->last_gfx_rt0 && range_readable((const void*)(uintptr_t)lw->last_gfx_rt0, 512)) {
                            const uint32_t* p = (const uint32_t*)(uintptr_t)lw->last_gfx_rt0;
                            uint32_t s, nz = 0;
                            for (s = 0; s < 16; s++) {
                                if (p[s*8] | p[s*8+1] | p[s*8+2] | p[s*8+3]) {
                                    nz++;
                                    if (nz <= 4) {
                                        log_event(self, 40u * 8u, S_OK, NULL, NULL,
                                                  "xdesc.rt0 slot[%u]@0x%llx: %08x %08x %08x %08x %08x %08x %08x %08x",
                                                  s, (unsigned long long)(lw->last_gfx_rt0 + s * 32ull),
                                                  p[s*8], p[s*8+1], p[s*8+2], p[s*8+3],
                                                  p[s*8+4], p[s*8+5], p[s*8+6], p[s*8+7]);
                                    }
                                }
                            }
                            log_event(self, 40u * 8u, S_OK, NULL, NULL,
                                      "xdesc.rt0 scan@0x%llx: nz=%u/16",
                                      (unsigned long long)lw->last_gfx_rt0, nz);
                        }
                    }
                }
            }
        }
    }
    /* CPU upload for placed shadow textures: upload changed subresources on the
     * DIRECT queue before the title's lists execute.  The proxy's barrier
     * tracker is the authority on each shadow's PC state, so push it into the
     * module first to keep the copy barriers' StateBefore correct. */
    if (cpu_upload_on(self) && wrap->queue_type == 0u) {
        LARGE_INTEGER nt0, nt1;
        QueryPerformanceCounter(&nt0);
        AcquireSRWLockShared(&self->wrap_lock);
        {
            struct devicex_wrap* walk;
            for (walk = self->res_wraps; walk; walk = walk->next_res) {
                if (walk->shadow_tracked && walk->shadow_real &&
                    walk->res.pc_state != walk->shadow_last_state) {
                    devicex_cpuup_note_state(walk->shadow_real, walk->res.pc_state);
                    walk->shadow_last_state = walk->res.pc_state;
                }
            }
        }
        ReleaseSRWLockShared(&self->wrap_lock);
        QueryPerformanceCounter(&nt1);
        InterlockedAdd64(&g_perf_note_qpc, nt1.QuadPart - nt0.QuadPart);
        if (!getenv("DEVICEX_SKIP_CPUUP_FLUSH")) {
            LARGE_INTEGER t0, t1;
            QueryPerformanceCounter(&t0);
            if (SUCCEEDED(devicex_cpuup_flush(wrap->real))) {
                LONG fl = InterlockedIncrement(&self->cpu_upload_flushes);
                if (fl <= 15) {
                    log_event(self, 40u * 8u, S_OK, NULL, NULL, "queue.cpuup_flush #%ld", (long)fl);
                }
            }
            QueryPerformanceCounter(&t1);
            InterlockedAdd64(&g_perf_cpuup_qpc, t1.QuadPart - t0.QuadPart);
        }
        InterlockedIncrement(&g_perf_exec_calls);
    }
    {
        static volatile LONG exec_seq = 0;
        LONG en = InterlockedIncrement(&exec_seq);
        if (en >= 3 && getenv("DEVICEX_SKIP_EXEC_AFTER_2")) {
            free(unwrapped);
            trace_emit(self, "cmdlist.execute", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                       "queue_type=%u lists=%u skipped=1", (unsigned)wrap->queue_type, (unsigned)count);
            return S_OK;
        }
    }
    if (self->real && self->real_vtable && SUCCEEDED(entry_reason)) {
        HRESULT pre_reason = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
        if (FAILED(pre_reason)) {
            trace_emit(self, "cmdlist.presubmit.removed", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                       "queue_type=%u lists=%u reason=0x%08lX",
                       (unsigned)wrap->queue_type, (unsigned)count, (unsigned long)pre_reason);
            debug_info_queue_dump_removed(self);
        }
    }
    if (is_xbox(self) && count > 1u && self->real && self->real_vtable &&
        !env_flag("DEVICEX_BATCH_SUBMIT")) {
        UINT li;
        /* ExecuteCommandLists returns void; hr only reflects the removal
         * reason observed by a split submit. */
        hr = S_OK;
        for (li = 0; li < count; li++) {
            const void* one = unwrapped[li];
            HRESULT post_exec_r = S_OK, sig_hr = S_OK, ev_hr = S_OK;
            DWORD wait_rc = 0xFFFFFFFFu;
#if defined(DEVICEX_HAVE_LOGICAL)
            logical_inflight_add(&lists[li], 1u, 1);
#endif
            AcquireSRWLockExclusive(&self->exec_sync_lock);
            ((void (STDMETHODCALLTYPE*)(void*, UINT, const void* const*))
                 (*(void***)wrap->real)[10])(wrap->real, 1u, &one);
            post_exec_r = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
            if (!self->exec_fence) {
                static const GUID k_iid_fence2 = {
                    0x0a753dcfu, 0xc4d8u, 0x4b91u, { 0xadu, 0xf6u, 0xbeu, 0x5au, 0x60u, 0xd9u, 0x5au, 0x76u }
                };
                typedef HRESULT (STDMETHODCALLTYPE* fn_create_fence)(void*, UINT64, UINT, const GUID*, void**);
                (void)((fn_create_fence)self->real_vtable[36])(self->real, 0, 0, &k_iid_fence2, &self->exec_fence);
            }
            if (!self->exec_event) self->exec_event = CreateEventA(NULL, FALSE, FALSE, NULL);
            if (self->exec_fence && self->exec_event) {
                uint64_t v = ++self->exec_fence_val;
                typedef HRESULT (STDMETHODCALLTYPE* fn_q_sig)(void*, void*, UINT64);
                typedef HRESULT (STDMETHODCALLTYPE* fn_f_ev)(void*, UINT64, HANDLE);
                sig_hr = ((fn_q_sig)(*(void***)wrap->real)[14])(wrap->real, self->exec_fence, v);
                if (SUCCEEDED(sig_hr)) {
                    ev_hr = ((fn_f_ev)(*(void***)self->exec_fence)[9])(self->exec_fence, v, self->exec_event);
                    if (SUCCEEDED(ev_hr)) {
                        wait_rc = WaitForSingleObject(self->exec_event, 5000);
                        if (wait_rc == WAIT_OBJECT_0) {
                            debug_info_queue_dump(self);
#if defined(DEVICEX_HAVE_LOGICAL)
                            logical_offscreen_report(&lists[li], 1u);
                            logical_inflight_add(&lists[li], 1u, -1);
#endif
                        }
                    }
                }
            }
            ReleaseSRWLockExclusive(&self->exec_sync_lock);
            {
                HRESULT r1 = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
                struct devicex_wrap* lw = wrap_from_guest(lists[li]);
                char ops[200];
                int op = 0;
                ops[0] = '\0';
                if (lw) {
                    uint32_t k, lim = lw->rec_count < 64u ? lw->rec_count : 64u;
                    for (k = 0; k < lim && op < 180; k++) {
                        op += snprintf(ops + op, sizeof ops - (size_t)op, "%s%u", k ? "," : "", lw->rec_slots[k]);
                    }
                }
                log_event(self, 40u * 8u, r1, NULL, NULL,
                          "cmdlist.split[%u/%u]: real=%p reason=0x%08lX post_exec=0x%08lX sig=0x%08lX ev=0x%08lX wait=%lu n=%u ops=[%s]",
                          li, count, one, (unsigned long)r1, (unsigned long)post_exec_r,
                          (unsigned long)sig_hr, (unsigned long)ev_hr, (unsigned long)wait_rc,
                          lw ? lw->rec_count : 0u, ops);
                if (FAILED(r1)) {
                    /* Do not submit the remaining lists to a removed device. */
                    if (lw) {
                        uint32_t di;
                        for (di = 0; di < lw->rec_draw_count && di < 8u; di++) {
                            log_event(self, 40u * 8u, r1, NULL, NULL,
                                      "cmdlist.split.draw[%u]: vtx=%u inst=%u kind=%u topo=%u rt0=0x%llx vb0=0x%llx rtv=0x%llx",
                                      di, lw->rec_draws[di].vtx, lw->rec_draws[di].inst,
                                      lw->rec_draws[di].pso_kind, lw->rec_draws[di].topo,
                                      (unsigned long long)lw->rec_draws[di].rt0,
                                      (unsigned long long)lw->rec_draws[di].vb0,
                                      (unsigned long long)lw->rec_draws[di].rtv);
                        }
                    }
                    hr = r1;
                    debug_info_queue_dump_removed(self);
                    break;
                }
            }
        }
        free(unwrapped);
        return hr;
    }
#if defined(DEVICEX_HAVE_LOGICAL)
    logical_inflight_add(lists, count, 1);
#endif
    hr = S_OK;
    if (is_xbox(self) && self->real && self->real_vtable) {
        static const GUID k_iid_fence = {
            0x0a753dcfu, 0xc4d8u, 0x4b91u, { 0xadu, 0xf6u, 0xbeu, 0x5au, 0x60u, 0xd9u, 0x5au, 0x76u }
        };
        LARGE_INTEGER sb0, sb1;
        QueryPerformanceCounter(&sb0);
        AcquireSRWLockExclusive(&self->exec_sync_lock);
        ((void (STDMETHODCALLTYPE*)(void*, UINT, const void* const*))
             (*(void***)wrap->real)[10])(wrap->real, count, unwrapped);
        QueryPerformanceCounter(&sb1);
        InterlockedAdd64(&g_perf_submit_qpc, sb1.QuadPart - sb0.QuadPart);
        free(unwrapped);
        if (!self->exec_fence) {
            typedef HRESULT (STDMETHODCALLTYPE* fn_create_fence)(void*, UINT64, UINT, const GUID*, void**);
            (void)((fn_create_fence)self->real_vtable[36])(self->real, 0, 0, &k_iid_fence, &self->exec_fence);
        }
        if (!self->exec_event) {
            self->exec_event = CreateEventA(NULL, FALSE, FALSE, NULL);
        }
        if (self->exec_fence && self->exec_event) {
            uint64_t v = ++self->exec_fence_val;
            typedef HRESULT (STDMETHODCALLTYPE* fn_q_sig)(void*, void*, UINT64);
            typedef HRESULT (STDMETHODCALLTYPE* fn_f_ev)(void*, UINT64, HANDLE);
            if (SUCCEEDED(((fn_q_sig)(*(void***)wrap->real)[14])(wrap->real, self->exec_fence, v))) {
                if (SUCCEEDED(((fn_f_ev)(*(void***)self->exec_fence)[9])(self->exec_fence, v, self->exec_event))) {
                    LARGE_INTEGER gw0, gw1;
                    QueryPerformanceCounter(&gw0);
                    if (WaitForSingleObject(self->exec_event, 5000) == WAIT_OBJECT_0) {
                        QueryPerformanceCounter(&gw1);
                        InterlockedAdd64(&g_perf_gpuwait_qpc, gw1.QuadPart - gw0.QuadPart);
                        debug_info_queue_dump(self);
#if defined(DEVICEX_HAVE_LOGICAL)
                        logical_offscreen_report(lists, count);
                        logical_inflight_add(lists, count, -1);
#endif
                    }
                }
            }
        }
        ReleaseSRWLockExclusive(&self->exec_sync_lock);
    } else {
        ((void (STDMETHODCALLTYPE*)(void*, UINT, const void* const*))
             (*(void***)wrap->real)[10])(wrap->real, count, unwrapped);
        free(unwrapped);
    }
    /* ExecuteCommandLists is the submission boundary: the trace records every
     * call (queue type, list count, result) so a run can be read back. */
    LARGE_INTEGER tl0;
    QueryPerformanceCounter(&tl0);
    {
        HRESULT reason = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
        if (reason != S_OK) hr = reason;
        trace_emit(self, "cmdlist.execute", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                   "queue_type=%u lists=%u hr=0x%08lX reason=0x%08lX",
                   (unsigned)wrap->queue_type, (unsigned)count, (unsigned long)hr, (unsigned long)reason);
        if (FAILED(reason)) {
            UINT i;
            for (i = 0; i < count && i < 8u; i++) {
                struct devicex_wrap* lw = wrap_from_guest(lists[i]);
                if (lw)
                    log_event(self, 40u * 8u, reason, NULL, NULL,
                              "cmdlist.batch.removed[%u/%u]: real=%p closed=%u ops=%u pso_kind=%u",
                              i, count, lw->real, lw->list_closed,
                              lw->rec_count, lw->bound_pso_kind);
            }
            debug_info_queue_dump_removed(self);
        }
    }
    if (is_device_lost(hr)) {
        trace_device_removed(self, 40u * 8u, hr,
                             (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                             "ExecuteCommandLists");
    }
    QueryPerformanceCounter(&eq1);
    InterlockedAdd64(&g_perf_tail_qpc, eq1.QuadPart - tl0.QuadPart);
    InterlockedAdd64(&g_perf_exec_qpc, eq1.QuadPart - eq0.QuadPart);
    return hr;
}

/* Xbox queue slot 35 (+0x118): ExecuteCommandListsX(count, lists, type).  The
 * console submission type 16 is a DMA (copy) submission, which PC D3D12
 * submits as D3D12_COMMAND_LIST_TYPE_COPY (3); the lists are unwrapped and the
 * PC ExecuteCommandLists runs exactly as it does for the PC slot. */
static HRESULT STDMETHODCALLTYPE queue_execute_x(void* self_pointer, UINT count,
                                                 const void* const* lists, UINT32 type)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    HRESULT hr = queue_execute(self_pointer, count, lists);
    if (self && type == 16u && !(wrap->reserved0 & (1u << 13))) {
        wrap->reserved0 |= 1u << 13;
        log_event(self, 0x118u, hr, DEVICEX_RETADDR(), NULL,
                  "T-118-EXECUTE-X: DMA submission (type 16 -> "
                  "D3D12_COMMAND_LIST_TYPE_COPY 3) on a queue of type %u",
                  (unsigned)wrap->queue_type);
        InterlockedIncrement(&self->translations);
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE queue_signal(void* self_pointer, void* fence, UINT64 value)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    struct devicex_wrap* fw = wrap_from_guest(fence);
    uint64_t prev = fw ? fw->fence_value : 0ull;
    HRESULT hr;
    if (!wrap || !wrap->real) return E_POINTER;
    hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, void*, UINT64))
              (*(void***)wrap->real)[14])(wrap->real, unwrap_arg(fence), value);
    if (SUCCEEDED(hr) && fw && value > fw->fence_value) fw->fence_value = value;
    if (self && env_flag("DEVICEX_TRACE_LIST_STATE")) {
        trace_emit(self, "fence.sync", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                   "op=signal qtype=%u queue=%p fence=%p val=%llu prev=%llu hr=0x%08lX",
                   (unsigned)wrap->queue_type, wrap->real, unwrap_arg(fence),
                   (unsigned long long)value, (unsigned long long)prev, (unsigned long)hr);
    }
    return hr;
}

/* Xbox SignalX: (pFence, value, flags).  Flags 0 and 0x08000000 are the two
 * observed values; anything else is refused. */
static HRESULT STDMETHODCALLTYPE queue_signal_x(void* self_pointer, void* fence,
                                                UINT64 value, UINT32 flags)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    void* real_fence;
    HRESULT hr;
    if (!wrap || !wrap->real) return E_POINTER;
    if (flags != 0u && flags != 0x08000000u) {
        return refuse(self, 23u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                      "T-QUEUE-SIGNAL-X refused: flags 0x%X (observed values are 0 and "
                      "0x08000000)", flags);
    }
    if (!fence || !looks_like_com_object(fence)) {
        return refuse(self, 23u * 8u, E_POINTER, DEVICEX_RETADDR(), NULL, NULL,
                      "SignalX/Signal2X refused: pFence is not a COM object");
    }
    real_fence = unwrap_arg(fence);
    if (!real_fence) {
        return refuse(self, 23u * 8u, E_POINTER, DEVICEX_RETADDR(), NULL, NULL,
                      "T-QUEUE-SIGNAL-X refused: pFence is NULL");
    }
    hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, void*, UINT64))
              (*(void***)wrap->real)[14])(wrap->real, real_fence, value);
    {
        struct devicex_wrap* fw = wrap_from_guest(fence);
        uint64_t prev = fw ? fw->fence_value : 0ull;
        if (SUCCEEDED(hr) && fw && value > fw->fence_value) fw->fence_value = value;
        if (self && env_flag("DEVICEX_TRACE_LIST_STATE")) {
            trace_emit(self, "fence.sync", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                       "op=signal_x qtype=%u queue=%p fence=%p val=%llu prev=%llu flags=0x%x hr=0x%08lX",
                       (unsigned)wrap->queue_type, wrap->real, real_fence,
                       (unsigned long long)value, (unsigned long long)prev,
                       (unsigned)flags, (unsigned long)hr);
        }
    }
    InterlockedIncrement(&self->translations);
    log_event(self, 23u * 8u, hr, DEVICEX_RETADDR(), NULL,
              "[strict] T-QUEUE-SIGNAL-X -> PC queue Signal (slot 14), value %llu, flags 0x%X",
              (unsigned long long)value, flags);
    return hr;
}

static HRESULT STDMETHODCALLTYPE queue_wait(void* self_pointer, void* fence, UINT64 value)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    void* real_fence;
    if (!wrap || !wrap->real) return E_POINTER;
    real_fence = unwrap_arg(fence);
    if (!real_fence) {
        return refuse(self, 15u * 8u, E_POINTER, DEVICEX_RETADDR(), NULL, NULL,
                      "T-QUEUE-WAIT refused: pFence is NULL");
    }
    {
        struct devicex_wrap* fw = wrap_from_guest(fence);
        uint64_t prev = fw ? fw->fence_value : 0ull;
        HRESULT hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, void*, UINT64))
                          (*(void***)wrap->real)[15])(wrap->real, real_fence, value);
        if (self && env_flag("DEVICEX_TRACE_LIST_STATE")) {
            trace_emit(self, "fence.sync", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                       "op=wait qtype=%u queue=%p fence=%p val=%llu last_sig=%llu hr=0x%08lX",
                       (unsigned)wrap->queue_type, wrap->real, real_fence,
                       (unsigned long long)value, (unsigned long long)prev,
                       (unsigned long)hr);
        }
        return hr;
    }
}

/* Xbox WaitX: (pFence, value, flags).  Flags 0 and 8 are the measured values;
 * the flag names are the timestamp/queue-type bits, and an unmeasured bit is
 * refused rather than silently treated as a plain wait. */
static HRESULT STDMETHODCALLTYPE queue_wait_x(void* self_pointer, void* fence,
                                              UINT64 value, UINT32 flags)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    if (flags != 0u && flags != 8u) {
        return refuse(self, 17u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "T-QUEUE-WAIT-X refused: flags 0x%X (measured values are 0 and 8)",
                      flags);
    }
    return queue_wait(self_pointer, fence, value);
}

/* PresentX: queue slot 30 (SPEC section 3, MULTI).
 *   (UINT32 planeCount, const PLANE* pPlanes, const PARAMS* pParams) */
static HRESULT STDMETHODCALLTYPE queue_present_x(void* self_pointer, UINT32 plane_count,
                                                 const void* planes, const void* params)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    devicex_presentx_plane converted[2];
    uint32_t converted_count = 0;
    uint32_t i;
    HRESULT hr;
    int diag;
    if (!wrap || !wrap->real) return E_POINTER;
    if (!self) return E_FAIL;
    if (wrap->queue_type != 0u) {          /* D3D12_COMMAND_LIST_TYPE_DIRECT */
        return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "T-PRESENTX refused: queue type %u is not DIRECT", wrap->queue_type);
    }
    if (plane_count > 2u) {
        return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                      "T-PRESENTX refused: %u planes (measured maximum is 2)", plane_count);
    }
    if (plane_count && !planes) {
        return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                      "T-PRESENTX refused: planeCount %u with a NULL plane array", plane_count);
    }
    if (params && range_readable(params, 32)) {
        const unsigned char* p = (const unsigned char*)params;
        float threshold;
        uint32_t dword;
        memcpy(&threshold, p, 4);
        memcpy(&dword, p + 4, 4);
        if (!(threshold >= 0.0f && threshold <= 100.0f) || dword != 0u) {
            if (!is_probe(self)) {
                return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                              "[strict] T-PRESENTX refused: params {threshold %g, option 0x%X} "
                              "is outside the measured range", (double)threshold, dword);
            }
            log_event(self, 30u * 8u, S_FALSE, DEVICEX_RETADDR(), NULL,
                      "[probe] T-PRESENTX: params {threshold %g, option 0x%X} ignored",
                      (double)threshold, dword);
        }
    }
    for (i = 0; i < plane_count; i++) {
        const unsigned char* plane = (const unsigned char*)planes + (size_t)i * 72u;
        uint64_t token = 0;
        uint32_t resource_count = 0;
        void* resource_guest = NULL;
        struct devicex_wrap* resource;
        void* src_rects = NULL;
        void* dest_placement = NULL;
        void* ext_descs = NULL;
        uint32_t color_space = 0;
        uint32_t scale_filter = 0;
        uint32_t ext_count = 0;
        uint32_t plane_flags = 0;
        uint32_t view_flags = 0;
        devicex_presentx_rect src_rect = {0, 0, 0, 0};
        devicex_presentx_rect dst_rect = {0, 0, 0, 0};
        if (!range_readable(plane, 72)) {
            return refuse(self, 30u * 8u, E_POINTER, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u is not readable", i);
        }
        memcpy(&token, plane, 8);
        memcpy(&resource_count, plane + 8, 4);
        memcpy(&resource_guest, plane + 0x10, sizeof(void*));
        memcpy(&src_rects, plane + 0x18, sizeof(void*));
        memcpy(&dest_placement, plane + 0x20, sizeof(void*));
        memcpy(&color_space, plane + 0x28, 4);
        memcpy(&scale_filter, plane + 0x2C, 4);
        memcpy(&ext_count, plane + 0x30, 4);
        memcpy(&ext_descs, plane + 0x38, sizeof(void*));
        memcpy(&plane_flags, plane + 0x40, 4);
        if (resource_count != 1u) {
            return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u has ResourceCount %u (only 1 is "
                          "supported by the bridge)", i, resource_count);
        }
        resource = wrap_from_guest(resource_guest);
        if (!resource && resource_guest && range_readable(resource_guest, sizeof(void*))) {
            /* Xbox D3D12XBOX_PRESENT_PLANE_PARAMETERS::ppResources is an array
             * of ID3D12Resource* pointers (confirmed by VIctory queue.rs). */
            void* first_res = NULL;
            memcpy(&first_res, resource_guest, sizeof(void*));
            resource = wrap_from_guest(first_res);
            if (resource) resource_guest = first_res;
        }
        if (!resource || !resource->real) {
            return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u resource %p is not a proxy resource",
                          i, resource_guest);
        }
        {
            static volatile LONG px_res_log = 0;
            if (i == 0 && InterlockedIncrement(&px_res_log) <= 8) {
                log_event(self, 30u * 8u, S_OK, NULL, NULL,
                          "T-PRESENTX.res #%ld: res=%p(real=%p %llux%u st=0x%x)",
                          (long)px_res_log, resource_guest, resource->real,
                          (unsigned long long)resource->res.width, resource->res.height,
                          resource->res.pc_state);
            }
        }
        if (!resource->res.state_known) {
            if (!is_probe(self)) {
                return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                              "T-PRESENTX refused: plane %u resource state is unknown (the bridge "
                              "needs the state at execution time)", i);
            }
            resource->res.pc_state = 0u; /* D3D12_RESOURCE_STATE_COMMON */
        }
        /* Extended plane descriptors have no measured meaning; refuse them
         * rather than guess.  Plane flags likewise (D3D12XBOX_PRESENT_PLANE_FLAGS
         * is 0 in every sample). */
        if ((ext_count || ext_descs) && !is_probe(self)) {
            return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u has %u extended descriptor(s) "
                          "(D3D12XBOX_PRESENT_PLANE_DESC has no measured meaning)", i,
                          ext_count);
        }
        if (plane_flags && !is_probe(self)) {
            return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u flags 0x%X have no measured meaning",
                          i, plane_flags);
        }
        /* Colour space: 0 = RGB_FULL_G22_NONE_P709 (the bridge's SDR canvas).
         * 12 = RGB_FULL_G2084_NONE_P2020 is accepted but presented SDR, because
         * presentx-bridge has no HDR path; anything else is refused by value. */
        if (color_space == 12u) {
            log_event(self, 30u * 8u, S_FALSE, DEVICEX_RETADDR(), NULL,
                      "T-PRESENTX: plane %u colour space 12 (HDR10) presented through the "
                      "bridge's SDR canvas", i);
        } else if (color_space != 0u && !is_probe(self)) {
            return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u colour space %u has no bridge mapping",
                          i, color_space);
        }
        if (scale_filter == 1u) {
            view_flags |= PXB_PLANE_FILTER_LINEAR;
        } else if (scale_filter != 0u && !is_probe(self)) {
            return refuse(self, 30u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                          "T-PRESENTX refused: plane %u scale filter %u has no bridge mapping",
                          i, scale_filter);
        }
        /* Source view rect (D3D12_RECT, one per resource).  A zero rect means
         * the whole resource, which is the bridge's own convention. */
        if (src_rects) {
            int32_t r[4];
            if (!range_readable(src_rects, sizeof(r))) {
                return refuse(self, 30u * 8u, E_POINTER, DEVICEX_RETADDR(), NULL, NULL,
                              "T-PRESENTX refused: plane %u source rect is not readable", i);
            }
            memcpy(r, src_rects, sizeof(r));
            src_rect.left = r[0];
            src_rect.top = r[1];
            src_rect.right = r[2];
            src_rect.bottom = r[3];
            if (src_rect.left || src_rect.top || src_rect.right || src_rect.bottom) {
                if (src_rect.left < 0 || src_rect.top < 0 ||
                    src_rect.right <= src_rect.left || src_rect.bottom <= src_rect.top ||
                    (uint64_t)src_rect.right > resource->res.width ||
                    (uint64_t)src_rect.bottom > resource->res.height) {
                    return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                                  "T-PRESENTX refused: plane %u source rect (%d,%d)-(%d,%d) "
                                  "is invalid for the %llux%u resource", i, src_rect.left,
                                  src_rect.top, src_rect.right, src_rect.bottom,
                                  (unsigned long long)resource->res.width,
                                  resource->res.height);
                }
            } else {
                memset(&src_rect, 0, sizeof(src_rect));   /* whole resource */
            }
        }
        /* Destination placement (D3D12XBOX_VIEW_RECT, four normalised floats).
         * A full-viewport (0,0,1,1) is the common case and is accepted. */
        if (dest_placement) {
            float f[4];
            uint32_t canvas_w = self->present_width ? self->present_width : 1920u;
            uint32_t canvas_h = self->present_height ? self->present_height : 1080u;
            if (!range_readable(dest_placement, sizeof(f))) {
                return refuse(self, 30u * 8u, E_POINTER, DEVICEX_RETADDR(), NULL, NULL,
                              "T-PRESENTX refused: plane %u destination placement is not "
                              "readable", i);
            }
            memcpy(f, dest_placement, sizeof(f));
            if (!(f[0] >= 0.0f && f[0] <= 1.0f && f[1] >= 0.0f && f[1] <= 1.0f &&
                  f[2] >= 0.0f && f[2] <= 1.0f && f[3] >= 0.0f && f[3] <= 1.0f) ||
                !(f[2] > f[0]) || !(f[3] > f[1])) {
                return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                              "T-PRESENTX refused: plane %u destination placement "
                              "(%g,%g)-(%g,%g) is not a normalised rect", i, (double)f[0],
                              (double)f[1], (double)f[2], (double)f[3]);
            }
            dst_rect.left = (int32_t)(f[0] * (float)canvas_w + 0.5f);
            dst_rect.top = (int32_t)(f[1] * (float)canvas_h + 0.5f);
            dst_rect.right = (int32_t)(f[2] * (float)canvas_w + 0.5f);
            dst_rect.bottom = (int32_t)(f[3] * (float)canvas_h + 0.5f);
            if (dst_rect.right <= dst_rect.left || dst_rect.bottom <= dst_rect.top ||
                (uint32_t)dst_rect.right > canvas_w || (uint32_t)dst_rect.bottom > canvas_h) {
                return refuse(self, 30u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                              "T-PRESENTX refused: plane %u destination rect (%d,%d)-(%d,%d) "
                              "is empty or outside the %ux%u canvas", i, dst_rect.left,
                              dst_rect.top, dst_rect.right, dst_rect.bottom, canvas_w,
                              canvas_h);
            }
        }
        memset(&converted[converted_count], 0, sizeof(converted[0]));
        converted[converted_count].src = resource->real;
        converted[converted_count].src_state = resource->res.pc_state;
        converted[converted_count].src_rect = src_rect;
        converted[converted_count].dst_rect = dst_rect;
        converted[converted_count].flags = view_flags;
        converted[converted_count].token = token;
        converted_count++;
    }
    hr = presentx_ensure(self, wrap->real, self->present_width, self->present_height,
                         self->present_format);
    if (FAILED(hr)) return hr;
    {
        /* Flush XMem staging resources the frame used before the bridge reads
         * them (same rule and the same dirty-page ranges as
         * ExecuteCommandLists). */
        flush_pending_xmem(self, 30u * 8u);
    }
    diag = InterlockedCompareExchange(&self->diag_psos, 0, 0) > 0;
    {
        uint32_t present_flags = 0u;
        if (getenv("DEVICEX_SKIP_PRESENTX")) {
            flip_events_signal(self);
            return S_OK;
        }
        if (((self->flags & DEVICEX_FLAG_PRESENTX_READBACK) ||
            env_flag("DEVICEX_PRESENTX_READBACK")) &&
            !env_flag("DEVICEX_PRESENTX_NO_RECEIPTS")) {
            static volatile LONG rb_tick = 0;
            LONG t = InterlockedIncrement(&rb_tick);
            if (t <= 3 || (t % 10) == 0) {
                present_flags |= PXB_PRESENT_READBACK;
            }
        }
        {
            LARGE_INTEGER ps0, ps1;
            QueryPerformanceCounter(&ps0);
            hr = (HRESULT)self->host.pxb_present(self->present_bridge, converted_count,
                                                 converted_count ? converted : NULL,
                                                 present_flags);
            QueryPerformanceCounter(&ps1);
            InterlockedAdd64(&g_perf_pres_qpc, ps1.QuadPart - ps0.QuadPart);
        }
    }
    if (SUCCEEDED(hr) && hr != PXB_S_OCCLUDED) {
        if (diag) {
            InterlockedIncrement(&self->diag_presents);
            self->pxstats.diag_frames++;
            log_event(self, 30u * 8u, hr, DEVICEX_RETADDR(), NULL,
                      "[diag] T-PRESENTX: frame presented with the diagnostic fallback "
                      "shader -- counted as a diagnostic frame, never as rendered");
        } else {
            InterlockedIncrement(&self->presents);
            self->pxstats.present_calls++;
        }
        if (converted_count == 0) self->pxstats.blank_presents++;
        self->pxstats.planes_presented += converted_count;
        if (converted_count) self->pxstats.last_token = converted[0].token;
        self->last_present_token = converted_count ? converted[0].token : 0u;
        self->present_serial++;
        {
            long f_draws = (long)InterlockedExchange(&g_fs_draws, 0);
            long f_drop_slot = (long)InterlockedExchange(&g_fs_drop_slot, 0);
            long f_drop_bind = (long)InterlockedExchange(&g_fs_drop_bind, 0);
            long f_kind2 = (long)InterlockedExchange(&g_fs_kind2, 0);
            long f_invalid = (long)InterlockedExchange(&g_fs_invalid, 0);
        trace_emit(self, "presentx.frame_stats", 0,
                   "serial=%u draws=%ld drop_slot=%ld drop_bind=%ld kind2=%ld invalid=%ld",
                   (unsigned)self->present_serial + 1u,
                   f_draws, f_drop_slot, f_drop_bind, f_kind2, f_invalid);
        trace_emit(self, "presentx.present",
                   (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                   "planes=%u blank=%d token=%llu serial=%u diag=%d hr=0x%08lX",
                   converted_count, converted_count ? 0 : 1,
                   (unsigned long long)self->last_present_token,
                   (unsigned)self->present_serial, diag ? 1 : 0,
                   (unsigned long)hr);
        {
            static LARGE_INTEGER perf_freq = {0}, perf_win_t0 = {0}, perf_prev_qpc = {0};
            static LONG perf_win_frames = 0;
            static LONGLONG w_cu = 0, w_pr = 0, w_gw = 0, w_dr = 0, w_ia = 0, w_va = 0, w_d3 = 0;
            static LONGLONG w_ps = 0, w_xm = 0, w_xd = 0, w_nt = 0, w_ex = 0, w_mk = 0, w_df = 0;
            static LONGLONG w_sb = 0, w_tl = 0;
            static LONG w_exn = 0;
            static FILE* ft_csv = NULL;
            static int ft_init = 0;
            LARGE_INTEGER qpc;
            QueryPerformanceCounter(&qpc);
            self->last_present_qpc = (uint64_t)qpc.QuadPart;
            if (!perf_freq.QuadPart) QueryPerformanceFrequency(&perf_freq);
            if (!perf_win_t0.QuadPart) perf_win_t0 = qpc;
            ++perf_win_frames;
            if (perf_freq.QuadPart > 0) {
                LONGLONG f_cu = InterlockedExchange64(&g_perf_cpuup_qpc, 0);
                LONGLONG f_pr = InterlockedExchange64(&g_perf_prep_qpc, 0);
                LONGLONG f_gw = InterlockedExchange64(&g_perf_gpuwait_qpc, 0);
                LONGLONG f_dr = InterlockedExchange64(&g_perf_draw_qpc, 0);
                LONGLONG f_ia = InterlockedExchange64(&g_perf_ia_qpc, 0);
                LONGLONG f_va = InterlockedExchange64(&g_perf_va_qpc, 0);
                LONGLONG f_d3 = InterlockedExchange64(&g_perf_d3d_qpc, 0);
                LONGLONG f_ps = InterlockedExchange64(&g_perf_pres_qpc, 0);
                LONGLONG f_xm = InterlockedExchange64(&g_perf_xmem_qpc, 0);
                LONGLONG f_xd = InterlockedExchange64(&g_perf_xdesc_qpc, 0);
                LONGLONG f_nt = InterlockedExchange64(&g_perf_note_qpc, 0);
                LONGLONG f_ex = InterlockedExchange64(&g_perf_exec_qpc, 0);
                LONG f_exn = InterlockedExchange(&g_perf_exec_calls, 0);
                LONGLONG f_mk = InterlockedExchange64(&g_perf_mark_qpc, 0);
                LONGLONG f_df = InterlockedExchange64(&g_perf_defer_qpc, 0);
                LONGLONG f_sb = InterlockedExchange64(&g_perf_submit_qpc, 0);
                LONGLONG f_tl = InterlockedExchange64(&g_perf_tail_qpc, 0);
                w_cu += f_cu; w_pr += f_pr; w_gw += f_gw; w_dr += f_dr;
                w_ia += f_ia; w_va += f_va; w_d3 += f_d3; w_ps += f_ps;
                w_xm += f_xm; w_xd += f_xd; w_nt += f_nt; w_ex += f_ex;
                w_exn += f_exn; w_mk += f_mk; w_df += f_df; w_sb += f_sb; w_tl += f_tl;
                if (!ft_init) {
                    const char* off_env = getenv("DEVICEX_FRAMETIME_DUMP");
                    const char* fdir = getenv("DEVICEX_PRESENTX_FRAME_DIR");
                    ft_init = 1;
                    if (fdir && fdir[0] && (!off_env || off_env[0] != '0')) {
                        char fpath[320];
                        int wn = snprintf(fpath, sizeof fpath, "%s/frametimes.csv", fdir);
                        if (wn > 0 && (size_t)wn < sizeof fpath) {
                            ft_csv = fopen(fpath, "w");
                            if (ft_csv) {
                                fprintf(ft_csv,
                                        "serial,frame_ms,fps,draws,kind2,execs,exec_ms,xmem_ms,xdesc_ms,note_ms,cpuup_ms,gpu_ms,mark_ms,defer_ms,submit_ms,tail_ms,prep_ms,draw_ms,ia_ms,va_ms,d3d_ms,pres_ms\n");
                                fflush(ft_csv);
                            }
                        }
                    }
                }
                if (ft_csv && perf_prev_qpc.QuadPart > 0) {
                    double to_ms = 1000.0 / (double)perf_freq.QuadPart;
                    double f_ms = (double)(qpc.QuadPart - perf_prev_qpc.QuadPart) * to_ms;
                    double f_fps = f_ms > 0.001 ? (1000.0 / f_ms) : 0.0;
                    fprintf(ft_csv,
                            "%u,%.2f,%.1f,%ld,%ld,%ld,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f,%.2f\n",
                            (unsigned)self->present_serial, f_ms, f_fps, f_draws, f_kind2, (long)f_exn,
                            (double)f_ex * to_ms, (double)f_xm * to_ms, (double)f_xd * to_ms,
                            (double)f_nt * to_ms, (double)f_cu * to_ms, (double)f_gw * to_ms,
                            (double)f_mk * to_ms, (double)f_df * to_ms, (double)f_sb * to_ms,
                            (double)f_tl * to_ms, (double)f_pr * to_ms, (double)f_dr * to_ms,
                            (double)f_ia * to_ms, (double)f_va * to_ms, (double)f_d3 * to_ms,
                            (double)f_ps * to_ms);
                    if ((self->present_serial % 30u) == 0u || f_ms >= 50.0) fflush(ft_csv);
                }
                perf_prev_qpc = qpc;
                double dt_ms = (double)(qpc.QuadPart - perf_win_t0.QuadPart) * 1000.0 / (double)perf_freq.QuadPart;
                if (perf_win_frames >= 60 || (perf_win_frames >= 5 && dt_ms >= 5000.0)) {
                    double inv_f = 1000.0 / (double)perf_freq.QuadPart / (double)perf_win_frames;
                    double frame_ms = dt_ms / (double)perf_win_frames;
                    double cpuup_ms = (double)w_cu * inv_f;
                    double prep_ms = (double)w_pr * inv_f;
                    double gpu_ms = (double)w_gw * inv_f;
                    double draw_ms = (double)w_dr * inv_f;
                    double ia_ms = (double)w_ia * inv_f;
                    double va_ms = (double)w_va * inv_f;
                    double d3d_ms = (double)w_d3 * inv_f;
                    double pres_ms = (double)w_ps * inv_f;
                    double xmem_ms = (double)w_xm * inv_f;
                    double xdesc_ms = (double)w_xd * inv_f;
                    double note_ms = (double)w_nt * inv_f;
                    double exec_ms = (double)w_ex * inv_f;
                    double mark_ms = (double)w_mk * inv_f;
                    double defer_ms = (double)w_df * inv_f;
                    double submit_ms = (double)w_sb * inv_f;
                    double tail_ms = (double)w_tl * inv_f;
                    double fps = dt_ms > 0.0 ? ((double)perf_win_frames * 1000.0 / dt_ms) : 0.0;
                    trace_emit(self, "presentx.perf", 0,
                               "serial=%u fps=%.1f frame_ms=%.2f exec_ms=%.2f(xmem=%.2f xdesc=%.2f note=%.2f cpuup=%.2f gpu=%.2f mark=%.2f(defer=%.2f) submit=%.2f tail=%.2f) prep_ms=%.2f draw_ms=%.2f(ia=%.2f va=%.2f d3d=%.2f) pres_ms=%.2f execs=%.1f ia_defer=%ld miss=%ld unread=%ld mark_used=%ld/%ld",
                               (unsigned)self->present_serial, fps, frame_ms, exec_ms,
                               xmem_ms, xdesc_ms, note_ms, cpuup_ms, gpu_ms,
                               mark_ms, defer_ms, submit_ms, tail_ms,
                               prep_ms, draw_ms, ia_ms, va_ms, d3d_ms, pres_ms,
                               (double)w_exn / (double)perf_win_frames,
                               (long)InterlockedExchange(&g_ia_defer_copies, 0),
                               (long)InterlockedCompareExchange(&g_ia_defer_range_miss, 0, 0),
                               (long)InterlockedExchange(&g_ia_defer_unreadable, 0),
                               (long)InterlockedExchange(&g_mark_used_adds, 0),
                               (long)InterlockedExchange(&g_mark_used_calls, 0));
                    pso_async_frame(self, 1);
                    w_cu = w_pr = w_gw = w_dr = w_ia = w_va = w_d3 = w_ps = 0;
                    w_xm = w_xd = w_nt = w_ex = w_mk = w_df = w_sb = w_tl = 0;
                    w_exn = 0;
                    perf_win_t0 = qpc;
                    perf_win_frames = 0;
                    /* Periodically drop range_readable cache in case the guest
                     * called VirtualFree directly outside xmem_xbox.c. */
                    range_readable_invalidate();
                }
            }
        }
        }
        /* A presented frame is a flip: signal the display-flip objects the title
         * scheduled with ScheduleFrameEventX(event 2). */
        flip_events_signal(self);
        a8_atlas_dump((uint32_t)self->present_serial);
        pso_async_frame(self, 0);
        InterlockedIncrement(&self->translations);
        if (self->present_hwnd) {
            static LARGE_INTEGER fps_freq = {0}, fps_last = {0};
            static uint32_t fps_frames = 0, total_frames = 0;
            static int aux_hidden = 0;
            static uint64_t prev_cpu_100ns = 0, prev_wall_100ns = 0;
            static DWORD num_cpus = 0;
            static wchar_t gpu_short[48] = {0};
            static int gpu_name_init = 0;
            extern int devicex_query_gpu_stats(void* device, uint64_t* used_mb,
                                               uint64_t* budget_mb, wchar_t* name,
                                               size_t name_cap);
            extern uint64_t devicex_query_ram_mb(void);
            LARGE_INTEGER now;
            if (!aux_hidden) {
                const char* hide_env = getenv("DEVICEX_HIDE_WINDOW");
                if (hide_env && hide_env[0]) {
                    HWND hw = FindWindowA(NULL, hide_env);
                    if (hw && hw != self->present_hwnd) {
                        ShowWindow(hw, SW_HIDE);
                        aux_hidden = 1;
                    }
                } else {
                    aux_hidden = 1;
                }
            }
            if (!fps_freq.QuadPart) QueryPerformanceFrequency(&fps_freq);
            if (!num_cpus) {
                SYSTEM_INFO si;
                GetSystemInfo(&si);
                num_cpus = si.dwNumberOfProcessors ? si.dwNumberOfProcessors : 1u;
            }
            QueryPerformanceCounter(&now);
            fps_frames++;
            total_frames++;
            if (!fps_last.QuadPart) {
                FILETIME ct, et, kt, ut, ft_now;
                fps_last = now;
                GetSystemTimeAsFileTime(&ft_now);
                prev_wall_100ns = ((uint64_t)ft_now.dwHighDateTime << 32) | ft_now.dwLowDateTime;
                if (GetProcessTimes(GetCurrentProcess(), &ct, &et, &kt, &ut)) {
                    uint64_t k = ((uint64_t)kt.dwHighDateTime << 32) | kt.dwLowDateTime;
                    uint64_t u = ((uint64_t)ut.dwHighDateTime << 32) | ut.dwLowDateTime;
                    prev_cpu_100ns = k + u;
                }
            } else {
                double dt = (double)(now.QuadPart - fps_last.QuadPart) / (double)fps_freq.QuadPart;
                if (dt >= 0.5) {
                    wchar_t title[224];
                    double fps = (double)fps_frames / dt;
                    double ms = fps > 0.01 ? (1000.0 / fps) : 0.0;
                    double cpu_pct = 0.0;
                    uint64_t ram_mb = devicex_query_ram_mb();
                    uint64_t vram_used = 0, vram_budget = 0;
                    FILETIME ct, et, kt, ut, ft_now;
                    GetSystemTimeAsFileTime(&ft_now);
                    {
                        uint64_t wall_now = ((uint64_t)ft_now.dwHighDateTime << 32) | ft_now.dwLowDateTime;
                        if (GetProcessTimes(GetCurrentProcess(), &ct, &et, &kt, &ut)) {
                            uint64_t k = ((uint64_t)kt.dwHighDateTime << 32) | kt.dwLowDateTime;
                            uint64_t u = ((uint64_t)ut.dwHighDateTime << 32) | ut.dwLowDateTime;
                            uint64_t cpu_now = k + u;
                            uint64_t dw = wall_now > prev_wall_100ns ? (wall_now - prev_wall_100ns) : 0;
                            uint64_t dc = cpu_now > prev_cpu_100ns ? (cpu_now - prev_cpu_100ns) : 0;
                            if (dw > 0) {
                                cpu_pct = (double)dc * 100.0 / ((double)dw * (double)num_cpus);
                                if (cpu_pct > 100.0) cpu_pct = 100.0;
                            }
                            prev_cpu_100ns = cpu_now;
                        }
                        prev_wall_100ns = wall_now;
                    }
                    devicex_query_gpu_stats(self->real, &vram_used, &vram_budget,
                                            gpu_name_init ? NULL : gpu_short,
                                            sizeof(gpu_short) / sizeof(gpu_short[0]));
                    gpu_name_init = 1;
                    if (vram_budget > 0 && gpu_short[0]) {
                        _snwprintf(title, 223,
                                   L"VIKit | %.1f FPS (%.1fms) | CPU %.0f%% | RAM %.1fGB | VRAM %.1f/%.1fGB | %ls",
                                   fps, ms, cpu_pct, (double)ram_mb / 1024.0,
                                   (double)vram_used / 1024.0, (double)vram_budget / 1024.0,
                                   gpu_short);
                    } else {
                        _snwprintf(title, 223,
                                   L"VIKit | %.1f FPS (%.1fms) | CPU %.0f%% | RAM %.1fGB",
                                   fps, ms, cpu_pct, (double)ram_mb / 1024.0);
                    }
                    title[223] = 0;
                    SetWindowTextW(self->present_hwnd, title);
                    fps_last = now;
                    fps_frames = 0;
                }
            }
        }
        log_event(self, 30u * 8u, hr, DEVICEX_RETADDR(), NULL,
                  "[strict] T-PRESENTX -> presentx-bridge: %u plane(s)%s",
                  converted_count, converted_count ? "" : " (blank present)");
    } else if (hr == PXB_S_OCCLUDED) {
        static volatile LONG occ_log = 0;
        if (InterlockedIncrement(&occ_log) <= 8) {
            log_event(self, 30u * 8u, hr, DEVICEX_RETADDR(), NULL,
                      "T-PRESENTX: presentx-bridge reports the window occluded (DXGI_STATUS_OCCLUDED)");
            trace_emit(self, "presentx.occluded", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                       "planes=%u hr=0x%08lX", converted_count, (unsigned long)hr);
        }
    } else {
        self->pxstats.refusals++;
        HRESULT reason = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
        log_event(self, 30u * 8u, hr, DEVICEX_RETADDR(), NULL,
                  "T-PRESENTX: presentx-bridge present failed (0x%08lX reason=0x%08lX)",
                  (unsigned long)hr, (unsigned long)reason);
        trace_emit(self, "presentx.refuse", (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                   "planes=%u hr=0x%08lX", converted_count, (unsigned long)hr);
        if (is_device_lost(hr)) {
            trace_device_removed(self, 30u * 8u, hr,
                                 (uint64_t)(uintptr_t)DEVICEX_RETADDR(), "PresentX");
        } else {
            trace_flush(self);
        }
    }
    return hr;
}

/* Xbox queue extension slots 19-22/24-25/31: PIX capture, SuspendX, ResumeX,
 * InsertWaitOnPresentX and SetHDRToneMapperX family.  xvalkyrie's d3d12x
 * device.cpp installs an S_OK no-op for these (the PC runtime's own methods at
 * 19-24 are never forwarded to the real queue), so the proxy does the same and
 * logs each slot once.  Nothing is dereferenced, so an unknown argument shape
 * cannot corrupt state. */
static HRESULT STDMETHODCALLTYPE queue_extension_ok(void* self_pointer, uint32_t slot)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    uint32_t bit;
    if (!wrap || !wrap->real) return E_POINTER;
    if (slot < 19u || slot > 31u) return S_OK;
    bit = 1u << (slot - 19u);
    if (!(wrap->reserved0 & bit)) {
        wrap->reserved0 |= bit;
        if (self) {
            log_event(self, slot * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                      "T-QUEUE-EXT-NOOP: Xbox queue slot %u (PIX capture / SuspendX / "
                      "ResumeX / InsertWaitOnPresentX / SetHDRToneMapperX family) is a safe "
                      "no-op (xvalkyrie d3d12x device.cpp ignores it)", slot);
            InterlockedIncrement(&self->translations);
        }
    }
    return S_OK;
}

#define DEVICEX_QUEUE_EXT_HANDLER(name, slot)                                   \
    static HRESULT STDMETHODCALLTYPE name(void* self_pointer, UINT64 a, UINT64 b, \
                                          UINT64 c)                             \
    {                                                                           \
        (void)a; (void)b; (void)c;                                              \
        return queue_extension_ok(self_pointer, slot);                          \
    }
DEVICEX_QUEUE_EXT_HANDLER(queue_ext_19, 19)
DEVICEX_QUEUE_EXT_HANDLER(queue_ext_20, 20)
DEVICEX_QUEUE_EXT_HANDLER(queue_ext_21, 21)
DEVICEX_QUEUE_EXT_HANDLER(queue_ext_22, 22)
DEVICEX_QUEUE_EXT_HANDLER(queue_ext_24, 24)
DEVICEX_QUEUE_EXT_HANDLER(queue_ext_25, 25)
#undef DEVICEX_QUEUE_EXT_HANDLER

/* Xbox queue slot 31 (+0xF8): GetFrameStatisticsX on the console queue shape
 * (and the SetHDRToneMapperX no-op).  There is no frame-statistics service on
 * the wrapped PC queue, so the in/out record count comes back zero and no
 * record is written; the count is only touched when it and the record pointer
 * both look like the GetFrameStatisticsX arguments. */
static HRESULT STDMETHODCALLTYPE queue_ext_31(void* self_pointer, UINT64 token, UINT64 kinds,
                                              UINT64 count, UINT64 records)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    uint32_t* room = (uint32_t*)(uintptr_t)count;
    (void)kinds;
    if (!wrap || !wrap->real) return E_POINTER;
    if (room && range_writable(room, sizeof(*room)) &&
        (!records || range_readable((const void*)(uintptr_t)records, 0x38u))) {
        *room = 0;   /* one D3D12XBOX_FRAME_STATISTICS record is 0x38 bytes */
    }
    if (self && !(wrap->reserved0 & (1u << 12))) {
        wrap->reserved0 |= 1u << 12;
        log_event(self, 31u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                  "T-QUEUE-EXT-NOOP: Xbox queue slot 31 (GetFrameStatisticsX / "
                  "SetHDRToneMapperX) -> S_OK, no records (token %llu, kinds 0x%X)",
                  (unsigned long long)token, (uint32_t)kinds);
        InterlockedIncrement(&self->translations);
    }
    return S_OK;
}

/* Xbox queue slot 26 = GetDesc (xvalkyrie queue_get_desc): the PC GetDesc lives
 * at slot 18 and uses the PC hidden-result-pointer convention, which SPEC
 * section 8 says the console shares. */
static void* STDMETHODCALLTYPE queue_get_desc(void* self_pointer, void* desc)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return NULL;
    if (!desc || !range_writable(desc, 16)) return NULL;
    return ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[18])(
        wrap->real, desc);
}

/* Xbox queue slot 18 (+0x90) = GetTimestampFrequency(UINT64* pFrequency).
 * On PC, slot 18 is GetDesc (writes 16 bytes -> smashes caller's stack!),
 * while GetTimestampFrequency lives at PC slot 16 (+0x80). */
static HRESULT STDMETHODCALLTYPE queue_get_timestamp_frequency(void* self_pointer,
                                                               UINT64* p_frequency)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return E_POINTER;
    if (!p_frequency || !range_writable(p_frequency, sizeof(UINT64))) return E_POINTER;
    if (wrap_from_guest((void*)p_frequency)) {
        if (wrap->proxy) {
            log_event(wrap->proxy, 18u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                      "[probe] queue slot 18 called with wrapped COM object %p -> S_OK (not GetTimestampFrequency)",
                      (void*)p_frequency);
        }
        return S_OK;
    }
    return ((HRESULT (STDMETHODCALLTYPE*)(void*, UINT64*))(*(void***)wrap->real)[16])(
        wrap->real, p_frequency);
}

/* Xbox queue slot 31 (+0xF8 on target title / 0x20004 layout, +0xE8 on 2020 layout):
 * CopyPageMappingsBatchX(count, batches, pool, pool_pages, flags).
 * Maps 64 KiB physical pages from a pool VA into the title's 32 GiB tiled
 * texture streaming heap (verified from VIctory queue.rs). */
typedef struct devicex_page_range {
    uint32_t kind;   /* 0=contiguous from start, 1=repeat page start, 2=unmap, 3=skip */
    uint32_t start;
    uint32_t count;
} devicex_page_range;

typedef struct devicex_page_batch {
    uint64_t destination;
    uint32_t count;
    uint32_t pad;
    const devicex_page_range* ranges;
} devicex_page_batch;

/* CopyPageMappingsBatchX replaces the physical pages behind a guest VA.  Every
 * detiled texture we cached from that VA is now stale, so drop its "tracked"
 * state and force a re-detile + fresh content hash on the next sample.  This
 * runs only when the title remaps pages (a handful of times per frame), never
 * per draw.  PLT2 entries keep their D3D12 resource and linear buffer so the
 * retry is allocation-free apart from the new detile output. */
#if defined(GDKHOST_BUILD_DLL)
static void invalidate_texture_pages(struct devicex_proxy* self, uint64_t start,
                                     uint64_t len)
{
    uint32_t i;
    if (!self || !len) return;
    AcquireSRWLockExclusive(&self->plt2_lock);
    for (i = 0u; i < 4096u; i++) {
        uint64_t va = self->plt2_cache[i].va;
        if (!self->plt2_cache[i].occupied) continue;
        if (va >= start && va - start < len) {
            self->plt2_cache[i].tracked = 0;
            self->plt2_cache[i].retry_tick = 0;
            self->plt2_cache[i].pc_state = 0;
            self->plt2_cache[i].failed = 0;
        }
    }
    ReleaseSRWLockExclusive(&self->plt2_lock);
    AcquireSRWLockExclusive(&self->trk_lock);
    {
        struct devicex_wrap* walk;
        for (walk = self->trk_wraps; walk; walk = walk->next_trk) {
            uint64_t base;
            if (!walk->shadow_tracked) continue;
            base = walk->res.xmem_gpu_va;
            if (!base || !walk->res.xmem_size) continue;
            if (base < start + len && start < base + walk->res.xmem_size) {
                walk->shadow_tracked = 0;
                walk->shadow_detile_hash = 0;
            }
        }
    }
    ReleaseSRWLockExclusive(&self->trk_lock);
}
#endif /* GDKHOST_BUILD_DLL */

static HRESULT STDMETHODCALLTYPE queue_copy_page_mappings_batch_x(
    void* self_pointer, uint64_t count_arg, uint64_t batches_arg,
    uint64_t pool, uint64_t pool_pages_arg, uint64_t flags)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    uint32_t count = (uint32_t)count_arg;
    uint32_t pool_pages = (uint32_t)pool_pages_arg;
    const devicex_page_batch* batches = (const devicex_page_batch*)(uintptr_t)batches_arg;

    /* Fall back cleanly if an older title calls slot 31 as GetFrameStatisticsX. */
    (void)flags;
    if (!pool || !pool_pages || count == 0u || count > 16384u ||
        !batches || !range_readable(batches, (size_t)count * sizeof(*batches))) {
        return queue_ext_31(self_pointer, count_arg, batches_arg, pool, pool_pages_arg);
    }

#if defined(GDKHOST_BUILD_DLL)
    {
        static volatile LONG cpm_log = 0;
        uint32_t bi, ri;
        uint64_t pages_mapped = 0, pages_unmapped = 0;
        uint64_t first_dst = batches[0].destination;
        int ok = 1;
        for (bi = 0u; bi < count; bi++) {
            const devicex_page_batch* b = &batches[bi];
            uint64_t at = b->destination;
            if (!b->ranges || b->count == 0u || b->count > 65536u) continue;
            if (!range_readable(b->ranges, (size_t)b->count * sizeof(devicex_page_range))) {
                ok = 0;
                continue;
            }
            for (ri = 0u; ri < b->count; ri++) {
                const devicex_page_range* r = &b->ranges[ri];
                uint64_t len = (uint64_t)r->count * 65536ull;
                uint64_t src = pool + (uint64_t)r->start * 65536ull;
                if (self && r->kind != 3u)
                    invalidate_texture_pages(self, at, len);
                if (r->kind == 0u) {
                    if ((uint64_t)r->start + (uint64_t)r->count <= (uint64_t)pool_pages) {
                        if (!gdkhost_xmem_map_alias(at, src, len, 0)) ok = 0;
                        else pages_mapped += r->count;
                    } else {
                        ok = 0;
                    }
                } else if (r->kind == 1u) {
                    if (r->start < pool_pages) {
                        if (!gdkhost_xmem_map_alias(at, src, len, 1)) ok = 0;
                        else pages_mapped += r->count;
                    } else {
                        ok = 0;
                    }
                } else if (r->kind == 2u) {
                    if (!gdkhost_xmem_map_alias(at, 0ull, len, 0)) ok = 0;
                    else pages_unmapped += r->count;
                } else if (r->kind == 3u) {
                    /* leave unchanged */
                } else {
                    ok = 0;
                }
                at += len;
            }
        }
        if (pages_mapped || pages_unmapped) {
            range_readable_invalidate();
        }
        if (InterlockedIncrement(&cpm_log) <= 12 || !ok) {
            static volatile LONG cpm_err_log = 0;
            if (cpm_log <= 12 || InterlockedIncrement(&cpm_err_log) <= 8) {
                fprintf(stderr,
                        "CopyPageMappingsBatchX #%ld: batches=%u pool=0x%llX(%u pg) dst0=0x%llX mapped=%llu unmapped=%llu ok=%d\n",
                        (long)cpm_log, count, (unsigned long long)pool, pool_pages,
                        (unsigned long long)first_dst,
                        (unsigned long long)pages_mapped,
                        (unsigned long long)pages_unmapped, ok);
                fflush(stderr);
            }
        }
        if (self) InterlockedIncrement(&self->translations);
    }
#else
    (void)self;
    (void)flags;
#endif
    return S_OK;
}

static void wrap_install_queue(struct devicex_wrap* wrap)
{
    struct devicex_proxy* self = wrap->proxy;
    if (!self) return;
    wrap->vtable[10] = (void*)queue_execute;
    wrap->vtable[14] = (void*)queue_signal;
    wrap->vtable[15] = (void*)queue_wait;
    /* Xbox queue slots 19-29 (xvalkyrie d3d12x/device.cpp: the console queue
     * has PIX capture methods, SuspendX/ResumeX, SignalX at 23, GetDesc at 26
     * and page-mapping methods at 27-29).  xvalkyrie installs a no-op for
     * 18/19/20/21/22/24/25, forwards SignalX and GetDesc, and fails the page
     * mapping slots closed.  The proxy keeps that shape: the PC runtime calls
     * its own slots 19-24 on the real queue, so the guest's separate vtable
     * must answer them itself. */
    wrap->vtable[19] = (void*)queue_ext_19;
    wrap->vtable[20] = (void*)queue_ext_20;
    wrap->vtable[21] = (void*)queue_ext_21;
    wrap->vtable[22] = (void*)queue_ext_22;
    wrap->vtable[24] = (void*)queue_ext_24;
    wrap->vtable[25] = (void*)queue_ext_25;
    wrap->vtable[26] = (void*)queue_get_desc;
    /* 27-29 stay logged E_NOTIMPL stubs (page-mapping semantics unknown). */
    if (is_xbox(self)) {
        /* Xbox command queue slot map: 16 (+0x80) = Signal, 17 (+0x88) = Wait,
         * 18 (+0x90) = GetTimestampFrequency (PC 16), 23 = SignalX, 30 = PresentX.
         * Slots 27-29 stay fail-closed page-mapping stubs for the pre-0x20004
         * layout; a newer SDK's GetDesc at 28 is not installed unconditionally
         * because the same slot means page-mapping on the older queue shape. */
        wrap->vtable[16] = (void*)queue_signal;
        wrap->vtable[17] = (void*)queue_wait_x;
        wrap->vtable[15] = (void*)queue_wait_x;
        wrap->vtable[18] = (void*)queue_get_timestamp_frequency;
        wrap->vtable[23] = (void*)queue_signal_x;
        /* PresentX is slot 30 on the older queue shape and 32 on the newer one;
         * the same handler is safe at both (the trace's call sites are 32). */
        wrap->vtable[30] = (void*)queue_present_x;
        wrap->vtable[32] = (void*)queue_present_x;
        /* ExecuteCommandListsX: the console DMA (copy) submission. */
        wrap->vtable[35] = (void*)queue_execute_x;
        /* Xbox queue slot 31 (+0xF8 on target title / 0x20004 layout):
         * CopyPageMappingsBatchX (with fallback to GetFrameStatisticsX no-op). */
        wrap->vtable[31] = (void*)queue_copy_page_mappings_batch_x;
    }
}

/* ---- ID3D12GraphicsCommandList wrapper ---------------------------------
 *
 * The Xbox command-list vtable is NOT the PC order above slot 27 (SPEC
 * section 5.2): the four query methods sit at Xbox 28-31 and map to PC 52-55,
 * and Xbox 32-55 map to PC 28-51.  The wrapper therefore dispatches by the
 * *guest* slot and forwards to the PC slot, which is what makes a
 * dispatching Xbox caller work at all.  Xbox 56-59 (SetMarker, BeginEvent,
 * EndEvent, ExecuteIndirect) are the Fortnite/Frosty-era positions; the
 * GTA-VI-era layout may have shifted them by +2 (SPEC section 5.3, SPEC
 * confidence), so they are forwarded only in PROBE and refused in STRICT.
 * Xbox 60+ is refused. */

static uint32_t list_pc_slot(uint32_t guest_slot)
{
    if (guest_slot <= 27u) return guest_slot;
    if (guest_slot <= 31u) return guest_slot + 24u;   /* 28..31 -> 52..55 */
    if (guest_slot <= 55u) return guest_slot - 4u;    /* 32..55 -> 28..51 */
    return guest_slot;                                /* 56..59 (probe only) */
}

static HRESULT STDMETHODCALLTYPE list_close(void* self_pointer)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return E_POINTER;
    if (!wrap->list_closed && wrap->allocator && wrap->allocator->open_lists) {
        wrap->allocator->open_lists--;
    }
    wrap->list_closed = 1;
    {
        HRESULT hr = ((HRESULT (STDMETHODCALLTYPE*)(void*))
                          (*(void***)wrap->real)[9])(wrap->real);
        if (FAILED(hr) && wrap->proxy)
            log_event(wrap->proxy, 9u * 8u, hr, DEVICEX_RETADDR(), NULL,
                      "list.close failure: native=%p ops=%u",
                      wrap->real, wrap->rec_count);
        return hr;
    }
}

/* ---- lazy PSO wrapper (VIctory-style deferred compilation) ---------------- */
#define DEVICEX_LAZY_PSO_MAGIC 0x4C5A5053u /* "LZPS" */

struct devicex_lazy_pso {
    void* const* vtable;
    uint64_t pad_pm4[7]; /* keep +0x08..+0x3F zeroed for any Xbox inline PM4 copy */
    uint32_t magic;
    volatile LONG refs;
    struct devicex_proxy* proxy;
    unsigned char* stream_copy;
    size_t stream_size;
    void* ia_copy;
    IID riid;
    void* real_pso;
    int is_logical;
    volatile LONG compiled;
    SRWLOCK lock;
    struct devicex_rect_layout rect; /* retained slot-0 IA layout (n=0 unsupported) */
    int boot_fetch;                  /* VS matches the proven boot fetch shader */
    volatile LONG queued;            /* 1 while in the async build queue */
    int is_compute;                  /* stream carries a CS (never skipped; always waited) */
};

static HRESULT STDMETHODCALLTYPE lazy_pso_qi(void* self_ptr, const IID* riid, void** out)
{
    struct devicex_lazy_pso* lp = (struct devicex_lazy_pso*)self_ptr;
    if (!out) return E_POINTER;
    *out = NULL;
    if (!lp || !riid) return E_INVALIDARG;
    static const GUID k_iunk = { 0, 0, 0, { 0xC0, 0, 0, 0, 0, 0, 0, 0x46 } };
    if (kind_from_iid(riid) == KIND_PIPELINE ||
        memcmp(riid, &k_iunk, sizeof(GUID)) == 0) {
        InterlockedIncrement(&lp->refs);
        *out = lp;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE lazy_pso_addref(void* self_ptr)
{
    struct devicex_lazy_pso* lp = (struct devicex_lazy_pso*)self_ptr;
    return lp ? (ULONG)InterlockedIncrement(&lp->refs) : 0u;
}

static ULONG STDMETHODCALLTYPE lazy_pso_release(void* self_ptr)
{
    struct devicex_lazy_pso* lp = (struct devicex_lazy_pso*)self_ptr;
    LONG r;
    if (!lp) return 0u;
    r = InterlockedDecrement(&lp->refs);
    if (r == 0) {
        if (lp->real_pso) ((fn_release)(*(void***)lp->real_pso)[2])(lp->real_pso);
        free(lp->ia_copy);
        free(lp->stream_copy);
        free(lp);
    }
    return (ULONG)r;
}

static HRESULT STDMETHODCALLTYPE lazy_pso_get_priv(void* p, const GUID* g, UINT* sz, void* d)
{ (void)p; (void)g; (void)sz; (void)d; return E_NOTIMPL; }
static HRESULT STDMETHODCALLTYPE lazy_pso_set_priv(void* p, const GUID* g, UINT sz, const void* d)
{ (void)p; (void)g; (void)sz; (void)d; return S_OK; }
static HRESULT STDMETHODCALLTYPE lazy_pso_set_priv_iface(void* p, const GUID* g, const void* d)
{ (void)p; (void)g; (void)d; return S_OK; }
static HRESULT STDMETHODCALLTYPE lazy_pso_set_name(void* p, const wchar_t* n)
{ (void)p; (void)n; return S_OK; }
static HRESULT STDMETHODCALLTYPE lazy_pso_get_device(void* p, const IID* riid, void** out)
{
    struct devicex_lazy_pso* lp = (struct devicex_lazy_pso*)p;
    if (!out) return E_POINTER;
    *out = NULL;
    if (!lp || !lp->proxy) return E_NOINTERFACE;
    return ((HRESULT (STDMETHODCALLTYPE*)(void*, const IID*, void**))(*(void***)lp->proxy)[0])(
        lp->proxy, riid, out);
}
static HRESULT STDMETHODCALLTYPE lazy_pso_get_cached_blob(void* p, void** out)
{ (void)p; if (out) *out = NULL; return E_NOTIMPL; }

static void* const g_lazy_pso_vtbl[10] = {
    (void*)lazy_pso_qi,
    (void*)lazy_pso_addref,
    (void*)lazy_pso_release,
    (void*)lazy_pso_get_priv,
    (void*)lazy_pso_set_priv,
    (void*)lazy_pso_set_priv_iface,
    (void*)lazy_pso_set_name,
    (void*)lazy_pso_get_device,
    (void*)lazy_pso_get_cached_blob,
    (void*)lazy_pso_get_cached_blob
};

static void* g_diag_cs_pso_ptr = NULL;
static void* g_diag_gfx_pso_ptr = NULL;
static void* diag_empty_rs_get(struct devicex_proxy* self);
static HRESULT diag_graphics_pso_get(struct devicex_proxy* self, const IID* riid, void** out);
#if defined(DEVICEX_HAVE_LOGICAL)
static devicex_logical_binder* logical_binder_get(struct devicex_proxy* self);
#endif

static struct devicex_lazy_pso* lazy_pso_create(struct devicex_proxy* self,
                                                unsigned char* stream_copy,
                                                size_t stream_size,
                                                const IID* riid,
                                                int is_logical)
{
    struct devicex_lazy_pso* lp = (struct devicex_lazy_pso*)calloc(1, sizeof(*lp));
    if (!lp) return NULL;
    lp->vtable = g_lazy_pso_vtbl;
    lp->magic = DEVICEX_LAZY_PSO_MAGIC;
    lp->refs = 1;
    lp->proxy = self;
    lp->stream_copy = stream_copy;
    lp->stream_size = stream_size;
    lp->is_logical = is_logical;
    if (riid && range_readable(riid, sizeof(IID))) lp->riid = *riid;
    InitializeSRWLock(&lp->lock);
    return lp;
}

static int pso_pc_subobject_layout(uint32_t tag, uint32_t* record, uint32_t* data);

/* Parse a translated DXIL VS's ISG1/ISGN chunk to recover each non-sysval
 * TEXCOORD<reg> input's used-component count (1..4).  Needed because some
 * Xbox vertex shaders (e.g. VS_Bink) declare inputs in (POSITION, TEXCOORD,
 * COLOR) order while the guest's INPUT_LAYOUT lists (POSITION, COLOR, TEXCOORD). */
static uint32_t dxil_vs_isgn_comp_counts(const unsigned char* bc, size_t bsz,
                                         uint8_t out_comps[16])
{
    uint32_t nchunks = 0, ci, max_reg = 0;
    memset(out_comps, 0, 16);
    if (!bc || bsz < 36u || memcmp(bc, "DXBC", 4) != 0) return 0u;
    memcpy(&nchunks, bc + 28u, 4);
    if (nchunks > 64u || 32u + (size_t)nchunks * 4u > bsz) return 0u;
    for (ci = 0; ci < nchunks; ci++) {
        uint32_t off = 0, csz = 0;
        memcpy(&off, bc + 32u + (size_t)ci * 4u, 4);
        if ((size_t)off + 16u > bsz) continue;
        int is_isg1 = (memcmp(bc + off, "ISG1", 4) == 0);
        int is_isgn = (memcmp(bc + off, "ISGN", 4) == 0);
        if (!is_isg1 && !is_isgn) continue;
        memcpy(&csz, bc + off + 4u, 4);
        if ((size_t)off + 8u + (size_t)csz > bsz || csz < 8u) return 0u;
        {
            const unsigned char* body = bc + off + 8u;
            uint32_t cnt = 0, i;
            uint32_t stride = is_isg1 ? 32u : 24u;
            memcpy(&cnt, body, 4);
            for (i = 0; i < cnt && 8u + (i + 1u) * stride <= csz; i++) {
                const unsigned char* e = body + 8u + (size_t)i * stride;
                uint32_t sysval = 0, reg = 0;
                uint8_t rw = 0;
                if (is_isg1) {
                    memcpy(&sysval, e + 12u, 4);
                    memcpy(&reg, e + 20u, 4);
                    rw = e[25];
                } else {
                    memcpy(&sysval, e + 8u, 4);
                    memcpy(&reg, e + 16u, 4);
                    rw = e[21];
                }
                if (sysval == 0u && reg < 16u) {
                    uint8_t pc = (uint8_t)(((rw >> 0) & 1u) + ((rw >> 1) & 1u) +
                                           ((rw >> 2) & 1u) + ((rw >> 3) & 1u));
                    out_comps[reg] = pc;
                    if (reg + 1u > max_reg) max_reg = reg + 1u;
                }
            }
        }
        return max_reg;
    }
    return 0u;
}

static uint8_t dxgi_fmt_comp_count(uint32_t fmt)
{
    switch (fmt) {
        case 2u: case 3u: case 4u:
        case 10u: case 11u: case 12u: case 13u: case 14u:
        case 27u: case 28u: case 29u: case 30u: case 31u: case 32u:
        case 87u: case 88u: case 90u: case 91u:
            return 4u;
        case 6u: case 7u: case 8u:
            return 3u;
        case 16u: case 17u: case 18u:
        case 34u: case 35u: case 36u: case 37u: case 38u:
        case 49u: case 50u: case 51u: case 52u:
            return 2u;
        case 41u: case 42u: case 43u:
        case 54u: case 56u: case 57u: case 58u: case 59u:
        case 61u: case 62u: case 63u: case 64u: case 65u:
            return 1u;
        default:
            return 0u;
    }
}

/* The synchronous compile of one lazy PSO (called with lp->lock held). */
static void lazy_pso_compile_body(struct devicex_lazy_pso* lp)
{
                    struct devicex_proxy* self = lp->proxy;
                    struct { uint64_t size_in_bytes; void* p_stream; } pc_desc;
                    HRESULT hr = E_FAIL;
                    pc_desc.size_in_bytes = (uint64_t)lp->stream_size;
                    pc_desc.p_stream = lp->stream_copy;
                    if (self && lp->stream_copy) {
                        /* DIAG: log guest IA layout of the first compiled PSOs. */
                        static volatile LONG ia_log = 0;
                        LONG iln = InterlockedIncrement(&ia_log);
                        size_t ioff = 0;
                        while (iln <= 16 && ioff + 8u <= lp->stream_size) {
                            uint32_t st = 0, rec = 0;
                            memcpy(&st, lp->stream_copy + ioff, 4);
                            if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u ||
                                ioff + rec > lp->stream_size) break;
                            if (st == 12u && rec >= 24u) {
                                const unsigned char* el = NULL;
                                uint32_t n_ia = 0, ei;
                                memcpy(&el, lp->stream_copy + ioff + 8u, sizeof(void*));
                                memcpy(&n_ia, lp->stream_copy + ioff + 16u, 4);
                                for (ei = 0; el && ei < n_ia && ei < 16u; ei++) {
                                    const char* sn = NULL;
                                    uint32_t v[6];
                                    memcpy(&sn, el + (size_t)ei * 32u, sizeof(void*));
                                    memcpy(v, el + (size_t)ei * 32u + 8u, sizeof v);
                                    log_event(self, 0x2B0, S_OK, NULL, NULL,
                                              "lazy_pso.ia #%ld e%u: %s%u fmt=%u slot=%u off=%u cls=%u step=%u",
                                              (long)iln, ei, sn ? sn : "?", v[0], v[1], v[2], v[3],
                                              v[4], v[5]);
                                }
                                if (!n_ia)
                                    log_event(self, 0x2B0, S_OK, NULL, NULL,
                                              "lazy_pso.ia #%ld: empty", (long)iln);
                                break;
                            }
                            ioff += rec;
                        }
                    }
                    if (self && self->real && self->real_vtable &&
                        self->real_slots > SLOT_CREATE_PIPELINE_STATE && lp->stream_copy) {
                        hr = ((fn_create3)self->real_vtable[SLOT_CREATE_PIPELINE_STATE])(
                            self->real, &pc_desc, &lp->riid, &lp->real_pso);
                        if (FAILED(hr) && lp->is_logical && hr == E_INVALIDARG) {
                            /* Translated --logical-hlsl VS shaders name IA inputs TEXCOORD0..N.
                             * Preserve the guest's exact Format/InputSlot/AlignedByteOffset from
                             * lp->ia_copy and only rename SemanticName="TEXCOORD", SemanticIndex=i. */
                            static const char k_tc_name[] = "TEXCOORD";
                            size_t off = 0;
                            int patched = 0;
                            uint8_t vs_comps[16];
                            uint32_t vs_n = 0u;
                            memset(vs_comps, 0, sizeof vs_comps);
                            /* First find the translated VS bytecode (subobject 1) so we can
                             * match each IA element to the VS's actual TEXCOORD<reg> slot. */
                            while (off + 8u <= lp->stream_size) {
                                uint32_t st = 0, rec = 0;
                                memcpy(&st, lp->stream_copy + off, 4);
                                if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u ||
                                    off + rec > lp->stream_size) break;
                                if (st == 1u && rec >= 24u) {
                                    const unsigned char* vbc = NULL;
                                    uint64_t vsz = 0;
                                    memcpy(&vbc, lp->stream_copy + off + 8u, sizeof(void*));
                                    memcpy(&vsz, lp->stream_copy + off + 16u, 8);
                                    if (vbc && vsz >= 36u && vsz <= (16u << 20))
                                        vs_n = dxil_vs_isgn_comp_counts(vbc, (size_t)vsz, vs_comps);
                                    break;
                                }
                                off += rec;
                            }
                            off = 0;
                            while (off + 8u <= lp->stream_size) {
                                uint32_t st = 0, rec = 0;
                                memcpy(&st, lp->stream_copy + off, 4);
                                if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u ||
                                    off + rec > lp->stream_size) break;
                                if (st == 12u && rec >= 24u) {
                                    unsigned char* elems = NULL;
                                    uint32_t n_ia = 0, ei;
                                    memcpy(&elems, lp->stream_copy + off + 8u, sizeof(void*));
                                    memcpy(&n_ia, lp->stream_copy + off + 16u, 4);
                                    if (elems && n_ia > 0u && n_ia <= 64u) {
                                        const char* sn = k_tc_name;
                                        uint32_t assign[64];
                                        uint8_t used_reg[16];
                                        int remapped = 0;
                                        memset(used_reg, 0, sizeof used_reg);
                                        for (ei = 0; ei < n_ia; ei++) assign[ei] = 0xFFFFFFFFu;
                                        if (vs_n > 0u && n_ia <= 16u) {
                                            /* Pass 1: keep identity mapping where component counts match. */
                                            for (ei = 0; ei < n_ia && ei < vs_n; ei++) {
                                                uint32_t fmt = 0;
                                                uint8_t ec;
                                                memcpy(&fmt, elems + (size_t)ei * 32u + 12u, 4);
                                                ec = dxgi_fmt_comp_count(fmt);
                                                if (ec && vs_comps[ei] == ec) {
                                                    assign[ei] = ei;
                                                    used_reg[ei] = 1u;
                                                }
                                            }
                                            /* Pass 2: match remaining elements by exact component count. */
                                            for (ei = 0; ei < n_ia; ei++) {
                                                uint32_t fmt = 0, r;
                                                uint8_t ec;
                                                if (assign[ei] != 0xFFFFFFFFu) continue;
                                                memcpy(&fmt, elems + (size_t)ei * 32u + 12u, 4);
                                                ec = dxgi_fmt_comp_count(fmt);
                                                if (!ec) continue;
                                                for (r = 0; r < vs_n; r++) {
                                                    if (!used_reg[r] && vs_comps[r] == ec) {
                                                        assign[ei] = r;
                                                        used_reg[r] = 1u;
                                                        if (r != ei) remapped = 1;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        /* Pass 3: fill any remaining elements with first unused slot. */
                                        for (ei = 0; ei < n_ia; ei++) {
                                            if (assign[ei] == 0xFFFFFFFFu) {
                                                uint32_t r = ei;
                                                if (r < 16u && used_reg[r]) {
                                                    for (r = 0; r < 16u; r++) if (!used_reg[r]) break;
                                                }
                                                assign[ei] = r;
                                                if (r < 16u) used_reg[r] = 1u;
                                            }
                                            memcpy(elems + (size_t)ei * 32u, &sn, sizeof(void*));
                                            memcpy(elems + (size_t)ei * 32u + 8u, &assign[ei], 4);
                                        }
                                        if (remapped && self) {
                                            log_event(self, 0x2B0, S_OK, NULL, NULL,
                                                      "lazy_pso.ia_remap: n=%u vs_n=%u map=[%u,%u,%u,%u]",
                                                      n_ia, vs_n,
                                                      n_ia > 0 ? assign[0] : 99u,
                                                      n_ia > 1 ? assign[1] : 99u,
                                                      n_ia > 2 ? assign[2] : 99u,
                                                      n_ia > 3 ? assign[3] : 99u);
                                        }
                                        patched = 1;
                                    }
                                    break;
                                }
                                off += rec;
                            }
                            if (patched) {
                                hr = ((fn_create3)self->real_vtable[SLOT_CREATE_PIPELINE_STATE])(
                                    self->real, &pc_desc, &lp->riid, &lp->real_pso);
                            }
                        }
                    }
                    LONG compile_n = 0;
                    {
                        static volatile LONG compile_log = 0;
                        LONG n = InterlockedIncrement(&compile_log);
                        compile_n = n;
                        if (n <= 30 && self) {
                            log_event(self, 0x2B0, hr, NULL, &lp->riid,
                                      "lazy_pso.compile #%ld: size=%zu logical=%d hr=0x%08lX",
                                      (long)n, lp->stream_size, lp->is_logical, (unsigned long)hr);
                        }
                        if (n >= 1 && n <= 6 && lp->stream_copy && SUCCEEDED(hr)) {
                            const char* dump_dir = getenv("DEVICEX_PRESENTX_FRAME_DIR");
                            size_t doff = 0;
                            while (doff + 24u <= lp->stream_size) {
                                uint32_t st = 0, rec = 0;
                                memcpy(&st, lp->stream_copy + doff, 4);
                                if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u ||
                                    doff + rec > lp->stream_size) break;
                                if ((st == 1u || st == 2u) && rec >= 24u) {
                                    const void* pbc = NULL;
                                    uint64_t bsz = 0;
                                    memcpy(&pbc, lp->stream_copy + doff + 8u, sizeof(void*));
                                    memcpy(&bsz, lp->stream_copy + doff + 16u, 8);
                                    if (pbc && bsz > 0 && bsz < (4u << 20)) {
                                        char fp[300];
                                        FILE* f = NULL;
                                        if (dump_dir) {
                                            int wn = snprintf(fp, sizeof(fp), "%s/pso%ld_%s.dxil",
                                                              dump_dir, (long)n,
                                                              st == 1u ? "vs" : "ps");
                                            if (wn > 0 && (size_t)wn < sizeof(fp))
                                                f = fopen(fp, "wb");
                                        }
                                        if (f) { fwrite(pbc, 1, (size_t)bsz, f); fclose(f); }
                                    }
                                }
                                doff += rec;
                            }
                        }
                    }
                    if (FAILED(hr) && self && (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER)) {
                        (void)diag_graphics_pso_get(self, &lp->riid, &lp->real_pso);
                    }
                    /* Identify the proven boot fetch VS (translated blob
                     * 13380 bytes, FNV1a64 0xe608d380b0fd4f85) while the
                     * stream copy is still alive. */
                    if (lp->stream_copy) {
                        size_t voff = 0;
                        while (voff + 24u <= lp->stream_size) {
                            uint32_t st = 0, rec = 0;
                            memcpy(&st, lp->stream_copy + voff, 4);
                            if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u ||
                                voff + rec > lp->stream_size) break;
                            if (st == 1u && rec >= 24u) {
                                const void* pbc = NULL;
                                uint64_t bsz = 0;
                                memcpy(&pbc, lp->stream_copy + voff + 8u, sizeof(void*));
                                memcpy(&bsz, lp->stream_copy + voff + 16u, 8);
                                if (pbc && bsz == 13380u &&
                                    fnv1a64(pbc, (size_t)bsz) == UINT64_C(0xe608d380b0fd4f85))
                                    lp->boot_fetch = 1;
                            }
                            voff += rec;
                        }
                        /* Matched boot PSO: report the actual fixed-function
                         * state while the stream copy is still alive.
                         * Payload follows the 8-byte record header. */
                        if (lp->boot_fetch || compile_n == 5 || compile_n == 6) {
                            size_t soff = 0;
                            while (soff + 8u <= lp->stream_size) {
                                uint32_t st = 0, rec = 0;
                                memcpy(&st, lp->stream_copy + soff, 4);
                                if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u ||
                                    soff + rec > lp->stream_size) break;
                                if (st == 8u && rec >= 56u) { /* BLEND */
                                    uint32_t w0, w1, bm[10];
                                    memcpy(&w0, lp->stream_copy + soff + 4, 4);
                                    memcpy(&w1, lp->stream_copy + soff + 8, 4);
                                    memcpy(bm, lp->stream_copy + soff + 12, sizeof bm);
                                    log_event(self, 12u * 8u, hr, NULL, NULL,
                                              "logical.pso#%ld.state: BLEND a2c=%u indep=%u rt0{en=%u "
                                              "logicEn=%u src=%u dst=%u op=%u srcA=%u dstA=%u opA=%u "
                                              "logic=%u wmask=%u}",
                                              (long)compile_n, w0, w1, bm[0], bm[1], bm[2], bm[3],
                                              bm[4], bm[5], bm[6], bm[7], bm[8], bm[9]);
                                } else if (st == 9u && rec >= 8u) { /* SAMPLE_MASK */
                                    uint32_t m;
                                    memcpy(&m, lp->stream_copy + soff + 4, 4);
                                    log_event(self, 12u * 8u, hr, NULL, NULL,
                                              "logical.pso#%ld.state: SAMPLE_MASK=0x%08x",
                                              (long)compile_n, m);
                                } else if (st == 10u && rec >= 44u) { /* RASTERIZER */
                                    uint32_t fill, cull, ccw, dbias, clip, msaa, aal;
                                    float dclamp, slope;
                                    memcpy(&fill, lp->stream_copy + soff + 4, 4);
                                    memcpy(&cull, lp->stream_copy + soff + 8, 4);
                                    memcpy(&ccw,  lp->stream_copy + soff + 12, 4);
                                    memcpy(&dbias, lp->stream_copy + soff + 16, 4);
                                    memcpy(&dclamp, lp->stream_copy + soff + 20, 4);
                                    memcpy(&slope, lp->stream_copy + soff + 24, 4);
                                    memcpy(&clip, lp->stream_copy + soff + 28, 4);
                                    memcpy(&msaa, lp->stream_copy + soff + 32, 4);
                                    memcpy(&aal, lp->stream_copy + soff + 36, 4);
                                    log_event(self, 12u * 8u, hr, NULL, NULL,
                                              "logical.pso#%ld.state: RASTER fill=%u cull=%u ccw=%u bias=%d "
                                              "clamp=%.4g slope=%.4g clip=%u msaa=%u aaline=%u",
                                              (long)compile_n, fill, cull, ccw, (int)dbias,
                                              (double)dclamp, (double)slope, clip, msaa, aal);
                                } else if ((st == 11u || st == 21u) && rec >= 56u) { /* DEPTH_STENCIL / 1 */
                                    uint32_t en, wm, func, sen;
                                    unsigned char sr, sw;
                                    memcpy(&en, lp->stream_copy + soff + 4, 4);
                                    memcpy(&wm, lp->stream_copy + soff + 8, 4);
                                    memcpy(&func, lp->stream_copy + soff + 12, 4);
                                    memcpy(&sen, lp->stream_copy + soff + 16, 4);
                                    sr = lp->stream_copy[soff + 20];
                                    sw = lp->stream_copy[soff + 21];
                                    log_event(self, 12u * 8u, hr, NULL, NULL,
                                              "logical.pso#%ld.state: DEPTH(t=%u) en=%u wmask=%u func=%u "
                                              "stencil_en=%u stencil_r/w=0x%02x/0x%02x",
                                              (long)compile_n, st, en, wm, func, sen, sr, sw);
                                }
                                soff += rec;
                            }
                        }
                    }
                    free(lp->ia_copy);
                    lp->ia_copy = NULL;
                    free(lp->stream_copy);
                    lp->stream_copy = NULL;
                    lp->compiled = SUCCEEDED(hr) ? 1 : -1;
}

/* ===================================================================== *
 * Background pipeline builder.
 *
 * The title creates >40k lazy PSOs while booting and loading and binds a
 * fraction of them; each used to compile synchronously on the recording
 * thread at first bind (seconds per world frame).  Now:
 *   - first bind queues the PSO at the FRONT of a priority deque served by a
 *     worker pool (DEVICEX_PSO_WORKERS, default clamp(cpus/3, 2, 6));
 *   - identical pipelines (same shader bytes, input-layout strings, state and
 *     root signature) compile once: a content key maps to one real PSO that
 *     later lazy PSOs share (AddRef);
 *   - graphics binds wait only out of a per-frame budget shared by the whole
 *     frame (DEVICEX_PSO_BUDGET_MS, default 250); past it the bind returns
 *     "pending" and the list skips those draws until the PSO is built;
 *   - compute binds always wait (a skipped dispatch corrupts results);
 *   - DEVICEX_ASYNC_PSO=0 restores fully synchronous compiles.
 * ===================================================================== */
#define PSOQ_CAP 65536u
static struct devicex_lazy_pso* g_psoq[PSOQ_CAP];
static uint32_t g_psoq_head, g_psoq_count;
static SRWLOCK g_psoq_lock = SRWLOCK_INIT;
static CONDITION_VARIABLE g_psoq_work_cv = CONDITION_VARIABLE_INIT;
static CONDITION_VARIABLE g_psoq_done_cv = CONDITION_VARIABLE_INIT;
static volatile LONG g_psoq_started;
static volatile LONG g_pso_budget_used_ms;      /* this frame */
static volatile LONG g_pso_stat_built, g_pso_stat_shared, g_pso_stat_failed;
static volatile LONG g_pso_stat_pending, g_pso_stat_waits;
static volatile LONGLONG g_pso_stat_build_qpc, g_pso_stat_wait_qpc;
static volatile LONG g_pso_stat_queue_peak;

/* ---- content-keyed share cache ---- */
#define PSO_SHARE_CAP 131072u
typedef struct { uint64_t key; void* real; int boot_fetch; int is_logical; } pso_share_entry;
static pso_share_entry* g_pso_share;
static SRWLOCK g_pso_share_lock = SRWLOCK_INIT;

static uint64_t pso_key_mix(uint64_t h, const void* p, size_t n)
{
    const unsigned char* b = (const unsigned char*)p;
    size_t i;
    for (i = 0; i < n; i++) h = (h ^ b[i]) * 0x100000001B3ull;
    return h;
}

static uint64_t lazy_pso_content_key(const struct devicex_lazy_pso* lp)
{
    uint64_t h = 0xCBF29CE484222325ull ^ (uint64_t)lp->is_logical;
    size_t off = 0;
    if (!lp->stream_copy) return 0;
    while (off + 8u <= lp->stream_size) {
        uint32_t st = 0, rec = 0;
        memcpy(&st, lp->stream_copy + off, 4);
        if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u || off + rec > lp->stream_size)
            return 0;
        h = pso_key_mix(h, &st, 4);
        if ((st >= 1u && st <= 6u) || st == 24u || st == 25u) {
            const unsigned char* bc = NULL;
            uint64_t bsz = 0;
            memcpy(&bc, lp->stream_copy + off + 8u, sizeof(void*));
            memcpy(&bsz, lp->stream_copy + off + 16u, 8);
            h = pso_key_mix(h, &bsz, 8);
            if (bc && bsz && bsz < (64u << 20)) {
                if (!range_readable(bc, (size_t)bsz)) return 0;
                h = pso_key_mix(h, bc, (size_t)bsz);
            }
        } else if (st == 12u) {
            const unsigned char* el = NULL;
            uint32_t n = 0, k;
            memcpy(&el, lp->stream_copy + off + 8u, sizeof(void*));
            memcpy(&n, lp->stream_copy + off + 16u, 4);
            h = pso_key_mix(h, &n, 4);
            for (k = 0; el && k < n && k < 64u; k++) {
                const char* sn = NULL;
                memcpy(&sn, el + (size_t)k * 32u, sizeof(void*));
                if (sn) h = pso_key_mix(h, sn, strlen(sn));
                h = pso_key_mix(h, el + (size_t)k * 32u + 8u, 24u);
            }
        } else if (st == 7u || st == 19u || st == 22u) {
            /* pointer payloads that never vary for our streams (zeroed) */
            h = pso_key_mix(h, lp->stream_copy + off + 8u, rec - 8u);
        } else {
            /* ROOT_SIGNATURE (pointer identity) and plain fixed-function state */
            h = pso_key_mix(h, lp->stream_copy + off + 4u, rec - 4u);
        }
        off += rec;
    }
    return h ? h : 1u;
}

static int pso_share_find(uint64_t key, void** real, int* boot_fetch)
{
    uint32_t i, k;
    int found = 0;
    if (!key || !g_pso_share) return 0;
    AcquireSRWLockShared(&g_pso_share_lock);
    for (k = 0; k < 64u; k++) {
        i = (uint32_t)((key + k) & (PSO_SHARE_CAP - 1u));
        if (!g_pso_share[i].key) break;
        if (g_pso_share[i].key == key) {
            *real = g_pso_share[i].real;
            *boot_fetch = g_pso_share[i].boot_fetch;
            ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)*real)[1])(*real);
            found = 1;
            break;
        }
    }
    ReleaseSRWLockShared(&g_pso_share_lock);
    return found;
}

static void pso_share_put(uint64_t key, void* real, int boot_fetch)
{
    uint32_t i, k;
    if (!key || !real) return;
    AcquireSRWLockExclusive(&g_pso_share_lock);
    if (!g_pso_share) g_pso_share = (pso_share_entry*)calloc(PSO_SHARE_CAP, sizeof(pso_share_entry));
    for (k = 0; g_pso_share && k < 64u; k++) {
        i = (uint32_t)((key + k) & (PSO_SHARE_CAP - 1u));
        if (g_pso_share[i].key == key) break;
        if (!g_pso_share[i].key) {
            g_pso_share[i].key = key;
            g_pso_share[i].real = real;   /* the cache keeps its own reference */
            g_pso_share[i].boot_fetch = boot_fetch;
            ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)real)[1])(real);
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_pso_share_lock);
}

static int pso_async_on(void)
{
    static int on = -1;
    if (on < 0) {
        const char* e = getenv("DEVICEX_ASYNC_PSO");
        on = (e && e[0] == '0') ? 0 : 1;
    }
    return on;
}

/* Compile (or share) one lazy PSO; any thread. */
static void lazy_pso_build(struct devicex_lazy_pso* lp)
{
    LARGE_INTEGER t0, t1;
    if (lp->compiled != 0) return;
    AcquireSRWLockExclusive(&lp->lock);
    if (lp->compiled == 0) {
        uint64_t key = lazy_pso_content_key(lp);
        void* shared = NULL;
        int bf = 0;
        if (pso_share_find(key, &shared, &bf)) {
            lp->real_pso = shared;
            lp->boot_fetch = bf;
            free(lp->ia_copy);
            lp->ia_copy = NULL;
            free(lp->stream_copy);
            lp->stream_copy = NULL;
            lp->compiled = 1;
            InterlockedIncrement(&g_pso_stat_shared);
        } else {
            QueryPerformanceCounter(&t0);
            lazy_pso_compile_body(lp);
            QueryPerformanceCounter(&t1);
            InterlockedAdd64(&g_pso_stat_build_qpc, t1.QuadPart - t0.QuadPart);
            if (lp->compiled == 1) {
                InterlockedIncrement(&g_pso_stat_built);
                pso_share_put(key, lp->real_pso, lp->boot_fetch);
            } else {
                InterlockedIncrement(&g_pso_stat_failed);
            }
        }
    }
    ReleaseSRWLockExclusive(&lp->lock);
    AcquireSRWLockExclusive(&g_psoq_lock);
    WakeAllConditionVariable(&g_psoq_done_cv);
    ReleaseSRWLockExclusive(&g_psoq_lock);
}

static DWORD WINAPI pso_worker(LPVOID unused)
{
    (void)unused;
    for (;;) {
        struct devicex_lazy_pso* lp;
        AcquireSRWLockExclusive(&g_psoq_lock);
        while (!g_psoq_count) SleepConditionVariableSRW(&g_psoq_work_cv, &g_psoq_lock, INFINITE, 0);
        lp = g_psoq[g_psoq_head];
        g_psoq_head = (g_psoq_head + 1u) & (PSOQ_CAP - 1u);
        g_psoq_count--;
        ReleaseSRWLockExclusive(&g_psoq_lock);
        lazy_pso_build(lp);
        InterlockedExchange(&lp->queued, 0);
        lazy_pso_release(lp);
    }
}

static void pso_workers_start(void)
{
    if (InterlockedCompareExchange(&g_psoq_started, 1, 0) != 0) return;
    {
        const char* e = getenv("DEVICEX_PSO_WORKERS");
        const char* pr = getenv("DEVICEX_PSO_WORKER_PRIORITY");
        DWORD cpus = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
        int n = e ? atoi(e) : (int)(cpus / 3u);
        int prio = pr ? atoi(pr) : THREAD_PRIORITY_BELOW_NORMAL;
        int k;
        if (n < 2) n = 2;
        if (n > 12) n = 12;
        for (k = 0; k < n; k++) {
            HANDLE h = CreateThread(NULL, 0, pso_worker, NULL, 0, NULL);
            if (h) { SetThreadPriority(h, prio); CloseHandle(h); }
        }
    }
}

/* Queue lp (front = needed by a draw now).  Takes a reference while queued. */
static void pso_enqueue(struct devicex_lazy_pso* lp, int front)
{
    if (lp->compiled != 0) return;
    pso_workers_start();
    AcquireSRWLockExclusive(&g_psoq_lock);
    if (!lp->queued && g_psoq_count < PSOQ_CAP) {
        lp->queued = 1;
        InterlockedIncrement(&lp->refs);
        if (front) {
            g_psoq_head = (g_psoq_head + PSOQ_CAP - 1u) & (PSOQ_CAP - 1u);
            g_psoq[g_psoq_head] = lp;
        } else {
            g_psoq[(g_psoq_head + g_psoq_count) & (PSOQ_CAP - 1u)] = lp;
        }
        g_psoq_count++;
        if ((LONG)g_psoq_count > g_pso_stat_queue_peak) g_pso_stat_queue_peak = (LONG)g_psoq_count;
        WakeConditionVariable(&g_psoq_work_cv);
    }
    ReleaseSRWLockExclusive(&g_psoq_lock);
}

/* Bind-time: make lp usable.  Returns 1 when compiled (or failed -> diag),
 * 0 when it is still building and this frame's wait budget is spent. */
static int pso_async_resolve(struct devicex_lazy_pso* lp)
{
    static LONG budget_ms = -1;
    LARGE_INTEGER f, t0, t1;
    if (!pso_async_on()) {
        lazy_pso_build(lp);
        return 1;
    }
    if (budget_ms < 0) {
        const char* e = getenv("DEVICEX_PSO_BUDGET_MS");
        budget_ms = e ? atol(e) : 250;
    }
    pso_enqueue(lp, 1);
    QueryPerformanceFrequency(&f);
    QueryPerformanceCounter(&t0);
    InterlockedIncrement(&g_pso_stat_waits);
    AcquireSRWLockExclusive(&g_psoq_lock);
    for (;;) {
        LONG left;
        if (lp->compiled != 0) break;
        if (lp->is_compute) {
            left = 1000;   /* compute: wait as long as it takes */
        } else {
            LONG used;
            QueryPerformanceCounter(&t1);
            used = g_pso_budget_used_ms + (LONG)((t1.QuadPart - t0.QuadPart) * 1000 / f.QuadPart);
            left = budget_ms - used;
            if (left <= 0) break;
        }
        SleepConditionVariableSRW(&g_psoq_done_cv, &g_psoq_lock, (DWORD)left, 0);
    }
    ReleaseSRWLockExclusive(&g_psoq_lock);
    QueryPerformanceCounter(&t1);
    InterlockedAdd64(&g_pso_stat_wait_qpc, t1.QuadPart - t0.QuadPart);
    if (!lp->is_compute)
        InterlockedAdd(&g_pso_budget_used_ms, (LONG)((t1.QuadPart - t0.QuadPart) * 1000 / f.QuadPart));
    if (lp->compiled == 0) {
        InterlockedIncrement(&g_pso_stat_pending);
        return 0;
    }
    return 1;
}

/* Present: new frame budget; every perf window: one pso.async line. */
static void pso_async_frame(struct devicex_proxy* self, int emit)
{
    InterlockedExchange(&g_pso_budget_used_ms, 0);
    if (emit) {
        LARGE_INTEGER f;
        LONG built = InterlockedExchange(&g_pso_stat_built, 0);
        LONGLONG bq = InterlockedExchange64(&g_pso_stat_build_qpc, 0);
        LONGLONG wq = InterlockedExchange64(&g_pso_stat_wait_qpc, 0);
        uint32_t qn;
        QueryPerformanceFrequency(&f);
        AcquireSRWLockShared(&g_psoq_lock);
        qn = g_psoq_count;
        ReleaseSRWLockShared(&g_psoq_lock);
        trace_emit(self, "pso.async", 0,
                   "built=%ld shared=%ld failed=%ld pending_binds=%ld waits=%ld "
                   "build_ms=%.1f(avg %.2f) wait_ms=%.1f queue=%u peak=%ld",
                   (long)built, (long)InterlockedExchange(&g_pso_stat_shared, 0),
                   (long)InterlockedExchange(&g_pso_stat_failed, 0),
                   (long)InterlockedExchange(&g_pso_stat_pending, 0),
                   (long)InterlockedExchange(&g_pso_stat_waits, 0),
                   (double)bq * 1000.0 / (double)f.QuadPart,
                   built ? (double)bq * 1000.0 / (double)f.QuadPart / (double)built : 0.0,
                   (double)wq * 1000.0 / (double)f.QuadPart, qn,
                   (long)g_pso_stat_queue_peak);
    }
}

static void* lazy_pso_resolve_ex(void* pso, uint32_t* out_kind)
{
    struct devicex_lazy_pso* lp;
    void* real;
    if (out_kind) *out_kind = 0u;
    if (!pso) return NULL;
    if (range_readable(pso, sizeof(struct devicex_lazy_pso))) {
        lp = (struct devicex_lazy_pso*)pso;
        if (lp->vtable == g_lazy_pso_vtbl && lp->magic == DEVICEX_LAZY_PSO_MAGIC) {
            if (lp->compiled == 0) {
                if (!pso_async_resolve(lp)) {
                    /* still building and the frame's wait budget is spent:
                     * the caller skips draws with this PSO until it is ready */
                    if (out_kind) *out_kind = 3u;
                    return NULL;
                }
            }
            if (out_kind) {
                if (lp->compiled == 1) *out_kind = lp->is_logical ? 1u : 0u;
                else *out_kind = 2u;
            }
            return unwrap_arg(lp->real_pso);
        }
    }
    real = unwrap_arg(pso);
    if (out_kind && real && (real == g_diag_cs_pso_ptr || real == g_diag_gfx_pso_ptr)) {
        *out_kind = 2u;
    }
    return real;
}

/* Copy the retained slot-0 input layout out of a lazy PSO; clears out->n when
 * the object is not a lazy PSO or its layout was unsupported. */
static int lazy_pso_rect_layout(void* pso, struct devicex_rect_layout* out)
{
    struct devicex_lazy_pso* lp;
    if (!out) return 0;
    out->n = 0;
    if (!pso || !range_readable(pso, sizeof(struct devicex_lazy_pso))) return 0;
    lp = (struct devicex_lazy_pso*)pso;
    if (lp->vtable != g_lazy_pso_vtbl || lp->magic != DEVICEX_LAZY_PSO_MAGIC) return 0;
    *out = lp->rect;
    return out->n != 0;
}

/* 1 when the object is a lazy PSO whose VS is the proven boot fetch shader. */
static int lazy_pso_boot_fetch(void* pso)
{
    struct devicex_lazy_pso* lp;
    if (!pso || !range_readable(pso, sizeof(struct devicex_lazy_pso))) return 0;
    lp = (struct devicex_lazy_pso*)pso;
    if (lp->vtable != g_lazy_pso_vtbl || lp->magic != DEVICEX_LAZY_PSO_MAGIC) return 0;
    return lp->boot_fetch;
}

static HRESULT STDMETHODCALLTYPE list_reset(void* self_pointer, void* allocator,
                                            void* pso)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    uint32_t kind = 0u;
    void* real_pso;
    if (!wrap || !wrap->real) return E_POINTER;
    if (wrap->list_closed && wrap->allocator) wrap->allocator->open_lists++;
    wrap->list_closed = 0;
    wrap->used_count = 0;
    wrap->rec_count = 0;
    wrap->rec_draw_count = 0;
    wrap->ia_defer_count = 0;
    wrap->reset_gen = (uint32_t)InterlockedIncrement(&g_list_gen);
    wrap->guest_heap_count = 0;
    wrap->gfx_root_sig = NULL;
    wrap->compute_root_sig = NULL;
    real_pso = lazy_pso_resolve_ex(pso, &kind);
    wrap->bound_pso_guest = pso;
    wrap->bound_pso_kind = kind;
    wrap->bound_pso_valid = (real_pso != NULL);
    wrap->bound_pso_real = real_pso;
    lazy_pso_rect_layout(pso, &wrap->rect_layout);
    wrap->bound_boot_fetch = lazy_pso_boot_fetch(pso);
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 25u;
    {
        HRESULT hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, void*, void*))
                          (*(void***)wrap->real)[10])(wrap->real, unwrap_arg(allocator),
                                                      real_pso);
        if (FAILED(hr) && wrap->proxy)
            log_event(wrap->proxy, 10u * 8u, hr, NULL, NULL,
                      "list.reset failure: native=%p allocator=%p",
                      wrap->real, allocator);
        if (SUCCEEDED(hr)) {
            wrap->last_gfx_rt0 = 0;
            wrap->last_gfx_rt1 = 0;
            memset(wrap->last_gfx_rt, 0, sizeof(wrap->last_gfx_rt));
            memset(wrap->last_cs_rt, 0, sizeof(wrap->last_cs_rt));
            wrap->last_gfx_rtv = 0;
            wrap->last_gfx_dsv = 0;
            wrap->last_gfx_topology = 0;
            wrap->vb0_guest_va = 0;
            wrap->vb0_guest_size = wrap->vb0_guest_stride = 0;
            wrap->vb0_real_va = 0;
            wrap->vb0_real_size = wrap->vb0_real_stride = 0;
            wrap->gfx_srv0 = 0;
            list_upload_release_all(wrap);
#if defined(DEVICEX_HAVE_LOGICAL)
            wrap->ib_deferred = 0;
            wrap->vb0_deferred = 0;
            /* A reset can race a queue_execute that is still fence-waiting on
             * this list (it holds exec_sync_lock across the wait).  Skipping
             * the slot rewind then leaks snapshot slots until every draw fails
             * closed (whole black frames).  Drain that submission first. */
            if (InterlockedCompareExchange(&wrap->logical_inflight, 0, 0) != 0 && wrap->proxy) {
                static volatile LONG drain_log = 0;
                AcquireSRWLockExclusive(&wrap->proxy->exec_sync_lock);
                ReleaseSRWLockExclusive(&wrap->proxy->exec_sync_lock);
                if (InterlockedCompareExchange(&wrap->logical_inflight, 0, 0) != 0) {
                    /* fence wait timed out or was skipped: the GPU no longer
                     * owns these slots in any recoverable way; reclaim them. */
                    InterlockedExchange(&wrap->logical_inflight, 0);
                    if (InterlockedIncrement(&drain_log) <= 8)
                        log_event(wrap->proxy, 10u * 8u, S_OK, NULL, NULL,
                                  "list.reset: reclaimed leaked logical_inflight list=%p next=%u",
                                  wrap->real, wrap->logical_draw_next);
                }
            }
            /* Reuse snapshot slots only when no submitted list still
             * references them; a live queue_execute holds logical_inflight
             * until its fence wait completes.  The offscreen capture buffer
             * survives the fence (a reexecute may still read it) and is dropped
             * only here or at wrap_free. */
            wrap->dbg_resets++;
            if (InterlockedCompareExchange(&wrap->logical_inflight, 0, 0) == 0) {
                wrap->logical_draw_next = 0;
                if (wrap->logical_capture) {
                    ((ULONG (STDMETHODCALLTYPE*)(void*))
                         (*(void***)wrap->logical_capture)[2])(wrap->logical_capture);
                    wrap->logical_capture = NULL;
                    wrap->logical_capture_w = wrap->logical_capture_h = 0;
                    wrap->logical_capture_pitch = 0;
                    wrap->logical_capture_reported = 0;
                }
            }
#endif
        }
        return hr;
    }
}

static HRESULT STDMETHODCALLTYPE list_reset_x(void* self_pointer, void* a1, void* a2, uint64_t a3)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* w1 = wrap_from_guest(a1);
    struct devicex_wrap* w2 = wrap_from_guest(a2);
    static volatile LONG resetx_log = 0;
    if (!wrap || !wrap->real) return E_POINTER;
    if (InterlockedIncrement(&resetx_log) <= 8 && wrap->proxy) {
        log_event(wrap->proxy, 139u * 8u, S_OK, NULL, NULL,
                  "list.reset_x #%ld: a1=%p(kind=%u) a2=%p(kind=%u) a3=0x%llx closed=%u",
                  (long)resetx_log, a1, w1 ? w1->kind : 0u, a2, w2 ? w2->kind : 0u,
                  (unsigned long long)a3, wrap->list_closed);
    }
    if (w1 && w1->kind == KIND_ALLOCATOR) {
        return list_reset(self_pointer, a1, a2);
    }
    if (w2 && w2->kind == KIND_ALLOCATOR) {
        return list_reset(self_pointer, a2, a1);
    }
    if (wrap->allocator && wrap->allocator->real) {
        return list_reset(self_pointer, wrap->allocator, a1);
    }
    return S_OK;
}

#if defined(DEVICEX_HAVE_LOGICAL)
/* Hand out the next per-draw snapshot binder for this recording.  Each opted-in
 * graphics pass gets its own binder because the descriptor/VA state is
 * committed at record time: several draws on one list must not overwrite one
 * another's published %desc_map/%va_map before the list is submitted. */
static devicex_logical_binder* logical_draw_binder(struct devicex_wrap* wrap,
                                                   uint32_t* slot)
{
    devicex_logical_desc desc = {0};
    *slot = wrap->logical_draw_next;
    if (*slot >= sizeof(wrap->logical_draw) / sizeof(wrap->logical_draw[0])) {
        static volatile LONG ovf_log = 0;
        if (InterlockedIncrement(&ovf_log) <= 12 && wrap->proxy)
            log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                      "logical.slot_overflow: list=%p next=%u resets=%u execs=%u inflight=%ld closed=%d",
                      wrap->real, wrap->logical_draw_next, wrap->dbg_resets, wrap->dbg_execs,
                      (long)wrap->logical_inflight, wrap->list_closed);
        return NULL;
    }
    if (!wrap->logical_draw[*slot]) {
        desc.struct_size = sizeof(desc);
        desc.version = DEVICEX_LOGICAL_DESC_VERSION;
        desc.view_flags = DEVICEX_LOGICAL_VIEW_RAW_SPACE7;
        desc.va_map_bytes = 64u * 1024u;
        desc.desc_map_bytes = 64u * 1024u;
        desc.va_heap_bytes = 2u * DEVICEX_LOGICAL_PAGE_BYTES;
        if (FAILED(devicex_logical_create(wrap->proxy->real, &desc,
                                          &wrap->logical_draw[*slot])))
            return NULL;
    }
    wrap->logical_draw_next++;
    return wrap->logical_draw[*slot];
}

/* Diagnostic C ABI in devicex_dxgi.cpp: retained READBACK copy of the offscreen
 * target plus a mapped non-black pixel count (opt-in only). */
extern HRESULT devicex_capture_offscreen(void* device, void* list, void* texture,
                                         UINT width, UINT height, UINT state,
                                         void** out, UINT* row_pitch);
extern UINT64 devicex_count_offscreen(void* buffer, UINT width, UINT height,
                                      UINT pitch);

/* Report a counted offscreen capture once, right after the submission fence
 * drains it (called from both queue_execute wait paths before decrement). */
static void logical_offscreen_report(const void* const* lists, UINT count)
{
    UINT i;
    for (i = 0; i < count; i++) {
        struct devicex_wrap* lw = wrap_from_guest(lists[i]);
        if (lw && lw->logical_capture && !lw->logical_capture_reported) {
            UINT64 nb;
            lw->logical_capture_reported = 1;
            nb = devicex_count_offscreen(lw->logical_capture,
                                         lw->logical_capture_w,
                                         lw->logical_capture_h,
                                         lw->logical_capture_pitch);
            if (nb == ~(UINT64)0) {
                log_event(lw->proxy, 40u * 8u, S_OK, NULL, NULL,
                          "logical.offscreen: %ux%u pitch=%u map error",
                          lw->logical_capture_w, lw->logical_capture_h,
                          lw->logical_capture_pitch);
            } else {
                log_event(lw->proxy, 40u * 8u, S_OK, NULL, NULL,
                          "logical.offscreen: %ux%u pitch=%u nonblack=%llu",
                          lw->logical_capture_w, lw->logical_capture_h,
                          lw->logical_capture_pitch, (unsigned long long)nb);
            }
        }
    }
}

static uint32_t rs2t_typed_srv_format(uint32_t fmt)
{
    switch (fmt) {
    case 1u:  return 2u;  /* R32G32B32A32_TYPELESS -> FLOAT */
    case 5u:  return 6u;  /* R32G32B32_TYPELESS -> FLOAT */
    case 9u:  return 10u; /* R16G16B16A16_TYPELESS -> FLOAT */
    case 15u: return 16u; /* R32G32_TYPELESS -> FLOAT */
    case 19u: return 21u; /* R32G8X24_TYPELESS -> R32_FLOAT_X8X24_TYPELESS */
    case 23u: return 24u; /* R10G10B10A2_TYPELESS -> UNORM */
    case 27u: return 28u; /* R8G8B8A8_TYPELESS -> UNORM */
    case 33u: return 34u; /* R16G16_TYPELESS -> FLOAT */
    case 39u: return 41u; /* R32_TYPELESS -> R32_FLOAT */
    case 44u: return 46u; /* R24G8_TYPELESS -> R24_UNORM_X8_TYPELESS */
    case 48u: return 49u; /* R8G8_TYPELESS -> UNORM */
    case 53u: return 56u; /* R16_TYPELESS -> R16_UNORM */
    case 60u: return 61u; /* R8_TYPELESS -> R8_UNORM */
    case 70u: return 71u; /* BC1_TYPELESS -> UNORM */
    case 73u: return 74u; /* BC2_TYPELESS -> UNORM */
    case 76u: return 77u; /* BC3_TYPELESS -> UNORM */
    case 79u: return 80u; /* BC4_TYPELESS -> UNORM */
    case 82u: return 83u; /* BC5_TYPELESS -> UNORM */
    case 90u: return 87u; /* B8G8R8A8_TYPELESS -> UNORM */
    case 94u: return 95u; /* BC6H_TYPELESS -> UF16 */
    case 97u: return 98u; /* BC7_TYPELESS -> UNORM */
    case 117u: case 118u: case 119u: return 21u; /* Xbox D16_UNORM_S8_UINT -> R32_FLOAT_X8X24 */
    case 120u: return 22u; /* Xbox X16_S8 -> X32_TYPELESS_G8X24_UINT */
    default:  return fmt;
    }
}

static uint64_t rs2t_fast_hash(const void* ptr, size_t len)
{
    const uint8_t* p = (const uint8_t*)ptr;
    uint64_t h = 0xCBF29CE484222325ull ^ (uint64_t)len;
    size_t step = len > 65536u ? 128u : 32u;
    size_t i;
    for (i = 0; i + 8u <= len; i += step) {
        uint64_t w;
        memcpy(&w, p + i, 8);
        h = (h ^ w) * 0x100000001B3ull;
    }
    return h ? h : 1ull;
}

/* Detile & track a CPU-written placed_shadow texture (e.g. Scaleform glyph
 * atlases and streamed UI art) on first sample and whenever guest_va changes. */
static void logical_sync_placed_texture(struct devicex_proxy* self, struct devicex_wrap* res)
{
    uint64_t rdesc[8];
    uint16_t mips = 1u, arrays = 1u;
    uint32_t dim = 0u, nsub;
    if (!self || !self->real || !res || !res->real) return;
    if (!cpu_upload_on(self)) return;
    if (res->res.flags & 7u) return; /* RT / DS / UAV: GPU-rendered */
    if (!res->res.xmem_cpu || !range_readable(res->res.xmem_cpu, 64u)) return;
    /* Static placed textures only need detile+track once; avoid per-draw hashing. */
    if (res->shadow_tracked && res->res.format != 61u && res->res.format != 65u) return;

    memset(rdesc, 0, sizeof rdesc);
    ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)res->real)[10])(res->real, rdesc);
    memcpy(&dim, (const unsigned char*)rdesc + 0, 4);
    memcpy(&arrays, (const unsigned char*)rdesc + 0x1c, 2);
    memcpy(&mips, (const unsigned char*)rdesc + 0x1e, 2);
    if (!mips) mips = 1u;
    if (!arrays) arrays = 1u;
    if (dim == 4u) arrays = 1u;
    nsub = (uint32_t)mips * (uint32_t)arrays;
    if (nsub == 0u || nsub > 1024u) return;

    if (res->res.xbox_layout > 0x100u && self->detile) {
        devicex_texboot_subresource* subs =
            (devicex_texboot_subresource*)calloc(nsub, sizeof(*subs));
        devicex_texboot_plan plan;
        if (!subs) return;
        memset(&plan, 0, sizeof plan);
        if (SUCCEEDED(devicex_texboot_plan_for2(self->real, rdesc, &plan, subs, nsub))) {
            plan.xbox_layout = res->res.xbox_layout;
            devicex_texboot_resolve(&plan);
            if (plan.layout_known && plan.mode_supported && plan.tiled_size > 0u &&
                plan.footprint_total > 0u && plan.tiled_size <= (64ull << 20) &&
                range_readable(res->res.xmem_cpu, (size_t)plan.tiled_size)) {
                /* Change detection must be byte-exact: the old sampled hash
                 * (8 of every 128 bytes) missed small glyphs a font cache
                 * rasterised into a tiled atlas, which then never reached the
                 * GPU (x-height letters missing from menu text).  Full compare
                 * against a tiled shadow, once per submit epoch. */
                size_t tsz = (size_t)plan.tiled_size;
                LONG epoch = g_submit_epoch;
                int changed = 0;
                if (!res->linear_upload) {
                    res->linear_upload = malloc((size_t)plan.footprint_total);
                }
                if (res->tiled_shadow && res->tiled_shadow_size == tsz) {
                    if (res->tiled_sync_epoch != epoch) {
                        res->tiled_sync_epoch = epoch;
                        changed = memcmp(res->tiled_shadow, res->res.xmem_cpu, tsz) != 0;
                    }
                } else {
                    free(res->tiled_shadow);
                    res->tiled_shadow = (unsigned char*)malloc(tsz);
                    res->tiled_shadow_size = res->tiled_shadow ? tsz : 0;
                    res->tiled_sync_epoch = epoch;
                    changed = 1;
                }
                if (res->linear_upload && changed) {
                    if (res->tiled_shadow) memcpy(res->tiled_shadow, res->res.xmem_cpu, tsz);
                    if (devicex_texboot_detile(self->detile, self->detile_user, &plan,
                                               res->tiled_shadow ? res->tiled_shadow
                                                                 : (const unsigned char*)res->res.xmem_cpu,
                                               res->linear_upload) == 0) {
                        res->shadow_detile_hash = 1;
                        if (!res->shadow_tracked) {
                            if (SUCCEEDED(devicex_cpuup_track(self->real, res->real,
                                                              res->linear_upload,
                                                              (size_t)plan.footprint_total,
                                                              NULL, res->res.pc_state))) {
                                res->shadow_real = res->real;
                                res->shadow_tracked = 1;
                                trk_list_add(res);
                                res->shadow_last_state = res->res.pc_state;
                                res->shadow_tiled = 1;
                                InterlockedIncrement(&self->cpu_upload_tracks);
                            }
                        }
                    }
                }
            }
        }
        free(subs);
    } else if ((res->res.xbox_layout <= 1u || res->res.xbox_layout == 0x100u) &&
               !res->shadow_tracked &&
               self->real_slots > SLOT_GET_COPYABLE_FOOTPRINTS &&
               self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS]) {
        uint64_t total = 0u;
        ((void (STDMETHODCALLTYPE*)(void*, const void*, UINT, UINT, UINT64,
                                    void*, void*, void*, UINT64*))
             self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS])(
            self->real, rdesc, 0, nsub, 0, NULL, NULL, NULL, &total);
        if (total > 0u && total <= (64ull << 20) &&
            range_readable(res->res.xmem_cpu, (size_t)total)) {
            if (SUCCEEDED(devicex_cpuup_track(self->real, res->real, res->res.xmem_cpu,
                                              (size_t)total, NULL, res->res.pc_state))) {
                res->shadow_real = res->real;
                res->shadow_tracked = 1;
                trk_list_add(res);
                res->shadow_last_state = res->res.pc_state;
                InterlockedIncrement(&self->cpu_upload_tracks);
            }
        }
    }
}

static uint32_t plt2_hash_slot(uint64_t va, uint32_t width, uint32_t height, uint32_t fmt)
{
    uint64_t h = va ^ ((uint64_t)width << 16) ^ ((uint64_t)height << 32) ^ ((uint64_t)fmt << 48);
    h ^= h >> 33;
    h *= 0xFF51AFD7ED558CCDull;
    h ^= h >> 33;
    return (uint32_t)(h & 4095u);
}

/* Resolve a 'PLT2' (CreatePlacedSRV Texture2D) descriptor to a cached PC
 * ID3D12Resource in O(1), lazily creating, detiling, and tracking CPU uploads
 * on first sample.  Returns an AddRef'd PC ID3D12Resource* or NULL. */
static void* logical_resolve_plt2(struct devicex_proxy* self, const uint32_t words[8],
                                  uint32_t* out_state, uint32_t* out_comp_map,
                                  uint32_t* out_array_size, uint32_t* out_srv_fmt,
                                  uint32_t* out_cache_idx, uint32_t* out_mips)
{
    uint32_t width = words[1], height = words[2], fmt = words[3], view_dim = words[6];
    uint64_t va = ((uint64_t)words[5] << 32) | words[4];
    uint32_t start, probe, idx = 0xFFFFFFFFu, srv_fmt;
    void* real = NULL;
    static volatile LONG plt2_log = 0;

    if (!self || !self->real || !va || !width || !height) return NULL;
    if (width > 16384u || height > 16384u) return NULL;
    srv_fmt = rs2t_typed_srv_format(fmt);
    if (out_srv_fmt) *out_srv_fmt = srv_fmt;
    if (out_comp_map) *out_comp_map = 5768u;
    if (out_array_size) *out_array_size = 1u;
    if (out_mips) *out_mips = 1u;

    start = plt2_hash_slot(va, width, height, fmt);

    /* Fast path: O(1) read-locked lookup in plt2_cache (never touches wrap_lock). */
    AcquireSRWLockShared(&self->plt2_lock);
    for (probe = 0u; probe < 64u; probe++) {
        uint32_t s = (start + probe) & 4095u;
        if (!self->plt2_cache[s].occupied) break;
        if (self->plt2_cache[s].va == va &&
            self->plt2_cache[s].width == width &&
            self->plt2_cache[s].height == height &&
            self->plt2_cache[s].fmt == fmt) {
            if (self->plt2_cache[s].failed) {
                ReleaseSRWLockShared(&self->plt2_lock);
                return NULL;
            }
            if (self->plt2_cache[s].real) {
                /* Retry detile+track for streamed textures whose pages were not
                 * yet committed on their first draw. */
                if (!self->plt2_cache[s].tracked &&
                    ((++self->plt2_cache[s].retry_tick & 1u) == 0u) &&
                    range_readable((const void*)(uintptr_t)va, 64u)) {
                    break; /* fall through to exclusive lock retry */
                }
                real = self->plt2_cache[s].real;
                ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)real)[1])(real);
                if (out_state) *out_state = self->plt2_cache[s].pc_state;
                if (out_comp_map) *out_comp_map = self->plt2_cache[s].comp_map ? self->plt2_cache[s].comp_map : 5768u;
                if (out_array_size) *out_array_size = self->plt2_cache[s].array_size ? self->plt2_cache[s].array_size : 1u;
                if (out_mips) *out_mips = self->plt2_cache[s].mips ? self->plt2_cache[s].mips : 1u;
                if (out_cache_idx) *out_cache_idx = s;
                ReleaseSRWLockShared(&self->plt2_lock);
                return real;
            }
            break;
        }
    }
    ReleaseSRWLockShared(&self->plt2_lock);

    /* Cold path (first sample only): check if a KIND_RESOURCE wrap already backs this VA+size. */
    AcquireSRWLockShared(&self->wrap_lock);
    {
        struct devicex_wrap* walk;
        for (walk = self->res_wraps; walk; walk = walk->next_res) {
            if (!walk->real) continue;
            if (walk->res.dimension != 3u) continue;
            if (walk->res.xmem_gpu_va != va) continue;
            if (walk->res.width != (uint64_t)width || walk->res.height != height) continue;
            if (walk->res.flags & 0x8u) continue;
            real = walk->real;
            ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)real)[1])(real);
            if (out_state) *out_state = walk->res.pc_state;
            if (out_cache_idx) *out_cache_idx = 0xFFFFFFFFu;
            logical_sync_placed_texture(self, walk);
            break;
        }
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    if (real) return real;

    /* Otherwise create/populate in plt2_cache (O(1) open-addressed hash table). */
    AcquireSRWLockExclusive(&self->plt2_lock);
    for (probe = 0u; probe < 64u; probe++) {
        uint32_t s = (start + probe) & 4095u;
        if (!self->plt2_cache[s].occupied) {
            idx = s;
            memset(&self->plt2_cache[idx], 0, sizeof(self->plt2_cache[idx]));
            self->plt2_cache[idx].occupied = 1;
            self->plt2_cache[idx].va = va;
            self->plt2_cache[idx].width = width;
            self->plt2_cache[idx].height = height;
            self->plt2_cache[idx].fmt = fmt;
            self->plt2_cache[idx].view_dim = view_dim;
            self->plt2_cache[idx].array_size = (view_dim == 9u) ? 6u : 1u;
            self->plt2_cache[idx].mips = 1u;
            self->plt2_cache[idx].comp_map = 5768u;
            self->plt2_count++;
            break;
        }
        if (self->plt2_cache[s].va == va &&
            self->plt2_cache[s].width == width &&
            self->plt2_cache[s].height == height &&
            self->plt2_cache[s].fmt == fmt) {
            idx = s;
            break;
        }
    }
    if (idx == 0xFFFFFFFFu) {
        ReleaseSRWLockExclusive(&self->plt2_lock);
        return NULL;
    }
    if (self->plt2_cache[idx].failed) {
        ReleaseSRWLockExclusive(&self->plt2_lock);
        return NULL;
    }
    if (!self->plt2_cache[idx].real || !self->plt2_cache[idx].tracked) {
        uint32_t heap_props[5] = { 1u, 0u, 0u, 1u, 1u }; /* D3D12_HEAP_TYPE_DEFAULT */
        unsigned char rdesc[0x38];
        uint32_t dim = 3u, sc1 = 1u, lay0 = 0u;
        uint16_t arr = self->plt2_cache[idx].array_size ? (uint16_t)self->plt2_cache[idx].array_size : 1u;
        if (view_dim == 9u && arr < 6u) arr = 6u; /* TEXTURECUBE requires >= 6 faces */
        /* Use the real mip count carried by the CreatePlacedSRV record instead of
         * collapsing every streamed texture to mip 0.  Clamp to what the PC
         * dimensions can legally describe so the committed resource is valid. */
        uint16_t mips = (uint16_t)(self->plt2_cache[idx].mips ? self->plt2_cache[idx].mips : 1u);
        {
            uint32_t dim_max = width > height ? width : height;
            uint16_t max_mips = 1u;
            while (dim_max > 1u && max_mips < 15u) { dim_max >>= 1; max_mips++; }
            if (mips > max_mips) mips = max_mips;
            if (!mips) mips = 1u;
        }
        self->plt2_cache[idx].mips = mips;
        uint64_t w64 = width;
        fn_committed real_committed = (fn_committed)self->real_vtable[SLOT_CREATE_COMMITTED];
        void* pc_res = self->plt2_cache[idx].real;
        HRESULT chr = S_OK;
        HRESULT trk_hr = S_FALSE;
        int detiled = 0, det_rc = -99, rd64 = 0, rd_full = 0;
        uint64_t tsz = 0, fsz = 0;
        char plan_why[96];
        MEMORY_BASIC_INFORMATION mbi;

        memset(&mbi, 0, sizeof(mbi));
        VirtualQuery((LPCVOID)(uintptr_t)va, &mbi, sizeof(mbi));
        plan_why[0] = '\0';

        memset(rdesc, 0, sizeof(rdesc));
        memcpy(rdesc + 0x00u, &dim, 4);
        memcpy(rdesc + 0x10u, &w64, 8);
        memcpy(rdesc + 0x18u, &height, 4);
        memcpy(rdesc + 0x1Cu, &arr, 2);
        memcpy(rdesc + 0x1Eu, &mips, 2);
        memcpy(rdesc + 0x20u, &srv_fmt, 4);
        memcpy(rdesc + 0x24u, &sc1, 4);
        memcpy(rdesc + 0x2Cu, &lay0, 4);
        if (!pc_res) {
            chr = real_committed(self->real, heap_props, 0u, rdesc, 0u /* COMMON */,
                                 NULL, &devicex_iid_ID3D12Resource_v, &pc_res);
            if (SUCCEEDED(chr) && pc_res) {
                self->plt2_cache[idx].real = pc_res;
                self->plt2_cache[idx].pc_state = 0u;
            } else {
                self->plt2_cache[idx].failed = 1;
            }
        }
        if (pc_res && !self->plt2_cache[idx].tracked) {
            rd64 = range_readable((const void*)(uintptr_t)va, 64u);
            if (cpu_upload_on(self) && rd64) {
                uint32_t xlay = self->plt2_cache[idx].xbox_layout;
                if (xlay > 0x100u && self->detile) {
                    devicex_texboot_subresource subs[128];
                    devicex_texboot_plan plan;
                    uint32_t nsub = (uint32_t)mips * (uint32_t)arr;
                    if (nsub == 0u) nsub = 1u;
                    if (nsub > 128u) nsub = 128u;
                    memset(&plan, 0, sizeof(plan));
                    memset(subs, 0, sizeof(subs));
                    if (SUCCEEDED(devicex_texboot_plan_for2(self->real, rdesc, &plan, subs, nsub))) {
                        plan.xbox_layout = xlay;
                        devicex_texboot_resolve(&plan);
                        tsz = plan.tiled_size;
                        fsz = plan.footprint_total;
                        snprintf(plan_why, sizeof(plan_why), "%s", plan.mode_reason);
                        if (plan.layout_known && plan.mode_supported &&
                            plan.tiled_size > 0u && plan.footprint_total > 0u &&
                            plan.tiled_size <= (64ull << 20)) {
                            rd_full = range_readable((const void*)(uintptr_t)va, (size_t)plan.tiled_size);
                            if (rd_full) {
                                void* lin = malloc((size_t)plan.footprint_total);
                                if (lin) {
                                    det_rc = devicex_texboot_detile(self->detile, self->detile_user,
                                                                    &plan, (const void*)(uintptr_t)va,
                                                                    lin);
                                    if (det_rc == 0) {
                                        free(self->plt2_cache[idx].linear_upload);
                                        self->plt2_cache[idx].linear_upload = lin;
                                        trk_hr = devicex_cpuup_track(self->real, pc_res, lin,
                                                                     (size_t)plan.footprint_total,
                                                                     NULL, self->plt2_cache[idx].pc_state);
                                        if (SUCCEEDED(trk_hr)) {
                                            if (srv_fmt >= 70u && srv_fmt <= 99u)
                                                devicex_cpuup_mark_static(pc_res);
                                            self->plt2_cache[idx].tracked = 1;
                                            detiled = 1;
                                            InterlockedIncrement(&self->cpu_upload_tracks);
                                        } else {
                                            free(lin);
                                            self->plt2_cache[idx].linear_upload = NULL;
                                        }
                                    } else {
                                        free(lin);
                                    }
                                }
                            }
                        }
                    }
                }
                if (!self->plt2_cache[idx].tracked &&
                    self->real_slots > SLOT_GET_COPYABLE_FOOTPRINTS &&
                    self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS]) {
                    uint64_t total = 0u;
                    ((void (STDMETHODCALLTYPE*)(void*, const void*, UINT, UINT, UINT64,
                                                void*, void*, void*, UINT64*))
                         self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS])(
                        self->real, rdesc, 0, arr, 0, NULL, NULL, NULL, &total);
                    if (!fsz) fsz = total;
                    if (total > 0u && total <= (64ull << 20) &&
                        range_readable((const void*)(uintptr_t)va, (size_t)total)) {
                        trk_hr = devicex_cpuup_track(self->real, pc_res,
                                                     (void*)(uintptr_t)va,
                                                     (size_t)total, NULL, self->plt2_cache[idx].pc_state);
                        if (SUCCEEDED(trk_hr)) {
                            if (srv_fmt >= 70u && srv_fmt <= 99u)
                                devicex_cpuup_mark_static(pc_res);
                            self->plt2_cache[idx].tracked = 1;
                            InterlockedIncrement(&self->cpu_upload_tracks);
                        }
                    }
                }
            }
        }
        if (InterlockedIncrement(&plt2_log) <= 32) {
            log_event(self, 40u * 8u, chr, NULL, NULL,
                      "logical.plt2 #%ld: %ux%u arr=%u fmt=%u(srv=%u) lay=0x%x va=0x%llx det=%d trk=%u rd=%d/%d mbi=(st=0x%lx pr=0x%lx sz=0x%llx) tsz=%llu fsz=%llu drc=%d thr=0x%08lx why=%s",
                      (long)plt2_log, width, height, (unsigned)arr, fmt, srv_fmt,
                      self->plt2_cache[idx].xbox_layout, (unsigned long long)va,
                      detiled, (unsigned)self->plt2_cache[idx].tracked, rd64, rd_full,
                      (unsigned long)mbi.State, (unsigned long)mbi.Protect,
                      (unsigned long long)mbi.RegionSize,
                      (unsigned long long)tsz, (unsigned long long)fsz,
                      det_rc, (unsigned long)trk_hr, plan_why[0] ? plan_why : "-");
        }
    }
    real = self->plt2_cache[idx].real;
    if (real) {
        ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)real)[1])(real);
        if (out_state) *out_state = self->plt2_cache[idx].pc_state;
        if (out_comp_map) *out_comp_map = self->plt2_cache[idx].comp_map ? self->plt2_cache[idx].comp_map : 5768u;
        if (out_array_size) *out_array_size = self->plt2_cache[idx].array_size ? self->plt2_cache[idx].array_size : 1u;
        if (out_mips) *out_mips = self->plt2_cache[idx].mips ? self->plt2_cache[idx].mips : 1u;
        if (out_cache_idx) *out_cache_idx = idx;
    }
    ReleaseSRWLockExclusive(&self->plt2_lock);
    return real;
}

/* Generalized texture bridge for logical draw snapshots.  Scans up to 8
 * descriptor slots starting at rt0 for 'RS2T' and 'PLT2' records (offscreen
 * targets, Scaleform R8/A8 glyph atlases, BC7/BC3/R16 UI artwork, Bink planes),
 * detiles CPU-written placed textures, transitions states cleanly, and
 * publishes them into the draw's logical binder. */
static void logical_feed_rs2t(struct devicex_wrap* wrap, devicex_logical_binder* b,
                              uint64_t rt0, uint32_t slot, uint32_t* found_io)
{
    struct devicex_proxy* self = wrap->proxy;
    static volatile LONG rs2t_log = 0;
    uint32_t di, found = found_io ? *found_io : 0u;
    uint32_t found_1d = 0u, found_2d = found, found_3d = 0u, found_cube = 0u, found_arr = 0u, found_ms = 0u;
    int samp_done = (found > 0u);

    for (di = 0u; di < 32u; di++) {
        uint32_t words[8];
        uint64_t va;
        uint32_t before = 0u, after = 0u, idx = 0u, srv_fmt = 0u;
        uint32_t comp_map = 5768u, arr_sz = 1u, view_dim = 4u, mips = 1u, depth = 1u;
        uint32_t plt2_idx = 0xFFFFFFFFu;
        uint32_t tex_space = 0u, tex_reg = 0u;
        int as_target = 0, is_plt2 = 0;
        struct devicex_wrap* res = NULL;
        void* pc_real = NULL;
        struct devicex_wrap* walk;
        devicex_xdesc_tdesc td;
        char why[128];
        uint64_t off = rt0 + (uint64_t)di * 32u;

        if (!range_readable((const void*)(uintptr_t)off, 32u)) break;
        memcpy(words, (const void*)(uintptr_t)off, sizeof words);
        if (words[0] == 0x504C5432u) { /* 'PLT2' CreatePlacedSRV Texture2D/3D */
            is_plt2 = 1;
            view_dim = words[6];
            pc_real = logical_resolve_plt2(self, words, &before, &comp_map,
                                           &arr_sz, &srv_fmt, &plt2_idx, &mips);
            if (!pc_real) continue;
            if (view_dim == 8u) { depth = arr_sz; arr_sz = 1u; }
        } else if (words[0] == 0x54325352u) { /* 'RS2T' CreateSRV Texture */
            va = ((uint64_t)words[7] << 32) | words[6];
            AcquireSRWLockShared(&g_wrap_lock);
            for (walk = g_wh_guest[wh_lo32(words[1])]; walk; walk = walk->next_hg) {
                if (!walk->real || walk->proxy != self || walk->kind != KIND_RESOURCE) continue;
                if ((uint32_t)(uintptr_t)walk != words[1]) continue;
                if (va && walk->res.xmem_gpu_va != va) continue;
                if (walk->res.dimension != 3u && walk->res.dimension != 4u) continue;
                if (walk->res.width != (uint64_t)words[2] || walk->res.height != words[3]) continue;
                if (walk->res.flags & 0x8u) continue; /* DENY_SHADER_RESOURCE */
                res = walk;
                ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)res->real)[1])(res->real);
                ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)res)[1])(res);
                before = res->res.pc_state;
                pc_real = res->real;
                break;
            }
            ReleaseSRWLockShared(&g_wrap_lock);
            if (!res) {
                if (InterlockedIncrement(&rs2t_log) <= 16)
                    log_event(self, 40u * 8u, S_OK, NULL, NULL,
                              "logical.rs2t miss: rt0=0x%llx+%u src=0x%08x va=0x%llx %ux%u fmt=%u",
                              (unsigned long long)rt0, di * 32u, words[1], (unsigned long long)va,
                              words[2], words[3], words[4]);
                continue;
            }
            /* Refuse while this texture is the list's currently bound RTV. */
            if (wrap->last_gfx_rtv) {
                uint32_t i;
                AcquireSRWLockShared(&self->rtv_map_lock);
                for (i = 0; i < self->rtv_map_count; i++) {
                    if (self->rtv_map[i].handle == wrap->last_gfx_rtv) {
                        as_target = (self->rtv_map[i].res == res);
                        break;
                    }
                }
                ReleaseSRWLockShared(&self->rtv_map_lock);
            }
            if (!as_target && wrap->last_gfx_dsv) {
                uint32_t i;
                AcquireSRWLockShared(&self->dsv_map_lock);
                for (i = 0; i < self->dsv_map_count; i++) {
                    if (self->dsv_map[i].handle == wrap->last_gfx_dsv) {
                        as_target = (self->dsv_map[i].res == res);
                        break;
                    }
                }
                ReleaseSRWLockShared(&self->dsv_map_lock);
            }
            if (as_target) {
                ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)res->real)[2])(res->real);
                ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)res)[2])(res);
                continue;
            }
            logical_sync_placed_texture(self, res);
            list_mark_used(wrap, res);
            srv_fmt = rs2t_typed_srv_format(words[4] ? words[4] : res->res.format);
            view_dim = words[5] & 0xFFu;
            comp_map = (words[5] >> 8) ? (words[5] >> 8) : 5768u;
            {
                /* The resource carries the real mip chain and depth/array extents;
                 * expose them accurately in the SRV. */
                uint64_t rd[8];
                uint16_t rdepth = 1u, rmips = 0u;
                memset(rd, 0, sizeof rd);
                ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)res->real)[10])(res->real, rd);
                memcpy(&rdepth, (const unsigned char*)rd + 0x1Cu, 2);
                memcpy(&rmips, (const unsigned char*)rd + 0x1Eu, 2);
                if (rmips) mips = rmips;
                if (mips > 15u) mips = 15u;
                if (res->res.dimension == 4u) {
                    view_dim = 8u; /* D3D12_SRV_DIMENSION_TEXTURE3D */
                    depth = rdepth ? (uint32_t)rdepth : 1u;
                    arr_sz = 1u;
                } else if (rdepth > 1u && (view_dim == 5u || view_dim == 9u)) {
                    arr_sz = (uint32_t)rdepth;
                }
            }
            if (srv_fmt == 65u || srv_fmt == 61u || res->res.format == 65u || res->res.format == 61u) {
                static volatile LONG ga_log_a8 = 0;
                static volatile LONG ga_log_r8 = 0;
                int is_a8 = (srv_fmt == 65u || res->res.format == 65u || words[4] == 65u);
                int new_a8 = 0;
                uint64_t gd[8];
                uint32_t pc_fmt = 0;
                memset(gd, 0, sizeof gd);
                ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)res->real)[10])(res->real, gd);
                memcpy(&pc_fmt, (const unsigned char*)gd + 0x20, 4);
                if (pc_fmt == 28u && (srv_fmt < 27u || srv_fmt > 32u)) srv_fmt = 28u;
                if (is_a8 && res->res.xmem_cpu) {
                    LONG k, n = InterlockedCompareExchange(&seen_a8_n, 0, 0);
                    int dup = 0;
                    for (k = 0; k < n && k < 16; k++) if (seen_a8[k] == res->res.xmem_cpu) { dup = 1; break; }
                    if (!dup && n < 16) {
                        LONG idx_a8 = InterlockedIncrement(&seen_a8_n) - 1;
                        if (idx_a8 < 16) { seen_a8[idx_a8] = res->res.xmem_cpu; new_a8 = 1; }
                    }
                }
                if (is_a8 && (res->res.flags & 0x1u))
                    InterlockedExchange(&g_a8_rt_seen, 1);
                if ((is_a8 && (new_a8 || InterlockedIncrement(&ga_log_a8) <= 4)) ||
                    (!is_a8 && InterlockedIncrement(&ga_log_r8) <= 4)) {
                    uint32_t nz = 0u;
                    MEMORY_BASIC_INFORMATION gmbi;
                    memset(&gmbi, 0, sizeof gmbi);
                    if (res->res.xmem_cpu) {
                        VirtualQuery((LPCVOID)res->res.xmem_cpu, &gmbi, sizeof gmbi);
                        if (range_readable(res->res.xmem_cpu, 4096u)) {
                            const uint8_t* p = (const uint8_t*)res->res.xmem_cpu;
                            uint32_t k;
                            for (k = 0; k < 4096u; k++) if (p[k]) { nz = 1u; break; }
                        }
                    }
                    log_event(self, 40u * 8u, S_OK, NULL, NULL,
                              "logical.glyph_atlas %s#%ld: %ux%u fmt=%u(pc=%u srv=%u cm=0x%x) flg=0x%x lay=0x%x xcpu=%p mbi=(st=0x%lx pr=0x%lx) trk=%u tld=%u nz=%u st=0x%x rt0=0x%llx+%u",
                              is_a8 ? "A8" : "R8", (long)(is_a8 ? ga_log_a8 : ga_log_r8),
                              words[2], words[3], words[4], pc_fmt, srv_fmt, comp_map,
                              res->res.flags, res->res.xbox_layout, res->res.xmem_cpu,
                              (unsigned long)gmbi.State, (unsigned long)gmbi.Protect,
                              res->shadow_tracked, res->shadow_tiled, nz, before,
                              (unsigned long long)rt0, di * 32u);
                    if (!is_a8 && ga_log_r8 == 1 && range_readable((const void*)(uintptr_t)(rt0 + 0xc0u), 16u)) {
                        uint32_t vd[4] = {0};
                        uint64_t cb_va;
                        memcpy(vd, (const void*)(uintptr_t)(rt0 + 0xc0u), 16u);
                        cb_va = (uint64_t)vd[0] | ((uint64_t)(vd[1] & 0xFFFFu) << 32);
                        if (cb_va && range_readable((const void*)(uintptr_t)cb_va, 0x84u)) {
                            float m[8] = {0};
                            float uvsc[4] = {0};
                            uint32_t lut_flag = 0;
                            memcpy(m, (const void*)(uintptr_t)cb_va, 32u);
                            memcpy(uvsc, (const void*)(uintptr_t)(cb_va + 0x60u), 16u);
                            memcpy(&lut_flag, (const void*)(uintptr_t)(cb_va + 0x70u), 4u);
                            log_event(self, 40u * 8u, S_OK, NULL, NULL,
                                      "bink.cbv: rt0=0x%llx vd=[%08x %08x %08x %08x] cb_va=0x%llx lut=%u uvsc=[%.4g %.4g %.4g %.4g] m=[%.3g %.3g %.3g %.3g | %.3g %.3g %.3g %.3g]",
                                      (unsigned long long)rt0, vd[0], vd[1], vd[2], vd[3],
                                      (unsigned long long)cb_va, lut_flag,
                                      uvsc[0], uvsc[1], uvsc[2], uvsc[3],
                                      m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7]);
                        }
                    }
                }
            }
        } else {
            /* Raw Xbox RDNA2/GCN T# image descriptor (type nibble 8..15 in word3[31:28]). */
            uint32_t ttype = words[3] >> 28;
            if (words[0] != 0u && ttype >= 8u && ttype <= 15u) {
                char rwhy[128];
                uint32_t ridx;
                memset(rwhy, 0, sizeof rwhy);
                ridx = devicex_logical_publish_tdesc(b, 0u, found + 1u, words, rwhy, sizeof(rwhy));
                if (ridx) {
                    found++;
                    if (!samp_done) {
                        devicex_xdesc_sdesc sd;
                        memset(&sd, 0, sizeof sd);
                        sd.filter = 0x15u;
                        sd.address_u = sd.address_v = sd.address_w = 3u;
                        sd.max_anisotropy = 1u;
                        sd.comparison_func = 1u;
                        sd.max_lod = 3.402823466e+38f;
                        sd.valid = 1u;
                        devicex_logical_sampler(b, 0u, 0u, &sd, rwhy, sizeof(rwhy));
                        devicex_logical_sampler(b, 0u, 1u, &sd, rwhy, sizeof(rwhy));
                        samp_done = 1;
                    }
                }
            }
            continue;
        }

        /* Read-only devicex_cpuup-tracked textures (PLT2 streamed art & A8_UNORM
         * glyph atlases) stay in COMMON (0x0): D3D12 implicitly promotes COMMON ->
         * PIXEL_SHADER_RESOURCE and decays back to COMMON after ExecuteCommandLists,
         * avoiding record-time vs flush-time barrier mismatches (0x887A0001). */
        if (before == 0x0u &&
            (is_plt2 || (res && res->shadow_tracked && !(res->res.flags & 7u)))) {
            after = 0x0u;
        } else if (!(before & 0x80u) && (before == 0x0u || before == 0x4u || before == 0x40u ||
                                         before == 0x400u || before == 0x800u)) {
            struct {
                uint32_t type, flags;
                void* resource;
                uint32_t subresource, before, after, pad;
            } tb;
            memset(&tb, 0, sizeof tb);
            tb.resource = pc_real;
            tb.subresource = 0xFFFFFFFFu;
            tb.before = before;
            tb.after = 0x80u;
            ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
                 (*(void***)wrap->real)[26])(wrap->real, 1u, &tb);
            if (res) {
                resource_note_state(res, 0x80u);
            } else if (plt2_idx < 4096u) {
                AcquireSRWLockExclusive(&self->plt2_lock);
                self->plt2_cache[plt2_idx].pc_state = 0x80u;
                ReleaseSRWLockExclusive(&self->plt2_lock);
                devicex_cpuup_note_state(pc_real, 0x80u);
            }
            after = 0x80u;
        } else {
            after = before;
        }

        memset(&td, 0, sizeof td);
        td.dxgi_format = (int32_t)srv_fmt;
        td.width = is_plt2 ? words[1] : words[2];
        td.height = is_plt2 ? words[2] : words[3];
        td.depth = depth;
        td.sample_count = 1u;
        td.mip_levels = mips ? (mips > 15u ? 15u : mips) : 1u;
        td.array_size = arr_sz;
        if (view_dim == 8u) {
            td.type = 10u; /* 3D -> space 3, base reg 6 */
            tex_space = 3u;
            tex_reg = 6u + (++found_3d);
        } else if (view_dim == 5u) {
            td.type = 13u; /* 2D_ARRAY -> space 4, base reg 4 */
            tex_space = 4u;
            tex_reg = 4u + (++found_arr);
        } else if (view_dim == 9u) {
            td.type = 11u; /* CUBE -> space 2, base reg 5 */
            tex_space = 2u;
            tex_reg = 5u + (++found_cube);
        } else if (view_dim == 2u) {
            td.type = 8u; /* 1D -> space 1, base reg 3 */
            tex_space = 1u;
            tex_reg = 3u + (++found_1d);
        } else if (view_dim == 6u) {
            td.type = 14u; /* 2D_MS -> space 5, base reg 7 */
            tex_space = 5u;
            tex_reg = 7u + (++found_ms);
        } else {
            td.type = 9u; /* 2D -> space 0, base reg 0 */
            tex_space = 0u;
            tex_reg = ++found_2d;
        }
        td.component_mapping = comp_map;
        td.valid = 1u;
        memset(why, 0, sizeof why);
        found++;
        idx = devicex_logical_image(b, tex_space, tex_reg, &td, words, pc_real, why, sizeof(why));
        if (!samp_done) {
            devicex_xdesc_sdesc sd;
            memset(&sd, 0, sizeof sd);
            sd.filter = 0x15u;
            sd.address_u = sd.address_v = sd.address_w = 3u;
            sd.max_anisotropy = 1u;
            sd.comparison_func = 1u;
            sd.max_lod = 3.402823466e+38f;
            sd.valid = 1u;
            devicex_logical_sampler(b, 0u, 0u, &sd, why, sizeof(why));
            devicex_logical_sampler(b, 0u, 1u, &sd, why, sizeof(why));
            samp_done = 1;
        }
        if (found == 1u && slot < sizeof(wrap->logical_draw_srv) / sizeof(wrap->logical_draw_srv[0])) {
            if (wrap->logical_draw_srv[slot])
                ((ULONG (STDMETHODCALLTYPE*)(void*))
                     (*(void***)wrap->logical_draw_srv[slot])[2])(wrap->logical_draw_srv[slot]);
            wrap->logical_draw_srv[slot] = pc_real;
        } else {
            ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)pc_real)[2])(pc_real);
        }
        if (res) {
            ((ULONG (STDMETHODCALLTYPE*)(void*))(*(void***)res)[2])(res);
            res = NULL;
        }
        if (InterlockedIncrement(&rs2t_log) <= 24)
            log_event(self, 40u * 8u, idx ? S_OK : E_FAIL, NULL, NULL,
                      "logical.rs2t: %s rt0=0x%llx+%u reg=%u %ux%u fmt=%u(srv=%u) state=0x%x->0x%x idx=%u",
                      is_plt2 ? "PLT2" : "RS2T", (unsigned long long)rt0, di * 32u, found,
                      td.width, td.height, is_plt2 ? words[3] : words[4], srv_fmt,
                      before, after, idx);
    }
    if (found_io) *found_io = found;
}

/* Boot Pass1 feed: the fetch-shader VS gets its table pointer from graphics
 * root SRV 0 (gfx_srv0), not rt0.  The 16-byte header at that guest VA holds
 * two fetch records: word0 (nibble 3) is the 12-byte position stream, word3
 * (nibble 4) the 16-byte attribute stream.  Publish the exact guest pages the
 * three live ranges span into this draw's VA heap and point s8/s9 at the
 * table.  Fails closed: any missing/unsupported/unreadable input returns 0. */
static int logical_feed_boot_srv(struct devicex_wrap* wrap, devicex_logical_binder* b,
                                 uint64_t va, UINT start_vtx, UINT vtx_count)
{
    struct devicex_proxy* self = wrap->proxy;
    uint32_t head[4] = {0};
    uint32_t off0, str0, off1, str1;
    struct { uint64_t va, size; } rng[3];
    uint64_t page_base[4];
    uint64_t page_heap[4];
    uint32_t np = 0, i;
    unsigned char* heap;
    uint64_t heap_bytes;
    uint32_t user[DEVICEX_LOGICAL_USER_DWORDS];
    HRESULT uhr;
    static volatile LONG bf_log = 0;
    if (!self || !b) return 0;
    if (!va || (va & 3u) || va >= (UINT64_C(1) << 48) || vtx_count != 3u ||
        !range_readable((const void*)(uintptr_t)va, 16)) {
        if (InterlockedIncrement(&bf_log) <= 16)
            log_event(self, 12u * 8u, S_OK, NULL, NULL,
                      "logical.bootsrv refuse: list=%p va=0x%llx vtx=%u (bad va/read/count)",
                      wrap->real, (unsigned long long)va, vtx_count);
        return 0;
    }
    memcpy(head, (const void*)(uintptr_t)va, sizeof head);
    if ((head[0] & 15u) != 3u || (head[3] & 15u) != 4u) {
        if (InterlockedIncrement(&bf_log) <= 16)
            log_event(self, 12u * 8u, S_OK, NULL, NULL,
                      "logical.bootsrv refuse: list=%p va=0x%llx w=%08x/%08x (nibble)",
                      wrap->real, (unsigned long long)va, head[0], head[3]);
        return 0;
    }
    str0 = (head[0] >> 3) & 60u;
    off0 = (head[0] >> 7) & 0x1fffffcu;
    str1 = (head[3] >> 3) & 60u;
    off1 = (head[3] >> 7) & 0x1fffffcu;
    rng[0].va = va;                          rng[0].size = 16;
    rng[1].va = va + off0 + (uint64_t)str0 * start_vtx;
    rng[1].size = (uint64_t)str0 * (vtx_count - 1u) + 12u;
    rng[2].va = va + off1 + (uint64_t)str1 * start_vtx;
    rng[2].size = (uint64_t)str1 * (vtx_count - 1u) + 16u;
    /* Collect the distinct 4 MiB pages the ranges span, insertion order. */
    for (i = 0; i < 3u; i++) {
        uint64_t p;
        if (rng[i].va < va || !rng[i].size ||
            rng[i].va + rng[i].size > (UINT64_C(1) << 48) ||
            !range_readable((const void*)(uintptr_t)rng[i].va, (size_t)rng[i].size)) {
            if (InterlockedIncrement(&bf_log) <= 16)
                log_event(self, 12u * 8u, S_OK, NULL, NULL,
                          "logical.bootsrv refuse: list=%p va=0x%llx range%u 0x%llx+%llu unreadable",
                          wrap->real, (unsigned long long)va, i,
                          (unsigned long long)rng[i].va, (unsigned long long)rng[i].size);
            return 0;
        }
        for (p = rng[i].va & ~(DEVICEX_LOGICAL_PAGE_BYTES - 1ull);
             p <= ((rng[i].va + rng[i].size - 1u) & ~(DEVICEX_LOGICAL_PAGE_BYTES - 1ull));
             p += DEVICEX_LOGICAL_PAGE_BYTES) {
            uint32_t k, seen = 0;
            for (k = 0; k < np; k++) if (page_base[k] == p) { seen = 1; break; }
            if (!seen) {
                if (np >= 4u) {
                    if (InterlockedIncrement(&bf_log) <= 16)
                        log_event(self, 12u * 8u, S_OK, NULL, NULL,
                                  "logical.bootsrv refuse: list=%p va=0x%llx >4 pages",
                                  wrap->real, (unsigned long long)va);
                    return 0;
                }
                page_base[np++] = p;
            }
        }
    }
    {
        devicex_logical_va_range pub[4];
        for (i = 0; i < np; i++) {
            pub[i].va = page_base[i];
            pub[i].size = DEVICEX_LOGICAL_PAGE_BYTES;
        }
        devicex_logical_va_clear(b);
        if (devicex_logical_va_publish(b, pub, np) != (int)np) {
            if (InterlockedIncrement(&bf_log) <= 16)
                log_event(self, 12u * 8u, S_OK, NULL, NULL,
                          "logical.bootsrv refuse: list=%p va=0x%llx publish failed",
                          wrap->real, (unsigned long long)va);
            return 0;
        }
    }
    heap = (unsigned char*)devicex_logical_va_heap_ptr(b);
    heap_bytes = devicex_logical_va_heap_bytes(b);
    if (!heap || (uint64_t)np * DEVICEX_LOGICAL_PAGE_BYTES > heap_bytes) return 0;
    for (i = 0; i < np; i++) {
        page_heap[i] = devicex_logical_va_heap_offset(b, page_base[i]);
        if (page_heap[i] == ~0ull) return 0;
    }
    for (i = 0; i < 3u; i++) {
        uint64_t done = 0;
        while (done < rng[i].size) {
            uint64_t cur = rng[i].va + done;
            uint64_t pb = cur & ~(DEVICEX_LOGICAL_PAGE_BYTES - 1ull);
            uint64_t off = cur - pb;
            uint64_t len = DEVICEX_LOGICAL_PAGE_BYTES - off;
            uint32_t k, pidx = 0;
            if (len > rng[i].size - done) len = rng[i].size - done;
            for (k = 0; k < np; k++) if (page_base[k] == pb) { pidx = k; break; }
            memcpy(heap + page_heap[pidx] + off,
                   (const void*)(uintptr_t)cur, (size_t)len);
            devicex_logical_va_heap_mark(b, page_heap[pidx] + off, len);
            done += len;
        }
    }
    {
        HRESULT chr = devicex_logical_va_heap_commit(b);
        if (FAILED(chr)) {
            if (InterlockedIncrement(&bf_log) <= 16)
                log_event(self, 12u * 8u, chr, NULL, NULL,
                          "logical.bootsrv refuse: list=%p va=0x%llx heap commit hr=0x%08lX",
                          wrap->real, (unsigned long long)va, (unsigned long)chr);
            return 0;
        }
    }
    memset(user, 0, sizeof user);
    user[8] = (uint32_t)va;
    user[9] = (uint32_t)(va >> 32);
    uhr = devicex_logical_user_data(b, user, DEVICEX_LOGICAL_USER_DWORDS);
    if (InterlockedIncrement(&bf_log) <= 16)
        log_event(self, 12u * 8u, uhr, NULL, NULL,
                  "logical.bootsrv: list=%p va=0x%llx w=%08x/%08x off=%u/%u str=%u/%u pages=%u uhr=0x%08lX",
                  wrap->real, (unsigned long long)va, head[0], head[3],
                  off0, off1, str0, str1, np, (unsigned long)uhr);
    if (SUCCEEDED(uhr)) {
        /* First 3 successful snapshots: dump the actual fetched vertex data
         * (pos float3 from the 12-byte stream, rgba float4 from the 16-byte
         * stream) read straight from the validated guest ranges. */
        static volatile LONG bf_vert = 0;
        if (InterlockedIncrement(&bf_vert) <= 3) {
            uint32_t vi;
            for (vi = 0; vi < 3u; vi++) {
                float p[3] = {0}, r[4] = {0};
                uint64_t pva = rng[1].va + (uint64_t)vi * str0;
                uint64_t rva = rng[2].va + (uint64_t)vi * str1;
                memcpy(p, (const void*)(uintptr_t)pva, 12);
                memcpy(r, (const void*)(uintptr_t)rva, 16);
                log_event(self, 12u * 8u, S_OK, NULL, NULL,
                          "logical.bootsrv.v%u: pos=(%.4g,%.4g,%.4g) rgba=(%.4g,%.4g,%.4g,%.4g)",
                          vi, (double)p[0], (double)p[1], (double)p[2],
                          (double)r[0], (double)r[1], (double)r[2], (double)r[3]);
            }
        }
    }
    return SUCCEEDED(uhr);
}
#endif

static int list_prepare_exec(struct devicex_wrap* wrap, int graphics,
                             UINT start_vtx, UINT vtx_count)
{
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    if (!wrap || !wrap->real || !self) return 0;
#if !defined(DEVICEX_HAVE_LOGICAL)
    (void)start_vtx; (void)vtx_count;
#endif
    if (wrap->bound_pso_kind == 1u) {
#if defined(DEVICEX_HAVE_LOGICAL)
        devicex_logical_binder* b;
        uint32_t snapshot_slot = 0;
        int snapshots = graphics && env_flag("DEVICEX_LOGICAL_DRAW_SNAPSHOTS");
        if (snapshots) {
            static volatile LONG snap_log = 0;
            b = logical_draw_binder(wrap, &snapshot_slot);
            if (!b) { InterlockedIncrement(&g_fs_drop_slot); return 0; } /* fail closed: never collapse back to the shared binder */
            /* Log every snapshot draw, rt0 or not, so a pass with empty root
             * state is visible in the trace. */
            if (InterlockedIncrement(&snap_log) <= 32) {
                log_event(self, 12u * 8u, S_OK, NULL, NULL,
                          "logical.snap #%ld: list=%p slot=%u binder=%p rt0=0x%llx topology=%u",
                          (long)snap_log, wrap->real, snapshot_slot, (void*)b,
                          (unsigned long long)wrap->last_gfx_rt0, wrap->last_gfx_topology);
                /* rt0=0 passes (Pass1) get their vertex-fetch state another
                 * way; dump the list's inline console pad while probing. */
                if (!wrap->last_gfx_rt0 && env_flag("DEVICEX_LOGICAL_FETCH_PROBE")) {
                    uint64_t pad[6];
                    memcpy(pad, (const unsigned char*)wrap + 8u, sizeof pad);
                    log_event(self, 12u * 8u, S_OK, NULL, NULL,
                              "logical.snap.inline: %016llx %016llx %016llx %016llx %016llx %016llx",
                              (unsigned long long)pad[0], (unsigned long long)pad[1],
                              (unsigned long long)pad[2], (unsigned long long)pad[3],
                              (unsigned long long)pad[4], (unsigned long long)pad[5]);
                }
            }
        } else {
            b = logical_binder_get(self);
        }
        if (b && self->real &&
            ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[SLOT_GET_DEVICE_REMOVED_REASON])(self->real) == S_OK) {
            /* Boot Pass1: the exact fetch-shader VS reads its table pointer
             * from graphics root SRV 0 — feed gfx_srv0, never rt0. */
            if (snapshots && wrap->bound_boot_fetch) {
                if (!logical_feed_boot_srv(wrap, b, wrap->gfx_srv0,
                                           start_vtx, vtx_count))
                    return 0; /* fail closed */
            }
            if (graphics && wrap->last_gfx_rt0) {
                static SRWLOCK s_log_lock = SRWLOCK_INIT;
                uint64_t rt0 = wrap->last_gfx_rt0;
                uint64_t page_mask = DEVICEX_LOGICAL_PAGE_BYTES - 1ull;
                uint64_t p64 = rt0 & ~page_mask;
                uint64_t p32 = ((uint64_t)(uint32_t)rt0) & ~page_mask;
                uint64_t win_va = rt0 & ~0xFFFFull;
                size_t win_sz = 0x10000u; /* 64 KiB around rt0 */
                if ((rt0 & 0xFFFFull) < 0x2000ull &&
                    (win_va & page_mask) >= 0x2000ull &&
                    range_readable((const void*)(uintptr_t)(win_va - 0x2000ull), 0x2000u)) {
                    win_va -= 0x2000ull;
                    win_sz += 0x2000u;
                }
                if ((rt0 & 0xFFFFull) > 0xE000ull &&
                    ((win_va & page_mask) + win_sz + 0x2000u <= DEVICEX_LOGICAL_PAGE_BYTES) &&
                    range_readable((const void*)(uintptr_t)(win_va + win_sz), 0x2000u)) {
                    win_sz += 0x2000u;
                }
                AcquireSRWLockExclusive(&s_log_lock);
                {
                    devicex_logical_va_range ranges[8];
                    uint32_t rc = 0;
                    struct { uint64_t va; uint64_t page; uint32_t sz; } extra[6];
                    uint32_t en = 0;
                    uint32_t ei;
                    ranges[rc].va = p64;
                    ranges[rc].size = DEVICEX_LOGICAL_PAGE_BYTES;
                    rc++;
                    if (p32 != p64) {
                        ranges[rc].va = p32;
                        ranges[rc].size = DEVICEX_LOGICAL_PAGE_BYTES;
                        rc++;
                    }
                    /* Scan rt0[0..0x200) for RDNA2 V# buffer descriptors (e.g. CBVs
                     * like Bink's YUV->RGB matrix at rt0+0xc0) whose target VA lies
                     * outside rt0's 64 KiB window or on another 4 MiB page. */
                    if (range_readable((const void*)(uintptr_t)rt0, 0x200u)) {
                        uint32_t off;
                        for (off = 0u; off < 0x200u && en < 6u; off += 16u) {
                            uint32_t vw[4];
                            uint64_t bva, bp, wstart;
                            uint32_t stride, nrec, wsz, k;
                            int dup = 0;
                            memcpy(vw, (const void*)(uintptr_t)(rt0 + off), 16u);
                            if (vw[0] == 0x54325352u || vw[0] == 0x504C5432u) {
                                off += 16u; /* skip 32-byte RS2T/PLT2 tag */
                                continue;
                            }
                            if ((vw[3] >> 30) != 0u || (vw[3] & 0x0FFFu) == 0u) continue;
                            if (vw[0] == 0u || (vw[1] & 0xFFFFu) == 0u) continue;
                            nrec = vw[2];
                            if (nrec == 0u || nrec > 0x04000000u) continue;
                            bva = (uint64_t)vw[0] | ((uint64_t)(vw[1] & 0xFFFFu) << 32);
                            if (bva >= win_va && bva + 0x1000ull <= win_va + win_sz) continue;
                            if (!range_readable((const void*)(uintptr_t)bva, 64u)) continue;
                            stride = (vw[1] >> 16) & 0x3FFFu;
                            {
                                uint64_t span = stride ? (uint64_t)stride * (uint64_t)nrec : (uint64_t)nrec;
                                if (span < 4096ull) span = 4096ull;
                                if (span > 65536ull) span = 65536ull;
                                wstart = bva & ~0xFFFull;
                                wsz = (uint32_t)(((bva - wstart) + span + 0xFFFull) & ~0xFFFull);
                                if (wsz > 65536u) wsz = 65536u;
                            }
                            bp = wstart & ~page_mask;
                            if ((wstart & page_mask) + wsz > DEVICEX_LOGICAL_PAGE_BYTES)
                                wsz = (uint32_t)(DEVICEX_LOGICAL_PAGE_BYTES - (wstart & page_mask));
                            while (wsz > 4096u && !range_readable((const void*)(uintptr_t)wstart, wsz))
                                wsz >>= 1;
                            if (!range_readable((const void*)(uintptr_t)wstart, wsz)) {
                                wstart = bva;
                                wsz = 256u;
                                if (!range_readable((const void*)(uintptr_t)wstart, wsz)) wsz = 64u;
                                bp = wstart & ~page_mask;
                            }
                            for (k = 0u; k < en; k++) {
                                if (extra[k].va == wstart && extra[k].sz >= wsz) { dup = 1; break; }
                            }
                            if (dup) continue;
                            /* Ensure page is in ranges[] (up to 8 total pages). */
                            {
                                uint32_t ri;
                                int have_p = 0;
                                for (ri = 0u; ri < rc; ri++) if (ranges[ri].va == bp) { have_p = 1; break; }
                                if (!have_p) {
                                    if (rc >= 8u) continue;
                                    ranges[rc].va = bp;
                                    ranges[rc].size = DEVICEX_LOGICAL_PAGE_BYTES;
                                    rc++;
                                }
                            }
                            extra[en].va = wstart;
                            extra[en].page = bp;
                            extra[en].sz = wsz;
                            en++;
                        }
                    }
                    devicex_logical_va_clear(b);
                    if (snapshots) devicex_logical_desc_map_clear(b);
                    if (devicex_logical_va_publish(b, ranges, rc) > 0) {
                        unsigned char* heap = (unsigned char*)devicex_logical_va_heap_ptr(b);
                        uint64_t heap_bytes = devicex_logical_va_heap_bytes(b);
                        uint64_t hb64 = devicex_logical_va_heap_offset(b, p64);
                        uint64_t hb32 = (p32 != p64)
                                            ? devicex_logical_va_heap_offset(b, p32)
                                            : hb64;
                        if (heap && hb64 != ~0ull) {
                            if (hb32 == ~0ull) hb32 = hb64;
                            if (range_readable((const void*)(uintptr_t)win_va, win_sz)) {
                                uint64_t off_in_page = win_va & page_mask;
                                if (off_in_page + win_sz <= DEVICEX_LOGICAL_PAGE_BYTES &&
                                    hb64 + DEVICEX_LOGICAL_PAGE_BYTES <= heap_bytes) {
                                    memcpy(heap + hb64 + off_in_page,
                                           (const void*)(uintptr_t)win_va, win_sz);
                                    devicex_logical_va_heap_mark(b, hb64 + off_in_page, win_sz);
                                }
                                if (p32 != p64 && hb32 != hb64 &&
                                    hb32 + DEVICEX_LOGICAL_PAGE_BYTES <= heap_bytes &&
                                    off_in_page + win_sz <= DEVICEX_LOGICAL_PAGE_BYTES) {
                                    memcpy(heap + hb32 + off_in_page,
                                           (const void*)(uintptr_t)win_va, win_sz);
                                    devicex_logical_va_heap_mark(b, hb32 + off_in_page, win_sz);
                                }
                                /* Copy any extra V# buffer targets (CBVs, structured buffers). */
                                for (ei = 0u; ei < en; ei++) {
                                    uint64_t hbe = devicex_logical_va_heap_offset(b, extra[ei].page);
                                    uint64_t oe = extra[ei].va & page_mask;
                                    if (hbe != ~0ull &&
                                        hbe + DEVICEX_LOGICAL_PAGE_BYTES <= heap_bytes &&
                                        oe + extra[ei].sz <= DEVICEX_LOGICAL_PAGE_BYTES) {
                                        memcpy(heap + hbe + oe,
                                               (const void*)(uintptr_t)extra[ei].va, extra[ei].sz);
                                        devicex_logical_va_heap_mark(b, hbe + oe, extra[ei].sz);
                                    }
                                }
                                /* Also publish rt[1..7]'s 64 KiB windows when on the same 4 MiB page. */
                                {
                                    uint32_t rti;
                                    for (rti = 1u; rti < 8u; rti++) {
                                        uint64_t rtx = wrap->last_gfx_rt[rti];
                                        if (!rtx || (rtx & ~page_mask) != p64) continue;
                                        {
                                            uint64_t w1 = rtx & ~0xFFFFull;
                                            if (w1 != win_va && range_readable((const void*)(uintptr_t)w1, 0x10000u)) {
                                                uint64_t o1 = w1 & page_mask;
                                                if (o1 + 0x10000u <= DEVICEX_LOGICAL_PAGE_BYTES &&
                                                    hb64 + DEVICEX_LOGICAL_PAGE_BYTES <= heap_bytes) {
                                                    memcpy(heap + hb64 + o1,
                                                           (const void*)(uintptr_t)w1, 0x10000u);
                                                    devicex_logical_va_heap_mark(b, hb64 + o1, 0x10000u);
                                                }
                                                if (p32 != p64 && hb32 != hb64 &&
                                                    hb32 + DEVICEX_LOGICAL_PAGE_BYTES <= heap_bytes &&
                                                    o1 + 0x10000u <= DEVICEX_LOGICAL_PAGE_BYTES) {
                                                    memcpy(heap + hb32 + o1,
                                                           (const void*)(uintptr_t)w1, 0x10000u);
                                                    devicex_logical_va_heap_mark(b, hb32 + o1, 0x10000u);
                                                }
                                            }
                                        }
                                    }
                                }
                                if (!snapshots) {
                                    (void)devicex_logical_va_heap_commit(b);
                                }
                            }
                        }
                    }
                    {
                        uint32_t user[DEVICEX_LOGICAL_USER_DWORDS];
                        HRESULT uhr;
                        static volatile LONG ulog = 0;
                        memset(user, 0, sizeof(user));
                        user[0] = (uint32_t)rt0;
                        user[1] = (uint32_t)(rt0 >> 32);
                        user[8] = (uint32_t)rt0;
                        user[9] = (uint32_t)(rt0 >> 32);
                        user[33] = (uint32_t)(rt0 >> 32);
                        if (snapshots) {
                            /* Publish observed RS2T + PLT2 textures from rt0 (and rt1)
                             * into this draw's map before committing onto the guest list. */
                            uint32_t found = 0u;
                            LARGE_INTEGER pt0, pt1;
                            QueryPerformanceCounter(&pt0);
                            logical_feed_rs2t(wrap, b, rt0, snapshot_slot, &found);
                            {
                                uint32_t rti;
                                for (rti = 1u; rti < 8u; rti++) {
                                    if (wrap->last_gfx_rt[rti] && wrap->last_gfx_rt[rti] != rt0) {
                                        logical_feed_rs2t(wrap, b, wrap->last_gfx_rt[rti], snapshot_slot, &found);
                                    }
                                }
                            }
                            uhr = devicex_logical_commit_on_list(b, wrap->real, user,
                                                                 DEVICEX_LOGICAL_USER_DWORDS);
                            QueryPerformanceCounter(&pt1);
                            InterlockedAdd64(&g_perf_prep_qpc, pt1.QuadPart - pt0.QuadPart);
                        } else {
                            uhr = devicex_logical_user_data(b, user, DEVICEX_LOGICAL_USER_DWORDS);
                        }
                        /* user_data already committed the tables; only report */
                        {
                            HRESULT thr = uhr;
                            if (FAILED(thr)) {
                                log_event(self, 12u * 8u, thr, NULL, NULL,
                                          "logical.tables_commit.fail: hr=0x%08lX reason=0x%08lX",
                                          (unsigned long)thr,
                                          (unsigned long)((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real));
                            }
                        }
                        if (InterlockedIncrement(&ulog) <= 6) {
                            log_event(self, 12u * 8u, uhr, NULL, NULL,
                                      "logical.feed #%ld: rt0=0x%llx rc=%u uhr=0x%08lX",
                                      (long)ulog, (unsigned long long)rt0, rc, (unsigned long)uhr);
                            if (ulog == 2 && range_readable((const void*)(uintptr_t)(rt0 + 0x40), 16)) {
                                uint32_t vd[4] = {0};
                                uint64_t cb_va;
                                memcpy(vd, (const void*)(uintptr_t)(rt0 + 0x40), 16);
                                cb_va = (uint64_t)vd[0] | ((uint64_t)(vd[1] & 0xFFFFu) << 32);
                                if (cb_va && range_readable((const void*)(uintptr_t)cb_va, 416)) {
                                    float m[16] = {0};
                                    memcpy(m, (const void*)(uintptr_t)(cb_va + 352), 64);
                                    log_event(self, 12u * 8u, S_OK, NULL, NULL,
                                              "logical.cb2+352@0x%llx: [%.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g]",
                                              (unsigned long long)(cb_va + 352),
                                              m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7],
                                              m[8], m[9], m[10], m[11], m[12], m[13], m[14], m[15]);
                                }
                            }
                            if (ulog == 1 && range_readable((const void*)(uintptr_t)rt0, 16)) {
                                uint32_t vd[4] = {0};
                                uint64_t cb_va;
                                memcpy(vd, (const void*)(uintptr_t)rt0, 16);
                                cb_va = (uint64_t)vd[0] | ((uint64_t)(vd[1] & 0xFFFFu) << 32);
                                if (cb_va && range_readable((const void*)(uintptr_t)cb_va, 64)) {
                                    float m[16] = {0};
                                    memcpy(m, (const void*)(uintptr_t)cb_va, 64);
                                    log_event(self, 12u * 8u, S_OK, NULL, NULL,
                                              "logical.p2cb@0x%llx: [%.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g]",
                                              (unsigned long long)cb_va,
                                              m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7],
                                              m[8], m[9], m[10], m[11], m[12], m[13], m[14], m[15]);
                                }
                            }
                        }
                    }
                }
                ReleaseSRWLockExclusive(&s_log_lock);
            }
            {
                HRESULT hr_bind = devicex_logical_bind(b, wrap->real, graphics ? 1u : 0u);
                if (snapshots && FAILED(hr_bind)) { InterlockedIncrement(&g_fs_drop_bind); return 0; } /* fail closed */
            }
            if (graphics && (wrap->last_gfx_topology == 17u || wrap->last_gfx_topology == 0u ||
                             wrap->last_gfx_topology > 64u)) {
                /* Clamp Xbox-only topologies (e.g. RECTLIST=17) to TRIANGLELIST without
                 * clobbering valid PC topologies like TRIANGLESTRIP (5) or LINELIST (2). */
                ((void (STDMETHODCALLTYPE*)(void*, UINT))(*(void***)wrap->real)[20])(wrap->real, 4u);
            }
        }
#endif
    } else if (wrap->bound_pso_kind == 2u) {
        void* rs = diag_empty_rs_get(self);
        if (rs) {
            uint32_t pc_slot = graphics ? list_pc_slot(34) : list_pc_slot(33);
            ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[pc_slot])(
                wrap->real, rs);
        }
        if (graphics) {
            /* Ensure triangle list topology for the diagnostic fallback PSO. */
            ((void (STDMETHODCALLTYPE*)(void*, UINT))(*(void***)wrap->real)[20])(wrap->real, 4u);
        }
    }
    return 1;
}

static void list_restore_guest_state(struct devicex_wrap* wrap, int graphics)
{
    if (!wrap || !wrap->real) return;
    if (wrap->bound_pso_kind != 1u && wrap->bound_pso_kind != 2u) return;
    if (wrap->guest_heap_count > 0) {
        ((void (STDMETHODCALLTYPE*)(void*, UINT, const void* const*))
             (*(void***)wrap->real)[list_pc_slot(32)])(wrap->real, wrap->guest_heap_count,
                                                       wrap->guest_heaps);
    }
    if (graphics && wrap->gfx_root_sig) {
        ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[list_pc_slot(34)])(
            wrap->real, wrap->gfx_root_sig);
    } else if (!graphics && wrap->compute_root_sig) {
        ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[list_pc_slot(33)])(
            wrap->real, wrap->compute_root_sig);
    }
}

/* Xbox slots 21/22: RSSetViewports / RSSetScissorRects.  Forward unchanged and
 * log the first rect only (capped) so the actual raster window is on record. */
static void STDMETHODCALLTYPE list_set_viewports(void* self_pointer, UINT count,
                                                 const void* vps)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG vp_log = 0;
    if (!wrap || !wrap->real) return;
    if (count && vps && range_readable(vps, 24)) {
        memcpy(wrap->last_vp, vps, sizeof(wrap->last_vp));
    }
    if (wrap->proxy && count && vps &&
        range_readable(vps, 24) && InterlockedIncrement(&vp_log) <= 12) {
        float v[6] = {0};
        memcpy(v, vps, sizeof v);
        log_event(wrap->proxy, 21u * 8u, S_OK, NULL, NULL,
                  "list.viewport #%ld: list=%p n=%u [%.4g %.4g %.4g %.4g | %.4g %.4g]",
                  (long)vp_log, wrap->real, count,
                  (double)v[0], (double)v[1], (double)v[2],
                  (double)v[3], (double)v[4], (double)v[5]);
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(21)])(wrap->real, count, vps);
}

static void STDMETHODCALLTYPE list_set_scissor(void* self_pointer, UINT count,
                                               const void* rects)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG sc_log = 0;
    if (!wrap || !wrap->real) return;
    if (count && rects && range_readable(rects, 16)) {
        memcpy(wrap->last_sc, rects, sizeof(wrap->last_sc));
    }
    if (wrap->proxy && count && rects &&
        range_readable(rects, 16) && InterlockedIncrement(&sc_log) <= 12) {
        int32_t r[4] = {0};
        memcpy(r, rects, sizeof r);
        log_event(wrap->proxy, 22u * 8u, S_OK, NULL, NULL,
                  "list.scissor #%ld: list=%p n=%u [%d %d %d %d]",
                  (long)sc_log, wrap->real, count, r[0], r[1], r[2], r[3]);
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(22)])(wrap->real, count, rects);
}

/* Xbox slot 20 (+0xA0): IASetPrimitiveTopology.  Track the guest's original
 * value for the trace; on the Xbox host RECTLIST is topology 17, which PC
 * D3D12 does not have — clamp it to TRIANGLELIST (the reference expands the
 * same way) and pass every other value through unchanged. */
static void STDMETHODCALLTYPE list_set_topology(void* self_pointer, UINT topology)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    if (!wrap || !wrap->real) return;
    wrap->last_gfx_topology = topology;
    if (self && is_xbox(self) && topology == 17u) topology = 4u;
    ((void (STDMETHODCALLTYPE*)(void*, UINT))(*(void***)wrap->real)[20])(wrap->real, topology);
}

#if defined(DEVICEX_HAVE_LOGICAL)
extern HRESULT devicex_upload_rect_vb(void* device, const void* bytes,
                                      void** resource, UINT64* gpu_va);

static uint64_t ia_ring_upload(struct devicex_proxy* self, uint64_t guest_va, uint32_t size);
struct ia_defer_copy;
static uint64_t ia_ring_upload_list(struct devicex_wrap* list, uint64_t guest_va, uint32_t size,
                                    const struct ia_defer_copy* range);

static float rect_f16_to_f32(uint16_t h)
{
    uint32_t sign = (uint32_t)(h >> 15) << 31;
    uint32_t exp = (h >> 10) & 0x1Fu;
    uint32_t mant = h & 0x3FFu;
    uint32_t bits;
    float out;
    if (exp == 0u) {
        if (mant == 0u) {
            bits = sign;
        } else {
            exp = 127u - 14u;
            while ((mant & 0x400u) == 0u) { mant <<= 1; exp--; }
            mant &= 0x3FFu;
            bits = sign | (exp << 23) | (mant << 13);
        }
    } else if (exp == 31u) {
        bits = sign | 0x7F800000u | (mant << 13);
    } else {
        bits = sign | ((exp + (127u - 15u)) << 23) | (mant << 13);
    }
    memcpy(&out, &bits, 4);
    return out;
}

static uint16_t rect_f32_to_f16(float v)
{
    uint32_t bits, sign, exp, mant;
    memcpy(&bits, &v, 4);
    sign = (bits >> 16) & 0x8000u;
    exp = (bits >> 23) & 0xFFu;
    mant = bits & 0x7FFFFFu;
    if (exp == 0xFFu) return (uint16_t)(sign | 0x7C00u | (mant ? 0x0200u : 0u));
    if (exp < 113u) {
        if (exp < 103u) return (uint16_t)sign;
        mant |= 0x800000u;
        return (uint16_t)(sign | (mant >> (114u - exp + 13u)));
    }
    if (exp > 142u) return (uint16_t)(sign | 0x7C00u);
    return (uint16_t)(sign | ((exp - 112u) << 10) | ((mant + 0x1000u) >> 13));
}

/* Generalized RECTLIST->two-triangle expansion: Xbox RECTLIST (topology 17)
 * gives 3 corners (a,b,c) per rectangle and synthesizes d = a + c - b to emit
 * [a,b,c,a,c,d].  Handles any N rectangles (vtx_count = 3*N), any stride in
 * [4..128], and F32/F16/UNORM8/UNORM16 attributes using the persistent IA ring
 * (zero per-draw CreateCommittedResource calls). */
static int logical_draw_rectlist(struct devicex_wrap* wrap, UINT vtx_count,
                                 UINT inst_count, UINT start_vtx, UINT start_inst)
{
    struct devicex_proxy* self = wrap->proxy;
    unsigned char stack_verts[144u * 8u]; /* up to 8 rects of stride 24 on stack */
    unsigned char* verts = stack_verts;
    devicex_vertex_view view;
    devicex_vertex_view orig;
    uint32_t stride, nrects, ri;
    uint64_t src_va, src_bytes, dst_bytes;
    UINT64 gpu_va = 0;
    float ax = 0, ay = 0, bx = 0, by = 0, cx = 0, cy = 0;
    static volatile LONG rect_log = 0;
    if (wrap->bound_pso_kind != 1u ||
        !env_flag("DEVICEX_LOGICAL_RECTLIST") ||
        !env_flag("DEVICEX_LOGICAL_DRAW_SNAPSHOTS") ||
        wrap->logical_draw_next == 0u ||
        wrap->last_gfx_topology != 17u ||
        vtx_count < 3u || (vtx_count % 3u) != 0u || vtx_count > 196608u ||
        wrap->rect_layout.n == 0u ||
        wrap->vb0_guest_stride < 4u || wrap->vb0_guest_stride > 128u ||
        !wrap->vb0_guest_va)
        return 0;
    stride = wrap->vb0_guest_stride;
    nrects = vtx_count / 3u;
    src_bytes = (uint64_t)vtx_count * (uint64_t)stride;
    if ((uint64_t)start_vtx * (uint64_t)stride + src_bytes > (uint64_t)wrap->vb0_guest_size)
        return 0;
    src_va = wrap->vb0_guest_va + (uint64_t)start_vtx * (uint64_t)stride;
    if (src_va < wrap->vb0_guest_va ||
        !range_readable((const void*)(uintptr_t)src_va, (size_t)src_bytes)) {
        if (InterlockedIncrement(&rect_log) <= 16)
            log_event(self, 12u * 8u, S_OK, NULL, NULL,
                      "logical.rect refuse: src=0x%llx bytes=%llu unreadable",
                      (unsigned long long)src_va, (unsigned long long)src_bytes);
        return 0;
    }
    dst_bytes = (uint64_t)nrects * 6ull * (uint64_t)stride;
    if (dst_bytes > (8ull << 20)) return 0;
    if (dst_bytes > sizeof(stack_verts)) {
        verts = (unsigned char*)malloc((size_t)dst_bytes);
        if (!verts) return 0;
    }
    for (ri = 0; ri < nrects; ri++) {
        const unsigned char* s = (const unsigned char*)(uintptr_t)src_va + (size_t)ri * 3u * stride;
        unsigned char* d = verts + (size_t)ri * 6u * stride;
        uint32_t ei;
        memcpy(d + 0u * stride, s + 0u * stride, stride); /* a */
        memcpy(d + 1u * stride, s + 1u * stride, stride); /* b */
        memcpy(d + 2u * stride, s + 2u * stride, stride); /* c */
        memcpy(d + 3u * stride, s + 0u * stride, stride); /* a */
        memcpy(d + 4u * stride, s + 2u * stride, stride); /* c */
        memcpy(d + 5u * stride, s + 0u * stride, stride); /* d := a + c - b */
        for (ei = 0; ei < wrap->rect_layout.n && ei < 8u; ei++) {
            uint32_t o = wrap->rect_layout.elements[ei].offset;
            uint32_t f = wrap->rect_layout.elements[ei].format;
            uint32_t ci;
            if (f == 2u || f == 6u || f == 16u || f == 41u) {
                uint32_t nf = (f == 2u) ? 4u : (f == 6u) ? 3u : (f == 16u) ? 2u : 1u;
                for (ci = 0; ci < nf && o + ci * 4u + 4u <= stride; ci++) {
                    float a, bv, cv, dv;
                    memcpy(&a,  d + 0u * stride + o + ci * 4u, 4);
                    memcpy(&bv, d + 1u * stride + o + ci * 4u, 4);
                    memcpy(&cv, d + 2u * stride + o + ci * 4u, 4);
                    dv = a + cv - bv;
                    memcpy(d + 5u * stride + o + ci * 4u, &dv, 4);
                }
            } else if (f == 10u || f == 34u || f == 54u) {
                uint32_t nh = (f == 10u) ? 4u : (f == 34u) ? 2u : 1u;
                for (ci = 0; ci < nh && o + ci * 2u + 2u <= stride; ci++) {
                    uint16_t ha, hb, hc, hd;
                    float dv;
                    memcpy(&ha, d + 0u * stride + o + ci * 2u, 2);
                    memcpy(&hb, d + 1u * stride + o + ci * 2u, 2);
                    memcpy(&hc, d + 2u * stride + o + ci * 2u, 2);
                    dv = rect_f16_to_f32(ha) + rect_f16_to_f32(hc) - rect_f16_to_f32(hb);
                    hd = rect_f32_to_f16(dv);
                    memcpy(d + 5u * stride + o + ci * 2u, &hd, 2);
                }
            } else if (f == 11u || f == 35u || f == 56u) {
                uint32_t nu = (f == 11u) ? 4u : (f == 35u) ? 2u : 1u;
                for (ci = 0; ci < nu && o + ci * 2u + 2u <= stride; ci++) {
                    uint16_t ua, ub, uc, ud;
                    int32_t dv;
                    memcpy(&ua, d + 0u * stride + o + ci * 2u, 2);
                    memcpy(&ub, d + 1u * stride + o + ci * 2u, 2);
                    memcpy(&uc, d + 2u * stride + o + ci * 2u, 2);
                    dv = (int32_t)ua + (int32_t)uc - (int32_t)ub;
                    if (dv < 0) dv = 0; else if (dv > 65535) dv = 65535;
                    ud = (uint16_t)dv;
                    memcpy(d + 5u * stride + o + ci * 2u, &ud, 2);
                }
            } else if (f == 28u || f == 87u || f == 49u || f == 61u) {
                uint32_t nb = (f == 28u || f == 87u) ? 4u : (f == 49u) ? 2u : 1u;
                for (ci = 0; ci < nb && o + ci < stride; ci++) {
                    int dv = (int)d[0u * stride + o + ci] +
                             (int)d[2u * stride + o + ci] -
                             (int)d[1u * stride + o + ci];
                    if (dv < 0) dv = 0; else if (dv > 255) dv = 255;
                    d[5u * stride + o + ci] = (unsigned char)dv;
                }
            }
        }
    }
    if (wrap->rect_layout.n > 0u &&
        (wrap->rect_layout.elements[0].format == 2u ||
         wrap->rect_layout.elements[0].format == 6u ||
         wrap->rect_layout.elements[0].format == 16u) &&
        wrap->rect_layout.elements[0].offset + 8u <= stride) {
        uint32_t o = wrap->rect_layout.elements[0].offset;
        memcpy(&ax, verts + o, 4);                memcpy(&ay, verts + o + 4, 4);
        memcpy(&bx, verts + stride + o, 4);       memcpy(&by, verts + stride + o + 4, 4);
        memcpy(&cx, verts + 2u * stride + o, 4);  memcpy(&cy, verts + 2u * stride + o + 4, 4);
    }
    gpu_va = ia_ring_upload(self, (uint64_t)(uintptr_t)verts, (uint32_t)dst_bytes);
    if (verts != stack_verts) free(verts);
    if (!gpu_va) return 0;
    if (InterlockedIncrement(&rect_log) <= 16)
        log_event(self, 12u * 8u, S_OK, NULL, NULL,
                  "logical.rect: rects=%u st=%u src=0x%llx n=%u f0=%u a=(%.4g,%.4g) b=(%.4g,%.4g) c=(%.4g,%.4g) vbva=0x%llx",
                  nrects, stride, (unsigned long long)src_va, wrap->rect_layout.n,
                  wrap->rect_layout.elements[0].format,
                  (double)ax, (double)ay, (double)bx, (double)by,
                  (double)cx, (double)cy, (unsigned long long)gpu_va);
    view.buffer_location = gpu_va;
    view.size_in_bytes = (uint32_t)dst_bytes;
    view.stride_in_bytes = stride;
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(48)])(wrap->real, 0u, 1u, &view);
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT, UINT))
         (*(void***)wrap->real)[12])(wrap->real, nrects * 6u, inst_count, 0u, start_inst);
    /* Restore the recorded native slot-0 view so the next draw is unchanged. */
    if (wrap->vb0_real_va) {
        orig.buffer_location = wrap->vb0_real_va;
        orig.size_in_bytes = wrap->vb0_real_size;
        orig.stride_in_bytes = wrap->vb0_real_stride;
        ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*))
             (*(void***)wrap->real)[list_pc_slot(48)])(wrap->real, 0u, 1u, &orig);
    }
    return 1;
}
#endif

/* Xbox slot 142 (+0x470): unimplemented console list call observed immediately
 * before the first Pass1 draw.  Opt-in diagnostic (DEVICEX_LOGICAL_FETCH_PROBE):
 * record the u64 argument and, when it is a pointer, its first eight dwords —
 * the reference records the argument and ignores the call, so we do the same. */
static HRESULT STDMETHODCALLTYPE list_probe_x470(void* p, uint64_t arg)
{
    struct devicex_wrap* w = (struct devicex_wrap*)p;
    static volatile LONG calls;
    uint32_t head[8] = {0};
    if (w && w->proxy && InterlockedIncrement(&calls) <= 12) {
        if (arg && range_readable((const void*)(uintptr_t)arg, sizeof head))
            memcpy(head, (const void*)(uintptr_t)arg, sizeof head);
        log_event(w->proxy, 142u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                  "list.470: arg=0x%llx w=%08x/%08x/%08x/%08x/%08x/%08x/%08x/%08x",
                  (unsigned long long)arg, head[0], head[1], head[2], head[3],
                  head[4], head[5], head[6], head[7]);
    }
    return S_OK;
}

static void list_ensure_rtv_state(struct devicex_wrap* wrap, uint64_t rtv_handle);

static void STDMETHODCALLTYPE list_draw_instanced(void* self_pointer, UINT vtx_count,
                                                  UINT inst_count, UINT start_vtx,
                                                  UINT start_inst)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG draw_log = 0;
    static volatile LONG menu_draw_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&draw_log) <= 15 && wrap->proxy) {
        log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                  "list.draw_instanced #%ld: real=%p vtx=%u inst=%u pso_kind=%u",
                  (long)draw_log, wrap->real, vtx_count, inst_count, wrap->bound_pso_kind);
    }
    if (g_fs_draws >= 25 && InterlockedIncrement(&menu_draw_log) <= 24 && wrap->proxy) {
        uint32_t rw[8] = {0};
        if (wrap->last_gfx_rt0 && range_readable((const void*)(uintptr_t)wrap->last_gfx_rt0, 32))
            memcpy(rw, (const void*)(uintptr_t)wrap->last_gfx_rt0, 32);
        log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                  "menu.draw_inst #%ld: kind=%u vtx=%u inst=%u topo=%u vb_st=%u rt0=0x%llx[%08x %08x %08x %08x | %08x %08x %08x %08x] rtv=0x%llx",
                  (long)menu_draw_log, wrap->bound_pso_kind, vtx_count, inst_count,
                  wrap->last_gfx_topology, wrap->vb0_guest_stride,
                  (unsigned long long)wrap->last_gfx_rt0,
                  rw[0], rw[1], rw[2], rw[3], rw[4], rw[5], rw[6], rw[7],
                  (unsigned long long)wrap->last_gfx_rtv);
    }
    if (env_flag("DEVICEX_TRACE_LIST_STATE") && wrap->proxy)
        log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                  "list.rec: list=%p op=%u pso_kind=%u rtv=0x%llx",
                  wrap->real, 12u, wrap->bound_pso_kind,
                  (unsigned long long)wrap->last_gfx_rtv);
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 12u;
    if (wrap->rec_draw_count < 8u) {
        uint32_t di = wrap->rec_draw_count++;
        wrap->rec_draws[di].vtx = vtx_count;
        wrap->rec_draws[di].inst = inst_count;
        wrap->rec_draws[di].pso_kind = wrap->bound_pso_kind;
        wrap->rec_draws[di].topo = wrap->last_gfx_topology;
        wrap->rec_draws[di].rt0 = wrap->last_gfx_rt0;
        wrap->rec_draws[di].vb0 = wrap->vb0_guest_va;
        wrap->rec_draws[di].rtv = wrap->last_gfx_rtv;
    }
    drawlog_emit(wrap, "draw", vtx_count, inst_count, start_vtx, 0);
    InterlockedIncrement(&g_fs_draws); if (wrap->bound_pso_kind == 2u) InterlockedIncrement(&g_fs_kind2);
    if (wrap->bound_pso_kind == 2u && getenv("DEVICEX_SKIP_DIAG_DRAW")) {
        /* Emulate skipped fullscreen clear passes (e.g. PS_ClearMulti4
         * 0x5D5FC2F429BFA7FE clearing the backbuffer or 3840x2160 A8 mask RT)
         * via ClearRenderTargetView so targets don't retain stale contents. */
        if (vtx_count == 3u && inst_count == 1u && wrap->last_gfx_rtv && !getenv("DEVICEX_NO_CLEAR_EMU")) {
            float clr[4] = { 0.0f, 0.0f, 0.0f, 0.0f };
            devicex_cpu_handle rh;
            static volatile LONG emu_log = 0;
            if (wrap->last_gfx_rt0 && range_readable((const void*)(uintptr_t)(wrap->last_gfx_rt0 + 0x80u), 16u)) {
                uint32_t vw[4] = {0};
                uint64_t cva;
                memcpy(vw, (const void*)(uintptr_t)(wrap->last_gfx_rt0 + 0x80u), 16u);
                cva = (uint64_t)vw[0] | ((uint64_t)(vw[1] & 0xFFFFu) << 32);
                if (cva >= 0x100000000ull && (vw[3] >> 30) == 0u &&
                    range_readable((const void*)(uintptr_t)cva, 16u)) {
                    float cand[4];
                    memcpy(cand, (const void*)(uintptr_t)cva, 16u);
                    if (cand[0] >= -1e6f && cand[0] <= 1e6f && cand[1] >= -1e6f && cand[1] <= 1e6f &&
                        cand[2] >= -1e6f && cand[2] <= 1e6f && cand[3] >= -1e6f && cand[3] <= 1e6f) {
                        memcpy(clr, cand, 16u);
                    }
                }
            }
            rh.ptr = wrap->last_gfx_rtv;
            list_ensure_rtv_state(wrap, rh.ptr);
            ((void (STDMETHODCALLTYPE*)(void*, devicex_cpu_handle, const float*, UINT,
                                        const void*))(*(void***)wrap->real)[list_pc_slot(52)])(
                wrap->real, rh, clr, 0u, NULL);
            if (InterlockedIncrement(&emu_log) <= 8 && wrap->proxy) {
                log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                          "diag.clear_emu #%ld: rtv=0x%llx rgba=(%.3f,%.3f,%.3f,%.3f)",
                          (long)emu_log, (unsigned long long)rh.ptr,
                          (double)clr[0], (double)clr[1], (double)clr[2], (double)clr[3]);
            }
        }
        diag_skip_note(wrap, __LINE__);
        return;
    }
    if (!wrap->bound_pso_valid) { InterlockedIncrement(&g_fs_invalid); return; }
    if (wrap->bound_pso_kind == 1u && getenv("DEVICEX_SKIP_LOGICAL_DRAW")) return;
    if (!list_prepare_exec(wrap, 1, start_vtx, vtx_count)) return;
    {
        UINT eff_start_vtx = start_vtx;
#if defined(DEVICEX_HAVE_LOGICAL)
        if (logical_draw_rectlist(wrap, vtx_count, inst_count, start_vtx, start_inst)) {
            list_restore_guest_state(wrap, 1);
            return;
        }
        if (wrap->vb0_deferred && wrap->vb0_guest_va && wrap->vb0_guest_stride) {
            uint64_t byte_off = (uint64_t)start_vtx * (uint64_t)wrap->vb0_guest_stride;
            uint64_t byte_len = (uint64_t)vtx_count * (uint64_t)wrap->vb0_guest_stride;
            uint64_t src_va = wrap->vb0_guest_va;
            uint32_t up_sz = wrap->vb0_guest_size;
            if (byte_off < (uint64_t)wrap->vb0_guest_size && byte_len > 0u) {
                if (byte_off + byte_len > (uint64_t)wrap->vb0_guest_size)
                    byte_len = (uint64_t)wrap->vb0_guest_size - byte_off;
                src_va += byte_off;
                up_sz = (uint32_t)byte_len;
                eff_start_vtx = 0u;
            }
            {
                uint64_t pc_va = ia_ring_upload_list(wrap, src_va, up_sz, NULL);
                if (pc_va) {
                    devicex_vertex_view vv = { pc_va, up_sz, wrap->vb0_guest_stride };
                    wrap->vb0_pc_va = pc_va;
                    wrap->vb0_real_va = pc_va;
                    wrap->vb0_real_size = up_sz;
                    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*))
                         (*(void***)wrap->real)[list_pc_slot(48)])(wrap->real, 0u, 1u, &vv);
                }
            }
            /* Keep vb0_deferred set: the deferred buffer was never bound on the
             * real list, so every draw must upload its own StartVertex slice.
             * Clearing it here made the second and later draws reuse the first
             * draw's vertices (a horizontally half-clipped / garbled UI). */
        }
#endif
        ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT, UINT))
             (*(void***)wrap->real)[12])(wrap->real, vtx_count, inst_count, eff_start_vtx, start_inst);
#if defined(DEVICEX_HAVE_LOGICAL)
        /* One-shot diagnostic for the 4-vertex TRIANGLESTRIP Bink YUV + Blit
         * draws: dump vertices + d0 matrix and arm GPU readback of Bink's RT. */
        if (vtx_count == 4u && wrap->last_gfx_topology == 5u && wrap->vb0_guest_stride == 24u &&
            wrap->bound_pso_kind == 1u && wrap->proxy) {
            static volatile LONG bink_draw_diag = 0;
            LONG bn = InterlockedIncrement(&bink_draw_diag);
            if (bn == 1 || bn == 2 || bn == 121 || bn == 122) {
                if (wrap->vb0_guest_va && range_readable((const void*)(uintptr_t)wrap->vb0_guest_va, 96u)) {
                    const unsigned char* vb = (const unsigned char*)(uintptr_t)wrap->vb0_guest_va;
                    uint32_t vi;
                    for (vi = 0; vi < 4u; vi++) {
                        float xyz[3] = {0}, uv[2] = {0};
                        uint32_t col = 0;
                        memcpy(xyz, vb + vi * 24u, 12u);
                        memcpy(&col, vb + vi * 24u + 12u, 4u);
                        memcpy(uv, vb + vi * 24u + 16u, 8u);
                        log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                                  "bink.draw#%ld v%u: pos=(%.4g,%.4g,%.4g) col=0x%08x uv=(%.4g,%.4g)",
                                  (long)bn, vi, xyz[0], xyz[1], xyz[2], col, uv[0], uv[1]);
                    }
                }
                if (wrap->last_gfx_rt0 && range_readable((const void*)(uintptr_t)wrap->last_gfx_rt0, 0xC0u)) {
                    uint32_t vd[4] = {0};
                    uint64_t mva;
                    memcpy(vd, (const void*)(uintptr_t)(wrap->last_gfx_rt0 + 0xA0u), 16u);
                    mva = (uint64_t)vd[0] | ((uint64_t)(vd[1] & 0xFFFFu) << 32);
                    if (mva >= 0x100000000ull && range_readable((const void*)(uintptr_t)(mva + 352u), 64u)) {
                        float mx[16] = {0};
                        memcpy(mx, (const void*)(uintptr_t)(mva + 352u), 64u);
                        log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                                  "bink.draw#%ld proj@d5(0x%llx)+352: [%.3g %.3g %.3g %.3g | %.3g %.3g %.3g %.3g | %.3g %.3g %.3g %.3g | %.3g %.3g %.3g %.3g]",
                                  (long)bn, (unsigned long long)mva,
                                  mx[0], mx[1], mx[2], mx[3], mx[4], mx[5], mx[6], mx[7],
                                  mx[8], mx[9], mx[10], mx[11], mx[12], mx[13], mx[14], mx[15]);
                    }
                    /* Sample Y plane bytes at d2 (rt0 + 0x40) on odd Bink draws. */
                    if ((bn & 1) != 0) {
                        uint32_t d2w[8] = {0};
                        memcpy(d2w, (const void*)(uintptr_t)(wrap->last_gfx_rt0 + 0x40u), 32u);
                        if (d2w[0] == 0x54325352u) {
                            uint64_t yva = (uint64_t)d2w[6] | ((uint64_t)d2w[7] << 32);
                            if (yva >= 0x100000000ull && range_readable((const void*)(uintptr_t)yva, 3840u * 2160u)) {
                                const uint8_t* yp = (const uint8_t*)(uintptr_t)yva;
                                uint32_t mn = 255u, mx_b = 0u, sum = 0u, k;
                                for (k = 0u; k < 4096u; k++) {
                                    uint8_t b = yp[(size_t)k * 2023u];
                                    if (b < mn) mn = b;
                                    if (b > mx_b) mx_b = b;
                                    sum += b;
                                }
                                log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                                          "bink.draw#%ld Y@0x%llx: min=%u max=%u avg=%u vp=[%.1f %.1f %.1f %.1f] sc=[%d %d %d %d]",
                                          (long)bn, (unsigned long long)yva, mn, mx_b, sum / 4096u,
                                          (double)wrap->last_vp[0], (double)wrap->last_vp[1],
                                          (double)wrap->last_vp[2], (double)wrap->last_vp[3],
                                          wrap->last_sc[0], wrap->last_sc[1],
                                          wrap->last_sc[2], wrap->last_sc[3]);
                            }
                        }
                        if (range_readable((const void*)(uintptr_t)(wrap->last_gfx_rt0 + 0xC0u), 16u)) {
                            uint32_t cvd[4] = {0};
                            uint64_t cva;
                            memcpy(cvd, (const void*)(uintptr_t)(wrap->last_gfx_rt0 + 0xC0u), 16u);
                            cva = (uint64_t)cvd[0] | ((uint64_t)(cvd[1] & 0xFFFFu) << 32);
                            if (cva >= 0x100000000ull && range_readable((const void*)(uintptr_t)cva, 0x74u)) {
                                float cf[28] = {0};
                                uint32_t lut = 0;
                                memcpy(cf, (const void*)(uintptr_t)cva, 112u);
                                memcpy(&lut, (const void*)(uintptr_t)(cva + 0x70u), 4u);
                                log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                                          "bink.draw#%ld cbv@0x%llx: m0=[%.3g %.3g %.3g %.3g] m1=[%.3g %.3g %.3g %.3g] m2=[%.3g %.3g %.3g %.3g] m3=[%.3g %.3g %.3g %.3g] uvsc=[%.3g %.3g %.3g %.3g] lut=%u",
                                          (long)bn, (unsigned long long)cva,
                                          cf[0], cf[1], cf[2], cf[3], cf[4], cf[5], cf[6], cf[7],
                                          cf[8], cf[9], cf[10], cf[11], cf[12], cf[13], cf[14], cf[15],
                                          cf[24], cf[25], cf[26], cf[27], lut);
                            }
                        }
                    }
                }
                /* Arm GPU readback on mid-movie Draw #121 (Bink YUV -> offscreen RT) */
                if (bn == 121 && wrap->last_gfx_rtv && !wrap->logical_capture) {
                    uint32_t ri;
                    void* rt_real = NULL;
                    uint32_t rt_w = 0, rt_h = 0, rt_st = 0x4u;
                    AcquireSRWLockShared(&wrap->proxy->rtv_map_lock);
                    for (ri = 0; ri < wrap->proxy->rtv_map_count; ri++) {
                        if (wrap->proxy->rtv_map[ri].handle == wrap->last_gfx_rtv && wrap->proxy->rtv_map[ri].res) {
                            struct devicex_wrap* rr = wrap->proxy->rtv_map[ri].res;
                            rt_real = rr->real;
                            rt_w = (uint32_t)rr->res.width;
                            rt_h = rr->res.height;
                            rt_st = rr->res.pc_state;
                            break;
                        }
                    }
                    ReleaseSRWLockShared(&wrap->proxy->rtv_map_lock);
                    if (rt_real && rt_w && rt_h) {
                        void* rb = NULL;
                        UINT pitch = 0;
                        HRESULT chr = devicex_capture_offscreen(wrap->proxy->real, wrap->real,
                                                                rt_real, rt_w, rt_h, rt_st, &rb, &pitch);
                        if (SUCCEEDED(chr) && rb) {
                            wrap->logical_capture = rb;
                            wrap->logical_capture_w = rt_w;
                            wrap->logical_capture_h = rt_h;
                            wrap->logical_capture_pitch = pitch;
                            wrap->logical_capture_reported = 0;
                            log_event(wrap->proxy, 12u * 8u, S_OK, NULL, NULL,
                                      "bink.draw#%ld.capture_armed: res=%p %ux%u st=0x%x",
                                      (long)bn, rt_real, rt_w, rt_h, rt_st);
                        }
                    }
                }
            }
        }
#endif
    }
    list_restore_guest_state(wrap, 1);
}

static void STDMETHODCALLTYPE list_draw_indexed_instanced(void* self_pointer, UINT idx_count,
                                                          UINT inst_count, UINT start_idx,
                                                          INT base_vtx, UINT start_inst)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG drawi_log = 0;
    static volatile LONG menu_drawi_log = 0;
    UINT eff_start_idx = start_idx;
    INT eff_base_vtx = base_vtx;
    LARGE_INTEGER dr0, dr1;
    if (!wrap || !wrap->real) return;
    QueryPerformanceCounter(&dr0);
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 13u;
    drawlog_emit(wrap, "drawi", idx_count, inst_count, start_idx, base_vtx);
    InterlockedIncrement(&g_fs_draws); if (wrap->bound_pso_kind == 2u) InterlockedIncrement(&g_fs_kind2);
    if (g_a8_rt_seen && wrap->vb0_guest_stride == 20u && wrap->proxy) {
        static volatile LONG a8_diag_n = 0;
        LONG an = InterlockedIncrement(&a8_diag_n);
        if (an <= 32) {
            float v0[5] = {0}, v2[5] = {0};
            uint64_t vb_va = wrap->vb0_guest_va + (uint64_t)(base_vtx > 0 ? base_vtx : 0) * 20ull;
            if (wrap->vb0_guest_va && range_readable((const void*)(uintptr_t)vb_va, 60)) {
                memcpy(v0, (const void*)(uintptr_t)vb_va, 20);
                memcpy(v2, (const void*)(uintptr_t)(vb_va + 40), 20);
            }
            log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                      "a8.glyph_draw #%ld: idx=%u start=%u base=%d kind=%u topo=%u rtv=0x%llx rt0=0x%llx q0=(%.1f,%.1f)-(%.1f,%.1f) uv=(%.3f,%.3f)-(%.3f,%.3f)",
                      (long)an, idx_count, start_idx, (int)base_vtx, wrap->bound_pso_kind,
                      wrap->last_gfx_topology, (unsigned long long)wrap->last_gfx_rtv,
                      (unsigned long long)wrap->last_gfx_rt0,
                      v0[0], v0[1], v2[0], v2[1], v0[3], v0[4], v2[3], v2[4]);
        }
    }
    if (g_fs_draws >= 25 && InterlockedIncrement(&menu_drawi_log) <= 32 && wrap->proxy) {
        uint32_t rw[16] = {0};
        if (wrap->last_gfx_rt0 && range_readable((const void*)(uintptr_t)wrap->last_gfx_rt0, 64))
            memcpy(rw, (const void*)(uintptr_t)wrap->last_gfx_rt0, 64);
        log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                  "menu.draw_idx #%ld: kind=%u idx=%u inst=%u topo=%u vb_st=%u rt0=0x%llx[%08x %08x %08x %08x | %08x %08x %08x %08x | %08x %08x %08x %08x] rtv=0x%llx",
                  (long)menu_drawi_log, wrap->bound_pso_kind, idx_count, inst_count,
                  wrap->last_gfx_topology, wrap->vb0_guest_stride,
                  (unsigned long long)wrap->last_gfx_rt0,
                  rw[0], rw[1], rw[2], rw[3], rw[4], rw[5], rw[6], rw[7],
                  rw[8], rw[9], rw[10], rw[11],
                  (unsigned long long)wrap->last_gfx_rtv);
    }
    if (wrap->bound_pso_kind == 2u && getenv("DEVICEX_SKIP_DIAG_DRAW")) { diag_skip_note(wrap, __LINE__); return; }
    if (!wrap->bound_pso_valid) { InterlockedIncrement(&g_fs_invalid); return; }
    if (wrap->bound_pso_kind == 1u && getenv("DEVICEX_SKIP_LOGICAL_DRAW")) return;
#if defined(DEVICEX_HAVE_LOGICAL)
    /* Resolve deferred large XMem IB/VB0 uploads using exact drawn bounds
     * (turns ~77 MB/frame of dynamic Scaleform ring copies into <1 MB/frame). */
    {
        LARGE_INTEGER ia0, ia1;
        QueryPerformanceCounter(&ia0);
    if (wrap->ib_deferred && wrap->ib_guest_va && idx_count > 0u) {
        uint32_t isz = (wrap->ib_fmt == 57u) ? 2u : 4u;
        uint64_t byte_off = (uint64_t)start_idx * (uint64_t)isz;
        uint64_t byte_len = (uint64_t)idx_count * (uint64_t)isz;
        if (byte_off < (uint64_t)wrap->ib_size) {
            if (byte_off + byte_len > (uint64_t)wrap->ib_size)
                byte_len = (uint64_t)wrap->ib_size - byte_off;
            uint64_t pc_va = ia_ring_upload_list(wrap, wrap->ib_guest_va + byte_off, (uint32_t)byte_len, NULL);
            if (pc_va) {
                devicex_index_view iv = { pc_va, (uint32_t)byte_len, wrap->ib_fmt };
                wrap->ib_pc_va = pc_va;
                eff_start_idx = 0u;
                ((void (STDMETHODCALLTYPE*)(void*, const void*))
                     (*(void***)wrap->real)[list_pc_slot(47)])(wrap->real, &iv);
            }
        }
    }
    if (wrap->vb0_deferred && wrap->vb0_guest_va && wrap->vb0_guest_stride) {
        uint64_t src_va = wrap->vb0_guest_va;
        uint32_t up_sz = wrap->vb0_guest_size;
        INT cand_base_vtx = base_vtx;
        struct ia_defer_copy rng;
        memset(&rng, 0, sizeof rng);
        if (wrap->ib_guest_va && idx_count > 0u && idx_count <= 262144u) {
            uint32_t isz = (wrap->ib_fmt == 57u) ? 2u : 4u;
            uint64_t ib_src = wrap->ib_guest_va + (uint64_t)start_idx * (uint64_t)isz;
            uint64_t ib_len = (uint64_t)idx_count * (uint64_t)isz;
            if (range_readable((const void*)(uintptr_t)ib_src, (size_t)ib_len)) {
                uint32_t min_i = 0xFFFFFFFFu, max_i = 0u, k;
                int found_i = 0;
                if (isz == 2u) {
                    const uint16_t* p16 = (const uint16_t*)(uintptr_t)ib_src;
                    for (k = 0; k < idx_count; k++) {
                        uint32_t v = p16[k];
                        if (v != 0xFFFFu) {
                            if (v < min_i) min_i = v;
                            if (v > max_i) max_i = v;
                            found_i = 1;
                        }
                    }
                } else {
                    const uint32_t* p32 = (const uint32_t*)(uintptr_t)ib_src;
                    for (k = 0; k < idx_count; k++) {
                        uint32_t v = p32[k];
                        if (v != 0xFFFFFFFFu) {
                            if (v < min_i) min_i = v;
                            if (v > max_i) max_i = v;
                            found_i = 1;
                        }
                    }
                }
                if (found_i) {
                    int64_t start_v = (int64_t)base_vtx + (int64_t)min_i;
                    int64_t end_v = (int64_t)base_vtx + (int64_t)max_i + 1;
                    if (start_v > 0 && end_v > start_v && min_i <= 0x7FFFFFFFu) {
                        uint64_t byte_off = (uint64_t)start_v * (uint64_t)wrap->vb0_guest_stride;
                        uint64_t byte_len = (uint64_t)(end_v - start_v) * (uint64_t)wrap->vb0_guest_stride;
                        if (byte_off < (uint64_t)wrap->vb0_guest_size && byte_len > 0u) {
                            if (byte_off + byte_len > (uint64_t)wrap->vb0_guest_size)
                                byte_len = (uint64_t)wrap->vb0_guest_size - byte_off;
                            src_va = wrap->vb0_guest_va + byte_off;
                            up_sz = (uint32_t)byte_len;
                            cand_base_vtx = -(INT)min_i;
                            rng.isz = isz;
                            rng.ib_src = ib_src;
                            rng.idx_count = idx_count;
                            rng.base_vtx = base_vtx;
                            rng.start_v = start_v;
                            rng.end_v = start_v + (int64_t)(byte_len / wrap->vb0_guest_stride);
                        }
                    } else if (end_v > 0) {
                        uint64_t need = (uint64_t)end_v * (uint64_t)wrap->vb0_guest_stride;
                        if (need > 0 && need < up_sz) up_sz = (uint32_t)need;
                    }
                }
            }
        }
        {
            uint64_t pc_va = ia_ring_upload_list(wrap, src_va, up_sz, rng.isz ? &rng : NULL);
            if (pc_va) {
                devicex_vertex_view vv = { pc_va, up_sz, wrap->vb0_guest_stride };
                eff_base_vtx = cand_base_vtx;
                wrap->vb0_pc_va = pc_va;
                wrap->vb0_real_va = pc_va;
                wrap->vb0_real_size = up_sz;
                ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*))
                     (*(void***)wrap->real)[list_pc_slot(48)])(wrap->real, 0u, 1u, &vv);
            }
        }
    }
        QueryPerformanceCounter(&ia1);
        InterlockedAdd64(&g_perf_ia_qpc, ia1.QuadPart - ia0.QuadPart);
    }
#endif
    {
        LARGE_INTEGER va0, va1;
        int prep;
        QueryPerformanceCounter(&va0);
        prep = list_prepare_exec(wrap, 1, 0u, 0u);
        QueryPerformanceCounter(&va1);
        InterlockedAdd64(&g_perf_va_qpc, va1.QuadPart - va0.QuadPart);
        LONG dn = InterlockedIncrement(&drawi_log);
        if (dn <= 20 && wrap->proxy) {
            if (dn == 5) {
                MEMORY_BASIC_INFORMATION m_ib, m_vb, m_rt;
                memset(&m_ib, 0, sizeof m_ib); memset(&m_vb, 0, sizeof m_vb); memset(&m_rt, 0, sizeof m_rt);
                if (wrap->ib_guest_va) VirtualQuery((LPCVOID)(uintptr_t)wrap->ib_guest_va, &m_ib, sizeof m_ib);
                if (wrap->vb0_guest_va) VirtualQuery((LPCVOID)(uintptr_t)wrap->vb0_guest_va, &m_vb, sizeof m_vb);
                if (wrap->last_gfx_rt0) VirtualQuery((LPCVOID)(uintptr_t)wrap->last_gfx_rt0, &m_rt, sizeof m_rt);
                log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                          "draw_indexed#5.prot: ib_pr=0x%lx vb_pr=0x%lx rt0_pr=0x%lx",
                          (unsigned long)m_ib.Protect, (unsigned long)m_vb.Protect, (unsigned long)m_rt.Protect);
            }
            log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                      "list.draw_indexed #%ld: idx=%u inst=%u pso_kind=%u prep=%d topo=%u rt0=0x%llx rtv=0x%llx ib=(0x%llx->0x%llx sz=%u fmt=%u) vb0=(0x%llx->0x%llx sz=%u st=%u)",
                      (long)dn, idx_count, inst_count, wrap->bound_pso_kind, prep,
                      wrap->last_gfx_topology,
                      (unsigned long long)wrap->last_gfx_rt0,
                      (unsigned long long)wrap->last_gfx_rtv,
                      (unsigned long long)wrap->ib_guest_va,
                      (unsigned long long)wrap->ib_pc_va,
                      wrap->ib_size, wrap->ib_fmt,
                      (unsigned long long)wrap->vb0_guest_va,
                      (unsigned long long)wrap->vb0_pc_va,
                      wrap->vb0_guest_size, wrap->vb0_guest_stride);
            if (dn == 11 && wrap->last_gfx_rtv && !wrap->logical_capture) {
                uint32_t ri;
                void* rt_real = NULL;
                uint32_t rt_w = 0, rt_h = 0, rt_st = 0x4u;
                AcquireSRWLockShared(&wrap->proxy->rtv_map_lock);
                for (ri = 0; ri < wrap->proxy->rtv_map_count; ri++) {
                    if (wrap->proxy->rtv_map[ri].handle == wrap->last_gfx_rtv && wrap->proxy->rtv_map[ri].res) {
                        struct devicex_wrap* rr = wrap->proxy->rtv_map[ri].res;
                        rt_real = rr->real;
                        rt_w = (uint32_t)rr->res.width;
                        rt_h = rr->res.height;
                        rt_st = rr->res.pc_state;
                        break;
                    }
                }
                ReleaseSRWLockShared(&wrap->proxy->rtv_map_lock);
                if (rt_real && rt_w && rt_h) {
                    void* rb = NULL;
                    UINT pitch = 0;
                    HRESULT chr = devicex_capture_offscreen(wrap->proxy->real, wrap->real,
                                                            rt_real, rt_w, rt_h, rt_st, &rb, &pitch);
                    if (SUCCEEDED(chr) && rb) {
                        wrap->logical_capture = rb;
                        wrap->logical_capture_w = rt_w;
                        wrap->logical_capture_h = rt_h;
                        wrap->logical_capture_pitch = pitch;
                        wrap->logical_capture_reported = 0;
                        log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                                  "draw_indexed#11.capture_armed: res=%p %ux%u st=0x%x",
                                  rt_real, rt_w, rt_h, rt_st);
                    }
                }
            }
            if (dn == 5) {
                if (wrap->last_gfx_rtv) {
                    uint32_t ri;
                    AcquireSRWLockShared(&wrap->proxy->rtv_map_lock);
                    for (ri = 0; ri < wrap->proxy->rtv_map_count; ri++) {
                        if (wrap->proxy->rtv_map[ri].handle == wrap->last_gfx_rtv) {
                            struct devicex_wrap* rr = wrap->proxy->rtv_map[ri].res;
                            log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                                      "draw_indexed#5.rtv_info: handle=0x%llx res=%p(%llux%u fmt=%u flags=0x%x)",
                                      (unsigned long long)wrap->last_gfx_rtv, rr ? rr->real : NULL,
                                      rr ? (unsigned long long)rr->res.width : 0ull,
                                      rr ? rr->res.height : 0u, rr ? rr->res.format : 0u,
                                      rr ? rr->res.flags : 0u);
                            break;
                        }
                    }
                    ReleaseSRWLockShared(&wrap->proxy->rtv_map_lock);
                }
                if (wrap->ib_guest_va && range_readable((const void*)(uintptr_t)wrap->ib_guest_va, 12)) {
                    uint16_t ix[6] = {0};
                    memcpy(ix, (const void*)(uintptr_t)wrap->ib_guest_va, 12);
                    log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                              "draw_indexed#5.ib: [%u %u %u | %u %u %u]",
                              ix[0], ix[1], ix[2], ix[3], ix[4], ix[5]);
                }
                if (wrap->vb0_guest_va && range_readable((const void*)(uintptr_t)wrap->vb0_guest_va, 48)) {
                    float vf[12] = {0};
                    uint32_t vu[12] = {0};
                    memcpy(vf, (const void*)(uintptr_t)wrap->vb0_guest_va, 48);
                    memcpy(vu, (const void*)(uintptr_t)wrap->vb0_guest_va, 48);
                    log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                              "draw_indexed#5.vb0: v0=(%.3g,%.3g,%.3g,0x%08x) v1=(%.3g,%.3g,%.3g,0x%08x) v2=(%.3g,%.3g,%.3g,0x%08x)",
                              vf[0], vf[1], vf[2], vu[3], vf[4], vf[5], vf[6], vu[7], vf[8], vf[9], vf[10], vu[11]);
                }
                if (wrap->last_gfx_rt0 && range_readable((const void*)(uintptr_t)wrap->last_gfx_rt0, 128)) {
                    uint32_t rw[32] = {0};
                    memcpy(rw, (const void*)(uintptr_t)wrap->last_gfx_rt0, 128);
                    log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                              "draw_indexed#5.rt0[0..15]: %08x %08x %08x %08x | %08x %08x %08x %08x | %08x %08x %08x %08x | %08x %08x %08x %08x",
                              rw[0], rw[1], rw[2], rw[3], rw[4], rw[5], rw[6], rw[7],
                              rw[8], rw[9], rw[10], rw[11], rw[12], rw[13], rw[14], rw[15]);
                    log_event(wrap->proxy, 13u * 8u, S_OK, NULL, NULL,
                              "draw_indexed#5.rt0[16..31]: %08x %08x %08x %08x | %08x %08x %08x %08x | %08x %08x %08x %08x | %08x %08x %08x %08x",
                              rw[16], rw[17], rw[18], rw[19], rw[20], rw[21], rw[22], rw[23],
                              rw[24], rw[25], rw[26], rw[27], rw[28], rw[29], rw[30], rw[31]);
                }
            }
        }
        if (!prep) return;
    }
    {
        LARGE_INTEGER d30, d31;
        QueryPerformanceCounter(&d30);
        ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT, INT, UINT))
             (*(void***)wrap->real)[13])(wrap->real, idx_count, inst_count, eff_start_idx, eff_base_vtx,
                                         start_inst);
        list_restore_guest_state(wrap, 1);
        QueryPerformanceCounter(&d31);
        InterlockedAdd64(&g_perf_d3d_qpc, d31.QuadPart - d30.QuadPart);
    }
    QueryPerformanceCounter(&dr1);
    InterlockedAdd64(&g_perf_draw_qpc, dr1.QuadPart - dr0.QuadPart);
}

static void STDMETHODCALLTYPE list_dispatch(void* self_pointer, UINT x, UINT y, UINT z)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG disp_log = 0;
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 14u;
    if (InterlockedIncrement(&disp_log) <= 15 && wrap->proxy) {
        log_event(wrap->proxy, 14u * 8u, S_OK, NULL, NULL,
                  "list.dispatch #%ld: %ux%ux%u pso_kind=%u",
                  (long)disp_log, x, y, z, wrap->bound_pso_kind);
    }
    if (wrap->bound_pso_kind == 2u) return; /* skip diag fallback compute dispatch */
    if (!list_prepare_exec(wrap, 0, 0u, 0u)) return;
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT))
         (*(void***)wrap->real)[14])(wrap->real, x, y, z);
    list_restore_guest_state(wrap, 0);
}

/* Xbox command-list slot 80 (+0x280) DispatchX(x, y, z, flags). */
static void STDMETHODCALLTYPE list_dispatch_x(void* self_pointer, UINT x, UINT y, UINT z,
                                              UINT flags)
{
    (void)flags;
    list_dispatch(self_pointer, x, y, z);
}

/* Xbox command-list slot 62 (+0x1F0) CopyMemoryToMemoryX(dst, src, len, flags).
 * Both addresses are title CPU/GPU VAs here, so the copy is immediate. */
static void STDMETHODCALLTYPE list_copy_memory_x(void* self_pointer, UINT64 dst,
                                                 UINT64 src, UINT64 len, UINT32 flags)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    (void)flags;
    if (!wrap || !dst || !src || !len || len > (256ull << 20)) return;
    if (!range_readable((const void*)(uintptr_t)src, (size_t)len) ||
        !range_writable((void*)(uintptr_t)dst, (size_t)len)) {
        if (wrap->proxy)
            log_event(wrap->proxy, 62u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL,
                      "CopyMemoryToMemoryX skipped: dst=0x%llX src=0x%llX len=%llu is not "
                      "committed memory", (unsigned long long)dst,
                      (unsigned long long)src, (unsigned long long)len);
        return;
    }
    memmove((void*)(uintptr_t)dst, (const void*)(uintptr_t)src, (size_t)len);
}

static void STDMETHODCALLTYPE list_copy_buffer(void* self_pointer, void* dst,
                                               UINT64 dst_offset, void* src,
                                               UINT64 src_offset, UINT64 bytes)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* dst_wrap;
    struct devicex_wrap* src_wrap;
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 15u;
    dst_wrap = wrap_from_guest(dst);
    src_wrap = wrap_from_guest(src);
    if (dst_wrap) { list_mark_used(wrap, dst_wrap); wrap_mark_pending(wrap->proxy, dst_wrap); }
    if (src_wrap) { list_mark_used(wrap, src_wrap); wrap_mark_pending(wrap->proxy, src_wrap); }
    /* A placed-at-VA view starts at xmem_offset inside its backing resource. */
    if (dst_wrap) dst_offset += dst_wrap->res.xmem_offset;
    if (src_wrap) src_offset += src_wrap->res.xmem_offset;
    {
        static volatile LONG cb_log = 0;
        if (InterlockedIncrement(&cb_log) <= 15 && wrap->proxy) {
            log_event(wrap->proxy, 15u * 8u, S_OK, NULL, NULL,
                      "list.copy_buf #%ld: dst=%p+0x%llx src=%p+0x%llx bytes=0x%llx",
                      (long)cb_log, dst, (unsigned long long)dst_offset,
                      src, (unsigned long long)src_offset, (unsigned long long)bytes);
        }
    }
    ((void (STDMETHODCALLTYPE*)(void*, void*, UINT64, void*, UINT64, UINT64))
         (*(void***)wrap->real)[15])(wrap->real, unwrap_arg(dst), dst_offset,
                                     unwrap_arg(src), src_offset, bytes);
}

/* The title wrote into a tracked shadow with GPU work (CopyTextureRegion /
 * CopyResource).  Suppress CPU uploads for it until the guest bytes change. */
static void note_shadow_gpu_write(struct devicex_wrap* dst_wrap)
{
    struct devicex_proxy* self;
    if (!dst_wrap) return;
    self = dst_wrap->proxy;
    if (!self || !cpu_upload_on(self) || !dst_wrap->shadow_tracked || !dst_wrap->shadow_real)
        return;
    if (SUCCEEDED(devicex_cpuup_note_gpu_write(dst_wrap->shadow_real)))
        InterlockedIncrement(&self->cpu_upload_gpu_writes);
}

static void STDMETHODCALLTYPE list_copy_texture(void* self_pointer,
                                                const devicex_copy_location* dst,
                                                UINT dst_x, UINT dst_y, UINT dst_z,
                                                const devicex_copy_location* src,
                                                const void* box)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    devicex_copy_location dst_copy;
    devicex_copy_location src_copy;
    struct devicex_wrap* dst_wrap = NULL;
    struct devicex_wrap* src_wrap = NULL;
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 16u;
    if (!dst || !src) return;
    if (!range_readable(dst, sizeof(dst_copy)) || !range_readable(src, sizeof(src_copy))) return;
    {
        static volatile LONG ct_log = 0;
        if (InterlockedIncrement(&ct_log) <= 15 && wrap->proxy) {
            log_event(wrap->proxy, 16u * 8u, S_OK, NULL, NULL,
                      "list.copy_tex #%ld: dst=%p(t=%u) src=%p(t=%u) xyz=(%u,%u,%u)",
                      (long)ct_log, dst->p_resource, dst->type, src->p_resource, src->type,
                      dst_x, dst_y, dst_z);
        }
    }
    dst_copy = *dst;
    src_copy = *src;
    dst_wrap = wrap_from_guest(dst_copy.p_resource);
    src_wrap = wrap_from_guest(src_copy.p_resource);
    note_shadow_gpu_write(dst_wrap);
    if (dst_wrap) { list_mark_used(wrap, dst_wrap); wrap_mark_pending(wrap->proxy, dst_wrap); }
    if (src_wrap) { list_mark_used(wrap, src_wrap); wrap_mark_pending(wrap->proxy, src_wrap); }
    if (dst_wrap && dst_wrap->res.xmem_offset) {
        if (dst_copy.type != 0u) {
            refuse(wrap->proxy, 16u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                   "CopyTextureRegion refused: a subresource-index copy on a placed-at-VA view "
                   "cannot be offset-adjusted");
            return;
        }
        {
            uint64_t offset = 0;
            memcpy(&offset, dst_copy.rest, 8);
            offset += dst_wrap->res.xmem_offset;
            memcpy(dst_copy.rest, &offset, 8);
        }
    }
    if (src_wrap && src_wrap->res.xmem_offset) {
        if (src_copy.type != 0u) {
            refuse(wrap->proxy, 16u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                   "CopyTextureRegion refused: a subresource-index copy on a placed-at-VA view "
                   "cannot be offset-adjusted");
            return;
        }
        {
            uint64_t offset = 0;
            memcpy(&offset, src_copy.rest, 8);
            offset += src_wrap->res.xmem_offset;
            memcpy(src_copy.rest, &offset, 8);
        }
    }
    dst_copy.p_resource = unwrap_arg(dst_copy.p_resource);
    src_copy.p_resource = unwrap_arg(src_copy.p_resource);
    ((void (STDMETHODCALLTYPE*)(void*, const void*, UINT, UINT, UINT, const void*,
                                const void*))(*(void***)wrap->real)[16])(
        wrap->real, &dst_copy, dst_x, dst_y, dst_z, &src_copy, box);
}

static void STDMETHODCALLTYPE list_copy_resource(void* self_pointer, void* dst, void* src)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* dst_wrap = wrap_from_guest(dst);
    struct devicex_wrap* src_wrap = wrap_from_guest(src);
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 17u;
    {
        static volatile LONG cr_log = 0;
        if (InterlockedIncrement(&cr_log) <= 15 && wrap->proxy) {
            log_event(wrap->proxy, 17u * 8u, S_OK, NULL, NULL,
                      "list.copy_res #%ld: dst=%p src=%p", (long)cr_log, dst, src);
        }
    }
    note_shadow_gpu_write(dst_wrap);
    if (dst_wrap) { list_mark_used(wrap, dst_wrap); wrap_mark_pending(wrap->proxy, dst_wrap); }
    if (src_wrap) { list_mark_used(wrap, src_wrap); wrap_mark_pending(wrap->proxy, src_wrap); }
    if ((dst_wrap && dst_wrap->res.xmem_offset) || (src_wrap && src_wrap->res.xmem_offset)) {
        refuse(wrap->proxy, 17u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
               "CopyResource refused: a placed-at-VA view starts inside its backing resource; "
               "use CopyBufferRegion with explicit offsets");
        return;
    }
    ((void (STDMETHODCALLTYPE*)(void*, void*, void*))(*(void***)wrap->real)[17])(
        wrap->real, unwrap_arg(dst), unwrap_arg(src));
}

static void STDMETHODCALLTYPE list_set_pso(void* self_pointer, void* pso)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    uint32_t kind = 0u;
    void* real_pso;
    if (!wrap || !wrap->real) return;
    real_pso = lazy_pso_resolve_ex(pso, &kind);
    wrap->bound_pso_guest = pso;
    wrap->bound_pso_kind = kind;
    wrap->bound_pso_valid = (real_pso != NULL);
    wrap->bound_pso_real = real_pso;
    lazy_pso_rect_layout(pso, &wrap->rect_layout);
    wrap->bound_boot_fetch = lazy_pso_boot_fetch(pso);
    if (env_flag("DEVICEX_TRACE_LIST_STATE") && wrap->proxy)
        log_event(wrap->proxy, 25u * 8u, S_OK, NULL, NULL,
                  "list.rec: list=%p op=%u guest=%p real=%p kind=%u",
                  wrap->real, 25u, pso, real_pso, kind);
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 25u;
    /* a pipeline still building (async, out of budget) resolves to NULL: the
     * real SetPipelineState(NULL) crashes D3D12; draws are skipped meanwhile */
    if (real_pso) ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[25])(
        wrap->real, real_pso);
}

/* Resource barriers: unwrap pResource and, for a resource placed at a guest VA,
 * substitute the state the PC backing resource is really in. */
static void STDMETHODCALLTYPE list_barrier(void* self_pointer, UINT count,
                                           const devicex_barrier* barriers)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    devicex_barrier local[8];
    devicex_barrier* copy = local;
    UINT i;
    if (!wrap || !wrap->real) return;
    if (count == 0) return;
    if (!barriers || !range_readable(barriers, (size_t)count * sizeof(devicex_barrier))) {
        return;
    }
    if (count > 8) {
        copy = (devicex_barrier*)calloc(count, sizeof(devicex_barrier));
        if (!copy) return;
    }
    memcpy(copy, barriers, (size_t)count * sizeof(devicex_barrier));
    for (i = 0; i < count; i++) {
        struct devicex_wrap* resource = wrap_from_guest(copy[i].p_resource);
        copy[i].p_resource = unwrap_arg(copy[i].p_resource);
        if (!resource) continue;
        list_mark_used(wrap, resource);
        wrap_mark_pending(self, resource);
        if (copy[i].type == DX_BARRIER_TRANSITION) {
            uint32_t subresource = (uint32_t)copy[i].u0;
            uint32_t before = (uint32_t)(copy[i].u0 >> 32);
            uint32_t after = (uint32_t)copy[i].u1;
            if (resource->res.state_known && subresource == 0xFFFFFFFFu) {
                uint32_t tracked = resource->res.pc_state;
                if (before != tracked) {
                    if (self) InterlockedIncrement(&self->barriers_translated);
                }
                copy[i].u0 = ((uint64_t)tracked << 32) | subresource;
                resource_note_state(resource, after);
            } else {
                resource_note_state(resource, after);
            }
        }
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))(*(void***)wrap->real)[26])(
        wrap->real, count, copy);
    if (copy != local) free(copy);
}

static void STDMETHODCALLTYPE list_execute_bundle(void* self_pointer, void* bundle)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* bundle_wrap = wrap_from_guest(bundle);
    static volatile LONG eb_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&eb_log) <= 10 && wrap->proxy)
        log_event(wrap->proxy, 27u * 8u, S_OK, NULL, NULL, "list.exec_bundle #%ld: %p", (long)eb_log, bundle);
    if (bundle_wrap) {
        uint32_t i;
        for (i = 0; i < bundle_wrap->used_count; i++) {
            list_mark_used(wrap, bundle_wrap->used[i]);
            wrap_mark_pending(wrap->proxy, bundle_wrap->used[i]);
        }
    }
    ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[27])(
        wrap->real, unwrap_arg(bundle));
}

/* Xbox 28 BeginQuery -> PC 52, Xbox 29 EndQuery -> PC 53,
 * Xbox 30 ResolveQueryData -> PC 54, Xbox 31 SetPredication -> PC 55. */
static void STDMETHODCALLTYPE list_begin_query(void* self_pointer, void* heap,
                                               UINT type, UINT index)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG bq_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&bq_log) <= 10 && wrap->proxy)
        log_event(wrap->proxy, 28u * 8u, S_OK, NULL, NULL, "list.begin_query #%ld: heap=%p type=%u idx=%u", (long)bq_log, heap, type, index);
    ((void (STDMETHODCALLTYPE*)(void*, void*, UINT, UINT))
         (*(void***)wrap->real)[list_pc_slot(28)])(wrap->real, unwrap_arg(heap), type, index);
}

static void STDMETHODCALLTYPE list_end_query(void* self_pointer, void* heap,
                                             UINT type, UINT index)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG eq_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&eq_log) <= 10 && wrap->proxy)
        log_event(wrap->proxy, 29u * 8u, S_OK, NULL, NULL, "list.end_query #%ld: heap=%p type=%u idx=%u", (long)eq_log, heap, type, index);
    ((void (STDMETHODCALLTYPE*)(void*, void*, UINT, UINT))
         (*(void***)wrap->real)[list_pc_slot(29)])(wrap->real, unwrap_arg(heap), type, index);
}

static void STDMETHODCALLTYPE list_resolve_query(void* self_pointer, void* heap,
                                                 UINT type, UINT start, UINT count,
                                                 void* dst, UINT64 dst_offset)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* dst_wrap = wrap_from_guest(dst);
    static volatile LONG rq_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&rq_log) <= 10 && wrap->proxy)
        log_event(wrap->proxy, 30u * 8u, S_OK, NULL, NULL, "list.resolve_query #%ld: heap=%p type=%u start=%u cnt=%u dst=%p+0x%llx", (long)rq_log, heap, type, start, count, dst, (unsigned long long)dst_offset);
    if (dst_wrap) { list_mark_used(wrap, dst_wrap); wrap_mark_pending(wrap->proxy, dst_wrap); }
    ((void (STDMETHODCALLTYPE*)(void*, void*, UINT, UINT, UINT, void*, UINT64))
         (*(void***)wrap->real)[list_pc_slot(30)])(wrap->real, unwrap_arg(heap), type,
                                                   start, count, unwrap_arg(dst), dst_offset);
}

static void STDMETHODCALLTYPE list_set_predication(void* self_pointer, void* buffer,
                                                   UINT64 value, int predication)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* buffer_wrap = wrap_from_guest(buffer);
    if (!wrap || !wrap->real) return;
    if (buffer_wrap) { list_mark_used(wrap, buffer_wrap); wrap_mark_pending(wrap->proxy, buffer_wrap); }
    ((void (STDMETHODCALLTYPE*)(void*, void*, UINT64, int))
         (*(void***)wrap->real)[list_pc_slot(31)])(wrap->real, unwrap_arg(buffer), value,
                                                   predication);
}

/* Xbox 32 SetDescriptorHeaps -> PC 28. */
static void STDMETHODCALLTYPE list_set_heaps(void* self_pointer, UINT count,
                                             void* const* heaps)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    const void** unwrapped;
    UINT i;
    if (!wrap || !wrap->real) return;
    if (count == 0 || !heaps) {
        ((void (STDMETHODCALLTYPE*)(void*, UINT, const void* const*))
             (*(void***)wrap->real)[list_pc_slot(32)])(wrap->real, count,
                                                       (const void* const*)heaps);
        return;
    }
    unwrapped = (const void**)calloc(count, sizeof(void*));
    if (!unwrapped) return;
    for (i = 0; i < count; i++) unwrapped[i] = unwrap_arg(heaps[i]);
    wrap->guest_heap_count = (count <= 2u) ? count : 2u;
    for (i = 0; i < wrap->guest_heap_count; i++) wrap->guest_heaps[i] = unwrapped[i];
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void* const*))
         (*(void***)wrap->real)[list_pc_slot(32)])(wrap->real, count, unwrapped);
    free(unwrapped);
}

static void STDMETHODCALLTYPE list_set_compute_root_sig(void* self_pointer, void* sig)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return;
    wrap->compute_root_sig = sig;
    ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[list_pc_slot(33)])(
        wrap->real, sig);
}

static void STDMETHODCALLTYPE list_set_graphics_root_sig(void* self_pointer, void* sig)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return;
    if (wrap->gfx_root_sig != sig) wrap->gfx_srv0 = 0;
    wrap->gfx_root_sig = sig;
    ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[list_pc_slot(34)])(
        wrap->real, sig);
}

/* Bind the descriptor ranges of a table from the root signature the list has
 * bound, so the shadow slots get the right kind before they are decoded. */
static void bind_root_table(struct devicex_wrap* wrap, int graphics, UINT index,
                            uint64_t console_gpu)
{
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    void* root_sig = graphics ? wrap->gfx_root_sig : wrap->compute_root_sig;
    unsigned char* blob;
    uint32_t size = 0;
    if (!self || !desc_shadow_on(self) || !root_sig) return;
    blob = (unsigned char*)malloc(DEVICEX_ROOT_BLOB_LIMIT);
    if (!blob) return;
    if (root_blob_copy(self, root_sig, blob, &size) && size) {
        if (FAILED(devicex_xdesc_bind_table(blob, size, index, console_gpu))) {
            /* The slots stay undecoded (null views): fail closed. */
            InterlockedIncrement(&self->desc_traced);
        }
    }
    free(blob);
}

/* Root descriptor tables (Xbox 35/36 -> PC 31/32): handles only, no objects. */
static void STDMETHODCALLTYPE list_root_table(void* self_pointer, UINT index,
                                              devicex_gpu_handle handle)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    devicex_gpu_handle native = handle;
    if (!wrap || !wrap->real) return;
    if (index < 8u) wrap->last_cs_rt[index] = (uint64_t)handle.ptr;
    if (index < 8u) wrap->last_gfx_rt[index] = (uint64_t)handle.ptr;
    if (index == 0u) {
        wrap->last_gfx_rt0 = (uint64_t)handle.ptr;
    } else if (index == 1u) {
        wrap->last_gfx_rt1 = (uint64_t)handle.ptr;
    }
    if (self && desc_shadow_on(self)) {
        uint64_t ng = 0;
        int mapped = devicex_xdesc_native_gpu((uint64_t)handle.ptr, &ng);
        bind_root_table(wrap, 0, index, (uint64_t)handle.ptr);
        if (!mapped && handle.ptr) return; /* never pass unmapped Xbox GPU VA as PC descriptor handle */
        if (mapped) native.ptr = ng;
    }
    /* In logical-HLSL mode, devicex_logical_bind owns the PC root signature and
     * descriptor heaps at dispatch time; forwarding Xbox root tables to wrap->real
     * risks 0x887A0001 (invalid handle / root-sig mismatch / >1M heap index). */
    if ((self && (self->flags & DEVICEX_FLAG_LOGICAL_HLSL)) ||
        !wrap->compute_root_sig || wrap->guest_heap_count == 0) {
        return;
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, devicex_gpu_handle))
         (*(void***)wrap->real)[list_pc_slot(35)])(wrap->real, index, native);
}

static void STDMETHODCALLTYPE list_root_table_graphics(void* self_pointer, UINT index,
                                                       devicex_gpu_handle handle)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    devicex_gpu_handle native = handle;
    static volatile LONG rt_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&rt_log) <= 12 && self) {
        uint32_t w[8] = {0};
        if (handle.ptr && range_readable((const void*)(uintptr_t)handle.ptr, 32)) {
            memcpy(w, (const void*)(uintptr_t)handle.ptr, 32);
        }
        log_event(self, 36u * 8u, S_OK, NULL, NULL,
                  "list.root_table_gfx #%ld: idx=%u gpu=0x%llx w=[%08x %08x %08x %08x %08x %08x %08x %08x]",
                  (long)rt_log, index, (unsigned long long)handle.ptr,
                  w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]);
    }
    if (index < 8u) wrap->last_cs_rt[index] = (uint64_t)handle.ptr;
    if (index < 8u) wrap->last_gfx_rt[index] = (uint64_t)handle.ptr;
    if (index == 0u) {
        wrap->last_gfx_rt0 = (uint64_t)handle.ptr;
    } else if (index == 1u) {
        wrap->last_gfx_rt1 = (uint64_t)handle.ptr;
    }
    if (self && desc_shadow_on(self)) {
        uint64_t ng = 0;
        int mapped = devicex_xdesc_native_gpu((uint64_t)handle.ptr, &ng);
        bind_root_table(wrap, 1, index, (uint64_t)handle.ptr);
        if (!mapped && handle.ptr) return; /* never pass unmapped Xbox GPU VA as PC descriptor handle */
        if (mapped) native.ptr = ng;
    }
    /* In logical-HLSL mode, devicex_logical_bind owns the PC root signature and
     * descriptor heaps at draw time; forwarding Xbox root tables to wrap->real
     * risks 0x887A0001 (invalid handle / root-sig mismatch / >1M heap index). */
    if ((self && (self->flags & DEVICEX_FLAG_LOGICAL_HLSL)) ||
        !wrap->gfx_root_sig || wrap->guest_heap_count == 0) {
        return;
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, devicex_gpu_handle))
         (*(void***)wrap->real)[list_pc_slot(36)])(wrap->real, index, native);
}

/* Root CBV / SRV / UAV: translate a guest GPU VA to the PC VA of the backing
 * allocation (Xbox 41-46 -> PC 37-42). */
static void list_root_va(struct devicex_wrap* wrap, uint32_t guest_slot, UINT index,
                         uint64_t va)
{
    struct devicex_wrap* resource = NULL;
    uint64_t pc_va;
    if (!wrap || !wrap->real) return;
    pc_va = translate_va(wrap->proxy, va, &resource);
    if (resource) {
        list_mark_used(wrap, resource);
        wrap_mark_pending(wrap->proxy, resource);
    }
    if (!pc_va && va) return; /* never pass unmapped Xbox VA to PC GPU */
    ((void (STDMETHODCALLTYPE*)(void*, UINT, uint64_t))
         (*(void***)wrap->real)[list_pc_slot(guest_slot)])(wrap->real, index, pc_va);
}

static void STDMETHODCALLTYPE list_root_cbv(void* self_pointer, UINT index, uint64_t va)
{
    list_root_va((struct devicex_wrap*)self_pointer, 41, index, va);
}

static void STDMETHODCALLTYPE list_root_cbv_graphics(void* self_pointer, UINT index,
                                                     uint64_t va)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG cbv_log = 0;
    if (wrap && wrap->proxy && InterlockedIncrement(&cbv_log) <= 12) {
        log_event(wrap->proxy, 42u * 8u, S_OK, NULL, NULL,
                  "list.root_cbv_gfx #%ld: idx=%u va=0x%llx",
                  (long)cbv_log, index, (unsigned long long)va);
    }
    list_root_va(wrap, 42, index, va);
}

static void STDMETHODCALLTYPE list_root_srv(void* self_pointer, UINT index, uint64_t va)
{
    list_root_va((struct devicex_wrap*)self_pointer, 43, index, va);
}

static void STDMETHODCALLTYPE list_root_srv_graphics(void* self_pointer, UINT index,
                                                     uint64_t va)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG rsrv_log = 0;
    if (wrap && index == 0) {
        wrap->gfx_srv0 = va;
        if (wrap->proxy && InterlockedIncrement(&rsrv_log) <= 12)
            log_event(wrap->proxy, 44u * 8u, S_OK, NULL, NULL,
                      "list.root_srv_gfx: list=%p idx=%u va=0x%llx",
                      wrap->real, index, (unsigned long long)va);
    }
    list_root_va((struct devicex_wrap*)self_pointer, 44, index, va);
}

static void STDMETHODCALLTYPE list_root_uav(void* self_pointer, UINT index, uint64_t va)
{
    list_root_va((struct devicex_wrap*)self_pointer, 45, index, va);
}

static void STDMETHODCALLTYPE list_root_uav_graphics(void* self_pointer, UINT index,
                                                     uint64_t va)
{
    list_root_va((struct devicex_wrap*)self_pointer, 46, index, va);
}

/* Xbox 37/38 SetCompute/GraphicsRoot32BitConstant -> PC 33/34. */
static void STDMETHODCALLTYPE list_set_32bit_constant(void* self_pointer, UINT index,
                                                      UINT value, UINT offset)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return;
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT))
         (*(void***)wrap->real)[list_pc_slot(37)])(wrap->real, index, value, offset);
}

static void STDMETHODCALLTYPE list_set_32bit_constant_graphics(void* self_pointer,
                                                               UINT index, UINT value,
                                                               UINT offset)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG c32g_log = 0;
    if (!wrap || !wrap->real) return;
    if (wrap->proxy && env_flag("DEVICEX_LOGICAL_FETCH_PROBE") &&
        InterlockedIncrement(&c32g_log) <= 12) {
        log_event(wrap->proxy, 38u * 8u, S_OK, NULL, NULL,
                  "list.32c.gfx #%ld: index=%u value=0x%08x offset=%u",
                  (long)c32g_log, index, value, offset);
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT))
         (*(void***)wrap->real)[list_pc_slot(38)])(wrap->real, index, value, offset);
}

/* Xbox 39/40 SetCompute/GraphicsRoot32BitConstants -> PC 35/36. */
static void STDMETHODCALLTYPE list_set_32bit_constants(void* self_pointer, UINT index,
                                                       UINT count, const void* values,
                                                       UINT offset)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    if (!wrap || !wrap->real) return;
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*, UINT))
         (*(void***)wrap->real)[list_pc_slot(39)])(wrap->real, index, count, values, offset);
}

static void STDMETHODCALLTYPE list_set_32bit_constants_graphics(void* self_pointer,
                                                                UINT index, UINT count,
                                                                const void* values,
                                                                UINT offset)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG c32_log = 0;
    if (!wrap || !wrap->real) return;
    if (wrap->proxy && InterlockedIncrement(&c32_log) <= 12) {
        uint32_t v0 = (values && count > 0 && range_readable(values, 4)) ? *(const uint32_t*)values : 0u;
        log_event(wrap->proxy, 40u * 8u, S_OK, NULL, NULL,
                  "list.root_32c_gfx #%ld: idx=%u cnt=%u off=%u v0=0x%08x",
                  (long)c32_log, index, count, offset, v0);
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*, UINT))
         (*(void***)wrap->real)[list_pc_slot(40)])(wrap->real, index, count, values, offset);
}

static uint64_t ia_ring_upload(struct devicex_proxy* self, uint64_t guest_va, uint32_t size)
{
    uint64_t aligned, off, out_va = 0;
    if (!self || !self->real || !guest_va || !size || size > (8u * 1024u * 1024u)) return 0;
    if (!range_readable((const void*)(uintptr_t)guest_va, size)) return 0;
    AcquireSRWLockExclusive(&self->ia_ring_lock);
    if (!self->ia_ring_res) {
        uint32_t heap_props[5] = { 2u, 0u, 0u, 1u, 1u }; /* D3D12_HEAP_TYPE_UPLOAD */
        unsigned char rdesc[0x38];
        uint64_t cap = 128ull * 1024ull * 1024ull;
        uint32_t dim = 1u, h1 = 1u, sc1 = 1u, lay1 = 1u;
        uint16_t d1 = 1u, m1 = 1u;
        fn_committed real_committed = (fn_committed)self->real_vtable[SLOT_CREATE_COMMITTED];
        void* res = NULL;
        HRESULT hr;
        memset(rdesc, 0, sizeof(rdesc));
        memcpy(rdesc + 0x00u, &dim, 4);  /* Dimension = BUFFER */
        memcpy(rdesc + 0x10u, &cap, 8);  /* Width */
        memcpy(rdesc + 0x18u, &h1, 4);   /* Height = 1 */
        memcpy(rdesc + 0x1Cu, &d1, 2);   /* DepthOrArraySize = 1 */
        memcpy(rdesc + 0x1Eu, &m1, 2);   /* MipLevels = 1 */
        memcpy(rdesc + 0x24u, &sc1, 4);  /* SampleDesc.Count = 1 */
        memcpy(rdesc + 0x2Cu, &lay1, 4); /* Layout = ROW_MAJOR */
        hr = real_committed(self->real, heap_props, 0u, rdesc,
                            0x1u | 0x2u | 0x40u | 0x80u | 0x200u | 0x800u, /* GENERIC_READ */
                            NULL, &devicex_iid_ID3D12Resource_v, &res);
        if (SUCCEEDED(hr) && res) {
            void* mapped = NULL;
            uint64_t zero_range[2] = { 0, 0 };
            HRESULT mhr = ((HRESULT (STDMETHODCALLTYPE*)(void*, UINT, const void*, void**))
                           (*(void***)res)[8])(res, 0u, zero_range, &mapped);
            if (SUCCEEDED(mhr) && mapped) {
                UINT64 (*gpu_va_of)(void*) = (UINT64 (STDMETHODCALLTYPE*)(void*))(*(void***)res)[11];
                self->ia_ring_res = res;
                self->ia_ring_cpu = (unsigned char*)mapped;
                self->ia_ring_gpu_va = gpu_va_of(res);
                self->ia_ring_size = cap;
                self->ia_ring_off = 0;
            } else {
                ((fn_release)(*(void***)res)[2])(res);
            }
        }
    }
    if (self->ia_ring_cpu && self->ia_ring_size >= size) {
        aligned = ((uint64_t)size + 255ull) & ~255ull;
        if (self->ia_ring_off + aligned > self->ia_ring_size) self->ia_ring_off = 0;
        off = self->ia_ring_off;
        self->ia_ring_off += aligned;
        memcpy(self->ia_ring_cpu + off, (const void*)(uintptr_t)guest_va, size);
        out_va = self->ia_ring_gpu_va + off;
    }
    ReleaseSRWLockExclusive(&self->ia_ring_lock);
    return out_va;
}

/* Reserve ring space for a list-recorded VB/IB slice and queue the copy for
 * queue_execute.  The bytes are also copied now, so a list that is never
 * submitted through queue_execute still reads valid data.
 * DEVICEX_IA_COPY_AT_RECORD=1 restores the old record-time-only copy. */
static uint64_t ia_ring_upload_list(struct devicex_wrap* list, uint64_t guest_va, uint32_t size,
                                    const struct ia_defer_copy* range)
{
    struct devicex_proxy* self = list ? list->proxy : NULL;
    uint64_t va;
    static int at_record = -1;
    if (at_record < 0) at_record = getenv("DEVICEX_IA_COPY_AT_RECORD") ? 1 : 0;
    va = ia_ring_upload(self, guest_va, size);
    if (!va || at_record) return va;
    if (!grow_array((void**)&list->ia_defer, &list->ia_defer_cap,
                    list->ia_defer_count + 1u, sizeof(list->ia_defer[0])))
        return va;
    {
        struct ia_defer_copy* d = &list->ia_defer[list->ia_defer_count++];
        if (range) *d = *range; else memset(d, 0, sizeof *d);
        d->dst = self->ia_ring_cpu + (va - self->ia_ring_gpu_va);
        d->src_va = guest_va;
        d->size = size;
    }
    return va;
}

/* Submit time: refresh every reserved slice from current guest memory. */
static void ia_defer_flush(struct devicex_wrap* list)
{
    uint32_t i;
    if (!list || !list->ia_defer_count) return;
    for (i = 0; i < list->ia_defer_count; i++) {
        struct ia_defer_copy* d = &list->ia_defer[i];
        if (!range_readable((const void*)(uintptr_t)d->src_va, d->size)) {
            InterlockedIncrement(&g_ia_defer_unreadable);
            continue;
        }
        memcpy(d->dst, (const void*)(uintptr_t)d->src_va, d->size);
        InterlockedIncrement(&g_ia_defer_copies);
        if (d->isz && d->idx_count &&
            range_readable((const void*)(uintptr_t)d->ib_src, (size_t)d->idx_count * d->isz)) {
            uint32_t k, mn = 0xFFFFFFFFu, mx = 0u, v;
            for (k = 0; k < d->idx_count; k++) {
                v = d->isz == 2u ? ((const uint16_t*)(uintptr_t)d->ib_src)[k]
                                 : ((const uint32_t*)(uintptr_t)d->ib_src)[k];
                if (v == (d->isz == 2u ? 0xFFFFu : 0xFFFFFFFFu)) continue;
                if (v < mn) mn = v;
                if (v > mx) mx = v;
            }
            if (mn != 0xFFFFFFFFu &&
                ((int64_t)d->base_vtx + mn < d->start_v || (int64_t)d->base_vtx + mx + 1 > d->end_v)) {
                LONG n = InterlockedIncrement(&g_ia_defer_range_miss);
                if ((n <= 16 || (n & (n - 1)) == 0) && list->proxy)
                    log_event(list->proxy, 13u * 8u, S_FALSE, NULL, NULL,
                              "ia.defer.range_miss #%ld: reserved [%lld,%lld) now [%lld,%lld) idx=%u",
                              (long)n, (long long)d->start_v, (long long)d->end_v,
                              (long long)((int64_t)d->base_vtx + mn),
                              (long long)((int64_t)d->base_vtx + mx + 1), d->idx_count);
            }
        }
    }
}

static void STDMETHODCALLTYPE list_set_index_buffer(void* self_pointer,
                                                    const devicex_index_view* view)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    devicex_index_view copy;
    struct devicex_wrap* resource = NULL;
    uint64_t pc_va;
    if (!wrap || !wrap->real || !view) return;
    if (!range_readable(view, sizeof(copy))) return;
    copy = *view;
    wrap->ib_guest_va = copy.buffer_location;
    wrap->ib_size = copy.size_in_bytes;
    wrap->ib_fmt = copy.format;
    wrap->ib_deferred = 0;
    pc_va = translate_va(wrap->proxy, copy.buffer_location, &resource);
    if (resource && resource->shadow_buf_owned) {
        /* Shadow placed buffer is not registered in gdkhost_xmem_gpu_flush, so its
         * DEFAULT PC backing stays all-zero. Upload the live slice via ia_ring instead. */
        pc_va = 0;
        resource = NULL;
    }
    if (!pc_va && copy.buffer_location && copy.size_in_bytes) {
        if (copy.size_in_bytes > 65536u) {
            /* Defer large dynamic XMem IB upload to DrawIndexedInstanced so we only
             * copy the drawn index slice (~6 KB instead of 393 KB per bind). */
            wrap->ib_deferred = 1;
            wrap->ib_pc_va = 0;
            return;
        }
        pc_va = ia_ring_upload_list(wrap, copy.buffer_location, copy.size_in_bytes, NULL);
    }
    wrap->ib_pc_va = pc_va;
    if (resource) { list_mark_used(wrap, resource); wrap_mark_pending(wrap->proxy, resource); }
    if (pc_va) copy.buffer_location = pc_va;
    else if (copy.buffer_location) { copy.buffer_location = 0; copy.size_in_bytes = 0; }
    ((void (STDMETHODCALLTYPE*)(void*, const void*))
         (*(void***)wrap->real)[list_pc_slot(47)])(wrap->real, &copy);
}

static void STDMETHODCALLTYPE list_set_vertex_buffers(void* self_pointer, UINT start,
                                                      UINT count,
                                                      const devicex_vertex_view* views)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    devicex_vertex_view local[8];
    devicex_vertex_view* copy = local;
    UINT i;
    if (!wrap || !wrap->real) return;
    if (count && !views) return;
    if (count > 8) {
        copy = (devicex_vertex_view*)calloc(count, sizeof(*copy));
        if (!copy) return;
    }
    if (count && !range_readable(views, (size_t)count * sizeof(*copy))) {
        if (copy != local) free(copy);
        return;
    }
    if (count) memcpy(copy, views, (size_t)count * sizeof(*copy));
    if (start == 0u && count > 0u) {
        /* Guest slot-0 view, pre-translation (for the RECTLIST experiment). */
        wrap->vb0_guest_va = copy[0].buffer_location;
        wrap->vb0_guest_size = copy[0].size_in_bytes;
        wrap->vb0_guest_stride = copy[0].stride_in_bytes;
        wrap->vb0_deferred = 0;
    }
    for (i = 0; i < count; i++) {
        struct devicex_wrap* resource = NULL;
        uint64_t gva = copy[i].buffer_location;
        uint64_t pc_va = translate_va(wrap->proxy, gva, &resource);
        if (resource && resource->shadow_buf_owned) {
            /* Shadow placed buffer (e.g. 182 MB frame ring at 0x125300000) is not
             * flushed by gdkhost_xmem_gpu_flush; upload the live CPU vertex slice
             * via ia_ring_upload_list so non-RECTLIST draws (like Bink) see real vertices. */
            pc_va = 0;
            resource = NULL;
        }
        if (!pc_va && gva && copy[i].size_in_bytes) {
            if (start == 0u && i == 0u && count == 1u && copy[i].size_in_bytes > 65536u) {
                /* Defer large dynamic XMem VB0 upload to Draw* so we only copy
                 * the actually-drawn vertices (~12 KB instead of 1.18 MB per draw). */
                wrap->vb0_deferred = 1;
                wrap->vb0_pc_va = 0;
                wrap->vb0_real_va = 0;
                wrap->vb0_real_size = copy[0].size_in_bytes;
                wrap->vb0_real_stride = copy[0].stride_in_bytes;
                return;
            }
            pc_va = ia_ring_upload_list(wrap, gva, copy[i].size_in_bytes, NULL);
        }
        if (start == 0u && i == 0u) wrap->vb0_pc_va = pc_va;
        static volatile LONG vb_log = 0;
        if (wrap->proxy && InterlockedIncrement(&vb_log) <= 10) {
            log_event(wrap->proxy, 48u * 8u, S_OK, NULL, NULL,
                      "list.set_vb #%ld: slot=%u gva=0x%llx -> pc_va=0x%llx sz=%u stride=%u",
                      (long)vb_log, start + i, (unsigned long long)gva,
                      (unsigned long long)pc_va, copy[i].size_in_bytes, copy[i].stride_in_bytes);
        }
        if (resource) { list_mark_used(wrap, resource); wrap_mark_pending(wrap->proxy, resource); }
        if (pc_va) copy[i].buffer_location = pc_va;
        else if (copy[i].buffer_location) { copy[i].buffer_location = 0; copy[i].size_in_bytes = 0; }
    }
    if (start == 0u && count > 0u) {
        /* Post-translation slot-0 view (restored after an expanded draw). */
        wrap->vb0_real_va = copy[0].buffer_location;
        wrap->vb0_real_size = copy[0].size_in_bytes;
        wrap->vb0_real_stride = copy[0].stride_in_bytes;
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(48)])(wrap->real, start, count,
                                                   count ? copy : NULL);
    if (copy != local) free(copy);
}

static void STDMETHODCALLTYPE list_set_stream_output(void* self_pointer, UINT start,
                                                     UINT count,
                                                     const devicex_stream_view* views)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    devicex_stream_view local[4];
    devicex_stream_view* copy = local;
    UINT i;
    if (!wrap || !wrap->real) return;
    if (count && !views) return;
    if (count > 4) {
        copy = (devicex_stream_view*)calloc(count, sizeof(*copy));
        if (!copy) return;
    }
    if (count && !range_readable(views, (size_t)count * sizeof(*copy))) {
        if (copy != local) free(copy);
        return;
    }
    if (count) memcpy(copy, views, (size_t)count * sizeof(*copy));
    for (i = 0; i < count; i++) {
        struct devicex_wrap* resource = NULL;
        uint64_t pc_va = translate_va(wrap->proxy, copy[i].buffer_location, &resource);
        if (resource) { list_mark_used(wrap, resource); wrap_mark_pending(wrap->proxy, resource); }
        if (pc_va) copy[i].buffer_location = pc_va;
        else if (copy[i].buffer_location) { copy[i].buffer_location = 0; copy[i].size_in_bytes = 0; }
        resource = NULL;
        pc_va = translate_va(wrap->proxy, copy[i].filled_size_location, &resource);
        if (resource) { list_mark_used(wrap, resource); wrap_mark_pending(wrap->proxy, resource); }
        if (pc_va) copy[i].filled_size_location = pc_va;
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(49)])(wrap->real, start, count,
                                                   count ? copy : NULL);
    if (copy != local) free(copy);
}

/* Xbox 50 OMSetRenderTargets -> PC 46, Xbox 51 ClearDepthStencilView -> PC 47,
 * Xbox 52 ClearRenderTargetView -> PC 48: descriptor handles only. */
static void list_ensure_rtv_state(struct devicex_wrap* wrap, uint64_t rtv_handle)
{
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    struct devicex_wrap* res = NULL;
    uint32_t i;
    if (!self || !wrap->real || !rtv_handle) return;
    AcquireSRWLockShared(&self->rtv_map_lock);
    for (i = 0; i < self->rtv_map_count; i++) {
        if (self->rtv_map[i].handle == rtv_handle) {
            res = self->rtv_map[i].res;
            break;
        }
    }
    ReleaseSRWLockShared(&self->rtv_map_lock);
    if (res && res->real && res->res.pc_state != 0x4u) {
        struct {
            uint32_t type;
            uint32_t flags;
            void* resource;
            uint32_t subresource;
            uint32_t before;
            uint32_t after;
            uint32_t pad;
        } tb;
        memset(&tb, 0, sizeof tb);
        tb.type = 0u; /* D3D12_RESOURCE_BARRIER_TYPE_TRANSITION */
        tb.resource = res->real;
        tb.subresource = 0xFFFFFFFFu;
        tb.before = res->res.pc_state;
        tb.after = 0x4u; /* D3D12_RESOURCE_STATE_RENDER_TARGET */
        ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
             (*(void***)wrap->real)[26])(wrap->real, 1u, &tb);
        resource_note_state(res, 0x4u);
    }
}

static void list_ensure_dsv_state(struct devicex_wrap* wrap, uint64_t dsv_handle)
{
    struct devicex_proxy* self = wrap ? wrap->proxy : NULL;
    struct devicex_wrap* res = NULL;
    uint32_t i;
    if (!self || !wrap->real || !dsv_handle) return;
    AcquireSRWLockShared(&self->dsv_map_lock);
    for (i = 0; i < self->dsv_map_count; i++) {
        if (self->dsv_map[i].handle == dsv_handle) {
            res = self->dsv_map[i].res;
            break;
        }
    }
    ReleaseSRWLockShared(&self->dsv_map_lock);
    if (res && res->real && res->res.pc_state != 0x10u && res->res.pc_state != 0x20u) {
        struct {
            uint32_t type, flags;
            void* resource;
            uint32_t subresource, before, after, pad;
        } tb;
        memset(&tb, 0, sizeof tb);
        tb.resource = res->real;
        tb.subresource = 0xFFFFFFFFu;
        tb.before = res->res.pc_state;
        tb.after = 0x10u; /* D3D12_RESOURCE_STATE_DEPTH_WRITE */
        ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
             (*(void***)wrap->real)[26])(wrap->real, 1u, &tb);
        resource_note_state(res, 0x10u);
    }
}

static void STDMETHODCALLTYPE list_om_set_rt(void* self_pointer, UINT count,
                                             const devicex_cpu_handle* rtvs, int single,
                                             const devicex_cpu_handle* dsv)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG omrt_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&omrt_log) <= 16 && wrap->proxy) {
        uint64_t r0 = (count > 0 && rtvs && range_readable(rtvs, sizeof(devicex_cpu_handle))) ? rtvs[0].ptr : 0ull;
        log_event(wrap->proxy, 50u * 8u, S_OK, NULL, NULL,
                  "list.om_set_rt #%ld: real=%p count=%u rtv0=0x%llx single=%d dsv=%p",
                  (long)omrt_log, wrap->real, count, (unsigned long long)r0, single, (const void*)dsv);
    }
    if (count > 0 && rtvs && range_readable(rtvs, sizeof(devicex_cpu_handle))) {
        wrap->last_gfx_rtv = rtvs[0].ptr;
        if (!single) {
            UINT i;
            for (i = 0; i < count && i < 8u; i++) {
                list_ensure_rtv_state(wrap, rtvs[i].ptr);
            }
        } else {
            list_ensure_rtv_state(wrap, rtvs[0].ptr);
        }
    } else {
        wrap->last_gfx_rtv = 0;
    }
    if (dsv && range_readable(dsv, sizeof(devicex_cpu_handle)) && dsv->ptr) {
        wrap->last_gfx_dsv = dsv->ptr;
        list_ensure_dsv_state(wrap, dsv->ptr);
    } else {
        wrap->last_gfx_dsv = 0;
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*, int, const void*))
         (*(void***)wrap->real)[list_pc_slot(50)])(wrap->real, count, rtvs, single, dsv);
}

static void STDMETHODCALLTYPE list_clear_dsv(void* self_pointer, devicex_cpu_handle dsv,
                                             UINT flags, float depth, UINT8 stencil,
                                             UINT rect_count, const void* rects)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG cdsv_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&cdsv_log) <= 10 && wrap->proxy)
        log_event(wrap->proxy, 51u * 8u, S_OK, NULL, NULL, "list.clear_dsv #%ld: dsv=0x%llx flags=0x%x", (long)cdsv_log, (unsigned long long)dsv.ptr, flags);
    list_ensure_dsv_state(wrap, dsv.ptr);
    ((void (STDMETHODCALLTYPE*)(void*, devicex_cpu_handle, UINT, float, UINT8, UINT,
                                const void*))(*(void***)wrap->real)[list_pc_slot(51)])(
        wrap->real, dsv, flags, depth, stencil, rect_count, rects);
}

static void STDMETHODCALLTYPE list_clear_rtv(void* self_pointer, devicex_cpu_handle rtv,
                                             const float color[4], UINT rect_count,
                                             const void* rects)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG clear_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&clear_log) <= 8 && wrap->proxy && color) {
        log_event(wrap->proxy, 52u * 8u, S_OK, NULL, NULL,
                  "list.clear_rtv #%ld: real=%p rtv=0x%llx rgba=(%.3f,%.3f,%.3f,%.3f) rects=%u",
                  (long)clear_log, wrap->real, (unsigned long long)rtv.ptr,
                  (double)color[0], (double)color[1], (double)color[2], (double)color[3],
                  rect_count);
    }
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 52u;
    if (getenv("DEVICEX_SKIP_CLEAR_RTV")) return;
    list_ensure_rtv_state(wrap, rtv.ptr);
    ((void (STDMETHODCALLTYPE*)(void*, devicex_cpu_handle, const float*, UINT,
                                const void*))(*(void***)wrap->real)[list_pc_slot(52)])(
        wrap->real, rtv, color, rect_count, rects);
}

static void STDMETHODCALLTYPE list_clear_uav_uint(void* self_pointer,
                                                  devicex_gpu_handle gpu_handle,
                                                  devicex_cpu_handle cpu_handle,
                                                  void* resource,
                                                  const uint32_t values[4],
                                                  UINT rect_count, const void* rects)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* res_wrap = wrap_from_guest(resource);
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 53u;
    if (wrap->proxy && desc_shadow_on(wrap->proxy) &&
        (devicex_xdesc_is_shadow((uint64_t)gpu_handle.ptr) ||
         devicex_xdesc_is_shadow((uint64_t)cpu_handle.ptr))) {
        static volatile LONG cu_skip = 0;
        if (InterlockedIncrement(&cu_skip) <= 12) {
            log_event(wrap->proxy, 53u * 8u, S_OK, NULL, NULL,
                      "list.clear_uav_uint #%ld: shadow handle gpu=0x%llx cpu=0x%llx res=%p -> skipped",
                      (long)cu_skip, (unsigned long long)gpu_handle.ptr,
                      (unsigned long long)cpu_handle.ptr, resource);
        }
        return;
    }
    if (res_wrap) { list_mark_used(wrap, res_wrap); wrap_mark_pending(wrap->proxy, res_wrap); }
    ((void (STDMETHODCALLTYPE*)(void*, devicex_gpu_handle, devicex_cpu_handle, void*,
                                const uint32_t*, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(53)])(wrap->real, gpu_handle, cpu_handle,
                                                   unwrap_arg(resource), values, rect_count,
                                                   rects);
}

static void STDMETHODCALLTYPE list_clear_uav_float(void* self_pointer,
                                                   devicex_gpu_handle gpu_handle,
                                                   devicex_cpu_handle cpu_handle,
                                                   void* resource,
                                                   const float values[4],
                                                   UINT rect_count, const void* rects)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* res_wrap = wrap_from_guest(resource);
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 53u;
    if (wrap->proxy && desc_shadow_on(wrap->proxy) &&
        (devicex_xdesc_is_shadow((uint64_t)gpu_handle.ptr) ||
         devicex_xdesc_is_shadow((uint64_t)cpu_handle.ptr))) {
        static volatile LONG cu_skip = 0;
        if (InterlockedIncrement(&cu_skip) <= 12) {
            log_event(wrap->proxy, 53u * 8u, S_OK, NULL, NULL,
                      "list.clear_uav_uint #%ld: shadow handle gpu=0x%llx cpu=0x%llx res=%p -> skipped",
                      (long)cu_skip, (unsigned long long)gpu_handle.ptr,
                      (unsigned long long)cpu_handle.ptr, resource);
        }
        return;
    }
    if (res_wrap) { list_mark_used(wrap, res_wrap); wrap_mark_pending(wrap->proxy, res_wrap); }
    ((void (STDMETHODCALLTYPE*)(void*, devicex_gpu_handle, devicex_cpu_handle, void*,
                                const float*, UINT, const void*))
         (*(void***)wrap->real)[list_pc_slot(54)])(wrap->real, gpu_handle, cpu_handle,
                                                   unwrap_arg(resource), values, rect_count,
                                                   rects);
}

static void STDMETHODCALLTYPE list_discard(void* self_pointer, void* resource,
                                           const void* region)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* res_wrap = wrap_from_guest(resource);
    if (!wrap || !wrap->real) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 55u;
    if (res_wrap) { list_mark_used(wrap, res_wrap); wrap_mark_pending(wrap->proxy, res_wrap); }
    ((void (STDMETHODCALLTYPE*)(void*, void*, const void*))
         (*(void***)wrap->real)[list_pc_slot(55)])(wrap->real, unwrap_arg(resource), region);
}

/* Xbox 61 ExecuteIndirect -> PC 59. */
static void STDMETHODCALLTYPE list_execute_indirect(void* self_pointer, void* signature,
                                                    UINT max_count, void* args,
                                                    UINT64 args_offset, void* count_buffer,
                                                    UINT64 count_offset)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct devicex_wrap* args_wrap = wrap_from_guest(args);
    struct devicex_wrap* count_wrap = wrap_from_guest(count_buffer);
    int did_prep = 0;
    if (!wrap || !wrap->real || !signature || !args) return;
    if (wrap->bound_pso_kind == 2u && getenv("DEVICEX_SKIP_DIAG_DRAW")) { diag_skip_note(wrap, __LINE__); return; }
    if (!wrap->bound_pso_valid) { InterlockedIncrement(&g_fs_invalid); return; }
    if (wrap->bound_pso_kind == 1u && getenv("DEVICEX_SKIP_LOGICAL_DRAW")) return;
    if (!wrap->bound_pso_valid) return;
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 59u;
    if (args_wrap) {
        list_mark_used(wrap, args_wrap);
        wrap_mark_pending(wrap->proxy, args_wrap);
        args_offset += args_wrap->res.xmem_offset;
        if (args_wrap->real && args_wrap->res.state_known &&
            (args_wrap->res.pc_state == 0x8u || args_wrap->res.pc_state == 0x400u)) {
            struct { uint32_t type, flags; void* resource; uint32_t subresource, before, after, pad; } tb;
            memset(&tb, 0, sizeof tb);
            tb.resource = args_wrap->real;
            tb.subresource = 0xFFFFFFFFu;
            tb.before = args_wrap->res.pc_state;
            tb.after = 0x200u; /* D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT */
            ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
                 (*(void***)wrap->real)[26])(wrap->real, 1u, &tb);
            resource_note_state(args_wrap, 0x200u);
        }
    }
    if (count_wrap) {
        list_mark_used(wrap, count_wrap);
        wrap_mark_pending(wrap->proxy, count_wrap);
        count_offset += count_wrap->res.xmem_offset;
        if (count_wrap->real && count_wrap->res.state_known &&
            (count_wrap->res.pc_state == 0x8u || count_wrap->res.pc_state == 0x400u)) {
            struct { uint32_t type, flags; void* resource; uint32_t subresource, before, after, pad; } tb;
            memset(&tb, 0, sizeof tb);
            tb.resource = count_wrap->real;
            tb.subresource = 0xFFFFFFFFu;
            tb.before = count_wrap->res.pc_state;
            tb.after = 0x200u; /* D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT */
            ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
                 (*(void***)wrap->real)[26])(wrap->real, 1u, &tb);
            resource_note_state(count_wrap, 0x200u);
        }
    }
    if (max_count > 65536u) max_count = 65536u;
    /* Refuse calls the runtime treats as fatal (device removed with
     * DXGI_ERROR_INVALID_CALL): non-resource args/count objects, or a command
     * signature with root arguments while a different root signature -- the
     * logical one for kind-1 PSOs -- is bound.  DEVICEX_EI_UNSAFE=1 disables. */
    if (!getenv("DEVICEX_EI_UNSAFE") && wrap->proxy) {
        uint32_t ci, mask = 0u;
        void* sig_rs = NULL;
        int known = 0;
        const char* why = NULL;
        AcquireSRWLockShared(&wrap->proxy->cmdsig_lock);
        for (ci = 0; ci < wrap->proxy->cmdsig_count; ci++) {
            if (wrap->proxy->cmdsig_map[ci].sig == unwrap_arg(signature) ||
                wrap->proxy->cmdsig_map[ci].sig == signature) {
                mask = wrap->proxy->cmdsig_map[ci].arg_mask;
                sig_rs = wrap->proxy->cmdsig_map[ci].root_sig;
                known = 1;
                break;
            }
        }
        ReleaseSRWLockShared(&wrap->proxy->cmdsig_lock);
        if (!args_wrap || !args_wrap->real) why = "args is not a resource wrapper";
        else if (count_buffer && (!count_wrap || !count_wrap->real)) why = "count is not a resource wrapper";
        else if (!known) why = "unknown command signature";
        else if (mask & 0x1E0u) {   /* CONSTANT / CBV / SRV / UAV root arguments */
            void* bound = (mask & 0x4u) ? wrap->compute_root_sig : wrap->gfx_root_sig;
            if (wrap->bound_pso_kind == 1u) why = "root-argument signature with a logical (kind 1) PSO";
            else if (bound != sig_rs) why = "root-argument signature created for another root signature";
        }
        if (why) {
            static volatile LONG ei_skip = 0;
            LONG n = InterlockedIncrement(&ei_skip);
            if (n <= 32 || (n & (n - 1)) == 0)
                log_event(wrap->proxy, 59u * 8u, S_FALSE, NULL, NULL,
                          "list.exec_indirect.skip #%ld: %s (sig=%p mask=0x%x sig_rs=%p gfx_rs=%p cs_rs=%p kind=%u args_wrap=%p)",
                          (long)n, why, signature, mask, sig_rs, wrap->gfx_root_sig,
                          wrap->compute_root_sig, wrap->bound_pso_kind, (void*)args_wrap);
            return;
        }
    }
#if defined(DEVICEX_HAVE_LOGICAL)
    if (args_wrap && args_wrap->real && (args_wrap->res.flags & 0x4u) && wrap->proxy && wrap->proxy->real) {
        uint32_t cs_stride = 0u, cs_kind = 0xFFFFFFFFu, ci;
        AcquireSRWLockShared(&wrap->proxy->cmdsig_lock);
        for (ci = 0; ci < wrap->proxy->cmdsig_count; ci++) {
            if (wrap->proxy->cmdsig_map[ci].sig == signature) {
                cs_stride = wrap->proxy->cmdsig_map[ci].stride;
                cs_kind = wrap->proxy->cmdsig_map[ci].arg0_type;
                break;
            }
        }
        ReleaseSRWLockShared(&wrap->proxy->cmdsig_lock);
        if (cs_stride >= 12u && cs_kind <= 2u) {
            if (devicex_logical_clamp_indirect(wrap->proxy->real, wrap->real, args_wrap->real,
                                               args_offset, cs_stride, max_count, cs_kind)) {
                if (wrap->bound_pso_real)
                    ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[25])(wrap->real, wrap->bound_pso_real);
                if (wrap->compute_root_sig)
                    ((void (STDMETHODCALLTYPE*)(void*, void*))(*(void***)wrap->real)[list_pc_slot(33)])(wrap->real, wrap->compute_root_sig);
            }
        }
    }
#endif
    {
        static volatile LONG ei_log = 0;
        if (InterlockedIncrement(&ei_log) <= 15 && wrap->proxy) {
            log_event(wrap->proxy, 59u * 8u, S_OK, NULL, NULL,
                      "list.exec_indirect #%ld: sig=%p max=%u args=%p+0x%llx cnt=%p+0x%llx pso_kind=%u",
                      (long)ei_log, signature, max_count, args, (unsigned long long)args_offset,
                      count_buffer, (unsigned long long)count_offset, wrap->bound_pso_kind);
        }
    }
    if (wrap->bound_pso_kind == 1u) {
        if (!list_prepare_exec(wrap, 1, 0u, 0u)) return;
        did_prep = 1;
    }
    ((void (STDMETHODCALLTYPE*)(void*, void*, UINT, void*, UINT64, void*, UINT64))
         (*(void***)wrap->real)[59])(wrap->real, unwrap_arg(signature), max_count,
                                     unwrap_arg(args), args_offset,
                                     unwrap_arg(count_buffer), count_offset);
    if (did_prep) list_restore_guest_state(wrap, 1);
}

/* Xbox bottom-of-pipe writes (slot 71 = 32-bit, slot 72 = 64-bit) and enhanced
 * barrier groups (slot 146). */
static void STDMETHODCALLTYPE list_write32(void* self_pointer, uint64_t address,
                                           uint32_t value, uint32_t flush, uint32_t flags)
{
    (void)self_pointer; (void)flush; (void)flags;
    if (address && range_writable((void*)(uintptr_t)address, 4)) {
        memcpy((void*)(uintptr_t)address, &value, 4);
    }
}

static void STDMETHODCALLTYPE list_write64(void* self_pointer, uint64_t address,
                                           uint64_t value, uint32_t flush, uint32_t flags)
{
    uint64_t out = value;
    (void)self_pointer; (void)flush;
    if (!address || !range_writable((void*)(uintptr_t)address, 8)) return;
    if (flags == 1u || flags == 2u) {
        LARGE_INTEGER qpc;
        QueryPerformanceCounter(&qpc);
        out = (uint64_t)qpc.QuadPart;
    }
    memcpy((void*)(uintptr_t)address, &out, 8);
}

/* Xbox slot 127 (+0x3F8) DispatchMesh(x, y, z) and slot 98 (+0x310) DispatchMeshX. */
static void STDMETHODCALLTYPE list_dispatch_mesh(void* self_pointer, UINT x, UINT y, UINT z)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    static volatile LONG dm_log = 0;
    if (!wrap || !wrap->real) return;
    if (InterlockedIncrement(&dm_log) <= 12 && wrap->proxy)
        log_event(wrap->proxy, 127u * 8u, S_OK, NULL, NULL,
                  "list.dispatch_mesh #%ld: %ux%ux%u pso_kind=%u valid=%u",
                  (long)dm_log, x, y, z, wrap->bound_pso_kind, wrap->bound_pso_valid);
    if (wrap->bound_pso_kind == 2u && getenv("DEVICEX_SKIP_DIAG_DRAW")) { diag_skip_note(wrap, __LINE__); return; }
    if (!wrap->bound_pso_valid) { InterlockedIncrement(&g_fs_invalid); return; }
    if (wrap->bound_pso_kind == 1u && getenv("DEVICEX_SKIP_LOGICAL_DRAW")) return;
    if (!wrap->bound_pso_valid) return;
    if (x > 65535u || y > 65535u || z > 65535u || !x || !y || !z) return;
    if (wrap->pc_slots > 80u) {
        if (!list_prepare_exec(wrap, 1, 0u, 0u)) return;
        ((void (STDMETHODCALLTYPE*)(void*, UINT, UINT, UINT))
             (*(void***)wrap->real)[80])(wrap->real, x, y, z);
        list_restore_guest_state(wrap, 1);
    }
}

static void STDMETHODCALLTYPE list_dispatch_mesh_x(void* self_pointer, UINT x,
                                                   UINT flags, uint64_t args, uint64_t payload)
{
    (void)flags; (void)args; (void)payload;
    list_dispatch_mesh(self_pointer, x, 1u, 1u);
}

static void STDMETHODCALLTYPE list_barrier_groups(void* self_pointer, uint32_t count,
                                                  const void* groups)
{
    struct devicex_wrap* wrap = (struct devicex_wrap*)self_pointer;
    struct {
        uint32_t type;
        uint32_t flags;
        void* resource;
        uint64_t pad1;
        uint64_t pad2;
    } uav_b;
    (void)groups;
    if (!wrap || !wrap->real || count == 0u) return;
    if (env_flag("DEVICEX_TRACE_LIST_STATE") && wrap->proxy &&
        groups && range_readable(groups, 16)) {
        uint32_t gh[4] = {0};
        memcpy(gh, groups, sizeof gh);
        log_event(wrap->proxy, 146u * 8u, S_OK, NULL, NULL,
                  "list.rec: list=%p op=%u groups=%u gh=[%08x %08x %08x %08x]",
                  wrap->real, 146u, count, gh[0], gh[1], gh[2], gh[3]);
    }
    if (wrap->rec_count < 64u) wrap->rec_slots[wrap->rec_count++] = 146u;
    memset(&uav_b, 0, sizeof uav_b);
    uav_b.type = 2u; /* D3D12_RESOURCE_BARRIER_TYPE_UAV, pResource=NULL */
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*))
         (*(void***)wrap->real)[26])(wrap->real, 1u, &uav_b);
}

static void wrap_install_list(struct devicex_wrap* wrap)
{
    struct devicex_proxy* self = wrap->proxy;
    uint32_t slot;
    if (!self) return;
    /* Guest slots 0..27 are the PC slots.  Install the handlers that need to
     * unwrap or translate; everything else keeps its forwarding thunk. */
    wrap->vtable[9] = (void*)list_close;
    wrap->vtable[10] = (void*)list_reset;
    wrap->vtable[12] = (void*)list_draw_instanced;
    wrap->vtable[13] = (void*)list_draw_indexed_instanced;
    wrap->vtable[14] = (void*)list_dispatch;
    wrap->vtable[15] = (void*)list_copy_buffer;
    wrap->vtable[16] = (void*)list_copy_texture;
    wrap->vtable[17] = (void*)list_copy_resource;
    wrap->vtable[20] = (void*)list_set_topology;
    wrap->vtable[21] = (void*)list_set_viewports;
    wrap->vtable[22] = (void*)list_set_scissor;
    wrap->vtable[25] = (void*)list_set_pso;
    wrap->vtable[26] = (void*)list_barrier;
    wrap->vtable[27] = (void*)list_execute_bundle;
    /* Xbox 28-31: query methods live at PC 52-55. */
    wrap->vtable[28] = (void*)list_begin_query;
    wrap->vtable[29] = (void*)list_end_query;
    wrap->vtable[30] = (void*)list_resolve_query;
    wrap->vtable[31] = (void*)list_set_predication;
    /* Xbox 32-55: PC 28-51.  Every one of these needs its own dispatcher
     * because the slot number changes. */
    wrap->vtable[32] = (void*)list_set_heaps;
    wrap->vtable[33] = (void*)list_set_compute_root_sig;
    wrap->vtable[34] = (void*)list_set_graphics_root_sig;
    wrap->vtable[35] = (void*)list_root_table;
    wrap->vtable[36] = (void*)list_root_table_graphics;
    wrap->vtable[37] = (void*)list_set_32bit_constant;
    wrap->vtable[38] = (void*)list_set_32bit_constant_graphics;
    wrap->vtable[39] = (void*)list_set_32bit_constants;
    wrap->vtable[40] = (void*)list_set_32bit_constants_graphics;
    wrap->vtable[41] = (void*)list_root_cbv;
    wrap->vtable[42] = (void*)list_root_cbv_graphics;
    wrap->vtable[43] = (void*)list_root_srv;
    wrap->vtable[44] = (void*)list_root_srv_graphics;
    wrap->vtable[45] = (void*)list_root_uav;
    wrap->vtable[46] = (void*)list_root_uav_graphics;
    wrap->vtable[47] = (void*)list_set_index_buffer;
    wrap->vtable[48] = (void*)list_set_vertex_buffers;
    wrap->vtable[49] = (void*)list_set_stream_output;
    wrap->vtable[50] = (void*)list_om_set_rt;
    wrap->vtable[51] = (void*)list_clear_dsv;
    wrap->vtable[52] = (void*)list_clear_rtv;
    /* Newer Scarlett SDK (0x20004 / target title) inserted 2 methods right after
     * slot 52 (ClearRenderTargetView), shifting slots >= 53 by +2!
     * Never forward Xbox slots 53-55 raw to PC ClearUAV/DiscardResource! */
    if (is_xbox(self)) {
        for (slot = 53; slot <= 55; slot++) {
            unsigned char* code = wrap->thunks + (size_t)slot * DEVICEX_THUNK_STRIDE;
            emit_stub(code, &wrap->infos[slot], (const void*)stub_refuse);
            wrap->vtable[slot] = code;
        }
    } else {
        wrap->vtable[53] = (void*)list_clear_uav_uint;
        wrap->vtable[54] = (void*)list_clear_uav_float;
        wrap->vtable[55] = (void*)list_discard;
    }
    /* Xbox 56-59 do NOT match PC ExecuteIndirect on newer Scarlett SDK (0x20004).
     * Never forward them raw to PC D3D12! */
    for (slot = 56; slot <= 59; slot++) {
        if (!is_probe(self) || is_xbox(self)) {
            unsigned char* code = wrap->thunks + (size_t)slot * DEVICEX_THUNK_STRIDE;
            emit_stub(code, &wrap->infos[slot], (const void*)stub_refuse);
            wrap->vtable[slot] = code;
        }
    }
    if (is_xbox(self)) {
        /* Xbox command-list slots 60+ do NOT match PC ID3D12GraphicsCommandList1..10
         * (e.g. Xbox slot 71 is WriteValue32 while PC slot 71 is BuildRaytracingAS).
         * Never forward slots 60..pc_slots-1 raw to PC D3D12!
         * Newer Scarlett SDK (0x20004 / target title) shifts slots >= 59 by +2:
         * 61=ExecuteIndirect, 71=WriteValue32, 72=WriteValue64,
         * 85=CopyTextureRegionX, 86=CopyResourceX, 139=ResetX,
         * 146=Barrier (enhanced barrier groups). */
        for (slot = 60; slot < wrap->total_slots; slot++) {
            unsigned char* code = wrap->thunks + (size_t)slot * DEVICEX_THUNK_STRIDE;
            emit_stub(code, &wrap->infos[slot], (const void*)stub_refuse);
            wrap->vtable[slot] = code;
        }
        if (wrap->total_slots > 61u) wrap->vtable[61] = (void*)list_execute_indirect;
        if (wrap->total_slots > 62u) wrap->vtable[62] = (void*)list_copy_memory_x;
        if (wrap->total_slots > 80u) wrap->vtable[80] = (void*)list_dispatch_x;
        if (wrap->total_slots > 71u) wrap->vtable[71] = (void*)list_write32;
        if (wrap->total_slots > 72u) wrap->vtable[72] = (void*)list_write64;
        /* Newer Scarlett SDK: DispatchMeshX = 100 (+0x320) and DispatchMesh =
         * 129 (+0x408).  The pre-0x20004 slots 98/127 stay installed as legacy
         * aliases so an older title still reaches the same handlers. */
        if (wrap->total_slots > 100u) wrap->vtable[100] = (void*)list_dispatch_mesh_x;
        if (wrap->total_slots > 129u) wrap->vtable[129] = (void*)list_dispatch_mesh;
        if (wrap->total_slots > 98u) wrap->vtable[98] = (void*)list_dispatch_mesh_x;
        if (wrap->total_slots > 127u) wrap->vtable[127] = (void*)list_dispatch_mesh;
        if (wrap->total_slots > 85u) wrap->vtable[85] = (void*)list_copy_texture;
        if (wrap->total_slots > 86u) wrap->vtable[86] = (void*)list_copy_resource;
        if (wrap->total_slots > 139u) wrap->vtable[139] = (void*)list_reset_x;
        if (wrap->total_slots > 142u && env_flag("DEVICEX_LOGICAL_FETCH_PROBE"))
            wrap->vtable[142] = (void*)list_probe_x470;
        if (wrap->total_slots > 146u) wrap->vtable[146] = (void*)list_barrier_groups;
        if (wrap->total_slots > 148u) wrap->vtable[148] = (void*)list_allocate_upload;
    }
}

/* Live proxies, so a handler can tell which argument is `this`.  The lock and
 * the table are declared near the top (the wrapper layer needs them). */

static void live_add(struct devicex_proxy* p)
{
    uint32_t i;
    AcquireSRWLockExclusive(&g_live_lock);
    for (i = 0; i < g_live_count; i++) {
        if (!g_live[i]) {
            g_live[i] = p;
            ReleaseSRWLockExclusive(&g_live_lock);
            return;
        }
    }
    if (grow_array((void**)&g_live, &g_live_capacity, g_live_count + 1u,
                   sizeof(g_live[0]))) {
        g_live[g_live_count++] = p;
    }
    ReleaseSRWLockExclusive(&g_live_lock);
}

static void live_remove(struct devicex_proxy* p)
{
    uint32_t i;
    AcquireSRWLockExclusive(&g_live_lock);
    for (i = 0; i < g_live_count; i++) if (g_live[i] == p) g_live[i] = NULL;
    ReleaseSRWLockExclusive(&g_live_lock);
}

static struct devicex_proxy* live_find(const void* p)
{
    uint32_t i;
    struct devicex_proxy* hit = NULL;
    if (!p) return NULL;
    AcquireSRWLockShared(&g_live_lock);
    for (i = 0; i < g_live_count; i++) {
        if (g_live[i] && (const void*)g_live[i] == p) { hit = g_live[i]; break; }
    }
    ReleaseSRWLockShared(&g_live_lock);
    return hit;
}

static int kind_from_iid(const GUID* riid)
{
    size_t i;
    if (!riid || !range_readable(riid, sizeof(GUID))) return -1;
    if (guid_equal(riid, &devicex_iid_ID3D12DescriptorHeap_v)) return KIND_HEAP;
    if (guid_equal(riid, &devicex_iid_ID3D12Resource_v) ||
        guid_equal(riid, &devicex_iid_ID3D12Resource1_v) ||
        guid_equal(riid, &devicex_iid_ID3D12Resource2_v)) return KIND_RESOURCE;
    if (guid_equal(riid, &devicex_iid_ID3D12CommandQueue_v)) return KIND_QUEUE;
    if (guid_equal(riid, &devicex_iid_ID3D12CommandAllocator_v)) return KIND_ALLOCATOR;
    if (guid_equal(riid, &devicex_iid_ID3D12Fence_v) ||
        guid_equal(riid, &devicex_iid_ID3D12Fence1_v)) return KIND_FENCE;
    if (guid_equal(riid, &devicex_iid_ID3D12PipelineState_v)) return KIND_PIPELINE;
    if (guid_equal(riid, &devicex_iid_ID3D12CommandList_v)) return KIND_LIST;
    for (i = 0; i < sizeof(devicex_list_levels) / sizeof(devicex_list_levels[0]); i++) {
        if (guid_equal(riid, &devicex_list_levels[i].iid)) return KIND_LIST;
    }
    return -1;
}

/* Replace a freshly created PC child with a devicex COM wrapper (Xbox-ABI
 * mode only: a PC caller keeps the plain PC object and its ABI). */
static void wrap_out(struct devicex_proxy* self, HRESULT hr, const GUID* riid,
                     void** out, uint32_t expected_kind)
{
    int kind;
    struct devicex_wrap* wrap;
    if (FAILED(hr) || !out || !range_readable(out, sizeof(void*)) || !*out) return;
    if (!is_xbox(self)) return;
    kind = kind_from_iid(riid);
    if (kind != (int)expected_kind) return;
    wrap = wrap_create(self, *out, (uint32_t)kind);
    if (!wrap) return;
    /* The wrapper owns its own reference; drop the caller's PC reference. */
    ((fn_release)(*(void***)*out)[2])(*out);
    *out = wrap;
}

/* ---- IUnknown ------------------------------------------------------------ */

/* ID3D12Device slot 37 GetDeviceRemovedReason.  The call is forwarded
 * unchanged; when it reports a loss the trace records it, because a
 * device-removed result is the single most useful event on EXE day. */
static HRESULT STDMETHODCALLTYPE proxy_device_removed_reason(void* self_pointer)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    HRESULT hr;
    if (!self || !self->real) return E_POINTER;
    hr = ((HRESULT (STDMETHODCALLTYPE*)(void*))
              (*(void***)self->real)[SLOT_GET_DEVICE_REMOVED_REASON])(self->real);
    if (hr != S_OK) {
        trace_device_removed(self, SLOT_GET_DEVICE_REMOVED_REASON * 8u,
                             hr, (uint64_t)(uintptr_t)DEVICEX_RETADDR(),
                             "GetDeviceRemovedReason");
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_qi(void* self_pointer, const IID* riid,
                                          void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    fn_qi real_qi;
    void* supported = NULL;
    HRESULT hr;

    if (!out) return E_POINTER;
    *out = NULL;
    if (!riid) return E_POINTER;

    /* DXGI facade: the console QIs the D3D12 device for IDXGIDevice1 and uses
     * the adapter's GetDesc / GetParent(IDXGIFactory1) / EnumOutputs.  Answer
     * with a facade over the genuine native adapter (fail closed on outputs
     * the facade does not support). */
    if (is_xbox(self) && dxgi_facade_on(self) && devicex_dxgi_is_device_iid(riid)) {
        void* facade = NULL;
        HRESULT fhr = devicex_dxgi_device1_create(self->real, self, &facade);
        if (SUCCEEDED(fhr) && facade) {
            InterlockedIncrement(&self->dxgi_facades);
            *out = facade;
            log_event(self, 0, S_OK, DEVICEX_RETADDR(), riid,
                      "[strict] T-DXGI-FACADE: QueryInterface(IDXGIDevice1) -> facade %p over "
                      "the native adapter", facade);
            return S_OK;
        }
        log_event(self, 0, fhr, DEVICEX_RETADDR(), riid,
                  "T-DXGI-FACADE: QueryInterface(IDXGIDevice1) failed (0x%08lX)",
                  (unsigned long)fhr);
        return fhr;
    }

    if (!is_device_family_iid(riid)) {
        devicex_log_entry entry;
        char line[512];
        memset(&entry, 0, sizeof(entry));
        entry.struct_size = sizeof(entry);
        entry.version = DEVICEX_LOG_VERSION;
        entry.hr = E_NOINTERFACE;
        guid_to_text(riid, entry.iid, sizeof(entry.iid));
        snprintf(entry.message, sizeof(entry.message),
                 "QueryInterface refused a non-device IID");
        snprintf(line, sizeof(line), "devicex: QueryInterface %s -> E_NOINTERFACE",
                 entry.iid);
        proxy_log(self, &entry, line);
        return E_NOINTERFACE;
    }

    real_qi = (fn_qi)self->real_vtable[0];
    hr = real_qi(self->real, riid, &supported);
    if (SUCCEEDED(hr) && supported) {
        /* Release the object QI actually returned: for some IIDs (IID_IUnknown
         * on the debug-layer device) that is an inner object with its own
         * vtable, not the device itself, so the device's Release is wrong. */
        fn_release release = (fn_release)(*(void***)supported)[2];
        release(supported);
        InterlockedIncrement(&self->refcount);
        *out = self;
        return S_OK;
    }

    {
        devicex_log_entry entry;
        char line[512];
        memset(&entry, 0, sizeof(entry));
        entry.struct_size = sizeof(entry);
        entry.version = DEVICEX_LOG_VERSION;
        entry.hr = E_NOINTERFACE;
        guid_to_text(riid, entry.iid, sizeof(entry.iid));
        snprintf(entry.message, sizeof(entry.message),
                 "QueryInterface: wrapped device rejected the IID");
        snprintf(line, sizeof(line), "devicex: QueryInterface %s -> %08lX",
                 entry.iid, (unsigned long)hr);
        proxy_log(self, &entry, line);
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE proxy_addref(void* self_pointer)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    return (ULONG)InterlockedIncrement(&self->refcount);
}

/* Forward declaration: the logical-HLSL binder is torn down from
 * proxy_release() and defined next to the PSO capture path. */
static void logical_binder_release(struct devicex_proxy* self);

static ULONG STDMETHODCALLTYPE proxy_release(void* self_pointer)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    LONG count;
    if (!self) return 0;
    count = InterlockedDecrement(&self->refcount);
    if (count == 0) {
        live_remove(self);
        wrap_detach_proxy(self);
        trace_emit(self, "proxy.destroy", 0,
                   "refusals=%ld translations=%ld psos=%ld presents=%ld misses=%ld",
                   (long)InterlockedCompareExchange(&self->refusals, 0, 0),
                   (long)InterlockedCompareExchange(&self->translations, 0, 0),
                   (long)InterlockedCompareExchange(&self->psos_captured, 0, 0),
                   (long)InterlockedCompareExchange(&self->presents, 0, 0),
                   (long)InterlockedCompareExchange(&self->pso_cache_misses, 0, 0));
        trace_close(self);
        /* Wrappers are gone (they untracked their shadows); release the
         * process-wide module state. */
        if (self->xdesc_ready) {
            devicex_xdesc_shutdown();
            self->xdesc_ready = 0;
        }
        if (cpu_upload_on(self)) devicex_cpuup_shutdown();
        {
            uint32_t pi;
            for (pi = 0; pi < 4096u; pi++) {
                if (!self->plt2_cache[pi].occupied) continue;
                if (self->plt2_cache[pi].real)
                    ((fn_release)(*(void***)self->plt2_cache[pi].real)[2])(self->plt2_cache[pi].real);
                free(self->plt2_cache[pi].linear_upload);
                self->plt2_cache[pi].occupied = 0;
            }
            self->plt2_count = 0;
        }
        if (self->ia_ring_res) {
            ((fn_release)(*(void***)self->ia_ring_res)[2])(self->ia_ring_res);
            self->ia_ring_res = NULL;
        }
        if (self->present_bridge && self->host.pxb_destroy) {
            self->host.pxb_destroy(self->present_bridge);
        }
        flip_events_free(self);
        /* The logical-HLSL binder holds a device reference and a private
         * upload queue; release it before the wrapped device. */
        logical_binder_release(self);
        if (self->real && self->real_vtable) {
            fn_release release = (fn_release)self->real_vtable[2];
            release(self->real);
        }
        if (self->thunk_mem) VirtualFree(self->thunk_mem, 0, MEM_RELEASE);
        if (self->stub_mem) VirtualFree(self->stub_mem, 0, MEM_RELEASE);
        free(self->stub_infos);
        free(self->layouts);
        free(self->logs);
        free(self->psos);
        {
            struct devicex_cache_block* block = self->cache_blocks;
            while (block) {
                struct devicex_cache_block* next = block->next;
                free(block);
                block = next;
            }
            self->cache_blocks = NULL;
            self->cache = NULL;
            self->cache_count = 0;
        }
#if defined(DEVICEX_HAVE_SHADER_CACHE)
        if (self->shader_cache_open) {
            sc_cache_close(&self->shader_cache);
            self->shader_cache_open = 0;
        }
#endif
        free(self->root_blobs);
        free(self->pending);
        free(self->vtable);
        free(self);
    }
    return (ULONG)count;
}

/* ---- +0x218 DeserializeComputePipelineStateX ----------------------------- */

/* A console compute pipeline state blob is
 *   +0x00 ID3D12RootSignature*
 *   +0x08 part records { const void* pData; UINT64 size; } (16 bytes each)
 * (SPEC section 6.1).  Rebuild the PC D3D12_COMPUTE_PIPELINE_STATE_DESC from
 * the root signature and the first PC-readable shader part, then run the normal
 * translated-DXIL resolve path.  A console-only part still fails closed. */
static HRESULT deserialize_compute_pso(struct devicex_proxy* self, const void* pState,
                                       const IID* riid, void** out, void* ret)
{
    unsigned char cd[0x38];
    void* root = NULL;
    const void* code = NULL;
    uint64_t code_size = 0;
    uint32_t i;
    if (!self || !pState || !is_xbox(self)) return S_FALSE;
    if (!range_readable(pState, 0x18)) return S_FALSE;
    memcpy(&root, pState, sizeof(root));
    for (i = 0u; i < 16u; i++) {
        const unsigned char* at =
            (const unsigned char*)pState + 0x08u + (size_t)i * 16u;
        const void* part = NULL;
        uint64_t part_size = 0;
        char parts[64];
        int pc_part;
        if (!range_readable(at, 16u)) break;
        memcpy(&part, at, sizeof(part));
        memcpy(&part_size, at + 8u, sizeof(part_size));
        if (!part || !part_size || part_size > (64ull << 20) ||
            !range_readable(part, (size_t)part_size))
            continue;
        pc_part = bytecode_has_pc_part(part, part_size, parts, sizeof(parts));
        if (pc_part || !code) {
            code = part;
            code_size = part_size;
            if (pc_part) break; /* a loadable shader part wins */
        }
    }
    if (!code || !root) {
        if (out && range_writable(out, sizeof(void*))) *out = NULL;
        return S_FALSE;   /* not the SPEC state shape: caller logs the refusal */
    }
    memset(cd, 0, sizeof(cd));
    memcpy(cd + 0x00u, &root, sizeof(void*));
    memcpy(cd + 0x08u, &code, sizeof(void*));
    memcpy(cd + 0x10u, &code_size, sizeof(uint64_t));
    return create_compute_pso_common(self, cd, riid, out, 0x218,
                                     DEVICEX_PSO_SOURCE_COMPUTE, ret);
}

static HRESULT STDMETHODCALLTYPE proxy_slot218(void* self_pointer,
                                               const void* desc_pointer,
                                               const IID* riid,
                                               void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    devicex_log_entry entry;
    char line[512];
    const unsigned char* desc = (const unsigned char*)desc_pointer;
    const GUID* guid = riid;

    if (!self) return E_POINTER;

    memset(&entry, 0, sizeof(entry));
    entry.struct_size = sizeof(entry);
    entry.version = DEVICEX_LOG_VERSION;
    entry.slot_offset = DEVICEX_CONSOLE_SLOT_OFFSET;
    entry.hr = E_NOTIMPL;
    caller_location(DEVICEX_RETADDR(), entry.module, sizeof(entry.module),
                    &entry.return_address, &entry.absolute_address);

    if (!out) {
        entry.hr = E_POINTER;
        snprintf(entry.message, sizeof(entry.message),
                 "+0x218: out pointer is NULL");
        snprintf(line, sizeof(line), "devicex: slot +0x218 %s", entry.message);
        proxy_log(self, &entry, line);
        return E_POINTER;
    }
    if (range_writable(out, sizeof(void*))) {
        *out = NULL;
        entry.validation |= DEVICEX_VALID_OUT_WRITABLE;
    } else {
        entry.hr = E_POINTER;
        snprintf(entry.message, sizeof(entry.message),
                 "+0x218: out pointer is not writable");
        snprintf(line, sizeof(line), "devicex: slot +0x218 %s", entry.message);
        proxy_log(self, &entry, line);
        return E_POINTER;
    }

    if (guid && range_readable(guid, sizeof(GUID))) {
        entry.validation |= DEVICEX_VALID_IID_READABLE;
        guid_to_text(guid, entry.iid, sizeof(entry.iid));
    } else {
        entry.hr = E_POINTER;
        snprintf(entry.message, sizeof(entry.message),
                 "+0x218: riid is NULL or unreadable");
        snprintf(line, sizeof(line), "devicex: slot +0x218 %s", entry.message);
        proxy_log(self, &entry, line);
        return E_POINTER;
    }

    if (desc && range_readable(desc, DEVICEX_DESC_MIN_SIZE)) {
        const void* blob;
        uint64_t blob_size;
        entry.validation |= DEVICEX_VALID_DESC_READABLE | DEVICEX_VALID_DESC_SIZE;
        memcpy(&blob, desc + 0x28, sizeof(blob));
        memcpy(&blob_size, desc + 0x30, sizeof(blob_size));
        entry.blob_size = blob_size;
        if (blob && blob_size) {
            size_t first = blob_size < sizeof(entry.blob_first_bytes)
                               ? (size_t)blob_size
                               : sizeof(entry.blob_first_bytes);
            if (range_readable(blob, first)) {
                memcpy(entry.blob_first_bytes, blob, first);
                entry.blob_first_bytes_len = (uint32_t)first;
                entry.validation |= DEVICEX_VALID_BLOB_READABLE;
                if (range_readable(blob, (size_t)(blob_size < DEVICEX_BLOB_HASH_LIMIT
                                                      ? blob_size
                                                      : DEVICEX_BLOB_HASH_LIMIT))) {
                    size_t hash_size = (size_t)(blob_size < DEVICEX_BLOB_HASH_LIMIT
                                                    ? blob_size
                                                    : DEVICEX_BLOB_HASH_LIMIT);
                    entry.blob_hash = fnv1a64(blob, hash_size);
                }
            }
        }
    } else {
        entry.hr = E_POINTER;
        snprintf(entry.message, sizeof(entry.message),
                 "+0x218: descriptor is NULL or unreadable");
        snprintf(line, sizeof(line), "devicex: slot +0x218 %s", entry.message);
        proxy_log(self, &entry, line);
        return E_POINTER;
    }

    if (guid_equal(guid, &devicex_iid_ID3D12PipelineState_v)) {
        HRESULT dhr = deserialize_compute_pso(self, desc_pointer, riid, out,
                                              DEVICEX_RETADDR());
        if (dhr == S_OK) {
            entry.hr = dhr;
            InterlockedIncrement(&self->translations);
            snprintf(entry.message, sizeof(entry.message),
                     "DeserializeComputePipelineStateX rebuilt a PC compute PSO");
            snprintf(line, sizeof(line),
                     "devicex: slot +0x218 compute PSO rebuilt via CreateComputePipelineState");
            proxy_log(self, &entry, line);
            return dhr;
        }
        if (dhr != S_FALSE) {
            entry.hr = dhr;
            snprintf(entry.message, sizeof(entry.message),
                     "DeserializeComputePipelineStateX refused (console-only slot +0x218, "
                     "IID_ID3D12PipelineState, blob %llu bytes)",
                     (unsigned long long)entry.blob_size);
            snprintf(line, sizeof(line),
                     "devicex: console-only slot +0x218 IID %s blob=%llu hash=%016llx -> 0x%08lX",
                     entry.iid, (unsigned long long)entry.blob_size,
                     (unsigned long long)entry.blob_hash, (unsigned long)dhr);
            proxy_log(self, &entry, line);
            return dhr;
        }
        /* S_FALSE: the state did not carry the SPEC root+part shape.  Fall
         * through to the documented console-only refusal so the count and log
         * remain the same as before. */
        entry.hr = E_NOTIMPL;
        InterlockedIncrement(&self->refusals);
        snprintf(entry.message, sizeof(entry.message),
                 "DeserializeComputePipelineStateX refused (console-only slot +0x218, "
                 "IID_ID3D12PipelineState, blob %llu bytes)",
                 (unsigned long long)entry.blob_size);
        snprintf(line, sizeof(line),
                 "devicex: console-only slot +0x218 IID %s blob=%llu hash=%016llx -> E_NOTIMPL",
                 entry.iid, (unsigned long long)entry.blob_size,
                 (unsigned long long)entry.blob_hash);
        proxy_log(self, &entry, line);
        return E_NOTIMPL;
    }

    /* On an Xbox caller, slot 67 is never the PC protected-session method. */
    if (!is_xbox(self) &&
        !(self->flags & DEVICEX_FLAG_REFUSE_ALL_SLOT_218) &&
        (guid_equal(guid, &devicex_iid_ID3D12ProtectedResourceSession_v) ||
         guid_equal(guid, &devicex_iid_ID3D12ProtectedResourceSession1_v)) &&
        self->real_slots > (DEVICEX_CONSOLE_SLOT_OFFSET / 8)) {
        fn_slot218 real_method =
            (fn_slot218)self->real_vtable[DEVICEX_CONSOLE_SLOT_OFFSET / 8];
        HRESULT hr = real_method(self->real, desc_pointer, riid, out);
        entry.hr = hr;
        snprintf(entry.message, sizeof(entry.message),
                 "+0x218 public PC CreateProtectedResourceSession1 forwarded, hr=0x%08lX",
                 (unsigned long)hr);
        snprintf(line, sizeof(line), "devicex: slot +0x218 %s", entry.message);
        proxy_log(self, &entry, line);
        return hr;
    }

    entry.hr = E_NOINTERFACE;
    InterlockedIncrement(&self->refusals);
    snprintf(entry.message, sizeof(entry.message),
             "+0x218: unknown IID %s refused", entry.iid);
    snprintf(line, sizeof(line), "devicex: slot +0x218 IID %s -> E_NOINTERFACE",
             entry.iid);
    proxy_log(self, &entry, line);
    return E_NOINTERFACE;
}

/* ---- resource desc policy ------------------------------------------------ */

#define RD_DIMENSION  0x00
#define RD_ALIGNMENT  0x08
#define RD_WIDTH      0x10
#define RD_HEIGHT     0x18
#define RD_DEPTH      0x1C
#define RD_MIPS       0x1E
#define RD_FORMAT     0x20
#define RD_LAYOUT     0x2C
#define RD_FLAGS      0x30
#define RD_PC_BYTES   0x34      /* bytes of D3D12_RESOURCE_DESC that carry data */
#define RD_PC_SIZE    0x38      /* sizeof(D3D12_RESOURCE_DESC) */
#define PC_RESOURCE_FLAGS 0x1FFu
#define HEAP_TYPE_DEFAULT 1u
#define HEAP_TYPE_UPLOAD 2u
#define HEAP_TYPE_READBACK 3u
#define HEAP_TYPE_CUSTOM 4u
#define CPU_PAGE_NOT_AVAILABLE 1u
#define CPU_PAGE_WRITE_BACK 2u
#define MEMORY_POOL_L0 0u
#define HEAP_TYPE_UNKNOWN 0xFFFFFFFFu
#define HEAP_PROPS_BYTES 0x18u      /* sizeof(D3D12_HEAP_PROPERTIES) on the console */
#define HEAP_PROPS_MIN_BYTES 0x14u  /* the fields that carry data */
#define ALLOC_INFO_BYTES 0x10u      /* sizeof(D3D12_RESOURCE_ALLOCATION_INFO) */
#define ALLOC_INFO1_BYTES 0x18u     /* sizeof(D3D12_RESOURCE_ALLOCATION_INFO1) */

typedef struct desc_fix {
    unsigned char pc[RD_PC_SIZE];
    uint32_t xbox_layout;
    uint32_t pc_layout;
    uint32_t ext34;
    uint64_t ext38;
    uint32_t heap_type;
    int changed;
    int probe_needed;
    char why[200];
} desc_fix;

static void why_append(desc_fix* fix, const char* text)
{
    size_t used = strlen(fix->why);
    if (used + 3 < sizeof(fix->why)) {
        snprintf(fix->why + used, sizeof(fix->why) - used, "%s%s", used ? "; " : "", text);
    }
}

/* Returns S_OK (unchanged PC desc), S_FALSE (copy changed; fix->probe_needed
 * tells the tier) or E_NOTIMPL / E_POINTER (refused; fix->why says why).
 * heap_props may be NULL (heap type then comes from heap_type_hint). */
static HRESULT fix_resource_desc(const void* desc, uint32_t heap_type, int read_ext,
                                 desc_fix* fix)
{
    uint32_t dimension, layout, flags, pc_flags;
    uint64_t alignment;
    memset(fix, 0, sizeof(*fix));
    fix->heap_type = heap_type;
    if (!desc || !range_readable(desc, RD_PC_BYTES)) {
        why_append(fix, "desc NULL or unreadable");
        return E_POINTER;
    }
    memcpy(fix->pc, desc, RD_PC_BYTES);
    if (read_ext && range_readable((const unsigned char*)desc + RD_PC_BYTES, 12)) {
        memcpy(&fix->ext34, (const unsigned char*)desc + 0x34, 4);
        memcpy(&fix->ext38, (const unsigned char*)desc + 0x38, 8);
    }
    memcpy(&dimension, fix->pc + RD_DIMENSION, 4);
    memcpy(&alignment, fix->pc + RD_ALIGNMENT, 8);
    memcpy(&layout, fix->pc + RD_LAYOUT, 4);
    memcpy(&flags, fix->pc + RD_FLAGS, 4);
    fix->xbox_layout = layout;
    fix->pc_layout = layout;

    if (layout > 3u) {
        if (layout < 0x100u || layout > 0x1FFu) {
            char t[96];
            snprintf(t, sizeof(t), "layout 0x%X is neither PC (0..3) nor Xbox (0x100..0x1FF)", layout);
            why_append(fix, t);
            return E_NOTIMPL;
        }
        if (dimension == 1u) {                      /* buffer */
            fix->pc_layout = 1u;                    /* ROW_MAJOR, T-LAYOUT-XBOX-BUFFER */
            why_append(fix, "T-LAYOUT-XBOX-BUFFER");
        } else if (dimension >= 2u && dimension <= 4u) {
            fix->pc_layout = 0u;                    /* UNKNOWN */
            if (heap_type == HEAP_TYPE_DEFAULT) {
                why_append(fix, "T-LAYOUT-XBOX-TEXTURE-GPU");
            } else {
                fix->probe_needed = 1;
                why_append(fix, "T-LAYOUT-XBOX-TEXTURE-CPU (heap not GPU-only)");
            }
        } else {
            why_append(fix, "Xbox layout on an unknown dimension");
            return E_NOTIMPL;
        }
        memcpy(fix->pc + RD_LAYOUT, &fix->pc_layout, 4);
        fix->changed = 1;
    }
    /* Desktop DS cannot combine RT/UAV/simultaneous-access flags; the hosted
     * placed-texture policy already prioritizes depth, so a depth-flagged
     * texture drops the incompatible bits rather than failing allocation. */
    pc_flags = flags & PC_RESOURCE_FLAGS;
    if (dimension >= 2u && dimension <= 4u && (pc_flags & 2u))
        pc_flags &= ~0x25u;
    if (pc_flags != flags) {
        char t[96];
        snprintf(t, sizeof(t), "T-DESC-FLAGS-XBOX 0x%X -> 0x%X", flags, pc_flags);
        why_append(fix, t);
        memcpy(fix->pc + RD_FLAGS, &pc_flags, 4);
        fix->changed = 1;
        fix->probe_needed = 1;
    }
    if (alignment != 0 && alignment != 4096u && alignment != 65536u &&
        alignment != 4194304u) {
        uint64_t zero = 0;
        char t[96];
        snprintf(t, sizeof(t), "T-DESC-ALIGNMENT 0x%llX -> 0", (unsigned long long)alignment);
        why_append(fix, t);
        memcpy(fix->pc + RD_ALIGNMENT, &zero, 8);
        fix->changed = 1;
        fix->probe_needed = 1;
    }
    if (read_ext && (fix->ext34 || fix->ext38)) {
        char t[112];
        snprintf(t, sizeof(t), "T-260-DESC-EXT desc+0x34=0x%X desc+0x38=0x%llX dropped",
                 fix->ext34, (unsigned long long)fix->ext38);
        why_append(fix, t);
        fix->changed = 1;
        fix->probe_needed = 1;
    }
    return fix->changed ? S_FALSE : S_OK;
}

static void record_layout(struct devicex_proxy* self, uint32_t slot_offset,
                          const desc_fix* fix, void* resource, HRESULT hr)
{
    devicex_layout_record* r;
    if (fix->xbox_layout < 0x100u && !fix->ext34 && !fix->ext38) return;
    AcquireSRWLockExclusive(&self->lock);
    if (grow_array((void**)&self->layouts, &self->layout_capacity,
                   self->layout_count + 1u, sizeof(self->layouts[0]))) {
        r = &self->layouts[self->layout_count++];
        memset(r, 0, sizeof(*r));
        r->struct_size = sizeof(*r);
        r->slot_offset = slot_offset;
        r->resource = resource;
        r->xbox_layout = fix->xbox_layout;
        r->pc_layout = fix->pc_layout;
        memcpy(&r->dimension, fix->pc + RD_DIMENSION, 4);
        memcpy(&r->format, fix->pc + RD_FORMAT, 4);
        memcpy(&r->width, fix->pc + RD_WIDTH, 8);
        memcpy(&r->height, fix->pc + RD_HEIGHT, 4);
        memcpy(&r->depth_or_array_size, fix->pc + RD_DEPTH, 2);
        memcpy(&r->mip_levels, fix->pc + RD_MIPS, 2);
        r->heap_type = fix->heap_type;
        r->ext_0x34 = fix->ext34;
        r->ext_0x38 = fix->ext38;
        r->tier = fix->probe_needed ? DEVICEX_TIER_PROBE : DEVICEX_TIER_STRICT;
        r->hr = hr;
    }
    ReleaseSRWLockExclusive(&self->lock);
}

static uint32_t heap_type_of_props(const void* props)
{
    uint32_t type = HEAP_TYPE_UNKNOWN, cpu = 0;
    if (!props || !range_readable(props, 20)) return HEAP_TYPE_UNKNOWN;
    memcpy(&type, props, 4);
    memcpy(&cpu, (const unsigned char*)props + 4, 4);
    if (type == HEAP_TYPE_CUSTOM && cpu == CPU_PAGE_NOT_AVAILABLE) return HEAP_TYPE_DEFAULT;
    return type;
}

/* ID3D12Heap::GetDesc (slot 8) -> D3D12_HEAP_DESC (48 bytes, hidden pointer);
 * Properties start at +8. */
static uint32_t heap_type_of_heap(void* heap)
{
    unsigned char desc[48];
    void** vtable;
    if (!heap || !range_readable(heap, sizeof(void*))) return HEAP_TYPE_UNKNOWN;
    vtable = *(void***)heap;
    if (!range_readable(vtable, 9 * sizeof(void*))) return HEAP_TYPE_UNKNOWN;
    memset(desc, 0, sizeof(desc));
    ((fn_ret_ptr)vtable[8])(heap, desc);
    return heap_type_of_props(desc + 8);
}

/* ---- device handlers ----------------------------------------------------- */

/* Shared body for CreateCommittedResource-shaped calls (PC slot 27 and the
 * Xbox slot-76 form).  slot_offset is the slot the caller used. */
static HRESULT committed_common(struct devicex_proxy* self, uint32_t slot_offset,
                                void* ret, const void* heap_props, UINT64 heap_flags,
                                const void* desc, UINT64 state, const void* clear,
                                const IID* riid, void** out, int xbox_shape)
{
    fn_committed real = (fn_committed)self->real_vtable[SLOT_CREATE_COMMITTED];
    desc_fix fix;
    HRESULT shape = fix_resource_desc(desc, heap_type_of_props(heap_props), xbox_shape, &fix);
    HRESULT hr;
    if (FAILED(shape) && !xbox_shape && shape == E_POINTER) {
        /* unreadable PC desc: let the PC runtime give its own answer */
        hr = real(self->real, heap_props, heap_flags, desc, state, clear, riid, out);
        wrap_out(self, hr, riid, out, KIND_RESOURCE);
        return hr;
    }
    if (FAILED(shape)) {
        return refuse(self, slot_offset, shape == E_POINTER ? E_POINTER : E_NOTIMPL, ret,
                      riid, out, "%s refused: %s",
                      xbox_shape ? "T-260-COMMITTED-X" : "CreateCommittedResource", fix.why);
    }
    if (fix.probe_needed && !is_probe(self)) {
        record_layout(self, slot_offset, &fix, NULL, E_NOTIMPL);
        return refuse(self, slot_offset, E_NOTIMPL, ret, riid, out,
                      "[strict] %s refused: needs PROBE (%s)",
                      xbox_shape ? "T-260-COMMITTED-X" : "CreateCommittedResource", fix.why);
    }
    if (xbox_shape) {
        if (kind_from_iid(riid) != KIND_RESOURCE) {
            return refuse(self, slot_offset, E_NOINTERFACE, ret, riid, out,
                          "T-260-COMMITTED-X refused: riid is not an ID3D12Resource IID");
        }
        if (!out || !range_writable(out, sizeof(void*))) {
            return refuse(self, slot_offset, E_POINTER, ret, riid, NULL,
                          "T-260-COMMITTED-X refused: ppv not writable");
        }
    }
    if (!xbox_shape && shape == S_OK) {
        hr = real(self->real, heap_props, heap_flags, desc, state, clear, riid, out);
        wrap_out(self, hr, riid, out, KIND_RESOURCE);
        wrap_record_resource(self, out, desc, state, DEVICEX_RESOURCE_KIND_COMMITTED);
        return hr;
    }
    hr = real(self->real, heap_props, heap_flags, fix.pc, state, clear, riid, out);
    InterlockedIncrement(&self->translations);
    if (fix.probe_needed) InterlockedIncrement(&self->probe_translations);
    record_layout(self, slot_offset, &fix, SUCCEEDED(hr) && out ? *out : NULL, hr);
    log_event(self, slot_offset, hr, ret, riid,
              "[%s] %s -> PC CreateCommittedResource (slot 27)%s%s",
              tier_tag(fix.probe_needed),
              xbox_shape ? "T-260-COMMITTED-X" : "CreateCommittedResource Xbox desc",
              fix.why[0] ? ": " : "", fix.why);
    wrap_out(self, hr, riid, out, KIND_RESOURCE);
    wrap_record_resource(self, out, fix.pc, state, DEVICEX_RESOURCE_KIND_COMMITTED);
    return hr;
}

/* ---- device slot 13: CheckFeatureSupport (opt-in safe feature floor) ---- */

/* Public D3D12_FEATURE values the safe floor patches, and the byte offsets of
 * the tier fields inside their output records:
 *   D3D12_OPTIONS5 (27)  { BOOL SRVOnlyTiledResourceTier3 @0;
 *                          RENDER_PASS_TIER RenderPassesTier @4;
 *                          RAYTRACING_TIER RaytracingTier @8 }
 *   D3D12_OPTIONS6 (30)  { BOOL @0; BOOL @4;
 *                          VARIABLE_SHADING_RATE_TIER @8; UINT @12; BOOL @16 }
 *   D3D12_OPTIONS7 (32)  { MESH_SHADER_TIER MeshShaderTier @0;
 *                          SAMPLER_FEEDBACK_TIER @4 }
 * The value written is always NOT_SUPPORTED (0), which is what makes a title
 * take its non-RT / non-mesh / non-VRS fallback.  Every other feature query is
 * forwarded unchanged. */
#define DX_FEATURE_OPTIONS5 27u
#define DX_FEATURE_OPTIONS6 30u
#define DX_FEATURE_OPTIONS7 32u

static int safe_features_on(const struct devicex_proxy* self)
{
    return self && (self->flags & DEVICEX_FLAG_SAFE_FEATURES) != 0;
}

static HRESULT STDMETHODCALLTYPE proxy_check_feature_support(void* self_pointer,
                                                             UINT32 feature, void* data,
                                                             UINT32 data_size)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    HRESULT hr;
    if (!self || !self->real_vtable) return E_POINTER;
    hr = ((HRESULT (STDMETHODCALLTYPE*)(void*, UINT32, void*, UINT32))
              self->real_vtable[13])(self->real, feature, data, data_size);
    if (!safe_features_on(self)) return hr;
    if (FAILED(hr) || !data) return hr;
    {
        uint32_t at = 0xFFFFFFFFu;
        uint32_t needed = 0;
        const char* what = NULL;
        if (feature == DX_FEATURE_OPTIONS5) {
            at = 8u; needed = 12u; what = "D3D12_RAYTRACING_TIER";
        } else if (feature == DX_FEATURE_OPTIONS6) {
            at = 8u; needed = 12u; what = "D3D12_VARIABLE_SHADING_RATE_TIER";
        } else if (feature == DX_FEATURE_OPTIONS7) {
            at = 0u; needed = 4u; what = "D3D12_MESH_SHADER_TIER";
        }
        if (at == 0xFFFFFFFFu) return hr;
        if (data_size < needed) {
            log_event(self, 13u * 8u, S_FALSE, DEVICEX_RETADDR(), NULL,
                      "T-SAFE-FEATURES: CheckFeatureSupport feature %u reported a %u-byte "
                      "record (need %u); the %s floor was not applied", feature, data_size,
                      needed, what);
            return hr;
        }
        if (!range_writable(data, needed)) {
            log_event(self, 13u * 8u, S_FALSE, DEVICEX_RETADDR(), NULL,
                      "T-SAFE-FEATURES: CheckFeatureSupport feature %u output is not "
                      "writable; the %s floor was not applied", feature, what);
            return hr;
        }
        {
            uint32_t zero = 0;
            uint32_t old = 0;
            memcpy(&old, (unsigned char*)data + at, 4);
            memcpy((unsigned char*)data + at, &zero, 4);
            if (old != 0u) {
                InterlockedIncrement(&self->safe_feature_queries);
                log_event(self, 13u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                          "[strict] T-SAFE-FEATURES: feature %u %s %u -> 0 "
                          "(NOT_SUPPORTED, opt-in DEVICEX_SAFE_FEATURES)", feature, what, old);
            }
        }
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_committed(void* self_pointer, const void* heap_props,
                                                 UINT64 heap_flags, const void* desc,
                                                 UINT64 state, const void* clear,
                                                 const IID* riid, void** out)
{
    return committed_common((struct devicex_proxy*)self_pointer, SLOT_CREATE_COMMITTED * 8u,
                            DEVICEX_RETADDR(), heap_props, heap_flags, desc, state, clear,
                            riid, out, 0);
}

static HRESULT STDMETHODCALLTYPE proxy_placed(void* self_pointer, void* heap,
                                              UINT64 offset, const void* desc,
                                              UINT64 state, const void* clear,
                                              const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    fn_placed real = (fn_placed)self->real_vtable[SLOT_CREATE_PLACED];
    desc_fix fix;
    HRESULT shape, hr;
    uint32_t layout = 0;
    if (desc && range_readable(desc, RD_PC_BYTES)) memcpy(&layout, (const unsigned char*)desc + RD_LAYOUT, 4);
    if (layout <= 3u) {                      /* PC desc: exact forward */
        hr = real(self->real, heap, offset, desc, state, clear, riid, out);
        wrap_out(self, hr, riid, out, KIND_RESOURCE);
        wrap_record_resource(self, out, desc, state, DEVICEX_RESOURCE_KIND_COMMITTED);
        return hr;
    }
    shape = fix_resource_desc(desc, heap_type_of_heap(heap), 0, &fix);
    if (FAILED(shape)) {
        return refuse(self, SLOT_CREATE_PLACED * 8u, E_NOTIMPL, ret, riid, out,
                      "CreatePlacedResource refused: %s", fix.why);
    }
    if (fix.probe_needed && !is_probe(self)) {
        record_layout(self, SLOT_CREATE_PLACED * 8u, &fix, NULL, E_NOTIMPL);
        return refuse(self, SLOT_CREATE_PLACED * 8u, E_NOTIMPL, ret, riid, out,
                      "[strict] CreatePlacedResource Xbox desc refused: needs PROBE (%s)", fix.why);
    }
    hr = real(self->real, heap, offset, fix.pc, state, clear, riid, out);
    InterlockedIncrement(&self->translations);
    if (fix.probe_needed) InterlockedIncrement(&self->probe_translations);
    record_layout(self, SLOT_CREATE_PLACED * 8u, &fix, SUCCEEDED(hr) && out ? *out : NULL, hr);
    log_event(self, SLOT_CREATE_PLACED * 8u, hr, ret, riid,
              "[%s] CreatePlacedResource Xbox desc -> PC slot 29: %s",
              tier_tag(fix.probe_needed), fix.why);
    wrap_out(self, hr, riid, out, KIND_RESOURCE);
    wrap_record_resource(self, out, fix.pc, state, DEVICEX_RESOURCE_KIND_COMMITTED);
    return hr;
}

static void STDMETHODCALLTYPE proxy_footprints(void* self_pointer, const void* desc,
                                               UINT first, UINT count, UINT64 base,
                                               void* layouts, UINT* rows,
                                               UINT64* row_sizes, UINT64* total)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    fn_footprints real = (fn_footprints)self->real_vtable[SLOT_GET_COPYABLE_FOOTPRINTS];
    uint32_t layout = 0;
    desc_fix fix;
    HRESULT shape;
    if (desc && range_readable(desc, RD_PC_BYTES)) memcpy(&layout, (const unsigned char*)desc + RD_LAYOUT, 4);
    if (layout <= 3u) {
        real(self->real, desc, first, count, base, layouts, rows, row_sizes, total);
        return;
    }
    shape = fix_resource_desc(desc, HEAP_TYPE_UNKNOWN, 0, &fix);
    /* The footprint describes the linear buffer side; whether the title
     * fills it linearly is ASSUMED -> PROBE only (T-130-FOOTPRINTS-XBOX-LAYOUT). */
    if (FAILED(shape) || !is_probe(self)) {
        if (total && range_writable(total, sizeof(*total))) *total = ~(UINT64)0;
        InterlockedIncrement(&self->refusals);
        log_event(self, SLOT_GET_COPYABLE_FOOTPRINTS * 8u, E_NOTIMPL, ret, NULL,
                  "[strict] T-130-FOOTPRINTS-XBOX-LAYOUT refused (layout 0x%X; total=UINT64_MAX): %s",
                  layout, fix.why);
        return;
    }
    real(self->real, fix.pc, first, count, base, layouts, rows, row_sizes, total);
    InterlockedIncrement(&self->translations);
    InterlockedIncrement(&self->probe_translations);
    log_event(self, SLOT_GET_COPYABLE_FOOTPRINTS * 8u, S_OK, ret, NULL,
              "[probe] T-130-FOOTPRINTS-XBOX-LAYOUT layout 0x%X -> 0x%X: %s",
              layout, fix.pc_layout, fix.why);
}

static int looks_like_com_object(const void* p)
{
    void** vtable;
    if (!range_readable(p, sizeof(void*))) return 0;
    vtable = *(void** const*)p;
    return vtable && range_readable(vtable, 3 * sizeof(void*)) &&
           vtable[0] && vtable[1] && vtable[2];
}

/* +0x260.  PC: ID3D12Device10::CreateCommittedResource3 (10 args).  Xbox:
 * CreateCommittedResourceX (7 args, PC slot-27 shape).  The two shapes are
 * told apart by argument 6: an IID (Xbox riid) versus a protected-session
 * object pointer or NULL (PC).
 *
 * There are two entry points on purpose: an Xbox caller passes seven
 * arguments, a PC caller passes ten, and reading past what the caller pushed
 * is not ABI-safe (the extra slots belong to the caller's own frame).  The
 * proxy therefore installs the entry point that matches its mode:
 *   - Xbox-ABI mode  -> proxy_slot260_xbox (7 args; the PC shape is refused)
 *   - PC mode        -> proxy_slot260_pc   (10 args; also accepts the Xbox
 *                                           shape when arg 6 is a resource IID)
 */
static HRESULT STDMETHODCALLTYPE proxy_slot260_xbox(void* self_pointer, const void* a1,
                                                    UINT64 a2, const void* a3, UINT64 a4,
                                                    const void* a5, const void* a6,
                                                    UINT64 a7)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    int a6_is_resource_iid = a6 && range_readable(a6, sizeof(GUID)) &&
                             kind_from_iid((const GUID*)a6) == KIND_RESOURCE;
    void** xbox_out = (void**)(uintptr_t)a7;
    if (!a6_is_resource_iid) {
        return refuse(self, 0x260, a6 ? E_NOINTERFACE : E_INVALIDARG, ret,
                      a6 && range_readable(a6, sizeof(GUID)) ? (const GUID*)a6 : NULL,
                      range_writable(xbox_out, sizeof(void*)) ? xbox_out : NULL,
                      "T-260-COMMITTED-X refused: argument 6 is not an ID3D12Resource IID "
                      "(wrong argument shape or count)");
    }
    if (!range_writable(xbox_out, sizeof(void*))) {
        return refuse(self, 0x260, E_POINTER, ret, (const GUID*)a6, NULL,
                      "T-260-COMMITTED-X refused: argument 7 (ppv) is not writable");
    }
    return committed_common(self, 0x260, ret, a1, a2, a3, a4, a5, (const IID*)a6,
                            xbox_out, 1);
}

static HRESULT STDMETHODCALLTYPE proxy_slot260_pc(void* self_pointer, const void* a1,
                                                  UINT64 a2, const void* a3, UINT64 a4,
                                                  const void* a5, const void* a6, UINT64 a7,
                                                  const void* a8, const IID* a9, void** a10)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    int a6_is_resource_iid = a6 && range_readable(a6, sizeof(GUID)) &&
                             kind_from_iid((const GUID*)a6) == KIND_RESOURCE;
    void** xbox_out = (void**)(uintptr_t)a7;
    if (a6_is_resource_iid) {
        if (!range_writable(xbox_out, sizeof(void*))) {
            return refuse(self, 0x260, E_POINTER, ret, (const GUID*)a6, NULL,
                          "T-260-COMMITTED-X refused: argument 7 (ppv) is not writable");
        }
        return committed_common(self, 0x260, ret, a1, a2, a3, a4, a5, (const IID*)a6,
                                xbox_out, 1);
    }
    /* PC CreateCommittedResource3 shape: arg 6 NULL or a COM object, arg 7 a
     * plausible castable-format count, riid in arg 9 (a resource IID), ppv in
     * arg 10.  Anything else is a wrong argument shape/count: refused. */
    if (!(a6 == NULL || looks_like_com_object(a6)) || (uint32_t)a7 > 64u ||
        ((uint32_t)a7 && !range_readable(a8, (size_t)(uint32_t)a7 * 4u)) ||
        !a9 || !range_readable(a9, sizeof(GUID)) || kind_from_iid(a9) != KIND_RESOURCE ||
        (a10 && !range_writable(a10, sizeof(void*)))) {
        return refuse(self, 0x260, E_INVALIDARG, ret, NULL, NULL,
                      "+0x260 refused: neither the Xbox 7-argument shape nor a valid PC "
                      "CreateCommittedResource3 shape (wrong argument shape or count)");
    }
    {
        desc_fix fix;
        const void* use_desc = a3;
        uint32_t heap_props[5] = { 1u, 0u, 0u, 1u, 1u }; /* D3D12_HEAP_TYPE_DEFAULT */
        const void* use_heap = a1;
        UINT64 use_heap_flags = 0u;
        UINT64 use_state = 0u; /* D3D12_RESOURCE_STATE_COMMON works for all textures/buffers */
        HRESULT hr;
        if (is_xbox(self)) {
            if (a1 && range_readable(a1, 20)) {
                memcpy(heap_props, a1, 20);
                if (heap_props[0] == 0u || heap_props[0] >= 4u) {
                    heap_props[0] = 1u; heap_props[1] = 0u; heap_props[2] = 0u;
                    heap_props[3] = 1u; heap_props[4] = 1u;
                }
                use_heap = heap_props;
            }
            if (a3 && range_readable(a3, RD_PC_BYTES)) {
                if (SUCCEEDED(fix_resource_desc(a3, HEAP_TYPE_DEFAULT, 0, &fix))) {
                    use_desc = fix.pc;
                }
            }
            fn_committed real_c = (fn_committed)self->real_vtable[SLOT_CREATE_COMMITTED];
            hr = real_c(self->real, use_heap, use_heap_flags, use_desc, use_state, a5, a9, a10);
        } else {
            fn_committed3 real = (fn_committed3)self->real_vtable[SLOT_XBOX_COMMITTED_X];
            hr = real(self->real, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10);
        }
        wrap_out(self, hr, a9, a10, KIND_RESOURCE);
        wrap_record_resource(self, a10, use_desc, use_state, DEVICEX_RESOURCE_KIND_COMMITTED);
        if (SUCCEEDED(hr) && is_xbox(self) && use_desc && range_readable(use_desc, RD_PC_BYTES)) {
            uint32_t dim = 0;
            memcpy(&dim, (const unsigned char*)use_desc + RD_DIMENSION, 4);
            if (dim >= 2u) {
                uint64_t alloc_info[2] = { 0, 0 };
                ((void* (STDMETHODCALLTYPE*)(void*, void*, UINT64, UINT64, const void*))
                     self->real_vtable[SLOT_GET_RESOURCE_ALLOC_INFO])(self->real, alloc_info, 0, 1, use_desc);
                if (alloc_info[0] > 0u) {
                    typedef int (WINAPI* fn_have_t)(void);
                    typedef void* (WINAPI* fn_alloc_t)(uint64_t, uint32_t);
                    HMODULE mod = GetModuleHandleA("gdkhost_proxy.dll");
                    if (!mod) mod = GetModuleHandleA("gdkhost.dll");
                    if (mod) {
                        fn_have_t have_fn = (fn_have_t)(void*)GetProcAddress(mod, "gdkhost_xmem_have_allocation_hooks");
                        fn_alloc_t alloc_fn = (fn_alloc_t)(void*)GetProcAddress(mod, "gdkhost_xmem_hook_alloc");
                        if (have_fn && alloc_fn && have_fn()) {
                            void* guest_mem = alloc_fn(alloc_info[0], 0x00808000u);
                            if (guest_mem && a10 && *a10) {
                                struct devicex_wrap* wrap = wrap_from_guest(*a10);
                                if (wrap) {
                                    wrap->res.xmem_cpu = guest_mem;
                                    wrap->res.xmem_gpu_va = (uint64_t)(uintptr_t)guest_mem;
                                    wrap->res.xmem_size = alloc_info[0];
                                }
                            }
                            log_event(self, 0x3F8, S_OK, ret, a9,
                                      "[probe] CreateCommittedResource3 dim=%u hook_alloc(0x%llX, 0x00808000) -> %p",
                                      dim, (unsigned long long)alloc_info[0], guest_mem);
                        }
                    }
                }
            }
        } else if (FAILED(hr)) {
            log_event(self, 0x3F8, hr, ret, a9,
                      "CreateCommittedResource3 failed: hr=0x%08lX state=0x%llX",
                      (unsigned long)hr, (unsigned long long)use_state);
        }
        return hr;
    }
}

/* Does the DXBC container carry a PC-consumable shader part? */
static int bytecode_has_pc_part(const void* code, uint64_t size, char* what, size_t what_size)
{
    const unsigned char* p = (const unsigned char*)code;
    uint32_t count, i, total;
    if (!code || size < 32 || !range_readable(code, (size_t)size)) {
        snprintf(what, what_size, "bytecode NULL/unreadable");
        return 0;
    }
    if (memcmp(p, "DXBC", 4) != 0) {
        snprintf(what, what_size, "bytecode is not a DXBC container");
        return 0;
    }
    memcpy(&total, p + 24, 4);
    memcpy(&count, p + 28, 4);
    if (count > 64 || 32 + (uint64_t)count * 4 > size) {
        snprintf(what, what_size, "DXBC part table malformed");
        return 0;
    }
    what[0] = '\0';
    for (i = 0; i < count; i++) {
        uint32_t off;
        memcpy(&off, p + 32 + i * 4, 4);
        if ((uint64_t)off + 8 > size) continue;
        if (!memcmp(p + off, "DXIL", 4) || !memcmp(p + off, "SHEX", 4) ||
            !memcmp(p + off, "SHDR", 4)) return 1;
        {
            size_t used = strlen(what);
            if (used + 6 < what_size) {
                memcpy(what + used, p + off, 4);
                what[used + 4] = ' ';
                what[used + 5] = 0;
            }
        }
    }
    (void)total;
    return 0;
}

/* ---- PSO capture: shader blobs, cache, dumps --------------------------- */

#define PSO_MAX_SLOTS 8u

typedef struct pso_slot {
    uint32_t offset;         /* byte offset of the {ptr,len} pair in the desc/stream */
    const void* data;
    uint64_t size;
} pso_slot;

/* Find every {pointer, size} pair in a desc/stream whose pointer addresses a
 * DXBC container.  Layout-independent: works for the compute desc, the
 * graphics desc (both compiled against any SDK header) and a pipeline-state
 * stream, without hard-coding struct offsets. */
static uint32_t scan_shader_slots(const unsigned char* buffer, size_t size,
                                  pso_slot* out, uint32_t max)
{
    uint32_t found = 0;
    size_t pos;
    if (!buffer || !out || !max) return 0;
    for (pos = 0; pos + 16 <= size && found < max; pos += 8) {
        const void* pointer = NULL;
        uint64_t length = 0;
        memcpy(&pointer, buffer + pos, sizeof(pointer));
        memcpy(&length, buffer + pos + 8, sizeof(length));
        if (!pointer || length < 32u || length > (64u << 20)) continue;
        if (!range_readable(pointer, 4)) continue;
        if (memcmp(pointer, "DXBC", 4) != 0) continue;
        if (!range_readable(pointer, (size_t)length)) continue;
        out[found].offset = (uint32_t)pos;
        out[found].data = pointer;
        out[found].size = length;
        found++;
    }
    return found;
}

static void pso_stage_name(uint32_t index, uint32_t total, char* out, size_t out_size)
{
    static const char* const names[6] = { "VS", "PS", "DS", "HS", "GS", "CS" };
    if (total == 1 && index == 0) {
        snprintf(out, out_size, "CS");
    } else if (index < 6) {
        snprintf(out, out_size, "%s", names[index]);
    } else {
        snprintf(out, out_size, "S%u", index);
    }
}

static void pso_join_stages(char* out, size_t out_size, const pso_stage* stages,
                            uint32_t count)
{
    uint32_t i;
    size_t used = 0;
    out[0] = '\0';
    for (i = 0; i < count && used + 4 < out_size; i++) {
        used += (size_t)snprintf(out + used, out_size - used, "%s%s",
                                 i ? "+" : "", stages[i].name);
    }
}

/* Resolve the shader slots of a request against the translated-DXIL cache.
 * Returns 1 when every stage that needs translation has a replacement. */
/* ---- host-side Space 0..7 logical-HLSL binder -------------------------- */

#if defined(DEVICEX_HAVE_LOGICAL)
/* Binder warnings (%va_map bucket full, %va_heap full) go into the run's
 * trace.jsonl so a refused publish is visible in the diagnostic trace. */
static void logical_warn_sink(void* user, const char* event, const char* detail)
{
    struct devicex_proxy* self = (struct devicex_proxy*)user;
    if (!self) return;
    trace_emit(self, event ? event : "logical.warning",
               (uint64_t)(uintptr_t)DEVICEX_RETADDR(), "%s", detail ? detail : "");
    trace_flush(self);
}

/* The binder for this proxy, created on first use over the wrapped PC device.
 * Returns NULL when the flag is off or creation failed (the failure is logged
 * once).  The proxy owns the binder. */
static devicex_logical_binder* logical_binder_get(struct devicex_proxy* self)
{
    devicex_logical_binder* binder = NULL;
    HRESULT hr;
    if (!self || !(self->flags & DEVICEX_FLAG_LOGICAL_HLSL)) return NULL;
    AcquireSRWLockShared(&self->logical_lock);
    binder = self->logical;
    ReleaseSRWLockShared(&self->logical_lock);
    if (binder) return binder;
    AcquireSRWLockExclusive(&self->logical_lock);
    if (!self->logical) {
        devicex_logical_desc ldesc;
        memset(&ldesc, 0, sizeof(ldesc));
        ldesc.struct_size = (uint32_t)sizeof(ldesc);
        ldesc.version = DEVICEX_LOGICAL_DESC_VERSION;
        ldesc.view_flags = DEVICEX_LOGICAL_VIEW_RAW_SPACE7;
        hr = devicex_logical_create(self->real, &ldesc, &self->logical);
        if (FAILED(hr) || !self->logical) {
            self->logical = NULL;
            ReleaseSRWLockExclusive(&self->logical_lock);
            log_event(self, 0, hr, DEVICEX_RETADDR(), NULL,
                      "logical-HLSL binder creation failed (0x%08lX); a translated "
                      "logical module will be refused", (unsigned long)hr);
            return NULL;
        }
        log_event(self, 0, S_OK, DEVICEX_RETADDR(), NULL,
                  "logical-HLSL binder created: unified root signature over spaces 0..7 "
                  "(%u parameters, %u unbounded ranges)", DEVICEX_LOGICAL_PARAM_COUNT,
                  DEVICEX_LOGICAL_UNBOUNDED_SPACES + 1u);
        devicex_logical_set_warn_sink(self->logical, logical_warn_sink, self);
    }
    binder = self->logical;
    ReleaseSRWLockExclusive(&self->logical_lock);
    return binder;
}

/* The root signature a logical-HLSL PSO must be created with: the host's
 * installed signature when there is one, otherwise the binder's. */
static void* logical_root_signature_for(struct devicex_proxy* self)
{
    void* root = NULL;
    devicex_logical_binder* binder;
    if (!self) return NULL;
    AcquireSRWLockShared(&self->logical_lock);
    root = self->logical_host_root;
    ReleaseSRWLockShared(&self->logical_lock);
    if (root) return root;
    binder = logical_binder_get(self);
    return binder ? devicex_logical_root_signature(binder) : NULL;
}

static void logical_binder_release(struct devicex_proxy* self)
{
    if (!self) return;
    if (self->logical) {
        devicex_logical_destroy(self->logical);
        self->logical = NULL;
    }
    if (self->logical_host_root) {
        ((fn_release)(*(void***)self->logical_host_root)[2])(self->logical_host_root);
        self->logical_host_root = NULL;
    }
}

int DEVICEX_CALL devicex_proxy_logical_binder(void* proxy,
                                              devicex_logical_binder** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    devicex_logical_binder* binder;
    if (!out) return 0;
    *out = NULL;
    if (!self) return 0;
    binder = logical_binder_get(self);
    if (!binder) return 0;
    *out = binder;
    return 1;
}

int DEVICEX_CALL devicex_proxy_set_logical_root_signature(void* proxy,
                                                          void* root_signature)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return 0;
    if (root_signature) ((fn_addref)(*(void***)root_signature)[1])(root_signature);
    AcquireSRWLockExclusive(&self->logical_lock);
    if (self->logical_host_root)
        ((fn_release)(*(void***)self->logical_host_root)[2])(self->logical_host_root);
    self->logical_host_root = root_signature;
    ReleaseSRWLockExclusive(&self->logical_lock);
    return 1;
}

static SRWLOCK g_diag_pso_lock = SRWLOCK_INIT;

static void* diag_empty_rs_get_locked(struct devicex_proxy* self)
{
    static void* g_diag_empty_rs = NULL;
    if (!g_diag_empty_rs && self && self->real_vtable) {
        typedef HRESULT (WINAPI* fn_ser_rs)(const void*, uint32_t, void**, void**);
        HMODULE d3d = GetModuleHandleA("d3d12.dll");
        if (!d3d) d3d = LoadLibraryA("d3d12.dll");
        if (d3d) {
            fn_ser_rs ser = (fn_ser_rs)(void*)GetProcAddress(d3d, "D3D12SerializeRootSignature");
            if (ser) {
                uint64_t empty_desc[5] = { 0, 0, 0, 0, 0 };
                void* blob = NULL;
                void* err_blob = NULL;
                if (SUCCEEDED(ser(empty_desc, 1u, &blob, &err_blob)) && blob) {
                    void* ptr = ((void* (STDMETHODCALLTYPE*)(void*))(*(void***)blob)[3])(blob);
                    size_t sz = ((size_t (STDMETHODCALLTYPE*)(void*))(*(void***)blob)[4])(blob);
                    typedef HRESULT (STDMETHODCALLTYPE* fn_create_rs)(void*, UINT, const void*, size_t, const IID*, void**);
                    static const GUID k_rs_iid = { 0xc54a6b66, 0x72df, 0x4ee8, { 0x8b, 0xe5, 0xa9, 0x46, 0xa1, 0x42, 0x92, 0x14 } };
                    void* tmp = NULL;
                    if (SUCCEEDED(((fn_create_rs)self->real_vtable[SLOT_CREATE_ROOT_SIGNATURE])(
                            self->real, 0, ptr, sz, &k_rs_iid, &tmp)) && tmp) {
                        g_diag_empty_rs = tmp;
                    }
                    ((fn_release)(*(void***)blob)[2])(blob);
                }
                if (err_blob) ((fn_release)(*(void***)err_blob)[2])(err_blob);
            }
        }
    }
    return g_diag_empty_rs;
}

static void* diag_empty_rs_get(struct devicex_proxy* self)
{
    void* rs;
    AcquireSRWLockExclusive(&g_diag_pso_lock);
    rs = diag_empty_rs_get_locked(self);
    ReleaseSRWLockExclusive(&g_diag_pso_lock);
    return rs;
}

static HRESULT diag_compute_pso_get(struct devicex_proxy* self, const IID* riid, void** out)
{
    static void* g_diag_cs_pso = NULL;
    void* pso = NULL;
    if (!out || !range_writable(out, sizeof(void*))) return E_POINTER;
    *out = NULL;
    if (!self || !self->real_vtable) return E_NOTIMPL;
    AcquireSRWLockExclusive(&g_diag_pso_lock);
    if (!g_diag_cs_pso) {
        struct {
            void* pRootSignature;
            const void* pShaderBytecode;
            size_t BytecodeLength;
            uint32_t NodeMask;
            uint32_t _pad;
            const void* pCachedBlob;
            size_t CachedBlobSizeInBytes;
            uint32_t Flags;
            uint32_t _pad2;
        } diag_desc;
        void* tmp = NULL;
        memset(&diag_desc, 0, sizeof(diag_desc));
        diag_desc.pRootSignature = diag_empty_rs_get_locked(self);
        diag_desc.pShaderBytecode = (const void*)kDiagFallbackDxil;
        diag_desc.BytecodeLength = (size_t)kDiagFallbackDxilSize;
        {
            HRESULT chr = ((fn_create3)self->real_vtable[SLOT_CREATE_COMPUTE_PSO])(
                self->real, &diag_desc, riid ? riid : &devicex_iid_ID3D12PipelineState_v,
                &tmp);
            if (FAILED(chr) || !tmp) {
                ReleaseSRWLockExclusive(&g_diag_pso_lock);
                return FAILED(chr) ? chr : E_FAIL;
            }
            g_diag_cs_pso = tmp;
        }
    }
    pso = g_diag_cs_pso;
    g_diag_cs_pso_ptr = pso;
    ((fn_addref)(*(void***)pso)[1])(pso);
    ReleaseSRWLockExclusive(&g_diag_pso_lock);
    *out = pso;
    wrap_out(self, S_OK, riid ? riid : &devicex_iid_ID3D12PipelineState_v, out, KIND_PIPELINE);
    return S_OK;
}

static HRESULT diag_graphics_pso_get(struct devicex_proxy* self, const IID* riid, void** out)
{
    static void* g_diag_gfx_pso = NULL;
    void* pso = NULL;
    if (!out || !range_writable(out, sizeof(void*))) return E_POINTER;
    *out = NULL;
    if (!self || !self->real_vtable || self->real_slots <= SLOT_CREATE_PIPELINE_STATE) {
        return E_NOTIMPL;
    }
    AcquireSRWLockExclusive(&g_diag_pso_lock);
    if (!g_diag_gfx_pso) {
        void* rs = diag_empty_rs_get_locked(self);
        if (rs) {
            unsigned char stream[104];
            struct { uint64_t size_in_bytes; void* p_stream; } sdesc;
            uint32_t tag;
            const void* code;
            uint64_t sz;
            uint32_t fmt = 28u; /* DXGI_FORMAT_R8G8B8A8_UNORM */
            uint32_t num_rt = 1u;
            void* tmp = NULL;
            memset(stream, 0, sizeof(stream));
            /* +0: ROOT_SIGNATURE (tag 0, 16 bytes) */
            tag = 0u; memcpy(stream + 0, &tag, 4); memcpy(stream + 8, &rs, sizeof(void*));
            /* +16: VS (tag 1, 24 bytes) */
            tag = 1u; code = (const void*)kDiagVsDxil; sz = (uint64_t)kDiagVsDxilSize;
            memcpy(stream + 16, &tag, 4); memcpy(stream + 24, &code, sizeof(void*)); memcpy(stream + 32, &sz, 8);
            /* +40: PS (tag 2, 24 bytes) */
            tag = 2u; code = (const void*)kDiagPsDxil; sz = (uint64_t)kDiagPsDxilSize;
            memcpy(stream + 40, &tag, 4); memcpy(stream + 48, &code, sizeof(void*)); memcpy(stream + 56, &sz, 8);
            /* +64: RT_FORMATS (tag 15, 40 bytes: tag@0, RTFormats[8]@4, NumRenderTargets@36) */
            tag = 15u;
            memcpy(stream + 64, &tag, 4);
            memcpy(stream + 68, &fmt, 4);
            memcpy(stream + 100, &num_rt, 4);
            sdesc.size_in_bytes = sizeof(stream);
            sdesc.p_stream = stream;
            {
                HRESULT chr = ((fn_create3)self->real_vtable[SLOT_CREATE_PIPELINE_STATE])(
                    self->real, &sdesc, riid ? riid : &devicex_iid_ID3D12PipelineState_v,
                    &tmp);
                if (FAILED(chr) || !tmp) {
                    ReleaseSRWLockExclusive(&g_diag_pso_lock);
                    log_event(self, 0x2B0, chr, DEVICEX_RETADDR(), riid,
                              "[diag] stand-in graphics PSO stream creation failed: hr=0x%08lX",
                              (unsigned long)chr);
                    return FAILED(chr) ? chr : E_FAIL;
                }
                g_diag_gfx_pso = tmp;
            }
        }
    }
    if (!g_diag_gfx_pso) {
        ReleaseSRWLockExclusive(&g_diag_pso_lock);
        return E_FAIL;
    }
    pso = g_diag_gfx_pso;
    g_diag_gfx_pso_ptr = pso;
    ((fn_addref)(*(void***)pso)[1])(pso);
    ReleaseSRWLockExclusive(&g_diag_pso_lock);
    *out = pso;
    wrap_out(self, S_OK, riid ? riid : &devicex_iid_ID3D12PipelineState_v, out, KIND_PIPELINE);
    return S_OK;
}

int DEVICEX_CALL devicex_proxy_logical_root_signature_get(void* proxy, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    void* root;
    if (!out) return 0;
    *out = NULL;
    if (!self) return 0;
    root = logical_root_signature_for(self);
    if (!root) return 0;
    *out = root;
    return 1;
}
#else
static void* logical_root_signature_for(struct devicex_proxy* self)
{
    (void)self;
    return NULL;
}
static void logical_binder_release(struct devicex_proxy* self) { (void)self; }
int DEVICEX_CALL devicex_proxy_logical_binder(void* proxy,
                                              struct devicex_logical_binder** out)
{
    (void)proxy;
    if (out) *out = NULL;
    return 0;
}
int DEVICEX_CALL devicex_proxy_set_logical_root_signature(void* proxy,
                                                          void* root_signature)
{
    (void)proxy;
    (void)root_signature;
    return 0;
}
int DEVICEX_CALL devicex_proxy_logical_root_signature_get(void* proxy, void** out)
{
    (void)proxy;
    if (out) *out = NULL;
    return 0;
}
#endif

static int pso_resolve(struct devicex_proxy* self, uint32_t source,
                       uint32_t slot_offset, void* return_address,
                       unsigned char* buffer, size_t buffer_size,
                       const pso_slot* slots, uint32_t slot_count,
                       void* root_signature, const char* desc_why,
                       void** out_pso, HRESULT* out_hr,
                       int* out_substituted, int* out_diag, int* out_logical,
                       char* out_why, size_t out_why_size)
{
    pso_stage stages[PSO_MAX_SLOTS];
    char stage_names[PSO_MAX_SLOTS][16];
    char stage_whys[PSO_MAX_SLOTS][128];
    uint8_t stage_needs[PSO_MAX_SLOTS];
    uint32_t count = 0;
    uint32_t i;
    uint32_t needs = 0;
    char why[256];
    char stages_text[32];
    int substituted = 0;
    int diag = 0;
    int repeat_diag = 0;
    int logical = 0;
    static SRWLOCK s_miss_lock = SRWLOCK_INIT;
    static uint64_t s_miss_hashes[4096];
    (void)desc_why;
    if (!self) return 0;
    why[0] = '\0';
    /* Hot-swap: pick up a shader-cache add/replace/delete before this capture
     * (throttled; devicex_proxy_refresh_shader_cache forces it). */
    shader_cache_publish(self, 0);
    for (i = 0; i < slot_count && i < PSO_MAX_SLOTS; i++) {
        stage_whys[i][0] = '\0';
        stage_needs[i] = 0;
        pso_stage_name(i, slot_count, stage_names[i], sizeof(stage_names[i]));
        stages[count].name = stage_names[i];
        stages[count].data = slots[i].data;
        stages[count].size = slots[i].size;
        if (stage_needs_translation(&stages[count], stage_whys[count], sizeof(stage_whys[count]))) {
            stage_needs[count] = 1;
            if (!needs) snprintf(why, sizeof(why), "%.255s", stage_whys[count]);
            needs++;
        }
        count++;
    }
    if (count == 0) {
        snprintf(why, sizeof(why), "no DXBC shader bytecode found in the descriptor");
    }
    pso_join_stages(stages_text, sizeof(stages_text), stages, count);
    if (needs) {
        /* Every stage that needs translation must have a cache entry. */
        for (i = 0; i < count; i++) {
            const char* stage_why = stage_whys[i];
            const devicex_dxil_cache_entry* entry;
            uint64_t shash;
            if (!stage_needs[i]) continue;
            shash = fnv1a64(stages[i].data, (size_t)stages[i].size);
            entry = cache_find(self, shash);
            if (entry && entry->replacement && entry->replacement_size) {
                memcpy(buffer + slots[i].offset, &entry->replacement, sizeof(void*));
                memcpy(buffer + slots[i].offset + 8, &entry->replacement_size,
                       sizeof(uint64_t));
                substituted = 1;
#if defined(DEVICEX_HAVE_LOGICAL)
                if (entry->flags & DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL)
                    logical = 1;
#else
                (void)entry;
#endif
                continue;
            }
            /* Fast path for repeat misses of an already-dumped shader hash:
             * avoids thousands of redundant devicex-dumps file writes and trace flushes. */
            if (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER) {
                uint64_t key = shash ? shash : 1ull;
                uint32_t slot0 = (uint32_t)(key ^ (key >> 32)) & 4095u;
                uint32_t p;
                int seen = 0;
                AcquireSRWLockShared(&s_miss_lock);
                for (p = 0u; p < 32u; p++) {
                    uint64_t v = s_miss_hashes[(slot0 + p) & 4095u];
                    if (v == key) { seen = 1; break; }
                    if (v == 0ull) break;
                }
                ReleaseSRWLockShared(&s_miss_lock);
                if (seen) {
                    InterlockedIncrement(&self->pso_cache_misses);
                    diag = 1;
                    repeat_diag = 1;
                    break;
                }
                AcquireSRWLockExclusive(&s_miss_lock);
                for (p = 0u; p < 32u; p++) {
                    uint32_t idx = (slot0 + p) & 4095u;
                    if (s_miss_hashes[idx] == key) { seen = 1; break; }
                    if (s_miss_hashes[idx] == 0ull) { s_miss_hashes[idx] = key; break; }
                }
                ReleaseSRWLockExclusive(&s_miss_lock);
                if (seen) {
                    InterlockedIncrement(&self->pso_cache_misses);
                    diag = 1;
                    repeat_diag = 1;
                    break;
                }
            }
            /* Miss: dump everything a translation needs, then refuse. */
            {
                devicex_pso_record record;
                char dump_path[260];
                unsigned char digest[16];
                memset(&record, 0, sizeof(record));
                record.struct_size = sizeof(record);
                record.source = source;
                record.slot_offset = slot_offset;
                record.cache_hit = 0;
                record.needs_translation = 1;
                record.stage_count = count;
                record.shader_hash = fnv1a64(stages[0].data, (size_t)stages[0].size);
                record.shader_size = stages[0].size;
                record.shader_hash_all = 0;
                record.root_signature = root_signature;
                record.hr = E_NOTIMPL;
                record.stage[0] = '\0';
                snprintf(record.stage, sizeof(record.stage), "%.15s", stages_text);
                if (return_address) {
                    caller_location(return_address, record.module, sizeof(record.module),
                                    &record.caller_rva, &record.absolute_address);
                }
                if (dxbc_checksum(stages[0].data, (size_t)stages[0].size, digest)) {
                    memcpy(record.md5, digest, 16);
                }
                pso_dump(self, source, slot_offset, record.caller_rva, stages, count,
                         buffer, buffer_size, root_signature, stage_why, dump_path,
                         sizeof(dump_path));
                snprintf(record.dump_path, sizeof(record.dump_path), "%s", dump_path);
                pso_record_add(self, &record);
                InterlockedIncrement(&self->psos_captured);
                InterlockedIncrement(&self->pso_cache_misses);
                /* PSO miss: the exact shader that has no translated-DXIL cache
                 * entry, where it came from and where the dump went. */
                trace_emit(self, "pso.miss",
                           (uint64_t)(uintptr_t)(return_address ? return_address
                                                               : NULL),
                           "source=%u slot=+0x%X stages=%u stage=%s "
                           "hash=0x%016llX size=%llu fail_hash=0x%016llX fail_stage=%s why=%s dump=%s",
                           source, slot_offset, count, stages_text,
                           (unsigned long long)record.shader_hash,
                           (unsigned long long)record.shader_size,
                           (unsigned long long)shash, stages[i].name,
                           stage_why,
                           dump_path[0] ? dump_path : "(no dump dir)");
                trace_flush(self);
                if (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER) {
                    diag = 1;
                    break;
                }
                snprintf(out_why, out_why_size, "%s (no translated-DXIL cache entry; dumped to %s)",
                         why, dump_path[0] ? dump_path : "<no dump dir>");
                return 0;
            }
        }
    }
    if (diag) {
        if (source == DEVICEX_PSO_SOURCE_COMPUTE || source == DEVICEX_PSO_SOURCE_COMPUTE_X) {
            for (i = 0; i < count; i++) {
                const void* replacement = (const void*)kDiagFallbackDxil;
                uint64_t size = (uint64_t)kDiagFallbackDxilSize;
                memcpy(buffer + slots[i].offset, &replacement, sizeof(void*));
                memcpy(buffer + slots[i].offset + 8, &size, sizeof(uint64_t));
            }
            {
                void* empty_rs = diag_empty_rs_get(self);
                if (empty_rs) {
                    memcpy(buffer, &empty_rs, sizeof(void*));
                }
                /* Zero NodeMask (+0x18), CachedPSO (+0x20..+0x2F), and Flags (+0x30) */
                memset(buffer + 24, 0, 32);
            }
        }
        substituted = 1;
        InterlockedIncrement(&self->diag_psos);
        if (!repeat_diag) {
            log_event(self, slot_offset, S_FALSE, return_address, NULL,
                      "[diag] PSO uses the diagnostic fallback shader (NOT the title's shader; "
                      "frames from it are never counted as rendered)");
        }
    }
    *out_substituted = substituted;
    *out_diag = diag;
    if (out_logical) *out_logical = logical;
    if (out_hr) *out_hr = substituted ? S_FALSE : S_OK;
    if (out_pso) *out_pso = NULL;
    return 1;
}

static void pso_record_success(struct devicex_proxy* self, uint32_t source,
                               uint32_t slot_offset, void* return_address,
                               const pso_slot* slots, uint32_t slot_count,
                               void* root_signature, void* pso, HRESULT hr,
                               int substituted, int diag, int logical)
{
    devicex_pso_record record;
    unsigned char digest[16];
    uint32_t i;
    memset(&record, 0, sizeof(record));
    record.struct_size = sizeof(record);
    record.source = source;
    record.slot_offset = slot_offset;
    record.cache_hit = substituted;
    record.diag_fallback = diag;
    record.needs_translation = substituted;
    record.stage_count = slot_count;
    record.logical_hlsl = logical;
    record.pso = pso;
    record.root_signature = root_signature;
    record.hr = hr;
    if (return_address) {
        caller_location(return_address, record.module, sizeof(record.module),
                        &record.caller_rva, &record.absolute_address);
    }
    for (i = 0; i < slot_count && i < PSO_MAX_SLOTS; i++) {
        char name[16];
        pso_stage_name(i, slot_count, name, sizeof(name));
        if (i == 0) {
            record.shader_hash = fnv1a64(slots[i].data, (size_t)slots[i].size);
            record.shader_size = slots[i].size;
            snprintf(record.stage, sizeof(record.stage), "%s", name);
            if (dxbc_checksum(slots[i].data, (size_t)slots[i].size, digest)) {
                memcpy(record.md5, digest, 16);
            }
        }
        {
            uint64_t hash = fnv1a64(slots[i].data, (size_t)slots[i].size) ^
                            (uint64_t)(unsigned char)name[0] << 56;
            record.shader_hash_all ^= hash + (hash << 1);
        }
    }
    pso_record_add(self, &record);
    InterlockedIncrement(&self->psos_captured);
    if (substituted) InterlockedIncrement(&self->psos_substituted);
    /* PSO creation: source (PC graphics/compute/stream, Xbox slot), slot,
     * shader hash, stages and whether a translated-DXIL cache entry was
     * substituted. */
    trace_emit(self, "pso.create",
               (uint64_t)(uintptr_t)(return_address ? return_address : NULL),
               "source=%u slot=+0x%X stages=%u hash=0x%016llX size=%llu "
               "cache_hit=%d diag=%d hr=0x%08lX stage=%s pso=%p",
               source, slot_offset, slot_count,
               (unsigned long long)record.shader_hash,
               (unsigned long long)record.shader_size,
               substituted ? 1 : 0, diag ? 1 : 0, (unsigned long)hr,
               record.stage, pso);
}

/* ---- DXIL scan: Xbox-only intrinsics ------------------------------------
 * The DXIL part is LLVM bitcode.  Function names live in VALUE_SYMTAB blocks
 * (id 14) as VST_ENTRY records [valueid, chars...], bit-packed (char6 or
 * fixed-width arrays), so a byte search cannot see them.  This is a minimal
 * LLVM bitstream walker (public format: https://llvm.org/docs/BitCodeFormat.html)
 * that reports whether any symbol name starts with "xbox." -- the Xbox DXIL
 * extension intrinsics observed in XboxBvhBuilder.dll (43 of 52 containers,
 * e.g. xbox.global_load_dword_with_cache; dxc -dumpbin receipt
 * extract/vice-parity/d3d12x/static/bvh-shader/bvh-dxil-xbox-intrinsics.json). */

#define BS_MAX_OPS 24
#define BS_MAX_ABBREVS 96
#define BS_MAX_DEPTH 16

typedef struct bs_op { uint8_t kind; uint64_t value; } bs_op;   /* 0 lit 1 fixed 2 vbr 3 array 4 char6 5 blob */
typedef struct bs_abbrev { uint32_t count; bs_op ops[BS_MAX_OPS]; } bs_abbrev;
typedef struct bs_reader { const uint8_t* data; uint64_t bits; uint64_t pos; int bad; } bs_reader;
typedef struct bs_scope {
    uint32_t block_id;
    uint32_t width;
    uint64_t end_bit;
    uint32_t abbrev_count;
    bs_abbrev* abbrevs;            /* heap: BS_MAX_ABBREVS */
} bs_scope;

static uint64_t bs_read(bs_reader* r, uint32_t n)
{
    uint64_t v = 0;
    uint32_t i;
    if (n > 64 || r->pos + n > r->bits) { r->bad = 1; r->pos = r->bits; return 0; }
    for (i = 0; i < n; i++, r->pos++) {
        if (r->data[r->pos >> 3] & (1u << (r->pos & 7))) v |= (uint64_t)1 << i;
    }
    return v;
}

static uint64_t bs_vbr(bs_reader* r, uint32_t n)
{
    uint64_t v = 0;
    uint32_t shift = 0;
    uint64_t hi = (uint64_t)1 << (n - 1);
    for (;;) {
        uint64_t piece = bs_read(r, n);
        if (r->bad) return 0;
        v |= (piece & (hi - 1)) << shift;
        if (!(piece & hi)) return v;
        shift += n - 1;
        if (shift > 63) { r->bad = 1; return 0; }
    }
}

static void bs_align32(bs_reader* r)
{
    r->pos = (r->pos + 31) & ~(uint64_t)31;
    if (r->pos > r->bits) { r->pos = r->bits; r->bad = 1; }
}

static uint64_t bs_scalar(bs_reader* r, const bs_op* op)
{
    switch (op->kind) {
    case 0: return op->value;
    case 1: return bs_read(r, (uint32_t)op->value);
    case 2: return bs_vbr(r, (uint32_t)op->value);
    case 4: {
        static const char t[] = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
        return (uint64_t)(unsigned char)t[bs_read(r, 6) & 63];
    }
    }
    r->bad = 1;
    return 0;
}

/* Read one record (abbreviated or not).  values[] receives code + operands. */
static uint32_t bs_record(bs_reader* r, uint32_t id, const bs_scope* sc, uint64_t* values,
                          uint32_t cap)
{
    uint32_t n = 0, i, k;
    if (id == 3) {
        uint64_t code = bs_vbr(r, 6), ops = bs_vbr(r, 6);
        if (cap) values[n++] = code;
        for (k = 0; k < ops && !r->bad; k++) {
            uint64_t v = bs_vbr(r, 6);
            if (n < cap) values[n++] = v;
        }
        return n;
    }
    if (id < 4 || id - 4 >= sc->abbrev_count) { r->bad = 1; return 0; }
    {
        const bs_abbrev* a = &sc->abbrevs[id - 4];
        for (i = 0; i < a->count && !r->bad; i++) {
            const bs_op* op = &a->ops[i];
            if (op->kind == 3) {                 /* array of the next op */
                uint64_t len = bs_vbr(r, 6);
                if (i + 1 >= a->count) { r->bad = 1; break; }
                for (k = 0; k < len && !r->bad; k++) {
                    uint64_t v = bs_scalar(r, &a->ops[i + 1]);
                    if (n < cap) values[n++] = v;
                }
                i++;
            } else if (op->kind == 5) {          /* blob */
                uint64_t len = bs_vbr(r, 6);
                bs_align32(r);
                r->pos += len * 8;
                if (r->pos > r->bits) { r->bad = 1; break; }
                bs_align32(r);
            } else {
                uint64_t v = bs_scalar(r, op);
                if (n < cap) values[n++] = v;
            }
        }
    }
    return n;
}

static int bs_define(bs_reader* r, bs_abbrev* a)
{
    uint64_t ops = bs_vbr(r, 5), k;
    memset(a, 0, sizeof(*a));
    for (k = 0; k < ops && !r->bad; k++) {
        bs_op op;
        memset(&op, 0, sizeof(op));
        if (bs_read(r, 1)) {
            op.kind = 0;
            op.value = bs_vbr(r, 8);
        } else {
            uint64_t e = bs_read(r, 3);
            if (e == 1 || e == 2) { op.kind = (uint8_t)e; op.value = bs_vbr(r, 5); }
            else if (e == 3) op.kind = 3;
            else if (e == 4) op.kind = 4;
            else if (e == 5) op.kind = 5;
            else { r->bad = 1; return 0; }
            if ((op.kind == 1 || op.kind == 2) && (op.value == 0 || op.value > 64)) {
                if (op.value == 0 && op.kind == 1) { op.kind = 0; op.value = 0; }
                else { r->bad = 1; return 0; }
            }
        }
        if (a->count < BS_MAX_OPS) a->ops[a->count++] = op;
        else { r->bad = 1; return 0; }
    }
    return !r->bad;
}

/* 1 = an "xbox." symbol was found (name copied), 0 = none, -1 = not parsed. */
static int dxil_bitcode_xbox_symbols(const uint8_t* bc, size_t size, char* first,
                                     size_t first_size, uint32_t* count_out)
{
    bs_reader r;
    bs_scope stack[BS_MAX_DEPTH];
    bs_abbrev* info[32];           /* BLOCKINFO abbrevs per block id < 32 */
    uint32_t info_count[32];
    uint32_t depth = 0, info_bid = 0xFFFFFFFFu, found = 0;
    uint64_t* values;
    int result = 0;
    uint32_t i;
    if (count_out) *count_out = 0;
    if (first && first_size) first[0] = 0;
    if (!bc || size < 8 || bc[0] != 'B' || bc[1] != 'C' || bc[2] != 0xC0 || bc[3] != 0xDE) return -1;
    memset(info, 0, sizeof(info));
    memset(info_count, 0, sizeof(info_count));
    values = (uint64_t*)malloc(512 * sizeof(uint64_t));
    if (!values) return -1;
    r.data = bc;
    r.bits = (uint64_t)size * 8;
    r.pos = 32;
    r.bad = 0;
    memset(stack, 0, sizeof(stack));
    stack[0].block_id = 0xFFFFFFFFu;
    stack[0].width = 2;
    stack[0].end_bit = r.bits;
    stack[0].abbrevs = (bs_abbrev*)calloc(BS_MAX_ABBREVS, sizeof(bs_abbrev));
    if (!stack[0].abbrevs) { free(values); return -1; }
    while (!r.bad && r.pos + stack[depth].width <= r.bits) {
        bs_scope* sc = &stack[depth];
        uint32_t id = (uint32_t)bs_read(&r, sc->width);
        if (r.bad) break;
        if (id == 0) {                                   /* END_BLOCK */
            bs_align32(&r);
            free(sc->abbrevs);
            sc->abbrevs = NULL;
            if (depth == 0) break;
            depth--;
            continue;
        }
        if (id == 1) {                                   /* ENTER_SUBBLOCK */
            uint32_t bid = (uint32_t)bs_vbr(&r, 8);
            uint32_t width = (uint32_t)bs_vbr(&r, 4);
            uint64_t words;
            bs_align32(&r);
            words = bs_read(&r, 32);
            if (r.bad || width == 0 || width > 32) { r.bad = 1; break; }
            /* Only the blocks that can hold module-level symbol names are
             * walked; FUNCTION_BLOCK (12), CONSTANTS (11), METADATA (15),
             * TYPE (17) etc. are skipped by length. */
            if (bid != 0 && bid != 8 && bid != 14) {
                r.pos += words * 32;
                if (r.pos > r.bits) r.bad = 1;
                continue;
            }
            if (depth + 1 >= BS_MAX_DEPTH) { r.bad = 1; break; }
            depth++;
            memset(&stack[depth], 0, sizeof(stack[depth]));
            stack[depth].block_id = bid;
            stack[depth].width = width;
            stack[depth].end_bit = r.pos + words * 32;
            stack[depth].abbrevs = (bs_abbrev*)calloc(BS_MAX_ABBREVS, sizeof(bs_abbrev));
            if (!stack[depth].abbrevs) { r.bad = 1; break; }
            if (bid < 32 && info[bid]) {
                memcpy(stack[depth].abbrevs, info[bid], info_count[bid] * sizeof(bs_abbrev));
                stack[depth].abbrev_count = info_count[bid];
            }
            continue;
        }
        if (id == 2) {                                   /* DEFINE_ABBREV */
            bs_abbrev a;
            if (!bs_define(&r, &a)) break;
            if (sc->block_id == 0) {                     /* BLOCKINFO: for info_bid */
                if (info_bid < 32) {
                    if (!info[info_bid]) info[info_bid] = (bs_abbrev*)calloc(BS_MAX_ABBREVS, sizeof(bs_abbrev));
                    if (info[info_bid] && info_count[info_bid] < BS_MAX_ABBREVS)
                        info[info_bid][info_count[info_bid]++] = a;
                }
            } else if (sc->abbrev_count < BS_MAX_ABBREVS) {
                sc->abbrevs[sc->abbrev_count++] = a;
            } else {
                r.bad = 1;
            }
            continue;
        }
        {
            uint32_t n = bs_record(&r, id, sc, values, 512);
            if (r.bad) break;
            if (sc->block_id == 0 && n >= 2 && values[0] == 1) {
                info_bid = (uint32_t)values[1];          /* SETBID */
            } else if (sc->block_id == 14 && n >= 3 && (values[0] == 1 || values[0] == 3)) {
                /* VST_ENTRY [valueid, name...] / FNENTRY [valueid, offset, name...] */
                uint32_t start = values[0] == 1 ? 2 : 3;
                char name[96];
                uint32_t len = 0;
                for (i = start; i < n && len + 1 < sizeof(name); i++) name[len++] = (char)values[i];
                name[len] = 0;
                if (len >= 5 && memcmp(name, "xbox.", 5) == 0) {
                    if (!found && first && first_size) {
                        snprintf(first, first_size, "%s", name);
                    }
                    found++;
                }
            }
        }
    }
    for (i = 0; i <= depth && i < BS_MAX_DEPTH; i++) free(stack[i].abbrevs);
    for (i = 0; i < 32; i++) free(info[i]);
    free(values);
    if (count_out) *count_out = found;
    if (found) result = 1;
    else if (r.bad) result = -1;
    return result;
}

int DEVICEX_CALL devicex_dxil_xbox_intrinsics(const void* container, size_t size,
                                              char* first_name, size_t first_size,
                                              uint32_t* count)
{
    const uint8_t* p = (const uint8_t*)container;
    uint32_t parts, i;
    if (count) *count = 0;
    if (first_name && first_size) first_name[0] = 0;
    if (!p || size < 32 || !range_readable(p, size) || memcmp(p, "DXBC", 4) != 0) return -1;
    memcpy(&parts, p + 28, 4);
    if (parts > 64 || 32 + (size_t)parts * 4 > size) return -1;
    for (i = 0; i < parts; i++) {
        uint32_t off, len, bc_off, bc_size;
        memcpy(&off, p + 32 + i * 4, 4);
        if ((size_t)off + 8 + 24 > size || memcmp(p + off, "DXIL", 4) != 0) continue;
        memcpy(&len, p + off + 4, 4);
        /* DxilProgramHeader: version, size, then bitcode header at +8:
         * magic 'DXIL', dxil version, bitcode offset (from +8), bitcode size. */
        memcpy(&bc_off, p + off + 8 + 16, 4);
        memcpy(&bc_size, p + off + 8 + 20, 4);
        if ((size_t)off + 8 + 8 + bc_off + bc_size > size) return -1;
        {
            const uint8_t* bc = p + off + 8 + 8 + bc_off;
            /* A shipped console container wraps native RDNA2 code: the DXIL
             * part's bitcode slot is the literal "NOBC" and the payload at +0x18
             * starts with "XDAT".  Report it distinctly from a malformed DXIL
             * blob so the trace names the real blocker. */
            if (bc_size >= 4 && memcmp(bc, "NOBC", 4) == 0)
                return -2;
            if ((size_t)off + 8 + 0x18 + 4 <= size &&
                memcmp(p + off + 8 + 0x18, "XDAT", 4) == 0)
                return -2;
        }
        return dxil_bitcode_xbox_symbols(p + off + 8 + 8 + bc_off, bc_size, first_name,
                                         first_size, count);
    }
    return -1;
}

/* +0x1F0.  PC: ID3D12Device5::CreateStateObject(desc, riid, ppv).  Xbox:
 * CreateComputePipelineStateX(pDesc, NumExt, pExt, riid, ppv). */
static HRESULT STDMETHODCALLTYPE proxy_slot1f0(void* self_pointer, const void* desc,
                                               const void* a2, const void* a3,
                                               const IID* a4, void** a5)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    int xbox_shape = is_xbox(self) ||
                     (a2 == NULL && a3 == NULL && a4 && range_readable(a4, sizeof(GUID)) &&
                      guid_equal(a4, &devicex_iid_ID3D12PipelineState_v));
    if (!xbox_shape) {
        fn_state_object real = (fn_state_object)self->real_vtable[SLOT_XBOX_COMPUTE_PSO_X];
        void** pc_out = (void**)a3;
        if (!a2 || !range_readable(a2, sizeof(GUID))) {
            return refuse(self, 0x1F0, E_NOTIMPL, ret, NULL, NULL,
                          "+0x1F0 refused: riid (arg 2) is NULL/unreadable and the call is not "
                          "the Xbox compute-PSO shape (wrong argument shape or count)");
        }
        return real(self->real, desc, (const IID*)a2, pc_out);
    }
    if (a2 != NULL || a3 != NULL) {
        return refuse(self, 0x1F0, E_NOTIMPL, ret,
                      a4 && range_readable(a4, sizeof(GUID)) ? a4 : NULL,
                      range_writable(a5, sizeof(void*)) ? a5 : NULL,
                      "T-1F0-COMPUTE-PSO-X refused: NumExtensions=%llu pExtensions=%p "
                      "(extensions are not translated)",
                      (unsigned long long)(uintptr_t)a2, a3);
    }
    if (!a4 || !range_readable(a4, sizeof(GUID)) ||
        !guid_equal(a4, &devicex_iid_ID3D12PipelineState_v)) {
        return refuse(self, 0x1F0, E_NOINTERFACE, ret,
                      a4 && range_readable(a4, sizeof(GUID)) ? a4 : NULL,
                      range_writable(a5, sizeof(void*)) ? a5 : NULL,
                      "T-1F0-COMPUTE-PSO-X refused: riid (arg 4) is not IID_ID3D12PipelineState");
    }
    if (!a5 || !range_writable(a5, sizeof(void*))) {
        return refuse(self, 0x1F0, E_POINTER, ret, a4, NULL,
                      "T-1F0-COMPUTE-PSO-X refused: ppv (arg 5) not writable");
    }
    if (!desc || !range_readable(desc, 0x38)) {
        return refuse(self, 0x1F0, E_POINTER, ret, a4, a5,
                      "T-1F0-COMPUTE-PSO-X refused: desc unreadable");
    }
    {
        static int light_cs_checked = 0;
        static int light_cs_enabled = 0;
        if (!light_cs_checked) {
            const char* env = getenv("DEVICEX_WARP_LIGHT_COMPUTE");
            light_cs_enabled = (env && env[0] >= '1' && env[0] <= '9') ? (env[0] - '0') : 0;
            light_cs_checked = 1;
        }
        if (light_cs_enabled == 1) {
            return diag_compute_pso_get(self, a4, a5);
        }
        if (light_cs_enabled >= 2) {
            uint64_t cs_sz = 0;
            memcpy(&cs_sz, (const unsigned char*)desc + 0x10, sizeof(cs_sz));
            if (cs_sz > 16384ull) return diag_compute_pso_get(self, a4, a5);
        }
    }
    {
        const unsigned char* d = (const unsigned char*)desc;
        const void* code;
        uint64_t code_size;
        char parts[64];
        HRESULT hr;
        memcpy(&code, d + 0x08, sizeof(code));
        memcpy(&code_size, d + 0x10, sizeof(code_size));
        if (!bytecode_has_pc_part(code, code_size, parts, sizeof(parts))) {
            /* Not PC-consumable: the translated-DXIL cache is the only way to
             * build this PSO, and a miss dumps everything needed to make one. */
            return create_compute_pso_common(self, desc, a4, a5, 0x1F0,
                                             DEVICEX_PSO_SOURCE_COMPUTE_X, ret);
        }
        {
            char first[64];
            uint32_t xcount = 0;
            int xbox_ops = devicex_dxil_xbox_intrinsics(code, (size_t)code_size, first,
                                                        sizeof(first), &xcount);
            if (xbox_ops != 0) {
                /* Xbox intrinsics: cache lookup / dump / diagnostic fallback,
                 * never a blind forward. */
                hr = create_compute_pso_common(self, desc, a4, a5, 0x1F0,
                                               DEVICEX_PSO_SOURCE_COMPUTE_X, ret);
                if (SUCCEEDED(hr)) {
                    log_event(self, 0x1F0, hr, ret, a4,
                              "[%s] T-1F0-DXIL-XBOX-INTRINSICS: CS DXIL %llu bytes with %u Xbox "
                              "intrinsic(s) (first %s) resolved through the translated-DXIL cache",
                              is_probe(self) ? "probe" : "strict",
                              (unsigned long long)code_size, xcount, first);
                }
                return hr;
            }
            *a5 = NULL;
            hr = create_compute_pso_common(self, desc, a4, a5, 0x1F0,
                                           DEVICEX_PSO_SOURCE_COMPUTE_X, ret);
            InterlockedIncrement(&self->translations);
            log_event(self, 0x1F0, hr, ret, a4,
                      "[strict] T-1F0-COMPUTE-PSO-X -> PC CreateComputePipelineState (slot 11), "
                      "CS %llu bytes (DXIL, no Xbox intrinsics)", (unsigned long long)code_size);
            return hr;
        }
    }
}

/* ---- Xbox-mode creators: forward exactly, then adapt the child ----------- */

static HRESULT STDMETHODCALLTYPE proxy_create_heap(void* self_pointer, const void* desc,
                                                   const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    uint32_t pc_desc[4] = { 0, 0, 0, 0 };
    const void* use_desc = desc;
    uint32_t raw_flags = 0;
    HRESULT hr;
    if (desc && range_readable(desc, 16)) {
        memcpy(pc_desc, desc, 16);
        raw_flags = pc_desc[2];
        if (is_xbox(self)) {
            pc_desc[2] &= 1u; /* keep only D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE */
            use_desc = pc_desc;
        }
    }
    hr = ((fn_create3)self->real_vtable[SLOT_CREATE_DESCRIPTOR_HEAP])(self->real, use_desc, riid, out);
    if (FAILED(hr) && is_xbox(self) && pc_desc[0] == 0u && pc_desc[1] > 1000000u) {
        uint32_t clamped[4];
        memcpy(clamped, pc_desc, 16);
        clamped[1] = 1000000u;
        hr = ((fn_create3)self->real_vtable[SLOT_CREATE_DESCRIPTOR_HEAP])(self->real, clamped, riid, out);
    }
    if (FAILED(hr)) {
        log_event(self, SLOT_CREATE_DESCRIPTOR_HEAP * 8u, hr, DEVICEX_RETADDR(), riid,
                  "CreateDescriptorHeap failed: type=%u count=%u raw_flags=0x%X hr=0x%08lX",
                  pc_desc[0], pc_desc[1], raw_flags, (unsigned long)hr);
    }
    /* Descriptor shadow heap: create the shadow memory below 4 GiB and give the
     * wrapper the console handle/stride.  Only CBV_SRV_UAV and SAMPLER heaps. */
    if (SUCCEEDED(hr) && out && *out && desc && desc_shadow_on(self) && is_xbox(self) &&
        self->xdesc_ready && range_readable(desc, 16)) {
        uint32_t type = 0;
        uint32_t count = 0;
        memcpy(&type, desc, 4);
        memcpy(&count, (const unsigned char*)desc + 4, 4);
        if (type == 0u || type == 1u) {
            void* shadow = NULL;
            uint32_t stride = 0;
            devicex_xdesc_heap* xh = devicex_xdesc_create_heap(desc, *out, &shadow, &stride);
            if (xh) {
                wrap_out(self, hr, riid, out, KIND_HEAP);
                if (*out) {
                    struct devicex_wrap* wrap = wrap_from_guest(*out);
                    if (wrap) {
                        wrap->xdesc_heap = xh;
                        InterlockedIncrement(&self->desc_shadow_heaps);
                    }
                }
                log_event(self, SLOT_CREATE_DESCRIPTOR_HEAP * 8u, S_OK, DEVICEX_RETADDR(), riid,
                          "[strict] T-HEAP-DESC-SHADOW: heap type %u, %u descriptors -> shadow "
                          "memory %p (console stride %u)", type, count, shadow, stride);
                return hr;
            }
        }
    }
    wrap_out(self, hr, riid, out, KIND_HEAP);
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_queue(void* self_pointer, const void* desc,
                                                    const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    HRESULT hr = ((fn_create3)self->real_vtable[SLOT_CREATE_COMMAND_QUEUE])(self->real, desc, riid, out);
    wrap_out(self, hr, riid, out, KIND_QUEUE);
    if (SUCCEEDED(hr) && out && *out) {
        struct devicex_wrap* wrap = wrap_from_guest(*out);
        if (wrap && desc && range_readable(desc, 4)) {
            uint32_t type = 0;
            memcpy(&type, desc, 4);
            wrap->queue_type = type;
            if (type == 0u) self->present_queue = wrap->real;
        }
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_allocator(void* self_pointer, UINT64 type,
                                                        const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    HRESULT hr = ((fn_create3)self->real_vtable[SLOT_CREATE_COMMAND_ALLOCATOR])(
        self->real, (const void*)(uintptr_t)type, riid, out);
    wrap_out(self, hr, riid, out, KIND_ALLOCATOR);
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_list(void* self_pointer, UINT node, UINT type,
                                                   void* allocator, void* pso,
                                                   const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    struct devicex_wrap* allocator_wrap = wrap_from_guest(allocator);
    HRESULT hr = ((fn_create_list)self->real_vtable[SLOT_CREATE_COMMAND_LIST])(
        self->real, node, type, unwrap_arg(allocator), unwrap_arg(pso), riid, out);
    wrap_out(self, hr, riid, out, KIND_LIST);
    if (SUCCEEDED(hr) && out && *out) {
        struct devicex_wrap* wrap = wrap_from_guest(*out);
        if (wrap) {
            wrap->list_type = type;
            wrap->allocator = allocator_wrap;
            if (allocator_wrap) allocator_wrap->open_lists++;
        }
    } else if (hr == E_INVALIDARG && allocator_wrap && allocator_wrap->open_lists > 0) {
        /* The PC runtime allows only one command list in the recording state
         * per allocator; a console caller that opens several sees E_INVALIDARG.
         * Say so instead of leaving the title with a bare HRESULT. */
        InterlockedIncrement(&self->translations);
        log_event(self, SLOT_CREATE_COMMAND_LIST * 8u, hr, DEVICEX_RETADDR(), riid,
                  "[strict] T-LIST-PER-ALLOCATOR: CreateCommandList refused because %u list(s) "
                  "are still open on this allocator; the PC runtime allows one (close the "
                  "previous list first)", allocator_wrap->open_lists);
    }
    return hr;
}

/* Remember the raw CreateCommandListX descriptor so the mapping is logged once
 * per distinct pattern.  Returns 1 when the pattern is new. */
static int list_x_desc_changed(struct devicex_proxy* self, uint32_t type, uint32_t flags,
                               uint32_t reserved, uint32_t tail)
{
    int changed = 0;
    if (!self) return 0;
    AcquireSRWLockExclusive(&self->lock);
    if (!self->list_x_desc_seen || self->list_x_desc_last[0] != type ||
        self->list_x_desc_last[1] != flags || self->list_x_desc_last[2] != reserved ||
        self->list_x_desc_last[3] != tail) {
        self->list_x_desc_last[0] = type;
        self->list_x_desc_last[1] = flags;
        self->list_x_desc_last[2] = reserved;
        self->list_x_desc_last[3] = tail;
        self->list_x_desc_seen = 1;
        changed = 1;
    }
    ReleaseSRWLockExclusive(&self->lock);
    return changed;
}

/* Device slot 73 (+0x248) CreateCommandListX: this, a 16-byte descriptor,
 * pAllocator, pInitialState, then riid at stack +0x20 and ppCommandList at
 * stack +0x28.  The PC node-mask + type pair is replaced by that descriptor
 * (dword 0 = D3D12_COMMAND_LIST_TYPE, dwords 1/2 console-only, dword 3 zero),
 * and the console carries no node mask, so the PC call uses node 0 - the same
 * node the title's slot-9 CreateCommandAllocator used.  The list is wrapped as
 * KIND_LIST explicitly because the measured Xbox list IID is not a public
 * level, so the IID classification in wrap_out would leave it unwrapped. */
static HRESULT STDMETHODCALLTYPE proxy_create_list_x(void* self_pointer, const void* desc,
                                                     void* allocator, void* pso,
                                                     const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    struct devicex_wrap* allocator_wrap = wrap_from_guest(allocator);
    struct devicex_wrap* wrap = NULL;
    const IID* pc_riid = riid;
    uint32_t node_mask = 0;   /* the console descriptor carries no node mask */
    uint32_t type = 0;
    uint32_t flags = 0;
    uint32_t reserved = 0;
    uint32_t tail = 0;
    HRESULT hr;
    if (!desc || !range_readable(desc, 0x10)) {
        return refuse(self, SLOT_XBOX_CREATE_LIST_X * 8u, E_INVALIDARG, ret, riid, out,
                      "T-248-CREATELIST-X refused: the 16-byte descriptor is NULL or unreadable");
    }
    if (!out || !range_writable(out, sizeof(void*))) {
        return refuse(self, SLOT_XBOX_CREATE_LIST_X * 8u, E_POINTER, ret, riid, NULL,
                      "T-248-CREATELIST-X refused: ppCommandList is not writable");
    }
    *out = NULL;
    if (!riid || !range_readable(riid, sizeof(GUID))) {
        return refuse(self, SLOT_XBOX_CREATE_LIST_X * 8u, E_POINTER, ret, NULL, out,
                      "T-248-CREATELIST-X refused: riid is NULL or unreadable");
    }
    if (!self || !self->real_vtable || self->real_slots <= SLOT_CREATE_COMMAND_LIST) {
        return refuse(self, SLOT_XBOX_CREATE_LIST_X * 8u, E_NOTIMPL, ret, riid, out,
                      "T-248-CREATELIST-X refused: the wrapped PC device has no slot %u",
                      (unsigned)SLOT_CREATE_COMMAND_LIST);
    }
    memcpy(&type, desc, 4);
    memcpy(&flags, (const unsigned char*)desc + 4, 4);
    memcpy(&reserved, (const unsigned char*)desc + 8, 4);
    memcpy(&tail, (const unsigned char*)desc + 12, 4);
    if (tail) {
        return refuse(self, SLOT_XBOX_CREATE_LIST_X * 8u, E_INVALIDARG, ret, riid, out,
                      "T-248-CREATELIST-X refused: descriptor dword 3 is 0x%X, not the "
                      "observed 0", tail);
    }
    if (type > 3u) type = 0u;   /* outside D3D12_COMMAND_LIST_TYPE 0..3 */
    /* The PC device answers public list levels only, so the measured console
     * list IID is created as the base list; the object the runtime returns
     * still implements every level it has, and the wrapper answers the console
     * IID itself. */
    if (is_console_list_iid(riid)) pc_riid = &devicex_list_levels[10].iid;
    hr = ((fn_create_list)self->real_vtable[SLOT_CREATE_COMMAND_LIST])(
        self->real, node_mask, type, unwrap_arg(allocator), unwrap_arg(pso), pc_riid, out);
    if (SUCCEEDED(hr) && *out) {
        wrap = wrap_create(self, *out, KIND_LIST);
        if (!wrap) {
            /* Never hand console code a raw PC list: its vtable is the PC map
             * and the guest writes inline PM4 into the object. */
            ((fn_release)(*(void***)*out)[2])(*out);
            *out = NULL;
            return refuse(self, SLOT_XBOX_CREATE_LIST_X * 8u, E_OUTOFMEMORY, ret, riid, out,
                          "T-248-CREATELIST-X refused: the command list could not be wrapped");
        }
        ((fn_release)(*(void***)*out)[2])(*out);
        *out = wrap;
        wrap->list_type = type;
        wrap->allocator = allocator_wrap;
        if (allocator_wrap) allocator_wrap->open_lists++;
    } else if (hr == E_INVALIDARG && allocator_wrap && allocator_wrap->open_lists > 0) {
        InterlockedIncrement(&self->translations);
        log_event(self, SLOT_XBOX_CREATE_LIST_X * 8u, hr, ret, riid,
                  "[strict] T-LIST-PER-ALLOCATOR: CreateCommandListX refused because %u list(s) "
                  "are still open on this allocator; the PC runtime allows one (close the "
                  "previous list first)", allocator_wrap->open_lists);
    } else if (hr == E_INVALIDARG) {
        /* The list type must match its allocator's type, and the console
         * descriptor's dword 0 is the only source for it. */
        InterlockedIncrement(&self->translations);
        log_event(self, SLOT_XBOX_CREATE_LIST_X * 8u, hr, ret, riid,
                  "T-248-CREATELIST-X: CreateCommandList(nodeMask %u, type %u) failed with "
                  "E_INVALIDARG: the list type may not match the allocator's type", node_mask,
                  type);
    }
    if (list_x_desc_changed(self, type, flags, reserved, tail)) {
        InterlockedIncrement(&self->translations);
        log_event(self, SLOT_XBOX_CREATE_LIST_X * 8u, hr, ret, riid,
                  "[strict] T-248-CREATELIST-X: desc {type %u, +0x4 0x%X, +0x8 0x%X, +0xC 0x%X} "
                  "-> PC slot 12 (nodeMask %u, type %u), riid %s%s", type, flags, reserved, tail,
                  node_mask, type,
                  pc_riid == riid ? "is a public list level" : "is the Xbox list IID -> base",
                  wrap ? " (wrapped)" : "");
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_fence(void* self_pointer, UINT64 initial,
                                                    UINT flags, const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    HRESULT hr = ((fn_create_fence)self->real_vtable[SLOT_CREATE_FENCE])(
        self->real, initial, flags, riid, out);
    wrap_out(self, hr, riid, out, KIND_FENCE);
    return hr;
}

/* Root-signature blob flags (RTS0 part, flags at +20). */
static unsigned char* find_rts0_flags(const unsigned char* blob, size_t size)
{
    uint32_t count, i;
    if (!blob || size < 32 || memcmp(blob, "DXBC", 4) != 0) return NULL;
    memcpy(&count, blob + 28, 4);
    if (count > 64 || 32 + (size_t)count * 4 > size) return NULL;
    for (i = 0; i < count; i++) {
        uint32_t off;
        memcpy(&off, blob + 32 + i * 4, 4);
        if ((size_t)off + 8 + 24 <= size && !memcmp(blob + off, "RTS0", 4)) {
            return (unsigned char*)blob + off + 8 + 20;
        }
    }
    return NULL;
}

static HRESULT STDMETHODCALLTYPE proxy_create_rootsig(void* self_pointer, UINT node,
                                                      const void* blob, SIZE_T size,
                                                      const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    fn_create_rootsig real = (fn_create_rootsig)self->real_vtable[SLOT_CREATE_ROOT_SIGNATURE];
    const unsigned char* flags_at = NULL;
    uint32_t flags = 0;
    HRESULT hr;
    if (blob && size >= 32 && size < (1u << 24) && range_readable(blob, size)) {
        flags_at = find_rts0_flags((const unsigned char*)blob, size);
        if (flags_at) memcpy(&flags, flags_at, 4);
    }
    if (flags_at && (flags & DEVICEX_ROOTSIG_XBOX_BITS)) {
        unsigned char* copy;
        uint32_t masked = flags & ~DEVICEX_ROOTSIG_XBOX_BITS;
        if (!is_probe(self) || (masked & ~DEVICEX_ROOTSIG_PC_BITS)) {
            return refuse(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, E_INVALIDARG, ret, riid, out,
                          "[strict] T-ROOTSIG-XBOX-FLAGS: root-signature blob flags 0x%X carry Xbox bits; refused",
                          flags);
        }
        copy = (unsigned char*)malloc(size);
        if (!copy) return E_OUTOFMEMORY;
        memcpy(copy, blob, size);
        memcpy(copy + (flags_at - (const unsigned char*)blob), &masked, 4);
        /* The RTS0 flags are inside the DXBC container, so the container's MD5
         * (bytes 4..20) no longer matches the bytes.  Recompute it. */
        if (!devicex_dxbc_rehash(copy, size)) {
            free(copy);
            return refuse(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, E_INVALIDARG, ret, riid, out,
                          "[probe] T-ROOTSIG-XBOX-FLAGS: patched blob is not a DXBC container; "
                          "refused (no MD5 to recompute)");
        }
        hr = real(self->real, node, copy, size, riid, out);
        if (SUCCEEDED(hr) && out && range_readable(out, sizeof(void*)) && *out) {
            root_blob_remember(self, *out, copy, size);
        }
        free(copy);
        InterlockedIncrement(&self->translations);
        InterlockedIncrement(&self->probe_translations);
        log_event(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, hr, ret, riid,
                  "[probe] T-ROOTSIG-XBOX-FLAGS: blob flags 0x%X -> 0x%X, DXBC MD5 recomputed",
                  flags, masked);
        return hr;
    }
    hr = real(self->real, node, blob, size, riid, out);
    {
        static volatile LONG rs_ok_count = 0;
        LONG n = InterlockedIncrement(&rs_ok_count);
        if (n <= 5 || FAILED(hr)) {
            log_event(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, hr, ret, riid,
                      "CreateRootSignature #%ld: hr=0x%08lX node=%u size=%llu flags=0x%X",
                      (long)n, (unsigned long)hr, node, (unsigned long long)size, flags);
        }
    }
    if (FAILED(hr)) {
        if (is_probe(self) && (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER) &&
            out && range_writable(out, sizeof(void*))) {
            void* empty_rs = diag_empty_rs_get(self);
            if (empty_rs) {
                ((fn_addref)(*(void***)empty_rs)[1])(empty_rs);
                *out = empty_rs;
                InterlockedIncrement(&self->translations);
                log_event(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, S_OK, ret, riid,
                          "[diag] CreateRootSignature fallback -> empty PC root signature (orig hr=0x%08lX size=%llu flags=0x%X)",
                          (unsigned long)hr, (unsigned long long)size, flags);
                return S_OK;
            }
        }
    }
    if (SUCCEEDED(hr) && out && range_readable(out, sizeof(void*)) && *out &&
        blob && size && size <= DEVICEX_ROOT_BLOB_LIMIT) {
        root_blob_remember(self, *out, blob, size);
    }
    return hr;
}

/* Device slot 25 GetResourceAllocationInfo (Xbox-ABI mode).
 * PC:   (this, pResult, visibleMask, numDescs, pDescs)
 * Xbox: (pResult, this, visibleMask, numDescs, pDescs)  -- T-0C8-ALLOCINFO-SWAP
 * `this` is whichever of the first two arguments is a live proxy (a stack
 * result buffer can never equal a heap-allocated proxy). */
static void* STDMETHODCALLTYPE proxy_alloc_info(void* a, void* b, UINT64 mask, UINT64 count,
                                                const void* descs)
{
    void* ret = DEVICEX_RETADDR();
    struct devicex_proxy* self = live_find(a);
    void* result = b;
    int swapped = 0;
    if (!self) {
        self = live_find(b);
        result = a;
        swapped = 1;
    }
    if (!self) {
        /* neither argument is a proxy: cannot have been called through one */
        return a;
    }
    if (!result || !range_writable(result, ALLOC_INFO_BYTES)) {
        refuse(self, SLOT_GET_RESOURCE_ALLOC_INFO * 8u, E_POINTER, ret, NULL, NULL,
               "GetResourceAllocationInfo refused: the result pointer %p is not writable",
               result);
        return result;
    }
    if (!self->real_vtable || self->real_slots <= SLOT_GET_RESOURCE_ALLOC_INFO) {
        refuse(self, SLOT_GET_RESOURCE_ALLOC_INFO * 8u, E_NOTIMPL, ret, NULL, NULL,
               "GetResourceAllocationInfo refused: the wrapped PC device has no slot %u",
               (unsigned)SLOT_GET_RESOURCE_ALLOC_INFO);
        return result;
    }
    {
        unsigned char fixed_descs[16 * RD_PC_BYTES];
        const void* use_descs = descs;
        uint32_t n = (uint32_t)count;
        if (is_xbox(self) && is_probe(self) && descs && n > 0u && n <= 16u &&
            range_readable(descs, (size_t)n * RD_PC_BYTES)) {
            uint32_t i;
            int all_ok = 1;
            for (i = 0; i < n; i++) {
                desc_fix fix;
                if (FAILED(fix_resource_desc((const unsigned char*)descs + (size_t)i * RD_PC_BYTES,
                                             HEAP_TYPE_DEFAULT, 0, &fix))) {
                    all_ok = 0;
                    break;
                }
                memcpy(fixed_descs + (size_t)i * RD_PC_BYTES, fix.pc, RD_PC_BYTES);
            }
            if (all_ok) use_descs = fixed_descs;
        }
        ((void* (STDMETHODCALLTYPE*)(void*, void*, UINT64, UINT64, const void*))
             self->real_vtable[SLOT_GET_RESOURCE_ALLOC_INFO])(self->real, result, mask, count, use_descs);
        if (is_xbox(self) && is_probe(self)) {
            uint64_t sz = 0;
            memcpy(&sz, result, 8);
            if (sz == ~(uint64_t)0 || sz == 0) {
                uint64_t fallback_sz = 65536u;
                uint64_t fallback_al = 65536u;
                memcpy(result, &fallback_sz, 8);
                memcpy((unsigned char*)result + 8, &fallback_al, 8);
            }
        }
    }
    if (swapped) {
        InterlockedIncrement(&self->translations);
        {
            static volatile LONG c8_log = 0;
            if (InterlockedIncrement(&c8_log) <= 16) {
                log_event(self, SLOT_GET_RESOURCE_ALLOC_INFO * 8u, S_OK, ret, NULL,
                          "[strict] T-0C8-ALLOCINFO-SWAP: Xbox (pResult, this) order -> PC slot 25, %llu desc(s)",
                          (unsigned long long)(uint32_t)count);
            }
        }
    }
    return result;
}

/* Device slot 26 GetCustomHeapProperties.
 * PC:   (this, pResult, nodeMask, heapType)
 * Xbox: (pResult, this, nodeMask, heapType)  -- T-0D0-HEAPPROPS-SWAP
 * The 24-byte D3D12_HEAP_PROPERTIES goes to the hidden result pointer, which
 * the guest also reads back from RAX; `this` is whichever of the two leading
 * arguments is a live proxy (a stack result buffer can never equal one). */
static void* STDMETHODCALLTYPE proxy_heap_props(void* a, void* b, UINT32 node_mask,
                                                UINT32 heap_type)
{
    void* ret = DEVICEX_RETADDR();
    struct devicex_proxy* self = live_find(a);
    unsigned char props[HEAP_PROPS_BYTES];
    void* result = b;
    size_t bytes;
    uint32_t type = 0;
    uint32_t cpu;
    uint32_t pool;
    int synthesised = 0;
    int swapped = 0;
    if (!self) {
        self = live_find(b);
        result = a;
        swapped = 1;
    }
    if (!self) {
        /* neither argument is a proxy: cannot have been called through one */
        return a;
    }
    if (!result || !range_writable(result, HEAP_PROPS_MIN_BYTES)) {
        refuse(self, SLOT_GET_CUSTOM_HEAP_PROPERTIES * 8u, E_POINTER, ret, NULL, NULL,
               "GetCustomHeapProperties refused: the result pointer %p is not writable",
               result);
        return result;
    }
    if (heap_type < HEAP_TYPE_DEFAULT || heap_type > HEAP_TYPE_CUSTOM) heap_type = HEAP_TYPE_DEFAULT;
    memset(props, 0, sizeof(props));
    if (self->real_vtable && self->real_slots > SLOT_GET_CUSTOM_HEAP_PROPERTIES) {
        ((void* (STDMETHODCALLTYPE*)(void*, void*, UINT32, UINT32))
             self->real_vtable[SLOT_GET_CUSTOM_HEAP_PROPERTIES])(self->real, props,
                                                                 node_mask, heap_type);
    }
    memcpy(&type, props, 4);
    if (type != heap_type) {
        cpu = (heap_type == HEAP_TYPE_UPLOAD || heap_type == HEAP_TYPE_READBACK)
                  ? CPU_PAGE_WRITE_BACK
                  : CPU_PAGE_NOT_AVAILABLE;
        pool = MEMORY_POOL_L0;
        memset(props, 0, sizeof(props));
        memcpy(props, &heap_type, 4);
        memcpy(props + 4, &cpu, 4);
        memcpy(props + 8, &pool, 4);
        memcpy(props + 0x0C, &node_mask, 4);
        memcpy(props + 0x10, &node_mask, 4);
        synthesised = 1;
    }
    bytes = range_writable(result, HEAP_PROPS_BYTES) ? HEAP_PROPS_BYTES : HEAP_PROPS_MIN_BYTES;
    memcpy(result, props, bytes);
    InterlockedIncrement(&self->translations);
    if (InterlockedCompareExchange(&self->heap_props_logged, 1, 0) == 0) {
        log_event(self, SLOT_GET_CUSTOM_HEAP_PROPERTIES * 8u, S_OK, ret, NULL,
                  "[strict] T-0D0-HEAPPROPS-SWAP: %s order, nodeMask %u, "
                  "heap type %u -> %u-byte D3D12_HEAP_PROPERTIES %s (first call, later calls "
                  "counted only)", swapped ? "Xbox (pResult, this)" : "PC (this, pResult)",
                  node_mask, heap_type, (unsigned)bytes,
                  synthesised ? "synthesised" : "from the PC device");
    }
    return result;
}

/* Device slot 108 (+0x360) GetResourceAllocationInfo2 (Xbox-ABI mode).
 * Xbox: (pResult, this, visibleMask, numDescs, pDescs, pInfo1)
 * PC slot 68 writes the 16-byte D3D12_RESOURCE_ALLOCATION_INFO and one 0x18-byte
 * D3D12_RESOURCE_ALLOCATION_INFO1 per descriptor. */
static void* STDMETHODCALLTYPE proxy_alloc_info2(void* a, void* b, UINT64 mask, UINT64 count,
                                                 const void* descs, void* info1)
{
    void* ret = DEVICEX_RETADDR();
    struct devicex_proxy* self = live_find(a);
    void* result = b;
    uint32_t capacity;
    int swapped = 0;
    if (!self) {
        self = live_find(b);
        result = a;
        swapped = 1;
    }
    if (!self) {
        /* neither argument is a proxy: cannot have been called through one */
        return a;
    }
    if (!result || !range_writable(result, ALLOC_INFO_BYTES)) {
        refuse(self, SLOT_XBOX_ALLOC_INFO2_X * 8u, E_POINTER, ret, NULL, NULL,
               "GetResourceAllocationInfo2 refused: the result pointer %p is not writable",
               result);
        return result;
    }
    capacity = (uint32_t)count;
    if (capacity > 64u) capacity = 64u;
    if (capacity && info1 &&
        !range_writable(info1, (size_t)capacity * ALLOC_INFO1_BYTES)) {
        refuse(self, SLOT_XBOX_ALLOC_INFO2_X * 8u, E_POINTER, ret, NULL, NULL,
               "GetResourceAllocationInfo2 refused: the %u-record D3D12_RESOURCE_ALLOCATION_INFO1 "
               "buffer is not writable", capacity);
        return result;
    }
    if (!self->real_vtable) {
        refuse(self, SLOT_XBOX_ALLOC_INFO2_X * 8u, E_NOTIMPL, ret, NULL, NULL,
               "GetResourceAllocationInfo2 refused: the wrapped device has no vtable");
        return result;
    }
    if (self->real_slots > SLOT_GET_RESOURCE_ALLOC_INFO2) {
        unsigned char fixed_descs1[16 * 0x48];
        const void* use_descs = descs;
        uint32_t n = capacity;
        if (is_xbox(self) && is_probe(self) && descs && n > 0u && n <= 16u &&
            range_readable(descs, (size_t)n * RD_PC_SIZE)) {
            uint32_t i;
            int all_ok = 1;
            memset(fixed_descs1, 0, sizeof(fixed_descs1));
            for (i = 0; i < n; i++) {
                desc_fix fix;
                if (FAILED(fix_resource_desc((const unsigned char*)descs + (size_t)i * 0x48u,
                                             HEAP_TYPE_DEFAULT, 0, &fix))) {
                    /* Try RD_PC_SIZE stride if caller passed D3D12_RESOURCE_DESC */
                    if (FAILED(fix_resource_desc((const unsigned char*)descs + (size_t)i * RD_PC_SIZE,
                                                 HEAP_TYPE_DEFAULT, 0, &fix))) {
                        all_ok = 0;
                        break;
                    }
                }
                memcpy(fixed_descs1 + (size_t)i * 0x48u, fix.pc, RD_PC_BYTES);
            }
            if (all_ok) use_descs = fixed_descs1;
        }
        ((void* (STDMETHODCALLTYPE*)(void*, void*, UINT32, UINT32, const void*, void*))
             self->real_vtable[SLOT_GET_RESOURCE_ALLOC_INFO2])(self->real, result,
                                                               (UINT32)mask, (UINT32)count,
                                                               use_descs, info1);
        if (is_xbox(self) && is_probe(self)) {
            uint64_t sz = 0;
            memcpy(&sz, result, 8);
            if (sz == ~(uint64_t)0 || sz == 0) {
                uint64_t fallback_sz = 65536u;
                uint64_t fallback_al = 65536u;
                uint32_t i;
                memcpy(result, &fallback_sz, 8);
                memcpy((unsigned char*)result + 8, &fallback_al, 8);
                if (info1 && capacity) {
                    for (i = 0; i < capacity; i++) {
                        unsigned char* rec = (unsigned char*)info1 + (size_t)i * ALLOC_INFO1_BYTES;
                        uint64_t off = (uint64_t)i * fallback_sz;
                        memcpy(rec, &off, 8);
                        memcpy(rec + 8, &fallback_al, 8);
                        memcpy(rec + 16, &fallback_sz, 8);
                    }
                }
            }
        }
    } else if (self->real_slots > SLOT_GET_RESOURCE_ALLOC_INFO) {
        /* The wrapped device predates ID3D12Device8: answer one descriptor at a
         * time from slot 25 so every record carries the PC size and alignment. */
        uint64_t total = 0;
        uint64_t alignment = 0;
        uint32_t i;
        memset(result, 0, ALLOC_INFO_BYTES);
        for (i = 0; i < capacity; i++) {
            unsigned char one[ALLOC_INFO_BYTES];
            const unsigned char* desc = NULL;
            uint64_t at;
            uint64_t size = 0;
            uint64_t align = 0;
            if (!descs) break;
            desc = (const unsigned char*)descs + (size_t)i * RD_PC_SIZE;
            if (!range_readable(desc, RD_PC_BYTES)) break;
            memset(one, 0, sizeof(one));
            ((void* (STDMETHODCALLTYPE*)(void*, void*, UINT64, UINT64, const void*))
                 self->real_vtable[SLOT_GET_RESOURCE_ALLOC_INFO])(
                self->real, one, mask, 1u, desc);
            memcpy(&size, one, 8);
            memcpy(&align, one + 8, 8);
            at = total;
            if (align > 1u) at = (total + align - 1u) & ~(align - 1u);
            if (info1) {
                unsigned char* record = (unsigned char*)info1 + (size_t)i * ALLOC_INFO1_BYTES;
                if (range_writable(record, ALLOC_INFO1_BYTES)) {
                    memcpy(record, &at, 8);
                    memcpy(record + 8, &align, 8);
                    memcpy(record + 16, &size, 8);
                }
            }
            total = at + size;
            if (align > alignment) alignment = align;
        }
        memcpy(result, &total, 8);
        memcpy((unsigned char*)result + 8, &alignment, 8);
    } else {
        refuse(self, SLOT_XBOX_ALLOC_INFO2_X * 8u, E_NOTIMPL, ret, NULL, NULL,
               "GetResourceAllocationInfo2 refused: the wrapped PC device has no slot %u or %u",
               (unsigned)SLOT_GET_RESOURCE_ALLOC_INFO2, (unsigned)SLOT_GET_RESOURCE_ALLOC_INFO);
        return result;
    }
    InterlockedIncrement(&self->translations);
    log_event(self, SLOT_XBOX_ALLOC_INFO2_X * 8u, S_OK, ret, NULL,
              "[strict] T-360-ALLOCINFO2-SWAP: %s order -> PC slot %u, %u desc(s)",
              swapped ? "Xbox (pResult, this)" : "PC (this, pResult)",
              (unsigned)SLOT_GET_RESOURCE_ALLOC_INFO2, capacity);
    return result;
}

/* ---- creation ------------------------------------------------------------- */

/* Largest readable prefix of a caller record, so a scan never reads past it. */
static size_t readable_window(const void* pointer, size_t maximum)
{
    size_t size = maximum;
    if (!pointer) return 0;
    while (size >= 16u) {
        if (range_readable(pointer, size)) return size;
        size -= 8u;
    }
    return range_readable(pointer, size) ? size : 0;
}

/* Shared compute-PSO path for PC slot 11 and Xbox +0x1F0. */
static HRESULT create_compute_pso_common(struct devicex_proxy* self, const void* desc,
                                         const IID* riid, void** out,
                                         uint32_t slot_offset, uint32_t source, void* ret)
{
    fn_create3 real = (fn_create3)self->real_vtable[SLOT_CREATE_COMPUTE_PSO];
    unsigned char* copy;
    size_t window;
    pso_slot slots[PSO_MAX_SLOTS];
    uint32_t slot_count;
    HRESULT hr = S_OK;
    int substituted = 0;
    int diag = 0;
    int logical = 0;
    char why[256];
    if (!desc || !range_readable(desc, 0x20)) {
        return real(self->real, desc, riid, out);
    }
    window = readable_window(desc, 0x38);
    if (!window) return real(self->real, desc, riid, out);
    copy = (unsigned char*)malloc(window);
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, desc, window);
    slot_count = scan_shader_slots(copy, window, slots, PSO_MAX_SLOTS);
    why[0] = '\0';
    if (is_xbox(self) && slot_count) {
        if (!pso_resolve(self, source, slot_offset, ret, copy, window, slots, slot_count,
                         *(void**)desc, NULL, NULL, &hr, &substituted, &diag, &logical, why,
                         sizeof(why))) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, slot_offset, E_NOTIMPL, ret, riid, out,
                          "PSO refused: %s", why);
        }
    }
    if (logical) {
        /* A --logical-hlsl module declares the space-7 ABI, so it must be
         * created with the binder's unified root signature.  A host that
         * installed its own signature overrides it. */
        void* root = logical_root_signature_for(self);
        if (!root) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, slot_offset, E_NOTIMPL, ret, riid, out,
                          "logical-HLSL PSO refused: no logical root signature "
                          "(DEVICEX_FLAG_LOGICAL_HLSL is off or the binder failed)");
        }
        memcpy(copy, &root, sizeof(void*));
        if (window > 24) {
            size_t tail = window - 24;
            if (tail > 32) tail = 32;
            memset(copy + 24, 0, tail);
        }
#if defined(DEVICEX_HAVE_LOGICAL)
        InterlockedIncrement(&self->logical_psos);
#endif
    }
    if (diag) {
        hr = diag_compute_pso_get(self, riid, out);
    } else {
        if (!logical) {
            void* unwrapped_rs = unwrap_arg(*(void**)copy);
            memcpy(copy, &unwrapped_rs, sizeof(void*));
        }
        hr = real(self->real, copy, riid, out);
        if (FAILED(hr) && (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER)) {
            hr = diag_compute_pso_get(self, riid, out);
            diag = 1;
        }
    }
    if (slot_count) {
        pso_record_success(self, source, slot_offset, ret, slots, slot_count,
                           *(void**)desc, (SUCCEEDED(hr) && out) ? *out : NULL, hr,
                           substituted, diag, logical);
    }
    free(copy);
    if (substituted) {
        InterlockedIncrement(&self->translations);
        log_event(self, slot_offset, hr, ret, riid,
                  "[%s] PSO rebuilt from the translated-DXIL cache (%u stage%s)%s%s",
                  diag ? "diag" : "strict", slot_count, slot_count == 1 ? "" : "s",
                  diag ? "; diagnostic fallback shader" : "",
                  logical ? "; logical-HLSL root signature" : "");
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_compute_pso(void* self_pointer,
                                                          const void* desc,
                                                          const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    return create_compute_pso_common(self, desc, riid, out,
                                     SLOT_CREATE_COMPUTE_PSO * 8u,
                                     DEVICEX_PSO_SOURCE_COMPUTE, DEVICEX_RETADDR());
}

/* Shared graphics-PSO path for PC slot 10 and Xbox +0x1E0. */
static HRESULT create_graphics_pso_common(struct devicex_proxy* self, const void* desc,
                                          const IID* riid, void** out,
                                          uint32_t slot_offset, uint32_t source, void* ret)
{
    fn_create3 real = (fn_create3)self->real_vtable[SLOT_CREATE_GRAPHICS_PSO];
    unsigned char* copy;
    size_t window;
    pso_slot slots[PSO_MAX_SLOTS];
    uint32_t slot_count;
    HRESULT hr = S_OK;
    int substituted = 0;
    int diag = 0;
    int logical = 0;
    char why[256];
    if (!desc || !range_readable(desc, 0x20)) {
        return real(self->real, desc, riid, out);
    }
    window = readable_window(desc, 0x290);
    if (!window) return real(self->real, desc, riid, out);
    copy = (unsigned char*)malloc(window);
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, desc, window);
    slot_count = scan_shader_slots(copy, window, slots, PSO_MAX_SLOTS);
    why[0] = '\0';
    if (is_xbox(self) && slot_count) {
        if (!pso_resolve(self, source, slot_offset, ret, copy, window, slots, slot_count,
                         *(void**)desc, NULL, NULL, &hr, &substituted, &diag, &logical, why,
                         sizeof(why))) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, slot_offset, E_NOTIMPL, ret, riid, out,
                          "graphics PSO refused: %s", why);
        }
    }
    if (logical) {
        void* root = logical_root_signature_for(self);
        if (!root) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, slot_offset, E_NOTIMPL, ret, riid, out,
                          "logical-HLSL graphics PSO refused: no logical root signature "
                          "(DEVICEX_FLAG_LOGICAL_HLSL is off or the binder failed)");
        }
        memcpy(copy, &root, sizeof(void*));
#if defined(DEVICEX_HAVE_LOGICAL)
        InterlockedIncrement(&self->logical_psos);
#endif
    }
    if (diag) {
        static volatile LONG diag_stream_log = 0;
        hr = diag_graphics_pso_get(self, riid, out);
        if (InterlockedIncrement(&diag_stream_log) <= 16) {
            uint64_t sz0 = slot_count > 0 ? slots[0].size : 0ull;
            uint64_t sz1 = slot_count > 1 ? slots[1].size : 0ull;
            log_event(self, 0x2B0, hr, NULL, riid,
                      "pso_stream.diag #%ld: slots=%u sz0=%llu sz1=%llu",
                      (long)diag_stream_log, slot_count,
                      (unsigned long long)sz0, (unsigned long long)sz1);
        }
    } else {
        if (!logical) {
            void* unwrapped_rs = unwrap_arg(*(void**)copy);
            memcpy(copy, &unwrapped_rs, sizeof(void*));
        }
        hr = real(self->real, copy, riid, out);
    }
    if (slot_count) {
        pso_record_success(self, source, slot_offset, ret, slots, slot_count,
                           *(void**)desc, (SUCCEEDED(hr) && out) ? *out : NULL, hr,
                           substituted, diag, logical);
    }
    free(copy);
    if (substituted) {
        InterlockedIncrement(&self->translations);
        log_event(self, slot_offset, hr, ret, riid,
                  "[%s] graphics PSO rebuilt from the translated-DXIL cache (%u stage%s)%s",
                  diag ? "diag" : "strict", slot_count, slot_count == 1 ? "" : "s",
                  logical ? "; logical-HLSL root signature" : "");
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_graphics_pso(void* self_pointer,
                                                           const void* desc,
                                                           const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    return create_graphics_pso_common(self, desc, riid, out,
                                      SLOT_CREATE_GRAPHICS_PSO * 8u,
                                      DEVICEX_PSO_SOURCE_GRAPHICS, DEVICEX_RETADDR());
}

/* Xbox +0x1E0 CreateGraphicsPipelineStateX: (pDesc, NumExt, pExt, riid, ppv). */
static HRESULT STDMETHODCALLTYPE proxy_slot1e0(void* self_pointer, const void* desc,
                                               UINT64 num_ext, const void* ext,
                                               const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    if (num_ext != 0 || ext != NULL) {
        return refuse(self, 0x1E0, E_NOTIMPL, ret, riid, out,
                      "T-1E0-GRAPHICS-PSO-X refused: NumExtensions=%llu pExtensions=%p "
                      "(pipeline extensions are not translated)",
                      (unsigned long long)num_ext, ext);
    }
    if (!riid || !range_readable(riid, sizeof(GUID)) ||
        !guid_equal(riid, &devicex_iid_ID3D12PipelineState_v)) {
        return refuse(self, 0x1E0, E_NOINTERFACE, ret,
                      riid && range_readable(riid, sizeof(GUID)) ? riid : NULL, out,
                      "T-1E0-GRAPHICS-PSO-X refused: riid is not IID_ID3D12PipelineState");
    }
    if (!out || !range_writable(out, sizeof(void*))) {
        return refuse(self, 0x1E0, E_POINTER, ret, riid, NULL,
                      "T-1E0-GRAPHICS-PSO-X refused: ppv is not writable");
    }
    *out = NULL;
    return create_graphics_pso_common(self, desc, riid, out, 0x1E0,
                                      DEVICEX_PSO_SOURCE_GRAPHICS, ret);
}

/* Record what the proxy knows about a freshly created resource wrapper. */
static void wrap_record_resource(struct devicex_proxy* self, void** out,
                                 const void* desc, uint64_t state, uint32_t kind)
{
    struct devicex_wrap* wrap;
    if (!self || !out || !range_readable(out, sizeof(void*)) || !*out) return;
    wrap = wrap_from_guest(*out);
    if (!wrap) return;
    wrap->res.kind = kind;
    wrap->res.pc = wrap->real;
    wrap->res.initial_state = (uint32_t)state;
    wrap->res.pc_state = (uint32_t)state;
    wrap->res.state_known = 1;
    wrap->res_first_use = 0;
    if (desc && range_readable(desc, RD_PC_BYTES)) {
        const unsigned char* d = (const unsigned char*)desc;
        memcpy(&wrap->res.dimension, d + RD_DIMENSION, 4);
        memcpy(&wrap->res.xbox_layout, d + RD_LAYOUT, 4);
        wrap->res.pc_layout = wrap->res.xbox_layout;
        memcpy(&wrap->res.format, d + RD_FORMAT, 4);
        memcpy(&wrap->res.width, d + RD_WIDTH, 8);
        memcpy(&wrap->res.height, d + RD_HEIGHT, 4);
        memcpy(&wrap->res.flags, d + RD_FLAGS, 4);
    }
    {
        UINT64 (*gpu_va_of)(void*) = (UINT64 (STDMETHODCALLTYPE*)(void*))(*(void***)wrap->real)[11];
        wrap->res.pc_gpu_va = gpu_va_of(wrap->real);
    }
    /* Register committed buffers with the descriptor-shadow registry under the
     * PC GPU VA (the address a V# is expected to name for a non-placed buffer;
     * an ASSUMED mapping, documented in the README). */
    if (desc_shadow_on(self) && wrap->res.dimension == 1u && wrap->res.pc_gpu_va) {
        devicex_xdesc_register_buffer(wrap->res.pc_gpu_va, wrap->res.width, wrap->real,
                                      wrap->res.pc_gpu_va);
        wrap->xdesc_console_addr = wrap->res.pc_gpu_va;
    }
}

/* ---- descriptor creation (unwrap + placed-allocation offset) ----------- */

/* Device slot 15 GetDescriptorHandleIncrementSize: the console computes slot
 * addresses with 32 (CBV_SRV_UAV) / 16 (SAMPLER), not the host's increment. */
static uint32_t STDMETHODCALLTYPE proxy_get_increment(void* self_pointer, uint32_t type)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    if (desc_shadow_on(self) && (type == 0u || type == 1u))
        return devicex_xdesc_increment(type);
    if (self->real_slots <= 15u) return 0;
    return ((uint32_t (STDMETHODCALLTYPE*)(void*, uint32_t))
                self->real_vtable[15])(self->real, type);
}

/* Device slot 22 CreateSampler: map a console handle to its native slot. */
static HRESULT STDMETHODCALLTYPE proxy_create_sampler(void* self_pointer, const void* desc,
                                                      devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    devicex_cpu_handle native = map_desc_handle(self, handle);
    ((void (STDMETHODCALLTYPE*)(void*, const void*, devicex_cpu_handle))
         self->real_vtable[22])(self->real, desc, native);
    devicex_xdesc_native_cpu_commit((uint64_t)handle.ptr);
    return S_OK;
}

/* Xbox device +0x250/+0x258 (74/75): Register/UnregisterPagePoolX.  The
 * console page pool is a guest VA the title later passes to queue slot 31;
 * the handle is opaque, so the VA is a valid stable handle. */
static HRESULT STDMETHODCALLTYPE proxy_register_page_pool(void* self_pointer,
                                                          UINT64 gpu_va, UINT32 pages,
                                                          UINT64* out_handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    if (!self) return E_POINTER;
    if (!gpu_va || !pages) {
        return refuse(self, 74u * 8u, E_INVALIDARG, DEVICEX_RETADDR(),
                      NULL, NULL,
                      "RegisterPagePoolX refused: VA 0x%llX pages %u",
                      (unsigned long long)gpu_va, pages);
    }
    if (!out_handle || !range_writable(out_handle, sizeof(*out_handle)))
        return E_POINTER;
    *out_handle = gpu_va;
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE proxy_unregister_page_pool(void* self_pointer,
                                                            UINT64 handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    (void)self;
    (void)handle;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE proxy_create_sampler_x(void* self_pointer, const void* desc,
                                                        devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    if (!self || !self->real) return E_POINTER;
    if (!desc || !range_readable(desc, 0x34)) {
        return refuse(self, 61u * 8u, E_INVALIDARG, DEVICEX_RETADDR(), NULL, NULL,
                      "CreateSamplerX refused: descriptor is NULL or shorter than the "
                      "0x34-byte PC D3D12_SAMPLER_DESC prefix");
    }
    return proxy_create_sampler(self_pointer, desc, handle);
}

static uint64_t g_dyn_desc_page = 0;

static HRESULT STDMETHODCALLTYPE proxy_create_cbv(void* self_pointer,
                                                  const devicex_cbv_desc* desc,
                                                  devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    devicex_cbv_desc copy;
    struct devicex_wrap* resource = NULL;
    uint64_t pc_va;
    devicex_cpu_handle native = map_desc_handle(self, handle);
    if (!native.ptr) return S_OK;
    if (!desc || !range_readable(desc, sizeof(copy))) {
        ((void (STDMETHODCALLTYPE*)(void*, const void*, devicex_cpu_handle))
             self->real_vtable[17])(self->real, desc, native);
        devicex_xdesc_native_cpu_commit((uint64_t)handle.ptr);
        return S_OK;
    }
    copy = *desc;
    pc_va = translate_va(self, copy.buffer_location, &resource);
    if (resource) wrap_mark_pending(self, resource);
    if (pc_va) {
        copy.buffer_location = pc_va & ~255ull;
    } else if (is_xbox(self) && is_probe(self) && copy.buffer_location != 0) {
        static volatile LONG cbv_unmapped_logged = 0;
        if (InterlockedIncrement(&cbv_unmapped_logged) <= 4) {
            log_event(self, 17u * 8u, S_OK, DEVICEX_RETADDR(), NULL,
                      "[probe] CreateConstantBufferView: untranslated VA 0x%llX size=%u handle=0x%llX->0x%llX -> NULL CBV",
                      (unsigned long long)copy.buffer_location, (unsigned)copy.size_in_bytes,
                      (unsigned long long)handle.ptr, (unsigned long long)native.ptr);
        }
        copy.buffer_location = 0;
        copy.size_in_bytes = 0;
    }
    if (copy.size_in_bytes) {
        copy.size_in_bytes = (copy.size_in_bytes + 255u) & ~255u;
        if (copy.size_in_bytes > 65536u) copy.size_in_bytes = 65536u;
        if (resource && copy.buffer_location && resource->res.pc_gpu_va && resource->res.xmem_size) {
            uint64_t end = resource->res.pc_gpu_va + resource->res.xmem_size;
            if (copy.buffer_location >= end || end - copy.buffer_location < 256ull) {
                copy.buffer_location = 0;
                copy.size_in_bytes = 0;
            } else if (copy.buffer_location + copy.size_in_bytes > end) {
                uint64_t avail = (end - copy.buffer_location) & ~255ull;
                copy.size_in_bytes = (uint32_t)(avail > 65536ull ? 65536ull : avail);
            }
        }
    }
    if (desc->buffer_location && !devicex_xdesc_is_shadow((uint64_t)handle.ptr) &&
        translate_va(self, (uint64_t)handle.ptr, NULL) != 0 &&
        range_writable((void*)(uintptr_t)handle.ptr, 16)) {
        /* Raw guest GPU VA descriptor (not in a D3D12DescriptorHeap): write V# directly,
         * do NOT let PC D3D12 corrupt raw guest memory with a host descriptor. */
        uint32_t vdesc[4];
        static volatile LONG cbv_raw_log = 0;
        vdesc[0] = (uint32_t)desc->buffer_location;
        vdesc[1] = (uint32_t)((desc->buffer_location >> 32) & 0xFFFFu) | (16u << 16); /* CBV V#: stride 16 (float4) */
        vdesc[2] = desc->size_in_bytes ? (desc->size_in_bytes + 15u) / 16u : 0x0FFFFFFFu;
        vdesc[3] = 0x11014FACu;
        memcpy((void*)(uintptr_t)handle.ptr, vdesc, 16);
        if (InterlockedIncrement(&cbv_raw_log) <= 16) {
            log_event(self, 17u * 8u, S_OK, NULL, NULL,
                      "CreateCBV.raw_vdesc #%ld: guest_va=0x%llx sz=%u handle=0x%llx",
                      (long)cbv_raw_log, (unsigned long long)desc->buffer_location,
                      (unsigned)desc->size_in_bytes, (unsigned long long)handle.ptr);
        }
        return S_OK;
    }
    ((void (STDMETHODCALLTYPE*)(void*, const void*, devicex_cpu_handle))
         self->real_vtable[17])(self->real, &copy, native);
    devicex_xdesc_native_cpu_commit((uint64_t)handle.ptr);
    if (desc->buffer_location && devicex_xdesc_is_shadow((uint64_t)handle.ptr) &&
        range_writable((void*)(uintptr_t)handle.ptr, 16)) {
        uint32_t vdesc[4];
        static volatile LONG cbv_wlog = 0;
        vdesc[0] = (uint32_t)desc->buffer_location;
        vdesc[1] = (uint32_t)((desc->buffer_location >> 32) & 0xFFFFu) | (16u << 16); /* CBV V#: stride 16 (float4) */
        vdesc[2] = desc->size_in_bytes ? (desc->size_in_bytes + 15u) / 16u : 0x0FFFFFFFu;
        vdesc[3] = 0x11014FACu;
        memcpy((void*)(uintptr_t)handle.ptr, vdesc, 16);
        if (InterlockedIncrement(&cbv_wlog) <= 12) {
            float fl[4] = {0};
            if (cbv_wlog == 2) g_dyn_desc_page = (uint64_t)handle.ptr & ~0xFFFFull;
            if (range_readable((const void*)(uintptr_t)desc->buffer_location, 16)) {
                memcpy(fl, (const void*)(uintptr_t)desc->buffer_location, 16);
            }
            log_event(self, 17u * 8u, S_OK, NULL, NULL,
                      "CreateCBV.vdesc #%ld: guest_va=0x%llx sz=%u handle=0x%llx f=[%.4g,%.4g,%.4g,%.4g]",
                      (long)cbv_wlog, (unsigned long long)desc->buffer_location,
                      (unsigned)desc->size_in_bytes, (unsigned long long)handle.ptr,
                      (double)fl[0], (double)fl[1], (double)fl[2], (double)fl[3]);
        }
    } else {
        static volatile LONG cbv_skip_log = 0;
        if (InterlockedIncrement(&cbv_skip_log) <= 12) {
            log_event(self, 17u * 8u, S_OK, NULL, NULL,
                      "CreateCBV.skip #%ld: guest_va=0x%llx sz=%u handle=0x%llx sh=%d",
                      (long)cbv_skip_log, (unsigned long long)desc->buffer_location,
                      (unsigned)desc->size_in_bytes, (unsigned long long)handle.ptr,
                      devicex_xdesc_is_shadow((uint64_t)handle.ptr));
        }
    }
    return S_OK;
}

static HRESULT create_buffer_view_common(struct devicex_proxy* self, uint32_t slot,
                                         void* resource_guest, void* counter_guest,
                                         const void* desc, devicex_cpu_handle handle,
                                         uint32_t kind)
{
    struct devicex_wrap* resource = wrap_from_guest(resource_guest);
    void* real_resource = unwrap_arg(resource_guest);
    void* real_counter = unwrap_arg(counter_guest);
    unsigned char stack[0x40];
    void* copy = stack;
    size_t size = 0;
    uint32_t dimension = 0;
    uint64_t first_element = 0;
    uint32_t num_elements = 0;
    uint32_t stride = 0;
    HRESULT adjust = S_OK;
    devicex_cpu_handle orig_handle = handle;
    {
        static volatile LONG view_log = 0;
        static volatile LONG view_dyn = 0;
        int is_dyn = (g_dyn_desc_page && ((uint64_t)orig_handle.ptr & ~0xFFFFull) == g_dyn_desc_page);
        if ((is_dyn && InterlockedIncrement(&view_dyn) <= 16) ||
            InterlockedIncrement(&view_log) <= 6) {
            log_event(self, slot * 8u, S_OK, NULL, NULL,
                      "CreateView #%ld(dyn=%d): kind=%u res=%p(gva=0x%llx) desc=%p handle=0x%llx sh=%d",
                      (long)(is_dyn ? view_dyn : view_log), is_dyn, kind, resource_guest,
                      resource ? (unsigned long long)resource->res.guest : 0ull,
                      desc, (unsigned long long)orig_handle.ptr,
                      devicex_xdesc_is_shadow((uint64_t)orig_handle.ptr));
        }
    }
    /* Descriptor shadow: write the native view into the slot the console handle
     * maps to, not into the shadow bytes. */
    if (!desc) {
        handle = map_desc_handle(self, handle);
        if (kind == 0) {
            ((void (STDMETHODCALLTYPE*)(void*, void*, const void*, devicex_cpu_handle))
                 self->real_vtable[slot])(self->real, real_resource, NULL, handle);
        } else {
            ((void (STDMETHODCALLTYPE*)(void*, void*, void*, const void*,
                                        devicex_cpu_handle))
                 self->real_vtable[slot])(self->real, real_resource, real_counter, NULL,
                                          handle);
        }
        devicex_xdesc_native_cpu_commit((uint64_t)orig_handle.ptr);
        if (kind == 0 && resource && resource->res.dimension != 1u &&
            devicex_xdesc_is_shadow((uint64_t)orig_handle.ptr) &&
            range_writable((void*)(uintptr_t)orig_handle.ptr, 32)) {
            uint32_t tdesc[8];
            tdesc[0] = 0x54325352u; /* "RS2T" CreateSRV Texture tag (NULL desc) */
            tdesc[1] = (uint32_t)(uintptr_t)resource;
            tdesc[2] = (uint32_t)resource->res.width;
            tdesc[3] = resource->res.height;
            tdesc[4] = resource->res.format;
            tdesc[5] = 4u | (5768u << 8);
            tdesc[6] = (uint32_t)resource->res.xmem_gpu_va;
            tdesc[7] = (uint32_t)(resource->res.xmem_gpu_va >> 32);
            memcpy((void*)(uintptr_t)orig_handle.ptr, tdesc, 32);
        }
        return S_OK;
    }
    size = kind == 0 ? sizeof(devicex_srv_desc) : sizeof(devicex_uav_desc);
    if (!range_readable(desc, size)) {
        handle = map_desc_handle(self, handle);
        if (kind == 0) {
            ((void (STDMETHODCALLTYPE*)(void*, void*, const void*, devicex_cpu_handle))
                 self->real_vtable[slot])(self->real, real_resource, desc, handle);
        } else {
            ((void (STDMETHODCALLTYPE*)(void*, void*, void*, const void*,
                                        devicex_cpu_handle))
                 self->real_vtable[slot])(self->real, real_resource, real_counter, desc,
                                          handle);
        }
        devicex_xdesc_native_cpu_commit((uint64_t)orig_handle.ptr);
        if (kind == 0 && resource && resource->res.dimension != 1u &&
            devicex_xdesc_is_shadow((uint64_t)orig_handle.ptr) &&
            range_writable((void*)(uintptr_t)orig_handle.ptr, 32)) {
            uint32_t tdesc[8];
            tdesc[0] = 0x54325352u; /* "RS2T" CreateSRV Texture tag (NULL desc) */
            tdesc[1] = (uint32_t)(uintptr_t)resource;
            tdesc[2] = (uint32_t)resource->res.width;
            tdesc[3] = resource->res.height;
            tdesc[4] = resource->res.format;
            tdesc[5] = 4u | (5768u << 8);
            tdesc[6] = (uint32_t)resource->res.xmem_gpu_va;
            tdesc[7] = (uint32_t)(resource->res.xmem_gpu_va >> 32);
            memcpy((void*)(uintptr_t)orig_handle.ptr, tdesc, 32);
        }
        return S_OK;
    }
    memcpy(stack, desc, size);
    if (resource) wrap_mark_pending(self, resource);
    if (kind == 0) {
        devicex_srv_desc* srv = (devicex_srv_desc*)copy;
        dimension = srv->dimension;
        first_element = srv->first_element;
        num_elements = srv->num_elements;
        stride = srv->structure_stride;
        if (resource) {
            adjust = adjust_buffer_view(resource, dimension, srv->format,
                                        &first_element, &num_elements, stride,
                                        "CreateShaderResourceView");
            if (FAILED(adjust)) return adjust;
            srv->first_element = first_element;
        }
    } else {
        devicex_uav_desc* uav = (devicex_uav_desc*)copy;
        dimension = uav->dimension;
        first_element = uav->first_element;
        num_elements = uav->num_elements;
        stride = uav->structure_stride;
        if (resource) {
            adjust = adjust_buffer_view(resource, dimension, uav->format,
                                        &first_element, &num_elements, stride,
                                        "CreateUnorderedAccessView");
            if (FAILED(adjust)) return adjust;
            uav->first_element = first_element;
        }
    }
    (void)num_elements;
    handle = map_desc_handle(self, handle);
    if (kind == 0) {
        devicex_srv_desc* srv = (devicex_srv_desc*)copy;
        void* use_res = real_resource;
        if (use_res && resource && (resource->res.flags & 0x8u)) {
            /* D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE: pass NULL to avoid device removal. */
            use_res = NULL;
        }
        /* Translate Xbox-only D16_UNORM_S8_UINT family SRV formats (117..120) to PC R32G8X24 family. */
        if (srv->format == 117u || srv->format == 118u || srv->format == 119u) {
            srv->format = 21u; /* DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS */
        } else if (srv->format == 120u) {
            srv->format = 22u; /* DXGI_FORMAT_X32_TYPELESS_G8X24_UINT */
        }
        if (use_res && resource) {
            uint32_t rfmt = resource->res.format;
            if (rfmt == 19u && srv->format != 21u && srv->format != 22u) {
                srv->format = 21u;
            } else if (rfmt == 28u && (srv->format < 27u || srv->format > 32u)) {
                /* Placed texture fell back to R8G8B8A8_UNORM (28); match SRV format so RTX/WARP never removes device. */
                srv->format = 28u;
            } else if (rfmt == 40u || rfmt == 55u || rfmt == 45u || rfmt == 20u) {
                /* Non-typeless depth-stencil resource cannot bind an SRV on PC D3D12. */
                use_res = NULL;
            }
            /* Clamp SRV mip/array bounds against the actual PC resource desc (e.g.
             * oom_shrink textures or zero ArraySize) so PC D3D12 never removes device. */
            if (use_res && (srv->dimension == 4u || srv->dimension == 5u ||
                            srv->dimension == 9u || srv->dimension == 10u)) {
                uint64_t rdesc[8];
                uint16_t rdepth = 1u, rmips = 1u;
                memset(rdesc, 0, sizeof(rdesc));
                ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)use_res)[10])(use_res, rdesc);
                memcpy(&rdepth, (const unsigned char*)rdesc + 0x1c, 2);
                memcpy(&rmips, (const unsigned char*)rdesc + 0x1e, 2);
                if (!rdepth) rdepth = 1u;
                if (!rmips) rmips = 1u;
                if ((srv->dimension == 9u || srv->dimension == 10u) && rdepth < 6u) {
                    use_res = NULL;
                } else {
                    uint32_t* u = (uint32_t*)&srv->first_element;
                    if (u[0] >= (uint32_t)rmips) u[0] = 0u;
                    if (u[1] != 0xFFFFFFFFu && (u[1] == 0u || u[0] + u[1] > (uint32_t)rmips)) {
                        u[1] = (uint32_t)rmips - u[0];
                    }
                    if (srv->dimension == 5u) {
                        if (u[2] >= (uint32_t)rdepth) u[2] = 0u;
                        if (u[3] == 0u || u[2] + u[3] > (uint32_t)rdepth) {
                            u[3] = (uint32_t)rdepth - u[2];
                        }
                    }
                }
            }
        }
        if (!use_res && real_resource) {
            /* Sanitize fallback NULL SRV desc so PlaneSlice / invalid format never removes device. */
            memset(copy, 0, sizeof(devicex_srv_desc));
            srv->format = 28u; /* DXGI_FORMAT_R8G8B8A8_UNORM */
            srv->dimension = 4u; /* D3D12_SRV_DIMENSION_TEXTURE2D */
            srv->component_mapping = 0x1688u; /* D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING */
        } else {
            uint32_t cm = srv->component_mapping;
            if ((cm & ~0x1FFFu) != 0u || (cm & 0x1000u) == 0u ||
                (cm & 7u) > 5u || ((cm >> 3) & 7u) > 5u ||
                ((cm >> 6) & 7u) > 5u || ((cm >> 9) & 7u) > 5u) {
                srv->component_mapping = 0x1688u;
            }
        }
        ((void (STDMETHODCALLTYPE*)(void*, void*, const void*, devicex_cpu_handle))
             self->real_vtable[slot])(self->real, use_res, copy, handle);
        devicex_xdesc_native_cpu_commit((uint64_t)orig_handle.ptr);
        {
            HRESULT rr = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
            if (FAILED(rr)) {
                static volatile LONG srv_rem = 0;
                if (InterlockedIncrement(&srv_rem) <= 4) {
                    log_event(self, slot * 8u, rr, NULL, NULL,
                              "CreateSRV.removed #%ld: reason=0x%08lX res=%p(dim=%u fmt=%u flags=0x%x %llux%u) srv_dim=%u srv_fmt=%u map=0x%x first=%llu num=%u stride=%u",
                              (long)srv_rem, (unsigned long)rr, resource_guest,
                              resource ? resource->res.dimension : 0u,
                              resource ? resource->res.format : 0u,
                              resource ? resource->res.flags : 0u,
                              resource ? (unsigned long long)resource->res.width : 0ull,
                              resource ? resource->res.height : 0u,
                              srv->dimension, srv->format, srv->component_mapping,
                              (unsigned long long)srv->first_element, srv->num_elements, srv->structure_stride);
                }
            }
        }
        if (dimension == 1u && resource && resource->res.xmem_gpu_va &&
            devicex_xdesc_is_shadow((uint64_t)orig_handle.ptr) &&
            range_writable((void*)(uintptr_t)orig_handle.ptr, 16)) {
            uint64_t elem_sz = stride ? (uint64_t)stride : 4ull;
            uint64_t bva = resource->res.xmem_gpu_va + first_element * elem_sz;
            uint32_t vdesc[4];
            vdesc[0] = (uint32_t)bva;
            vdesc[1] = (uint32_t)((bva >> 32) & 0xFFFFu);
            vdesc[2] = num_elements ? (uint32_t)(num_elements * elem_sz) : 0xFFFFFFFFu;
            vdesc[3] = 0x11014FACu;
            memcpy((void*)(uintptr_t)orig_handle.ptr, vdesc, 16);
        } else if (dimension != 1u && resource &&
                   devicex_xdesc_is_shadow((uint64_t)orig_handle.ptr) &&
                   range_writable((void*)(uintptr_t)orig_handle.ptr, 32)) {
            uint32_t tdesc[8];
            tdesc[0] = 0x54325352u; /* "RS2T" CreateSRV Texture tag */
            tdesc[1] = (uint32_t)(uintptr_t)resource;
            tdesc[2] = (uint32_t)resource->res.width;
            tdesc[3] = resource->res.height;
            tdesc[4] = srv->format ? srv->format : resource->res.format;
            tdesc[5] = (dimension & 0xFFu) | (srv->component_mapping << 8);
            tdesc[6] = (uint32_t)resource->res.xmem_gpu_va;
            tdesc[7] = (uint32_t)(resource->res.xmem_gpu_va >> 32);
            memcpy((void*)(uintptr_t)orig_handle.ptr, tdesc, 32);
        }
    } else {
        devicex_uav_desc* uav = (devicex_uav_desc*)copy;
        void* use_res = real_resource;
        void* use_cnt = real_counter;
        if (use_res && resource && !(resource->res.flags & 0x4u)) {
            static volatile LONG uav_noflag = 0;
            if (InterlockedIncrement(&uav_noflag) <= 8) {
                log_event(self, slot * 8u, S_OK, NULL, NULL,
                          "CreateUAV.no_flag #%ld: res=%p(dim=%u fmt=%u flags=0x%x %llux%u) uav_dim=%u uav_fmt=%u -> NULL UAV",
                          (long)uav_noflag, resource_guest,
                          resource->res.dimension, resource->res.format, resource->res.flags,
                          (unsigned long long)resource->res.width, resource->res.height,
                          uav->dimension, uav->format);
            }
            use_res = NULL;
            use_cnt = NULL;
            /* Sanitize fallback NULL UAV desc so PlaneSlice=1 / non-UAV formats never remove device. */
            memset(copy, 0, sizeof(devicex_uav_desc));
            uav->format = 42u; /* DXGI_FORMAT_R32_UINT */
            uav->dimension = 4u; /* D3D12_UAV_DIMENSION_TEXTURE2D */
        } else if (use_res && resource && resource->res.format == 28u &&
                   (uav->format < 27u || uav->format > 32u)) {
            /* Placed texture fell back to R8G8B8A8_UNORM (28); match UAV format so RTX never removes device. */
            uav->format = 28u;
        }
        /* Clamp UAV mip/array bounds against actual PC resource desc so PC D3D12 never removes device. */
        if (use_res && (uav->dimension == 4u || uav->dimension == 5u || uav->dimension == 8u)) {
            uint64_t rdesc[8];
            uint16_t rdepth = 1u, rmips = 1u;
            memset(rdesc, 0, sizeof(rdesc));
            ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)use_res)[10])(use_res, rdesc);
            memcpy(&rdepth, (const unsigned char*)rdesc + 0x1c, 2);
            memcpy(&rmips, (const unsigned char*)rdesc + 0x1e, 2);
            if (!rdepth) rdepth = 1u;
            if (!rmips) rmips = 1u;
            {
                uint32_t* u = (uint32_t*)&uav->first_element;
                if (u[0] >= (uint32_t)rmips) u[0] = 0u;
                if (uav->dimension == 5u || uav->dimension == 8u) {
                    if (u[1] >= (uint32_t)rdepth) u[1] = 0u;
                    if (u[2] != 0xFFFFFFFFu && (u[2] == 0u || u[1] + u[2] > (uint32_t)rdepth)) {
                        u[2] = (uint32_t)rdepth - u[1];
                    }
                }
            }
        }
        ((void (STDMETHODCALLTYPE*)(void*, void*, void*, const void*, devicex_cpu_handle))
             self->real_vtable[slot])(self->real, use_res, use_cnt, copy, handle);
        devicex_xdesc_native_cpu_commit((uint64_t)orig_handle.ptr);
        {
            HRESULT rr = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
            if (FAILED(rr)) {
                static volatile LONG uav_rem = 0;
                if (InterlockedIncrement(&uav_rem) <= 4) {
                    log_event(self, slot * 8u, rr, NULL, NULL,
                              "CreateUAV.removed #%ld: reason=0x%08lX res=%p(dim=%u fmt=%u flags=0x%x %llux%u) uav_dim=%u uav_fmt=%u",
                              (long)uav_rem, (unsigned long)rr, resource_guest,
                              resource ? resource->res.dimension : 0u,
                              resource ? resource->res.format : 0u,
                              resource ? resource->res.flags : 0u,
                              resource ? (unsigned long long)resource->res.width : 0ull,
                              resource ? resource->res.height : 0u,
                              uav->dimension, uav->format);
                }
            }
        }
    }
    return adjust;
}

static void logical_publish_tex2d(struct devicex_proxy* self, struct devicex_wrap* wrap,
                                  uint32_t force_reg, int use_force_reg)
{
#if defined(DEVICEX_HAVE_LOGICAL)
    static volatile LONG s_next_reg = 0;
    static volatile LONG s_samp_init = 0;
    devicex_logical_binder* b;
    devicex_xdesc_tdesc td;
    uint32_t words[8];
    char why[128];
    uint32_t reg;
    if (!self || !wrap || !wrap->real || wrap->res.dimension != 3u) return;
    if (wrap->res.width == 0u || wrap->res.height == 0u || (wrap->res.flags & 0x8u)) return;
    if (wrap->res.format != 28u && wrap->res.format != 29u && wrap->res.format != 87u &&
        wrap->res.format != 10u && wrap->res.format != 26u) return;
    b = logical_binder_get(self);
    if (!b) return;
    if (InterlockedCompareExchange(&s_samp_init, 1, 0) == 0) {
        devicex_xdesc_sdesc sd;
        memset(&sd, 0, sizeof(sd));
        sd.filter = 0x15u; /* D3D12_FILTER_MIN_MAG_MIP_LINEAR */
        sd.address_u = 3u; /* CLAMP */
        sd.address_v = 3u;
        sd.address_w = 3u;
        sd.max_anisotropy = 1u;
        sd.comparison_func = 1u; /* NEVER */
        sd.max_lod = 3.402823466e+38f;
        sd.valid = 1u;
        why[0] = '\0';
        (void)devicex_logical_sampler(b, 0u, 0u, &sd, why, sizeof(why));
    }
    memset(&td, 0, sizeof(td));
    td.base_va = (uint64_t)(uintptr_t)wrap->real;
    td.dxgi_format = (int32_t)wrap->res.format;
    td.width = (uint32_t)wrap->res.width;
    td.height = wrap->res.height;
    td.depth = 1u;
    td.mip_levels = 1u;
    td.array_size = 1u;
    td.sample_count = 1u;
    td.type = 9u; /* SQ_RSRC_IMG_2D */
    td.dst_sel[0] = 4u; td.dst_sel[1] = 5u; td.dst_sel[2] = 6u; td.dst_sel[3] = 7u;
    td.component_mapping = 5768u; /* D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING */
    td.valid = 1u;
    memset(words, 0, sizeof(words));
    words[0] = (uint32_t)(td.base_va >> 8);
    words[1] = (uint32_t)(td.base_va >> 40) & 0xFFu;
    words[2] = ((td.width - 1u) & 0x3FFFu) | (((td.height - 1u) & 0x3FFFu) << 14);
    words[3] = (4u << 0) | (5u << 3) | (6u << 6) | (7u << 9) | (9u << 28);
    if (use_force_reg) {
        reg = force_reg;
    } else {
        LONG r = InterlockedIncrement(&s_next_reg);
        if (r >= (LONG)DEVICEX_LOGICAL_SPACE_CAPACITY) return;
        reg = (uint32_t)r;
    }
    why[0] = '\0';
    {
        uint32_t idx = devicex_logical_image(b, 0u, reg, &td, words, wrap->real, why, sizeof(why));
        log_event(self, 20u * 8u, idx ? S_OK : E_FAIL, NULL, NULL,
                  "logical.tex2d: reg=%u idx=%u res=%p(%llux%u fmt=%u) why=%s",
                  reg, idx, wrap->real, (unsigned long long)wrap->res.width,
                  wrap->res.height, wrap->res.format, why[0] ? why : "ok");
    }
#else
    (void)self; (void)wrap; (void)force_reg; (void)use_force_reg;
#endif
}

static HRESULT STDMETHODCALLTYPE proxy_create_srv(void* self_pointer, void* resource,
                                                  const void* desc, devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    struct devicex_wrap* wrap = wrap_from_guest(resource);
    HRESULT hr = create_buffer_view_common(self, 18, resource, NULL, desc, handle, 0);
    if (SUCCEEDED(hr) && wrap && wrap->res.dimension == 3u && !(wrap->res.flags & 0x8u) &&
        getenv("DEVICEX_LOGICAL_ALL_SRVS")) {
        logical_publish_tex2d(self, wrap, 0u, 0);
    }
    return hr;
}

/* ID3D12Device::CreateUnorderedAccessView has a counter-resource parameter
 * between the resource and the descriptor. */
static HRESULT STDMETHODCALLTYPE proxy_create_uav(void* self_pointer, void* resource,
                                                  void* counter, const void* desc,
                                                  devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    if (counter) {
        struct devicex_wrap* counter_wrap = wrap_from_guest(counter);
        if (counter_wrap) wrap_mark_pending(self, counter_wrap);
    }
    return create_buffer_view_common(self, 19, resource, counter, desc, handle, 1);
}

static HRESULT STDMETHODCALLTYPE proxy_create_placed_srv(void* self_pointer,
                                                         const void* placed_res,
                                                         const void* desc,
                                                         devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    static volatile LONG psrv_log = 0;
    static volatile LONG psrv_dyn = 0;
    uint32_t r[14] = {0}, d[16] = {0};
    int is_other = (g_dyn_desc_page && ((uint64_t)handle.ptr & ~0xFFFFull) == g_dyn_desc_page);
    if (placed_res && range_readable(placed_res, sizeof(r))) memcpy(r, placed_res, sizeof(r));
    if (desc && range_readable(desc, sizeof(d))) memcpy(d, desc, sizeof(d));
    if (self && (InterlockedIncrement(&psrv_log) <= 2 ||
                 (is_other && InterlockedIncrement(&psrv_dyn) <= 6))) {
        log_event(self, 70u * 8u, S_OK, NULL, NULL,
                  "CreatePlacedSRV #%ld: h=0x%llx r=[%x %x %x %x %x %x %x %x] d=[%x %x %x %x %x %x %x %x | %x %x %x %x %x %x %x %x]",
                  (long)psrv_log, (unsigned long long)handle.ptr,
                  r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7],
                  d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7],
                  d[8], d[9], d[10], d[11], d[12], d[13], d[14], d[15]);
    }
    if (self && r[0] == 1u && handle.ptr && range_writable((void*)(uintptr_t)handle.ptr, 16)) {
        /* Buffer placed SRV: locate the 64-bit guest VA in desc[8..15] or r[8..13] and write V#. */
        uint64_t base_va = 0;
        int k;
        for (k = 8; k <= 14; k += 2) {
            uint64_t cand = (uint64_t)d[k] | ((uint64_t)d[k + 1] << 32);
            if (cand >= 0x100000000ull && translate_va(self, cand, NULL) != 0) {
                base_va = cand;
                break;
            }
        }
        if (!base_va) {
            for (k = 0; k <= 12; k += 2) {
                uint64_t cand = (uint64_t)r[k] | ((uint64_t)r[k + 1] << 32);
                if (cand >= 0x100000000ull && translate_va(self, cand, NULL) != 0) {
                    base_va = cand;
                    break;
                }
            }
        }
        if (base_va) {
            /* D3D12_SHADER_RESOURCE_VIEW_DESC has 4-byte padding at d[3] before
             * UINT64 Buffer.FirstElement at d[4..5], NumElements at d[6],
             * StructureByteStride at d[7], Flags at d[8]. */
            uint64_t first_elem = (uint64_t)d[4] | ((uint64_t)d[5] << 32);
            uint32_t num_elems = d[6];
            uint32_t stride = d[7] ? d[7] : 4u;
            uint64_t va = base_va + first_elem * (uint64_t)stride;
            uint32_t sz = num_elems ? num_elems * stride : (r[4] ? r[4] : 0xFFFFFFFFu);
            uint32_t vdesc[4];
            vdesc[0] = (uint32_t)va;
            vdesc[1] = (uint32_t)((va >> 32) & 0xFFFFu);
            vdesc[2] = sz;
            vdesc[3] = 0x11014FACu;
            memcpy((void*)(uintptr_t)handle.ptr, vdesc, 16);
            if (is_other && psrv_dyn <= 3 && range_readable((const void*)(uintptr_t)va, 64)) {
                float m[16] = {0};
                memcpy(m, (const void*)(uintptr_t)va, 64);
                log_event(self, 70u * 8u, S_OK, NULL, NULL,
                          "CreatePlacedSRV.vdesc@0x%llx(sz=%u): [%.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g | %.4g %.4g %.4g %.4g]",
                          (unsigned long long)va, sz,
                          m[0], m[1], m[2], m[3], m[4], m[5], m[6], m[7],
                          m[8], m[9], m[10], m[11], m[12], m[13], m[14], m[15]);
            }
        }
    } else if (self && (r[0] == 3u || r[0] == 4u) && handle.ptr && range_writable((void*)(uintptr_t)handle.ptr, 32)) {
        uint32_t tdesc[8];
        uint32_t srv_fmt = d[0] ? d[0] : r[8];
        uint32_t arr_sz = (uint32_t)(r[7] & 0xFFFFu);
        uint32_t mips = (uint32_t)((r[7] >> 16) & 0xFFFFu);
        uint32_t xlay = r[11];
        uint32_t comp_map = d[2] ? d[2] : 5768u;
        uint64_t pva = ((uint64_t)d[11] << 32) | d[10];
        if (!arr_sz) arr_sz = 1u;
        if (!mips) mips = 1u;
        if (pva && r[4] && r[6]) {
            uint32_t start = plt2_hash_slot(pva, r[4], r[6], srv_fmt);
            uint32_t probe;
            AcquireSRWLockExclusive(&self->plt2_lock);
            for (probe = 0u; probe < 64u; probe++) {
                uint32_t pi = (start + probe) & 4095u;
                if (!self->plt2_cache[pi].occupied) {
                    memset(&self->plt2_cache[pi], 0, sizeof(self->plt2_cache[pi]));
                    self->plt2_cache[pi].occupied = 1;
                    self->plt2_cache[pi].va = pva;
                    self->plt2_cache[pi].width = r[4];
                    self->plt2_cache[pi].height = r[6];
                    self->plt2_cache[pi].fmt = srv_fmt;
                    self->plt2_cache[pi].xbox_layout = xlay;
                    self->plt2_cache[pi].array_size = arr_sz;
                    self->plt2_cache[pi].mips = mips;
                    self->plt2_cache[pi].view_dim = d[1];
                    self->plt2_cache[pi].comp_map = comp_map;
                    self->plt2_count++;
                    break;
                }
                if (self->plt2_cache[pi].va == pva &&
                    self->plt2_cache[pi].width == r[4] &&
                    self->plt2_cache[pi].height == r[6] &&
                    self->plt2_cache[pi].fmt == srv_fmt) {
                    self->plt2_cache[pi].xbox_layout = xlay;
                    self->plt2_cache[pi].array_size = arr_sz;
                    self->plt2_cache[pi].mips = mips;
                    self->plt2_cache[pi].view_dim = d[1];
                    self->plt2_cache[pi].comp_map = comp_map;
                    break;
                }
            }
            ReleaseSRWLockExclusive(&self->plt2_lock);
        }
        tdesc[0] = 0x504C5432u; /* "2TLP" CreatePlacedSRV Texture2D tag */
        tdesc[1] = r[4];        /* width */
        tdesc[2] = r[6];        /* height */
        tdesc[3] = srv_fmt;     /* format */
        tdesc[4] = d[10];       /* va_lo */
        tdesc[5] = d[11];       /* va_hi */
        tdesc[6] = d[1];        /* view dim */
        tdesc[7] = (uint32_t)psrv_log;
        memcpy((void*)(uintptr_t)handle.ptr, tdesc, 32);
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE proxy_create_rtv(void* self_pointer, void* resource,
                                                  const void* desc, devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    struct devicex_wrap* wrap = wrap_from_guest(resource);
    if (wrap && wrap->res.xmem_offset) {
        return refuse(self, 20u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "CreateRenderTargetView refused: a placed-at-VA resource view cannot be "
                      "offset-adjusted (only buffer SRV/UAV are)");
    }
    if (wrap) {
        uint32_t i;
        wrap_mark_pending(self, wrap);
        AcquireSRWLockExclusive(&self->rtv_map_lock);
        for (i = 0; i < self->rtv_map_count; i++) {
            if (self->rtv_map[i].handle == handle.ptr) {
                self->rtv_map[i].res = wrap;
                break;
            }
        }
        if (i == self->rtv_map_count && self->rtv_map_count < 2048u) {
            self->rtv_map[self->rtv_map_count].handle = handle.ptr;
            self->rtv_map[self->rtv_map_count].res = wrap;
            self->rtv_map_count++;
        }
        ReleaseSRWLockExclusive(&self->rtv_map_lock);
    }
    {
        static volatile LONG rtv_log = 0;
        LONG rn = InterlockedIncrement(&rtv_log);
        if (rn == 15 && wrap && wrap->res.dimension == 3u) {
            logical_publish_tex2d(self, wrap, 0u, 1);
        }
        if (rn <= 16) {
            log_event(self, 20u * 8u, S_OK, NULL, NULL,
                      "CreateRTV #%ld: res=%p(real=%p %llux%u fmt=%u st=0x%x) desc=%p handle=0x%llx",
                      (long)rn, resource, wrap ? wrap->real : unwrap_arg(resource),
                      wrap ? (unsigned long long)wrap->res.width : 0ull,
                      wrap ? wrap->res.height : 0u,
                      wrap ? wrap->res.format : 0u,
                      wrap ? wrap->res.pc_state : 0u,
                      desc, (unsigned long long)handle.ptr);
        }
    }
    {
        unsigned char rtv_copy[32];
        const void* use_desc = desc;
        void* use_res = unwrap_arg(resource);
        if (wrap && !(wrap->res.flags & 0x1u)) {
            uint32_t fmt28 = 28u, dim4 = 4u;
            memset(rtv_copy, 0, sizeof(rtv_copy));
            memcpy(rtv_copy + 0, &fmt28, 4);
            memcpy(rtv_copy + 4, &dim4, 4);
            use_res = NULL;
            use_desc = rtv_copy;
        } else if (use_res && desc && range_readable(desc, 24)) {
            uint32_t rfmt = 0, rdim = 0;
            memcpy(rtv_copy, desc, 24);
            memcpy(&rfmt, rtv_copy + 0, 4);
            memcpy(&rdim, rtv_copy + 4, 4);
            if (wrap && wrap->res.format == 28u && (rfmt < 27u || rfmt > 32u)) {
                uint32_t fmt28 = 28u;
                memcpy(rtv_copy + 0, &fmt28, 4);
                use_desc = rtv_copy;
            }
            if (rdim == 2u || rdim == 3u || rdim == 4u || rdim == 5u || rdim == 8u) {
                uint64_t rdesc[8];
                uint16_t rdepth = 1u, rmips = 1u;
                uint32_t mip = 0u;
                memset(rdesc, 0, sizeof(rdesc));
                ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)use_res)[10])(use_res, rdesc);
                memcpy(&rdepth, (const unsigned char*)rdesc + 0x1c, 2);
                memcpy(&rmips, (const unsigned char*)rdesc + 0x1e, 2);
                if (!rdepth) rdepth = 1u;
                if (!rmips) rmips = 1u;
                memcpy(&mip, rtv_copy + 8, 4);
                if (mip >= (uint32_t)rmips) {
                    mip = 0u;
                    memcpy(rtv_copy + 8, &mip, 4);
                    use_desc = rtv_copy;
                }
                if (rdim == 3u || rdim == 5u || rdim == 8u) {
                    uint32_t first = 0u, count = 0u;
                    memcpy(&first, rtv_copy + 12, 4);
                    memcpy(&count, rtv_copy + 16, 4);
                    if (first >= (uint32_t)rdepth) {
                        first = 0u;
                        memcpy(rtv_copy + 12, &first, 4);
                        use_desc = rtv_copy;
                    }
                    if (count != 0xFFFFFFFFu && (count == 0u || first + count > (uint32_t)rdepth)) {
                        count = (uint32_t)rdepth - first;
                        memcpy(rtv_copy + 16, &count, 4);
                        use_desc = rtv_copy;
                    }
                }
            }
        }
        ((void (STDMETHODCALLTYPE*)(void*, void*, const void*, devicex_cpu_handle))
             self->real_vtable[20])(self->real, use_res, use_desc, handle);
    }
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE proxy_create_dsv(void* self_pointer, void* resource,
                                                  const void* desc, devicex_cpu_handle handle)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    struct devicex_wrap* wrap = wrap_from_guest(resource);
    if (wrap && wrap->res.xmem_offset) {
        return refuse(self, 21u * 8u, E_NOTIMPL, DEVICEX_RETADDR(), NULL, NULL,
                      "CreateDepthStencilView refused: a placed-at-VA resource view cannot be "
                      "offset-adjusted (only buffer SRV/UAV are)");
    }
    if (wrap) {
        uint32_t i;
        wrap_mark_pending(self, wrap);
        AcquireSRWLockExclusive(&self->dsv_map_lock);
        for (i = 0; i < self->dsv_map_count; i++) {
            if (self->dsv_map[i].handle == handle.ptr) {
                self->dsv_map[i].res = wrap;
                break;
            }
        }
        if (i == self->dsv_map_count && self->dsv_map_count < 512u) {
            self->dsv_map[self->dsv_map_count].handle = handle.ptr;
            self->dsv_map[self->dsv_map_count].res = wrap;
            self->dsv_map_count++;
        }
        ReleaseSRWLockExclusive(&self->dsv_map_lock);
    }
    {
        unsigned char dsv_copy[32];
        const void* use_desc = desc;
        void* use_res = unwrap_arg(resource);
        if (desc && range_readable(desc, 24)) {
            uint32_t dfmt = 0, ddim = 0;
            memcpy(dsv_copy, desc, 24);
            memcpy(&dfmt, dsv_copy + 0, 4);
            memcpy(&ddim, dsv_copy + 4, 4);
            if (dfmt == 117u || dfmt == 118u || dfmt == 119u || dfmt == 120u ||
                (wrap && wrap->res.format == 19u && dfmt != 20u)) {
                uint32_t pc_dsv = 20u; /* DXGI_FORMAT_D32_FLOAT_S8X24_UINT */
                memcpy(dsv_copy + 0, &pc_dsv, 4);
                use_desc = dsv_copy;
            }
            if (use_res && (ddim == 1u || ddim == 2u || ddim == 3u || ddim == 4u)) {
                uint64_t rdesc[8];
                uint16_t rdepth = 1u, rmips = 1u;
                uint32_t mip = 0u;
                memset(rdesc, 0, sizeof(rdesc));
                ((void* (STDMETHODCALLTYPE*)(void*, void*))(*(void***)use_res)[10])(use_res, rdesc);
                memcpy(&rdepth, (const unsigned char*)rdesc + 0x1c, 2);
                memcpy(&rmips, (const unsigned char*)rdesc + 0x1e, 2);
                if (!rdepth) rdepth = 1u;
                if (!rmips) rmips = 1u;
                memcpy(&mip, dsv_copy + 12, 4);
                if (mip >= (uint32_t)rmips) {
                    mip = 0u;
                    memcpy(dsv_copy + 12, &mip, 4);
                    use_desc = dsv_copy;
                }
                if (ddim == 2u || ddim == 4u) {
                    uint32_t first = 0u, count = 0u;
                    memcpy(&first, dsv_copy + 16, 4);
                    memcpy(&count, dsv_copy + 20, 4);
                    if (first >= (uint32_t)rdepth) {
                        first = 0u;
                        memcpy(dsv_copy + 16, &first, 4);
                        use_desc = dsv_copy;
                    }
                    if (count != 0xFFFFFFFFu && (count == 0u || first + count > (uint32_t)rdepth)) {
                        count = (uint32_t)rdepth - first;
                        memcpy(dsv_copy + 20, &count, 4);
                        use_desc = dsv_copy;
                    }
                }
            }
        }
        ((void (STDMETHODCALLTYPE*)(void*, void*, const void*, devicex_cpu_handle))
             self->real_vtable[21])(self->real, use_res, use_desc, handle);
    }
    return S_OK;
}

static void STDMETHODCALLTYPE proxy_copy_descriptors(void* self_pointer, UINT dst_count,
                                                     const devicex_cpu_handle* dst,
                                                     void* dst_sizes_raw, UINT src_count,
                                                     const devicex_cpu_handle* src,
                                                     void* src_sizes_raw, UINT type)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    const UINT* dst_sizes = (const UINT*)dst_sizes_raw;
    const UINT* src_sizes = (const UINT*)src_sizes_raw;
    int any_shadow = 0;
    UINT i;
    if (desc_shadow_on(self) && dst && src &&
        (!dst_sizes || range_readable(dst_sizes, (size_t)dst_count * 4u)) &&
        (!src_sizes || range_readable(src_sizes, (size_t)src_count * 4u))) {
        for (i = 0; i < dst_count; i++)
            if (devicex_xdesc_is_shadow((uint64_t)dst[i].ptr)) any_shadow = 1;
        for (i = 0; i < src_count; i++)
            if (devicex_xdesc_is_shadow((uint64_t)src[i].ptr)) any_shadow = 1;
        if (any_shadow) {
            /* Flatten both range sets and copy descriptor by descriptor, so the
             * shadow slot bookkeeping stays correct.  Descriptor k of the
             * destination sequence comes from descriptor k of the source. */
            UINT di = 0, si = 0, doff = 0, soff = 0;
            uint64_t dpos = 0, spos = 0;
            uint32_t stride = (type == 1u) ? 16u : 32u;   /* SAMPLER vs CBV_SRV_UAV */
            for (;;) {
                UINT remaining_d, remaining_s, step;
                while (di < dst_count && doff >= (dst_sizes ? dst_sizes[di] : 1u)) { di++; doff = 0; }
                while (si < src_count && soff >= (src_sizes ? src_sizes[si] : 1u)) { si++; soff = 0; }
                if (di >= dst_count || si >= src_count) break;
                remaining_d = (dst_sizes ? dst_sizes[di] : 1u) - doff;
                remaining_s = (src_sizes ? src_sizes[si] : 1u) - soff;
                step = remaining_d < remaining_s ? remaining_d : remaining_s;
                for (i = 0; i < step; i++) {
                    uint64_t d = (uint64_t)dst[di].ptr + (uint64_t)(doff + i) * stride;
                    uint64_t s = (uint64_t)src[si].ptr + (uint64_t)(soff + i) * stride;
                    static volatile LONG cd_log = 0;
                    devicex_xdesc_copy(d, s, 1, type);
                    if (devicex_xdesc_is_shadow(d) && devicex_xdesc_is_shadow(s) &&
                        range_readable((const void*)(uintptr_t)s, stride) &&
                        range_writable((void*)(uintptr_t)d, stride)) {
                        memcpy((void*)(uintptr_t)d, (const void*)(uintptr_t)s, stride);
                    }
                    if (((d & 0xFFFFull) == 0xDEA0ull || (d & 0xFFFFull) == 0xDEC0ull || (d & 0xFFFFull) == 0xDEE0ull) &&
                        InterlockedIncrement(&cd_log) <= 12) {
                        uint32_t w0 = range_readable((const void*)(uintptr_t)s, 4) ? *(const uint32_t*)(uintptr_t)s : 0u;
                        log_event(self, 23u * 8u, S_OK, NULL, NULL,
                                  "CopyDesc #%ld: d=0x%llx s=0x%llx w0=0x%08x sh=%d/%d",
                                  (long)cd_log, (unsigned long long)d, (unsigned long long)s,
                                  w0, devicex_xdesc_is_shadow(d), devicex_xdesc_is_shadow(s));
                    }
                }
                doff += step;
                soff += step;
                dpos += step;
                spos += step;
            }
            (void)dpos; (void)spos;
            return;
        }
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, const void*, void*, UINT, const void*,
                                void*, UINT))(self->real_vtable[23]))(
        self->real, dst_count, dst, unwrap_arg(dst_sizes_raw), src_count, src,
        unwrap_arg(src_sizes_raw), type);
}

static void STDMETHODCALLTYPE proxy_copy_descriptors_simple(void* self_pointer, UINT count,
                                                            devicex_cpu_handle dst,
                                                            devicex_cpu_handle src, UINT type)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    if (desc_shadow_on(self) &&
        (devicex_xdesc_is_shadow((uint64_t)dst.ptr) ||
         devicex_xdesc_is_shadow((uint64_t)src.ptr))) {
        devicex_xdesc_copy((uint64_t)dst.ptr, (uint64_t)src.ptr, count, type);
        if (type == 0u && count > 0u && count <= 1024u &&
            devicex_xdesc_is_shadow((uint64_t)dst.ptr) &&
            devicex_xdesc_is_shadow((uint64_t)src.ptr) &&
            range_readable((const void*)(uintptr_t)src.ptr, (size_t)count * 32u) &&
            range_writable((void*)(uintptr_t)dst.ptr, (size_t)count * 32u)) {
            static volatile LONG cds_log = 0;
            memcpy((void*)(uintptr_t)dst.ptr, (const void*)(uintptr_t)src.ptr,
                   (size_t)count * 32u);
            if (((dst.ptr & 0xFFFFull) >= 0xDE80ull && (dst.ptr & 0xFFFFull) <= 0xDF00ull) &&
                InterlockedIncrement(&cds_log) <= 12) {
                uint32_t w0 = *(const uint32_t*)(uintptr_t)src.ptr;
                log_event(self, 24u * 8u, S_OK, NULL, NULL,
                          "CopyDescSimple #%ld: cnt=%u d=0x%llx s=0x%llx w0=0x%08x",
                          (long)cds_log, count, (unsigned long long)dst.ptr,
                          (unsigned long long)src.ptr, w0);
            }
        }
        return;
    }
    ((void (STDMETHODCALLTYPE*)(void*, UINT, devicex_cpu_handle, devicex_cpu_handle, UINT))
         self->real_vtable[24])(self->real, count, dst, src, type);
}

static HRESULT STDMETHODCALLTYPE proxy_create_command_signature(void* self_pointer,
                                                                const void* desc,
                                                                void* root_signature,
                                                                const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    typedef HRESULT (STDMETHODCALLTYPE* fn_csig)(void*, const void*, void*, const IID*, void**);
    fn_csig real_csig = (fn_csig)self->real_vtable[41];
    HRESULT hr = real_csig(self->real, desc, unwrap_arg(root_signature), riid, out);
    if (FAILED(hr) && is_xbox(self) && is_probe(self) && desc && range_readable(desc, 24)) {
        uint32_t stride = 0, nargs = 0, arg0_type = 0xFFFFFFFFu;
        const void* pargs = NULL;
        memcpy(&stride, desc, 4);
        memcpy(&nargs, (const unsigned char*)desc + 4, 4);
        memcpy(&pargs, (const unsigned char*)desc + 8, 8);
        if (pargs && nargs > 0 && range_readable(pargs, 4)) memcpy(&arg0_type, pargs, 4);
        /* Fallback to a minimal PC DRAW command signature so boot continues. */
        struct { uint32_t type; uint32_t pad[3]; } fallback_arg = { 0u, { 0, 0, 0 } };
        struct { uint32_t byte_stride; uint32_t num_args; const void* p_args; uint32_t node_mask; uint32_t pad; } fallback_desc;
        fallback_desc.byte_stride = stride >= 16u ? stride : 16u;
        fallback_desc.num_args = 1u;
        fallback_desc.p_args = &fallback_arg;
        fallback_desc.node_mask = 0u;
        fallback_desc.pad = 0u;
        hr = real_csig(self->real, &fallback_desc, NULL, riid, out);
        log_event(self, 41u * 8u, hr, DEVICEX_RETADDR(), riid,
                  "[probe] CreateCommandSignature fallback (orig stride=%u nargs=%u arg0=%u rs=%p) -> 0x%08lX",
                  stride, nargs, arg0_type, root_signature, (unsigned long)hr);
    } else if (FAILED(hr)) {
        log_event(self, 41u * 8u, hr, DEVICEX_RETADDR(), riid,
                  "CreateCommandSignature failed: hr=0x%08lX rs=%p",
                  (unsigned long)hr, root_signature);
    }
    if (SUCCEEDED(hr) && out && *out && desc && range_readable(desc, 24)) {
        uint32_t stride = 0, nargs = 0, arg0_type = 0xFFFFFFFFu;
        const void* pargs = NULL;
        memcpy(&stride, desc, 4);
        memcpy(&nargs, (const unsigned char*)desc + 4, 4);
        memcpy(&pargs, (const unsigned char*)desc + 8, 8);
        if (pargs && nargs > 0 && range_readable(pargs, 4)) memcpy(&arg0_type, pargs, 4);
        uint32_t mask = 0u, ai;
        for (ai = 0; pargs && ai < nargs && ai < 32u; ai++) {
            uint32_t t = 0;
            if (!range_readable((const unsigned char*)pargs + (size_t)ai * 16u, 4)) break;
            memcpy(&t, (const unsigned char*)pargs + (size_t)ai * 16u, 4);
            if (t < 32u) mask |= 1u << t;
        }
        AcquireSRWLockExclusive(&self->cmdsig_lock);
        if (self->cmdsig_count < 128u) {
            self->cmdsig_map[self->cmdsig_count].sig = *out;
            self->cmdsig_map[self->cmdsig_count].stride = stride;
            self->cmdsig_map[self->cmdsig_count].arg0_type = arg0_type;
            self->cmdsig_map[self->cmdsig_count].arg_mask = mask;
            self->cmdsig_map[self->cmdsig_count].root_sig = unwrap_arg(root_signature);
            self->cmdsig_count++;
        }
        ReleaseSRWLockExclusive(&self->cmdsig_lock);
        log_event(self, 41u * 8u, hr, DEVICEX_RETADDR(), riid,
                  "cmdsig.create: sig=%p stride=%u nargs=%u mask=0x%x rs=%p",
                  *out, stride, nargs, mask, unwrap_arg(root_signature));
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_mem_heap(void* self_pointer,
                                                       const void* desc,
                                                       const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    unsigned char fixed[48];
    const void* use_desc = desc;
    HRESULT hr;
    if (is_xbox(self) && desc && range_readable(desc, 48)) {
        uint32_t htype = 0, flags = 0;
        memcpy(fixed, desc, 48);
        memcpy(&htype, fixed + 8, 4);
        memcpy(&flags, fixed + 40, 4);
        if (htype == 0u || htype >= 4u) {
            uint32_t def[5] = { 1u, 0u, 0u, 1u, 1u };
            memcpy(fixed + 8, def, 20);
        }
        flags &= 0xFFFFu;
        memcpy(fixed + 40, &flags, 4);
        use_desc = fixed;
    }
    hr = ((fn_create3)self->real_vtable[28])(self->real, use_desc, riid, out);
    if (FAILED(hr)) {
        HRESULT rr = ((HRESULT (STDMETHODCALLTYPE*)(void*))self->real_vtable[37])(self->real);
        log_event(self, 28u * 8u, hr, DEVICEX_RETADDR(), riid,
                  "CreateHeap failed: hr=0x%08lX reason=0x%08lX",
                  (unsigned long)hr, (unsigned long)rr);
    }
    wrap_out(self, hr, riid, out, KIND_HEAP);
    return hr;
}

static HRESULT STDMETHODCALLTYPE proxy_create_query_heap(void* self_pointer,
                                                         const void* desc,
                                                         const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    HRESULT hr = ((fn_create3)self->real_vtable[39])(self->real, desc, riid, out);
    if (FAILED(hr)) {
        uint32_t qtype = 0, qcount = 0;
        if (desc && range_readable(desc, 8)) {
            memcpy(&qtype, desc, 4);
            memcpy(&qcount, (const unsigned char*)desc + 4, 4);
        }
        log_event(self, 39u * 8u, hr, DEVICEX_RETADDR(), riid,
                  "CreateQueryHeap failed: type=%u count=%u hr=0x%08lX",
                  qtype, qcount, (unsigned long)hr);
    }
    return hr;
}

/* ---- device slot 44 (+0x160): CreatePlacedResourceX --------------------- */

/* CPU-upload / tiled placed texture.  A texture placed at a raw console VA is
 * not aliased (its bytes are Xbox swizzled or at least not a PC surface): a
 * committed DEFAULT shadow is created with the PC layout and uploaded from
 * guest memory.  An Xbox-tiled source is detiled by the host callback first
 * (tools/texture-boot).  Never OpenExistingHeapFromAddress. */
static volatile LONG g_placed_tex_cnt = 0;
static volatile LONG64 g_placed_tex_est_bytes = 0;
static volatile LONG g_placed_buf_cnt = 0;
static volatile LONG64 g_placed_buf_est_bytes = 0;

static int commit_headroom_low(uint64_t* avail_mb_out)
{
    MEMORYSTATUSEX ms;
    ms.dwLength = sizeof(ms);
    if (!GlobalMemoryStatusEx(&ms)) {
        if (avail_mb_out) *avail_mb_out = 0;
        return 0;
    }
    if (avail_mb_out) *avail_mb_out = ms.ullAvailPageFile >> 20;
    /* Keep >= 128 MiB of system commit headroom so XMemMapPhysicalPages /
     * MapViewOfFile3 never hit ERROR_COMMITMENT_LIMIT (1455), without
     * prematurely shrinking real VRAM render targets or 4K Bink Y/Cr/Cb planes to 64x64. */
    return ms.ullAvailPageFile < (128ull << 20);
}

static HRESULT placed_texture_shadow(struct devicex_proxy* self, uint64_t guest_va,
                                     const void* desc, desc_fix* fix, uint64_t state,
                                     const IID* riid, void** out, void* ret,
                                     uint32_t dimension)
{
    uint32_t backend = 0, cpu_visible = 0;
    uint64_t allocation_size = 0, resource_size = 0;
    uint64_t span = 0;
    uint32_t flags = 0;
    uint32_t resting;
    void* shadow = NULL;
    void* linear = NULL;
    uint32_t tracked = 0;
    struct devicex_wrap* wrap;
    int tiled = fix->xbox_layout >= 0x100u;
    (void)desc;
    memcpy(&flags, fix->pc + RD_FLAGS, 4);
    if (is_probe(self) && ((flags & 7u) || !self->host.xmem_backend)) {
        /* GPU-written placed texture (RT / DS / UAV): create a native committed
         * DEFAULT texture directly (no CPU upload / detiling needed). */
        uint32_t heap_props[5] = { 1u, 0u, 0u, 1u, 1u }; /* D3D12_HEAP_TYPE_DEFAULT */
        unsigned char tex_desc[RD_PC_SIZE];
        uint64_t zero64 = 0u;
        uint32_t zero32 = 0u;
        uint32_t one32 = 1u;
        uint16_t one16 = 1u;
        uint32_t pc_flags = flags & 0x0Fu;
        uint32_t init_state = 0u;
        uint32_t scount = 1u;
        uint16_t depth = 1u, mips = 1u;
        fn_committed real_committed = (fn_committed)self->real_vtable[SLOT_CREATE_COMMITTED];
        HRESULT chr;
        if (pc_flags & 2u) { pc_flags &= ~5u; init_state = 0x10u; } /* DEPTH_WRITE */
        memset(tex_desc, 0, sizeof(tex_desc));
        memcpy(tex_desc, fix->pc, RD_PC_BYTES);
        memcpy(tex_desc + RD_ALIGNMENT, &zero64, 8);
        memcpy(&depth, tex_desc + RD_DEPTH, 2);
        memcpy(&mips, tex_desc + RD_MIPS, 2);
        if (!depth) memcpy(tex_desc + RD_DEPTH, &one16, 2);
        if (!mips) memcpy(tex_desc + RD_MIPS, &one16, 2);
        memcpy(&scount, tex_desc + 0x24u, 4);
        if (!scount) memcpy(tex_desc + 0x24u, &one32, 4);
        memcpy(tex_desc + RD_LAYOUT, &zero32, 4); /* UNKNOWN */
        memcpy(tex_desc + RD_FLAGS, &pc_flags, 4);
        {
            uint64_t ow = 0, avail_mb = 0; uint32_t oh = 0, ofmt = 0;
            memcpy(&ow, tex_desc + RD_WIDTH, 8);
            memcpy(&oh, tex_desc + RD_HEIGHT, 4);
            memcpy(&ofmt, tex_desc + RD_FORMAT, 4);
            if ((ow > 64ull || oh > 64u || depth > 1u) && commit_headroom_low(&avail_mb)) {
                uint64_t w64 = 64ull; uint32_t h64 = (dimension == 2u) ? 1u : 64u;
                static volatile LONG low_tex = 0;
                memcpy(tex_desc + RD_WIDTH, &w64, 8);
                memcpy(tex_desc + RD_HEIGHT, &h64, 4);
                memcpy(tex_desc + RD_DEPTH, &one16, 2);
                memcpy(tex_desc + RD_MIPS, &one16, 2);
                if (InterlockedIncrement(&low_tex) <= 8) {
                    log_event(self, 0x160, S_OK, ret, riid,
                              "[probe] placed_shadow.commit_guard #%ld: %llux%ux%u fmt=%u -> 64x64 (avail_pf=%lluMB tex=%ld/%lldMB buf=%ld/%lldMB)",
                              (long)low_tex, (unsigned long long)ow, oh, (unsigned)depth, ofmt,
                              (unsigned long long)avail_mb,
                              (long)g_placed_tex_cnt, (long long)(g_placed_tex_est_bytes >> 20),
                              (long)g_placed_buf_cnt, (long long)(g_placed_buf_est_bytes >> 20));
                }
            } else {
                InterlockedIncrement(&g_placed_tex_cnt);
                InterlockedAdd64(&g_placed_tex_est_bytes, (LONG64)(ow * (uint64_t)(oh ? oh : 1u) * (uint64_t)(depth ? depth : 1u) * 4ull));
            }
        }
        chr = real_committed(self->real, heap_props, 0u, tex_desc,
                             init_state, NULL, riid ? riid : &devicex_iid_ID3D12Resource_v, &shadow);
        if (FAILED(chr) || !shadow) {
            /* Retry with SampleDesc=(1,0), MipLevels=1, and safe PC format.
             * Use R32G8X24_TYPELESS (19) for depth-stencil so both DSV (20)
             * and depth/stencil SRVs (21/22) remain valid on PC D3D12. */
            uint32_t safe_fmt = (pc_flags & 2u) ? 19u : 28u; /* R32G8X24_TYPELESS or R8G8B8A8_UNORM */
            uint32_t q0 = 0u;
            memcpy(tex_desc + RD_MIPS, &one16, 2);
            memcpy(tex_desc + 0x24u, &one32, 4);
            memcpy(tex_desc + 0x28u, &q0, 4);
            memcpy(tex_desc + RD_FORMAT, &safe_fmt, 4);
            chr = real_committed(self->real, heap_props, 0u, tex_desc,
                                 init_state, NULL, riid ? riid : &devicex_iid_ID3D12Resource_v, &shadow);
        }
        if ((chr == E_OUTOFMEMORY || !shadow) && chr == E_OUTOFMEMORY) {
            /* WARP per-device committed VRAM cap hit during aliased RT pool setup:
             * shrink only the OOM overflow shadow to 64x64x1 so boot continues. */
            uint64_t w64 = 64ull;
            uint32_t h64 = (dimension == 2u) ? 1u : 64u;
            static volatile LONG oom_shrink = 0;
            memcpy(tex_desc + RD_WIDTH, &w64, 8);
            memcpy(tex_desc + RD_HEIGHT, &h64, 4);
            memcpy(tex_desc + RD_DEPTH, &one16, 2);
            memcpy(tex_desc + RD_MIPS, &one16, 2);
            chr = real_committed(self->real, heap_props, 0u, tex_desc,
                                 init_state, NULL, riid ? riid : &devicex_iid_ID3D12Resource_v, &shadow);
            if (SUCCEEDED(chr) && InterlockedIncrement(&oom_shrink) <= 8) {
                uint64_t ow = 0; uint32_t oh = 0, ofmt = 0;
                memcpy(&ow, fix->pc + RD_WIDTH, 8);
                memcpy(&oh, fix->pc + RD_HEIGHT, 4);
                memcpy(&ofmt, fix->pc + RD_FORMAT, 4);
                log_event(self, 0x160, S_OK, ret, riid,
                          "[probe] placed_shadow.oom_shrink #%ld: %llux%u fmt=%u -> 64x64",
                          (long)oom_shrink, (unsigned long long)ow, oh, ofmt);
            }
        }
        if (FAILED(chr) || !shadow) {
            uint32_t fmt = 0; uint64_t w = 0; uint32_t h = 0;
            memcpy(&fmt, fix->pc + RD_FORMAT, 4);
            memcpy(&w, fix->pc + RD_WIDTH, 8);
            memcpy(&h, fix->pc + RD_HEIGHT, 4);
            return refuse(self, 0x160, chr, ret, riid, NULL,
                          "CreatePlacedResourceX refused: GPU texture shadow failed (dim %u fmt 0x%X %llux%u flags 0x%X hr 0x%08lX)",
                          dimension, fmt, (unsigned long long)w, h, flags, (unsigned long)chr);
        }
        resting = init_state;
        wrap = wrap_create(self, shadow, KIND_RESOURCE);
        if (!wrap) {
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_OUTOFMEMORY, ret, riid, NULL,
                          "CreatePlacedResourceX refused: wrapper allocation failed");
        }
        ((fn_release)(*(void***)shadow)[2])(shadow);
        wrap->res.kind = DEVICEX_RESOURCE_KIND_VIEW;
        wrap->res.pc = shadow;
        wrap->res.xmem_cpu = (void*)(uintptr_t)guest_va;
        wrap->res.xmem_gpu_va = guest_va;
        wrap->res.xmem_backing = shadow;
        wrap->res.xmem_offset = 0;
        wrap->res.xmem_size = 0;
        wrap->res.pc_gpu_va = 0;
        wrap->res.pc_state = resting;
        wrap->res.initial_state = (uint32_t)state;
        wrap->res.state_known = 1;
        wrap->res.xbox_layout = fix->xbox_layout;
        wrap->res.pc_layout = fix->pc_layout;
        wrap->res.dimension = dimension;
        memcpy(&wrap->res.format, tex_desc + RD_FORMAT, 4);
        memcpy(&wrap->res.width, tex_desc + RD_WIDTH, 8);
        memcpy(&wrap->res.height, tex_desc + RD_HEIGHT, 4);
        memcpy(&wrap->res.flags, tex_desc + RD_FLAGS, 4);
        wrap->shadow_real = shadow;
        if (desc_shadow_on(self)) {
            devicex_xdesc_register_texture(guest_va, shadow);
            wrap->xdesc_console_addr = guest_va;
        }
        *out = wrap;
        InterlockedIncrement(&self->placed_resources);
        InterlockedIncrement(&self->translations);
        InterlockedIncrement(&self->probe_translations);
        record_layout(self, 0x160, fix, wrap, S_OK);
        return S_OK;
    }
    if (flags & 7u) {   /* RT | DEPTH_STENCIL | UNORDERED_ACCESS */
        return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                      "CreatePlacedResourceX refused: a placed texture with RT/DS/UAV flags is "
                      "not CPU-uploaded (dimension %u)", dimension);
    }
    if (!self->host.xmem_backend) {
        return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                      "CreatePlacedResourceX refused: no xmem_backend host service, so the "
                      "guest span of the placed texture is unknown");
    }
    if (self->host.xmem_backend((const void*)(uintptr_t)guest_va, &backend, &cpu_visible,
                                &allocation_size, &resource_size) != 0 ||
        allocation_size == 0) {
        return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                      "CreatePlacedResourceX refused: the XMem allocation at 0x%llX has no "
                      "reported size", (unsigned long long)guest_va);
    }
    {
        uint64_t base_offset = 0;
        /* The span is what is left in the allocation from the placed VA.  Use
         * the resolve offset when available; otherwise the whole allocation. */
        void* backing = NULL;
        uint64_t backing_va = 0;
        if (self->host.xmem_resolve &&
            self->host.xmem_resolve((const void*)(uintptr_t)guest_va, &backing, &backing_va,
                                    &base_offset) == 0 && backing) {
            span = base_offset < allocation_size ? allocation_size - base_offset : 0;
        } else {
            span = allocation_size;
        }
    }
    if (!span) {
        return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                      "CreatePlacedResourceX refused: the placed texture has no guest span");
    }
    if (FAILED(devicex_texboot_create_shadow(self->real, fix->pc, &shadow)) || !shadow) {
        uint32_t fmt = 0;
        uint64_t w = 0;
        uint32_t h = 0;
        memcpy(&fmt, fix->pc + RD_FORMAT, 4);
        memcpy(&w, fix->pc + RD_WIDTH, 8);
        memcpy(&h, fix->pc + RD_HEIGHT, 4);
        return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                      "CreatePlacedResourceX refused: the native DEFAULT shadow texture could "
                      "not be created (format 0x%X, %llux%u)", fmt,
                      (unsigned long long)w, h);
    }
    /* devicex_texboot_create_shadow creates the shadow in COMMON, so that is the
     * state the module's copy barriers must start and end in.  The guest's
     * requested state stays in initial_state; the proxy's barrier tracker moves
     * pc_state from COMMON on the first barrier. */
    resting = 0u;   /* D3D12_RESOURCE_STATE_COMMON (the shadow's create state) */
    if (tiled) {
        devicex_texboot_plan plan;
        devicex_texboot_subresource* subs = NULL;
        uint32_t sub_count;
        uint32_t mips = 0;
        uint32_t arrays = 0;
        int32_t dr;
        if (!tiled_textures_on(self)) {
            InterlockedIncrement(&self->tiled_refusals);
            record_layout(self, 0x160, fix, NULL, E_NOTIMPL);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                          "CreatePlacedResourceX refused: Xbox-tiled texture layout 0x%X needs "
                          "DEVICEX_FLAG_TILED_TEXTURES (DEVICEX_TILED_TEXTURES=1); the layout "
                          "record was kept for planning",
                          fix->xbox_layout);
        }
        if (!self->detile) {
            InterlockedIncrement(&self->tiled_refusals);
            record_layout(self, 0x160, fix, NULL, E_NOTIMPL);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                          "CreatePlacedResourceX refused: Xbox-tiled texture layout 0x%X has no "
                          "detile service (the built-in tools/texture-boot model is off; a host "
                          "may install one with devicex_proxy_set_detile)",
                          fix->xbox_layout);
        }
        memcpy(&mips, fix->pc + RD_MIPS, 2);
        memcpy(&arrays, fix->pc + RD_DEPTH, 2);
        if (!mips) mips = 1;
        if (!arrays) arrays = 1;
        if (dimension == 3u) arrays = 1;   /* TEXTURE3D: one subresource chain */
        sub_count = mips * arrays;
        if (!sub_count || sub_count > 65535u) {
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                          "CreatePlacedResourceX refused: %u subresources (mips %u, array %u) "
                          "is not a usable tiled shape", sub_count, mips, arrays);
        }
        subs = (devicex_texboot_subresource*)calloc(sub_count, sizeof(*subs));
        if (!subs) {
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_OUTOFMEMORY, ret, riid, NULL,
                          "CreatePlacedResourceX refused: no memory for the subresource plan");
        }
        if (FAILED(devicex_texboot_plan_for2(self->real, fix->pc, &plan, subs, sub_count))) {
            free(subs);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                          "CreatePlacedResourceX refused: the tiled texture footprint could not "
                          "be planned (layout 0x%X)", fix->xbox_layout);
        }
        /* The plan's desc is the PC (UNKNOWN) layout; carry the console layout
         * and the Xbox-only desc word, then resolve the named mode. */
        plan.xbox_layout = fix->xbox_layout;
        plan.ext_0x34 = fix->ext34;
        devicex_texboot_resolve(&plan);
        if (!plan.layout_known) {
            free(subs);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                          "CreatePlacedResourceX refused: texture layout 0x%X is not a named "
                          "Xbox layout (%s)", fix->xbox_layout, plan.mode_reason);
        }
        if (!plan.mode_supported) {
            if (self->detile == devicex_texboot_detile_default) {
                /* The built-in tools/texture-boot model does not cover this
                 * layout: refuse by name, never guess. */
                InterlockedIncrement(&self->tiled_refusals);
                record_layout(self, 0x160, fix, NULL, E_NOTIMPL);
                free(subs);
                ((fn_release)(*(void***)shadow)[2])(shadow);
                return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                              "CreatePlacedResourceX refused: Xbox-tiled texture layout 0x%X "
                              "(%s) is not modelled: %s", fix->xbox_layout, plan.layout_name,
                              plan.mode_reason);
            }
            /* A host detile callback may implement more than the built-in
             * model.  It owns the exact console footprint in that case, so the
             * guest span is the only bound the proxy can enforce. */
            log_event(self, 0x160, S_FALSE, ret, riid,
                      "T-160-PLACED-TEX: layout 0x%X (%s) is outside the built-in model "
                      "(%s); the host detile callback owns the footprint, bounded by the "
                      "%llu-byte guest span", fix->xbox_layout, plan.layout_name,
                      plan.mode_reason, (unsigned long long)span);
            plan.tiled_size = span;
        }
        if (!plan.tiled_size || plan.tiled_size > span) {
            free(subs);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                          "CreatePlacedResourceX refused: the %s tiled surface is %llu bytes, "
                          "which does not fit the %llu-byte guest span (exact footprint check)",
                          plan.layout_name, (unsigned long long)plan.tiled_size,
                          (unsigned long long)span);
        }
        linear = malloc((size_t)plan.footprint_total);
        if (!linear) {
            free(subs);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_OUTOFMEMORY, ret, riid, NULL,
                          "CreatePlacedResourceX refused: no memory for the detiled upload");
        }
        dr = devicex_texboot_detile(self->detile, self->detile_user, &plan,
                                    (const void*)(uintptr_t)guest_va, linear);
        free(subs);
        if (dr != 0) {
            free(linear);
            ((fn_release)(*(void***)shadow)[2])(shadow);
            return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                          "CreatePlacedResourceX refused: the detile service failed (%ld) for "
                          "layout 0x%X (%s)", (long)dr, fix->xbox_layout, plan.layout_name);
        }
        span = plan.footprint_total;
        InterlockedIncrement(&self->tiled_shadows);
        log_event(self, 0x160, S_OK, ret, riid,
                  "T-160-PLACED-TEX: detiled layout 0x%X (%s, %llu-byte console surface) into "
                  "the %llu-byte PC upload buffer", fix->xbox_layout, plan.layout_name,
                  (unsigned long long)plan.tiled_size,
                  (unsigned long long)plan.footprint_total);
    }
    if (SUCCEEDED(devicex_cpuup_track(self->real, shadow,
                                      tiled ? linear : (void*)(uintptr_t)guest_va,
                                      (size_t)span, NULL, resting))) {
        tracked = 1;
        InterlockedIncrement(&self->cpu_upload_tracks);
    } else {
        free(linear);
        ((fn_release)(*(void***)shadow)[2])(shadow);
        return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                      "CreatePlacedResourceX refused: the shadow texture did not match the guest "
                      "footprint (span %llu, resting state 0x%X)",
                      (unsigned long long)span, resting);
    }
    wrap = wrap_create(self, shadow, KIND_RESOURCE);
    if (!wrap) {
        devicex_cpuup_untrack(shadow);
        free(linear);
        ((fn_release)(*(void***)shadow)[2])(shadow);
        return refuse(self, 0x160, E_OUTOFMEMORY, ret, riid, NULL,
                      "CreatePlacedResourceX refused: wrapper allocation failed");
    }
    /* The wrapper owns its own reference; drop the creation reference. */
    ((fn_release)(*(void***)shadow)[2])(shadow);
    wrap->res.kind = DEVICEX_RESOURCE_KIND_VIEW;
    wrap->res.pc = shadow;
    wrap->res.xmem_cpu = (void*)(uintptr_t)guest_va;
    wrap->res.xmem_gpu_va = guest_va;
    wrap->res.xmem_backing = shadow;
    wrap->res.xmem_offset = 0;
    wrap->res.xmem_size = span;
    wrap->res.pc_gpu_va = 0;            /* a texture has no buffer GPU VA */
    wrap->res.pc_state = resting;
    wrap->res.initial_state = (uint32_t)state;
    wrap->res.state_known = 1;
    wrap->res.xbox_layout = fix->xbox_layout;
    wrap->res.pc_layout = fix->pc_layout;
    wrap->res.dimension = dimension;
    memcpy(&wrap->res.format, fix->pc + RD_FORMAT, 4);
    memcpy(&wrap->res.width, fix->pc + RD_WIDTH, 8);
    memcpy(&wrap->res.height, fix->pc + RD_HEIGHT, 4);
    memcpy(&wrap->res.flags, fix->pc + RD_FLAGS, 4);
    wrap->shadow_real = shadow;
    wrap->shadow_tracked = tracked;
    wrap->shadow_tiled = tiled ? 1u : 0u;
    wrap->linear_upload = linear;
    /* The T# base address the title writes is the placed VA (assumption,
     * documented in the README): register the shadow under it. */
    if (desc_shadow_on(self)) {
        devicex_xdesc_register_texture(guest_va, shadow);
        wrap->xdesc_console_addr = guest_va;
    }
    *out = wrap;
    InterlockedIncrement(&self->placed_resources);
    InterlockedIncrement(&self->translations);
    if (fix->probe_needed) InterlockedIncrement(&self->probe_translations);
    record_layout(self, 0x160, fix, wrap, S_OK);
    log_event(self, 0x160, S_OK, ret, riid,
              "[%s] T-160-PLACED-TEX: guest VA 0x%llX -> DEFAULT shadow %p (%llux%u, %s, "
              "span %llu, resting 0x%X)",
              tier_tag(fix->probe_needed), (unsigned long long)guest_va, shadow,
              (unsigned long long)wrap->res.width, wrap->res.height,
              tiled ? "Xbox-tiled, detiled" : "linear guest rows",
              (unsigned long long)span, resting);
    return S_OK;
}

static HRESULT STDMETHODCALLTYPE proxy_placed_x(void* self_pointer, UINT64 guest_va,
                                                const void* desc, UINT64 state,
                                                const void* clear, const IID* riid,
                                                void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    desc_fix fix;
    HRESULT shape;
    void* backing = NULL;
    uint64_t backing_va = 0;
    uint64_t offset = 0;
    uint64_t pc_va = 0;
    uint64_t size = 0;
    uint32_t backend = 0;
    uint32_t cpu_visible = 0;
    uint32_t dimension = 0;
    struct devicex_wrap* wrap;
    if (!out || !range_writable(out, sizeof(void*))) {
        return refuse(self, 0x160, E_POINTER, ret, riid, NULL,
                      "CreatePlacedResourceX refused: ppv is not writable");
    }
    *out = NULL;
    if (!riid || !range_readable(riid, sizeof(GUID)) ||
        kind_from_iid(riid) != KIND_RESOURCE) {
        return refuse(self, 0x160, E_NOINTERFACE, ret,
                      riid && range_readable(riid, sizeof(GUID)) ? riid : NULL, NULL,
                      "CreatePlacedResourceX refused: riid is not an ID3D12Resource IID");
    }
    if (!desc || !range_readable(desc, RD_PC_BYTES)) {
        return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                      "CreatePlacedResourceX refused: pDesc is NULL or unreadable");
    }
    if (!guest_va) {
        return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                      "CreatePlacedResourceX refused: GPU virtual address is 0");
    }
    /* pOptimizedClearValue is not applied: the PC backing resource already
     * exists, so there is no create-time clear to forward. */
    (void)clear;
    if ((uint32_t)state == 0xFFFFFFFFu) state = 0u;
    memcpy(&dimension, (const unsigned char*)desc + RD_DIMENSION, 4);
    shape = fix_resource_desc(desc, HEAP_TYPE_DEFAULT, 0, &fix);
    if (FAILED(shape)) {
        return refuse(self, 0x160, shape == E_POINTER ? E_POINTER : E_NOTIMPL, ret, riid,
                      NULL, "CreatePlacedResourceX refused: %s", fix.why);
    }
    if (dimension != 1u) {
        if (!cpu_upload_on(self)) {
            return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                          "CreatePlacedResourceX refused: dimension %u needs Xbox tiling at a raw "
                          "VA (SPEC section 4.2/4.3); only buffers can be aliased directly "
                          "(enable DEVICEX_CPU_UPLOAD for a shadow-texture upload)", dimension);
        }
        return placed_texture_shadow(self, guest_va, desc, &fix, state, riid, out, ret,
                                     dimension);
    }
    if (fix.probe_needed && !is_probe(self)) {
        record_layout(self, 0x160, &fix, NULL, E_NOTIMPL);
        return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                      "[strict] CreatePlacedResourceX refused: needs PROBE (%s)", fix.why);
    }
    if (!self->host.xmem_resolve) {
        return refuse(self, 0x160, E_NOTIMPL, ret, riid, NULL,
                      "CreatePlacedResourceX refused: no gdkhost_xmem_gpu_resolve host service "
                      "is bound, so the guest VA cannot be resolved to a PC resource");
    }
    int owns_backing = 0;
    if (self->host.xmem_resolve((const void*)(uintptr_t)guest_va, &backing, &backing_va,
                                &offset) != 0 || !backing) {
        if (is_probe(self)) {
            uint32_t heap_props[5] = { 1u, 0u, 0u, 1u, 1u }; /* D3D12_HEAP_TYPE_DEFAULT */
            unsigned char buf_desc[RD_PC_BYTES];
            uint64_t zero64 = 0u;
            uint32_t pc_flags = 0u;
            fn_committed real_committed = (fn_committed)self->real_vtable[SLOT_CREATE_COMMITTED];
            HRESULT chr;
            memcpy(buf_desc, fix.pc, RD_PC_BYTES);
            memcpy(buf_desc + RD_ALIGNMENT, &zero64, 8);
            memcpy(&pc_flags, buf_desc + RD_FLAGS, 4);
            pc_flags &= 0x0Cu; /* ALLOW_UNORDERED_ACCESS | DENY_SHADER_RESOURCE */
            memcpy(buf_desc + RD_FLAGS, &pc_flags, 4);
            {
                uint64_t orig_w = 0;
                memcpy(&orig_w, buf_desc + RD_WIDTH, 8);
                InterlockedIncrement(&g_placed_buf_cnt);
                InterlockedAdd64(&g_placed_buf_est_bytes, (LONG64)orig_w);
            }
            chr = real_committed(self->real, heap_props, 0u, buf_desc,
                                 0u, NULL, riid, &backing);
            if (chr == E_OUTOFMEMORY) {
                uint64_t w_small = 65536ull;
                static volatile LONG buf_oom = 0;
                uint64_t orig_w = 0;
                memcpy(&orig_w, buf_desc + RD_WIDTH, 8);
                memcpy(buf_desc + RD_WIDTH, &w_small, 8);
                chr = real_committed(self->real, heap_props, 0u, buf_desc,
                                     0u, NULL, riid, &backing);
                if (SUCCEEDED(chr) && InterlockedIncrement(&buf_oom) <= 8) {
                    log_event(self, 0x160, S_OK, ret, riid,
                              "[probe] placed_buf.oom_shrink #%ld: width=%llu -> 65536",
                              (long)buf_oom, (unsigned long long)orig_w);
                }
            }
            if (SUCCEEDED(chr) && backing) {
                offset = 0;
                owns_backing = 1;
            } else {
                log_event(self, 0x160, chr, ret, riid,
                          "CreatePlacedResourceX shadow buffer CreateCommittedResource failed: hr=0x%08lX width=%llu flags=0x%X",
                          (unsigned long)chr, (unsigned long long)(*(const uint64_t*)(buf_desc + RD_WIDTH)), pc_flags);
            }
        }
        if (!backing) {
            return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                          "CreatePlacedResourceX refused: guest VA 0x%llX is not inside an XMem "
                          "GRAPHICS_* allocation", (unsigned long long)guest_va);
        }
    }
    memcpy(&size, fix.pc + RD_WIDTH, 8);
    if (self->host.xmem_backend) {
        uint64_t allocation_size = 0;
        uint64_t resource_size = 0;
        if (self->host.xmem_backend((const void*)(uintptr_t)guest_va, &backend, &cpu_visible,
                                    &allocation_size, &resource_size) == 0) {
            if (allocation_size > offset) {
                uint64_t available = allocation_size - offset;
                if (size > available) {
                    return refuse(self, 0x160, E_INVALIDARG, ret, riid, NULL,
                                  "CreatePlacedResourceX refused: %llu-byte buffer does not fit "
                                  "the %llu bytes left in the XMem allocation",
                                  (unsigned long long)size, (unsigned long long)available);
                }
            }
        }
    }
    {
        UINT64 (*gpu_va_of)(void*) = (UINT64 (STDMETHODCALLTYPE*)(void*))(*(void***)backing)[11];
        pc_va = gpu_va_of(backing) + offset;
    }
    wrap = wrap_create(self, backing, KIND_RESOURCE);
    if (owns_backing) {
        ((fn_release)(*(void***)backing)[2])(backing);
    }
    if (!wrap) {
        return refuse(self, 0x160, E_OUTOFMEMORY, ret, riid, NULL,
                      "CreatePlacedResourceX refused: wrapper allocation failed");
    }
    /* The XMem registry owns its own reference to the backing resource; the
     * wrapper took its own in wrap_create. */
    wrap->res.kind = DEVICEX_RESOURCE_KIND_VIEW;
    wrap->res.pc = backing;
    wrap->res.xmem_cpu = (void*)(uintptr_t)guest_va;
    wrap->res.xmem_gpu_va = guest_va;
    wrap->res.xmem_backing = backing;
    wrap->res.xmem_offset = offset;
    wrap->res.xmem_size = size;
    wrap->res.xmem_backend = backend;
    wrap->res.xmem_cpu_visible = cpu_visible;
    wrap->res.pc_gpu_va = pc_va;
    wrap->shadow_buf_owned = (uint8_t)owns_backing;
    if (guest_va && pc_va && size) {
        AcquireSRWLockExclusive(&self->wrap_lock);
        if (!wrap->in_va) {
            wrap->next_va = self->va_wraps;
            wrap->prev_va = NULL;
            if (self->va_wraps) self->va_wraps->prev_va = wrap;
            self->va_wraps = wrap;
            wrap->in_va = 1;
            va_idx_add(self, wrap);
        }
        ReleaseSRWLockExclusive(&self->wrap_lock);
    }
    wrap->res.pc_state = 0u;            /* D3D12_RESOURCE_STATE_COMMON: what gdk-host uses */
    wrap->res.initial_state = (uint32_t)state;
    wrap->res.state_known = 1;
    wrap->res.xbox_layout = fix.xbox_layout;
    wrap->res.pc_layout = fix.pc_layout;
    wrap->res.dimension = dimension;
    memcpy(&wrap->res.format, fix.pc + RD_FORMAT, 4);
    memcpy(&wrap->res.width, fix.pc + RD_WIDTH, 8);
    memcpy(&wrap->res.height, fix.pc + RD_HEIGHT, 4);
    memcpy(&wrap->res.flags, fix.pc + RD_FLAGS, 4);
    wrap->res_first_use = 1;
    /* A raw V# written into a shadow heap names the guest VA.  Register the
     * backing resource with the console VA and the PC VA of the allocation. */
    if (desc_shadow_on(self)) {
        devicex_xdesc_register_buffer(guest_va, wrap->res.xmem_size, backing, pc_va);
        wrap->xdesc_console_addr = guest_va;
    }
    *out = wrap;
    InterlockedIncrement(&self->placed_resources);
    InterlockedIncrement(&self->translations);
    if (fix.probe_needed) InterlockedIncrement(&self->probe_translations);
    record_layout(self, 0x160, &fix, wrap, S_OK);
    {
        static volatile LONG placed_log = 0;
        if (InterlockedIncrement(&placed_log) <= 16) {
            log_event(self, 0x160, S_OK, ret, riid,
                      "[%s] T-160-PLACED-X: guest VA 0x%llX -> PC resource %p +0x%llX (PC VA 0x%llX, "
                      "%llu bytes, backend %u%s)%s%s",
                      tier_tag(fix.probe_needed), (unsigned long long)guest_va, backing,
                      (unsigned long long)offset, (unsigned long long)pc_va,
                      (unsigned long long)size, backend, cpu_visible ? " CPU-visible" : " staging",
                      fix.why[0] ? ": " : "", fix.why);
        }
    }
    return S_OK;
}

/* ---- device slot 48 (+0x180): CreateCommandQueueX ----------------------- */

static HRESULT STDMETHODCALLTYPE proxy_create_queue_x(void* self_pointer, const void* desc,
                                                      const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    uint32_t type = 0;
    unsigned char pc[16];
    HRESULT hr;
    if (!desc || !range_readable(desc, 4)) {
        return refuse(self, 0x180, E_INVALIDARG, ret, riid, out,
                      "T-180-CREATE-QUEUE-X refused: pDescX is NULL or unreadable");
    }
    memcpy(&type, desc, 4);
    if (type > 3u) {
        return refuse(self, 0x180, E_INVALIDARG, ret, riid, out,
                      "T-180-CREATE-QUEUE-X refused: queue type %u is not a PC list type", type);
    }
    /* SPEC section 3.1: only dword 0 (Type) is agreed; everything else is
     * defaulted.  The field order of the rest is disputed. */
    memset(pc, 0, sizeof(pc));
    memcpy(pc, &type, 4);
    hr = ((fn_create3)self->real_vtable[SLOT_CREATE_COMMAND_QUEUE])(
        self->real, pc, riid, out);
    wrap_out(self, hr, riid, out, KIND_QUEUE);
    if (SUCCEEDED(hr) && out && *out) {
        struct devicex_wrap* wrap = wrap_from_guest(*out);
        if (wrap) {
            wrap->queue_type = type;
            if (type == 0u) self->present_queue = wrap->real;
        }
    }
    InterlockedIncrement(&self->translations);
    if (!is_probe(self)) {
        log_event(self, 0x180, hr, ret, riid,
                  "[strict] T-180-CREATE-QUEUE-X: Type %u -> PC slot 8 (remaining desc fields "
                  "defaulted; SPEC section 3.1 disputes their order)", type);
    } else {
        log_event(self, 0x180, hr, ret, riid,
                  "[probe] T-180-CREATE-QUEUE-X: Type %u -> PC slot 8, desc dwords 1..3 dropped",
                  type);
    }
    return hr;
}

/* ---- device slots 78/79/80 (+0x270..+0x280): frame events -------------- */

#define DXGI_IID_IDXGIDevice \
    { 0x54ec77fa, 0x1377, 0x44e6, { 0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c } }

/* Verify that an IDXGIOutput belongs to this device's adapter (SPEC section
 * 7.1: a foreign output is E_INVALIDARG).  Returns 1 = match, 0 = mismatch,
 * -1 = could not be verified. */
static int output_matches_device(struct devicex_proxy* self, void* output)
{
    static const GUID iid_idxgi_device = DXGI_IID_IDXGIDevice;
    void* dxgi_device = NULL;
    void* adapter = NULL;
    void* out_adapter = NULL;
    unsigned char device_desc[0x140];
    unsigned char adapter_desc[0x140];
    int result = -1;
    if (!output || !self || !self->real_vtable) return -1;
    if (FAILED(((fn_qi)self->real_vtable[0])(self->real, &iid_idxgi_device, &dxgi_device)) ||
        !dxgi_device) {
        return -1;
    }
    /* IDXGIDevice::GetAdapter is slot 7. */
    if (FAILED(((HRESULT (STDMETHODCALLTYPE*)(void*, void**))(*(void***)dxgi_device)[7])(
            dxgi_device, &adapter)) || !adapter) {
        ((fn_release)(*(void***)dxgi_device)[2])(dxgi_device);
        return -1;
    }
    memset(device_desc, 0, sizeof(device_desc));
    memset(adapter_desc, 0, sizeof(adapter_desc));
    /* IDXGIAdapter::GetDesc is slot 8 (hidden result pointer). */
    ((fn_ret_ptr)(*(void***)adapter)[8])(adapter, device_desc);
    /* IDXGIOutput::GetParent is slot 11. */
    if (SUCCEEDED(((HRESULT (STDMETHODCALLTYPE*)(void*, const GUID*, void**))
                       (*(void***)output)[11])(output, &devicex_iid_IUnknown_v,
                                               &out_adapter)) && out_adapter) {
        ((fn_ret_ptr)(*(void***)out_adapter)[8])(out_adapter, adapter_desc);
        /* DXGI_ADAPTER_DESC: Description[128 wchar] then VendorId..DedicatedVideoMemory
         * then AdapterLuid at +0x110 (8 bytes). */
        result = memcmp(device_desc + 0x110, adapter_desc + 0x110, 8) == 0 ? 1 : 0;
        ((fn_release)(*(void***)out_adapter)[2])(out_adapter);
    }
    ((fn_release)(*(void***)adapter)[2])(adapter);
    ((fn_release)(*(void***)dxgi_device)[2])(dxgi_device);
    return result;
}

static struct devicex_wrap* direct_queue_wrap(struct devicex_proxy* self)
{
    struct devicex_wrap* walk;
    struct devicex_wrap* found = NULL;
    if (!self) return NULL;
    AcquireSRWLockShared(&self->wrap_lock);
    for (walk = self->wraps; walk; walk = walk->next_proxy) {
        if (walk->kind == KIND_QUEUE && walk->queue_type == 0u) { found = walk; break; }
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return found;
}

/* ---- display-flip notification objects (ScheduleFrameEventX event 2) ----- */

/* The console's flip-notification event takes a D3D12XBOX_SCHEDULE_FRAME_
 * OBJECT_LIST { UINT32 Count; HANDLE* pObjects } (SPEC section 7.1, XCL).  The
 * proxy duplicates the handles so they outlive the title's own and signals
 * them from PresentX after the bridge has presented; without that a title that
 * waits on the flip object deadlocks in WaitForSingleObject. */
#define DEVICEX_FLIP_EVENT_MAX 64u

static void flip_events_replace(struct devicex_proxy* self, uint32_t count,
                                const void* const* objects)
{
    void** copies = NULL;
    uint32_t made = 0;
    uint32_t i;
    if (!self) return;
    if (count > DEVICEX_FLIP_EVENT_MAX) count = DEVICEX_FLIP_EVENT_MAX;
    if (count) {
        copies = (void**)calloc(count, sizeof(void*));
        if (!copies) return;
        for (i = 0; i < count; i++) {
            HANDLE copy = NULL;
            if (!objects[i]) continue;
            if (DuplicateHandle(GetCurrentProcess(), (HANDLE)objects[i],
                                GetCurrentProcess(), &copy, 0, FALSE,
                                DUPLICATE_SAME_ACCESS)) {
                copies[made++] = (void*)copy;
            }
        }
    }
    AcquireSRWLockExclusive(&self->wrap_lock);
    for (i = 0; i < self->flip_event_count; i++) {
        if (self->flip_events[i]) CloseHandle((HANDLE)self->flip_events[i]);
    }
    free(self->flip_events);
    self->flip_events = copies;
    self->flip_event_count = made;
    self->flip_event_capacity = count;
    ReleaseSRWLockExclusive(&self->wrap_lock);
}

static void flip_events_signal(struct devicex_proxy* self)
{
    uint32_t i;
    if (!self) return;
    AcquireSRWLockShared(&self->wrap_lock);
    for (i = 0; i < self->flip_event_count; i++) {
        if (self->flip_events[i]) SetEvent((HANDLE)self->flip_events[i]);
    }
    ReleaseSRWLockShared(&self->wrap_lock);
}

static void flip_events_free(struct devicex_proxy* self)
{
    uint32_t i;
    if (!self) return;
    for (i = 0; i < self->flip_event_count; i++) {
        if (self->flip_events[i]) CloseHandle((HANDLE)self->flip_events[i]);
    }
    free(self->flip_events);
    self->flip_events = NULL;
    self->flip_event_count = 0;
    self->flip_event_capacity = 0;
}

/* Device +0x270 SetFrameIntervalX(output, interval_us, period, flags). */
static HRESULT STDMETHODCALLTYPE proxy_frame_interval(void* self_pointer, void* output,
                                                      UINT32 interval_us, UINT32 period,
                                                      UINT32 flags)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    struct devicex_wrap* queue;
    HRESULT hr;
    int luid;
    if (!self->host.pxb_set_interval) {
        return refuse(self, 0x270, E_NOTIMPL, ret, NULL, NULL,
                      "SetFrameIntervalX needs the presentx-bridge host services "
                      "(pxb_set_frame_interval); none are bound");
    }
    if (flags != 0u) {
        return refuse(self, 0x270, E_NOTIMPL, ret, NULL, NULL,
                      "SetFrameIntervalX refused: flags 0x%X has no measured meaning", flags);
    }
    if (period < 1u || period > 4u) {
        return refuse(self, 0x270, E_INVALIDARG, ret, NULL, NULL,
                      "SetFrameIntervalX refused: period %u (measured range is 1..4)", period);
    }
    if (interval_us < 1000u || interval_us > 1000000u) {
        return refuse(self, 0x270, E_INVALIDARG, ret, NULL, NULL,
                      "SetFrameIntervalX refused: interval %u us is outside 1000..1000000",
                      interval_us);
    }
    luid = output_matches_device(self, output);
    if (luid == 0) {
        return refuse(self, 0x270, E_INVALIDARG, ret, NULL, NULL,
                      "SetFrameIntervalX refused: the IDXGIOutput belongs to a different adapter");
    }
    if (luid < 0 && output) {
        log_event(self, 0x270, S_FALSE, ret, NULL,
                  "[probe] SetFrameIntervalX: output LUID could not be verified; accepted");
    }
    queue = direct_queue_wrap(self);
    hr = presentx_ensure(self, queue ? queue->real : self->present_queue,
                         self->present_width, self->present_height, self->present_format);
    if (FAILED(hr)) return hr;
    hr = (HRESULT)self->host.pxb_set_interval(self->present_bridge, interval_us);
    if (SUCCEEDED(hr)) {
        self->present_period = period;
        self->present_period_set = 1;
        self->pxstats.frame_interval_calls++;
        InterlockedIncrement(&self->translations);
        log_event(self, 0x270, hr, ret, NULL,
                  "[strict] T-270-FRAME-INTERVAL: %u us, period %u -> pxb_set_frame_interval",
                  interval_us, period);
    }
    return hr;
}

/* Device +0x278 ScheduleFrameEventX(event, offset_us, pSignals, flags). */
static HRESULT STDMETHODCALLTYPE proxy_schedule_frame(void* self_pointer, UINT32 event_id,
                                                      UINT32 offset_us, const void* signals,
                                                      UINT32 flags)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    struct devicex_wrap* queue;
    HRESULT hr;
    if (!self->host.pxb_schedule) {
        return refuse(self, 0x278, E_NOTIMPL, ret, NULL, NULL,
                      "ScheduleFrameEventX needs the presentx-bridge host services "
                      "(pxb_schedule_frame_event); none are bound");
    }
    if (event_id == 2u) {
        /* Display-flip notification: a D3D12XBOX_SCHEDULE_FRAME_OBJECT_LIST
         * { UINT32 Count; HANDLE* pObjects } (SPEC section 7.1).  The objects
         * are signalled from PresentX after the bridge presents, which is what
         * unblocks a title waiting on the flip.  flags 1 = unschedule. */
        const unsigned char* list = (const unsigned char*)signals;
        uint32_t count = 0;
        void* objects = NULL;
        if (flags == 1u) {
            flip_events_replace(self, 0, NULL);
            self->pxstats.schedule_calls++;
            log_event(self, 0x278, S_OK, ret, NULL,
                      "[strict] T-278-SCHEDULE-FRAME-EVENT: event 2 (flip) unscheduled");
            return S_OK;
        }
        if (flags != 0u) {
            return refuse(self, 0x278, E_NOTIMPL, ret, NULL, NULL,
                          "ScheduleFrameEventX refused: flip event flags 0x%X have no measured "
                          "meaning (1 = unschedule)", flags);
        }
        if (offset_us != 0u) {
            return refuse(self, 0x278, E_NOTIMPL, ret, NULL, NULL,
                          "ScheduleFrameEventX refused: flip event offset %u us (only offset 0 "
                          "is measured for the display-flip event)", offset_us);
        }
        if (!list) {
            /* target title calls ScheduleFrameEventX(event=2, offset=0, pSignals=NULL, flags=0)
             * during boot to clear/unschedule the display-flip notification. */
            flip_events_replace(self, 0, NULL);
            self->pxstats.schedule_calls++;
            log_event(self, 0x278, S_OK, ret, NULL,
                      "[strict] T-278-SCHEDULE-FRAME-EVENT: event 2 (flip) NULL list -> cleared S_OK");
            return S_OK;
        }
        if (!range_readable(list, 16)) {
            const void* single_handle = (const void*)list;
            flip_events_replace(self, 1, &single_handle);
            self->pxstats.schedule_calls++;
            InterlockedIncrement(&self->translations);
            log_event(self, 0x278, S_OK, ret, NULL,
                      "[strict] T-278-SCHEDULE-FRAME-EVENT: event 2 (display flip) HANDLE %p -> S_OK",
                      single_handle);
            return S_OK;
        }
        memcpy(&count, list, 4);
        memcpy(&objects, list + 8, sizeof(void*));
        if (!count || !objects) {
            return refuse(self, 0x278, E_INVALIDARG, ret, NULL, NULL,
                          "ScheduleFrameEventX refused: the flip event list has Count %u and "
                          "pObjects %p", count, objects);
        }
        if (count > DEVICEX_FLIP_EVENT_MAX) {
            return refuse(self, 0x278, E_INVALIDARG, ret, NULL, NULL,
                          "ScheduleFrameEventX refused: %u flip objects (the bound is %u)",
                          count, (uint32_t)DEVICEX_FLIP_EVENT_MAX);
        }
        if (!range_readable(objects, (size_t)count * sizeof(void*))) {
            return refuse(self, 0x278, E_POINTER, ret, NULL, NULL,
                          "ScheduleFrameEventX refused: the %u flip handles are not readable",
                          count);
        }
        flip_events_replace(self, count, (const void* const*)objects);
        self->pxstats.schedule_calls++;
        InterlockedIncrement(&self->translations);
        log_event(self, 0x278, S_OK, ret, NULL,
                  "[strict] T-278-SCHEDULE-FRAME-EVENT: event 2 (display flip) -> %u handle(s) "
                  "signalled after PresentX", count);
        return S_OK;
    }
    if (event_id != 0u) {
        return refuse(self, 0x278, E_NOTIMPL, ret, NULL, NULL,
                      "ScheduleFrameEventX refused: event %u (measured events are 0 = origin "
                      "and 2 = display flip)", event_id);
    }
    if (signals != NULL) {
        return refuse(self, 0x278, E_INVALIDARG, ret, NULL, NULL,
                      "ScheduleFrameEventX refused: the origin event takes no signal list");
    }
    queue = direct_queue_wrap(self);
    hr = presentx_ensure(self, queue ? queue->real : self->present_queue,
                         self->present_width, self->present_height, self->present_format);
    if (FAILED(hr)) return hr;
    if (flags == 1u) {
        /* Unschedule: the bridge has no explicit unschedule, so pacing is
         * turned off (documented mapping). */
        hr = (HRESULT)self->host.pxb_set_interval(self->present_bridge, 0u);
        log_event(self, 0x278, hr, ret, NULL,
                  "[strict] T-278-SCHEDULE-FRAME-EVENT: flags 1 (unschedule) -> "
                  "pxb_set_frame_interval(0)");
        return hr;
    }
    if (flags != 0u) {
        return refuse(self, 0x278, E_NOTIMPL, ret, NULL, NULL,
                      "ScheduleFrameEventX refused: flags 0x%X has no measured meaning", flags);
    }
    hr = (HRESULT)self->host.pxb_schedule(self->present_bridge, offset_us);
    if (SUCCEEDED(hr)) {
        self->pxstats.schedule_calls++;
        InterlockedIncrement(&self->translations);
        log_event(self, 0x278, hr, ret, NULL,
                  "[strict] T-278-SCHEDULE-FRAME-EVENT: origin at +%u us -> "
                  "pxb_schedule_frame_event", offset_us);
    }
    return hr;
}

/* Device +0x280 WaitFrameEventX(event, timeout_ms, pAncillary, flags, pToken). */
static HRESULT STDMETHODCALLTYPE proxy_wait_frame(void* self_pointer, UINT32 event_id,
                                                  UINT32 timeout_ms, void* ancillary,
                                                  UINT32 flags, UINT64* token)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    struct devicex_wrap* queue;
    HRESULT hr;
    uint64_t value = 0;
    if (!self->host.pxb_wait) {
        return refuse(self, 0x280, E_NOTIMPL, ret, NULL, NULL,
                      "WaitFrameEventX needs the presentx-bridge host services "
                      "(pxb_wait_frame_event); none are bound");
    }
    if (event_id != 0u && event_id != 2u) {
        return refuse(self, 0x280, E_NOTIMPL, ret, NULL, NULL,
                      "WaitFrameEventX refused: event %u (measured events are 0 = origin and 2 = flip)",
                      event_id);
    }
    if (!token || !range_writable(token, sizeof(UINT64))) {
        return refuse(self, 0x280, E_INVALIDARG, ret, NULL, NULL,
                      "WaitFrameEventX refused: pToken is NULL or unreadable");
    }
    if (ancillary != NULL) {
        return refuse(self, 0x280, E_NOTIMPL, ret, NULL, NULL,
                      "WaitFrameEventX refused: pAncillary is not translated");
    }
    if (flags != 0u && flags != 2u) {
        return refuse(self, 0x280, E_NOTIMPL, ret, NULL, NULL,
                      "WaitFrameEventX refused: flags 0x%X (measured values are 0 and 2)", flags);
    }
    queue = direct_queue_wrap(self);
    hr = presentx_ensure(self, queue ? queue->real : self->present_queue,
                         self->present_width, self->present_height, self->present_format);
    if (FAILED(hr)) return hr;
    hr = (HRESULT)self->host.pxb_wait(self->present_bridge, timeout_ms, &value);
    self->pxstats.wait_calls++;
    if (hr == PXB_S_TIMEOUT) {
        self->pxstats.wait_timeouts++;
        *token = 0;
        log_event(self, 0x280, S_FALSE, ret, NULL,
                  "T-280-WAIT-FRAME-EVENT: pxb_wait_frame_event timed out after %u ms -> S_FALSE",
                  timeout_ms);
        return S_FALSE;
    }
    if (SUCCEEDED(hr)) {
        *token = value;
        self->pxstats.last_token = value;
        InterlockedIncrement(&self->translations);
        {
            static volatile LONG wfe_log = 0;
            if (InterlockedIncrement(&wfe_log) <= 8) {
                log_event(self, 0x280, hr, ret, NULL,
                          "[strict] T-280-WAIT-FRAME-EVENT -> pxb_wait_frame_event, token %llu",
                          (unsigned long long)value);
            }
        }
    }
    return hr;
}

/* ---- device slot 81 (+0x288): GetFrameStatisticsX --------------------- */

/* D3D12XBOX_FRAME_STATISTICS record: 0x38 bytes, { UINT32 Kind; UINT32
 * Reserved; UINT8 Data[48] } (SPEC section 7.1).  The per-kind payload layout
 * follows the measured record: Data[0] planeIndex, Data[8] syncQPC,
 * Data[16] flipQPC, Data[24] percentScanned (float), Data[42] a plane/view
 * count.  Only the kinds our evidence names are produced; any other bit is
 * E_INVALIDARG (SPEC: any bit in 0xFFEEEEFC is invalid). */
#define FRAME_STATS_RECORD_BYTES 0x38u
#define FRAME_STATS_KIND_INTERVAL   0x0001u
#define FRAME_STATS_KIND_EVENT      0x0002u
#define FRAME_STATS_KIND_RENDERING  0x0100u
#define FRAME_STATS_KIND_PRESENTING 0x1000u
#define FRAME_STATS_KIND_DISPLAY    0x10000u
#define FRAME_STATS_KIND_MASK       0x00111103u
#define FRAME_STATS_MAX_RECORDS     64u

static void frame_stats_put(unsigned char* record, uint32_t kind, uint32_t at,
                            const void* value, size_t size)
{
    if (at + size > FRAME_STATS_RECORD_BYTES) return;
    memcpy(record + at, value, size);
    (void)kind;
}

static HRESULT STDMETHODCALLTYPE proxy_frame_statistics(void* self_pointer, UINT64 token,
                                                        UINT32 kinds, UINT32* count,
                                                        void* records)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    devicex_pxb_frame_statistics stats;
    uint32_t capacity;
    uint32_t filled = 0;
    uint32_t asked = 0;
    uint64_t last_token;
    int64_t present_qpc;
    int64_t event_qpc;
    uint32_t interval_us;
    uint32_t period;
    long pxb_hr = 0;
    int stats_ok = 0;

    if (!count) {
        return refuse(self, 0x288, E_POINTER, ret, NULL, NULL,
                      "GetFrameStatisticsX refused: pCount is NULL");
    }
    capacity = *count;
    *count = 0;
    if (!token) {
        return refuse(self, 0x288, E_INVALIDARG, ret, NULL, NULL,
                      "GetFrameStatisticsX refused: token 0 is not a frame token");
    }
    if (kinds & ~(uint32_t)FRAME_STATS_KIND_MASK) {
        return refuse(self, 0x288, E_INVALIDARG, ret, NULL, NULL,
                      "GetFrameStatisticsX refused: kinds 0x%X carry bits outside the "
                      "measured set 0x%X", kinds, (uint32_t)FRAME_STATS_KIND_MASK);
    }
    if (capacity && !records) {
        return refuse(self, 0x288, E_POINTER, ret, NULL, NULL,
                      "GetFrameStatisticsX refused: room for %u records with a NULL record "
                      "pointer", capacity);
    }
    if (capacity > FRAME_STATS_MAX_RECORDS) capacity = FRAME_STATS_MAX_RECORDS;
    if (capacity && !range_writable(records, (size_t)capacity * FRAME_STATS_RECORD_BYTES)) {
        return refuse(self, 0x288, E_POINTER, ret, NULL, NULL,
                      "GetFrameStatisticsX refused: the %u-record buffer is not writable",
                      capacity);
    }
    if (!self->present_bridge) {
        /* No bridge, no frames: the token cannot be known. */
        log_event(self, 0x288, S_FALSE, ret, NULL,
                  "T-288-GET-FRAME-STATISTICS: no presentx-bridge yet -> S_FALSE (no frames)");
        return S_FALSE;
    }
    if (!self->host.pxb_stats) {
        return refuse(self, 0x288, E_NOTIMPL, ret, NULL, NULL,
                      "GetFrameStatisticsX needs the presentx-bridge statistics service "
                      "(pxb_get_frame_statistics); none are bound");
    }
    memset(&stats, 0, sizeof(stats));
    stats.struct_size = sizeof(stats);
    pxb_hr = self->host.pxb_stats(self->present_bridge, &stats, sizeof(stats));
    if (pxb_hr != 0) {
        return refuse(self, 0x288, (HRESULT)pxb_hr, ret, NULL, NULL,
                      "GetFrameStatisticsX: pxb_get_frame_statistics failed (0x%08lX; the "
                      "bridge's record size must match devicex_pxb_frame_statistics)",
                      (unsigned long)pxb_hr);
    }
    stats_ok = 1;
    last_token = stats_ok && stats.last_present_token ? stats.last_present_token
                                                     : self->last_present_token;
    if (!last_token || token != last_token) {
        static volatile LONG gfs_log = 0;
        if (InterlockedIncrement(&gfs_log) <= 8) {
            log_event(self, 0x288, S_FALSE, ret, NULL,
                      "T-288-GET-FRAME-STATISTICS: token %llu is not the last presented frame "
                      "(%llu) -> S_FALSE", (unsigned long long)token,
                      (unsigned long long)last_token);
        }
        return S_FALSE;
    }
    present_qpc = stats_ok && stats.last_present_qpc ? stats.last_present_qpc
                                                     : (int64_t)self->last_present_qpc;
    event_qpc = stats_ok ? stats.last_frame_event_qpc : 0;
    interval_us = stats_ok ? stats.interval_us : 0u;
    period = self->present_period_set ? self->present_period : 1u;
    for (asked = 0; asked < 32u; asked++) {
        uint32_t kind;
        unsigned char* record;
        if (asked == 0) kind = FRAME_STATS_KIND_INTERVAL;
        else if (asked == 1) kind = FRAME_STATS_KIND_EVENT;
        else if (asked == 2) kind = FRAME_STATS_KIND_RENDERING;
        else if (asked == 3) kind = FRAME_STATS_KIND_PRESENTING;
        else if (asked == 4) kind = FRAME_STATS_KIND_DISPLAY;
        else break;
        if (!(kinds & kind) || filled >= capacity) continue;
        record = (unsigned char*)records + (size_t)filled * FRAME_STATS_RECORD_BYTES;
        memset(record, 0, FRAME_STATS_RECORD_BYTES);
        memcpy(record, &kind, 4);
        if (kind == FRAME_STATS_KIND_INTERVAL) {
            frame_stats_put(record, kind, 8, &interval_us, 4);
            frame_stats_put(record, kind, 12, &period, 4);
        } else if (kind == FRAME_STATS_KIND_EVENT) {
            frame_stats_put(record, kind, 16, &event_qpc, 8);
            frame_stats_put(record, kind, 24, &event_qpc, 8);
            frame_stats_put(record, kind, 32, &event_qpc, 8);
        } else if (kind == FRAME_STATS_KIND_RENDERING) {
            int64_t duration = 0;
            frame_stats_put(record, kind, 16, &present_qpc, 8);
            frame_stats_put(record, kind, 24, &duration, 8);
        } else if (kind == FRAME_STATS_KIND_PRESENTING) {
            uint16_t one = 1;
            record[9] = 1;    /* Data[1]: one plane */
            record[10] = 1;   /* Data[2]: one view  */
            frame_stats_put(record, kind, 16, &present_qpc, 8);
            frame_stats_put(record, kind, 24, &present_qpc, 8);
            frame_stats_put(record, kind, 32, &present_qpc, 8);
            frame_stats_put(record, kind, 0x32, &one, 2);   /* Data[42] */
        } else { /* FRAME_STATS_KIND_DISPLAY */
            frame_stats_put(record, kind, 16, &present_qpc, 8);
            frame_stats_put(record, kind, 24, &present_qpc, 8);
        }
        filled++;
    }
    *count = filled;
    InterlockedIncrement(&self->translations);
    log_event(self, 0x288, S_OK, ret, NULL,
              "[strict] T-288-GET-FRAME-STATISTICS: token %llu, kinds 0x%X -> %u record(s)",
              (unsigned long long)token, kinds, filled);
    /* The GPU-duration kind (0x100) has no host measurement; SPEC section 7.1
     * says a PC implementation reports it as partial. */
    if (kinds & FRAME_STATS_KIND_RENDERING) return S_FALSE;
    return S_OK;
}

/* ---- device slot 86 (+0x2B0): pipeline-state stream -------------------- */

/* Xbox pipeline-state stream tags (SPEC section 6.4): Xbox AS = 23 and MS = 24
 * collide with PC subobjects; tag 26 is the Xbox stencil extension. */
#define PSO_STREAM_TAG_XBOX_AS      23u
#define PSO_STREAM_TAG_XBOX_MS      24u
#define PSO_STREAM_TAG_XBOX_STENCIL 26u
/* The Xbox stencil extension carries a D3D12_DEPTH_STENCIL_DESC1, which is
 * exactly the payload of the PC DEPTH_STENCIL1 subobject (tag 21): both are a
 * 64-byte record with the description at +4.  Tag 26 is therefore lowered to
 * tag 21 instead of being dropped, so console stencil state (Scaleform masks,
 * depth/stencil passes) reaches the PC pipeline.  PC tag 11 (DEPTH_STENCIL) is
 * removed when the extension is present because DEPTH_STENCIL1 supersedes it
 * and D3D12 rejects a duplicate depth-stencil subobject. */
#define PSO_STREAM_TAG_PC_DEPTH_STENCIL     11u
#define PSO_STREAM_TAG_PC_DEPTH_STENCIL1    21u

/* PC D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE: the record is the
 * 4-byte type, 4 bytes of alignment padding, then the ID3D12RootSignature*. */
#define PSO_STREAM_TAG_ROOT_SIGNATURE   0u
#define PSO_STREAM_LAYOUT_UNKNOWN       0
#define PSO_STREAM_LAYOUT_PC            1
#define PSO_STREAM_LAYOUT_SIZED         2

/* The PC D3D12_PIPELINE_STATE_STREAM_DESC is a sequence of {u32 type; payload}
 * records, each 8-byte aligned, with the payload size fixed by the type: there
 * is no size field (unlike a self-describing stream).  `record` is the whole
 * 8-aligned record; `data` is where the payload starts (4 for a 4-byte-aligned
 * payload, 8 for an 8-byte-aligned one).  The numbers are sizeof() of the
 * public d3d12.h structs (10.0.26100.0), laid out as
 * CD3DX12_PIPELINE_STATE_STREAM_SUBOBJECT does.  This file does not include the
 * SDK header (it must also build where only windows.h is available), so the
 * table is written out. */
static int pso_pc_subobject_layout(uint32_t tag, uint32_t* record, uint32_t* data)
{
    uint32_t size = 0;
    uint32_t offset = 4;
    switch (tag) {
    case 0:  size = 16;  offset = 8; break;  /* ROOT_SIGNATURE  ID3D12RootSignature*   */
    case 1: case 2: case 3: case 4: case 5: case 6:
             size = 24;  offset = 8; break;  /* VS/PS/DS/HS/GS/CS D3D12_SHADER_BYTECODE */
    case 7:  size = 40;  offset = 8; break;  /* STREAM_OUTPUT  D3D12_STREAM_OUTPUT_DESC */
    case 8:  size = 336; offset = 4; break;  /* BLEND          D3D12_BLEND_DESC         */
    case 9:  size = 8;   break;              /* SAMPLE_MASK    UINT                     */
    case 10: size = 48;  break;              /* RASTERIZER     D3D12_RASTERIZER_DESC    */
    case 11: size = 56;  break;              /* DEPTH_STENCIL  D3D12_DEPTH_STENCIL_DESC */
    case 12: size = 24;  offset = 8; break;  /* INPUT_LAYOUT   D3D12_INPUT_LAYOUT_DESC  */
    case 13: size = 8;   break;              /* IB_STRIP_CUT   D3D12_INDEX_BUFFER_STRIP_CUT_VALUE */
    case 14: size = 8;   break;              /* TOPOLOGY       D3D12_PRIMITIVE_TOPOLOGY_TYPE */
    case 15: size = 40;  break;              /* RT_FORMATS     D3D12_RT_FORMAT_ARRAY     */
    case 16: size = 8;   break;              /* DS_FORMAT      DXGI_FORMAT              */
    case 17: size = 16;  break;              /* SAMPLE_DESC    DXGI_SAMPLE_DESC         */
    case 18: size = 8;   break;              /* NODE_MASK      UINT                     */
    case 19: size = 24;  offset = 8; break;  /* CACHED_PSO     D3D12_CACHED_PIPELINE_STATE */
    case 20: size = 8;   break;              /* FLAGS          D3D12_PIPELINE_STATE_FLAGS */
    case 21: size = 64;  break;              /* DEPTH_STENCIL1 D3D12_DEPTH_STENCIL_DESC1 */
    case 22: size = 32;  offset = 8; break;  /* VIEW_INSTANCING D3D12_VIEW_INSTANCING_DESC */
    case 24: size = 24;  offset = 8; break;  /* AS             D3D12_SHADER_BYTECODE    */
    case 25: size = 24;  offset = 8; break;  /* MS             D3D12_SHADER_BYTECODE    */
    case 26: size = 64;  break;              /* DEPTH_STENCIL2 D3D12_DEPTH_STENCIL_DESC2 */
    case 27: size = 48;  break;              /* RASTERIZER1    D3D12_RASTERIZER_DESC1   */
    case 28: size = 48;  break;              /* RASTERIZER2    D3D12_RASTERIZER_DESC2   */
    default: return 0;                       /* tag 23 has no PC meaning; 29+ are not subobjects */
    }
    if (record) *record = size;
    if (data) *data = offset;
    return 1;
}

/* Walk a PC-layout stream.  Returns 1 when every record has a known type and
 * the records exactly cover `size`; `rs_at` receives the ROOT_SIGNATURE record
 * offset (or (size_t)-1 when there is none). */
static int pso_stream_parse_pc(const unsigned char* buffer, size_t size, size_t* rs_at)
{
    size_t pos = 0;
    size_t rs = (size_t)-1;
    if (!buffer || size < 8u) return 0;
    while (pos + 8u <= size) {
        uint32_t tag = 0;
        uint32_t record = 0;
        memcpy(&tag, buffer + pos, 4);
        if (!pso_pc_subobject_layout(tag, &record, NULL)) return 0;
        if (record < 8u || pos + record > size) return 0;
        if (tag == PSO_STREAM_TAG_ROOT_SIGNATURE && rs == (size_t)-1) rs = pos;
        pos += record;
    }
    if (pos != size) return 0;
    if (rs_at) *rs_at = rs;
    return 1;
}

/* Walk a self-describing {u32 tag; u32 size; payload} stream. */
static int pso_stream_parse_sized(const unsigned char* buffer, size_t size)
{
    size_t pos = 0;
    if (!buffer || size < 8u) return 0;
    while (pos + 8u <= size) {
        uint32_t sub_size = 0;
        size_t advance;
        memcpy(&sub_size, buffer + pos + 4, 4);
        if (sub_size < 8u || pos + sub_size > size) return 0;
        advance = ((size_t)sub_size + 7u) & ~(size_t)7u;
        pos += advance;
    }
    return pos == size;
}

/* Classify the stream.  A PC stream's alignment dword is zero; a sized stream
 * carries its record size there, which is what separates the two when both
 * walks happen to line up (they coincide for 8-byte-aligned payloads). */
static int pso_stream_layout(const unsigned char* buffer, size_t size)
{
    int pc = pso_stream_parse_pc(buffer, size, NULL);
    int sized = pso_stream_parse_sized(buffer, size);
    if (pc && !sized) return PSO_STREAM_LAYOUT_PC;
    if (sized && !pc) return PSO_STREAM_LAYOUT_SIZED;
    if (pc && sized) {
        uint32_t tag = 0;
        uint32_t at4 = 0;
        uint32_t record = 0;
        uint32_t data = 0;
        memcpy(&tag, buffer, 4);
        memcpy(&at4, buffer + 4, 4);
        if (pso_pc_subobject_layout(tag, &record, &data) && data == 8u && at4 == record)
            return PSO_STREAM_LAYOUT_SIZED;
        return PSO_STREAM_LAYOUT_PC;
    }
    return PSO_STREAM_LAYOUT_UNKNOWN;
}

/* Convert a self-describing stream to the PC layout the real device expects:
 * {tag, size, payload} becomes {tag, padding, payload} with the PC record size.
 * The Xbox-only tags are resolved here, before any conversion, because they do
 * not share a PC record size: tag 23/24 refuse, and tag 26 is lowered to the PC
 * DEPTH_STENCIL1 subobject (tag 21) so console depth/stencil state survives.
 * Returns a malloc'd buffer, or NULL
 * with `why` filled and *out_hr set to the refusal HRESULT. */
static unsigned char* pso_stream_sized_to_pc(struct devicex_proxy* self,
                                             const unsigned char* buffer, size_t size,
                                             size_t* out_size, uint32_t* dropped,
                                             HRESULT* out_hr, char* why, size_t why_size)
{
    unsigned char* out = (unsigned char*)malloc(size ? size + 64u * 64u : 1u);
    size_t pos = 0;
    size_t written = 0;
    size_t capacity = size ? size + 64u * 64u : 1u;
    uint32_t saw_stencil_ext = 0;
    if (!out) return NULL;
    /* A single pre-scan decides whether the Xbox stencil extension is present,
     * so a lower-tag DEPTH_STENCIL (11) can be skipped even when it precedes
     * the extension in the stream. */
    if (self && is_xbox(self)) {
        size_t scan = 0;
        while (scan + 8u <= size) {
            uint32_t st = 0, ss = 0;
            memcpy(&st, buffer + scan, 4);
            memcpy(&ss, buffer + scan + 4, 4);
            if (ss < 8u || scan + ss > size) break;
            if (st == PSO_STREAM_TAG_XBOX_STENCIL) { saw_stencil_ext = 1; break; }
            scan += ((size_t)ss + 7u) & ~(size_t)7u;
        }
    }
    while (pos + 8u <= size) {
        uint32_t tag = 0;
        uint32_t sub_size = 0;
        uint32_t record = 0;
        uint32_t data = 0;
        memcpy(&tag, buffer + pos, 4);
        memcpy(&sub_size, buffer + pos + 4, 4);
        if (sub_size < 8u || pos + sub_size > size) {
            snprintf(why, why_size, "subobject at +0x%llX is malformed (tag %u, size %u)",
                     (unsigned long long)pos, tag, sub_size);
            free(out);
            return NULL;
        }
        if (self && is_xbox(self) && tag == PSO_STREAM_TAG_XBOX_AS) {
            if (out_hr) *out_hr = E_NOTIMPL;
            snprintf(why, why_size,
                     "subobject tag 23 is the Xbox amplification-shader tag (it has no PC "
                     "subobject meaning)");
            free(out);
            return NULL;
        }
        if (self && is_xbox(self) && tag == PSO_STREAM_TAG_XBOX_MS) {
            if (out_hr) *out_hr = E_NOTIMPL;
            snprintf(why, why_size,
                     "subobject tag 24 is the Xbox mesh-shader tag (PC tag 24 is the "
                     "amplification shader)");
            free(out);
            return NULL;
        }
        if (self && is_xbox(self) && tag == PSO_STREAM_TAG_XBOX_STENCIL) {
            /* Retag to the PC DEPTH_STENCIL1 subobject.  The record size and
             * payload offset are identical (64 / +4), so the copy below keeps
             * the description byte-for-byte. */
            tag = PSO_STREAM_TAG_PC_DEPTH_STENCIL1;
        } else if (self && is_xbox(self) && saw_stencil_ext &&
                   tag == PSO_STREAM_TAG_PC_DEPTH_STENCIL) {
            /* DEPTH_STENCIL1 supersedes DEPTH_STENCIL; a stream with both is a
             * duplicate depth-stencil state that D3D12 rejects. */
            if (dropped) (*dropped)++;
            pos += ((size_t)sub_size + 7u) & ~(size_t)7u;
            continue;
        }
        if (!pso_pc_subobject_layout(tag, &record, &data)) {
            snprintf(why, why_size, "subobject tag %u at +0x%llX is not a PC tag", tag,
                     (unsigned long long)pos);
            free(out);
            return NULL;
        }
        if (sub_size - 8u > record - data) {
            snprintf(why, why_size,
                     "subobject tag %u at +0x%llX carries %u payload bytes, the PC record "
                     "holds only %u", tag, (unsigned long long)pos, sub_size - 8u, record - data);
            free(out);
            return NULL;
        }
        if (written + record > capacity) {   /* each PC record is <= its sized record */
            snprintf(why, why_size, "subobject tag %u at +0x%llX overflows the stream", tag,
                     (unsigned long long)pos);
            free(out);
            return NULL;
        }
        memset(out + written, 0, record);
        memcpy(out + written, &tag, 4);
        /* Copy the payload only; the PC record's trailing padding stays zero. */
        memcpy(out + written + data, buffer + pos + 8u, sub_size - 8u);
        written += record;
        pos += ((size_t)sub_size + 7u) & ~(size_t)7u;
    }
    if (pos != size) {
        snprintf(why, why_size, "the stream ends mid-subobject at +0x%llX",
                 (unsigned long long)pos);
        free(out);
        return NULL;
    }
    *out_size = written;
    return out;
}

/* Replace the ROOT_SIGNATURE payload with `root`, or append a ROOT_SIGNATURE
 * record when the stream did not name one.  `*buffer` may be reallocated. */
static int pso_stream_set_root_signature(unsigned char** buffer, size_t* size, void* root)
{
    unsigned char* copy = *buffer;
    size_t pos = 0;
    while (pos + 8u <= *size) {
        uint32_t tag = 0;
        uint32_t record = 0;
        uint32_t data = 0;
        memcpy(&tag, copy + pos, 4);
        if (!pso_pc_subobject_layout(tag, &record, &data) || pos + record > *size) return 0;
        if (tag == PSO_STREAM_TAG_ROOT_SIGNATURE) {
            memcpy(copy + pos + data, &root, sizeof(void*));
            return 1;
        }
        pos += record;
    }
    {
        unsigned char* grown = (unsigned char*)realloc(copy, *size + 16u);
        uint32_t tag = PSO_STREAM_TAG_ROOT_SIGNATURE;
        if (!grown) return 0;
        *buffer = grown;
        memset(grown + *size, 0, 16u);
        memcpy(grown + *size, &tag, 4);
        memcpy(grown + *size + 8u, &root, sizeof(void*));
        *size += 16u;
    }
    return 1;
}

static HRESULT STDMETHODCALLTYPE proxy_create_pso_stream(void* self_pointer,
                                                         const devicex_stream_desc* desc,
                                                         const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    unsigned char* copy;
    size_t size;
    size_t pos;
    size_t written = 0;
    pso_slot slots[PSO_MAX_SLOTS];
    uint32_t slot_count;
    uint32_t dropped = 0;
    int have_stencil_ext = 0;
    int drop_depth_stencil = 0;
    HRESULT hr = S_OK;
    int substituted = 0;
    int diag = 0;
    int logical = 0;
    void* logical_root = NULL;
    char why[256];
    devicex_stream_desc pc_desc;
    if (!desc || !range_readable(desc, sizeof(pc_desc))) {
        return refuse(self, 0x2B0, E_INVALIDARG, ret, riid, out,
                      "CreatePipelineState refused: the stream descriptor is NULL or unreadable");
    }
    size = (size_t)desc->size_in_bytes;
    if (!desc->p_stream || size < 8u || size > (16u << 20) ||
        !range_readable(desc->p_stream, size)) {
        return refuse(self, 0x2B0, E_INVALIDARG, ret, riid, out,
                      "CreatePipelineState refused: the subobject stream is NULL, unreadable "
                      "or implausible (%llu bytes)", (unsigned long long)desc->size_in_bytes);
    }
    /* Clone the descriptor's stream.  The caller's buffer is never written. */
    copy = (unsigned char*)malloc(size);
    if (!copy) return E_OUTOFMEMORY;
    memcpy(copy, desc->p_stream, size);
    /* A PC D3D12_PIPELINE_STATE_STREAM_DESC is {u32 type; payload} records with
     * no size field; the proxy also accepts the self-describing Xbox shape
     * ({u32 tag; u32 size; payload}) and converts it to the PC layout, because
     * the real device is what consumes the clone. */
    {
        int layout = pso_stream_layout(copy, size);
        if (layout == PSO_STREAM_LAYOUT_SIZED) {
            HRESULT convert_hr = E_INVALIDARG;
            unsigned char* pc = pso_stream_sized_to_pc(self, copy, size, &written, &dropped,
                                                       &convert_hr, why, sizeof(why));
            if (!pc) {
                free(copy);
                return refuse(self, 0x2B0, convert_hr, ret, riid, out,
                              "CreatePipelineState refused: %s", why);
            }
            free(copy);
            copy = pc;
            size = written;
        } else if (layout != PSO_STREAM_LAYOUT_PC) {
            free(copy);
            return refuse(self, 0x2B0, E_INVALIDARG, ret, riid, out,
                          "CreatePipelineState refused: the stream is not a pipeline-state "
                          "subobject sequence (no known PC record layout)");
        }
        written = size;
    }
    /* The Xbox stencil extension is lowered to PC DEPTH_STENCIL1 below.  Detect
     * it first so a DEPTH_STENCIL subobject anywhere in the stream can be
     * removed (DEPTH_STENCIL1 supersedes it and the two together are a
     * duplicate depth-stencil state D3D12 rejects). */
    if (is_xbox(self)) {
        for (pos = 0; pos + 8u <= written;) {
            uint32_t tag = 0;
            uint32_t record = 0;
            memcpy(&tag, copy + pos, 4);
            if (!pso_pc_subobject_layout(tag, &record, NULL) || record < 8u ||
                pos + record > written)
                break;
            if (tag == PSO_STREAM_TAG_XBOX_STENCIL) have_stencil_ext = 1;
            pos += record;
        }
    }
    /* Validate every record and apply the Xbox tag refusals. */
    for (pos = 0; pos + 8u <= written;) {
        uint32_t tag = 0;
        uint32_t record = 0;
        memcpy(&tag, copy + pos, 4);
        if (!pso_pc_subobject_layout(tag, &record, NULL) || pos + record > written) {
            free(copy);
            return refuse(self, 0x2B0, E_INVALIDARG, ret, riid, out,
                          "CreatePipelineState refused: subobject tag %u at +0x%llX is not a "
                          "PC subobject", tag, (unsigned long long)pos);
        }
        if (is_xbox(self) && (tag == PSO_STREAM_TAG_XBOX_AS || tag == PSO_STREAM_TAG_XBOX_MS)) {
            if (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER) {
                free(copy);
                InterlockedIncrement(&self->diag_psos);
                hr = diag_graphics_pso_get(self, riid, out);
                log_event(self, 0x2B0, hr, ret, riid,
                          "[diag] CreatePipelineState: Xbox AS/MS tag %u -> stand-in graphics PSO",
                          tag);
                return hr;
            }
            free(copy);
            return refuse(self, 0x2B0, E_NOTIMPL, ret, riid, out,
                          tag == PSO_STREAM_TAG_XBOX_AS
                              ? "CreatePipelineState refused: subobject tag 23 is the Xbox "
                                "amplification-shader tag (it has no PC subobject meaning)"
                              : "CreatePipelineState refused: subobject tag 24 is the Xbox mesh-shader "
                                "tag (PC tag 24 is the amplification shader)");
        }
        if (is_xbox(self) && tag == PSO_STREAM_TAG_XBOX_STENCIL) {
            /* Lower tag 26 to PC DEPTH_STENCIL1 (tag 21).  The record sizes and
             * payload offsets match, so only the type dword changes. */
            uint32_t pc_tag = PSO_STREAM_TAG_PC_DEPTH_STENCIL1;
            memcpy(copy + pos, &pc_tag, 4);
        }
        pos += record;
    }
    if (pos != written) {
        free(copy);
        return refuse(self, 0x2B0, E_INVALIDARG, ret, riid, out,
                      "CreatePipelineState refused: the stream ends mid-subobject at +0x%llX",
                      (unsigned long long)pos);
    }
    if (have_stencil_ext) drop_depth_stencil = 1;
    if (drop_depth_stencil) {
        unsigned char* kept = (unsigned char*)malloc(written);
        size_t read = 0;
        size_t keep = 0;
        if (!kept) {
            free(copy);
            return E_OUTOFMEMORY;
        }
        while (read + 8u <= written) {
            uint32_t tag = 0;
            uint32_t record = 0;
            memcpy(&tag, copy + read, 4);
            pso_pc_subobject_layout(tag, &record, NULL);
            if (tag != PSO_STREAM_TAG_PC_DEPTH_STENCIL) {
                memcpy(kept + keep, copy + read, record);
                keep += record;
            } else {
                dropped++;
            }
            read += record;
        }
        free(copy);
        copy = kept;
        written = keep;
    }
    slot_count = scan_shader_slots(copy, written, slots, PSO_MAX_SLOTS);
    why[0] = '\0';
    if (is_xbox(self) && slot_count) {
        if (!pso_resolve(self, DEVICEX_PSO_SOURCE_STREAM, 0x2B0, ret, copy, written,
                         slots, slot_count, NULL, NULL, NULL, &hr, &substituted, &diag,
                         &logical, why, sizeof(why))) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, 0x2B0, E_NOTIMPL, ret, riid, out,
                          "CreatePipelineState refused: %s", why);
        }
    }
    if (diag) {
        static volatile LONG diag_stream_log = 0;
        hr = diag_graphics_pso_get(self, riid, out);
        if (InterlockedIncrement(&diag_stream_log) <= 16) {
            uint64_t sz0 = slot_count > 0 ? slots[0].size : 0ull;
            uint64_t sz1 = slot_count > 1 ? slots[1].size : 0ull;
            log_event(self, 0x2B0, hr, NULL, riid,
                      "pso_stream.diag #%ld: slots=%u sz0=%llu sz1=%llu",
                      (long)diag_stream_log, slot_count,
                      (unsigned long long)sz0, (unsigned long long)sz1);
        }
        if (slot_count) {
            pso_record_success(self, DEVICEX_PSO_SOURCE_STREAM, 0x2B0, ret, slots, slot_count,
                               NULL, (SUCCEEDED(hr) && out) ? *out : NULL, hr, substituted,
                               diag, logical);
        }
        free(copy);
        return hr;
    }
    if (logical) {
        /* A --logical-hlsl module declares the space-7 ABI, so the stream must
         * be created with the binder's unified root signature.  Replace the
         * guest ROOT_SIGNATURE subobject's pointer, or append one when the
         * guest stream did not name a signature. */
        void* root = logical_root_signature_for(self);
        if (!root) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, 0x2B0, E_NOTIMPL, ret, riid, out,
                          "logical-HLSL stream PSO refused: no logical root signature "
                          "(DEVICEX_FLAG_LOGICAL_HLSL is off or the binder failed)");
        }
        if (!pso_stream_set_root_signature(&copy, &written, root)) {
            free(copy);
            if (out && range_writable(out, sizeof(void*))) *out = NULL;
            return refuse(self, 0x2B0, E_NOTIMPL, ret, riid, out,
                          "logical-HLSL stream PSO refused: the stream could not carry the "
                          "unified logical root signature");
        }
        logical_root = root;
#if defined(DEVICEX_HAVE_LOGICAL)
        InterlockedIncrement(&self->logical_psos);
#endif
    }
    pc_desc.size_in_bytes = (uint64_t)written;
    pc_desc.p_stream = copy;
    if (self->real_slots <= SLOT_CREATE_PIPELINE_STATE) {
        free(copy);
        if (out && range_writable(out, sizeof(void*))) *out = NULL;
        return refuse(self, 0x2B0, E_NOTIMPL, ret, riid, out,
                      "CreatePipelineState refused: the wrapped PC device does not implement "
                      "ID3D12Device2::CreatePipelineState (slot %u)",
                      (unsigned)SLOT_CREATE_PIPELINE_STATE);
    }
    if (is_xbox(self) && (self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER) &&
        out && range_writable(out, sizeof(void*))) {
        /* Sanitize subobjects that hold caller-owned pointers (InputLayout,
         * StreamOutput, CachedPSO) and clamp Xbox-only PrimitiveTopologyType
         * before deferring compilation. */
        void* ia_copy = NULL;
        struct devicex_rect_layout rect = {0};
        size_t off = 0;
        while (off + 8u <= written) {
            uint32_t st = 0;
            uint32_t rec = 0;
            memcpy(&st, copy + off, 4);
            if (!pso_pc_subobject_layout(st, &rec, NULL) || rec < 8u || off + rec > written) break;
            if (st == 14u && rec >= 8u) {
                /* PRIMITIVE_TOPOLOGY: clamp 0 or Xbox-only values (>=5) to TRIANGLE (3). */
                uint32_t topo = 0;
                memcpy(&topo, copy + off + 4u, 4);
                if (topo == 0u || topo > 4u) {
                    topo = 3u;
                    memcpy(copy + off + 4u, &topo, 4);
                }
            } else if (st == 12u && rec >= 24u) {
                /* INPUT_LAYOUT: deep-copy pInputElementDescs + SemanticName strings. */
                const unsigned char* elems = NULL;
                uint32_t num_elems = 0;
                memcpy(&elems, copy + off + 8u, sizeof(void*));
                memcpy(&num_elems, copy + off + 16u, 4);
                /* Retain the guest's own slot-0 per-vertex layout for the
                 * bounded RECTLIST expansion (recorded, never guessed). */
                memset(&rect, 0, sizeof rect);
                if (elems && num_elems > 0u && num_elems <= 8u &&
                    range_readable(elems, (size_t)num_elems * 32u)) {
                    uint32_t ei, prev_end = 0;
                    int ok = 1;
                    for (ei = 0; ei < num_elems && ok; ei++) {
                        const unsigned char* el = elems + (size_t)ei * 32u;
                        uint32_t fmt = 0, slot = 0, el_off = 0, cls = 0, step = 0, sz = 0;
                        memcpy(&fmt, el + 12u, 4);
                        memcpy(&slot, el + 16u, 4);
                        memcpy(&el_off, el + 20u, 4);
                        memcpy(&cls, el + 24u, 4);
                        memcpy(&step, el + 28u, 4);
                        if (slot != 0u || cls != 0u || step != 0u) break;
                        switch (fmt) {
                            case 2u:  sz = 16u; break; /* R32G32B32A32_FLOAT */
                            case 6u:  sz = 12u; break; /* R32G32B32_FLOAT */
                            case 16u: sz = 8u;  break; /* R32G32_FLOAT */
                            case 41u: sz = 4u;  break; /* R32_FLOAT */
                            case 28u: case 29u: case 87u: case 91u:
                                sz = 4u; break; /* 4 normalized U8 channels */
                            default: ok = 0; break;
                        }
                        if (!ok) break;
                        if (el_off == 0xFFFFFFFFu) el_off = prev_end; /* append */
                        if (el_off + sz > 24u) { ok = 0; break; }
                        rect.elements[rect.n].offset = el_off;
                        rect.elements[rect.n].format = fmt;
                        rect.n++;
                        prev_end = el_off + sz;
                    }
                    if (!ok) rect.n = 0;
                }
                if (elems && num_elems > 0u && num_elems <= 64u &&
                    range_readable(elems, (size_t)num_elems * 32u)) {
                    size_t str_total = 0;
                    uint32_t ei;
                    for (ei = 0; ei < num_elems; ei++) {
                        const char* sn = NULL;
                        memcpy(&sn, elems + (size_t)ei * 32u, sizeof(void*));
                        if (sn && range_readable(sn, 1)) {
                            size_t sl = 0;
                            while (sl < 63u && range_readable(sn + sl, 1) && sn[sl]) sl++;
                            str_total += sl + 1u;
                        } else {
                            str_total += 1u;
                        }
                    }
                    unsigned char* buf = (unsigned char*)calloc(1, (size_t)num_elems * 32u + str_total);
                    if (buf) {
                        char* sp = (char*)(buf + (size_t)num_elems * 32u);
                        memcpy(buf, elems, (size_t)num_elems * 32u);
                        for (ei = 0; ei < num_elems; ei++) {
                            const char* sn = NULL;
                            memcpy(&sn, elems + (size_t)ei * 32u, sizeof(void*));
                            if (sn && range_readable(sn, 1)) {
                                size_t sl = 0;
                                while (sl < 63u && range_readable(sn + sl, 1) && sn[sl]) {
                                    sp[sl] = sn[sl];
                                    sl++;
                                }
                                sp[sl] = '\0';
                                memcpy(buf + (size_t)ei * 32u, &sp, sizeof(void*));
                                sp += sl + 1u;
                            } else {
                                sp[0] = '\0';
                                memcpy(buf + (size_t)ei * 32u, &sp, sizeof(void*));
                                sp += 1u;
                            }
                        }
                        free(ia_copy);
                        ia_copy = buf;
                        memcpy(copy + off + 8u, &ia_copy, sizeof(void*));
                    } else {
                        memset(copy + off + 8u, 0, rec - 8u);
                    }
                } else {
                    memset(copy + off + 8u, 0, rec - 8u);
                }
            } else if (st == 7u || st == 19u) {
                /* 7 = STREAM_OUTPUT, 19 = CACHED_PSO */
                memset(copy + off + 8u, 0, rec - 8u);
            }
            off += rec;
        }
        struct devicex_lazy_pso* lp = lazy_pso_create(self, copy, written, riid, logical);
        if (lp) {
            lp->ia_copy = ia_copy;
            lp->rect = rect;
            {
                size_t coff = 0;
                while (coff + 8u <= written) {
                    uint32_t cst = 0, crec = 0;
                    memcpy(&cst, copy + coff, 4);
                    if (!pso_pc_subobject_layout(cst, &crec, NULL) || crec < 8u || coff + crec > written)
                        break;
                    if (cst == 6u) lp->is_compute = 1;
                    coff += crec;
                }
            }
            static volatile LONG lazy_count = 0;
            LONG n = InterlockedIncrement(&lazy_count);
            if (n == 1 || n == 100 || n == 1000 || n == 10000 || n == 40000) {
                log_event(self, 0x2B0, S_OK, ret, riid,
                          "lazy_pso.deferred count=%ld", (long)n);
            }
            *out = lp;
            return S_OK;
        }
    }
    hr = ((fn_create3)self->real_vtable[SLOT_CREATE_PIPELINE_STATE])(self->real, &pc_desc,
                                                                    riid, out);
    if (slot_count) {
        pso_record_success(self, DEVICEX_PSO_SOURCE_STREAM, 0x2B0, ret, slots, slot_count,
                           logical_root, (SUCCEEDED(hr) && out) ? *out : NULL, hr, substituted,
                           diag, logical);
    }
    free(copy);
    if (dropped) {
        InterlockedIncrement(&self->translations);
        InterlockedIncrement(&self->probe_translations);
        log_event(self, 0x2B0, hr, ret, riid,
                  "[probe] T-2B0-PSO-STREAM: %u duplicate depth-stencil subobject(s) removed "
                  "(Xbox stencil tag lowered to DEPTH_STENCIL1)", dropped);
    }
    return hr;
}

/* ---- device slots 55/57 (+0x1B8/+0x1C8): pipeline-state fast paths ------- */

/* +0x1B8 CreatePipelineStateCloneX(pParent, riid, ppv): a clone carries the
 * parent's state, so the parent handle is handed back with a new reference and
 * nothing is recompiled. */
static HRESULT STDMETHODCALLTYPE proxy_clone_pso(void* self_pointer, void* parent,
                                                 const IID* riid, void** out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    if (!out || !range_writable(out, sizeof(void*))) {
        return refuse(self, 0x1B8, E_POINTER, ret, riid, NULL,
                      "CreatePipelineStateCloneX refused: ppv is not writable");
    }
    *out = NULL;
    if (!parent || !looks_like_com_object(parent)) {
        return refuse(self, 0x1B8, E_INVALIDARG, ret, riid, out,
                      "CreatePipelineStateCloneX refused: the parent pipeline state is NULL or "
                      "is not a COM object (wrong argument shape)");
    }
    if (riid && (!range_readable(riid, sizeof(GUID)) || kind_from_iid(riid) != KIND_PIPELINE)) {
        static volatile LONG clone_refuse_log = 0;
        if (InterlockedIncrement(&clone_refuse_log) <= 5) {
            return refuse(self, 0x1B8, E_NOINTERFACE, ret, riid, out,
                          "CreatePipelineStateCloneX refused: riid is not an ID3D12PipelineState IID");
        }
        return E_NOINTERFACE;
    }
    ((fn_addref)(*(void***)parent)[1])(parent);
    *out = parent;
    InterlockedIncrement(&self->translations);
    log_event(self, 0x1B8, S_OK, ret, riid,
              "[strict] T-1B8-PSO-CLONE: clone reuses the parent pipeline state %p (no "
              "recompile)", parent);
    return S_OK;
}

/* +0x1C8 DeserializeGraphicsPipelineStateX(pDesc, riid, ppv): the 0x108-byte
 * descriptor carries {pCode, codeSize} pairs at +0x28 (PS), +0x48 (VS), +0x68
 * (NGG) and +0xe8 (FETCH).  Each pair is hashed and looked up in the
 * translated-DXIL cache first; the serialized state around them is not parsed,
 * so the call still refuses with E_NOTIMPL and the title's fallback runs. */
static HRESULT STDMETHODCALLTYPE proxy_deserialize_graphics_pso(void* self_pointer,
                                                                const void* desc_pointer,
                                                                const IID* riid, void** out)
{
    static const uint32_t code_at[4] = { 0x28u, 0x48u, 0x68u, 0xE8u };
    struct devicex_proxy* self = (struct devicex_proxy*)self_pointer;
    void* ret = DEVICEX_RETADDR();
    const unsigned char* desc = (const unsigned char*)desc_pointer;
    uint32_t stages = 0;
    uint32_t cached = 0;
    uint32_t missing = 0;
    uint32_t i;
    if (!out || !range_writable(out, sizeof(void*))) {
        return refuse(self, 0x1C8, E_POINTER, ret, riid, NULL,
                      "DeserializeGraphicsPipelineStateX refused: ppv is not writable");
    }
    *out = NULL;
    if (!desc || !range_readable(desc, 0x108u)) {
        return refuse(self, 0x1C8, E_POINTER, ret, riid, out,
                      "DeserializeGraphicsPipelineStateX refused: the 0x108-byte descriptor is "
                      "NULL or unreadable");
    }
    for (i = 0; i < 4u; i++) {
        const void* code = NULL;
        uint64_t size = 0;
        memcpy(&code, desc + code_at[i], sizeof(code));
        memcpy(&size, desc + code_at[i] + 8, sizeof(size));
        if (!code || size < 32u || size > (64u << 20)) continue;
        if (!range_readable(code, (size_t)size)) continue;
        stages++;
        if (cache_find(self, fnv1a64(code, (size_t)size))) {
            cached++;
        } else {
            missing++;
        }
    }
    if ((self->flags & DEVICEX_FLAG_DIAG_FALLBACK_SHADER) && getenv("DEVICEX_DIAG_DESERIALIZE_GFX")) {
        HRESULT dhr = diag_graphics_pso_get(self, riid, out);
        InterlockedIncrement(&self->psos_captured);
        InterlockedIncrement(&self->diag_psos);
        InterlockedIncrement(&self->translations);
        return dhr;
    }
    InterlockedIncrement(&self->psos_captured);
    if (missing) InterlockedIncrement(&self->pso_cache_misses);
    InterlockedIncrement(&self->refusals);
    {
        static volatile LONG dg_log = 0;
        if (InterlockedIncrement(&dg_log) <= 8) {
            log_event(self, 0x1C8, E_NOTIMPL, ret, riid,
                      "DeserializeGraphicsPipelineStateX: %u shader part(s), %u in the translated-DXIL "
                      "cache, %u missing; the serialized state is not parsed -> E_NOTIMPL",
                      stages, cached, missing);
        }
    }
    return E_NOTIMPL;
}

#include <tlhelp32.h>
static LONG CALLBACK diag_b5a5f8_veh(PEXCEPTION_POINTERS ep)
{
    if (ep && ep->ExceptionRecord &&
        ep->ExceptionRecord->ExceptionCode == 0x40010006u &&
        ep->ExceptionRecord->NumberParameters >= 2 &&
        g_live_count > 0 && g_live[0]) {
        const char* s = (const char*)ep->ExceptionRecord->ExceptionInformation[1];
        if (s && range_readable(s, 16) &&
            (strstr(s, "D3D12 ERROR") || strstr(s, "CORRUPTION") ||
             strstr(s, "Removing") || strstr(s, "REMOVED") || strstr(s, "Removed")) &&
            !strstr(s, "RegisterSpace=8") &&
            !strstr(s, "CREATECOMPUTESHADER_INVALIDSHADERBYTECODE")) {
            static volatile LONG dbg_log = 0;
            if (InterlockedIncrement(&dbg_log) <= 128) {
                log_event(g_live[0], 0, S_OK, NULL, NULL, "D3D12_DBG: %.420s", s);
                fprintf(stderr, "D3D12_DBG: %.420s\n", s);
                fflush(stderr);
            }
        }
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if (ep && ep->ExceptionRecord &&
        ep->ExceptionRecord->ExceptionCode == EXCEPTION_ACCESS_VIOLATION &&
        (uintptr_t)ep->ExceptionRecord->ExceptionAddress == 0x142215C35ull) {
        static volatile LONG logged = 0;
        if (InterlockedIncrement(&logged) == 1 && g_live_count > 0 && g_live[0]) {
            DWORD pid = GetCurrentProcessId(), self = GetCurrentThreadId();
            HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if (snap != INVALID_HANDLE_VALUE) {
                THREADENTRY32 te;
                te.dwSize = sizeof te;
                char buf[512];
                int pos = snprintf(buf, sizeof buf, "WATCHDOG_THREADS:");
                for (BOOL ok = Thread32First(snap, &te); ok; ok = Thread32Next(snap, &te)) {
                    if (te.th32OwnerProcessID != pid || te.th32ThreadID == self) continue;
                    HANDLE th = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, FALSE, te.th32ThreadID);
                    if (!th) continue;
                    if (SuspendThread(th) != (DWORD)-1) {
                        CONTEXT ctx;
                        memset(&ctx, 0, sizeof ctx);
                        ctx.ContextFlags = CONTEXT_CONTROL;
                        if (GetThreadContext(th, &ctx)) {
                            uint64_t rip = ctx.Rip;
                            uint64_t ret0 = 0, ret1 = 0;
                            if (range_readable((void*)ctx.Rsp, 16)) {
                                memcpy(&ret0, (void*)ctx.Rsp, 8);
                                memcpy(&ret1, (void*)(ctx.Rsp + 8), 8);
                            }
                            {
                                /* one event per thread: rip (module+off) + 3 guest returns */
                                char mod[MAX_PATH] = "";
                                HMODULE hm = NULL;
                                uint64_t g[3] = {0, 0, 0};
                                int gn = 0;
                                const char* base = mod;
                                if (!(rip >= 0x140000000ull && rip < 0x150000000ull) &&
                                    GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                                       GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                                                       (LPCSTR)(uintptr_t)rip, &hm) && hm) {
                                    GetModuleFileNameA(hm, mod, (DWORD)sizeof mod);
                                    base = strrchr(mod, '\\') ? strrchr(mod, '\\') + 1 : mod;
                                }
                                if (range_readable((void*)ctx.Rsp, 1024)) {
                                    const uint64_t* sp = (const uint64_t*)ctx.Rsp;
                                    for (int i = 0; i < 128 && gn < 3; ++i)
                                        if (sp[i] >= 0x140001000ull && sp[i] < 0x14B06D000ull)
                                            g[gn++] = sp[i] - 0x140000000ull;
                                }
                                (void)ret0; (void)ret1;
                                {
                                    /* full unwind of the suspended thread */
                                    CONTEXT uc;
                                    char chain[900];
                                    int cp = 0, fr;
                                    memset(&uc, 0, sizeof uc);
                                    uc.ContextFlags = CONTEXT_FULL;
                                    chain[0] = 0;
                                    if (GetThreadContext(th, &uc)) {
                                        for (fr = 0; fr < 14 && cp < (int)sizeof chain - 80; fr++) {
                                            DWORD64 ib = 0;
                                            PRUNTIME_FUNCTION rf;
                                            HMODULE fm = NULL;
                                            char fp[MAX_PATH] = "";
                                            const char* fb = "?";
                                            uint64_t r = uc.Rip;
                                            if (!r) break;
                                            if (r >= 0x140000000ull && r < 0x14B06D000ull) {
                                                cp += snprintf(chain + cp, sizeof chain - (size_t)cp,
                                                               " g+%llx", (unsigned long long)(r - 0x140000000ull));
                                            } else {
                                                if (GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                                                       GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                                                                       (LPCSTR)(uintptr_t)r, &fm) && fm) {
                                                    GetModuleFileNameA(fm, fp, (DWORD)sizeof fp);
                                                    fb = strrchr(fp, '\\') ? strrchr(fp, '\\') + 1 : fp;
                                                }
                                                cp += snprintf(chain + cp, sizeof chain - (size_t)cp,
                                                               " %s+%llx", fb,
                                                               (unsigned long long)(fm ? r - (uint64_t)(uintptr_t)fm : r));
                                            }
                                            rf = RtlLookupFunctionEntry(r, &ib, NULL);
                                            if (!rf) {
                                                if (!range_readable((void*)uc.Rsp, 8)) break;
                                                uc.Rip = *(DWORD64*)uc.Rsp;
                                                uc.Rsp += 8;
                                            } else {
                                                PVOID hd = NULL;
                                                DWORD64 ef = 0;
                                                RtlVirtualUnwind(0, ib, r, rf, &uc, &hd, &ef, NULL);
                                            }
                                        }
                                    }
                                    log_event(g_live[0], 0, E_FAIL, NULL, NULL,
                                              "WATCHDOG_STACK t%lu:%s", (unsigned long)te.th32ThreadID, chain);
                                }
                                log_event(g_live[0], 0, E_FAIL, NULL, NULL,
                                          "WATCHDOG_T t%lu rip=%s+0x%llx g=[%llx %llx %llx]",
                                          (unsigned long)te.th32ThreadID,
                                          (rip >= 0x140000000ull && rip < 0x150000000ull) ? "guest" :
                                          (base[0] ? base : "?"),
                                          (unsigned long long)((rip >= 0x140000000ull && rip < 0x150000000ull)
                                              ? rip - 0x140000000ull
                                              : (hm ? rip - (uint64_t)(uintptr_t)hm : rip)),
                                          (unsigned long long)g[0], (unsigned long long)g[1],
                                          (unsigned long long)g[2]);
                            }
                        }
                        ResumeThread(th);
                    }
                    CloseHandle(th);
                    if (pos > (int)sizeof buf - 48) {
                        log_event(g_live[0], 0, E_FAIL, NULL, NULL, "%s", buf);
                        pos = snprintf(buf, sizeof buf, "WATCHDOG_THREADS2:");
                    }
                }
                if (pos > 20) log_event(g_live[0], 0, E_FAIL, NULL, NULL, "%s", buf);
                trace_flush(g_live[0]);
                CloseHandle(snap);
            }
        }
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

/* ---- creation ------------------------------------------------------------- */

static void emit_thunk_offset(unsigned char* code, uint32_t slot, uint32_t real_offset)
{
    int32_t displacement = (int32_t)(slot * 8u);
    memset(code, 0xCC, DEVICEX_THUNK_STRIDE);
    code[0] = 0x48; code[1] = 0x8B; code[2] = 0x81;   /* mov rax,[rcx+real_offset] */
    memcpy(code + 3, &real_offset, sizeof(real_offset));
    code[7] = 0x48; code[8] = 0x89; code[9] = 0xC1;   /* mov rcx,rax */
    code[10] = 0x48; code[11] = 0x8B; code[12] = 0x00; /* mov rax,[rax] (vtable) */
    code[13] = 0x48; code[14] = 0x8B; code[15] = 0x80; /* mov rax,[rax+disp] */
    memcpy(code + 16, &displacement, sizeof(displacement));
    code[20] = 0xFF; code[21] = 0xE0;                  /* jmp rax */
}

/* Child wrappers keep the PC object at +0x600 (see struct devicex_wrap). */
static void emit_thunk(unsigned char* code, uint32_t slot)
{
    emit_thunk_offset(code, slot, 0x600u);}

/* The device proxy keeps the PC device at +0x08 (struct devicex_proxy.real). */
static void emit_device_thunk(unsigned char* code, uint32_t slot)
{
    emit_thunk_offset(code, slot, 0x08u);
}

static uint32_t count_readable_slots(void** vtable)
{
    uint32_t index;
    uint32_t count = 0;
    for (index = 0; index < DEVICEX_VTABLE_SLOTS; index++) {
        MEMORY_BASIC_INFORMATION info;
        DWORD protect;
        if (VirtualQuery((LPCVOID)((unsigned char*)vtable + index * 8),
                         &info, sizeof(info)) == 0) break;
        if (info.State != MEM_COMMIT) break;
        protect = info.Protect;
        if (protect & (PAGE_NOACCESS | PAGE_GUARD)) break;
        if (!(protect & (PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY |
                         PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE |
                         PAGE_EXECUTE_WRITECOPY))) break;
        count = index + 1;
    }
    return count;
}

static int env_flag(const char* name)
{
    char value[16];
    DWORD n = GetEnvironmentVariableA(name, value, sizeof(value));
    return n > 0 && n < sizeof(value) && value[0] != '0';
}

HRESULT DEVICEX_CALL devicex_proxy_create(void* real_device,
                                          const devicex_config* config,
                                          void** out_proxy)
{
    struct devicex_proxy* proxy;
    uint32_t index;
    uint32_t log_limit = 64;
    uint32_t flags = 0;

    if (!real_device || !out_proxy) return E_POINTER;
    *out_proxy = NULL;
    if (config) {
        if (config->struct_size &&
            config->struct_size < (uint32_t)sizeof(devicex_config)) {
            return E_INVALIDARG;
        }
        if (config->version && config->version != DEVICEX_CONFIG_VERSION) {
            return E_INVALIDARG;
        }
        if (config->log_limit) {
            log_limit = config->log_limit > 4096 ? 4096 : config->log_limit;
        }
        flags = config->flags;
    }
    if (!(flags & DEVICEX_FLAG_IGNORE_ENV)) {
        if (env_flag("DEVICEX_PROBE")) flags |= DEVICEX_FLAG_PROBE;
        if (env_flag("DEVICEX_XBOX_ABI")) flags |= DEVICEX_FLAG_XBOX_ABI;
        if (env_flag("DEVICEX_DESC_SHADOW")) flags |= DEVICEX_FLAG_DESC_SHADOW;
        if (env_flag("DEVICEX_DXGI_FACADE")) flags |= DEVICEX_FLAG_DXGI_FACADE;
        if (env_flag("DEVICEX_CPU_UPLOAD")) flags |= DEVICEX_FLAG_CPU_UPLOAD;
        if (env_flag("DEVICEX_TILED_TEXTURES")) flags |= DEVICEX_FLAG_TILED_TEXTURES;
        if (env_flag("DEVICEX_SAFE_FEATURES")) flags |= DEVICEX_FLAG_SAFE_FEATURES;
        if (env_flag("DEVICEX_ALLOW_SHAPE_STUB")) flags |= DEVICEX_FLAG_ALLOW_SHAPE_STUB;
        if (env_flag("DEVICEX_LOGICAL_HLSL")) flags |= DEVICEX_FLAG_LOGICAL_HLSL;
        if (env_flag("DEVICEX_DIAG_FALLBACK")) flags |= DEVICEX_FLAG_DIAG_FALLBACK_SHADER;
    }

    proxy = (struct devicex_proxy*)calloc(1, sizeof(*proxy));
    if (!proxy) return E_OUTOFMEMORY;
    proxy->refcount = 1;
    proxy->flags = flags;
    proxy->log_limit = log_limit;
    proxy->logs = (devicex_log_entry*)calloc(log_limit, sizeof(devicex_log_entry));
    proxy->vtable = (void**)calloc(DEVICEX_VTABLE_SLOTS, sizeof(void*));
    proxy->stub_infos = (struct devicex_stub_info*)calloc(DEVICEX_VTABLE_SLOTS,
                                                          sizeof(struct devicex_stub_info));
    proxy->layouts = (devicex_layout_record*)calloc(DEVICEX_LAYOUT_INITIAL,
                                                    sizeof(devicex_layout_record));
    proxy->layout_capacity = proxy->layouts ? DEVICEX_LAYOUT_INITIAL : 0u;
    proxy->psos = (devicex_pso_record*)calloc(DEVICEX_PSO_INITIAL,
                                              sizeof(devicex_pso_record));
    proxy->pso_capacity = proxy->psos ? DEVICEX_PSO_INITIAL : 0u;
    proxy->thunk_mem = VirtualAlloc(NULL, DEVICEX_THUNK_BYTES,
                                    MEM_COMMIT | MEM_RESERVE,
                                    PAGE_EXECUTE_READWRITE);
    proxy->stub_mem = (unsigned char*)VirtualAlloc(NULL, DEVICEX_THUNK_BYTES,
                                                   MEM_COMMIT | MEM_RESERVE,
                                                   PAGE_EXECUTE_READWRITE);
    if (!proxy->logs || !proxy->vtable || !proxy->thunk_mem || !proxy->stub_mem ||
        !proxy->stub_infos || !proxy->layouts || !proxy->psos) {
        if (proxy->thunk_mem) VirtualFree(proxy->thunk_mem, 0, MEM_RELEASE);
        if (proxy->stub_mem) VirtualFree(proxy->stub_mem, 0, MEM_RELEASE);
        free(proxy->stub_infos);
        free(proxy->layouts);
        free(proxy->psos);
        free(proxy->vtable);
        free(proxy->logs);
        free(proxy);
        return E_OUTOFMEMORY;
    }
    InitializeSRWLock(&proxy->lock);
    InitializeSRWLock(&proxy->wrap_lock);
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    InitializeSRWLock(&proxy->shader_cache_lock);
#endif
    presentx_stats_reset(&proxy->pxstats);
    if (config) {
        proxy->sink = config->log_sink;
        proxy->sink_context = config->log_context;
    }

    proxy->real = real_device;
    proxy->real_vtable = *(void***)real_device;
    proxy->real_slots = count_readable_slots(proxy->real_vtable);
    {
        fn_addref addref = (fn_addref)proxy->real_vtable[1];
        addref(proxy->real);
    }
    /* Descriptor shadow heaps: bind the module to the PC device and keep the
     * Xbox device flag byte (+0x18) nonzero so the title's inline
     * CreateConstantBufferView / CopyDescriptorsSimple paths call the proxy. */
    if (desc_shadow_on(proxy)) {
        if (SUCCEEDED(devicex_xdesc_init(proxy->real))) {
            proxy->xdesc_ready = 1;
            proxy->device_flag_byte = 1;
            /* The public GFX10 T#/S# layout is decoded in every tier; the
             * PROBE-only "assume" decoders are gone. */
            devicex_xdesc_set_decode_image(1);
            devicex_xdesc_set_decode_sampler(1);
            devicex_xdesc_set_log((flags & DEVICEX_FLAG_LOG_STDERR) != 0);
        }
    }
    /* Host services: whatever the process already loaded (gdk-host's XMem GPU
     * registry, presentx-bridge).  Nothing is loaded unless
     * DEVICEX_AUTOLOAD_HOST=1; devicex_proxy_set_host overrides this. */
    host_bind_loaded(&proxy->host);
    /* The built-in detile service is tools/texture-boot/native's GFX10 model.
     * A host callback installed with devicex_proxy_set_detile overrides it. */
    if (tiled_textures_on(proxy)) {
        proxy->detile = devicex_texboot_detile_default;
        proxy->detile_user = proxy;
    }
    {
        const char* dump = getenv("DEVICEX_DUMP_DIR");
        if (dump && dump[0]) snprintf(proxy->dump_dir, sizeof(proxy->dump_dir), "%s", dump);
    }
    /* Persistent hot-swappable shader cache: DEVICEX_SHADER_CACHE_DIR loads a
     * directory of <sha256>.dxil + <sha256>.meta without a rebuild. */
#if defined(DEVICEX_HAVE_SHADER_CACHE)
    if (!(flags & DEVICEX_FLAG_IGNORE_ENV)) {
        char cache_dir[260];
        DWORD cache_len = GetEnvironmentVariableA("DEVICEX_SHADER_CACHE_DIR",
                                                  cache_dir, (DWORD)sizeof(cache_dir));
        if (cache_len > 0 && cache_len < sizeof(cache_dir)) {
            uint32_t cache_flags = 0;
            if (flags & DEVICEX_FLAG_ALLOW_SHAPE_STUB)
                cache_flags |= DEVICEX_FLAG_ALLOW_SHAPE_STUB;
            devicex_proxy_load_shader_cache(proxy, cache_dir, cache_flags);
        }
    }
#endif
    /* UMA / cache-coherent UMA: no CPU->GPU staging flush is needed there. */
    if (proxy->real_slots > 13u) {
        uint32_t architecture[4];
        memset(architecture, 0, sizeof(architecture));
        if (((HRESULT (STDMETHODCALLTYPE*)(void*, uint32_t, void*, uint32_t))
                 proxy->real_vtable[13])(proxy->real, 1u, architecture,
                                         (uint32_t)sizeof(architecture)) == S_OK) {
            proxy->is_uma = architecture[1] != 0;
        }
    }
    /* Runtime trace: RUNTIME_TRACE_PATH (set by guest-loader's --trace) is
     * opened before the vtable is installed, so the trace always contains the
     * device creation that explains the run and the first guest call is
     * already traced. */
    trace_open(proxy);

    for (index = 0; index < DEVICEX_VTABLE_SLOTS; index++) {
        int xbox = (flags & DEVICEX_FLAG_XBOX_ABI) != 0;
        void* entry = NULL;
        proxy->stub_infos[index].proxy = proxy;
        proxy->stub_infos[index].kind = KIND_DEVICE;
        proxy->stub_infos[index].slot = index;
        switch (index) {
        case 0: entry = (void*)proxy_qi; break;
        case 1: entry = (void*)proxy_addref; break;
        case 2: entry = (void*)proxy_release; break;
        case SLOT_CREATE_GRAPHICS_PSO: entry = (void*)proxy_create_graphics_pso; break;
        case SLOT_CREATE_COMPUTE_PSO: entry = (void*)proxy_create_compute_pso; break;
        case 13: entry = (void*)proxy_check_feature_support; break;
        case 61: entry = (void*)proxy_create_sampler_x; break;
        case 74: entry = (void*)proxy_register_page_pool; break;
        case 75: entry = (void*)proxy_unregister_page_pool; break;
        case SLOT_CREATE_COMMITTED: entry = (void*)proxy_committed; break;
        case SLOT_CREATE_PLACED: entry = (void*)proxy_placed; break;
        case SLOT_GET_DEVICE_REMOVED_REASON:
            /* Observed so a device loss is traced; forwarded unchanged. */
            if (proxy->real_slots > SLOT_GET_DEVICE_REMOVED_REASON)
                entry = (void*)proxy_device_removed_reason;
            break;
        case SLOT_GET_COPYABLE_FOOTPRINTS: entry = (void*)proxy_footprints; break;
        case SLOT_XBOX_COMPUTE_PSO_X: entry = (void*)proxy_slot1f0; break;
        case SLOT_XBOX_DESERIALIZE_CS_X: entry = (void*)proxy_slot218; break;
        case SLOT_XBOX_COMMITTED_X:
            entry = xbox ? (void*)proxy_slot260_xbox : (void*)proxy_slot260_pc;
            break;
        default: break;
        }
        if (!entry && xbox) {
            switch (index) {
            case SLOT_CREATE_COMMAND_QUEUE: entry = (void*)proxy_create_queue; break;
            case SLOT_CREATE_COMMAND_ALLOCATOR: entry = (void*)proxy_create_allocator; break;
            case SLOT_CREATE_COMMAND_LIST: entry = (void*)proxy_create_list; break;
            case SLOT_CREATE_DESCRIPTOR_HEAP: entry = (void*)proxy_create_heap; break;
            case SLOT_CREATE_ROOT_SIGNATURE: entry = (void*)proxy_create_rootsig; break;
            case SLOT_CREATE_FENCE: entry = (void*)proxy_create_fence; break;
            case SLOT_GET_RESOURCE_ALLOC_INFO: entry = (void*)proxy_alloc_info; break;
            case SLOT_GET_CUSTOM_HEAP_PROPERTIES: entry = (void*)proxy_heap_props; break;
            case SLOT_XBOX_ALLOC_INFO2_X: entry = (void*)proxy_alloc_info2; break;
            case 15: entry = (void*)proxy_get_increment; break;
            case 17: entry = (void*)proxy_create_cbv; break;
            case 18: entry = (void*)proxy_create_srv; break;
            case 70: entry = (void*)proxy_create_placed_srv; break;
            case 19: entry = (void*)proxy_create_uav; break;
            case 20: entry = (void*)proxy_create_rtv; break;
            case 21: entry = (void*)proxy_create_dsv; break;
            case 22: entry = (void*)proxy_create_sampler; break;
            case 23: entry = (void*)proxy_copy_descriptors; break;
            case 24: entry = (void*)proxy_copy_descriptors_simple; break;
            case 28: entry = (void*)proxy_create_mem_heap; break;
            case 39: entry = (void*)proxy_create_query_heap; break;
            case 41: entry = (void*)proxy_create_command_signature; break;
            case SLOT_XBOX_PLACED_X:
            case 133: /* +0x428 SDK 0x20004 CreatePlacedResourceX */
                entry = (void*)proxy_placed_x; break;
            case 127: /* +0x3F8 SDK 0x20004 CreateCommittedResource3 (11 args) */
                entry = (void*)proxy_slot260_pc; break;
            case SLOT_XBOX_QUEUE_X: entry = (void*)proxy_create_queue_x; break;
            case SLOT_XBOX_CREATE_LIST_X: entry = (void*)proxy_create_list_x; break;
            case SLOT_XBOX_GRAPHICS_PSO_X: entry = (void*)proxy_slot1e0; break;
            case SLOT_XBOX_PSO_CLONE_X: entry = (void*)proxy_clone_pso; break;
            case SLOT_XBOX_DESERIALIZE_GS_X: entry = (void*)proxy_deserialize_graphics_pso; break;
            case SLOT_XBOX_FRAME_INTERVAL_X: entry = (void*)proxy_frame_interval; break;
            case SLOT_XBOX_SCHEDULE_EVENT_X: entry = (void*)proxy_schedule_frame; break;
            case SLOT_XBOX_WAIT_EVENT_X: entry = (void*)proxy_wait_frame; break;
            case SLOT_XBOX_FRAME_STATISTICS_X: entry = (void*)proxy_frame_statistics; break;
            case SLOT_CREATE_PSO_STREAM: entry = (void*)proxy_create_pso_stream; break;
            default: break;
            }
        }
        if (!entry && !xbox) {
            /* A PC caller still gets the PSO capture hooks; every other slot is
             * the plain PC entry (no wrapper, no unwrap). */
            switch (index) {
            case SLOT_CREATE_PSO_STREAM: entry = (void*)proxy_create_pso_stream; break;
            default: break;
            }
        }
        if (!entry && index < proxy->real_slots && !(xbox && index >= SLOT_XBOX_LAYOUT_BEGIN)) {
            unsigned char* code = (unsigned char*)proxy->thunk_mem +
                                  index * DEVICEX_THUNK_STRIDE;
            emit_device_thunk(code, index);
            entry = code;
        }
        if (!entry) {
            unsigned char* code = proxy->stub_mem + index * DEVICEX_THUNK_STRIDE;
            emit_stub(code, &proxy->stub_infos[index], (const void*)stub_refuse);
            entry = code;
        }
        proxy->vtable[index] = entry;
    }
    FlushInstructionCache(GetCurrentProcess(), proxy->thunk_mem, DEVICEX_THUNK_BYTES);
    FlushInstructionCache(GetCurrentProcess(), proxy->stub_mem, DEVICEX_THUNK_BYTES);

    {
        char mmap_dir[512];
        DWORD n = GetEnvironmentVariableA("DEVICEX_DXIL_CACHE_MMAP", mmap_dir,
                                          (DWORD)sizeof(mmap_dir));
        if (n > 0 && n < (DWORD)sizeof(mmap_dir)) {
            if (devicex_dxil_cache_mmap_open(&proxy->mmap_cache, mmap_dir)) {
                log_event(proxy, 0, S_OK, NULL, NULL,
                          "mmap DXIL cache opened: %s (%u keys)",
                          mmap_dir, proxy->mmap_cache.count);
            }
        }
    }
    AddVectoredExceptionHandler(1, diag_b5a5f8_veh);
    live_add(proxy);
    *out_proxy = proxy;
    return S_OK;
}

void DEVICEX_CALL devicex_proxy_destroy(void* proxy)
{
    if (proxy) proxy_release(proxy);
}

uint32_t DEVICEX_CALL devicex_proxy_log_count(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    uint32_t count;
    if (!self) return 0;
    AcquireSRWLockShared(&self->lock);
    count = self->log_count;
    ReleaseSRWLockShared(&self->lock);
    return count;
}

int DEVICEX_CALL devicex_proxy_log_get(void* proxy, uint32_t index,
                                       devicex_log_entry* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    int found = 0;
    if (!self || !out) return 0;
    if (out->struct_size &&
        out->struct_size < (uint32_t)sizeof(devicex_log_entry)) return 0;
    AcquireSRWLockShared(&self->lock);
    if (index < self->log_count) {
        *out = self->logs[index];
        found = 1;
    }
    ReleaseSRWLockShared(&self->lock);
    return found;
}

uint32_t DEVICEX_CALL devicex_proxy_refusals(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    return self ? (uint32_t)InterlockedCompareExchange(&self->refusals, 0, 0) : 0;
}

uint32_t DEVICEX_CALL devicex_proxy_refcount(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    return self ? (uint32_t)InterlockedCompareExchange(&self->refcount, 0, 0) : 0;
}

void DEVICEX_CALL devicex_proxy_clear_log(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self) return;
    AcquireSRWLockExclusive(&self->lock);
    self->log_count = 0;
    self->log_dropped = 0;
    ReleaseSRWLockExclusive(&self->lock);
}

int DEVICEX_CALL devicex_proxy_wrap_layout(devicex_wrap_layout* out)
{
    if (!out) return 0;
    if (out->struct_size && out->struct_size < (uint32_t)sizeof(*out)) return 0;
    out->vtable_offset = (uint32_t)offsetof(struct devicex_wrap, vtable);
    out->console_pad_offset = (uint32_t)offsetof(struct devicex_wrap,
                                                 console_inline_pad);
    out->console_pad_size = (uint32_t)sizeof(
        ((struct devicex_wrap*)0)->console_inline_pad);
    /* The 32-byte inline PM4 block SetPipelineState copies on the console. */
    out->inline_state_offset = 0x540u;
    out->inline_state_size = 32u;
    out->real_offset = (uint32_t)offsetof(struct devicex_wrap, real);
    out->reserved = 0;
    out->struct_size = (uint32_t)sizeof(*out);
    return 1;
}

int DEVICEX_CALL devicex_proxy_get_stats(void* proxy, devicex_stats* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    devicex_stats tmp;
    uint32_t size;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < 48u) return 0;
    memset(&tmp, 0, sizeof(tmp));
    tmp.struct_size = sizeof(tmp);
    tmp.version = DEVICEX_STATS_VERSION;
    tmp.flags = self->flags;
    tmp.translations = (uint32_t)InterlockedCompareExchange(&self->translations, 0, 0);
    tmp.probe_translations = (uint32_t)InterlockedCompareExchange(&self->probe_translations, 0, 0);
    tmp.refusals = (uint32_t)InterlockedCompareExchange(&self->refusals, 0, 0);
    tmp.unknown_slot_refusals = (uint32_t)InterlockedCompareExchange(&self->unknown_slot_refusals, 0, 0);
    tmp.heap_rax_returns = (uint32_t)InterlockedCompareExchange(&self->heap_rax_returns, 0, 0);
    tmp.children_adapted = (uint32_t)InterlockedCompareExchange(&self->children_adapted, 0, 0);
    tmp.children_wrapped = (uint32_t)InterlockedCompareExchange(&self->children_wrapped, 0, 0);
    tmp.wrapper_live = (uint32_t)InterlockedCompareExchange(&self->wrappers_live, 0, 0);
    tmp.placed_resources = (uint32_t)InterlockedCompareExchange(&self->placed_resources, 0, 0);
    tmp.xmem_flushes = (uint32_t)InterlockedCompareExchange(&self->xmem_flushes, 0, 0);
    tmp.barriers_translated = (uint32_t)InterlockedCompareExchange(&self->barriers_translated, 0, 0);
    tmp.descriptors_adjusted = (uint32_t)InterlockedCompareExchange(&self->descriptors_adjusted, 0, 0);
    tmp.psos_captured = (uint32_t)InterlockedCompareExchange(&self->psos_captured, 0, 0);
    tmp.psos_substituted = (uint32_t)InterlockedCompareExchange(&self->psos_substituted, 0, 0);
    tmp.pso_cache_misses = (uint32_t)InterlockedCompareExchange(&self->pso_cache_misses, 0, 0);
    tmp.presents = (uint32_t)InterlockedCompareExchange(&self->presents, 0, 0);
    tmp.diag_fallback_presents =
        (uint32_t)InterlockedCompareExchange(&self->diag_presents, 0, 0);
    tmp.diag_fallback_psos = (uint32_t)InterlockedCompareExchange(&self->diag_psos, 0, 0);
    AcquireSRWLockShared(&self->lock);
    tmp.layout_records = self->layout_count;
    tmp.layout_capacity = self->layout_capacity;
    tmp.log_dropped = self->log_dropped;
    ReleaseSRWLockShared(&self->lock);
    tmp.allocator_oom_callbacks =
        (uint32_t)InterlockedCompareExchange(&self->allocator_oom_callbacks, 0, 0);
    tmp.list_qi_answers = (uint32_t)InterlockedCompareExchange(&self->list_qi_answers, 0, 0);
    tmp.list_qi_refusals = (uint32_t)InterlockedCompareExchange(&self->list_qi_refusals, 0, 0);
    AcquireSRWLockShared(&self->wrap_lock);
    tmp.pso_capacity = self->pso_capacity;
    tmp.pending_capacity = self->pending_capacity;
    tmp.cache_capacity = self->cache_count;
    ReleaseSRWLockShared(&self->wrap_lock);
#if defined(DEVICEX_HAVE_LOGICAL)
    tmp.logical_psos = (uint32_t)InterlockedCompareExchange(&self->logical_psos, 0, 0);
#endif
    size = out->struct_size ? out->struct_size : (uint32_t)sizeof(tmp);
    if (size > (uint32_t)sizeof(tmp)) size = (uint32_t)sizeof(tmp);
    memset(out, 0, size);
    memcpy(out, &tmp, size);
    out->struct_size = size;
    return 1;
}

uint32_t DEVICEX_CALL devicex_proxy_resource_count(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    struct devicex_wrap* walk;
    uint32_t count = 0;
    if (!self) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    for (walk = self->wraps; walk; walk = walk->next_proxy) {
        if (walk->kind == KIND_RESOURCE) count++;
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return count;
}

int DEVICEX_CALL devicex_proxy_resource_get(void* proxy, uint32_t index,
                                            devicex_resource_record* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    struct devicex_wrap* walk;
    uint32_t seen = 0;
    int found = 0;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < (uint32_t)sizeof(*out)) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    for (walk = self->wraps; walk; walk = walk->next_proxy) {
        if (walk->kind != KIND_RESOURCE) continue;
        if (seen++ != index) continue;
        *out = walk->res;
        out->struct_size = sizeof(*out);
        out->guest = walk;
        out->pc = walk->real;
        found = 1;
        break;
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return found;
}

uint32_t DEVICEX_CALL devicex_proxy_pso_count(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    uint32_t count;
    if (!self) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    count = self->pso_count;
    ReleaseSRWLockShared(&self->wrap_lock);
    return count;
}

int DEVICEX_CALL devicex_proxy_pso_get(void* proxy, uint32_t index,
                                       devicex_pso_record* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    int found = 0;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < (uint32_t)sizeof(*out)) return 0;
    AcquireSRWLockShared(&self->wrap_lock);
    if (index < self->pso_count) {
        *out = self->psos[index];
        out->struct_size = sizeof(*out);
        found = 1;
    }
    ReleaseSRWLockShared(&self->wrap_lock);
    return found;
}

int DEVICEX_CALL devicex_proxy_presentx_stats_get(void* proxy,
                                                  devicex_presentx_stats* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < (uint32_t)sizeof(*out)) return 0;
    *out = self->pxstats;
    out->struct_size = sizeof(*out);
    out->version = DEVICEX_PRESENTX_STATS_VERSION;
    return 1;
}

uint32_t DEVICEX_CALL devicex_proxy_layout_count(void* proxy)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    uint32_t count;
    if (!self) return 0;
    AcquireSRWLockShared(&self->lock);
    count = self->layout_count;
    ReleaseSRWLockShared(&self->lock);
    return count;
}

int DEVICEX_CALL devicex_proxy_layout_get(void* proxy, uint32_t index,
                                          devicex_layout_record* out)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    int found = 0;
    if (!self || !out) return 0;
    if (out->struct_size && out->struct_size < (uint32_t)sizeof(*out)) return 0;
    AcquireSRWLockShared(&self->lock);
    if (index < self->layout_count) {
        *out = self->layouts[index];
        found = 1;
    }
    ReleaseSRWLockShared(&self->lock);
    return found;
}

uint32_t DEVICEX_CALL devicex_translation_count(void)
{
    return (uint32_t)(sizeof(g_translations) / sizeof(g_translations[0]));
}

const devicex_translation_info* DEVICEX_CALL devicex_translation_get(uint32_t index)
{
    return index < devicex_translation_count() ? &g_translations[index] : NULL;
}

HRESULT DEVICEX_CALL devicex_root_signature_flags(void* proxy, uint32_t flags, int probe,
                                                  uint32_t* out_flags)
{
    struct devicex_proxy* self = (struct devicex_proxy*)proxy;
    void* ret = DEVICEX_RETADDR();
    uint32_t xbox_bits = flags & DEVICEX_ROOTSIG_XBOX_BITS;
    uint32_t other = flags & ~(DEVICEX_ROOTSIG_XBOX_BITS | DEVICEX_ROOTSIG_PC_BITS);
    if (self) probe = is_probe(self);
    if (out_flags) *out_flags = flags;
    if (!xbox_bits && !other) return S_OK;
    if (other) {
        if (self) {
            InterlockedIncrement(&self->refusals);
            log_event(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, E_INVALIDARG, ret, NULL,
                      "root-signature flags 0x%X carry unknown bits 0x%X (not PC, not the "
                      "Xbox bits 0x83000000): refused in every tier", flags, other);
        }
        return E_INVALIDARG;
    }
    if (!probe) {
        if (self) {
            InterlockedIncrement(&self->refusals);
            log_event(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, E_INVALIDARG, ret, NULL,
                      "[strict] T-ROOTSIG-XBOX-FLAGS: flags 0x%X carry Xbox bits 0x%X whose "
                      "meaning is unknown: refused", flags, xbox_bits);
        }
        return E_INVALIDARG;
    }
    if (out_flags) *out_flags = flags & ~DEVICEX_ROOTSIG_XBOX_BITS;
    if (self) {
        InterlockedIncrement(&self->translations);
        InterlockedIncrement(&self->probe_translations);
        log_event(self, SLOT_CREATE_ROOT_SIGNATURE * 8u, S_FALSE, ret, NULL,
                  "[probe] T-ROOTSIG-XBOX-FLAGS: flags 0x%X -> 0x%X (Xbox bits masked on a copy)",
                  flags, flags & ~DEVICEX_ROOTSIG_XBOX_BITS);
    }
    return S_FALSE;
}

const GUID* DEVICEX_CALL devicex_iid_pipeline_state(void)
{
    return &devicex_iid_ID3D12PipelineState_v;
}

const GUID* DEVICEX_CALL devicex_iid_protected_resource_session1(void)
{
    return &devicex_iid_ID3D12ProtectedResourceSession1_v;
}
