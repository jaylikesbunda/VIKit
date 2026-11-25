/* tlshost.c -- per-thread implicit TLS for the mapped guest and companions.
 *
 * MSVC code reads implicit (static) TLS as
 *     mov rax, gs:[0x58]          ; TEB->ThreadLocalStoragePointer
 *     mov rax, [rax + _tls_index*8]
 * The OS loader allocates that per-thread array only for modules it loaded
 * itself, so a guest mapped by guest-loader has no slot.  A TlsAlloc index is
 * a different table (TEB->TlsSlots) and does not help.
 *
 * guest-loader.exe has its own static TLS slot (MinGW always emits a TLS
 * directory; the loader keeps no data in it -- MinGW uses emutls) and a
 * 256 KiB reservation in that slot's template (gl_tls_reserve below, aligned
 * to 64 bytes), so ntdll allocates a 256 KiB per-thread block for it on every
 * thread.  The guest is given that slot: the guest's AddressOfIndex receives
 * the loader's _tls_index, and on every thread the guest's TLS template is
 * copied to the start of the ntdll-owned block.  The block stays owned by
 * ntdll (it lives in ntdll's private loader heap), so it survives array
 * resizes for DLLs loaded later and is freed by ntdll at thread exit.
 *
 * Companion DLLs need their own _tls_index.  A PE module has exactly one
 * static TLS slot, so additional slots come from small carrier DLLs
 * (build\gl_tlscarrierN.dll) that the loader loads on demand.  Each carrier
 * has its own ntdll-owned slot and a 64 KiB template; a companion is assigned
 * one carrier slot and its template is copied there.  This keeps the
 * gs:[0x58] contract real for every mapped module and still lets ntdll grow
 * the array correctly when the guest loads a system DLL with TLS.  The pool is
 * bounded: a companion that needs a slot when the pool is exhausted is refused
 * with a named reason instead of running with broken TLS.
 *
 * New threads are covered by the loader's own TLS callback
 * (gl_tls_thread_event, registered in .CRT$XLY), which ntdll runs for every
 * thread of the process before its start routine.  Threads that already
 * exist when a slot is installed are patched through their TEB.
 * TLS callbacks receive DLL_THREAD_ATTACH / DLL_THREAD_DETACH per module.
 */
#include "gl.h"

#include <tlhelp32.h>

typedef LONG (NTAPI* fn_nt_query_thread)(HANDLE, int, PVOID, ULONG, PULONG);

typedef struct gl_thread_basic_info {
    LONG      exit_status;
    PVOID     teb;
    PVOID     client_pid;
    PVOID     client_tid;
    ULONG_PTR affinity;
    LONG      priority;
    LONG      base_priority;
} gl_thread_basic_info;

/* 256 KiB of the loader's own static TLS template, lent to the guest. */
#define GL_TLS_RESERVE 0x40000
__attribute__((section(".tls$GLB"), used, aligned(64)))
char gl_tls_reserve[GL_TLS_RESERVE];

/* Companion slots: one carrier DLL each, 64 KiB per thread per slot. */
#define GL_TLS_CARRIER_SLOTS 4
#define GL_TLS_CARRIER_BLOCK 0x10000
#define GL_TLS_MAX_SLOTS     (1 + GL_TLS_CARRIER_SLOTS)

typedef struct gl_tls_slot {
    uint32_t            index;
    uint8_t*            template_data;
    size_t              template_size;
    size_t              block_size;
    PIMAGE_TLS_CALLBACK* callbacks;
    int                 callback_count;
    uint64_t            module_base;
    int                 active;
    int                 is_companion;
    int                 carrier;       /* carrier number, -1 for the main slot */
} gl_tls_slot;

static gl_tls_slot g_slots[GL_TLS_MAX_SLOTS];
static int g_slot_count = 1;     /* slot 0 is reserved for the main guest */
static int g_carrier_next = 1;   /* carrier files are gl_tlscarrier1.dll ... */
static volatile LONG g_active;

static void** teb_tls_array(void* teb)
{
    return *(void***)((uint8_t*)teb + 0x58);
}

static int alignment_of(const void* p)
{
    uintptr_t a = (uintptr_t)p;
    int n = 1;
    while (n < 64 && a && (a % (uintptr_t)(n * 2)) == 0) n *= 2;
    return n;
}

size_t gl_tls_host_reserve(void)
{
    uint8_t* self = (uint8_t*)GetModuleHandleA(NULL);
    IMAGE_NT_HEADERS64* nt;
    IMAGE_DATA_DIRECTORY dir;
    IMAGE_TLS_DIRECTORY64* tls;
    if (!self) return 0;
    nt = (IMAGE_NT_HEADERS64*)(self + ((IMAGE_DOS_HEADER*)self)->e_lfanew);
    dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_TLS];
    if (!dir.VirtualAddress) return 0;
    tls = (IMAGE_TLS_DIRECTORY64*)(self + dir.VirtualAddress);
    return (size_t)(tls->EndAddressOfRawData - tls->StartAddressOfRawData) +
           (size_t)tls->SizeOfZeroFill;
}

int gl_tls_host_alignment(void)
{
    return alignment_of(gl_tls_reserve);
}

/* Initialise the ntdll-owned block of this thread with a slot template. */
static int patch_slot_array(void** array, gl_tls_slot* slot)
{
    uint8_t* block;
    if (!array || !slot || !slot->active) return 0;
    block = (uint8_t*)array[slot->index];
    if (!block) return 0;
    if (slot->block_size) {
        memset(block, 0, slot->block_size);
        if (slot->template_size)
            memcpy(block, slot->template_data, slot->template_size);
    }
    return 1;
}

static void run_slot_callbacks(gl_tls_slot* slot, DWORD reason)
{
    int i;
    if (!slot || !slot->active || !slot->callbacks) return;
    if (getenv("GL_TLS_NO_THREAD_CALLBACKS")) return;
    for (i = 0; i < slot->callback_count && slot->callbacks[i]; i++) {
        slot->callbacks[i]((PVOID)(uintptr_t)slot->module_base, reason, NULL);
    }
}

void gl_tls_thread_event(DWORD reason)
{
    int i;
    if (!InterlockedCompareExchange(&g_active, 0, 0)) return;
    if (reason == DLL_THREAD_ATTACH) {
        void** array = teb_tls_array(NtCurrentTeb());
        for (i = 0; i < g_slot_count; i++) {
            if (patch_slot_array(array, &g_slots[i]))
                run_slot_callbacks(&g_slots[i], DLL_THREAD_ATTACH);
        }
    } else if (reason == DLL_THREAD_DETACH) {
        for (i = 0; i < g_slot_count; i++)
            run_slot_callbacks(&g_slots[i], DLL_THREAD_DETACH);
    }
}

static void NTAPI gl_loader_tls_callback(PVOID module, DWORD reason, PVOID reserved)
{
    (void)module;
    (void)reserved;
    gl_tls_thread_event(reason);
}

/* Registered in the loader's own TLS callback array. */
__attribute__((section(".CRT$XLY"), used))
const PIMAGE_TLS_CALLBACK gl_loader_tls_callback_entry = gl_loader_tls_callback;

static int host_tls_index_for(HMODULE self, uint32_t* out, size_t* block)
{
    IMAGE_NT_HEADERS64* nt;
    IMAGE_DATA_DIRECTORY dir;
    IMAGE_TLS_DIRECTORY64* tls;
    if (!self) return 0;
    nt = (IMAGE_NT_HEADERS64*)((uint8_t*)self +
                               ((IMAGE_DOS_HEADER*)self)->e_lfanew);
    dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_TLS];
    if (!dir.VirtualAddress) return 0;
    tls = (IMAGE_TLS_DIRECTORY64*)((uint8_t*)self + dir.VirtualAddress);
    if (!tls->AddressOfIndex) return 0;
    *out = *(uint32_t*)(uintptr_t)tls->AddressOfIndex;
    *block = (size_t)(tls->EndAddressOfRawData - tls->StartAddressOfRawData) +
             (size_t)tls->SizeOfZeroFill;
    return 1;
}

static int host_tls_index(uint32_t* out, size_t* block)
{
    return host_tls_index_for(GetModuleHandleA(NULL), out, block);
}

static int patch_other_threads_for_slot(gl_tls_slot* slot)
{
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    fn_nt_query_thread query = ntdll
        ? (fn_nt_query_thread)(void*)GetProcAddress(ntdll, "NtQueryInformationThread") : NULL;
    HANDLE snap;
    THREADENTRY32 te;
    DWORD pid = GetCurrentProcessId();
    DWORD self = GetCurrentThreadId();
    int patched = 0;
    if (!query || !slot) return 0;
    snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    if (snap == INVALID_HANDLE_VALUE) return 0;
    te.dwSize = sizeof te;
    if (Thread32First(snap, &te)) {
        do {
            HANDLE h;
            gl_thread_basic_info info;
            if (te.th32OwnerProcessID != pid || te.th32ThreadID == self) continue;
            h = OpenThread(THREAD_QUERY_INFORMATION, FALSE, te.th32ThreadID);
            if (!h) continue;
            memset(&info, 0, sizeof info);
            if (query(h, 0 /* ThreadBasicInformation */, &info, sizeof info, NULL) == 0 &&
                info.teb) {
                void** array = teb_tls_array(info.teb);
                /* every thread of the process has the loader's static slot */
                if (array) patched += patch_slot_array(array, slot);
            }
            CloseHandle(h);
        } while (Thread32Next(snap, &te));
    }
    CloseHandle(snap);
    return patched;
}

int gl_tls_install(void* guest_tls_dir)
{
    IMAGE_TLS_DIRECTORY64* dir = (IMAGE_TLS_DIRECTORY64*)guest_tls_dir;
    gl_tls_slot* slot;
    uint32_t index;
    void** array;
    size_t raw = 0;

    if (!dir || getenv("GL_TLS_DISABLE_LENDING")) return 0;
    if (!host_tls_index(&index, &g_gl.tls_host_reserve)) {
        gl_add_note("implicit TLS: guest-loader.exe has no TLS slot to lend; "
                    "guest gs:[0x58] accesses will fault");
        return 0;
    }
    g_gl.tls_host_alignment = gl_tls_host_alignment();
    array = teb_tls_array(NtCurrentTeb());
    if (!array) return 0;

    if (dir->StartAddressOfRawData && dir->EndAddressOfRawData > dir->StartAddressOfRawData)
        raw = (size_t)(dir->EndAddressOfRawData - dir->StartAddressOfRawData);
    g_gl.tls_template_size = raw;
    g_gl.tls_block_size = raw + (size_t)dir->SizeOfZeroFill;
    if (raw) {
        g_gl.tls_template = (uint8_t*)malloc(raw);
        if (!g_gl.tls_template) return 0;
        memcpy(g_gl.tls_template, (void*)(uintptr_t)dir->StartAddressOfRawData, raw);
    }
    if (g_gl.tls_block_size > g_gl.tls_host_reserve) {
        gl_add_note("implicit TLS: guest needs %zu bytes, the lent slot has %zu",
                    g_gl.tls_block_size, g_gl.tls_host_reserve);
        return 0;
    }
    g_gl.tls_host_index = index;

    slot = &g_slots[0];
    memset(slot, 0, sizeof *slot);
    slot->index = index;
    slot->template_data = g_gl.tls_template;
    slot->template_size = raw;
    slot->block_size = g_gl.tls_block_size;
    slot->module_base = g_gl.actual_base;
    slot->is_companion = 0;
    slot->carrier = -1;
    if (dir->AddressOfCallBacks) {
        uint64_t cb_rva = dir->AddressOfCallBacks - g_gl.actual_base;
        if (cb_rva + sizeof(uint64_t) <= g_gl.size_of_image) {
            slot->callbacks = (PIMAGE_TLS_CALLBACK*)((uint8_t*)(uintptr_t)
                                                     g_gl.actual_base + cb_rva);
            while (slot->callbacks[slot->callback_count] &&
                   slot->callback_count < 64)
                slot->callback_count++;
        }
    }
    slot->active = 1;
    /* slot 0 is reserved for the main guest and already counted. */

    if (dir->AddressOfIndex) {
        *(uint32_t*)(uintptr_t)dir->AddressOfIndex = index;
    }
    if (!patch_slot_array(array, slot)) return 0;
    InterlockedExchange(&g_active, 1);
    g_gl.tls_threads_patched = patch_other_threads_for_slot(slot);
    g_gl.tls_hijacked = 1;
    return 1;
}

/* ---- companion slots ------------------------------------------------- */

static int load_carrier(int n, HMODULE* out)
{
    char exe[MAX_PATH];
    char path[MAX_PATH * 2];
    char* slash;
    DWORD len;
    HMODULE h;

    len = GetModuleFileNameA(NULL, exe, (DWORD)sizeof exe);
    if (len == 0 || len >= sizeof exe) return 0;
    slash = strrchr(exe, '\\');
    if (!slash) slash = strrchr(exe, '/');
    if (!slash) return 0;
    *slash = '\0';
    _snprintf(path, sizeof(path) - 1, "%s\\gl_tlscarrier%d.dll", exe, n);
    path[sizeof(path) - 1] = '\0';
    if (gl_path_in_package(path)) {
        gl_add_note("implicit TLS: carrier %s refused (package tree)", path);
        return 0;
    }
    h = LoadLibraryExA(path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                                      LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!h) h = LoadLibraryA(path);
    if (!h) {
        gl_add_note("implicit TLS: carrier %s not loadable (error %lu); "
                    "companion TLS is refused", path, (unsigned long)GetLastError());
        return 0;
    }
    *out = h;
    return 1;
}

int gl_tls_companion_slot(gl_companion* c)
{
    IMAGE_NT_HEADERS64* nt;
    IMAGE_DATA_DIRECTORY dir;
    IMAGE_TLS_DIRECTORY64* tls;
    HMODULE carrier = NULL;
    gl_tls_slot* slot;
    uint32_t index;
    size_t carrier_block = 0;
    size_t raw = 0, total = 0;
    int n;

    if (!c || !c->file || !c->base) return 0;
    if (g_slot_count >= GL_TLS_MAX_SLOTS) {
        gl_add_note("implicit TLS: companion slot pool exhausted (%d); %s refused",
                    GL_TLS_CARRIER_SLOTS, c->name);
        return 0;
    }
    nt = (IMAGE_NT_HEADERS64*)
        (c->file + ((IMAGE_DOS_HEADER*)c->file)->e_lfanew);
    dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_TLS];
    if (!dir.VirtualAddress || !dir.Size) return 0;
    tls = (IMAGE_TLS_DIRECTORY64*)((uint8_t*)(uintptr_t)c->base + dir.VirtualAddress);
    if (tls->StartAddressOfRawData && tls->EndAddressOfRawData >
        tls->StartAddressOfRawData)
        raw = (size_t)(tls->EndAddressOfRawData - tls->StartAddressOfRawData);
    total = raw + (size_t)tls->SizeOfZeroFill;

    n = g_carrier_next++;
    if (n > GL_TLS_CARRIER_SLOTS) {
        gl_add_note("implicit TLS: carrier pool exhausted (%d); %s refused",
                    GL_TLS_CARRIER_SLOTS, c->name);
        return 0;
    }
    if (!load_carrier(n, &carrier)) return 0;
    if (!host_tls_index_for(carrier, &index, &carrier_block)) {
        gl_add_note("implicit TLS: carrier %d has no TLS directory", n);
        return 0;
    }
    if (total > carrier_block) {
        gl_add_note("implicit TLS: companion %s needs %zu bytes, a carrier slot "
                    "has %zu; refused", c->name, total, carrier_block);
        return 0;
    }

    slot = &g_slots[g_slot_count];
    memset(slot, 0, sizeof *slot);
    slot->index = index;
    slot->template_size = raw;
    slot->block_size = total;
    slot->module_base = c->base;
    slot->is_companion = 1;
    slot->carrier = n;
    if (raw) {
        slot->template_data = (uint8_t*)malloc(raw);
        if (!slot->template_data) return 0;
        memcpy(slot->template_data,
               (uint8_t*)(uintptr_t)tls->StartAddressOfRawData, raw);
    }
    if (tls->AddressOfCallBacks) {
        uint64_t cb_rva = tls->AddressOfCallBacks - c->base;
        if (cb_rva + sizeof(uint64_t) <= c->size_of_image) {
            slot->callbacks = (PIMAGE_TLS_CALLBACK*)((uint8_t*)(uintptr_t)
                                                     c->base + cb_rva);
            while (slot->callbacks[slot->callback_count] &&
                   slot->callback_count < 64)
                slot->callback_count++;
        }
    }
    slot->active = 1;
    g_slot_count++;
    if (tls->AddressOfIndex) {
        *(uint32_t*)(uintptr_t)tls->AddressOfIndex = index;
    }
    {
        void** array = teb_tls_array(NtCurrentTeb());
        if (!patch_slot_array(array, slot)) {
            g_slot_count--;
            return 0;
        }
        patch_other_threads_for_slot(slot);
    }
    InterlockedExchange(&g_active, 1);
    c->tls_index = index;
    c->tls_data_size = (int)total;
    c->tls_slot = slot - g_slots;
    c->tls_callback_count = slot->callback_count;
    return 1;
}

int gl_tls_companion_callbacks(gl_companion* c, DWORD reason)
{
    gl_tls_slot* slot;
    int i, ran = 0;
    if (!c || c->tls_slot < 0 || c->tls_slot >= g_slot_count) return 0;
    slot = &g_slots[c->tls_slot];
    if (!slot->callbacks) return 0;
    for (i = 0; i < slot->callback_count && slot->callbacks[i]; i++) {
        slot->callbacks[i]((PVOID)(uintptr_t)c->base, reason, NULL);
        ran++;
    }
    if (reason == DLL_PROCESS_ATTACH) c->tls_callbacks_run = ran;
    return ran;
}
