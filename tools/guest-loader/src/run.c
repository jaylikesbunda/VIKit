/* run.c -- staged execution, exception capture and clean stops.
 *
 * Stages: mapped -> relocated -> TLS -> CRT start -> main/WinMain ->
 * XGameRuntimeInitialize -> package mount -> first D3D12 call -> first audio
 * call.  A boundary or unbound import stops the guest with longjmp; an
 * unhandled exception is recorded and the report is written before the
 * process terminates.  The guest stays on the loader's thread, so a stop
 * never needs to touch another thread's stack.
 */
#include "gl.h"

#include <tlhelp32.h>
#include <setjmp.h>
#include <string.h>

jmp_buf g_stop_jmp;
volatile LONG g_stop_ready;

#include <stdarg.h>

void gl_dbg(const char* fmt, ...)
{
    char buffer[512];
    va_list ap;
    DWORD written = 0;
    int n;
    if (!fmt) return;
    va_start(ap, fmt);
    n = vsnprintf(buffer, sizeof(buffer), fmt, ap);
    va_end(ap);
    if (n <= 0) return;
    if (n > (int)sizeof(buffer) - 2) n = (int)sizeof(buffer) - 2;
    buffer[n++] = '\n';
    WriteFile(GetStdHandle(STD_ERROR_HANDLE), buffer, (DWORD)n, &written, NULL);
}

static const char* const STAGE_NAMES[GL_STAGE_COUNT] = {
    "mapped", "relocated", "tls", "crt_start", "main_winmain",
    "xgame_runtime_initialize", "package_mount", "first_d3d12_call",
    "first_audio_call"
};

static PVOID g_veh;
static LPTOP_LEVEL_EXCEPTION_FILTER g_old_uef;
static volatile LONG g_handlers_installed;
static volatile LONG g_in_unhandled;

const char* gl_stage_name(int stage)
{
    if (stage < 0 || stage >= GL_STAGE_COUNT) return "none";
    return STAGE_NAMES[stage];
}

void gl_mark_stage(int stage, const char* evidence)
{
    if (stage < 0 || stage >= GL_STAGE_COUNT) return;
    if (!(g_gl.stage_mask & (1 << stage))) {
        g_gl.stage_mask |= (1 << stage);
        if (stage > g_gl.furthest_stage) g_gl.furthest_stage = stage;
        g_gl.stage_evidence[stage][0] = '\0';
        if (evidence) {
            strncpy(g_gl.stage_evidence[stage], evidence,
                    sizeof(g_gl.stage_evidence[stage]) - 1);
            g_gl.stage_evidence[stage][sizeof(g_gl.stage_evidence[stage]) - 1] = '\0';
        }
        g_gl.staged_evidence[stage] = g_gl.stage_evidence[stage];
        if (g_gl.opt.verbose) {
            fprintf(stderr, "stage %-26s %s\n", STAGE_NAMES[stage],
                    evidence ? evidence : "");
        }
        gl_trace_eventf("loader.stage", "name=%s evidence=%s",
                        STAGE_NAMES[stage], evidence ? evidence : "");
    }
}

int gl_exit_code_for_failure(void)
{
    switch (g_gl.fail_kind) {
    case GL_FAIL_BOUNDARY:  return GL_EXIT_BOUNDARY;
    case GL_FAIL_UNBOUND:   return GL_EXIT_UNBOUND;
    case GL_FAIL_ABI:       return GL_EXIT_UNBOUND;
    case GL_FAIL_EXCEPTION: return GL_EXIT_UNHANDLED;
    case GL_FAIL_GUARD:     return GL_EXIT_GUARD;
    case GL_FAIL_NONE:      return GL_EXIT_OK;
    default:                return GL_EXIT_LOAD;
    }
}

static int on_main_thread(void)
{
    return g_gl.main_thread_id == 0 || GetCurrentThreadId() == g_gl.main_thread_id;
}

/* A stop on a guest worker thread cannot longjmp into the main thread's
 * frame: write the report once and end the process with the stop's code. */
static void stop_from_worker(void)
{
    if (InterlockedExchange(&g_gl.stop_written, 1) == 0) {
        gl_add_note("the run stopped on a guest worker thread (thread %lu); the report was "
                    "written from that thread", (unsigned long)GetCurrentThreadId());
        gl_trace_eventf("loader.stop.worker", "thread=%lu exit=%d",
                        (unsigned long)GetCurrentThreadId(),
                        gl_exit_code_for_failure());
        gl_write_report();
        /* The trace worker thread dies with the process, so flush here. */
        gl_trace_flush();
        fflush(NULL);
        TerminateProcess(GetCurrentProcess(), (UINT)gl_exit_code_for_failure());
    }
    for (;;) Sleep(INFINITE);
}

/* A stop before gl_run_guest() installed the longjmp frame (for example an
 * unbound import called from a companion DLL's DllMain during binding).  The
 * guest stack does not exist yet, so write the report and end the process
 * with the same exit code the normal path would use. */
static void stop_without_frame(void)
{
    if (InterlockedExchange(&g_gl.stop_written, 1) == 0) {
        gl_add_note("the run stopped before the guest entry frame existed "
                    "(thread %lu); the report was written from the stop site",
                    (unsigned long)GetCurrentThreadId());
        gl_trace_eventf("loader.stop.early", "thread=%lu exit=%d",
                        (unsigned long)GetCurrentThreadId(),
                        gl_exit_code_for_failure());
        gl_write_report();
        gl_trace_flush();
        fflush(NULL);
    }
    TerminateProcess(GetCurrentProcess(), (UINT)gl_exit_code_for_failure());
    for (;;) Sleep(INFINITE);
}

void gl_record_failure(int kind, const char* module, const char* symbol,
                       const char* message, uint64_t caller_rva, uint64_t arg0)
{
    if (g_gl.opt.verbose) gl_dbg("stop: kind=%d %s!%s", kind,
                                 module ? module : "", symbol ? symbol : "");
    AcquireSRWLockExclusive(&g_gl.lock);
    if (g_gl.fail_kind != GL_FAIL_NONE && kind != GL_FAIL_NONE) {
        /* keep the first failure; a later one on another thread is noise */
        ReleaseSRWLockExclusive(&g_gl.lock);
        return;
    }
    ReleaseSRWLockExclusive(&g_gl.lock);
    /* Every refusal the loader makes (boundary, unbound, ABI gate, guard)
     * funnels through here: record it with the module/symbol/caller RVA that
     * triage needs, before the report is written. */
    gl_trace_eventf("loader.stop",
                    "kind=%s module=%s symbol=%s caller_rva=0x%llX arg0=0x%llX message=%s",
                    kind == GL_FAIL_BOUNDARY ? "boundary_reached" :
                    kind == GL_FAIL_UNBOUND ? "unbound_import" :
                    kind == GL_FAIL_ABI ? "abi_refused" :
                    kind == GL_FAIL_EXCEPTION ? "unhandled_exception" :
                    kind == GL_FAIL_GUARD ? "refused_by_guard" :
                    kind == GL_FAIL_TLS ? "tls_error" :
                    kind == GL_FAIL_RELOC ? "relocation_error" :
                    kind == GL_FAIL_LOAD ? "load_error" : "none",
                    module ? module : "", symbol ? symbol : "",
                    (unsigned long long)caller_rva, (unsigned long long)arg0,
                    message ? message : "");
    g_gl.fail_kind = kind;
    g_gl.fail_module[0] = '\0';
    g_gl.fail_symbol[0] = '\0';
    if (module) {
        strncpy(g_gl.fail_module, module, sizeof(g_gl.fail_module) - 1);
        g_gl.fail_module[sizeof(g_gl.fail_module) - 1] = '\0';
    }
    if (symbol) {
        strncpy(g_gl.fail_symbol, symbol, sizeof(g_gl.fail_symbol) - 1);
        g_gl.fail_symbol[sizeof(g_gl.fail_symbol) - 1] = '\0';
    }
    g_gl.fail_caller_rva = caller_rva;
    g_gl.fail_arg0 = arg0;
    if (message) {
        strncpy(g_gl.fail_message, message, sizeof(g_gl.fail_message) - 1);
        g_gl.fail_message[sizeof(g_gl.fail_message) - 1] = '\0';
    }
}

void gl_stop(int kind, const char* module, const char* symbol,
             const char* message, uint64_t caller_rva, uint64_t arg0)
{
    gl_record_failure(kind, module, symbol, message, caller_rva, arg0);
    if (!g_stop_ready) stop_without_frame();
    longjmp(g_stop_jmp, 1);
}

void gl_stub_stop_trampoline(gl_stub_data* data)
{
    (void)data;
    if (!g_stop_ready) stop_without_frame();
    if (!on_main_thread()) stop_from_worker();
    longjmp(g_stop_jmp, 1);
}

static void record_exception(EXCEPTION_POINTERS* ep, int chance)
{
    AcquireSRWLockExclusive(&g_gl.lock);
    if (g_gl.exception_count == g_gl.exception_cap) {
        int cap = g_gl.exception_cap ? g_gl.exception_cap * 2 : 8;
        gl_exception_rec* grown;
        if (cap > GL_MAX_EXCEPT) cap = GL_MAX_EXCEPT;
        if (cap <= g_gl.exception_cap) { ReleaseSRWLockExclusive(&g_gl.lock); return; }
        grown = (gl_exception_rec*)realloc(
            g_gl.exceptions, (size_t)cap * sizeof(gl_exception_rec));
        if (!grown) { ReleaseSRWLockExclusive(&g_gl.lock); return; }
        g_gl.exceptions = grown;
        g_gl.exception_cap = cap;
    }
    if (g_gl.exception_count < g_gl.exception_cap) {
        gl_exception_rec* rec = &g_gl.exceptions[g_gl.exception_count++];
        memset(rec, 0, sizeof(*rec));
        rec->code = ep && ep->ExceptionRecord ? ep->ExceptionRecord->ExceptionCode : 0;
        rec->chance = chance;
        rec->address_rva = (ep && ep->ExceptionRecord)
            ? gl_va_to_rva((uint64_t)(uintptr_t)ep->ExceptionRecord->ExceptionAddress)
            : 0xFFFFFFFFu;
        rec->handled_by_guest = 0;
    }
    ReleaseSRWLockExclusive(&g_gl.lock);
}

/* Hang snapshot: suspend every other thread, copy RIP and stack candidates
 * into static storage (no heap, no trace, no loader lock while anything is
 * suspended -- a suspended thread may own any of them), resume, then log each
 * thread with module+offset names.  Used when the title's watchdog fires so
 * a freeze can be told apart from a slow frame. */
#define GL_HS_MAX_THREADS 192
#define GL_HS_SLOTS 24
typedef struct { DWORD tid; DWORD ok; uint64_t rip, rsp; uint64_t cand[GL_HS_SLOTS]; uint32_t ncand; } gl_hs_thread;
static gl_hs_thread g_hs[GL_HS_MAX_THREADS];

static int gl_hs_code_addr(uint64_t v)
{
    MEMORY_BASIC_INFORMATION mbi;
    if (v < 0x10000ull || v > 0x7FFFFFFFFFFFull) return 0;
    if (VirtualQuery((LPCVOID)(uintptr_t)v, &mbi, sizeof mbi) != sizeof mbi) return 0;
    if (mbi.State != MEM_COMMIT) return 0;
    return (mbi.Protect & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE |
                           PAGE_EXECUTE_WRITECOPY)) != 0;
}

static void gl_hs_name(uint64_t v, char* out, size_t cap)
{
    uint32_t rva = gl_va_to_rva(v);
    HMODULE m = NULL;
    char path[MAX_PATH];
    const char* base;
    if (rva != 0xFFFFFFFFu) { snprintf(out, cap, "guest+0x%X", rva); return; }
    if (GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                           GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                           (LPCSTR)(uintptr_t)v, &m) && m &&
        GetModuleFileNameA(m, path, (DWORD)sizeof path)) {
        base = strrchr(path, 0x5C);
        base = base ? base + 1 : path;
        snprintf(out, cap, "%s+0x%llX", base, (unsigned long long)(v - (uint64_t)(uintptr_t)m));
        return;
    }
    snprintf(out, cap, "0x%llX", (unsigned long long)v);
}

static void gl_hang_snapshot(const char* why)
{
    static volatile LONG busy = 0;
    HANDLE snap, handles[GL_HS_MAX_THREADS];
    THREADENTRY32 te;
    DWORD self_tid = GetCurrentThreadId(), pid = GetCurrentProcessId();
    uint32_t n = 0, i, k;
    if (InterlockedCompareExchange(&busy, 1, 0) != 0) return;
    snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    if (snap == INVALID_HANDLE_VALUE) { busy = 0; return; }
    te.dwSize = sizeof te;
    if (Thread32First(snap, &te)) {
        do {
            HANDLE h;
            if (te.th32OwnerProcessID != pid || te.th32ThreadID == self_tid) continue;
            if (n >= GL_HS_MAX_THREADS) break;
            h = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION,
                           FALSE, te.th32ThreadID);
            if (!h) continue;
            if (SuspendThread(h) == (DWORD)-1) { CloseHandle(h); continue; }
            handles[n] = h;
            memset(&g_hs[n], 0, sizeof g_hs[n]);
            g_hs[n].tid = te.th32ThreadID;
            n++;
        } while (Thread32Next(snap, &te));
    }
    CloseHandle(snap);
    for (i = 0; i < n; i++) {
        CONTEXT ctx;
        memset(&ctx, 0, sizeof ctx);
        ctx.ContextFlags = CONTEXT_CONTROL | CONTEXT_INTEGER;
        if (!GetThreadContext(handles[i], &ctx)) continue;
        g_hs[i].ok = 1;
        g_hs[i].rip = ctx.Rip;
        g_hs[i].rsp = ctx.Rsp;
        for (k = 0; k < 512 && g_hs[i].ncand < GL_HS_SLOTS; k++) {
            uint64_t v;
            MEMORY_BASIC_INFORMATION mbi;
            uint64_t a = ctx.Rsp + (uint64_t)k * 8u;
            if ((k & 511u) == 0 &&
                (VirtualQuery((LPCVOID)(uintptr_t)a, &mbi, sizeof mbi) != sizeof mbi ||
                 mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS))))
                break;
            if (a + 8u > (uint64_t)(uintptr_t)mbi.BaseAddress + mbi.RegionSize) break;
            v = *(const uint64_t*)(uintptr_t)a;
            if (gl_hs_code_addr(v)) g_hs[i].cand[g_hs[i].ncand++] = v;
        }
    }
    for (i = 0; i < n; i++) { ResumeThread(handles[i]); CloseHandle(handles[i]); }
    gl_trace_eventf("hang.snapshot", "why=%s threads=%u", why, n);
    for (i = 0; i < n; i++) {
        char line[2048], nm[160];
        size_t at = 0;
        if (!g_hs[i].ok) continue;
        gl_hs_name(g_hs[i].rip, nm, sizeof nm);
        at += (size_t)snprintf(line + at, sizeof line - at, "tid=%lu rip=%s stack=",
                               (unsigned long)g_hs[i].tid, nm);
        for (k = 0; k < g_hs[i].ncand && at < sizeof line - 180; k++) {
            gl_hs_name(g_hs[i].cand[k], nm, sizeof nm);
            at += (size_t)snprintf(line + at, sizeof line - at, "%s%s", k ? "," : "", nm);
        }
        gl_trace_eventf("hang.thread", "%s", line);
    }
    busy = 0;
}

static LONG CALLBACK gl_veh(EXCEPTION_POINTERS* ep)
{
    if (ep && ep->ExceptionRecord) {
        DWORD ec = ep->ExceptionRecord->ExceptionCode;
        /* Skip expensive unwind + 5-line JSONL logging for benign caught C++ /
         * thread-name / OutputDebugString first-chance exceptions. */
        if (ec == 0xE06D7363u || ec == 0x406D1388u || ec == 0x40010006u) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        /* The title's frame watchdog (caller RVA 0x2215C35) trips a deliberate
         * crash helper at 0x23CF683 -- `mov dword ptr [0], imm32` (11 bytes)
         * then `add rsp,0x48; ret` -- when a frame exceeds its QPC budget.
         * A slow loading frame under emulation can trip it too: step over the
         * store so the helper returns, after a hang snapshot of every thread.
         * GL_WATCHDOG_SKIPS (default 2) bounds the skips, so a real freeze
         * still ends the run with three snapshots ~30 s apart.  Scoped to that
         * exact caller so other deliberate crashes still surface.
         * GL_KEEP_WATCHDOG=1 disables. */
        if (ec == 0xC0000005u && ep->ContextRecord &&
            ep->ExceptionRecord->NumberParameters >= 2 &&
            ep->ExceptionRecord->ExceptionInformation[0] == 1 &&
            ep->ExceptionRecord->ExceptionInformation[1] == 0) {
            uintptr_t ip = (uintptr_t)ep->ExceptionRecord->ExceptionAddress;
            const unsigned char* code = (const unsigned char*)ip;
            if (gl_va_to_rva((uint64_t)ip) != 0xFFFFFFFFu &&
                code[0] == 0xC7u && code[1] == 0x04u && code[2] == 0x25u &&
                code[3] == 0 && code[4] == 0 && code[5] == 0 && code[6] == 0 &&
                code[11] == 0x48u && code[12] == 0x83u && code[13] == 0xC4u &&
                !getenv("GL_KEEP_WATCHDOG")) {
                uint64_t ret = *(const uint64_t*)(uintptr_t)(ep->ContextRecord->Rsp + code[14]);
                if (gl_va_to_rva(ret) == 0x2215C35u) {
                    static volatile LONG wd_hits = 0;
                    LONG n = InterlockedIncrement(&wd_hits);
                    const char* lim_s = getenv("GL_WATCHDOG_SKIPS");
                    LONG lim = lim_s ? atol(lim_s) : 2L;
                    gl_hang_snapshot("watchdog");
                    gl_trace_eventf("veh.watchdog", "rva=0x%X caller=0x%X hit=%ld skip=%d",
                                    gl_va_to_rva((uint64_t)ip), gl_va_to_rva(ret), (long)n,
                                    n <= lim ? 1 : 0);
                    if (n <= lim) {
                        ep->ContextRecord->Rip += 11;
                        return EXCEPTION_CONTINUE_EXECUTION;
                    }
                }
            }
        }
        /* Recoverable RAGE 9 debug asserts (1-byte int3 0xCC in guest image
         * followed by non-padding recovery code).  Step over and log. */
        if (ep->ExceptionRecord->ExceptionCode == EXCEPTION_BREAKPOINT && ep->ContextRecord) {
            uintptr_t ip = (uintptr_t)ep->ExceptionRecord->ExceptionAddress;
            uint32_t brva = gl_va_to_rva((uint64_t)ip);
            if (brva != 0xFFFFFFFFu) {
                const unsigned char* code = (const unsigned char*)ip;
                if (code[0] == 0xCCu && code[1] != 0xCCu) {
                    static volatile LONG skips = 0;
                    LONG n = InterlockedIncrement(&skips);
                    /* 0x4FFD879 is a benign recoverable DirectStorage partial-chunk
                     * assert hit repeatedly during world streaming; allow unlimited
                     * skips for it and a generous cap (4096) for other asserts. */
                    LONG limit = (brva == 0x4FFD879u) ? 1000000L : 4096L;
                    if (n <= limit) {
                        if (n <= 16 || (n & (n - 1)) == 0) {
                            gl_trace_eventf("veh.int3.skip", "rva=0x%X hit=%ld r8=0x%llX r14=0x%llX",
                                            brva, (long)n,
                                            (unsigned long long)ep->ContextRecord->R8,
                                            (unsigned long long)ep->ContextRecord->R14);
                        }
                        ep->ContextRecord->Rip += 1;
                        return EXCEPTION_CONTINUE_EXECUTION;
                    }
                }
            }
        }
        /* A stack-overflow exception is handled on the exhausted stack, and a
         * nested fault inside the trace writer would deadlock the VEH; record
         * the code only, and let the UEF write the line. */
        if (ep->ExceptionRecord->ExceptionCode != 0xC00000FDu) {
            uintptr_t fault = (uintptr_t)ep->ExceptionRecord->ExceptionAddress;
            HMODULE fault_mod = NULL;
            char fault_path[MAX_PATH] = "";
            DWORD fault_off = 0;
            const char* access = "?";
            unsigned long long target = 0;
            gl_trace_eventf("crash.veh", "code=0x%08lX address=0x%llX rva=0x%X",
                            (unsigned long)ep->ExceptionRecord->ExceptionCode,
                            (unsigned long long)fault,
                            gl_va_to_rva((uint64_t)fault));
            if (GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                   GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                                   (LPCSTR)fault, &fault_mod) && fault_mod) {
                GetModuleFileNameA(fault_mod, fault_path, (DWORD)sizeof(fault_path));
                fault_off = (DWORD)(fault - (uintptr_t)fault_mod);
            }
            if (ep->ExceptionRecord->NumberParameters >= 2) {
                target = (unsigned long long)ep->ExceptionRecord->ExceptionInformation[1];
                access = ep->ExceptionRecord->ExceptionInformation[0] == 0 ? "read" :
                         ep->ExceptionRecord->ExceptionInformation[0] == 1 ? "write" :
                         ep->ExceptionRecord->ExceptionInformation[0] == 8 ? "exec" : "?";
            }
            gl_trace_eventf("crash.veh.module",
                            "module=%s offset=0x%lX access=%s target=0x%llX",
                            fault_path[0] ? fault_path : "<unknown>",
                            (unsigned long)fault_off, access, target);
            if (!fault_path[0] && ep->ExceptionRecord->ExceptionCode == 0xC0000005u) {
                /* Unnamed code: describe the region, and when it starts with a
                 * PE header name the image from its export directory. */
                MEMORY_BASIC_INFORMATION mbi;
                memset(&mbi, 0, sizeof mbi);
                if (VirtualQuery((LPCVOID)fault, &mbi, sizeof mbi) == sizeof mbi) {
                    const unsigned char* ab = (const unsigned char*)mbi.AllocationBase;
                    char pe_name[96] = "";
                    unsigned long img_size = 0;
                    char mapped[MAX_PATH] = "";
                    unsigned char code[32];
                    char hex[100];
                    int k2;
                    if (ab && ab[0] == 'M' && ab[1] == 'Z') {
                        uint32_t lfanew = *(const uint32_t*)(ab + 0x3C);
                        const unsigned char* nt = ab + lfanew;
                        if (lfanew < 0x1000 && nt[0] == 'P' && nt[1] == 'E') {
                            const unsigned char* opt = nt + 24;
                            uint32_t exp_rva = *(const uint32_t*)(opt + 112);
                            img_size = *(const uint32_t*)(opt + 56);
                            if (exp_rva && exp_rva < img_size) {
                                uint32_t name_rva = *(const uint32_t*)(ab + exp_rva + 12);
                                if (name_rva && name_rva < img_size)
                                    snprintf(pe_name, sizeof pe_name, "%s", (const char*)(ab + name_rva));
                            }
                        }
                    }
                    {
                        typedef DWORD (WINAPI* fn_gmfn)(HANDLE, LPVOID, LPSTR, DWORD);
                        HMODULE psapi = GetModuleHandleA("kernel32.dll");
                        fn_gmfn gmfn = psapi ? (fn_gmfn)(void*)GetProcAddress(psapi, "K32GetMappedFileNameA") : NULL;
                        if (gmfn) gmfn(GetCurrentProcess(), (LPVOID)fault, mapped, (DWORD)sizeof mapped);
                    }
                    memset(code, 0, sizeof code);
                    memcpy(code, (const void*)fault, sizeof code);
                    for (k2 = 0; k2 < 32; k2++) snprintf(hex + k2 * 3, 4, "%02X ", code[k2]);
                    gl_trace_eventf("crash.veh.region",
                                    "alloc_base=0x%llX region=0x%llX size=0x%llX protect=0x%lX type=%s "
                                    "pe_name=%s image_size=0x%lX fault_rva=0x%llX mapped=%s code=%s",
                                    (unsigned long long)(uintptr_t)ab,
                                    (unsigned long long)(uintptr_t)mbi.BaseAddress,
                                    (unsigned long long)mbi.RegionSize, (unsigned long)mbi.Protect,
                                    mbi.Type == MEM_IMAGE ? "image" : mbi.Type == MEM_MAPPED ? "mapped" :
                                    mbi.Type == MEM_PRIVATE ? "private" : "?",
                                    pe_name[0] ? pe_name : "-", img_size,
                                    (unsigned long long)(fault - (uintptr_t)ab),
                                    mapped[0] ? mapped : "-", hex);
                }
            }
            if (ep->ContextRecord) {
                CONTEXT* c = ep->ContextRecord;
                gl_trace_eventf("crash.veh.regs",
                                "rsp=0x%llX rcx=0x%llX rdx=0x%llX r8=0x%llX r9=0x%llX",
                                (unsigned long long)c->Rsp,
                                (unsigned long long)c->Rcx,
                                (unsigned long long)c->Rdx,
                                (unsigned long long)c->R8,
                                (unsigned long long)c->R9);
                {
                    /* Real unwound call chain (RtlVirtualUnwind), so a
                     * guest-internal fault names its callers, not a raw
                     * stack scan that lands on stale words. */
                    CONTEXT uctx = *c;
                    char uwbuf[1400];
                    size_t uu = 0;
                    int frame;
                    uwbuf[0] = 0;
                    for (frame = 0; frame < 16; frame++) {
                        uint64_t rip = (uint64_t)uctx.Rip;
                        uint32_t rva = gl_va_to_rva(rip);
                        PRUNTIME_FUNCTION rf;
                        DWORD64 image_base = 0;
                        if (uu < sizeof(uwbuf) - 1) {
                            char mname[MAX_PATH] = "";
                            HMODULE mh = NULL;
                            const char* mb = "ext";
                            unsigned long long moff = rva;
                            if (rva == 0xFFFFFFFFu &&
                                GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                                                   GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                                                   (LPCSTR)(uintptr_t)rip, &mh) && mh) {
                                GetModuleFileNameA(mh, mname, (DWORD)sizeof mname);
                                mb = strrchr(mname, '\\') ? strrchr(mname, '\\') + 1 : mname;
                                moff = rip - (uint64_t)(uintptr_t)mh;
                            }
                            uu += (size_t)snprintf(uwbuf + uu, sizeof(uwbuf) - uu,
                                                   "%sf%d=0x%llX(%s%s0x%llX)",
                                                   frame ? " " : "", frame,
                                                   (unsigned long long)rip,
                                                   rva == 0xFFFFFFFFu ? mb : "guest",
                                                   "+", moff);
                        }
                        if (rip == 0 || uu >= sizeof(uwbuf) - 1) break;
                        rf = RtlLookupFunctionEntry(rip, &image_base, NULL);
                        if (!rf) {
                            uint64_t* sp = (uint64_t*)(uintptr_t)uctx.Rsp;
                            if (!sp) break;
                            uctx.Rip = (DWORD64)*sp;
                            uctx.Rsp += sizeof(uint64_t);
                            continue;
                        }
                        {
                            PVOID handler_data = NULL;
                            DWORD64 est_frame = 0;
                            RtlVirtualUnwind(0, image_base, rip, rf, &uctx,
                                             &handler_data, &est_frame, NULL);
                        }
                    }
                    gl_trace_eventf("crash.veh.unwind", "%s", uwbuf);
                }
                {
                    uint64_t* sp = (uint64_t*)(uintptr_t)c->Rsp;
                    char stackbuf[1024];
                    size_t used = 0;
                    int k;
                    stackbuf[0] = 0;
                    for (k = 0; k < 24; k++) {
                        uint32_t srva = gl_va_to_rva(sp[k]);
                        used += (size_t)snprintf(stackbuf + used, sizeof(stackbuf) - used,
                                                 "%s%s[%d]=0x%llX(%s0x%X)", k ? " " : "",
                                                 "ret", k, (unsigned long long)sp[k],
                                                 srva == 0xFFFFFFFFu ? "ext:" : "guest+",
                                                 srva);
                        if (used >= sizeof(stackbuf)) break;
                    }
                    gl_trace_eventf("crash.veh.stack", "%s", stackbuf);
                }
            }
        }
        /* Flush before the faulting thread is resumed: a crash in the guest
         * must not lose the trace lines that explain it. */
        gl_trace_flush();
    }
    if (g_gl.opt.verbose && ep && ep->ExceptionRecord) {
        gl_dbg("exception: code=0x%08lX address=0x%llX rva=0x%X chance=1",
               (unsigned long)ep->ExceptionRecord->ExceptionCode,
               (unsigned long long)(uintptr_t)ep->ExceptionRecord->ExceptionAddress,
               gl_va_to_rva((uint64_t)(uintptr_t)ep->ExceptionRecord->ExceptionAddress));
        if (ep->ExceptionRecord->NumberParameters >= 2) {
            gl_dbg("  access=0x%llX at=0x%llX rip=0x%llX (rva 0x%X)",
                   (unsigned long long)ep->ExceptionRecord->ExceptionInformation[0],
                   (unsigned long long)ep->ExceptionRecord->ExceptionInformation[1],
                   (unsigned long long)(ep->ContextRecord ? ep->ContextRecord->Rip : 0),
                   ep->ContextRecord ? gl_va_to_rva(ep->ContextRecord->Rip) : 0xFFFFFFFFu);
        }
        if (ep->ContextRecord) {
            uint64_t* sp = (uint64_t*)(uintptr_t)ep->ContextRecord->Rsp;
            int k;
            for (k = 0; k < 6; k++) {
                gl_dbg("  stack[%d]=0x%llX (rva 0x%X)", k,
                       (unsigned long long)sp[k], gl_va_to_rva(sp[k]));
            }
            for (k = 0; k < 128; k++) {
                uint32_t rva = gl_va_to_rva(sp[k]);
                if (rva != 0xFFFFFFFFu) {
                    gl_dbg("  guest stack[%d]=0x%llX (rva 0x%X)",
                           k, (unsigned long long)sp[k], rva);
                }
            }
        }
    }
    record_exception(ep, 1);
    /* Never swallow: guest SEH / C++ handlers and the unhandled filter must
     * still see the exception. */
    return EXCEPTION_CONTINUE_SEARCH;
}

static LONG WINAPI gl_uef(EXCEPTION_POINTERS* ep)
{
    if (InterlockedExchange(&g_in_unhandled, 1) == 0) {
        uint32_t code = ep && ep->ExceptionRecord
                        ? ep->ExceptionRecord->ExceptionCode : 0;
        if (g_gl.opt.verbose) {
            gl_dbg("unhandled exception: code=0x%08lX address=0x%llX",
                   (unsigned long)code,
                   (unsigned long long)(uintptr_t)ep->ExceptionRecord->ExceptionAddress);
        }
        record_exception(ep, 2);
        g_gl.fail_kind = GL_FAIL_EXCEPTION;
        g_gl.fail_module[0] = '\0';
        g_gl.fail_symbol[0] = '\0';
        g_gl.fail_caller_rva = (ep && ep->ExceptionRecord)
            ? gl_va_to_rva((uint64_t)(uintptr_t)ep->ExceptionRecord->ExceptionAddress)
            : 0xFFFFFFFFu;
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "unhandled exception 0x%08lX at %s; the run stopped",
                 (unsigned long)code,
                 g_gl.fail_caller_rva == 0xFFFFFFFFu
                    ? "an address outside the guest image"
                    : "a guest RVA (see first_failure.caller_rva)");
        gl_trace_eventf("crash.uef", "code=0x%08lX rva=0x%X exit=%d",
                        (unsigned long)code,
                        (unsigned)g_gl.fail_caller_rva, GL_EXIT_UNHANDLED);
        gl_write_report();
        /* Last chance: TerminateProcess follows, so push every line to disk
         * now (the trace's own flush worker dies with the process). */
        gl_trace_flush();
        TerminateProcess(GetCurrentProcess(), GL_EXIT_UNHANDLED);
    }
    return EXCEPTION_EXECUTE_HANDLER;
}

LPTOP_LEVEL_EXCEPTION_FILTER WINAPI
gl_set_unhandled_filter_hook(LPTOP_LEVEL_EXCEPTION_FILTER filter)
{
    /* The guest CRT installs its own filter at startup; keep ours installed
     * and report the previous (loading) filter as the "old" value. */
    if (g_gl.opt.verbose) {
        gl_dbg("hook: guest SetUnhandledExceptionFilter(%p) ignored",
               (void*)filter);
    }
    return SetUnhandledExceptionFilter(gl_uef);
}

static void install_handlers(void)
{
    if (InterlockedExchange(&g_handlers_installed, 1) != 0) return;
    g_veh = AddVectoredExceptionHandler(1, gl_veh);
    g_old_uef = SetUnhandledExceptionFilter(gl_uef);
}

static void remove_handlers(void)
{
    if (InterlockedExchange(&g_handlers_installed, 0) == 0) return;
    if (g_veh) {
        RemoveVectoredExceptionHandler(g_veh);
        g_veh = NULL;
    }
    SetUnhandledExceptionFilter(g_old_uef);
}

/* Exit-family imports land here.  The guest CRT's `exit`/`ExitProcess` would
 * otherwise terminate the loader process before run.json is written.  We
 * record the code and return control to the loader; no guest destructor runs
 * after this point (documented). */
static void guest_exit(unsigned code)
{
    if (g_gl.opt.verbose) gl_dbg("exit hook: code=%u", code);
    g_gl.guest_returned = 1;
    g_gl.guest_exit_code = (int)code;
    if (!g_stop_ready) stop_without_frame();
    if (!on_main_thread()) {
        /* ExitProcess from a worker: the process ends; keep any recorded
         * failure, otherwise the guest exit code is the result. */
        if (InterlockedExchange(&g_gl.stop_written, 1) == 0) {
            gl_add_note("guest process exit requested on worker thread %lu (code %u)",
                        (unsigned long)GetCurrentThreadId(), code);
            gl_trace_eventf("loader.guest_exit.worker", "thread=%lu code=%u",
                            (unsigned long)GetCurrentThreadId(), code);
            gl_write_report();
            gl_trace_flush();
            fflush(NULL);
            TerminateProcess(GetCurrentProcess(), (UINT)gl_exit_code_for_failure());
        }
        for (;;) Sleep(INFINITE);
    }
    g_gl.fail_kind = GL_FAIL_NONE;
    longjmp(g_stop_jmp, 1);
}

void gl_guest_exit_thread(unsigned code)
{
    if (!on_main_thread()) ExitThread(code);
    guest_exit(code);
}

void gl_guest_exit_arg0(unsigned code) { guest_exit(code); }
void gl_guest_exit_arg1(void* handle, unsigned code) { (void)handle; guest_exit(code); }
void gl_guest_exit_void(void) { guest_exit(0); }

typedef int  (*gl_exe_entry)(void);
typedef BOOL (WINAPI *gl_dll_entry)(HINSTANCE, DWORD, LPVOID);

static int invoke_entry(void)
{
    void* entry = (void*)(uintptr_t)(g_gl.actual_base + g_gl.entry_rva);
    char evidence[320];
    int result;

    snprintf(evidence, sizeof(evidence),
             "entry point RVA 0x%X invoked (%s subsystem, %s)",
             g_gl.entry_rva,
             g_gl.subsystem == IMAGE_SUBSYSTEM_WINDOWS_GUI ? "Windows GUI" :
             g_gl.subsystem == IMAGE_SUBSYSTEM_WINDOWS_CUI ? "console" : "other",
             g_gl.is_dll ? "DLL" : "EXE");
    gl_mark_stage(GL_STAGE_CRT_START, evidence);
    g_gl.crt_started = 1;

    if (g_gl.is_dll) {
        result = ((gl_dll_entry)entry)((HINSTANCE)(uintptr_t)g_gl.actual_base,
                                       DLL_PROCESS_ATTACH, NULL) ? 0 : 1;
    } else {
        result = ((gl_exe_entry)entry)();
    }
    g_gl.guest_returned = 1;
    g_gl.guest_exit_code = result;
    return result;
}

/* Sampling profiler: every GL_SAMPLE_MS (default 50; 0 disables) suspend the
 * process's other threads one at a time, record (tid, RIP, first guest return
 * address on the stack), and every GL_SAMPLE_REPORT_S (default 15) s emit the
 * 40 hottest keys as `prof.top`.  Answers "what is the title doing or waiting
 * on" during a slow loading screen.  Only lock-free work while a thread is
 * suspended (no heap, no trace, no loader lock). */
#define GL_PROF_SLOTS 8192
#define GL_PROF_THREADS 512
/* key: (tid, rip-or-bucket, guest caller, waiting) */
typedef struct { DWORD tid; uint32_t hits; uint64_t rip, caller; uint32_t waiting; } gl_prof_slot;
typedef struct { DWORD tid; uint32_t busy, wait; } gl_prof_thr;
static gl_prof_slot g_prof[GL_PROF_SLOTS];
static gl_prof_thr g_prof_thr[GL_PROF_THREADS];
static uint32_t g_prof_samples;

static void gl_prof_add(DWORD tid, uint64_t rip, uint64_t caller, int waiting)
{
    uint64_t h = (rip * 0x9E3779B97F4A7C15ull) ^ (caller * 0xC2B2AE3D27D4EB4Full) ^ tid ^ (uint64_t)waiting;
    uint32_t i, k;
    for (k = 0; k < GL_PROF_THREADS; k++) {
        gl_prof_thr* t = &g_prof_thr[(tid / 4u + k) & (GL_PROF_THREADS - 1)];
        if (!t->tid) t->tid = tid;
        if (t->tid == tid) { if (waiting) t->wait++; else t->busy++; break; }
    }
    for (k = 0; k < 64; k++) {
        i = (uint32_t)((h + k) & (GL_PROF_SLOTS - 1));
        if (!g_prof[i].hits) {
            g_prof[i].tid = tid; g_prof[i].rip = rip; g_prof[i].caller = caller;
            g_prof[i].waiting = (uint32_t)waiting; g_prof[i].hits = 1;
            return;
        }
        if (g_prof[i].tid == tid && g_prof[i].rip == rip && g_prof[i].caller == caller &&
            g_prof[i].waiting == (uint32_t)waiting) {
            g_prof[i].hits++;
            return;
        }
    }
}

static void gl_prof_emit_top(int want_wait, uint32_t limit, const char* ev)
{
    uint32_t top[40], ntop = 0, i, j;
    if (limit > 40) limit = 40;
    for (i = 0; i < GL_PROF_SLOTS; i++) {
        if (!g_prof[i].hits || (int)g_prof[i].waiting != want_wait) continue;
        if (ntop < limit) top[ntop++] = i;
        else {
            uint32_t lo = 0;
            for (j = 1; j < ntop; j++) if (g_prof[top[j]].hits < g_prof[top[lo]].hits) lo = j;
            if (g_prof[i].hits > g_prof[top[lo]].hits) top[lo] = i;
        }
    }
    for (i = 0; i + 1 < ntop; i++)
        for (j = i + 1; j < ntop; j++)
            if (g_prof[top[j]].hits > g_prof[top[i]].hits) { uint32_t t = top[i]; top[i] = top[j]; top[j] = t; }
    for (i = 0; i < ntop; i++) {
        char a[160], b[160];
        gl_hs_name(g_prof[top[i]].rip, a, sizeof a);
        if (g_prof[top[i]].caller) gl_hs_name(g_prof[top[i]].caller, b, sizeof b);
        else snprintf(b, sizeof b, "-");
        gl_trace_eventf(ev, "#%u hits=%u tid=%lu at=%s guest_caller=%s",
                        i, g_prof[top[i]].hits, (unsigned long)g_prof[top[i]].tid, a, b);
    }
}

static void gl_prof_report(void)
{
    uint32_t i, j, idx[GL_PROF_THREADS], n = 0;
    gl_trace_eventf("prof.window", "samples=%u", g_prof_samples);
    /* threads by busy samples */
    for (i = 0; i < GL_PROF_THREADS; i++) if (g_prof_thr[i].tid && g_prof_thr[i].busy) idx[n++] = i;
    for (i = 0; i + 1 < n; i++)
        for (j = i + 1; j < n; j++)
            if (g_prof_thr[idx[j]].busy > g_prof_thr[idx[i]].busy) { uint32_t t = idx[i]; idx[i] = idx[j]; idx[j] = t; }
    for (i = 0; i < n && i < 16; i++) {
        gl_prof_thr* t = &g_prof_thr[idx[i]];
        gl_trace_eventf("prof.thread", "tid=%lu busy=%u wait=%u busy_pct=%u",
                        (unsigned long)t->tid, t->busy, t->wait,
                        (t->busy + t->wait) ? t->busy * 100u / (t->busy + t->wait) : 0u);
    }
    gl_prof_emit_top(0, 40, "prof.busy");
    gl_prof_emit_top(1, 16, "prof.wait");
    memset(g_prof, 0, sizeof g_prof);
    memset(g_prof_thr, 0, sizeof g_prof_thr);
    g_prof_samples = 0;
}

/* A thread blocked in the kernel sits on the instruction after a syscall
 * (0F 05) in ntdll/win32u. */
static int gl_prof_is_wait(uint64_t rip)
{
    const unsigned char* p = (const unsigned char*)(uintptr_t)(rip - 2u);
    MEMORY_BASIC_INFORMATION mbi;
    if (gl_va_to_rva(rip) != 0xFFFFFFFFu) return 0;
    if (VirtualQuery(p, &mbi, sizeof mbi) != sizeof mbi || mbi.State != MEM_COMMIT ||
        !(mbi.Protect & (PAGE_EXECUTE_READ | PAGE_EXECUTE | PAGE_EXECUTE_READWRITE)))
        return 0;
    return p[0] == 0x0F && p[1] == 0x05;
}

static DWORD WINAPI gl_prof_thread(LPVOID unused)
{
    const char* ms_s = getenv("GL_SAMPLE_MS");
    const char* rep_s = getenv("GL_SAMPLE_REPORT_S");
    DWORD ms = ms_s ? (DWORD)atol(ms_s) : 50u;
    DWORD rep = rep_s ? (DWORD)atol(rep_s) * 1000u : 15000u;
    DWORD self_tid = GetCurrentThreadId(), pid = GetCurrentProcessId(), last = GetTickCount();
    (void)unused;
    if (!ms) return 0;
    for (;;) {
        HANDLE snap;
        THREADENTRY32 te;
        Sleep(ms);
        snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if (snap == INVALID_HANDLE_VALUE) continue;
        te.dwSize = sizeof te;
        if (Thread32First(snap, &te)) {
            do {
                HANDLE h;
                CONTEXT ctx;
                uint64_t caller = 0;
                MEMORY_BASIC_INFORMATION mbi;
                if (te.th32OwnerProcessID != pid || te.th32ThreadID == self_tid) continue;
                h = OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, FALSE, te.th32ThreadID);
                if (!h) continue;
                if (SuspendThread(h) == (DWORD)-1) { CloseHandle(h); continue; }
                memset(&ctx, 0, sizeof ctx);
                ctx.ContextFlags = CONTEXT_CONTROL;
                if (GetThreadContext(h, &ctx) &&
                    VirtualQuery((LPCVOID)(uintptr_t)ctx.Rsp, &mbi, sizeof mbi) == sizeof mbi &&
                    mbi.State == MEM_COMMIT) {
                    uint64_t end = (uint64_t)(uintptr_t)mbi.BaseAddress + mbi.RegionSize;
                    uint64_t a;
                    uint32_t k;
                    if (gl_va_to_rva(ctx.Rip) == 0xFFFFFFFFu) {
                        for (k = 0, a = ctx.Rsp; k < 384 && a + 8u <= end; k++, a += 8u) {
                            uint64_t v = *(const uint64_t*)(uintptr_t)a;
                            if (gl_va_to_rva(v) != 0xFFFFFFFFu) { caller = v; break; }
                        }
                    }
                    ResumeThread(h);
                    {
                        int waiting = gl_prof_is_wait(ctx.Rip);
                        /* running guest code: bucket by 4 KiB so one hot routine
                         * collects its samples; host code keeps its exact RIP */
                        uint64_t key = ctx.Rip;
                        if (!waiting && gl_va_to_rva(key) != 0xFFFFFFFFu) key &= ~0xFFFull;
                        gl_prof_add(te.th32ThreadID, key, caller, waiting);
                    }
                } else {
                    ResumeThread(h);
                }
                CloseHandle(h);
            } while (Thread32Next(snap, &te));
        }
        CloseHandle(snap);
        g_prof_samples++;
        if (GetTickCount() - last >= rep) {
            gl_prof_report();
            last = GetTickCount();
        }
    }
}

/* The title's hang watchdog (thread at RVA 0x2215B91 loop) compares each
 * registered thread's heartbeat age against a limit and, at RVA 0x2215BDC
 * (`jae 0x2215C0C`, bytes 73 2E), enters a no-return crash path (log, the
 * handler at 0x23CF683, then an inline `mov [0],0; int3`).  Emulated world
 * loading can legitimately exceed the console limit, so the branch becomes
 * two NOPs: the monitor keeps running but never declares a hang.  Applied
 * only when the bytes match.  GL_KEEP_WATCHDOG=1 leaves it intact. */
static void gl_patch_watchdog(void)
{
    unsigned char* p;
    DWORD old;
    if (getenv("GL_KEEP_WATCHDOG") || !g_gl.actual_base) return;
    if (g_gl.size_of_image < 0x2215BDEu) return;
    p = (unsigned char*)(uintptr_t)(g_gl.actual_base + 0x2215BDCu);
    if (p[0] != 0x73 || p[1] != 0x2E) {
        gl_trace_eventf("loader.watchdog_patch", "skipped: bytes %02X %02X", p[0], p[1]);
        return;
    }
    if (!VirtualProtect(p, 2, PAGE_EXECUTE_READWRITE, &old)) return;
    p[0] = 0x90;
    p[1] = 0x90;
    VirtualProtect(p, 2, old, &old);
    FlushInstructionCache(GetCurrentProcess(), p, 2);
    gl_trace_eventf("loader.watchdog_patch", "applied at rva=0x2215BDC (jae -> nop nop)");
}

int gl_run_guest(void)
{
    g_gl.main_thread_id = GetCurrentThreadId();
    install_handlers();
    gl_patch_watchdog();
    {
        HANDLE pt = CreateThread(NULL, 0, gl_prof_thread, NULL, 0, NULL);
        if (pt) CloseHandle(pt);
    }
    /* Console timers tick at ~1 ms; Windows defaults to 15.6 ms, so every
     * short Sleep / timed wait in the title's loaders rounds up 15x.  Ask for
     * 1 ms and opt out of Windows 11 power-throttled timer resolution.
     * GL_DEFAULT_TIMER=1 skips this. */
    if (!getenv("GL_DEFAULT_TIMER")) {
        HMODULE wm = LoadLibraryA("winmm.dll");
        typedef UINT (WINAPI* fn_tbp)(UINT);
        typedef BOOL (WINAPI* fn_spi)(HANDLE, int, LPVOID, DWORD);
        fn_tbp tbp = wm ? (fn_tbp)(void*)GetProcAddress(wm, "timeBeginPeriod") : NULL;
        fn_spi spi = (fn_spi)(void*)GetProcAddress(GetModuleHandleA("kernel32.dll"),
                                                   "SetProcessInformation");
        UINT tr = tbp ? tbp(1) : 0xFFFFFFFFu;
        BOOL pr = FALSE;
        if (spi) {
            struct { ULONG Version, ControlMask, StateMask; } pt = { 1u, 0x4u, 0u };
            pr = spi(GetCurrentProcess(), 4 /* ProcessPowerThrottling */, &pt, sizeof pt);
        }
        gl_trace_eventf("loader.timer", "timeBeginPeriod(1)=%u ignore_timer_throttle=%d",
                        tr, pr ? 1 : 0);
    }
    if (g_gl.opt.verbose) gl_dbg("run: entering guest");
    gl_trace_eventf("guest.run", "thread=%lu base=0x%llX entry_rva=0x%X",
                    (unsigned long)g_gl.main_thread_id,
                    (unsigned long long)g_gl.actual_base, g_gl.entry_rva);
    g_stop_ready = 1;
    if (setjmp(g_stop_jmp) == 0) {
        gl_run_tls_callbacks();
        invoke_entry();
    } else {
        /* A boundary or an unbound import stopped the run.  The guest stack
         * is abandoned deliberately: nothing after this point returns to it. */
        if (g_gl.opt.verbose) {
            gl_dbg("run: returned from guest, fail_kind=%d guest_exit=%d",
                   g_gl.fail_kind, g_gl.guest_exit_code);
        }
    }
    g_stop_ready = 0;
    remove_handlers();
    gl_trace_eventf("guest.return", "fail_kind=%d guest_exit=%d",
                    g_gl.fail_kind, g_gl.guest_exit_code);
    return g_gl.fail_kind;
}
