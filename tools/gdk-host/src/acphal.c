/* acphal.c -- AcpHal.dll ACP client (IAcpHal) and SHAPE context arrays.
 *
 * ---------------------------------------------------------------------------
 * LICENCE: GPL-3.0-or-later.  NOT the MIT licence of the rest of gdk-host.
 * ---------------------------------------------------------------------------
 * This file is adapted from the xvalkyrie runtime,
 *   <testbed>/xvalkyrie-src/src/runtime/modules/acphal.cpp
 * (namespace xv::runtime::modules), which is distributed under the GNU General
 * Public License version 3 (see that tree's LICENSE and THIRD-PARTY.md).
 * The adaptation keeps the ACP client's behaviour: commands are acknowledged,
 * audio frames tick every 2.67 ms, and nothing is decoded or sent to hardware.
 * The GPL notice is preserved here because a derived file cannot be relicensed
 * under gdk-host's MIT terms; a binary that links this file is a GPL-3.0
 * combined work.  See docs/acphal-provenance.md.
 *
 * PROVENANCE (platform/RAGE ABI preparation; NOT target title evidence)
 * --------------------------------------------------------------
 *   SOURCED  AcpHalCreate(IAcpHal**), AcpHalAllocateShapeContexts(
 *            SHAPE_CONTEXTS*), AcpHalReleaseShapeContexts(void) and their
 *            documented HRESULTs: docs.xbox.com (acphal pages).
 *   SOURCED  IAcpHal method list (Connect, Disconnect, GetNumMessages,
 *            PopMessage, SubmitCommand) and ACP_MESSAGE_TYPE bits:
 *            docs.xbox.com (IAcpHal, ACP_MESSAGE_TYPE).
 *   OBSERVED Slot order, the trailing release slot, the 32-byte message form,
 *            the early-kit 24-byte form and the per-entry 64-byte context size
 *            come from the xvalkyrie testbed's ACP client (a testbed that
 *            boots titles through this vtable), not from a public header.
 *   OBSERVED ACP_E_ALREADY_ALLOCATED = 0x8AC80001 (external report, see
 *            gdkhost/xbox_standins.h); the other ACP_E_* values are ASSUMED.
 *   OBSERVED The 0x48-byte IAcpHal client allocation and the one-argument
 *            AcpHalCreate call shape come from the console title Series X Enhanced
 *            boot findings.  Only the allocation size is reproduced; no field
 *            of the object is interpreted by the guest.
 *   ASSUMED  Everything else the evidence does not fix (queue cap, the
 *            "64 bytes per context entry" size, the cached APU pool).
 *
 * There is no ACP, SHAPE or XMA hardware on a PC.  This is ABI preparation so
 * a RAGE title's mixer loop runs to completion; it is not audio fidelity and
 * not a claim about the console.
 */
#include "internal.h"
#include "gdkhost/xbox_standins.h"

#include <stdarg.h>
#include <stdlib.h>

/* Layout guards: the client allocation the boot finding names is 0x48 bytes,
 * SHAPE_CONTEXTS keeps the documented field order (0x60), and the host message
 * form is 32 bytes (24 on the early-kit path, handled by the copy size). */
_Static_assert(sizeof(gdkhost_ia_cphal) == 0x48,
               "IAcpHal client is a 0x48-byte allocation");
_Static_assert(sizeof(gdkhost_shape_contexts) == 0x60,
               "SHAPE_CONTEXTS is 0x60 bytes on x64");
_Static_assert(sizeof(gdkhost_acp_message) == 32,
               "host ACP message is 32 bytes");
/* xapu.dll blocks: the observed call sites fix these offsets (see
 * gdkhost/xbox_standins.h).  A padding change would break the caller. */
_Static_assert(sizeof(gdkhost_xapu_command) == 0x18, "XApuCommand is 0x18");
_Static_assert(sizeof(gdkhost_xapu_activate) == 0x1C, "XApuActivate is 0x1C");
_Static_assert(sizeof(gdkhost_xapu_process) == 0x40, "XApuProcess is 0x40");
_Static_assert(sizeof(gdkhost_xapu_result) == 0x50, "XApuResult is 0x50");
_Static_assert(sizeof(gdkhost_xapu_connect_input) == 0x18,
               "XApuConnectInput is 0x18");
_Static_assert(sizeof(gdkhost_xapu_connect_output) == 0x10,
               "XApuConnectOutput is 0x10");
_Static_assert(offsetof(gdkhost_xapu_command, context) == 0x10,
               "XApuCommand.context is +0x10");
_Static_assert(offsetof(gdkhost_xapu_process, output) == 0x38,
               "XApuProcess.output is +0x38");
_Static_assert(offsetof(gdkhost_xapu_result, output) == 0x38,
               "XApuResult.output is +0x38");
_Static_assert(offsetof(gdkhost_xapu_result, input) == 0x48,
               "XApuResult.input is +0x48");
_Static_assert(offsetof(gdkhost_xapu_connect_input, data_bytes) == 0x0C,
               "XApuConnectInput.data_bytes is +0x0C");
_Static_assert(offsetof(gdkhost_xapu_connect_input, frames_per_output) == 0x10,
               "XApuConnectInput.frames_per_output is +0x10");
_Static_assert(offsetof(gdkhost_xapu_connect_input, options) == 0x14,
               "XApuConnectInput.options is +0x14");

/* ------------------------------------------------------------------ */
/* logging                                                            */
/* ------------------------------------------------------------------ */
static void alog(int level, const char* fmt, ...)
{
    char line[400];
    va_list ap;
    int n = snprintf(line, sizeof line, "standin: AcpHal.dll!");
    va_start(ap, fmt);
    vsnprintf(line + n, sizeof line - (size_t)n, fmt, ap);
    va_end(ap);
    gdkhost_log(level, line);
}

/* ------------------------------------------------------------------ */
/* clock                                                              */
/* ------------------------------------------------------------------ */
/* One audio frame is 2.67 ms (OBSERVED in the adapted client). */
#define ACP_FRAME_US 2667ull

static uint64_t acp_now(void)
{
    LARGE_INTEGER c;
    QueryPerformanceCounter(&c);
    return (uint64_t)c.QuadPart;
}

static uint64_t acp_frame_ticks(void)
{
    static volatile LONG64 frequency;
    LARGE_INTEGER f;
    LONG64 cached = InterlockedCompareExchange64(&frequency, 0, 0);
    if (cached <= 0) {
        if (!QueryPerformanceFrequency(&f) || f.QuadPart <= 0) return 1;
        cached = (LONG64)f.QuadPart;
        InterlockedExchange64(&frequency, cached);
    }
    return ((uint64_t)cached * ACP_FRAME_US) / 1000000ull;
}

/* The first development kits take the command id right after the type, with no
 * time word before it: 24-byte messages instead of 32.  Opt in with
 * GDKHOST_ACP_EARLY=1 (adapted from xvalkyrie's early_audio_processor()). */
static int acp_early_message(void)
{
    static volatile LONG cached = -1;
    LONG v = InterlockedCompareExchange(&cached, 0, 0);
    if (v < 0) {
        const char* env = getenv("GDKHOST_ACP_EARLY");
        v = (env && env[0] == '1') ? 1 : 0;
        InterlockedExchange(&cached, v);
    }
    return v != 0;
}

static size_t acp_message_bytes(void)
{
    return acp_early_message() ? 24u : sizeof(gdkhost_acp_message);
}

/* ------------------------------------------------------------------ */
/* ACP client state                                                   */
/* ------------------------------------------------------------------ */
#define ACP_MAX_MESSAGES (1u << 20)

typedef struct acp_state {
    SRWLOCK lock;
    gdkhost_acp_message* messages;   /* ring buffer */
    uint32_t capacity;
    uint32_t head;
    uint32_t count;
    uint32_t dropped;
    int      connected;
    uint64_t next_frame;
    uint32_t frames;
    uint64_t commands;
    uint32_t seen[8];                /* command types already logged */
} acp_state;

static void acp_push_locked(acp_state* st, gdkhost_acp_message message)
{
    if (st->capacity == 0) return;
    if (st->count == st->capacity) {
        st->head = (st->head + 1) % st->capacity;
        st->count--;
        st->dropped++;
    }
    message.dropped_message_count += st->dropped;
    st->messages[(st->head + st->count) % st->capacity] = message;
    st->count++;
}

static void acp_copy_out(gdkhost_acp_message* destination,
                         const gdkhost_acp_message* source)
{
    memset(destination, 0, sizeof *destination);
    memcpy(destination, source, acp_message_bytes());
}

/* ------------------------------------------------------------------ */
/* IAcpHal methods                                                    */
/* ------------------------------------------------------------------ */
static acp_state* acp_state_of(gdkhost_ia_cphal* self)
{
    if (!self) return NULL;
    return (acp_state*)(uintptr_t)self->host_state[0];
}

static gdkhost_hresult GDKHOST_CALL acp_connect(gdkhost_ia_cphal* self,
                                                uint32_t num_commands,
                                                uint32_t num_messages)
{
    acp_state* st = acp_state_of(self);
    uint32_t capacity;

    if (!st) return GDKHOST_E_INVALIDARG;
    if (num_commands == 0) {
        alog(1, "IAcpHal::Connect(0, %u) -> E_INVALIDARG (numCommands must be "
                "greater than zero)", num_messages);
        return GDKHOST_E_INVALIDARG;
    }
    capacity = num_messages ? num_messages : 64u;
    if (capacity > ACP_MAX_MESSAGES) capacity = ACP_MAX_MESSAGES;

    AcquireSRWLockExclusive(&st->lock);
    if (st->connected) {
        ReleaseSRWLockExclusive(&st->lock);
        alog(1, "IAcpHal::Connect(%u, %u) -> ACP_E_ALREADY_CONNECTED",
             num_commands, num_messages);
        return GDKHOST_ACP_E_ALREADY_CONNECTED;
    }
    if (st->capacity < capacity) {
        gdkhost_acp_message* grown = (gdkhost_acp_message*)realloc(
            st->messages, (size_t)capacity * sizeof *grown);
        if (!grown) {
            ReleaseSRWLockExclusive(&st->lock);
            alog(1, "IAcpHal::Connect(%u, %u) -> E_OUTOFMEMORY", num_commands,
                 num_messages);
            return GDKHOST_E_OUTOFMEMORY;
        }
        st->messages = grown;
        st->capacity = capacity;
        st->head = 0;
        st->count = 0;
        st->dropped = 0;
    }
    st->connected = 1;
    st->next_frame = acp_now() + acp_frame_ticks();
    ReleaseSRWLockExclusive(&st->lock);
    alog(2, "IAcpHal::Connect(%u commands, %u messages): acknowledged, no ACP "
            "hardware", num_commands, num_messages);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL acp_disconnect(gdkhost_ia_cphal* self)
{
    acp_state* st = acp_state_of(self);
    gdkhost_acp_message message;

    if (!st) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&st->lock);
    if (!st->connected) {
        ReleaseSRWLockExclusive(&st->lock);
        alog(1, "IAcpHal::Disconnect -> ACP_E_NOT_CONNECTED");
        return GDKHOST_ACP_E_NOT_CONNECTED;
    }
    st->connected = 0;
    memset(&message, 0, sizeof message);
    message.type = GDKHOST_ACP_MESSAGE_DISCONNECTED;
    acp_push_locked(st, message);
    ReleaseSRWLockExclusive(&st->lock);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL acp_submit_command(
    gdkhost_ia_cphal* self, uint32_t command, uint64_t command_id,
    uint32_t audio_frame, const void* data, uint32_t notification)
{
    acp_state* st = acp_state_of(self);
    gdkhost_acp_message done;
    uint64_t sequence;

    if (!st) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&st->lock);
    if (!st->connected) {
        ReleaseSRWLockExclusive(&st->lock);
        alog(1, "IAcpHal::SubmitCommand(type 0x%X) -> E_UNEXPECTED (not "
                "connected)", command);
        return GDKHOST_E_UNEXPECTED;
    }
    if (command < 256 && !(st->seen[command / 32] & (1u << (command % 32)))) {
        st->seen[command / 32] |= 1u << (command % 32);
        alog(2, "ACP command type 0x%X acknowledged (no SHAPE/XMA hardware)",
             command);
    }
    if (getenv("GDKHOST_ACP_TRACE")) {
        const uint32_t* words = (const uint32_t*)data;
        alog(2, "ACP command %u id 0x%llX frame %u data %08X %08X %08X %08X",
             command, (unsigned long long)command_id, audio_frame,
             words ? words[0] : 0u, words ? words[1] : 0u, words ? words[2] : 0u,
             words ? words[3] : 0u);
    }
    /* Every command is completed.  One the title gave no id is known by its
     * place among the commands, counted from 1 (adapted behaviour: a title
     * that sends its first command without an id waits for completion 1 before
     * sending another). */
    sequence = ++st->commands;
    memset(&done, 0, sizeof done);
    done.type = GDKHOST_ACP_MESSAGE_COMMAND_COMPLETED;
    done.value = command;
    done.id = command_id ? command_id : sequence;
    done.audio_frame = st->frames;
    if (acp_early_message()) {
        done.value = ((uint64_t)(uint32_t)done.id << 32) | command;
    }
    acp_push_locked(st, done);
    ReleaseSRWLockExclusive(&st->lock);

    /* Documented notification semantics: a non-zero UINT32 at the APU address
     * when the command completes.  It maps to the CPU APU heap here. */
    if (notification) {
        uint32_t* slot = (uint32_t*)gdkhost_apu_map_apu_address(notification);
        if (slot) {
            *slot = 1u;
        } else {
            alog(1, "ACP notification 0x%08X is not in the APU heap (ignored)",
                 notification);
        }
    }
    (void)audio_frame;
    (void)data;
    return GDKHOST_S_OK;
}

static gdkhost_bool GDKHOST_CALL acp_pop_message(gdkhost_ia_cphal* self,
                                                 gdkhost_acp_message* message)
{
    acp_state* st = acp_state_of(self);
    gdkhost_bool got = GDKHOST_FALSE;

    if (!st || !message) return GDKHOST_FALSE;
    AcquireSRWLockExclusive(&st->lock);
    if (st->count == 0 && st->connected) {
        uint64_t now = acp_now();
        if (now >= st->next_frame) {
            uint64_t interval = acp_frame_ticks();
            uint64_t floor = now > 8 * interval ? now - 8 * interval : 0;
            gdkhost_acp_message tick;
            st->next_frame = st->next_frame + interval > floor
                                 ? st->next_frame + interval
                                 : floor;
            st->frames++;
            memset(&tick, 0, sizeof tick);
            tick.type = GDKHOST_ACP_MESSAGE_AUDIO_FRAME_START;
            acp_copy_out(message, &tick);
            got = GDKHOST_TRUE;
        }
    }
    if (!got && st->count && st->capacity) {
        gdkhost_acp_message front = st->messages[st->head];
        st->head = (st->head + 1) % st->capacity;
        st->count--;
        acp_copy_out(message, &front);
        got = GDKHOST_TRUE;
    }
    ReleaseSRWLockExclusive(&st->lock);
    return got;
}

static uint32_t GDKHOST_CALL acp_get_num_messages(gdkhost_ia_cphal* self)
{
    acp_state* st = acp_state_of(self);
    uint32_t count;

    if (!st) return 0;
    AcquireSRWLockShared(&st->lock);
    count = st->count;
    if (st->connected && acp_now() >= st->next_frame) count++;
    ReleaseSRWLockShared(&st->lock);
    return count;
}

/* Slot 5: the client's destructor.  IAcpHal is not an IUnknown, so this is the
 * only way the object goes away (see the header for the slot-order note). */
static void GDKHOST_CALL acp_release(gdkhost_ia_cphal* self)
{
    acp_state* st = acp_state_of(self);
    if (st) {
        free(st->messages);
        free(st);
    }
    free(self);
}

static const gdkhost_ia_cphal_vtable g_acp_vtable = {
    acp_connect,
    acp_disconnect,
    acp_submit_command,
    acp_pop_message,
    acp_get_num_messages,
    acp_release
};

/* ================================================================ */
/* public: AcpHalCreate                                              */
/* ================================================================ */
gdkhost_hresult GDKHOST_CALL gdkhost_acphal_create(gdkhost_ia_cphal** acp)
{
    gdkhost_ia_cphal* object;
    acp_state* st;

    if (!acp) {
        alog(1, "AcpHalCreate(NULL) -> E_INVALIDARG");
        return GDKHOST_E_INVALIDARG;
    }
    *acp = NULL;
    /* One argument, one 0x48-byte client allocation (boot finding): a vtable
     * pointer plus host-private state words. */
    object = (gdkhost_ia_cphal*)calloc(1, sizeof *object);
    st = (acp_state*)calloc(1, sizeof *st);
    if (!object || !st) {
        free(object);
        free(st);
        alog(1, "AcpHalCreate -> E_OUTOFMEMORY");
        return GDKHOST_E_OUTOFMEMORY;
    }
    object->vtable = &g_acp_vtable;
    object->host_state[0] = (uint64_t)(uintptr_t)st;
    *acp = object;
    alog(2, "AcpHalCreate -> IAcpHal %p (0x%llX-byte host client, no ACP "
            "hardware)", (void*)object,
         (unsigned long long)sizeof *object);
    return GDKHOST_S_OK;
}

/* ================================================================ */
/* public: SHAPE context arrays                                      */
/* ================================================================ */
#define ACP_CONTEXT_TYPES 6
/* ASSUMED: 64 bytes per context entry, the largest entry the adapted testbed
 * saw.  Nothing reads the memory; only the addresses matter to a title. */
#define ACP_CONTEXT_BYTES 64u
#define ACP_CONTEXT_ALIGN 256u

static SRWLOCK g_shape_lock = SRWLOCK_INIT;
static void* g_shape_arrays[ACP_CONTEXT_TYPES];
static int g_shape_live;

static const char* const k_shape_names[ACP_CONTEXT_TYPES] = {
    "SRC", "EQ/Comp", "Filter/Volume", "DMA", "XMA", "PCM"
};

gdkhost_hresult GDKHOST_CALL gdkhost_acphal_allocate_shape_contexts(
    gdkhost_shape_contexts* context_arrays)
{
    uint32_t counts[ACP_CONTEXT_TYPES];
    void** pointer_fields[ACP_CONTEXT_TYPES];
    uint32_t* apu_fields[ACP_CONTEXT_TYPES];
    uint32_t i;

    if (!context_arrays) {
        alog(1, "AcpHalAllocateShapeContexts(NULL) -> E_INVALIDARG");
        return GDKHOST_E_INVALIDARG;
    }
    counts[0] = context_arrays->num_src_contexts;
    counts[1] = context_arrays->num_eqcomp_contexts;
    counts[2] = context_arrays->num_filtvol_contexts;
    counts[3] = context_arrays->num_dma_contexts;
    counts[4] = context_arrays->num_xma_contexts;
    counts[5] = context_arrays->num_pcm_contexts;
    pointer_fields[0] = &context_arrays->src_context_array;
    pointer_fields[1] = &context_arrays->eqcomp_context_array;
    pointer_fields[2] = &context_arrays->filtvol_context_array;
    pointer_fields[3] = &context_arrays->dma_context_array;
    pointer_fields[4] = &context_arrays->xma_context_array;
    pointer_fields[5] = &context_arrays->pcm_context_array;
    apu_fields[0] = &context_arrays->apu_src_context_array;
    apu_fields[1] = &context_arrays->apu_eqcomp_context_array;
    apu_fields[2] = &context_arrays->apu_filtvol_context_array;
    apu_fields[3] = &context_arrays->apu_dma_context_array;
    apu_fields[4] = &context_arrays->apu_xma_context_array;
    apu_fields[5] = &context_arrays->apu_pcm_context_array;

    /* Xbox One required SRC == PCM + XMA; Xbox Series (Scarlett) allows 0 SRC
     * with nonzero XMA contexts (observed in target title: 0 SRC, 350 XMA, 0 PCM). */
    if (counts[0] != 0 && counts[0] != counts[4] + counts[5]) {
        alog(1, "AcpHalAllocateShapeContexts: %u SRC contexts but %u XMA + %u "
                "PCM -> E_INVALIDARG", counts[0], counts[4], counts[5]);
        return GDKHOST_E_INVALIDARG;
    }
    for (i = 0; i < ACP_CONTEXT_TYPES; i++) {
        if (counts[i] > 0xFFFFFFFFu / ACP_CONTEXT_BYTES) {
            alog(1, "AcpHalAllocateShapeContexts: %u %s contexts is too many "
                    "-> E_INVALIDARG", counts[i], k_shape_names[i]);
            return GDKHOST_E_INVALIDARG;
        }
    }

    AcquireSRWLockExclusive(&g_shape_lock);
    if (g_shape_live) {
        ReleaseSRWLockExclusive(&g_shape_lock);
        alog(1, "AcpHalAllocateShapeContexts -> ACP_E_ALREADY_ALLOCATED");
        return GDKHOST_ACP_E_ALREADY_ALLOCATED;
    }
    for (i = 0; i < ACP_CONTEXT_TYPES; i++) {
        *pointer_fields[i] = NULL;
        *apu_fields[i] = 0;
    }
    for (i = 0; i < ACP_CONTEXT_TYPES; i++) {
        void* address = NULL;
        uint32_t apu = 0;
        gdkhost_hresult hr;
        if (counts[i] == 0) continue;
        hr = gdkhost_apu_alloc(&address, &apu,
                               counts[i] * ACP_CONTEXT_BYTES,
                               ACP_CONTEXT_ALIGN, GDKHOST_APU_ALLOC_CACHED);
        if (hr != GDKHOST_S_OK || !address) {
            uint32_t j;
            for (j = 0; j < i; j++) {
                if (g_shape_arrays[j]) {
                    gdkhost_apu_free(g_shape_arrays[j]);
                    g_shape_arrays[j] = NULL;
                }
            }
            for (j = 0; j < ACP_CONTEXT_TYPES; j++) {
                *pointer_fields[j] = NULL;
                *apu_fields[j] = 0;
            }
            ReleaseSRWLockExclusive(&g_shape_lock);
            alog(1, "AcpHalAllocateShapeContexts: %u %s contexts of %u bytes -> "
                    "E_OUTOFMEMORY", counts[i], k_shape_names[i],
                 counts[i] * ACP_CONTEXT_BYTES);
            return GDKHOST_E_OUTOFMEMORY;
        }
        g_shape_arrays[i] = address;
        *pointer_fields[i] = address;
        *apu_fields[i] = apu;
    }
    g_shape_live = 1;
    ReleaseSRWLockExclusive(&g_shape_lock);
    alog(2, "AcpHalAllocateShapeContexts: %u SRC, %u EQ/Comp, %u Filter/Volume, "
            "%u DMA, %u XMA, %u PCM contexts in the CPU APU heap (no SHAPE "
            "hardware)", counts[0], counts[1], counts[2], counts[3], counts[4],
         counts[5]);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_acphal_release_shape_contexts(void)
{
    uint32_t i;

    AcquireSRWLockExclusive(&g_shape_lock);
    if (!g_shape_live) {
        ReleaseSRWLockExclusive(&g_shape_lock);
        alog(1, "AcpHalReleaseShapeContexts -> ACP_E_NOT_ALLOCATED");
        return GDKHOST_ACP_E_NOT_ALLOCATED;
    }
    for (i = 0; i < ACP_CONTEXT_TYPES; i++) {
        if (g_shape_arrays[i]) {
            gdkhost_apu_free(g_shape_arrays[i]);
            g_shape_arrays[i] = NULL;
        }
    }
    g_shape_live = 0;
    ReleaseSRWLockExclusive(&g_shape_lock);
    alog(2, "AcpHalReleaseShapeContexts: context arrays returned to the APU heap");
    return GDKHOST_S_OK;
}

gdkhost_bool GDKHOST_CALL gdkhost_acphal_shape_contexts_live(void)
{
    gdkhost_bool live;
    AcquireSRWLockShared(&g_shape_lock);
    live = g_shape_live ? GDKHOST_TRUE : GDKHOST_FALSE;
    ReleaseSRWLockShared(&g_shape_lock);
    return live;
}

/* ================================================================== */
/* xapu.dll -- the console audio decoder queue                        */
/* ================================================================== */
/* Adapted from the same GPL-3.0 xvalkyrie acphal.cpp (its xapu_* block):
 * every command is answered at once and a Process command yields silence of
 * the length asked for.  Nothing is decoded and no hardware exists.  The
 * adaptation adds host-side validation: every caller block and every pointer
 * read out of a command is checked with VirtualQuery before it is used, and
 * every length is clamped, so a wrong-typed or stale argument cannot fault
 * the host or overrun a caller buffer.
 *
 * OBSERVED offsets (see gdkhost/xbox_standins.h):
 *   command.context +0x10, process.output +0x38, result.output +0x38,
 *   result.input +0x48, connect.data_bytes +0x0C,
 *   connect.frames_per_output +0x10, connect.options +0x14.
 */
#define XAPU_MAGIC            0x58415055u /* "XAPU" */
#define XAPU_MAX_STREAMS      4096u
#define XAPU_MAX_DATA_BYTES   (64u << 20)
#define XAPU_MAX_RESULTS      4096u
#define XAPU_MAX_FRAMES       (1u << 20)
#define XAPU_MAX_OUTPUT_BYTES (16u << 20)

typedef struct xapu_result_node {
    gdkhost_xapu_result result;
    struct xapu_result_node* next;
} xapu_result_node;

typedef struct xapu_client {
    SRWLOCK lock;
    uint32_t magic;
    uint32_t stream_count;
    uint32_t frames_per_output;
    uint32_t* channels;
    void* data;
    HANDLE ready;
    xapu_result_node* head;
    xapu_result_node* tail;
    uint32_t count;
} xapu_client;

static volatile LONG g_xapu_clients;

/* A small live-client registry.  A stale or foreign handle is rejected
 * without dereferencing freed memory: the shared registry lock is held while
 * the pointer and its magic are checked, and removal takes the same lock
 * exclusively.  More than 64 simultaneous decoder clients is not a shape the
 * observed title has. */
#define XAPU_MAX_CLIENTS 64u
static SRWLOCK g_xapu_registry_lock = SRWLOCK_INIT;
static xapu_client* g_xapu_registry[XAPU_MAX_CLIENTS];
static uint32_t g_xapu_registry_count;

static int xapu_registry_add(xapu_client* client)
{
    uint32_t i;
    int added = 0;
    AcquireSRWLockExclusive(&g_xapu_registry_lock);
    for (i = 0; i < XAPU_MAX_CLIENTS; i++) {
        if (!g_xapu_registry[i]) {
            g_xapu_registry[i] = client;
            g_xapu_registry_count++;
            added = 1;
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_xapu_registry_lock);
    return added;
}

static void xapu_registry_remove(xapu_client* client)
{
    uint32_t i;
    AcquireSRWLockExclusive(&g_xapu_registry_lock);
    for (i = 0; i < XAPU_MAX_CLIENTS; i++) {
        if (g_xapu_registry[i] == client) {
            g_xapu_registry[i] = NULL;
            if (g_xapu_registry_count) g_xapu_registry_count--;
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_xapu_registry_lock);
}

static int xapu_registry_has_locked(xapu_client* client)
{
    uint32_t i;
    for (i = 0; i < XAPU_MAX_CLIENTS; i++) {
        if (g_xapu_registry[i] == client) return 1;
    }
    return 0;
}

static xapu_client* xapu_checked(void* handle)
{
    xapu_client* client = (xapu_client*)handle;
    int live;
    if (!client) return NULL;
    /* A foreign pointer must be rejected without dereferencing it. */
    if (!gdkhost__readable_range(client, sizeof *client)) return NULL;
    AcquireSRWLockShared(&g_xapu_registry_lock);
    live = xapu_registry_has_locked(client) && client->magic == XAPU_MAGIC;
    ReleaseSRWLockShared(&g_xapu_registry_lock);
    return live ? client : NULL;
}

static void xapu_destroy(xapu_client* client)
{
    xapu_result_node* node;
    if (!client) return;
    node = client->head;
    while (node) {
        xapu_result_node* next = node->next;
        free(node);
        node = next;
    }
    if (client->channels) free(client->channels);
    if (client->data) VirtualFree(client->data, 0, MEM_RELEASE);
    if (client->ready) CloseHandle(client->ready);
    free(client);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xapu_connect(
    const gdkhost_xapu_connect_input* input,
    gdkhost_xapu_connect_output* output, void** handle)
{
    gdkhost_xapu_connect_input in;
    xapu_client* client;
    uint32_t streams;
    uint32_t data_bytes;
    uint32_t frames_per_output;
    uint32_t i;

    if (handle) *handle = NULL;
    if (output && gdkhost__writable_range(output, sizeof *output)) {
        output->data = NULL;
        output->ready = NULL;
    }
    if (!input || !gdkhost__readable_range(input, sizeof *input) || !output ||
        !gdkhost__writable_range(output, sizeof *output) || !handle ||
        !gdkhost__writable_range(handle, sizeof *handle)) {
        return GDKHOST_E_INVALIDARG;
    }
    memcpy(&in, input, sizeof in);

    streams = in.streams;
    if (streams == 0u) streams = 1u;
    if (streams > XAPU_MAX_STREAMS) streams = XAPU_MAX_STREAMS;
    data_bytes = in.data_bytes;
    /* The caller copies into the returned block immediately after a
     * successful connect; a short (or absent) block is an instant NULL/short
     * memcpy.  Reserve at least 0x104000 bytes, zeroed, whatever the config
     * asks for. */
    if (data_bytes < 0x104000u) data_bytes = 0x104000u;
    if (data_bytes > XAPU_MAX_DATA_BYTES) {
        alog(1, "XApuConnect: data_bytes 0x%lX clamped to 0x%lX",
             (unsigned long)data_bytes, (unsigned long)XAPU_MAX_DATA_BYTES);
        data_bytes = XAPU_MAX_DATA_BYTES;
    }
    frames_per_output = in.frames_per_output;
    if (frames_per_output > XAPU_MAX_FRAMES) {
        frames_per_output = XAPU_MAX_FRAMES;
    }

    client = (xapu_client*)calloc(1, sizeof *client);
    if (!client) return GDKHOST_E_OUTOFMEMORY;
    InitializeSRWLock(&client->lock);
    client->magic = XAPU_MAGIC;
    client->stream_count = streams;
    client->frames_per_output = frames_per_output;
    client->channels = (uint32_t*)calloc(streams, sizeof(uint32_t));
    if (!client->channels) {
        xapu_destroy(client);
        return GDKHOST_E_OUTOFMEMORY;
    }
    /* xvalkyrie starts every stream at two channels; an Activate command can
     * narrow one to mono. */
    for (i = 0; i < streams; i++) client->channels[i] = 2u;

    /* VirtualAlloc(MEM_COMMIT | MEM_RESERVE) returns zeroed pages. */
    client->data = VirtualAlloc(NULL, data_bytes,
                                MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if (!client->data) {
        alog(1, "XApuConnect: data block of 0x%lX bytes failed",
             (unsigned long)data_bytes);
        xapu_destroy(client);
        return GDKHOST_E_OUTOFMEMORY;
    }
    if ((in.options & 8u) != 0u) {
        client->ready = CreateEventW(NULL, FALSE, FALSE, NULL);
        if (!client->ready) {
            xapu_destroy(client);
            return GDKHOST_E_OUTOFMEMORY;
        }
    }

    output->data = client->data;
    output->ready = client->ready;
    *handle = client;
    if (!xapu_registry_add(client)) {
        output->data = NULL;
        output->ready = NULL;
        *handle = NULL;
        xapu_destroy(client);
        alog(1, "XApuConnect: the live-client registry is full");
        return GDKHOST_E_OUTOFMEMORY;
    }
    InterlockedIncrement(&g_xapu_clients);
    alog(2, "XApuConnect: process type %lu, %lu streams, %lu frames/output, "
            "%lu data bytes (nothing is decoded: silence)",
         (unsigned long)in.process, (unsigned long)streams,
         (unsigned long)frames_per_output, (unsigned long)data_bytes);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xapu_disconnect(void* handle)
{
    xapu_client* client = xapu_checked(handle);
    if (!client) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&client->lock);
    client->magic = 0u;
    ReleaseSRWLockExclusive(&client->lock);
    xapu_registry_remove(client);
    xapu_destroy(client);
    InterlockedDecrement(&g_xapu_clients);
    alog(2, "XApuDisconnect: decoder client released");
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xapu_enqueue_command(
    void* handle, const gdkhost_xapu_command* command, uint32_t* count)
{
    gdkhost_xapu_command cmd;
    xapu_client* client = xapu_checked(handle);
    xapu_result_node* node;
    uint32_t stream;
    uint32_t channels;
    uint32_t queued;

    if (!client || !command ||
        !gdkhost__readable_range(command, sizeof *command)) {
        return GDKHOST_E_INVALIDARG;
    }
    memcpy(&cmd, command, sizeof cmd);
    node = (xapu_result_node*)calloc(1, sizeof *node);
    if (!node) return GDKHOST_E_OUTOFMEMORY;
    node->result.id = cmd;
    node->result.pitch = 1.0f;

    AcquireSRWLockExclusive(&client->lock);
    stream = cmd.stream < client->stream_count ? cmd.stream : 0u;
    channels = client->channels ? client->channels[stream] : 2u;

    if (cmd.type == 1u && gdkhost__readable_range(command, sizeof(gdkhost_xapu_activate))) {
        gdkhost_xapu_activate activate;
        memcpy(&activate, command, sizeof activate);
        channels = activate.channels == 1u ? 1u : 2u;
        client->channels[stream] = channels;
    } else if (cmd.type == 3u &&
               gdkhost__readable_range(command, sizeof(gdkhost_xapu_process))) {
        gdkhost_xapu_process process;
        uint32_t frame_bytes;
        uint32_t frames;
        uint32_t max_frames;
        uint32_t out_bytes;

        memcpy(&process, command, sizeof process);
        frame_bytes = channels * (uint32_t)sizeof(float);
        if (frame_bytes == 0u) frame_bytes = 8u;
        frames = process.frames ? process.frames : client->frames_per_output;
        if (frames == 0u) frames = 960u;
        if (process.output_bytes < XAPU_MAX_OUTPUT_BYTES) {
            max_frames = process.output_bytes / frame_bytes;
            if (frames > max_frames) frames = max_frames;
        }
        if (frames > XAPU_MAX_FRAMES) frames = XAPU_MAX_FRAMES;
        out_bytes = frames * frame_bytes;
        if (out_bytes > XAPU_MAX_OUTPUT_BYTES) out_bytes = XAPU_MAX_OUTPUT_BYTES;
        if (process.output && out_bytes != 0u &&
            gdkhost__writable_range(process.output, out_bytes)) {
            memset(process.output, 0, out_bytes);
        }
        node->result.state = GDKHOST_XAPU_STATE_OUTPUT_READY |
                             GDKHOST_XAPU_STATE_MORE_INPUT;
        node->result.frames = frames;
        node->result.output_bytes = out_bytes;
        node->result.output = process.output;
        node->result.pitch = process.pitch;
        node->result.input_bytes = process.input_bytes;
        node->result.input = process.input;
    }

    if (client->tail) client->tail->next = node;
    else client->head = node;
    client->tail = node;
    client->count++;
    /* Bound the queue: a title that never drains must not grow the host
     * without limit.  The oldest result is dropped, as the ACP ring does. */
    if (client->count > XAPU_MAX_RESULTS) {
        xapu_result_node* old = client->head;
        client->head = old->next;
        if (!client->head) client->tail = NULL;
        free(old);
        client->count--;
    }
    queued = client->count;
    ReleaseSRWLockExclusive(&client->lock);

    if (count && gdkhost__writable_range(count, sizeof *count)) *count = queued;
    if (client->ready && (cmd.options & 1u) != 0u) SetEvent(client->ready);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xapu_dequeue_result(
    void* handle, gdkhost_xapu_result* result)
{
    xapu_client* client = xapu_checked(handle);
    xapu_result_node* node;

    if (!client || !result ||
        !gdkhost__writable_range(result, sizeof *result)) {
        return GDKHOST_E_INVALIDARG;
    }
    AcquireSRWLockExclusive(&client->lock);
    node = client->head;
    if (!node) {
        ReleaseSRWLockExclusive(&client->lock);
        return GDKHOST_XAPU_NO_RESULTS;
    }
    client->head = node->next;
    if (!client->head) client->tail = NULL;
    client->count--;
    memcpy(result, &node->result, sizeof *result);
    ReleaseSRWLockExclusive(&client->lock);
    free(node);
    return GDKHOST_S_OK;
}

uint32_t GDKHOST_CALL gdkhost_xapu_get_result_count(void* handle,
                                                    uint32_t* total)
{
    xapu_client* client = xapu_checked(handle);
    uint32_t count;
    if (!client) {
        if (total && gdkhost__writable_range(total, sizeof *total)) *total = 0u;
        return 0u;
    }
    AcquireSRWLockShared(&client->lock);
    count = client->count;
    ReleaseSRWLockShared(&client->lock);
    if (total && gdkhost__writable_range(total, sizeof *total)) *total = count;
    return count;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xapu_get_utilization(
    uint32_t process, uint32_t streams, uint32_t* utilization)
{
    (void)process;
    (void)streams;
    if (!utilization) return GDKHOST_E_POINTER;
    if (!gdkhost__writable_range(utilization, 2u * sizeof(uint32_t))) {
        return GDKHOST_E_INVALIDARG;
    }
    /* xvalkyrie's fixed decoder budget: streams available / maximum. */
    utilization[0] = 256u;
    utilization[1] = 256u;
    return GDKHOST_S_OK;
}

uint32_t GDKHOST_CALL gdkhost_xapu_live_clients(void)
{
    return (uint32_t)g_xapu_clients;
}
