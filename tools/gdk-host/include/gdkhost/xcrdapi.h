/* gdkhost/xcrdapi.h -- clean-room DirectStorage-compatible factory.
 *
 * XCRDAPI.dll!DStorageGetFactory is imported by the package DLLs.  The
 * observed call sites do not test the HRESULT and then dereference the
 * factory pointer, so a NULL-returning refusal is a crash.  This module
 * provides a real, non-NULL factory object backed by Win32 overlapped file
 * IO and a small clean-room decompressor.
 *
 * ABI
 * ---
 * DStorageGetFactory, IDStorageFactory, IDStorageQueue, IDStorageFile and
 * IDStorageStatusArray method order and interface IIDs are taken from the
 * public dstorage.h (SOURCED).  The `*X` names are the GDK/Xbox spellings;
 * here they are source-level aliases with the same vtable prefix.  Request
 * and queue structures are reduced to the subset the host can actually
 * service.  CPU-memory destinations are the Win32 path; GPU destinations are
 * served into a *registered host resource* (see "GPU destinations" below)
 * because the host has no ID3D12Device.
 *
 * This is NOT a binary shim.  It does not export a replacement XCRDAPI.dll
 * and does not make a prebuilt retail PE's import resolve.
 *
 * Failure policy
 * --------------
 *   DStorageGetFactory       always returns S_OK with a live factory when
 *                            `out` is writable, even for an unknown IID; it
 *                            logs the unknown IID instead of handing back
 *                            NULL.  `out == NULL` is E_POINTER.
 *   Factory methods          return E_NOINTERFACE for an unknown IID.
 *   GPU destinations         are served when the request names a registered
 *                            host resource; an unregistered pointer is never
 *                            dereferenced and returns E_NOTIMPL with a named
 *                            log line.  A tiled destination needs a detile
 *                            service; without one it is E_NOTIMPL.
 *   GDeflate / custom codecs return E_NOTIMPL; zlib, the BCPK host container
 *                            and the verified BCPack layers are implemented.
 *                            A real BCPack chunk is verified layer by layer
 *                            and then refused E_NOTIMPL with a named reason
 *                            because its symbol model is not recovered.
 */
#ifndef GDKHOST_XCRDAPI_H
#define GDKHOST_XCRDAPI_H

#include "types.h"

#include <wchar.h>

#ifdef __cplusplus
extern "C" {
#endif

#define GDKHOST_DSTORAGE_SDK_VERSION 203u

/* Public dstorage.h IIDs (SOURCED). */
GDKHOST_API extern const gdkhost_guid gdkhost_iid_IDStorageFactory;
GDKHOST_API extern const gdkhost_guid gdkhost_iid_IDStorageQueue;
GDKHOST_API extern const gdkhost_guid gdkhost_iid_IDStorageFile;
GDKHOST_API extern const gdkhost_guid gdkhost_iid_IDStorageStatusArray;

/* ================================================================== */
/* enums / structures (memory-only host subset)                        */
/* ================================================================== */
#define GDKHOST_DSTORAGE_PRIORITY_LOW      (-1)
#define GDKHOST_DSTORAGE_PRIORITY_NORMAL   0
#define GDKHOST_DSTORAGE_PRIORITY_HIGH     1
#define GDKHOST_DSTORAGE_PRIORITY_REALTIME 2

#define GDKHOST_DSTORAGE_MIN_QUEUE_CAPACITY 0x80u
#define GDKHOST_DSTORAGE_MAX_QUEUE_CAPACITY 0x2000u

#define GDKHOST_DSTORAGE_SOURCE_FILE   0u
#define GDKHOST_DSTORAGE_SOURCE_MEMORY 1u

#define GDKHOST_DSTORAGE_DESTINATION_MEMORY 0u
#define GDKHOST_DSTORAGE_DESTINATION_BUFFER 1u
#define GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION 2u
#define GDKHOST_DSTORAGE_DESTINATION_MULTIPLE_SUBRESOURCES 3u
#define GDKHOST_DSTORAGE_DESTINATION_TILES 4u

/* Public values 0/1 and 0x80 are recognised.  The host adds two values in
 * the custom range so a test (and a port) can request the decoders this
 * library actually has.  They are deliberately NOT aliases for GDeflate. */
#define GDKHOST_DSTORAGE_COMPRESSION_NONE     0u
#define GDKHOST_DSTORAGE_COMPRESSION_GDEFLATE 1u  /* recognised, E_NOTIMPL */
#define GDKHOST_DSTORAGE_COMPRESSION_CUSTOM_0 0x80u
#define GDKHOST_DSTORAGE_COMPRESSION_ZLIB     0xE0u /* host-defined, custom range */
#define GDKHOST_DSTORAGE_COMPRESSION_BCPK     0xE1u /* host-defined, custom range */

#define GDKHOST_DSTORAGE_REQUEST_MAX_NAME 64u

typedef struct gdkhost_dstorage_queue_desc {
    uint32_t source_type;     /* GDKHOST_DSTORAGE_SOURCE_* */
    uint16_t capacity;        /* 0 -> GDKHOST_DSTORAGE_MIN_QUEUE_CAPACITY */
    int8_t priority;
    uint8_t reserved0;
    const char* name;         /* copied; may be NULL */
    void* device;             /* ID3D12Device*; non-NULL is refused */
} gdkhost_dstorage_queue_desc;

typedef struct gdkhost_dstorage_queue_info {
    gdkhost_dstorage_queue_desc desc;
    uint16_t empty_slot_count;
    uint16_t request_count_until_auto_submit;
    uint32_t reserved;
} gdkhost_dstorage_queue_info;

typedef struct gdkhost_dstorage_source_file {
    void* source;             /* gdkhost_IDStorageFileX* */
    uint64_t offset;
    uint32_t size;
    uint32_t reserved;
} gdkhost_dstorage_source_file;

typedef struct gdkhost_dstorage_source_memory {
    const void* source;
    uint32_t size;
    uint32_t reserved;
} gdkhost_dstorage_source_memory;

typedef struct gdkhost_dstorage_source {
    uint64_t type;            /* GDKHOST_DSTORAGE_SOURCE_* */
    union {
        gdkhost_dstorage_source_file file;
        gdkhost_dstorage_source_memory memory;
    } u;
} gdkhost_dstorage_source;

typedef struct gdkhost_dstorage_destination_memory {
    void* buffer;
    uint32_t size;
    uint32_t reserved;
} gdkhost_dstorage_destination_memory;

/* ================================================================== */
/* GPU destinations                                                   */
/* ================================================================== */
/* The host refuses a non-NULL ID3D12Device in CreateQueue, so a GPU
 * destination cannot name a real D3D12 resource.  It names a *registered host
 * resource* instead: a CPU-visible shadow the port owns (an upload-heap
 * mapping, a WARP readback buffer, or a file-backed test surface).  The
 * request's `resource` field is the opaque handle returned by
 * gdkhost_dstorage_register_gpu_resource.  An unregistered pointer is never
 * dereferenced; the request is refused with E_NOTIMPL and a named log line.
 *
 * The copy model matches the D3D12 calls the console path would issue:
 *   BUFFER                 staging upload + CopyBufferRegion
 *   TEXTURE_REGION         staging upload + CopyTextureRegion (row by row)
 *   MULTIPLE_SUBRESOURCES  one CopyTextureRegion per subresource
 *   TILES                  not modelled; refused
 * A tiled destination is written through the detile service (below); with no
 * service registered it is refused instead of being written linearly. */

#define GDKHOST_DSTORAGE_TILING_LINEAR 0u
#define GDKHOST_DSTORAGE_TILING_XBOX   1u

typedef struct gdkhost_dstorage_gpu_resource_desc {
    uint32_t struct_size;      /* sizeof(gdkhost_dstorage_gpu_resource_desc) */
    uint32_t version;          /* 1 */
    void*    base;             /* host-visible shadow, `size` bytes */
    uint64_t size;
    uint32_t tiling;           /* GDKHOST_DSTORAGE_TILING_* */
    uint32_t tile_mode;        /* AddrLib swizzle mode when tiled, else 0 */
    uint32_t depth_or_slices;  /* array slices; 0 is treated as 1 */
    uint32_t reserved;
} gdkhost_dstorage_gpu_resource_desc;

/* One subresource's geometry.  For a BC texture `bytes_per_block` is 8
 * (BC1/BC4) or 16 (BC3/BC5/BC6H/BC7) and `block_width`/`block_height` are 4;
 * `row_pitch` is the linear pitch in bytes and 0 means tight. */
typedef struct gdkhost_dstorage_subresource {
    uint32_t width;            /* texels */
    uint32_t height;
    uint32_t row_pitch;        /* bytes per row of blocks; 0 = tight */
    uint32_t bytes_per_block;
    uint32_t block_width;
    uint32_t block_height;
    uint32_t mip_level;
    uint32_t array_slice;
} gdkhost_dstorage_subresource;

typedef struct gdkhost_dstorage_destination_buffer {
    void* resource;            /* registered host resource handle */
    uint64_t offset;           /* byte offset inside the resource */
    uint32_t size;             /* bytes to write */
    uint32_t reserved;
} gdkhost_dstorage_destination_buffer;

typedef struct gdkhost_dstorage_destination_texture_region {
    void* resource;
    uint64_t offset;           /* byte offset of the subresource placement */
    uint32_t size;             /* bytes; 0 = derive from `subresource` */
    uint32_t reserved;
    gdkhost_dstorage_subresource subresource;
} gdkhost_dstorage_destination_texture_region;

typedef struct gdkhost_dstorage_destination_multiple_subresources {
    void* resource;
    uint64_t offset;           /* byte offset of the first subresource */
    const gdkhost_dstorage_subresource* subresources; /* copied at enqueue */
    uint32_t subresource_count;
    uint32_t reserved;
} gdkhost_dstorage_destination_multiple_subresources;

/* ================================================================== */
/* Detile service                                                     */
/* ================================================================== */
/* The layout transform between a linear BC block stream and an Xbox-tiled
 * (GFX10 standard-swizzle) surface.  tools/detile implements the same
 * transform in Python; a port registers a native equivalent here.  The
 * service is called with direction TO_TILED when a DStorage destination is
 * tiled and TO_LINEAR when a tiled source has to be linearised. */
#define GDKHOST_DETILE_TO_LINEAR 0u
#define GDKHOST_DETILE_TO_TILED  1u

typedef struct gdkhost_detile_desc {
    uint32_t struct_size;
    uint32_t version;          /* 1 */
    uint32_t direction;        /* GDKHOST_DETILE_TO_* */
    uint32_t tile_mode;        /* AddrLib swizzle mode of the resource */
    uint32_t bytes_per_block;
    uint32_t block_width;
    uint32_t block_height;
    uint32_t width;            /* texels */
    uint32_t height;
    uint32_t depth_or_slices;
    uint32_t mip_level;
    uint32_t array_slice;
    uint32_t row_pitch;        /* linear pitch in bytes */
    uint32_t reserved;
    uint64_t destination_offset; /* byte offset inside `destination` */
} gdkhost_detile_desc;

/* Convert one subresource.  `source` is `source_size` linear bytes (TO_TILED)
 * or `source_size` tiled bytes (TO_LINEAR); `destination` is the whole
 * resource shadow and `destination_offset` is where the subresource starts.
 * The service must not write outside [destination_offset, destination_size). */
typedef gdkhost_hresult (GDKHOST_CALL* gdkhost_detile_fn)(
    const gdkhost_detile_desc* desc, const void* source, uint32_t source_size,
    void* destination, uint64_t destination_size, void* user);

typedef struct gdkhost_detile_service {
    gdkhost_detile_fn detile;
    void* user;
} gdkhost_detile_service;

typedef struct gdkhost_dstorage_destination {
    uint64_t type;            /* GDKHOST_DSTORAGE_DESTINATION_* */
    union {
        gdkhost_dstorage_destination_memory memory;
        gdkhost_dstorage_destination_buffer buffer;
        gdkhost_dstorage_destination_texture_region texture;
        gdkhost_dstorage_destination_multiple_subresources subresources;
    } u;
} gdkhost_dstorage_destination;

typedef struct gdkhost_dstorage_request_options {
    uint8_t compression_format;
    uint8_t reserved1[7];
    uint8_t source_type;
    uint8_t destination_type;
    uint8_t reserved2[6];
} gdkhost_dstorage_request_options;

typedef struct gdkhost_dstorage_request {
    gdkhost_dstorage_request_options options;
    gdkhost_dstorage_source source;
    gdkhost_dstorage_destination destination;
    uint32_t uncompressed_size; /* 0 when not compressed */
    uint32_t reserved;
    uint64_t cancellation_tag;
    const char* name;
} gdkhost_dstorage_request;

typedef struct gdkhost_dstorage_error_record {
    uint32_t failure_count;
    gdkhost_hresult first_failure;
    uint32_t command_type;    /* 0 request, 1 status, 2 signal, 3 event */
    uint32_t reserved;
} gdkhost_dstorage_error_record;

/* ================================================================== */
/* interfaces                                                         */
/* ================================================================== */
typedef struct gdkhost_IDStorageFactoryX gdkhost_IDStorageFactoryX;
typedef struct gdkhost_IDStorageQueueX gdkhost_IDStorageQueueX;
typedef struct gdkhost_IDStorageFileX gdkhost_IDStorageFileX;
typedef struct gdkhost_IDStorageStatusArrayX gdkhost_IDStorageStatusArrayX;

typedef struct gdkhost_IDStorageFactoryX_vtbl {
    gdkhost_hresult (GDKHOST_CALL* QueryInterface)(
        gdkhost_IDStorageFactoryX*, const gdkhost_guid*, void**);
    uint32_t (GDKHOST_CALL* AddRef)(gdkhost_IDStorageFactoryX*);
    uint32_t (GDKHOST_CALL* Release)(gdkhost_IDStorageFactoryX*);
    gdkhost_hresult (GDKHOST_CALL* CreateQueue)(
        gdkhost_IDStorageFactoryX*, const gdkhost_dstorage_queue_desc*,
        const gdkhost_guid*, void**);
    gdkhost_hresult (GDKHOST_CALL* OpenFile)(
        gdkhost_IDStorageFactoryX*, const wchar_t*, const gdkhost_guid*,
        void**);
    gdkhost_hresult (GDKHOST_CALL* CreateStatusArray)(
        gdkhost_IDStorageFactoryX*, uint32_t, const char*,
        const gdkhost_guid*, void**);
    gdkhost_hresult (GDKHOST_CALL* SetCpuAffinity)(gdkhost_IDStorageFactoryX*,
                                                   uint64_t);      /* console only, +0x30 */
    void (GDKHOST_CALL* SetDebugFlags)(gdkhost_IDStorageFactoryX*, uint32_t); /* +0x38 */
    gdkhost_hresult (GDKHOST_CALL* SetStagingBufferSize)(
        gdkhost_IDStorageFactoryX*, uint32_t);                     /* +0x40 */
    gdkhost_hresult (GDKHOST_CALL* SetStagingBufferSizeX1)(
        gdkhost_IDStorageFactoryX*, uint32_t);                     /* +0x48 (X1, benign) */
    gdkhost_hresult (GDKHOST_CALL* CreateQueue2)(
        gdkhost_IDStorageFactoryX*, const gdkhost_dstorage_queue_desc*,
        const gdkhost_guid*, void**);                              /* +0x50 (X2) */
} gdkhost_IDStorageFactoryX_vtbl;

struct gdkhost_IDStorageFactoryX {
    const gdkhost_IDStorageFactoryX_vtbl* vtbl;
    void* impl; /* host-owned state; never dereferenced by callers */
};

typedef struct gdkhost_IDStorageQueueX_vtbl {
    gdkhost_hresult (GDKHOST_CALL* QueryInterface)(
        gdkhost_IDStorageQueueX*, const gdkhost_guid*, void**);
    uint32_t (GDKHOST_CALL* AddRef)(gdkhost_IDStorageQueueX*);
    uint32_t (GDKHOST_CALL* Release)(gdkhost_IDStorageQueueX*);
    void (GDKHOST_CALL* EnqueueRequest)(
        gdkhost_IDStorageQueueX*, const gdkhost_dstorage_request*);
    void (GDKHOST_CALL* EnqueueStatus)(
        gdkhost_IDStorageQueueX*, gdkhost_IDStorageStatusArrayX*, uint32_t);
    /* Console (X2) layout: EnqueueSetEvent sits at +0x28 (slot 5) and
     * EnqueueSignal is absent from the base vtable. */
    void (GDKHOST_CALL* EnqueueSetEvent)(
        gdkhost_IDStorageQueueX*, void* event_handle);
    void (GDKHOST_CALL* Submit)(gdkhost_IDStorageQueueX*);
    void (GDKHOST_CALL* CancelRequestsWithTag)(
        gdkhost_IDStorageQueueX*, uint64_t mask, uint64_t value);
    void (GDKHOST_CALL* Close)(gdkhost_IDStorageQueueX*);
    void* (GDKHOST_CALL* GetErrorEvent)(gdkhost_IDStorageQueueX*);
    void (GDKHOST_CALL* RetrieveErrorRecord)(
        gdkhost_IDStorageQueueX*, gdkhost_dstorage_error_record*);
    void (GDKHOST_CALL* Query)(
        gdkhost_IDStorageQueueX*, gdkhost_dstorage_queue_info*);
} gdkhost_IDStorageQueueX_vtbl;

struct gdkhost_IDStorageQueueX {
    const gdkhost_IDStorageQueueX_vtbl* vtbl;
    void* impl; /* host-owned state; never dereferenced by callers */
};

typedef struct gdkhost_IDStorageFileX_vtbl {
    gdkhost_hresult (GDKHOST_CALL* QueryInterface)(
        gdkhost_IDStorageFileX*, const gdkhost_guid*, void**);
    uint32_t (GDKHOST_CALL* AddRef)(gdkhost_IDStorageFileX*);
    uint32_t (GDKHOST_CALL* Release)(gdkhost_IDStorageFileX*);
    void (GDKHOST_CALL* Close)(gdkhost_IDStorageFileX*);
    gdkhost_hresult (GDKHOST_CALL* GetFileInformation)(
        gdkhost_IDStorageFileX*, void* info);
} gdkhost_IDStorageFileX_vtbl;

struct gdkhost_IDStorageFileX {
    const gdkhost_IDStorageFileX_vtbl* vtbl;
    void* impl; /* host-owned state; never dereferenced by callers */
};

typedef struct gdkhost_IDStorageStatusArrayX_vtbl {
    gdkhost_hresult (GDKHOST_CALL* QueryInterface)(
        gdkhost_IDStorageStatusArrayX*, const gdkhost_guid*, void**);
    uint32_t (GDKHOST_CALL* AddRef)(gdkhost_IDStorageStatusArrayX*);
    uint32_t (GDKHOST_CALL* Release)(gdkhost_IDStorageStatusArrayX*);
    uint8_t (GDKHOST_CALL* IsComplete)(
        gdkhost_IDStorageStatusArrayX*, uint32_t);
    gdkhost_hresult (GDKHOST_CALL* GetHResult)(
        gdkhost_IDStorageStatusArrayX*, uint32_t);
} gdkhost_IDStorageStatusArrayX_vtbl;

struct gdkhost_IDStorageStatusArrayX {
    const gdkhost_IDStorageStatusArrayX_vtbl* vtbl;
    void* impl; /* host-owned state; never dereferenced by callers */
};

/* ================================================================== */
/* entry points                                                       */
/* ================================================================== */
/* Install the loader's optional drive mapper before guest execution. */
typedef int (*gdkhost_dstorage_path_mapper)(const wchar_t*, wchar_t*, size_t);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_set_path_mapper(
    gdkhost_dstorage_path_mapper mapper);

/* DStorageGetFactory(REFIID, void**).  Never returns a NULL factory for a
 * writable out pointer. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_get_factory(
    const gdkhost_guid* riid, void** out);

/* Convenience wrappers over the vtables (all NULL-safe). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_factory_create_queue(
    gdkhost_IDStorageFactoryX* factory,
    const gdkhost_dstorage_queue_desc* desc, const gdkhost_guid* riid,
    void** out);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_factory_open_file(
    gdkhost_IDStorageFactoryX* factory, const wchar_t* path,
    const gdkhost_guid* riid, void** out);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_dstorage_factory_create_status_array(
    gdkhost_IDStorageFactoryX* factory, uint32_t capacity, const char* name,
    const gdkhost_guid* riid, void** out);

GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_enqueue_request(
    gdkhost_IDStorageQueueX* queue, const gdkhost_dstorage_request* request);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_enqueue_status(
    gdkhost_IDStorageQueueX* queue, gdkhost_IDStorageStatusArrayX* status,
    uint32_t index);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_enqueue_event(
    gdkhost_IDStorageQueueX* queue, void* event_handle);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_submit(
    gdkhost_IDStorageQueueX* queue);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_close(
    gdkhost_IDStorageQueueX* queue);
GDKHOST_API void* GDKHOST_CALL gdkhost_dstorage_queue_error_event(
    gdkhost_IDStorageQueueX* queue);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_retrieve_error(
    gdkhost_IDStorageQueueX* queue, gdkhost_dstorage_error_record* record);
GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_queue_query(
    gdkhost_IDStorageQueueX* queue, gdkhost_dstorage_queue_info* info);
/* Wait until every submitted command has completed.  S_OK, S_FALSE on
 * timeout, E_POINTER for a NULL queue. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_queue_wait(
    gdkhost_IDStorageQueueX* queue, uint32_t timeout_ms);

GDKHOST_API uint8_t GDKHOST_CALL gdkhost_dstorage_status_is_complete(
    gdkhost_IDStorageStatusArrayX* status, uint32_t index);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_status_hresult(
    gdkhost_IDStorageStatusArrayX* status, uint32_t index);

/* ------------------------------------------------------------------ */
/* GPU destination registry and detile service                        */
/* ------------------------------------------------------------------ */
/* Register a CPU-visible shadow as a GPU destination.  `desc` is copied; the
 * opaque handle returned in `*handle_out` is what a request passes as
 * `.u.buffer.resource` / `.u.texture.resource` / `.u.subresources.resource`.
 * The shadow stays the caller's memory; unregistering it while a request is
 * in flight is the caller's bug and is not detected. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_dstorage_register_gpu_resource(
    const gdkhost_dstorage_gpu_resource_desc* desc, void** handle_out);

/* Remove a registration.  S_OK, or E_INVALIDARG for an unknown handle. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_dstorage_unregister_gpu_resource(void* handle);

/* Register (or clear, with NULL) the process-wide detile service.  A tiled
 * destination without a service is refused E_NOTIMPL with a named log line;
 * it is never written as if it were linear. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_set_detile_service(
    const gdkhost_detile_service* service);

/* Number of live registrations (diagnostics / test teardown checks). */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_dstorage_gpu_resource_count(void);

GDKHOST_API void GDKHOST_CALL gdkhost_dstorage_file_close(
    gdkhost_IDStorageFileX* file);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_file_information(
    gdkhost_IDStorageFileX* file, void* info);

/* Generic IUnknown::Release for any of the four host objects. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_dstorage_release(void* object);

/* Host diagnostics.  Version 1 ends at `reserved`; version 2 appends the GPU
 * counters.  `gdkhost_dstorage_get_stats` honours `struct_size`, so a caller
 * compiled against the version-1 layout keeps working. */
typedef struct gdkhost_dstorage_stats {
    uint32_t struct_size;
    uint32_t version;
    uint64_t factories;
    uint64_t queues_created;
    uint64_t files_opened;
    uint64_t status_arrays_created;
    uint64_t requests_submitted;
    uint64_t requests_completed;
    uint64_t requests_failed;
    uint64_t bytes_read;
    uint64_t bytes_written;
    uint64_t bytes_decompressed;
    uint64_t unknown_iids;
    uint32_t last_failure;
    uint32_t reserved;
    /* ---- version 2 ---- */
    uint64_t bytes_staged;      /* bytes moved through a staging buffer */
    uint64_t gpu_copies;        /* CopyBufferRegion / CopyTextureRegion calls */
    uint64_t detile_calls;      /* detile-service invocations */
    uint64_t bytes_tiled;       /* bytes handed to the detile service */
} gdkhost_dstorage_stats;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_get_stats(
    gdkhost_dstorage_stats* stats);

#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
/* Exact public name for relinked clean-room code.  It does not make a
 * prebuilt PE's XCRDAPI.dll import resolve. */
long GDKHOST_CALL DStorageGetFactory(const gdkhost_guid* riid, void** ppv);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XCRDAPI_H */
