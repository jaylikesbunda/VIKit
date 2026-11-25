/* shader_cache.h - persistent hot-swappable SHA-256 DXIL cache loader.
 *
 * Self-contained C99 (also compiles as C++).  No dependency on D3D12, on
 * devicex-proxy or on pso-xlate: a host compiles this once and then only
 * reads the cache directory at runtime.  Adding, replacing or deleting a
 * <sha256>.dxil file is picked up by sc_cache_refresh() without a rebuild.
 *
 * Layout (see pso_cache.py layout):
 *   <dir>/<code_sha256>.dxil   DXIL container (DXBC with a DXIL part)
 *   <dir>/<code_sha256>.meta   96-byte sidecar "SHDXC01\0"
 *   <dir>/index.json           audit manifest, never read here
 *
 * Key: the SHA-256 (lowercase hex) of the shipped native RDNA2 code span.
 * The sidecar carries the FNV-1a 64 hash and MD5 of the shipped DXBC
 * container, so a host that only has the container (devicex-proxy's
 * devicex_shader_hash) can look the replacement up by data alone:
 *
 *   const sc_entry* e = sc_cache_lookup_container(&cache, blob, blob_size);
 *
 * sc_cache_fill_devicex() fills an array whose element layout is exactly
 * devicex_dxil_cache_entry (uint64 hash; const void* replacement; size_t
 * replacement_size; const char* label), so a host can call
 * devicex_proxy_set_dxil_cache(proxy, rows, n) with the result and never
 * rebuild the proxy for a cache change.
 *
 * Validation is strict and identical in spirit to pso_cache.validate_dxil:
 * DXBC header/part table, DXIL program header, LLVM bitcode magic, DXBC MD5
 * checksum, and the blocking-opcode scan (Xbox-only "xbox.*" intrinsics and
 * stage-gated dx.op.* names).  An invalid file is a miss with a reason.
 *
 * Threading: sc_cache_refresh() mutates the cache and must not race a
 * lookup.  Lookups are read-only over the most recent refresh.
 */
#ifndef SHADER_CACHE_H
#define SHADER_CACHE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define SC_SHA256_HEX 64
#define SC_PATH_MAX 520
#define SC_MAX_BLOCKING 16
#define SC_MAX_NAME 96
#define SC_MAX_ERROR 160
#define SC_META_SIZE 96
#define SC_META_MAGIC "SHDXC01"

/* sc_meta.flags bits (mirrored by pso_cache.py META_FLAG_*). */
#define SC_META_FLAG_CONTAINER_HASH 0x1u  /* container_fnv1a64/md5 are valid */
#define SC_META_FLAG_VALIDATED      0x2u  /* the producer validated the DXIL */
/* The entry was produced by the NGG shape fallback (ngg_ms.py): it carries
 * NGG_SHAPE_V1 and semantic_equivalence=false, so it is a shape/PSO stub, not
 * a semantic translation of the shipped arithmetic.  A host that substitutes
 * it is running a stub; it must ask for that explicitly. */
#define SC_META_FLAG_SHAPE_STUB     0x4u
/* The entry was produced by leonida_hlsl.py --logical-hlsl, so its container
 * declares the space-7 %va_map/%va_heap/%user_data/%desc_map ABI and needs the
 * host's unified logical root signature.  Surfaced to a host through
 * sc_devicex_entry.flags as SC_DEVICEX_FLAG_LOGICAL_HLSL. */
#define SC_META_FLAG_LOGICAL_HLSL   0x8u

/* sc_cache_open flags */
#define SC_FLAG_CHECK_CHECKSUM 0x1u
/* Let sc_cache_fill_devicex() return shape-stub entries (SC_META_FLAG_SHAPE_STUB).
 * Without this flag they are skipped and counted by
 * sc_cache_skipped_shape_stubs(), so a host that does not opt in can never
 * substitute a shape stub. */
#define SC_FLAG_ALLOW_SHAPE_STUB 0x2u

typedef struct sc_meta {
    uint32_t version;
    uint32_t flags;
    uint64_t container_fnv1a64;
    uint8_t  container_md5[16];
    uint32_t stage;          /* DXIL program kind: 0 ps, 1 vs, 2 gs, 3 hs, 4 ds, 5 cs, 13 ms, 14 as */
    uint32_t profile_code;   /* (major << 4) | minor */
    uint32_t dxil_bytes;
    uint32_t reserved;
    uint8_t  code_sha256[32];
    uint64_t container_size;
} sc_meta;

typedef struct sc_validation {
    int      valid;             /* 1 = every check passed */
    int      checksum_ok;       /* 1 ok, 0 mismatch, -1 not checked */
    uint32_t stage;
    uint32_t profile_major;
    uint32_t profile_minor;
    uint32_t part_count;
    uint32_t bitcode_bytes;
    uint32_t xbox_count;        /* distinct xbox.* names found */
    uint32_t dxil_op_count;     /* distinct dx.op.* names found */
    uint32_t blocking_count;    /* blocking reasons recorded */
    char     first_error_code[48];
    char     first_error[SC_MAX_ERROR];
    char     first_blocking[SC_MAX_NAME];
    char     blocking[SC_MAX_BLOCKING][SC_MAX_NAME];
} sc_validation;

typedef struct sc_entry {
    char          sha256[SC_SHA256_HEX + 1];
    char          path[SC_PATH_MAX];
    void*         data;         /* owned by the cache */
    size_t        size;
    uint64_t      mtime_ns;     /* .dxil reload stamp */
    uint64_t      stamp_size;
    uint64_t      meta_mtime_ns; /* .meta reload stamp */
    uint64_t      meta_size;
    int           has_meta;
    sc_meta       meta;
    sc_validation validation;
} sc_entry;

typedef struct sc_cache {
    char       dir[SC_PATH_MAX];
    sc_entry*  entries;
    uint32_t   count;
    uint32_t   capacity;
    uint32_t   flags;
    uint32_t   generation;      /* increments on every refresh that changed */
    uint32_t   last_added;
    uint32_t   last_changed;
    uint32_t   last_removed;
    uint32_t   shape_stubs;     /* valid entries carrying SC_META_FLAG_SHAPE_STUB */
} sc_cache;

/* Element layout matches devicex_dxil_cache_entry (including its appended
 * `flags` word). */
#define SC_DEVICEX_FLAG_LOGICAL_HLSL 0x1u   /* == DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL */
typedef struct sc_devicex_entry {
    uint64_t    shader_hash;    /* FNV-1a 64 of the shipped container */
    const void* replacement;    /* DXIL container bytes, owned by the cache */
    size_t      replacement_size;
    const char* label;          /* "<code_sha256>.dxil" */
    uint32_t    flags;          /* SC_DEVICEX_FLAG_* (0 for a plain entry) */
    uint32_t    reserved;
} sc_devicex_entry;

/* Open a cache directory.  Returns 0 on success, negative on error. */
int sc_cache_open(sc_cache* cache, const char* directory, uint32_t flags);

/* Re-scan the directory: load new files, reload changed ones, drop removed
 * ones.  Returns the number of add+change+remove events, or a negative error
 * code when the directory cannot be scanned. */
int sc_cache_refresh(sc_cache* cache);

/* Free every entry.  Safe on a zeroed struct. */
void sc_cache_close(sc_cache* cache);

/* Lookups.  Return NULL on a miss (missing file, invalid container, or a
 * shape stub when SC_FLAG_ALLOW_SHAPE_STUB is not set). */
const sc_entry* sc_cache_lookup_sha(sc_cache* cache, const char* sha256_hex);
const sc_entry* sc_cache_lookup_fnv(sc_cache* cache, uint64_t fnv1a64);
const sc_entry* sc_cache_lookup_container(sc_cache* cache, const void* data,
                                          size_t size);

/* Fill up to `capacity` rows with the valid entries that carry a container
 * hash.  Entries whose meta carries SC_META_FLAG_SHAPE_STUB are skipped unless
 * the cache was opened with SC_FLAG_ALLOW_SHAPE_STUB.  Returns the number of
 * rows written. */
uint32_t sc_cache_fill_devicex(sc_cache* cache, sc_devicex_entry* rows,
                               uint32_t capacity);

/* Number of valid shape-stub entries skipped by the last
 * sc_cache_fill_devicex() call (0 when SC_FLAG_ALLOW_SHAPE_STUB is set). */
uint32_t sc_cache_skipped_shape_stubs(const sc_cache* cache);

/* Validate one DXIL container.  `flags` accepts SC_FLAG_CHECK_CHECKSUM.
 * Returns 1 when valid, 0 when not; `out` is always filled. */
int sc_validate_dxil(const void* data, size_t size, sc_validation* out,
                     uint32_t flags);

/* FNV-1a 64, identical to devicex_shader_hash. */
uint64_t sc_fnv1a64(const void* data, size_t size);

/* Human-readable "hit"/"miss"/"invalid" for one entry. */
const char* sc_entry_status(const sc_entry* entry);

#ifdef __cplusplus
}
#endif

#endif /* SHADER_CACHE_H */
