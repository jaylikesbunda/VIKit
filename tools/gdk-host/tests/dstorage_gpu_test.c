/* dstorage_gpu_test.c -- GPU destinations on the clean-room DStorage queue.
 *
 * No D3D12 device, no GPU and no game data are involved.  A "GPU resource" is
 * a registered CPU-visible shadow (the same model src/xcrdapi.c documents), so
 * the staging upload, CopyBufferRegion / CopyTextureRegion and detile-service
 * seams can all be checked byte for byte.
 *
 * The detile service here is a deliberate stand-in: it reverses each block and
 * records the descriptor it was handed, which makes both the invocation and
 * the arguments observable.  It is not a GFX10 swizzle implementation; the
 * real one is tools/detile.
 */
#include "gdkhost/gdkhost.h"
#include "bcpack_fixture.h"

#include <windows.h>
#include <stdio.h>
#include <string.h>

static LONG g_checks = 0;
static LONG g_failures = 0;

static void check(int condition, const char* what)
{
    InterlockedIncrement(&g_checks);
    if (!condition) {
        InterlockedIncrement(&g_failures);
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
}

static void check_hr(gdkhost_hresult hr, gdkhost_hresult expected,
                     const char* what)
{
    if (hr != expected) {
        printf("FAIL  %s (hr=0x%08lX expected 0x%08lX)\n", what,
               (unsigned long)(uint32_t)hr,
               (unsigned long)(uint32_t)expected);
        InterlockedIncrement(&g_checks);
        InterlockedIncrement(&g_failures);
    } else {
        check(1, what);
    }
}

static int contains(const char* haystack, const char* needle)
{
    return haystack && needle && strstr(haystack, needle) != NULL;
}

/* ------------------------------------------------------------------ */
/* log capture                                                        */
/* ------------------------------------------------------------------ */
static char g_last_log[2048];

static void GDKHOST_CALL capture_log(int level, const char* message)
{
    size_t used;
    (void)level;
    if (!message) return;
    used = strlen(g_last_log);
    if (used && used + 2 < sizeof g_last_log) {
        g_last_log[used++] = ' ';
        g_last_log[used++] = '|';
        g_last_log[used++] = ' ';
        g_last_log[used] = '\0';
    }
    if (used + 1 < sizeof g_last_log)
        (void)snprintf(g_last_log + used, sizeof g_last_log - used, "%s", message);
}

/* ------------------------------------------------------------------ */
/* fake detile service                                                */
/* ------------------------------------------------------------------ */
static uint32_t g_detile_calls;
static gdkhost_detile_desc g_detile_desc;
static gdkhost_hresult g_detile_result;

static gdkhost_hresult GDKHOST_CALL fake_detile(
    const gdkhost_detile_desc* desc, const void* source, uint32_t source_size,
    void* destination, uint64_t destination_size, void* user)
{
    uint8_t* out;
    const uint8_t* in = (const uint8_t*)source;
    uint32_t i;

    (void)user;
    g_detile_calls++;
    if (desc) g_detile_desc = *desc;
    if (g_detile_result < 0) return g_detile_result;
    if (!desc || !source || !destination) return GDKHOST_E_INVALIDARG;
    if (desc->destination_offset > destination_size) {
        return GDKHOST_E_INVALIDARG;
    }
    if ((uint64_t)source_size > destination_size - desc->destination_offset) {
        return GDKHOST_E_INVALIDARG;
    }
    out = (uint8_t*)destination + desc->destination_offset;
    /* Recognisable stand-in for a swizzle: reverse the block stream. */
    for (i = 0u; i < source_size; ++i) {
        out[i] = (uint8_t)(in[source_size - 1u - i] ^ 0x5Au);
    }
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* helpers                                                            */
/* ------------------------------------------------------------------ */
static int make_temp_file(wchar_t* path, size_t capacity, const void* data,
                          DWORD size)
{
    wchar_t base[MAX_PATH];
    DWORD length = GetTempPathW(MAX_PATH, base);
    HANDLE handle;
    DWORD written = 0;

    if (length == 0 || length >= MAX_PATH) return 0;
    if (swprintf(path, capacity, L"%sgdkhost-gpu-%lu.bin", base,
                 (unsigned long)GetCurrentProcessId()) <= 0) {
        return 0;
    }
    handle = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                         FILE_ATTRIBUTE_NORMAL, NULL);
    if (handle == INVALID_HANDLE_VALUE) return 0;
    if (!WriteFile(handle, data, size, &written, NULL) || written != size) {
        CloseHandle(handle);
        DeleteFileW(path);
        return 0;
    }
    CloseHandle(handle);
    return 1;
}

static size_t make_zlib_stored(const uint8_t* input, size_t length,
                               uint8_t* output)
{
    uint32_t a = 1u;
    uint32_t b = 0u;
    uint32_t checksum;
    size_t i;
    size_t position = 0;

    for (i = 0; i < length; ++i) {
        a = (a + input[i]) % 65521u;
        b = (b + a) % 65521u;
    }
    checksum = (b << 16) | a;
    output[position++] = 0x78u;
    output[position++] = 0x01u;
    output[position++] = 0x01u;
    output[position++] = (uint8_t)(length & 0xFFu);
    output[position++] = (uint8_t)((length >> 8) & 0xFFu);
    output[position++] = (uint8_t)(~length & 0xFFu);
    output[position++] = (uint8_t)((~length >> 8) & 0xFFu);
    memcpy(output + position, input, length);
    position += length;
    output[position++] = (uint8_t)(checksum >> 24);
    output[position++] = (uint8_t)(checksum >> 16);
    output[position++] = (uint8_t)(checksum >> 8);
    output[position++] = (uint8_t)checksum;
    return position;
}

static void fill_pattern(uint8_t* data, size_t size, uint8_t seed)
{
    size_t i;
    for (i = 0; i < size; ++i) {
        data[i] = (uint8_t)(seed + (uint8_t)i * 7u);
    }
}

/* Register a linear shadow and hand back both the handle and the buffer. */
static gdkhost_hresult register_linear(uint8_t* base, uint64_t size,
                                       void** handle)
{
    gdkhost_dstorage_gpu_resource_desc desc;

    memset(&desc, 0, sizeof desc);
    desc.struct_size = (uint32_t)sizeof desc;
    desc.version = 1u;
    desc.base = base;
    desc.size = size;
    desc.tiling = GDKHOST_DSTORAGE_TILING_LINEAR;
    desc.depth_or_slices = 1u;
    return gdkhost_dstorage_register_gpu_resource(&desc, handle);
}

static gdkhost_hresult register_tiled(uint8_t* base, uint64_t size,
                                      uint32_t tile_mode, void** handle)
{
    gdkhost_dstorage_gpu_resource_desc desc;

    memset(&desc, 0, sizeof desc);
    desc.struct_size = (uint32_t)sizeof desc;
    desc.version = 1u;
    desc.base = base;
    desc.size = size;
    desc.tiling = GDKHOST_DSTORAGE_TILING_XBOX;
    desc.tile_mode = tile_mode;
    desc.depth_or_slices = 1u;
    return gdkhost_dstorage_register_gpu_resource(&desc, handle);
}

/* One request against a GPU destination; returns the status HRESULT. */
static gdkhost_hresult submit_and_wait(gdkhost_IDStorageQueueX* queue,
                                       gdkhost_IDStorageStatusArrayX* status,
                                       uint32_t index,
                                       gdkhost_dstorage_request* request)
{
    gdkhost_dstorage_queue_enqueue_request(queue, request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, index);
    gdkhost_dstorage_queue_submit(queue);
    if (gdkhost_dstorage_queue_wait(queue, 5000) != GDKHOST_S_OK) {
        return GDKHOST_E_FAIL;
    }
    if (gdkhost_dstorage_status_is_complete(status, index) != 1u) {
        return GDKHOST_E_FAIL;
    }
    return gdkhost_dstorage_status_hresult(status, index);
}

static void set_memory_source(gdkhost_dstorage_request* request,
                              const void* data, uint32_t size)
{
    request->options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request->source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request->source.u.memory.source = data;
    request->source.u.memory.size = size;
}

/* ------------------------------------------------------------------ */
/* registry                                                           */
/* ------------------------------------------------------------------ */
static void test_registry(void)
{
    gdkhost_dstorage_gpu_resource_desc desc;
    uint8_t base[256];
    void* handle = NULL;

    printf("\n[DStorage GPU: resource registry]\n");
    memset(&desc, 0, sizeof desc);
    desc.struct_size = (uint32_t)sizeof desc;
    desc.version = 1u;
    desc.base = base;
    desc.size = sizeof base;
    desc.tiling = GDKHOST_DSTORAGE_TILING_LINEAR;

    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, NULL),
             GDKHOST_E_POINTER, "register with a NULL out is E_POINTER");
    check_hr(gdkhost_dstorage_register_gpu_resource(NULL, &handle),
             GDKHOST_E_INVALIDARG, "register with a NULL desc is E_INVALIDARG");
    check(handle == NULL, "a refused registration leaves the out NULL");

    desc.base = NULL;
    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, &handle),
             GDKHOST_E_INVALIDARG, "a NULL shadow base is E_INVALIDARG");
    desc.base = base;
    desc.size = 0u;
    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, &handle),
             GDKHOST_E_INVALIDARG, "a zero-size resource is E_INVALIDARG");
    desc.size = sizeof base;
    desc.struct_size = 8u;
    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, &handle),
             GDKHOST_E_INVALIDARG, "a short struct_size is E_INVALIDARG");
    desc.struct_size = (uint32_t)sizeof desc;
    desc.version = 2u;
    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, &handle),
             GDKHOST_E_INVALIDARG, "an unknown version is E_INVALIDARG");
    desc.version = 1u;
    desc.tiling = 7u;
    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, &handle),
             GDKHOST_E_INVALIDARG, "an unknown tiling is E_INVALIDARG");
    desc.tiling = GDKHOST_DSTORAGE_TILING_XBOX;
    desc.tile_mode = 0u;
    check_hr(gdkhost_dstorage_register_gpu_resource(&desc, &handle),
             GDKHOST_E_INVALIDARG,
             "a tiled resource without a swizzle mode is E_INVALIDARG");

    check(gdkhost_dstorage_gpu_resource_count() == 0u,
          "no registration leaked from the refusals");
    check_hr(gdkhost_dstorage_unregister_gpu_resource((void*)(uintptr_t)0x1234),
             GDKHOST_E_INVALIDARG, "unregistering an unknown handle is refused");
    check_hr(gdkhost_dstorage_unregister_gpu_resource(NULL),
             GDKHOST_E_INVALIDARG, "unregistering NULL is E_INVALIDARG");
}

/* ------------------------------------------------------------------ */
/* BUFFER                                                             */
/* ------------------------------------------------------------------ */
static void test_buffer(gdkhost_IDStorageFactoryX* factory,
                        gdkhost_IDStorageQueueX* queue,
                        gdkhost_IDStorageStatusArrayX* status)
{
    uint8_t shadow[256];
    uint8_t payload[64];
    uint8_t compressed[256];
    size_t compressed_size;
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_dstorage_stats stats;
    gdkhost_hresult hr;
    uint64_t staged_before;
    uint64_t copies_before;

    printf("\n[DStorage GPU: BUFFER destination]\n");
    fill_pattern(payload, sizeof payload, 0x11u);
    memset(shadow, 0xEE, sizeof shadow);
    check_hr(register_linear(shadow, sizeof shadow, &handle), GDKHOST_S_OK,
             "linear BUFFER resource registered");
    check(gdkhost_dstorage_gpu_resource_count() == 1u,
          "the registry reports one resource");

    memset(&stats, 0, sizeof stats);
    check_hr(gdkhost_dstorage_get_stats(&stats), GDKHOST_S_OK,
             "statistics readable before the copy");
    staged_before = stats.bytes_staged;
    copies_before = stats.gpu_copies;

    memset(&request, 0, sizeof request);
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, payload, sizeof payload);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.u.buffer.resource = handle;
    request.destination.u.buffer.offset = 32u;
    request.destination.u.buffer.size = sizeof payload;
    request.name = "buffer-copy";
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_S_OK, "memory -> BUFFER copy succeeded");
    check(memcmp(shadow + 32, payload, sizeof payload) == 0,
          "the BUFFER region holds the payload");
    check(shadow[0] == 0xEEu && shadow[31] == 0xEEu,
          "the bytes before the region are untouched");
    check(shadow[32 + sizeof payload] == 0xEEu,
          "the byte after the region is untouched");

    memset(&stats, 0, sizeof stats);
    (void)gdkhost_dstorage_get_stats(&stats);
    check(stats.bytes_staged >= staged_before + sizeof payload,
          "the staging upload is counted");
    check(stats.gpu_copies > copies_before,
          "the CopyBufferRegion is counted");

    /* A tiny staging buffer must still produce the same bytes: the upload is
     * sliced, not one memcpy. */
    check_hr(factory->vtbl->SetStagingBufferSize(factory, 16u), GDKHOST_S_OK,
             "staging buffer size set to 16 bytes");
    memset(shadow, 0xEE, sizeof shadow);
    request.destination.u.buffer.offset = 0u;
    hr = submit_and_wait(queue, status, 1, &request);
    check_hr(hr, GDKHOST_S_OK, "staged BUFFER copy with a 16-byte stage");
    check(memcmp(shadow, payload, sizeof payload) == 0,
          "the sliced staging upload is byte-exact");
    check_hr(factory->vtbl->SetStagingBufferSize(factory, 0u), GDKHOST_S_OK,
             "staging buffer size restored");

    /* A compressed source into a BUFFER. */
    compressed_size = make_zlib_stored(payload, sizeof payload, compressed);
    memset(shadow, 0, sizeof shadow);
    memset(&request, 0, sizeof request);
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_ZLIB;
    set_memory_source(&request, compressed, (uint32_t)compressed_size);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.u.buffer.resource = handle;
    request.destination.u.buffer.offset = 128u;
    request.destination.u.buffer.size = sizeof payload;
    request.uncompressed_size = sizeof payload;
    hr = submit_and_wait(queue, status, 2, &request);
    check_hr(hr, GDKHOST_S_OK, "zlib -> BUFFER copy succeeded");
    check(memcmp(shadow + 128, payload, sizeof payload) == 0,
          "the zlib payload landed in the BUFFER region");

    /* Negative controls. */
    request.destination.u.buffer.offset = 240u; /* 240 + 64 > 256 */
    hr = submit_and_wait(queue, status, 3, &request);
    check_hr(hr, GDKHOST_E_INVALIDARG,
             "a region beyond the resource is E_INVALIDARG");
    request.destination.u.buffer.offset = 0u;
    request.destination.u.buffer.size = sizeof payload + 1u;
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_E_INVALIDARG,
             "a region larger than the decoded payload is E_INVALIDARG");
    request.destination.u.buffer.size = sizeof payload;
    request.destination.u.buffer.resource = shadow; /* not registered */
    hr = submit_and_wait(queue, status, 1, &request);
    check_hr(hr, GDKHOST_E_NOTIMPL,
             "an unregistered resource pointer is refused E_NOTIMPL");

    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "BUFFER resource unregistered");
    check(gdkhost_dstorage_gpu_resource_count() == 0u,
          "the registry is empty again");
}

/* ------------------------------------------------------------------ */
/* TEXTURE_REGION                                                     */
/* ------------------------------------------------------------------ */
static void test_texture_region(gdkhost_IDStorageFactoryX* factory,
                                gdkhost_IDStorageQueueX* queue,
                                gdkhost_IDStorageStatusArrayX* status)
{
    /* BC1: 4x4 blocks, 8 bytes per block.  64x16 texels -> 16x4 blocks ->
     * 128 bytes per row, 4 rows, 512 tight bytes.  Pitch 160 leaves a 32-byte
     * gap after every row, which a CopyTextureRegion must not touch. */
    enum { ROW_BYTES = 128, ROWS = 4, PITCH = 160, PLACED = PITCH * ROWS };
    uint8_t shadow[1024];
    uint8_t payload[ROW_BYTES * ROWS];
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_hresult hr;
    uint32_t row;

    printf("\n[DStorage GPU: TEXTURE_REGION destination]\n");
    fill_pattern(payload, sizeof payload, 0x31u);
    memset(shadow, 0xCC, sizeof shadow);
    check_hr(register_linear(shadow, sizeof shadow, &handle), GDKHOST_S_OK,
             "linear texture resource registered");

    memset(&request, 0, sizeof request);
    request.options.destination_type =
        GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, payload, sizeof payload);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION;
    request.destination.u.texture.resource = handle;
    request.destination.u.texture.offset = 64u;
    request.destination.u.texture.size = 0u;
    request.destination.u.texture.subresource.width = 64u;
    request.destination.u.texture.subresource.height = 16u;
    request.destination.u.texture.subresource.row_pitch = PITCH;
    request.destination.u.texture.subresource.bytes_per_block = 8u;
    request.destination.u.texture.subresource.block_width = 4u;
    request.destination.u.texture.subresource.block_height = 4u;
    request.destination.u.texture.subresource.mip_level = 2u;
    request.destination.u.texture.subresource.array_slice = 1u;
    request.name = "texture-region";
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_S_OK, "memory -> TEXTURE_REGION copy succeeded");
    for (row = 0u; row < ROWS; ++row) {
        char label[96];
        (void)snprintf(label, sizeof label, "texture row %lu is byte-exact",
                       (unsigned long)row);
        check(memcmp(shadow + 64u + (size_t)row * PITCH,
                     payload + (size_t)row * ROW_BYTES, ROW_BYTES) == 0, label);
    }
    {
        int padding_kept = 1;
        for (row = 0u; row < ROWS; ++row) {
            size_t offset = 64u + (size_t)row * PITCH + ROW_BYTES;
            size_t end = 64u + (size_t)row * PITCH + PITCH;
            size_t i;
            for (i = offset; i < end; ++i) {
                if (shadow[i] != 0xCCu) padding_kept = 0;
            }
        }
        check(padding_kept, "the row-pitch padding is never written");
    }
    check(shadow[64u + PLACED] == 0xCCu,
          "the byte after the placed subresource is untouched");

    /* Tight (unpitched) destination. */
    memset(shadow, 0xCC, sizeof shadow);
    request.destination.u.texture.offset = 0u;
    request.destination.u.texture.subresource.row_pitch = 0u;
    hr = submit_and_wait(queue, status, 1, &request);
    check_hr(hr, GDKHOST_S_OK, "a tight TEXTURE_REGION copy succeeded");
    check(memcmp(shadow, payload, sizeof payload) == 0,
          "the tight texture copy is byte-exact");

    /* A staging buffer smaller than one row must not corrupt the copy: the
     * uploader raises the slice to a whole row. */
    check_hr(factory->vtbl->SetStagingBufferSize(factory, 8u), GDKHOST_S_OK,
             "staging buffer size set to 8 bytes for a texture");
    memset(shadow, 0xCC, sizeof shadow);
    request.destination.u.texture.offset = 0u;
    request.destination.u.texture.subresource.row_pitch = PITCH;
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_S_OK,
             "a texture copy with a sub-row staging buffer succeeds");
    check(memcmp(shadow, payload, ROW_BYTES) == 0 &&
              memcmp(shadow + PITCH, payload + ROW_BYTES, ROW_BYTES) == 0,
          "the sub-row staging buffer did not corrupt the rows");
    check_hr(factory->vtbl->SetStagingBufferSize(factory, 0u), GDKHOST_S_OK,
             "staging buffer size restored after the texture test");

    /* A short size declaration is refused. */
    request.destination.u.texture.size = sizeof payload - 1u;
    hr = submit_and_wait(queue, status, 2, &request);
    check_hr(hr, GDKHOST_E_INVALIDARG,
             "a declared size below the footprint is E_INVALIDARG");

    /* A placement that does not fit. */
    request.destination.u.texture.size = 0u;
    request.destination.u.texture.offset = sizeof shadow - 8u;
    hr = submit_and_wait(queue, status, 3, &request);
    check_hr(hr, GDKHOST_E_INVALIDARG,
             "a placement beyond the resource is E_INVALIDARG");

    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "texture resource unregistered");
}

/* ------------------------------------------------------------------ */
/* MULTIPLE_SUBRESOURCES                                              */
/* ------------------------------------------------------------------ */
static void test_multiple_subresources(gdkhost_IDStorageQueueX* queue,
                                       gdkhost_IDStorageStatusArrayX* status)
{
    /* Two BC1 subresources: mip 0 is 32x8 (8x2 blocks, 64 bytes/row) and mip 1
     * is 16x4 (4x1 block, 32 bytes/row).  Both pitched by 16 bytes. */
    enum { MIP0_ROW = 64, MIP0_ROWS = 2, MIP0_PITCH = 80,
           MIP1_ROW = 32, MIP1_ROWS = 1, MIP1_PITCH = 48 };
    uint8_t shadow[512];
    uint8_t payload[MIP0_ROW * MIP0_ROWS + MIP1_ROW * MIP1_ROWS];
    gdkhost_dstorage_subresource subs[2];
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_hresult hr;

    printf("\n[DStorage GPU: MULTIPLE_SUBRESOURCES destination]\n");
    fill_pattern(payload, sizeof payload, 0x51u);
    memset(shadow, 0xDD, sizeof shadow);
    check_hr(register_linear(shadow, sizeof shadow, &handle), GDKHOST_S_OK,
             "multi-subresource texture resource registered");

    memset(subs, 0, sizeof subs);
    subs[0].width = 32u;
    subs[0].height = 8u;
    subs[0].row_pitch = MIP0_PITCH;
    subs[0].bytes_per_block = 8u;
    subs[0].block_width = 4u;
    subs[0].block_height = 4u;
    subs[0].mip_level = 0u;
    subs[1].width = 16u;
    subs[1].height = 4u;
    subs[1].row_pitch = MIP1_PITCH;
    subs[1].bytes_per_block = 8u;
    subs[1].block_width = 4u;
    subs[1].block_height = 4u;
    subs[1].mip_level = 1u;

    memset(&request, 0, sizeof request);
    request.options.destination_type =
        GDKHOST_DSTORAGE_DESTINATION_MULTIPLE_SUBRESOURCES;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, payload, sizeof payload);
    request.destination.type =
        GDKHOST_DSTORAGE_DESTINATION_MULTIPLE_SUBRESOURCES;
    request.destination.u.subresources.resource = handle;
    request.destination.u.subresources.offset = 16u;
    request.destination.u.subresources.subresources = subs;
    request.destination.u.subresources.subresource_count = 2u;
    request.name = "multi-subresource";
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_S_OK, "MULTIPLE_SUBRESOURCES copy succeeded");
    check(memcmp(shadow + 16u, payload, MIP0_ROW) == 0,
          "subresource 0 row 0 is byte-exact");
    check(memcmp(shadow + 16u + MIP0_PITCH, payload + MIP0_ROW, MIP0_ROW) == 0,
          "subresource 0 row 1 is byte-exact");
    check(memcmp(shadow + 16u + MIP0_PITCH * MIP0_ROWS,
                 payload + MIP0_ROW * MIP0_ROWS, MIP1_ROW) == 0,
          "subresource 1 is placed after subresource 0");
    check(shadow[16u + MIP0_ROW] == 0xDDu,
          "subresource 0 padding is untouched");
    check(shadow[16u + MIP0_PITCH * MIP0_ROWS + MIP1_ROW] == 0xDDu,
          "subresource 1 padding is untouched");

    /* The subresource array is copied at enqueue: mutating it between
     * EnqueueRequest and Submit must not change what the worker copies. */
    memset(shadow, 0xDD, sizeof shadow);
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    subs[0].width = 4u; /* would shrink the footprint if it were not copied */
    subs[0].height = 4u;
    subs[1].width = 4u;
    gdkhost_dstorage_queue_enqueue_status(queue, status, 1);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "the enqueued subresource request completed");
    hr = gdkhost_dstorage_status_hresult(status, 1);
    check_hr(hr, GDKHOST_S_OK,
             "the enqueued subresource array is owned by the queue");
    check(memcmp(shadow + 16u, payload, MIP0_ROW) == 0 &&
              memcmp(shadow + 16u + MIP0_PITCH, payload + MIP0_ROW,
                     MIP0_ROW) == 0,
          "the copied subresource array kept the original geometry");
    subs[0].width = 32u;
    subs[0].height = 8u;
    subs[1].width = 16u;

    /* Zero subresources is refused. */
    request.destination.u.subresources.subresource_count = 0u;
    hr = submit_and_wait(queue, status, 2, &request);
    check_hr(hr, GDKHOST_E_INVALIDARG,
             "zero subresources is E_INVALIDARG");
    request.destination.u.subresources.subresource_count = 2u;

    /* An impossible block size is refused. */
    subs[0].bytes_per_block = 0u;
    hr = submit_and_wait(queue, status, 3, &request);
    check_hr(hr, GDKHOST_E_INVALIDARG,
             "a zero bytes-per-block subresource is E_INVALIDARG");
    subs[0].bytes_per_block = 8u;

    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "multi-subresource texture unregistered");
}

/* ------------------------------------------------------------------ */
/* tiled destinations and the detile service                          */
/* ------------------------------------------------------------------ */
static void test_tiled(gdkhost_IDStorageQueueX* queue,
                       gdkhost_IDStorageStatusArrayX* status)
{
    enum { ROW_BYTES = 128, ROWS = 4, PITCH = 128 };
    uint8_t shadow[1024];
    uint8_t payload[ROW_BYTES * ROWS];
    uint8_t before[sizeof shadow];
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_detile_service service;
    gdkhost_hresult hr;
    uint32_t i;

    printf("\n[DStorage GPU: tiled destination + detile service]\n");
    fill_pattern(payload, sizeof payload, 0x71u);

    memset(&request, 0, sizeof request);
    request.options.destination_type =
        GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, payload, sizeof payload);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION;
    request.destination.u.texture.offset = 128u;
    request.destination.u.texture.subresource.width = 64u;
    request.destination.u.texture.subresource.height = 16u;
    request.destination.u.texture.subresource.row_pitch = PITCH;
    request.destination.u.texture.subresource.bytes_per_block = 8u;
    request.destination.u.texture.subresource.block_width = 4u;
    request.destination.u.texture.subresource.block_height = 4u;
    request.destination.u.texture.subresource.mip_level = 3u;
    request.destination.u.texture.subresource.array_slice = 2u;
    request.name = "tiled-region";

    /* 1. Tiled destination with no service: refused, nothing written. */
    memset(shadow, 0xAB, sizeof shadow);
    memcpy(before, shadow, sizeof shadow);
    check_hr(register_tiled(shadow, sizeof shadow, 0x1Eu, &handle), GDKHOST_S_OK,
             "tiled resource registered (SW_64K_D control mode)");
    request.destination.u.texture.resource = handle;
    g_last_log[0] = '\0';
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_E_NOTIMPL,
             "a tiled destination without a detile service is E_NOTIMPL");
    check(contains(g_last_log, "no detile service is registered"),
          "the refusal names the missing detile service");
    check(memcmp(shadow, before, sizeof shadow) == 0,
          "the tiled surface was not written as if it were linear");

    /* 2. With a service: the service is invoked with the real geometry. */
    memset(&service, 0, sizeof service);
    service.detile = fake_detile;
    check_hr(gdkhost_dstorage_set_detile_service(&service), GDKHOST_S_OK,
             "detile service registered");
    g_detile_calls = 0u;
    g_detile_result = GDKHOST_S_OK;
    memset(&g_detile_desc, 0, sizeof g_detile_desc);
    memset(shadow, 0xAB, sizeof shadow);
    hr = submit_and_wait(queue, status, 1, &request);
    check_hr(hr, GDKHOST_S_OK, "a tiled destination is written via the service");
    check(g_detile_calls == 1u, "the detile service ran exactly once");
    check(g_detile_desc.direction == GDKHOST_DETILE_TO_TILED,
          "the service is asked for the TO_TILED direction");
    check(g_detile_desc.tile_mode == 0x1Eu, "the swizzle mode is forwarded");
    check(g_detile_desc.bytes_per_block == 8u,
          "the block size is forwarded");
    check(g_detile_desc.width == 64u && g_detile_desc.height == 16u,
          "the subresource extent is forwarded");
    check(g_detile_desc.row_pitch == PITCH, "the linear pitch is forwarded");
    check(g_detile_desc.mip_level == 3u && g_detile_desc.array_slice == 2u,
          "the mip level and array slice are forwarded");
    check(g_detile_desc.destination_offset == 128u,
          "the destination offset is forwarded");
    check(g_detile_desc.struct_size == (uint32_t)sizeof(gdkhost_detile_desc),
          "the descriptor struct_size is filled in");
    check(g_detile_desc.version == 1u, "the descriptor version is 1");
    {
        int matched = 1;
        for (i = 0u; i < sizeof payload; ++i) {
            uint8_t want = (uint8_t)(payload[sizeof payload - 1u - i] ^ 0x5Au);
            if (shadow[128u + i] != want) matched = 0;
        }
        check(matched, "the service output landed at the destination offset");
    }
    check(shadow[128u + sizeof payload] == 0xABu,
          "the tiled write stayed inside the subresource");

    /* 3. A failing service propagates its HRESULT. */
    g_detile_result = GDKHOST_E_FAIL;
    hr = submit_and_wait(queue, status, 2, &request);
    check_hr(hr, GDKHOST_E_FAIL, "a failing detile service is reported");
    g_detile_result = GDKHOST_S_OK;

    /* 4. A tiled BUFFER destination has no footprint: refused. */
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.u.buffer.resource = handle;
    request.destination.u.buffer.offset = 0u;
    request.destination.u.buffer.size = sizeof payload;
    g_last_log[0] = '\0';
    hr = submit_and_wait(queue, status, 3, &request);
    check_hr(hr, GDKHOST_E_NOTIMPL,
             "a tiled BUFFER destination is E_NOTIMPL");
    check(contains(g_last_log, "no texture footprint"),
          "the tiled-buffer refusal says why");

    check_hr(gdkhost_dstorage_set_detile_service(NULL), GDKHOST_S_OK,
             "detile service cleared");
    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "tiled resource unregistered");
}

/* ------------------------------------------------------------------ */
/* TILES, BCPack and GDeflate                                         */
/* ------------------------------------------------------------------ */
static void test_refusals(gdkhost_IDStorageQueueX* queue,
                          gdkhost_IDStorageStatusArrayX* status)
{
    uint8_t shadow[32768];
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_hresult hr;

    printf("\n[DStorage GPU: TILES, BCPack, GDeflate]\n");
    memset(shadow, 0x5Au, sizeof shadow);
    check_hr(register_linear(shadow, sizeof shadow, &handle), GDKHOST_S_OK,
             "BCPack destination resource registered");

    /* DSTORAGE_REQUEST_DESTINATION_TILES is not modelled. */
    memset(&request, 0, sizeof request);
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_TILES;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, shadow, 16u);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_TILES;
    g_last_log[0] = '\0';
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_E_NOTIMPL,
             "DSTORAGE_REQUEST_DESTINATION_TILES is E_NOTIMPL");

    /* A real BCPack chunk into a texture region: verified layers, then the
     * named refusal.  1024x64 BC1 = 256x16 blocks = 32768 bytes, which is the
     * fixture's S=4096 at 8 bytes per block. */
    memset(&request, 0, sizeof request);
    request.options.destination_type =
        GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_BCPK;
    set_memory_source(&request, g_bcpack_fixture_a,
                      (uint32_t)sizeof g_bcpack_fixture_a);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION;
    request.destination.u.texture.resource = handle;
    request.destination.u.texture.offset = 0u;
    request.destination.u.texture.subresource.width = 1024u;
    request.destination.u.texture.subresource.height = 64u;
    request.destination.u.texture.subresource.row_pitch = 0u;
    request.destination.u.texture.subresource.bytes_per_block = 8u;
    request.destination.u.texture.subresource.block_width = 4u;
    request.destination.u.texture.subresource.block_height = 4u;
    request.uncompressed_size = 32768u;
    request.name = "bcpack-region";
    g_last_log[0] = '\0';
    hr = submit_and_wait(queue, status, 1, &request);
    check_hr(hr, GDKHOST_E_NOTIMPL,
             "a real BCPack chunk is refused E_NOTIMPL");
    check(contains(g_last_log, "successor_symbol_model"),
          "the BCPack refusal names successor_symbol_model");
    check(shadow[0] == 0x5Au, "the BCPack refusal wrote nothing");

    /* GDeflate stays fail-closed. */
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_GDEFLATE;
    g_last_log[0] = '\0';
    hr = submit_and_wait(queue, status, 2, &request);
    check_hr(hr, GDKHOST_E_NOTIMPL, "GDeflate is E_NOTIMPL");
    check(contains(g_last_log, "GDeflate"),
          "the GDeflate refusal names the codec");

    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "BCPack destination resource unregistered");
}

/* ------------------------------------------------------------------ */
/* completion semantics and stats versions                            */
/* ------------------------------------------------------------------ */
static void test_completion_and_stats(gdkhost_IDStorageFactoryX* factory,
                                      gdkhost_IDStorageQueueX* queue,
                                      gdkhost_IDStorageStatusArrayX* status)
{
    uint8_t shadow[64];
    uint8_t payload[16];
    uint8_t output[64];
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_dstorage_error_record record;
    gdkhost_dstorage_stats stats;
    gdkhost_hresult hr;

    printf("\n[DStorage GPU: completion semantics, stats versions]\n");
    fill_pattern(payload, sizeof payload, 0x91u);
    memset(shadow, 0, sizeof shadow);
    check_hr(register_linear(shadow, sizeof shadow, &handle), GDKHOST_S_OK,
             "resource registered for the completion test");

    /* A good request and a failing one, each with its own status slot. */
    memset(&request, 0, sizeof request);
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, payload, sizeof payload);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.u.buffer.resource = handle;
    request.destination.u.buffer.offset = 0u;
    request.destination.u.buffer.size = sizeof payload;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 0);
    request.destination.u.buffer.offset = 60u; /* 60 + 16 > 64 */
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 1);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "both GPU requests completed");
    check(gdkhost_dstorage_status_is_complete(status, 0) == 1u,
          "the successful GPU status slot is complete");
    check_hr(gdkhost_dstorage_status_hresult(status, 0), GDKHOST_S_OK,
             "the successful GPU status slot is S_OK");
    check(gdkhost_dstorage_status_is_complete(status, 1) == 1u,
          "the failing GPU status slot is complete");
    check_hr(gdkhost_dstorage_status_hresult(status, 1), GDKHOST_E_INVALIDARG,
             "the failing GPU status slot carries the HRESULT");
    check(WaitForSingleObject(gdkhost_dstorage_queue_error_event(queue), 0) ==
              WAIT_OBJECT_0,
          "the error event is signalled after a GPU failure");
    memset(&record, 0, sizeof record);
    gdkhost_dstorage_queue_retrieve_error(queue, &record);
    check(record.failure_count != 0u, "the error record counts the failure");
    check(record.first_failure == GDKHOST_E_INVALIDARG,
          "the error record keeps the first failure");
    check(memcmp(shadow, payload, sizeof payload) == 0,
          "the successful request still landed");

    /* CPU memory destinations are unchanged. */
    memset(output, 0, sizeof output);
    memset(&request, 0, sizeof request);
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    set_memory_source(&request, payload, sizeof payload);
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = sizeof output;
    hr = submit_and_wait(queue, status, 2, &request);
    check_hr(hr, GDKHOST_S_OK, "a CPU memory destination still works");
    check(memcmp(output, payload, sizeof payload) == 0,
          "the CPU memory copy is byte-exact");

    /* A version-1 stats caller is still accepted. */
    memset(&stats, 0, sizeof stats);
    stats.struct_size = (uint32_t)offsetof(gdkhost_dstorage_stats, bytes_staged);
    stats.version = 1u;
    check_hr(gdkhost_dstorage_get_stats(&stats), GDKHOST_S_OK,
             "a version-1 stats struct is accepted");
    check(stats.version == 2u, "the reported stats version is 2");
    check(stats.requests_submitted != 0u, "the version-1 fields are filled");
    memset(&stats, 0, sizeof stats);
    stats.struct_size = 8u;
    check_hr(gdkhost_dstorage_get_stats(&stats), GDKHOST_E_INVALIDARG,
             "an 8-byte stats struct is E_INVALIDARG");
    memset(&stats, 0, sizeof stats);
    stats.version = 3u;
    check_hr(gdkhost_dstorage_get_stats(&stats), GDKHOST_E_INVALIDARG,
             "an unknown stats version is E_INVALIDARG");

    (void)factory;
    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "completion-test resource unregistered");
}

/* ------------------------------------------------------------------ */
/* a file source into a GPU buffer                                    */
/* ------------------------------------------------------------------ */
static void test_file_source(gdkhost_IDStorageFactoryX* factory,
                             gdkhost_IDStorageQueueX* queue,
                             gdkhost_IDStorageStatusArrayX* status)
{
    uint8_t payload[64];
    uint8_t shadow[128];
    wchar_t path[MAX_PATH];
    gdkhost_IDStorageFileX* file = NULL;
    void* handle = NULL;
    gdkhost_dstorage_request request;
    gdkhost_hresult hr;

    printf("\n[DStorage GPU: file -> BUFFER]\n");
    fill_pattern(payload, sizeof payload, 0x13u);
    if (!make_temp_file(path, sizeof path / sizeof path[0], payload,
                        (DWORD)sizeof payload)) {
        check(0, "temporary file created");
        return;
    }
    check(1, "temporary file created");
    check_hr(gdkhost_dstorage_factory_open_file(
                 factory, path, &gdkhost_iid_IDStorageFile, (void**)&file),
             GDKHOST_S_OK, "source file opened");
    memset(shadow, 0, sizeof shadow);
    check_hr(register_linear(shadow, sizeof shadow, &handle), GDKHOST_S_OK,
             "file-source destination registered");

    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_FILE;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_FILE;
    request.source.u.file.source = file;
    request.source.u.file.offset = 8u;
    request.source.u.file.size = 32u;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.u.buffer.resource = handle;
    request.destination.u.buffer.offset = 64u;
    request.destination.u.buffer.size = 32u;
    request.name = "file-buffer";
    hr = submit_and_wait(queue, status, 0, &request);
    check_hr(hr, GDKHOST_S_OK, "file -> BUFFER copy succeeded");
    check(memcmp(shadow + 64, payload + 8, 32) == 0,
          "the file range landed in the BUFFER region");

    check_hr(gdkhost_dstorage_unregister_gpu_resource(handle), GDKHOST_S_OK,
             "file-source destination unregistered");
    if (file) gdkhost_dstorage_release(file);
    DeleteFileW(path);
}

int main(void)
{
    gdkhost_IDStorageFactoryX* factory = NULL;
    gdkhost_IDStorageQueueX* queue = NULL;
    gdkhost_IDStorageStatusArrayX* status = NULL;
    gdkhost_dstorage_queue_desc desc;

    setvbuf(stdout, NULL, _IONBF, 0);
    printf("gdk-host %s DStorage GPU destination test\n", gdkhost_version());
    gdkhost_set_log(capture_log);

    check_hr(gdkhost_dstorage_get_factory(&gdkhost_iid_IDStorageFactory,
                                          (void**)&factory),
             GDKHOST_S_OK, "factory acquired");
    if (!factory) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    check_hr(gdkhost_dstorage_factory_create_status_array(
                 factory, 8, "gpu-status", &gdkhost_iid_IDStorageStatusArray,
                 (void**)&status),
             GDKHOST_S_OK, "status array created");
    memset(&desc, 0, sizeof desc);
    desc.source_type = GDKHOST_DSTORAGE_SOURCE_FILE;
    desc.name = "gpu-queue";
    check_hr(gdkhost_dstorage_factory_create_queue(
                 factory, &desc, &gdkhost_iid_IDStorageQueue, (void**)&queue),
             GDKHOST_S_OK, "queue created");

    if (status && queue) {
        test_registry();
        test_buffer(factory, queue, status);
        test_texture_region(factory, queue, status);
        test_multiple_subresources(queue, status);
        test_tiled(queue, status);
        test_refusals(queue, status);
        test_file_source(factory, queue, status);
        test_completion_and_stats(factory, queue, status);
    }

    check(gdkhost_dstorage_gpu_resource_count() == 0u,
          "every registration was released");
    if (queue) {
        gdkhost_dstorage_queue_close(queue);
        gdkhost_dstorage_release(queue);
    }
    if (status) gdkhost_dstorage_release(status);
    gdkhost_dstorage_release(factory);

    printf("\n--- summary ---\n");
    printf("checks: %ld  failures: %ld\n", (long)g_checks, (long)g_failures);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
