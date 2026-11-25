/* gl.h -- guest-loader shared definitions.
 *
 * guest-loader maps one PE32+ image itself, resolves its imports against
 * (a) gdk-host, (b) a boundary trap, or (c) an unbound-import trap, and runs
 * it to its first initialisation failure.  It is not a retail-binary shim:
 * it refuses the package tree and only self-compiled fixtures are exercised.
 */
#ifndef GL_H
#define GL_H

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif

#include <windows.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <setjmp.h>

#define GL_TOOL_NAME    "guest-loader"
#define GL_TOOL_VERSION "1.0.0"
#define GL_SCHEMA       "guest-loader/run/1"

/* ---- stages, in report order ---------------------------------------- */
enum {
    GL_STAGE_MAPPED = 0,
    GL_STAGE_RELOCATED,
    GL_STAGE_TLS,
    GL_STAGE_CRT_START,
    GL_STAGE_MAIN,
    GL_STAGE_XGAME_INIT,
    GL_STAGE_PACKAGE_MOUNT,
    GL_STAGE_D3D12,
    GL_STAGE_AUDIO,
    GL_STAGE_COUNT
};

/* ---- import binding kinds ------------------------------------------- */
enum {
    GL_BIND_NONE = 0,
    GL_BIND_HOST_NATIVE = 1,
    GL_BIND_HOSTED = 2,
    GL_BIND_BOUNDARY = 3,
    GL_BIND_TRAP = 4,
    GL_BIND_FIXTURE = 5,
    GL_BIND_EXIT = 6,
    GL_BIND_LOADER_HOOK = 7,
    GL_BIND_REFUSAL = 8,        /* gdk-host refusal stub (documented HRESULT) */
    GL_BIND_DATA = 9,           /* data import bound to a gdk-host object */
    GL_BIND_COMPANION = 10,     /* export of a companion DLL mapped by us */
    GL_BIND_ABI_REFUSED = 11    /* ABI gate: hosted entry is not proven exact */
};

/* gl_hosted_entry.kind (tools/gen_tables.py) */
enum {
    GL_HOSTED_FUNCTION = 0,
    GL_HOSTED_DATA = 1,
    GL_HOSTED_REFUSAL = 2,
    GL_HOSTED_RESOLVER = 3
};

/* gl_stub_data.reason for boundary stubs */
enum {
    GL_REASON_POLICY = 0,       /* identity/Store/save/token/ERA boundary */
    GL_REASON_DENY_MODULE = 1,  /* --deny-module */
    GL_REASON_DENY_NETWORK = 2  /* --deny-network */
};

/* ---- first-failure kinds -------------------------------------------- */
enum {
    GL_FAIL_NONE = 0,
    GL_FAIL_BOUNDARY = 1,
    GL_FAIL_UNBOUND = 2,
    GL_FAIL_EXCEPTION = 3,
    GL_FAIL_LOAD = 4,
    GL_FAIL_RELOC = 5,
    GL_FAIL_TLS = 6,
    GL_FAIL_GUARD = 7,
    GL_FAIL_ABI = 8
};

/* ---- exit codes ------------------------------------------------------ */
#define GL_EXIT_OK          0
#define GL_EXIT_USAGE       2
#define GL_EXIT_UNREADABLE  3
#define GL_EXIT_BOUNDARY    10
#define GL_EXIT_UNBOUND     11
#define GL_EXIT_UNHANDLED   12
#define GL_EXIT_LOAD        13
#define GL_EXIT_GUARD       14
#define GL_EXIT_INTERNAL    15

#define GL_MAX_IMPORTS  4096
#define GL_SYMBOL_CAP    512
#define GL_MAX_CALLS    4096
#define GL_MAX_EXCEPT     64
#define GL_MAX_SECTIONS   64
#define GL_MAX_MODULES    16
#define GL_MAX_SEARCH      8
#define GL_MAX_DRIVES      8

typedef struct gl_import_rec {
    char     module[96];
    char     symbol[GL_SYMBOL_CAP];        /* "#<n>" for an ordinal import */
    char     image[64];          /* image that owns the import (guest or companion) */
    char     abi[16];            /* "exact", "source", ... when the entry is hosted */
    int      ordinal;            /* -1 when imported by name */
    int      kind;               /* 0 normal, 1 delay */
    int      binding;            /* GL_BIND_* */
    int      resolved;           /* a target was found */
    int      forwarded;          /* export was a forwarder */
    int      stage;              /* stage this import advances, or -1 */
    uint32_t iat_rva;
    uint64_t iat_va;
    char     api[96];
    char     forward_chain[256];
    char     note[192];
    void*    target;
    void*    stub;               /* gl_stub_data* (call counter), or NULL */
} gl_import_rec;

typedef struct gl_call_rec {
    char     module[96];
    char     symbol[GL_SYMBOL_CAP];
    int      binding;
    int      stage;              /* stage marked, or -1 */
    uint64_t caller_rva;
    uint64_t args[6];
    int      nargs;
} gl_call_rec;

typedef struct gl_exception_rec {
    uint32_t code;
    int      chance;             /* 1 first chance, 2 unhandled */
    uint64_t address_rva;
    int      handled_by_guest;   /* heuristic; 0/1 */
} gl_exception_rec;

typedef struct gl_section_rec {
    char     name[9];
    uint32_t rva;
    uint32_t virtual_size;
    uint32_t raw_size;
    uint32_t characteristics;
    uint32_t protection;
    int      executable;
    int      writable;
    int      readable;
} gl_section_rec;

typedef struct gl_options {
    const char* target;
    const char* content_root;
    const char* report_dir;
    const char* proxy_path;
    uint64_t    force_base;      /* 0 = preferred image base */
    int         verbose;
    int         bind_count;
    struct { const char* module; const char* dll; } binds[16];
    int         deny_network;
    int         deny_count;
    const char* deny[32];
    int         allow_source_abi;   /* only honoured for self-compiled fixtures */
    int         companion_dlls;     /* default 1: map DLLs beside the guest */
    int         search_path_count;
    const char* search_paths[GL_MAX_SEARCH];
    int         drive_count;        /* --map-drive letter=dir, default none */
    struct { char letter; const char* dir; } drives[GL_MAX_DRIVES];
    /* Instrumentation forwarded to the proxy through the environment before
     * the proxy DLL is loaded (see apply_forward_env in main.c). */
    int         dred;               /* --dred: PXB_ENABLE_DRED=1 */
    const char* trace_path;         /* --trace <path>: RUNTIME_TRACE_PATH */
    const char* pso_dump_dir;       /* --pso-dump-dir <dir>: DEVICEX_DUMP_DIR/PSOX_DUMP_DIR */
} gl_options;

/* One companion DLL mapped by the loader (see pe.c/bind.c). */
typedef struct gl_companion {
    char     name[MAX_PATH];       /* basename, as imported */
    char     path[MAX_PATH];       /* absolute path */
    uint8_t* file;                 /* raw file bytes (owned) */
    size_t   file_size;
    uint64_t preferred_base;
    uint64_t base;
    uint32_t size_of_image;
    uint32_t entry_rva;
    int      is_dll;
    int      mapped;
    int      rebased;
    int      reloc_count;
    int      reloc_blocks;
    int      import_count;
    int      delay_descriptor_count;
    int      delay_import_count;
    int      tls_present;
    uint32_t tls_index;
    int      tls_data_size;
    int      tls_callback_count;
    int      tls_callbacks_run;
    int      tls_slot;             /* carrier slot, -1 when none */
    int      pdata_count;
    int      pdata_registered;
    int      dllmain_called;
    int      dllmain_ok;
    char     refused[192];         /* why the companion was not usable */
} gl_companion;

/* Address -> module lookup result (main image or a companion). */
typedef struct gl_module_info {
    uint64_t    base;
    uint32_t    size_of_image;
    const char* name;
    const char* path;
    int         is_companion;
} gl_module_info;

/* One dynamic module load or proc lookup (loader hooks). */
typedef struct gl_dyn_rec {
    char     api[24];            /* LoadLibraryExA, GetProcAddress, ... */
    char     module[128];        /* requested basename (or module of the handle) */
    char     symbol[128];        /* GetProcAddress name or "#n" */
    char     decision[24];       /* provider / refused / denied / passthrough / guest / ... */
    char     detail[160];
    uint64_t result;             /* handle / proc address returned */
    uint32_t error;              /* last error set when result is NULL */
    uint32_t count;              /* identical repeats folded */
    uint64_t caller_rva;
} gl_dyn_rec;

#define GL_MAX_DYN      2048
#define GL_MAX_STANDIN  512

typedef struct gl_state {
    gl_options opt;

    char     target_path[MAX_PATH];
    char     target_name[MAX_PATH];
    uint8_t* file;
    size_t   file_size;
    uint8_t  sha256[32];

    uint64_t preferred_base;
    uint64_t actual_base;
    uint32_t entry_rva;
    uint32_t size_of_image;
    uint32_t size_of_headers;
    uint32_t subsystem;
    uint16_t dll_characteristics;
    int      is_dll;

    int      rebased;
    int      reloc_count;
    int      reloc_blocks;
    int      protect_applied;

    int      tls_present;
    uint32_t tls_index;
    int      tls_callback_count;
    int      tls_callbacks_run;
    int      tls_data_size;

    int      pdata_count;
    int      pdata_registered;

    int      delay_descriptor_count;
    int      delay_import_count;

    int      crt_started;
    int      guest_returned;
    int      guest_exit_code;

    int      stage_mask;
    int      furthest_stage;

    int      fail_kind;
    char     fail_module[96];
    char     fail_symbol[GL_SYMBOL_CAP];
    char     fail_message[512];
    uint64_t fail_caller_rva;
    uint64_t fail_arg0;

    gl_import_rec*   imports;
    int              import_count;
    int              import_cap;

    gl_call_rec*     calls;
    int              call_count;
    int              call_cap;
    int              calls_truncated;

    gl_exception_rec* exceptions;
    int               exception_count;
    int               exception_cap;

    gl_section_rec   sections[GL_MAX_SECTIONS];
    int              section_count;

    void*    proxy;
    char     proxy_path[MAX_PATH];
    int      proxy_loaded;
    char     proxy_error[192];

    const char* staged_evidence[GL_STAGE_COUNT];
    char     stage_evidence[GL_STAGE_COUNT][320];

    uint8_t* stub_pool;
    size_t   stub_used;
    size_t   stub_cap;        /* reserved address-space size */
    size_t   stub_committed;  /* bytes actually committed so far */

    int      content_root_set;
    char     content_root[512];

    char     notes[24][256];
    int      note_count;

    /* threads */
    DWORD    main_thread_id;     /* the thread that runs the guest entry */
    SRWLOCK  lock;               /* calls / exceptions / dyn / standin logs */
    volatile LONG stop_written;  /* report written by a non-main-thread stop */

    /* loader hooks */
    gl_dyn_rec* dyn;
    int      dyn_count;
    int      dyn_truncated;
    void*    provider_token;     /* pseudo HMODULE for xgameruntime.dll */
    int      provider_loaded;

    /* gdk-host log lines (stand-in decisions) */
    char   (*standin)[256];
    int      standin_count;
    int      standin_truncated;

    /* guest implicit TLS (hijacked loader slot) */
    int      tls_hijacked;
    uint32_t tls_host_index;
    uint8_t* tls_template;
    size_t   tls_template_size;
    size_t   tls_block_size;
    int      tls_threads_patched;
    size_t   tls_host_reserve;      /* bytes in the lent ntdll-owned block */
    int      tls_host_alignment;    /* alignment of the reserve in .tls */

    /* companion DLLs (recursive mapping beside the guest) */
    gl_companion companions[GL_MAX_MODULES];
    int      companion_count;
    int      companion_depth;
    int      companion_refusals;
    int      abi_refused;           /* hosted entries refused by the ABI gate */
    int      source_abi_allowed;    /* resolved: fixture target + --allow-source-abi */

    /* --map-drive (default off) */
    int      drive_map_active;
    char     drive_dirs[GL_MAX_DRIVES][MAX_PATH];

    /* Instrumentation resolved and forwarded to the proxy environment. */
    int      dred_forwarded;
    int      trace_forwarded;
    int      pso_dump_forwarded;
    char     trace_path[MAX_PATH];
    char     pso_dump_dir[MAX_PATH];
    int      trace_open;         /* trace.jsonl is open in this process */
} gl_state;

extern gl_state g_gl;
extern jmp_buf  g_stop_jmp;
/* 0 until gl_run_guest() has established the longjmp frame.  A stop that
 * happens earlier (e.g. inside a companion DLL's DllMain during binding)
 * writes the report and ends the process instead of longjmp'ing nowhere. */
extern volatile LONG g_stop_ready;

/* ---- pe.c ------------------------------------------------------------ */
int  gl_read_target(const char* path);
int  gl_map_image(void);
int  gl_apply_relocations(void);
int  gl_apply_protections(void);
void gl_collect_sections(void);
void gl_unmap_image(void);
uint32_t gl_va_to_rva(uint64_t va);
int  gl_path_in_package(const char* path);
int  gl_target_is_fixture(void);

/* Map one companion PE32+ DLL from disk into its own private range.  The
 * caller owns out->file and must keep it until teardown. */
int  gl_map_companion_file(const char* path, gl_companion* out,
                           char* err, size_t errlen);
int  gl_protect_companion(gl_companion* c, char* err, size_t errlen);
void gl_unmap_companion(gl_companion* c);

/* Address -> module lookup across the main image and every companion. */
int  gl_module_for_address(uint64_t va, gl_module_info* out);
gl_companion* gl_companion_by_handle(const void* handle);
gl_companion* gl_companion_by_name(const char* name);
int  gl_companion_file_exists(const char* module, char* out, size_t outlen);
int  gl_companion_map_and_bind(const char* module, char* why, size_t whylen);
int  gl_companion_resolve(const char* module, const char* symbol, int ordinal,
                          void** out, int* forwarded, char* chain,
                          size_t chain_len);
int  gl_companion_teardown(void);

/* ---- bind.c ---------------------------------------------------------- */
/* One image being bound: the main guest or a companion DLL. */
typedef struct gl_bind_image {
    uint8_t* image;
    uint8_t* file;
    uint32_t size_of_image;
    uint64_t actual_base;
    uint64_t preferred_base;
    const char* name;
    int      is_companion;
} gl_bind_image;

int  gl_bind_imports(void);
int  gl_bind_imports_for(const gl_bind_image* img);
int  gl_setup_tls(void);
int  gl_run_tls_callbacks(void);
int  gl_register_pdata(void);
int  gl_register_pdata_for(uint64_t base, uint32_t size_of_image,
                           uint32_t dir_rva, uint32_t dir_size,
                           int* count, int* registered);

/* ---- run.c ----------------------------------------------------------- */
int  gl_run_guest(void);
const char* gl_stage_name(int stage);
void gl_mark_stage(int stage, const char* evidence);
void gl_dbg(const char* fmt, ...);
void gl_stop(int kind, const char* module, const char* symbol,
             const char* message, uint64_t caller_rva, uint64_t arg0);
void gl_record_failure(int kind, const char* module, const char* symbol,
                       const char* message, uint64_t caller_rva, uint64_t arg0);

/* Process-exit imports are redirected here so a guest CRT return does not
 * terminate the loader before the report is written. */
void gl_guest_exit_arg0(unsigned code);
void gl_guest_exit_arg1(void* handle, unsigned code);
void gl_guest_exit_void(void);
/* ExitThread / RtlExitUserThread: ends a guest worker thread normally; on
 * the guest's main thread it ends the run like ExitProcess. */
void gl_guest_exit_thread(unsigned code);
int  gl_exit_code_for_failure(void);

/* ---- report.c -------------------------------------------------------- */
int  gl_write_report(void);
void gl_add_note(const char* fmt, ...);

/* ---- gltrace.c (tools/runtime-trace) --------------------------------- */
/* `--trace <path>` opens trace.jsonl here and records the loader's own stage
 * transitions, import refusals and stops.  Every entry point is a no-op when
 * the loader is built without -DGL_HAVE_RUNTIME_TRACE. */
int  gl_trace_active(void);
int  gl_trace_open(const char* path);
void gl_trace_close(void);
void gl_trace_flush(void);
void gl_trace_event(const char* event, const char* detail);
void gl_trace_eventf(const char* event, const char* fmt, ...);

/* ---- sha256.c -------------------------------------------------------- */
void gl_sha256(const void* data, size_t len, uint8_t out[32]);

/* ---- stub dispatch (called from the assembly trampoline) ------------- */
typedef struct gl_stub_data {
    uint32_t    magic;
    int         binding;
    int         reason;             /* GL_REASON_* for boundary stubs */
    /* Owned copies: the import record array is realloc()ated while binding,
     * so a pointer into it would dangle as soon as the array grows. */
    char        module[96];
    char        symbol[GL_SYMBOL_CAP];
    char        abi[16];            /* hosted ABI kind for GL_BIND_ABI_REFUSED */
    void*       target;
    int         stage;
    volatile LONG calls;            /* times the import was called */
} gl_stub_data;

void* gl_stub_dispatch(gl_stub_data* data, uint64_t* regs, uint64_t* stack);
void* gl_make_stub(gl_stub_data* data);

/* Reached from the trampoline after the dispatcher recorded a stop. */
void gl_stub_stop_trampoline(gl_stub_data* data);

/* Keeps the guest CRT from replacing the loader's unhandled-exception
 * filter, so a fault still produces a report. */
LPTOP_LEVEL_EXCEPTION_FILTER WINAPI
gl_set_unhandled_filter_hook(LPTOP_LEVEL_EXCEPTION_FILTER filter);

/* ---- generated tables (tools/gen_tables.py) -------------------------- */
typedef struct gl_hosted_entry {
    const char* module;
    const char* symbol;     /* may contain a single trailing or embedded '*' */
    const char* api;
    const char* abi;        /* "exact" or "source" (host-defined) */
    int         abi_exact;  /* 1 exact ABI, 0 host-defined/source ABI */
    int         kind;       /* GL_HOSTED_* */
} gl_hosted_entry;

extern const gl_hosted_entry gl_hosted_table[];
extern const int             gl_hosted_count;
extern const char* const     gl_boundary_globs[];
extern const int             gl_boundary_glob_count;
extern const char* const     gl_boundary_modules[];
extern const int             gl_boundary_module_count;
extern const char* const     gl_host_native_modules[];
extern const int             gl_host_native_module_count;
extern const char* const     gl_console_only_modules[];          /* NULL-terminated */
extern const char* const     gl_console_unless_hosted_modules[]; /* NULL-terminated */
extern const char* const     gl_network_modules[];               /* NULL-terminated */
extern const char* const     gl_provider_modules[];              /* NULL-terminated */

/* ---- bind.c helpers shared with hooks.c ------------------------------ */
int  gl_ci_equal(const char* a, const char* b);
int  gl_is_boundary_module(const char* module);
int  gl_is_host_native_module(const char* module);
int  gl_module_denied(const char* module, int* reason);
int  gl_resolve_export(void* hmod, const char* name, int ordinal, void** out);
void* gl_observed_stub(const char* module, const char* symbol, int binding,
                       void* target, int stage);
int  gl_load_fixture_module(const char* module, void** out);
/* ABI gate: 1 only when the target is a self-compiled fixture and the user
 * passed --allow-source-abi.  A retail PE never reaches this state. */
int  gl_source_abi_allowed(void);

/* ---- hooks.c --------------------------------------------------------- */
/* Returns 1 and the hook target when symbol is a loader-hooked API. */
int  gl_loader_hook_for(const char* symbol, void** target);
int  gl_special_target(const char* symbol, void** target, int* binding);
int  gl_standin_count_at(int index);
void gl_hooks_init(void);
void gl_dyn_log(const char* api, const char* module, const char* symbol,
                const char* decision, const char* detail, uint64_t result,
                uint32_t error, uint64_t caller_rva);
void gl_standin_log(int level, const char* line);

/* --map-drive: rewrite a console drive prefix onto a host directory. */
int  gl_drive_map_active(void);
int  gl_drive_map_path(const char* in, char* out, size_t outlen);
int  gl_drive_map_path_w(const wchar_t* in, wchar_t* out, size_t outlen);

/* ---- tlshost.c ------------------------------------------------------- */
/* Give the guest's implicit TLS a real per-thread slot (see tlshost.c). */
int  gl_tls_install(void* guest_tls_dir);
void gl_tls_thread_event(DWORD reason);
size_t gl_tls_host_reserve(void);
int  gl_tls_host_alignment(void);
/* Companion multi-module TLS: a distinct ntdll-owned slot per module. */
int  gl_tls_companion_slot(gl_companion* c);
int  gl_tls_companion_callbacks(gl_companion* c, DWORD reason);

#endif /* GL_H */
