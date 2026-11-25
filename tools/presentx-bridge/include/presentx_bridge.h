/*
 * presentx_bridge.h - VIKit PresentX bridge (PC side of the Xbox present path).
 *
 * Clean-room component.  PC-typed C11 API: takes a D3D12 device + DIRECT queue
 * and puts "display planes" (ordinary ID3D12Resource textures) into a real
 * Windows window (DXGI flip-model swap chain) or into an offscreen headless
 * target (CI / WARP).  Translation of the Xbox PresentX / frame-event call
 * shapes into these calls is done by tools/devicex-proxy, not here.
 *
 * Threading: all pxb_* calls on one pxb object must be externally serialised
 * EXCEPT pxb_wait_frame_event, pxb_get_frame_statistics, pxb_get_window_state,
 * pxb_get_frame_counter and pxb_get_last_frame_receipt, which are internally
 * locked and may be called concurrently with pxb_present_planes.  When the
 * bridge owns the window, a private thread creates the window and pumps its
 * messages; the render/guest thread never pumps that window.  The trace
 * callback may run on either thread and must be thread-safe.
 *
 * Version 2 adds: window state/focus/minimise/suspend handling and clean
 * shutdown; per-frame receipts with automatic PNG/JSONL output; a structured
 * trace hook compatible with tools/runtime-trace; and DRED device-removed
 * diagnostics.  Version-2 pxb_desc fields are appended; zero-initialise the
 * struct.
 *
 * Error policy: every function returns an explicit HRESULT.  Failures are also
 * reported to the caller-supplied log callback (which must not reenter the
 * bridge and must be thread-safe if called concurrently). Invalid planes are
 * rejected before composition is submitted. DXGI, GPU and readback failures
 * can occur after submission; recorded transitions restore source states.
 *
 * Builds with MinGW-w64 gcc and MSVC (C11).
 */
#ifndef PRESENTX_BRIDGE_H
#define PRESENTX_BRIDGE_H

#include <stdint.h>
#include <stddef.h>
#include <windows.h>
#include <d3d12.h>
#include <dxgiformat.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PXB_API_VERSION 2u

/* ---- Bridge specific HRESULTs (FACILITY_ITF, codes 0x0200..) ------------ */
/* The window owned by the bridge was closed by the user (WM_CLOSE).        */
#define PXB_E_WINDOW_CLOSED      ((HRESULT)0x80040201L)
/* Source / swap-chain format not in the supported list.                    */
#define PXB_E_UNSUPPORTED_FORMAT ((HRESULT)0x80040202L)
/* No frame has been read back yet (pxb_get_last_frame_*).                  */
#define PXB_E_NO_FRAME           ((HRESULT)0x80040203L)
/* Frame pacing call made before pxb_set_frame_interval/schedule.           */
#define PXB_E_NOT_SCHEDULED      ((HRESULT)0x80040204L)
/* Success code: frame accepted but not displayed (minimised window).       */
#define PXB_S_OCCLUDED           ((HRESULT)0x087A0001L) /* == DXGI_STATUS_OCCLUDED */
/* Success code: wait timed out (pxb_wait_frame_event).                     */
#define PXB_S_TIMEOUT            ((HRESULT)0x00040205L)
/* pxb_get_dred_report: bridge was not created with PXB_DESC_ENABLE_DRED.  */
#define PXB_E_NO_DRED            ((HRESULT)0x80040206L)

#define PXB_MAX_PLANES        8u
#define PXB_MIN_BUFFERS       2u
#define PXB_MAX_BUFFERS       8u
#define PXB_INFINITE          0xFFFFFFFFu

/* ---- Logging ------------------------------------------------------------ */
typedef enum pxb_log_level {
    PXB_LOG_DEBUG = 0,
    PXB_LOG_INFO  = 1,
    PXB_LOG_WARN  = 2,
    PXB_LOG_ERROR = 3
} pxb_log_level;

typedef void (*pxb_log_fn)(void* user, pxb_log_level level, HRESULT hr, const char* message);

/* Optional structured trace sink.  layer/event are short identifiers and
 * detail is a bounded, human-readable string (never NULL, may be empty).
 * caller_address is the return address of the public pxb_* caller when the
 * bridge could capture it, otherwise 0.  The callback may be invoked from the
 * render thread and from the bridge window thread; it must be thread-safe and
 * must not re-enter the bridge.  tools/runtime-trace exposes rt_pxb_event()
 * with exactly this signature. */
typedef void (*pxb_trace_fn)(void* user, const char* layer, const char* event,
                             uint64_t caller_address, const char* detail);

/* ---- Creation ----------------------------------------------------------- */
/* pxb_desc.flags */
#define PXB_DESC_HEADLESS        0x0001u /* offscreen target, no window, no swap chain    */
#define PXB_DESC_VSYNC           0x0002u /* Present(1, 0); otherwise Present(0, ...)      */
#define PXB_DESC_ALLOW_TEARING   0x0004u /* use DXGI tearing when !VSYNC and supported    */
#define PXB_DESC_ENABLE_READBACK 0x0008u /* allocate readback buffer (frame hash/pixels)  */
#define PXB_DESC_HIDDEN_WINDOW   0x0010u /* own window created but not shown (SW_HIDE)    */
/* Read back every presented frame, keep a pxb_frame_receipt and optionally
 * write automatic PNGs / receipts.jsonl.  Implies PXB_DESC_ENABLE_READBACK and
 * therefore waits for the GPU on every present. */
#define PXB_DESC_ENABLE_RECEIPTS 0x0020u
/* Query ID3D12DeviceRemovedExtendedData and report breadcrumbs / faulting GPU
 * VA when the device is removed.  DRED settings must be enabled process-wide
 * BEFORE the device is created: call pxb_enable_dred_settings() first. */
#define PXB_DESC_ENABLE_DRED     0x0040u

typedef struct pxb_desc {
    uint32_t        struct_size;   /* = sizeof(pxb_desc)                               */
    HWND            hwnd;          /* NULL = bridge creates and pumps its own window   */
    uint32_t        width;         /* canvas width  (title presentation resolution)    */
    uint32_t        height;        /* canvas height                                    */
    DXGI_FORMAT     format;        /* R8G8B8A8_UNORM, B8G8R8A8_UNORM, R10G10B10A2_UNORM,
                                      R16G16B16A16_FLOAT                               */
    uint32_t        buffer_count;  /* swap-chain buffers / frames in flight, 2..8      */
    uint32_t        flags;         /* PXB_DESC_*                                       */
    const wchar_t*  window_title;  /* own window only; NULL = L"VIKit PresentX"     */
    pxb_log_fn      log_fn;        /* may be NULL                                      */
    void*           log_user;
    /* ---- version 2 fields (zero-init them; append-only ABI) ------------- */
    const wchar_t*  receipt_dir;     /* NULL = no PNG/JSONL output                     */
    uint32_t        receipt_png_every; /* 0 = first non-black frame only; N = also
                                          every presented frame with
                                          frame_index % N == 0 and non-black content */
    uint32_t        receipt_flags;   /* reserved, must be 0                           */
    pxb_trace_fn    trace_fn;        /* may be NULL                                   */
    void*           trace_user;
} pxb_desc;

typedef struct pxb pxb;

HRESULT pxb_create(ID3D12Device* device, ID3D12CommandQueue* direct_queue,
                   const pxb_desc* desc, pxb** out);
void    pxb_destroy(pxb* bridge);

/* ---- Presentation ------------------------------------------------------- */
/* A rectangle with left==right==top==bottom==0 means "whole resource/canvas". */
typedef struct pxb_rect { int32_t left, top, right, bottom; } pxb_rect;

/* pxb_plane.flags */
#define PXB_PLANE_OPAQUE          0x0000u /* replace (default)                         */
#define PXB_PLANE_BLEND_PREMUL    0x0001u /* dst = src + dst*(1-src.a)                 */
#define PXB_PLANE_BLEND_STRAIGHT  0x0002u /* dst = src*src.a + dst*(1-src.a)           */
#define PXB_PLANE_FILTER_LINEAR   0x0010u /* bilinear when scaling (default: nearest)  */

typedef struct pxb_plane {
    ID3D12Resource*       src;        /* non-array 2D texture, 1 sample; mip 0 is used  */
    D3D12_RESOURCE_STATES src_state;  /* state of subresource 0 at execution time; the
                                         bridge returns it to exactly this state        */
    pxb_rect              src_rect;   /* texels of src                                  */
    pxb_rect              dst_rect;   /* canvas pixels (desc.width x desc.height)       */
    uint32_t              flags;      /* PXB_PLANE_*                                    */
    uint64_t              token;      /* opaque frame token (Xbox plane +0), recorded   */
} pxb_plane;

/* pxb_present_planes flags */
#define PXB_PRESENT_READBACK     0x0001u /* capture the composed frame (needs ENABLE_READBACK);
                                            the call then waits for the GPU */

/* plane_count == 0 (planes may be NULL) presents a black frame.
 * Planes composite in order (plane 0 first) onto a black canvas.  The canvas is
 * mapped onto the window back buffer aspect-preserving (letterbox); in headless
 * mode the target is exactly canvas sized. The bridge retains submitted
 * sources through its fence. Submit producers and consumers to the supplied
 * queue in the intended order, or synchronize access from other queues. */
HRESULT pxb_present_planes(pxb* bridge, uint32_t plane_count,
                           const pxb_plane* planes, uint32_t flags);

/* Block until all bridge GPU work submitted so far has completed. */
HRESULT pxb_wait_idle(pxb* bridge);

/* ---- Frame pacing (monotonic QPC + high-resolution waitable timer) ------- */
/* interval_us: 1000..1000000 (60 Hz = 16667); 0 disables pacing. */
HRESULT pxb_set_frame_interval(pxb* bridge, uint32_t interval_us);
/* Establish the frame-event origin at now + offset_us (offset_us < interval). */
HRESULT pxb_schedule_frame_event(pxb* bridge, uint32_t offset_us);
/* Wait for the next frame event.  *token (in: ignored, out: event token,
 * non-zero and increasing).  Returns S_OK, PXB_S_TIMEOUT or an error.  If the
 * caller is late by one or more whole intervals the skipped events are counted
 * in missed_intervals and the most recent event is returned. */
HRESULT pxb_wait_frame_event(pxb* bridge, uint32_t timeout_ms, uint64_t* token);

/* Typed frame events: event_type 0..31 names an independent event slot.
 * All scheduled types share one epoch, anchored by the first schedule after
 * the interval is set (or by a legacy type-0 reschedule while type 0 is the
 * only scheduled type).  Each type keeps its own latest pending event, so a
 * wait on one type never consumes another type's event; tokens are per type.
 * The legacy pxb_schedule_frame_event / pxb_wait_frame_event pair is exactly
 * event type 0. */
HRESULT pxb_schedule_frame_event_type(pxb* bridge, uint32_t event_type, uint32_t offset_us);
HRESULT pxb_wait_frame_event_type(pxb* bridge, uint32_t event_type, uint32_t timeout_ms, uint64_t* token);

typedef struct pxb_frame_statistics {
    uint32_t struct_size;            /* = sizeof(pxb_frame_statistics)              */
    uint32_t interval_us;            /* current frame interval (0 = pacing off)     */
    int64_t  qpc_frequency;
    uint64_t present_count;          /* successful pxb_present_planes calls          */
    int64_t  last_present_qpc;       /* QPC right after the DXGI Present / submit    */
    uint64_t last_present_token;     /* token of plane 0 of the last present          */
    uint64_t frame_event_count;      /* completed pxb_wait_frame_event calls          */
    int64_t  last_frame_event_qpc;   /* scheduled QPC of the last returned event      */
    uint64_t last_frame_event_token;
    uint64_t missed_intervals;       /* frame events skipped because caller was late  */
    double   present_interval_mean_us; /* over consecutive presents                   */
    double   present_interval_min_us;
    double   present_interval_max_us;
    double   present_interval_stddev_us;
    uint64_t copy_planes;            /* planes moved with CopyTextureRegion           */
    uint64_t blit_planes;            /* planes moved with the blit shader             */
    uint64_t resize_count;           /* ResizeBuffers performed                       */
    uint32_t target_width;           /* current back buffer / headless target size    */
    uint32_t target_height;
    uint32_t dxgi_present_count;     /* IDXGISwapChain::GetFrameStatistics (0 if n/a) */
    uint32_t dxgi_present_refresh_count;
    int64_t  dxgi_sync_qpc;
} pxb_frame_statistics;

HRESULT pxb_get_frame_statistics(pxb* bridge, pxb_frame_statistics* out);

/* ---- Bridge-owned window ------------------------------------------------ */
/* State bits reported by pxb_get_window_state().  For a caller-owned HWND the
 * bridge does not pump; FOCUSED/MINIMIZED are sampled with GetFocus/IsIconic,
 * THREAD_ALIVE is 0 and the counters stay 0. */
#define PXB_WINDOW_STATE_FOCUSED        0x0001u
#define PXB_WINDOW_STATE_MINIMIZED      0x0002u
#define PXB_WINDOW_STATE_SUSPENDED      0x0004u /* WM_POWERBROADCAST suspend      */
#define PXB_WINDOW_STATE_CLOSE_REQUESTED 0x0008u /* WM_CLOSE / WM_ENDSESSION      */
#define PXB_WINDOW_STATE_THREAD_ALIVE   0x0010u /* bridge window thread running   */

typedef struct pxb_window_state {
    uint32_t struct_size;        /* = sizeof(pxb_window_state)                    */
    uint32_t flags;              /* PXB_WINDOW_STATE_*                            */
    int32_t  client_width;       /* last WM_SIZE client width  (0 if unknown)      */
    int32_t  client_height;
    uint32_t focus_events;       /* WM_SETFOCUS / WM_ACTIVATE transitions          */
    uint32_t minimize_events;    /* WM_SIZE transitions to/from SIZE_MINIMIZED     */
    uint32_t suspend_events;     /* WM_POWERBROADCAST suspend requests             */
    uint32_t resume_events;      /* WM_POWERBROADCAST resume notifications         */
    uint32_t message_count;      /* messages dispatched by the window thread       */
    uint32_t reserved;
} pxb_window_state;

/* Snapshot the bridge-owned window state.  Safe from any thread.  Returns
 * E_POINTER/E_INVALIDARG, or S_OK (also in headless mode, where all flags are
 * clear).  A present while SUSPENDED or MINIMIZED returns PXB_S_OCCLUDED. */
HRESULT pxb_get_window_state(pxb* bridge, pxb_window_state* out);

/* ---- Receipts ----------------------------------------------------------- */
typedef struct pxb_frame_info {
    uint32_t    width, height;
    DXGI_FORMAT format;
    uint32_t    bytes_per_pixel;
    uint64_t    present_index;       /* 1-based present number that was captured     */
} pxb_frame_info;

/* SHA-256 over the captured frame: rows top-to-bottom, each row exactly
 * width*bytes_per_pixel raw bytes of the target format (no padding). */
HRESULT pxb_get_last_frame_hash(pxb* bridge, uint8_t sha256_out[32], pxb_frame_info* info);
/* Copy the captured frame (tight rows as above) into dst (dst_row_pitch bytes
 * per row, dst_size bytes total). info may be NULL. */
HRESULT pxb_get_last_frame_pixels(pxb* bridge, void* dst, size_t dst_row_pitch,
                                  size_t dst_size, pxb_frame_info* info);

/* Per-plane receipt.  Rects are the resolved rectangles (a zero input rect is
 * expanded to the whole source / canvas). */
#define PXB_PLANE_PATH_SKIPPED 0u /* collapsed by down-scaling or not drawn        */
#define PXB_PLANE_PATH_COPY    1u /* CopyTextureRegion, bit exact                  */
#define PXB_PLANE_PATH_BLIT    2u /* blit shader (scale / convert / blend)         */

typedef struct pxb_plane_receipt {
    uint32_t    index;
    DXGI_FORMAT src_format;
    uint32_t    src_width, src_height;
    pxb_rect    src_rect;        /* resolved source texels                        */
    pxb_rect    dst_rect;        /* resolved canvas pixels                        */
    uint32_t    flags;           /* PXB_PLANE_* as submitted                      */
    uint32_t    path;            /* PXB_PLANE_PATH_*                              */
    uint64_t    token;
} pxb_plane_receipt;

typedef struct pxb_frame_receipt {
    uint32_t    struct_size;     /* = sizeof(pxb_frame_receipt)                    */
    uint64_t    frame_index;     /* 1-based present counter                        */
    uint64_t    present_index;   /* same value; kept for symmetry with frame_info  */
    uint32_t    width, height;   /* captured target size                           */
    DXGI_FORMAT format;
    uint32_t    bytes_per_pixel;
    uint32_t    plane_count;
    pxb_plane_receipt planes[PXB_MAX_PLANES];
    uint8_t     sha256[32];      /* same bytes as pxb_get_last_frame_hash          */
    uint32_t    nonblack_pixels; /* pixels with any RGB channel != 0               */
    uint32_t    total_pixels;
    double      nonblack_ratio;  /* nonblack_pixels / total_pixels                 */
    int32_t     png_written;     /* 1 when this frame wrote a PNG                  */
    wchar_t     png_path[260];   /* path of the PNG, empty when none               */
    int64_t     qpc;             /* QPC right after Present/submit                 */
} pxb_frame_receipt;

/* Automatic per-frame receipts require PXB_DESC_ENABLE_RECEIPTS (which implies
 * readback).  A present made with PXB_PRESENT_READBACK also fills the receipt
 * even when automatic receipts are off.  The receipt describes the raw
 * backbuffer before monitor colour management, including any letterbox bars.
 * Returns PXB_E_NO_FRAME before the first captured present. */
HRESULT pxb_get_last_frame_receipt(pxb* bridge, pxb_frame_receipt* out);
/* Number of successful presents (same as statistics.present_count). */
uint64_t pxb_get_frame_counter(pxb* bridge);

/* ---- DRED / device-removed diagnostics ---------------------------------- */
/* Enable DRED process-wide.  Must be called BEFORE the D3D12 device is
 * created; the settings interface is not retroactive.  auto_breadcrumbs and
 * page_fault are 1 (force on), 0 (force off) or -1 (system controlled).
 * Returns E_NOINTERFACE when the debug/DRED interface is unavailable. */
HRESULT pxb_enable_dred_settings(int auto_breadcrumbs, int page_fault);

#define PXB_DRED_MAX_NODES 16

typedef struct pxb_dred_breadcrumb {
    uint32_t count;              /* commands in the recorded history               */
    uint32_t completed;          /* completed commands (0 when not reported)       */
    uint32_t last_value;         /* raw last-breadcrumb value                      */
    uint32_t first_op;           /* first D3D12_AUTO_BREADCRUMB_OP                 */
    uint32_t last_op;            /* last recorded D3D12_AUTO_BREADCRUMB_OP         */
    wchar_t  list_name[64];
    wchar_t  queue_name[64];
} pxb_dred_breadcrumb;

typedef struct pxb_dred_allocation {
    uint32_t type;               /* D3D12_DRED_ALLOCATION_TYPE                     */
    wchar_t  name[64];
} pxb_dred_allocation;

typedef struct pxb_dred_report {
    uint32_t struct_size;        /* = sizeof(pxb_dred_report)                      */
    uint32_t available;          /* 1 when the DRED interface is present           */
    uint32_t device_removed;     /* GetDeviceRemovedReason() failed                */
    HRESULT  removed_reason;
    uint64_t page_fault_va;      /* faulting GPU virtual address, 0 if none        */
    uint32_t device_state;       /* D3D12_DRED_DEVICE_STATE (0 = unknown)           */
    uint32_t page_fault_flags;   /* D3D12_DRED_PAGE_FAULT_FLAGS                    */
    uint32_t breadcrumb_nodes;
    pxb_dred_breadcrumb breadcrumbs[PXB_DRED_MAX_NODES];
    uint32_t existing_allocations;
    pxb_dred_allocation existing[PXB_DRED_MAX_NODES];
    uint32_t freed_allocations;
    pxb_dred_allocation freed[PXB_DRED_MAX_NODES];
} pxb_dred_report;

/* Fill a diagnostic report.  Returns S_OK when the bridge was created with
 * PXB_DESC_ENABLE_DRED (available tells whether the runtime interface was
 * found), or PXB_E_NO_DRED otherwise.  The bridge also logs and traces this
 * report automatically on a device-removal present failure. */
HRESULT pxb_get_dred_report(pxb* bridge, pxb_dred_report* out);

/* Utility: SHA-256 of a byte range (same implementation as the frame hash). */
void pxb_sha256(const void* data, size_t len, uint8_t out[32]);

/* Utility: whether the bridge can use format as a plane source / target. */
int pxb_is_supported_source_format(DXGI_FORMAT fmt);
int pxb_is_supported_target_format(DXGI_FORMAT fmt);

/* Presentation HWND (NULL in headless mode). */
HWND pxb_get_hwnd(pxb* bridge);

#ifdef __cplusplus
}
#endif
#endif /* PRESENTX_BRIDGE_H */
