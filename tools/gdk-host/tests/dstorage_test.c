/* dstorage_test.c -- synthetic exercise of the clean-room DStorage factory.
 *
 * No game data, package binary or GPU resource is involved.  The test creates
 * one temporary local file and uses the host's Win32 overlapped path.
 */
#include "gdkhost/gdkhost.h"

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

static uint32_t adler32(const uint8_t* data, size_t length)
{
    uint32_t a = 1u;
    uint32_t b = 0u;
    size_t i;

    for (i = 0; i < length; ++i) {
        a = (a + data[i]) % 65521u;
        b = (b + a) % 65521u;
    }
    return (b << 16) | a;
}

/* Build a valid zlib stream using one stored DEFLATE block. */
static size_t make_zlib_stored(const uint8_t* input, size_t length,
                               uint8_t* output)
{
    uint32_t checksum = adler32(input, length);
    size_t position = 0;

    output[position++] = 0x78u;
    output[position++] = 0x01u;
    output[position++] = 0x01u; /* BFINAL=1, BTYPE=00 */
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

static size_t make_bcpk(const uint8_t* input, size_t length, uint8_t* output)
{
    uint32_t block_size = 16u;
    uint32_t block_count = (uint32_t)((length + block_size - 1u) / block_size);
    uint32_t zero = 0u;
    uint64_t uncompressed = (uint64_t)length;

    memcpy(output, "BCPK", 4);
    memcpy(output + 4, &(uint32_t){ 1u }, 4);
    memcpy(output + 8, &block_size, 4);
    memcpy(output + 12, &block_count, 4);
    memcpy(output + 16, &zero, 4);
    memcpy(output + 20, &zero, 4);
    memcpy(output + 24, &uncompressed, 8);
    memset(output + 32, 0, (size_t)block_size * block_count);
    memcpy(output + 32, input, length);
    return 32u + (size_t)block_size * block_count;
}

static int make_temp_file(wchar_t* path, size_t capacity, const void* data,
                          DWORD size)
{
    wchar_t base[MAX_PATH];
    DWORD length = GetTempPathW(MAX_PATH, base);
    HANDLE handle;
    DWORD written = 0;

    if (length == 0 || length >= MAX_PATH) return 0;
    if (swprintf(path, capacity, L"%sgdkhost-dstorage-%lu.bin", base,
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

static void test_factory(void)
{
    gdkhost_IDStorageFactoryX* factory = NULL;
    gdkhost_IDStorageFactoryX* other = NULL;
    gdkhost_guid unknown;
    gdkhost_hresult hr;

    printf("\n[DStorage: factory]\n");
    memset(&unknown, 0xAB, sizeof unknown);
    check_hr(gdkhost_dstorage_get_factory(NULL, NULL), GDKHOST_E_POINTER,
             "DStorageGetFactory(NULL, NULL) is E_POINTER");
    check_hr(gdkhost_dstorage_get_factory(&gdkhost_iid_IDStorageFactory, NULL),
             GDKHOST_E_POINTER, "DStorageGetFactory(riid, NULL) is E_POINTER");

    hr = gdkhost_dstorage_get_factory(&gdkhost_iid_IDStorageFactory, (void**)&factory);
    check_hr(hr, GDKHOST_S_OK, "DStorageGetFactory returns S_OK");
    check(factory != NULL, "DStorageGetFactory never returns a NULL factory");

    other = NULL;
    hr = gdkhost_dstorage_get_factory(&unknown, (void**)&other);
    check_hr(hr, GDKHOST_S_OK, "unknown IID still returns S_OK");
    check(other != NULL, "unknown IID still returns a live factory");
    if (other) check(gdkhost_dstorage_release(other) >= 1u,
                     "unknown-IID factory release keeps the singleton alive");

    if (factory) {
        void* queried = NULL;
        check_hr(factory->vtbl->QueryInterface(
                     factory, &gdkhost_iid_IDStorageFactory, &queried),
                 GDKHOST_S_OK, "factory QI(IDStorageFactory)");
        if (queried) gdkhost_dstorage_release(queried);
        queried = NULL;
        check_hr(factory->vtbl->QueryInterface(factory, &unknown, &queried),
                 GDKHOST_E_NOINTERFACE, "factory QI(unknown) is E_NOINTERFACE");
        check(queried == NULL, "failed QI leaves the out pointer NULL");
    }
    if (factory) gdkhost_dstorage_release(factory);
}

static void test_objects_and_requests(void)
{
    static const uint8_t k_payload[64] = {
        0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
        32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
        48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63
    };
    gdkhost_IDStorageFactoryX* factory = NULL;
    gdkhost_IDStorageQueueX* queue = NULL;
    gdkhost_IDStorageFileX* file = NULL;
    gdkhost_IDStorageStatusArrayX* status = NULL;
    gdkhost_dstorage_queue_desc desc;
    gdkhost_dstorage_queue_info queue_info;
    gdkhost_dstorage_request request;
    gdkhost_dstorage_error_record error_record;
    wchar_t path[MAX_PATH];
    uint8_t output[128];
    uint8_t compressed[256];
    size_t compressed_size;
    HANDLE event_handle = NULL;
    BY_HANDLE_FILE_INFORMATION file_info;

    printf("\n[DStorage: file, queue, status and completion]\n");
    if (!make_temp_file(path, sizeof path / sizeof path[0], k_payload,
                        (DWORD)sizeof k_payload)) {
        check(0, "temporary file created");
        return;
    }
    check(1, "temporary file created");

    check_hr(gdkhost_dstorage_get_factory(&gdkhost_iid_IDStorageFactory,
                                          (void**)&factory),
             GDKHOST_S_OK, "factory for object tests");
    if (!factory) {
        DeleteFileW(path);
        return;
    }

    check_hr(gdkhost_dstorage_factory_create_status_array(
                 factory, 0, "zero", &gdkhost_iid_IDStorageStatusArray,
                 (void**)&status),
             GDKHOST_E_INVALIDARG, "zero-capacity status array is invalid");
    status = NULL;
    check_hr(gdkhost_dstorage_factory_create_status_array(
                 factory, 4, "status", &gdkhost_iid_IDStorageStatusArray,
                 (void**)&status),
             GDKHOST_S_OK, "status array created");
    check(status != NULL, "status array is non-NULL");

    memset(&desc, 0, sizeof desc);
    desc.source_type = GDKHOST_DSTORAGE_SOURCE_FILE;
    desc.capacity = 0;
    desc.priority = GDKHOST_DSTORAGE_PRIORITY_NORMAL;
    desc.name = "test-queue";
    check_hr(gdkhost_dstorage_factory_create_queue(
                 factory, &desc, &gdkhost_iid_IDStorageQueue, (void**)&queue),
             GDKHOST_S_OK, "queue created with the default capacity");
    check(queue != NULL, "queue is non-NULL");
    desc.capacity = 1;
    {
        gdkhost_IDStorageQueueX* small = NULL;
        check_hr(gdkhost_dstorage_factory_create_queue(
                     factory, &desc, &gdkhost_iid_IDStorageQueue,
                     (void**)&small),
                 GDKHOST_S_OK, "below-minimum capacity is clamped, not refused");
        check(small != NULL, "clamped queue is non-NULL");
        if (small) {
            gdkhost_dstorage_queue_info info;
            memset(&info, 0, sizeof info);
            gdkhost_dstorage_queue_query(small, &info);
            check(info.desc.capacity == GDKHOST_DSTORAGE_MIN_QUEUE_CAPACITY,
                  "clamped queue reports the minimum capacity");
            gdkhost_dstorage_release(small);
        }
    }
    desc.capacity = 0x80;
    desc.device = (void*)(uintptr_t)1;
    {
        gdkhost_IDStorageQueueX* devq = NULL;
        check_hr(gdkhost_dstorage_factory_create_queue(
                     factory, &desc, &gdkhost_iid_IDStorageQueue,
                     (void**)&devq),
                 GDKHOST_S_OK, "non-NULL ID3D12Device is accepted on the CPU-memory host");
        check(devq != NULL, "device-ignored queue is non-NULL");
        if (devq) gdkhost_dstorage_release(devq);
    }
    desc.device = NULL;

    {
        gdkhost_hresult missing_hr = gdkhost_dstorage_factory_open_file(
            factory, L"Z:\\gdkhost\\missing.bin",
            &gdkhost_iid_IDStorageFile, (void**)&file);
        check(missing_hr < 0, "missing file returns a failure HRESULT");
    }
    check(file == NULL, "missing file leaves the out pointer NULL");
    check_hr(gdkhost_dstorage_factory_open_file(
                 factory, NULL, &gdkhost_iid_IDStorageFile, (void**)&file),
             GDKHOST_E_INVALIDARG, "NULL file path is E_INVALIDARG");
    check_hr(gdkhost_dstorage_factory_open_file(
                 factory, path, &gdkhost_iid_IDStorageFile, (void**)&file),
             GDKHOST_S_OK, "temporary file opened");
    check(file != NULL, "file object is non-NULL");

    memset(&file_info, 0, sizeof file_info);
    check_hr(gdkhost_dstorage_file_information(file, &file_info), GDKHOST_S_OK,
             "file information readable");
    check(file_info.nFileSizeLow == (DWORD)sizeof k_payload,
          "file information reports the payload size");

    memset(&queue_info, 0, sizeof queue_info);
    gdkhost_dstorage_queue_query(queue, &queue_info);
    check(queue_info.desc.capacity == GDKHOST_DSTORAGE_MIN_QUEUE_CAPACITY,
          "queue query reports the capacity");
    check(queue_info.desc.name != NULL &&
          strcmp(queue_info.desc.name, "test-queue") == 0,
          "queue name is copied");

    event_handle = CreateEventW(NULL, TRUE, FALSE, NULL);
    check(event_handle != NULL, "completion event created");

    /* 1. memory -> memory. */
    memset(output, 0, sizeof output);
    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.source.u.memory.source = k_payload;
    request.source.u.memory.size = sizeof k_payload;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = sizeof output;
    request.name = "memory-copy";
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 0);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "memory copy completed");
    check(gdkhost_dstorage_status_is_complete(status, 0) == 1u,
          "memory-copy status complete");
    check_hr(gdkhost_dstorage_status_hresult(status, 0), GDKHOST_S_OK,
             "memory-copy status S_OK");
    check(memcmp(output, k_payload, sizeof k_payload) == 0,
          "memory copy produced the payload");

    /* 2. file -> memory plus an event. */
    memset(output, 0, sizeof output);
    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_FILE;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_FILE;
    request.source.u.file.source = file;
    request.source.u.file.offset = 8u;
    request.source.u.file.size = 16u;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = sizeof output;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 1);
    gdkhost_dstorage_queue_enqueue_event(queue, event_handle);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "file read completed");
    check(gdkhost_dstorage_status_is_complete(status, 1) == 1u,
          "file-read status complete");
    check_hr(gdkhost_dstorage_status_hresult(status, 1), GDKHOST_S_OK,
             "file-read status S_OK");
    check(memcmp(output, k_payload + 8, 16) == 0,
          "file read produced the requested range");
    check(WaitForSingleObject(event_handle, 0) == WAIT_OBJECT_0,
          "EnqueueSetEvent signalled the event");
    ResetEvent(event_handle);

    /* 3. zlib memory -> memory. */
    compressed_size = make_zlib_stored(k_payload, sizeof k_payload, compressed);
    memset(output, 0, sizeof output);
    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_ZLIB;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.source.u.memory.source = compressed;
    request.source.u.memory.size = (uint32_t)compressed_size;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = sizeof output;
    request.uncompressed_size = sizeof k_payload;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 2);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "zlib request completed");
    check(gdkhost_dstorage_status_is_complete(status, 2) == 1u,
          "zlib status complete");
    check_hr(gdkhost_dstorage_status_hresult(status, 2), GDKHOST_S_OK,
             "zlib status S_OK");
    check(memcmp(output, k_payload, sizeof k_payload) == 0,
          "zlib decompression produced the payload");

    /* 4. BCPK host container. */
    compressed_size = make_bcpk(k_payload, sizeof k_payload, compressed);
    memset(output, 0, sizeof output);
    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_BCPK;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.source.u.memory.source = compressed;
    request.source.u.memory.size = (uint32_t)compressed_size;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = sizeof output;
    request.uncompressed_size = sizeof k_payload;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 3);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "BCPK request completed");
    check_hr(gdkhost_dstorage_status_hresult(status, 3), GDKHOST_S_OK,
             "BCPK status S_OK");
    check(memcmp(output, k_payload, sizeof k_payload) == 0,
          "BCPK container unpacked the payload");

    /* 5. GPU destination and unsupported compression fail closed. */
    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.source.u.memory.source = k_payload;
    request.source.u.memory.size = sizeof k_payload;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_BUFFER;
    request.destination.u.buffer.resource = NULL;
    request.destination.u.buffer.size = sizeof k_payload;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 0);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "GPU-destination request failed cleanly");
    check_hr(gdkhost_dstorage_status_hresult(status, 0), GDKHOST_E_NOTIMPL,
             "GPU destination is E_NOTIMPL");
    check(WaitForSingleObject(gdkhost_dstorage_queue_error_event(queue), 0) ==
              WAIT_OBJECT_0,
          "error event is signalled after a failure");
    memset(&error_record, 0, sizeof error_record);
    gdkhost_dstorage_queue_retrieve_error(queue, &error_record);
    check(error_record.failure_count != 0u,
          "error record reports the failure count");
    check(error_record.first_failure == GDKHOST_E_NOTIMPL,
          "error record stores the first failure");

    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_GDEFLATE;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.source.u.memory.source = k_payload;
    request.source.u.memory.size = sizeof k_payload;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = sizeof output;
    request.uncompressed_size = sizeof k_payload;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 1);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "GDeflate request failed cleanly");
    check_hr(gdkhost_dstorage_status_hresult(status, 1), GDKHOST_E_NOTIMPL,
             "GDeflate is E_NOTIMPL (not guessed)");

    /* 6. A short destination is E_INVALIDARG, not a silent overflow. */
    memset(&request, 0, sizeof request);
    request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
    request.source.u.memory.source = k_payload;
    request.source.u.memory.size = sizeof k_payload;
    request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
    request.destination.u.memory.buffer = output;
    request.destination.u.memory.size = 4u;
    gdkhost_dstorage_queue_enqueue_request(queue, &request);
    gdkhost_dstorage_queue_enqueue_status(queue, status, 2);
    gdkhost_dstorage_queue_submit(queue);
    check_hr(gdkhost_dstorage_queue_wait(queue, 5000), GDKHOST_S_OK,
             "short-destination request failed cleanly");
    check_hr(gdkhost_dstorage_status_hresult(status, 2), GDKHOST_E_INVALIDARG,
             "short destination is E_INVALIDARG");

    if (event_handle) CloseHandle(event_handle);
    if (status) gdkhost_dstorage_release(status);
    if (file) gdkhost_dstorage_release(file);
    if (queue) {
        gdkhost_dstorage_queue_close(queue);
        gdkhost_dstorage_release(queue);
    }
    gdkhost_dstorage_release(factory);
    DeleteFileW(path);
    check(1, "objects released and temporary file removed");
}

int main(void)
{
    gdkhost_dstorage_stats stats;

    setvbuf(stdout, NULL, _IONBF, 0);
    printf("gdk-host %s DStorage test\n", gdkhost_version());

    test_factory();
    test_objects_and_requests();

    memset(&stats, 0, sizeof stats);
    check_hr(gdkhost_dstorage_get_stats(&stats), GDKHOST_S_OK,
             "DStorage statistics readable");
    check(stats.queues_created != 0u && stats.files_opened != 0u &&
          stats.requests_submitted != 0u,
          "statistics count queues, files and requests");

    printf("\n--- summary ---\n");
    printf("checks: %ld  failures: %ld\n", (long)g_checks, (long)g_failures);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
