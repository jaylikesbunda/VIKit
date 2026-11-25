/* xbox_refusals.c -- refusal stubs for blocked console imports, plus the
 * stand-in provenance table.
 *
 * Binding policy (enforced by maps/hosted.json, from the testbed call-site
 * receipts <testbed>\psychonauts2\evidence\callsites-xs\hresult-check.txt):
 * a refusal is bound only where every observed call site tests the HRESULT
 * (test eax,eax + js/jns), or where the design names the result explicitly
 * (DStorageGetFactory, XGCreateTextureComputer).  Every other blocked import
 * either gets a real host entry point (the xapu decoder queue) or is named as
 * a policy boundary (GameChatFailFastWithInform); anything left stays unbound
 * and the loader stops with a named trap.
 *
 * Modified 2026-11-23 (RAGE-on-Scarlett ABI prep): AcpHalCreate,
 * AcpHalAllocateShapeContexts, AcpHalReleaseShapeContexts and
 * dxcompiler_xs!DxcCreateInstance now have real host entry points
 * (src/acphal.c, src/dxcompiler_xs.c).  Their refusal helpers remain exported
 * only as diagnostic negative controls -- the provenance table below points at
 * the real implementations and keeps the refusals labelled as such.
 * maps/hosted.json now marks those four entries status HOSTED / abi "exact"
 * (bound to the real entry points), and the regenerated loader table
 * (tools/guest-loader/src/bind_tables.h) names them, not the refusals.
 */
#include "internal.h"
#include "gdkhost/xbox_standins.h"

gdkhost_hresult GDKHOST_CALL gdkhost_selftest_abi_gate_probe(void)
{
    /* Not a refusal: a fixture run with --allow-source-abi must be able to
     * bind and call this, so the probe reports success.  Without the flag the
     * guest-loader refuses the binding before this function is reached. */
    gdkhost_log(3, "standin: gdk-selftest.dll!AbiGateProbe called (ABI-gate "
                   "control bound with --allow-source-abi)");
    return GDKHOST_S_OK;
}

static volatile LONG64 g_refusals;

static int writable_ptr(void** p)
{
    MEMORY_BASIC_INFORMATION mbi;
    if (!p || VirtualQuery(p, &mbi, sizeof mbi) != sizeof mbi) return 0;
    if (mbi.State != MEM_COMMIT) return 0;
    return (mbi.Protect & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE |
                           PAGE_EXECUTE_WRITECOPY)) != 0 &&
           !(mbi.Protect & PAGE_GUARD);
}

static gdkhost_hresult refuse(const char* what, gdkhost_hresult hr, void** out)
{
    char line[256];
    if (out && writable_ptr(out)) *out = NULL;
    InterlockedIncrement64(&g_refusals);
    snprintf(line, sizeof line, "standin: %s refused with 0x%08lX (console-only "
             "service; no host implementation)", what, (unsigned long)(uint32_t)hr);
    gdkhost_log(1, line);
    return hr;
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_dstorage_get_factory(
    const gdkhost_guid* riid, void** out)
{
    (void)riid;
    return refuse("XCRDAPI.dll!DStorageGetFactory", GDKHOST_E_NOINTERFACE, out);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xg_create_texture_computer(
    const void* desc, void** out)
{
    (void)desc;
    return refuse("xg_xs.dll!XGCreateTextureComputer", GDKHOST_E_NOTIMPL, out);
}

/* Diagnostic negative control only: dxcompiler_xs!DxcCreateInstance is now
 * gdkhost_dxc_create_instance() (src/dxcompiler_xs.c). */
gdkhost_hresult GDKHOST_CALL gdkhost_refuse_dxc_create_instance(
    const gdkhost_guid* clsid, const gdkhost_guid* riid, void** out)
{
    (void)clsid; (void)riid;
    return refuse("dxcompiler_xs.dll!DxcCreateInstance", GDKHOST_E_NOTIMPL, out);
}

/* Diagnostic negative controls only: the AcpHal entry points are now
 * gdkhost_acphal_create() / gdkhost_acphal_allocate_shape_contexts() /
 * gdkhost_acphal_release_shape_contexts() (src/acphal.c). */
gdkhost_hresult GDKHOST_CALL gdkhost_refuse_acphal_create(void** out)
{
    return refuse("AcpHal.dll!AcpHalCreate", GDKHOST_E_NOTIMPL, out);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_acphal_allocate_shape_contexts(void* a, void* b)
{
    (void)a; (void)b;
    return refuse("AcpHal.dll!AcpHalAllocateShapeContexts", GDKHOST_E_NOTIMPL, NULL);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xapu_connect(void* a, void* b, void* c)
{
    (void)a; (void)b; (void)c;
    return refuse("xapu.dll!XApuConnect", GDKHOST_E_NOTIMPL, NULL);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_gamechat2(void)
{
    return refuse("GameChat2.dll (HRESULT-checked import)", GDKHOST_E_NOTIMPL, NULL);
}

/* The XGameEvent and XGameTelemetry wildcard families: no parameters, no
 * argument dereference.  A guessed (const char*, const char*) binding would
 * fault on a caller whose registers are not strings, so both families are
 * refused instead of guessed. */
gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xgame_event_family(void)
{
    return refuse("XGameRuntime.dll!XGameEvent* (wildcard, signature "
                  "unrecovered)", GDKHOST_E_NOTIMPL, NULL);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xgame_telemetry_family(void)
{
    return refuse("XGameRuntime.dll!XGameTelemetry* (wildcard, deprecated, "
                  "signature unrecovered)", GDKHOST_E_NOTIMPL, NULL);
}

/* The three ex-HOSTED/source entries.  Each has a host diagnostic
 * implementation, but no exact public signature, so the import binding is a
 * no-argument refusal instead of a guessed call.  The stub touches no
 * argument register and writes no out pointer, which makes it safe for any
 * arity; E_NOTIMPL is a documented HRESULT the caller may ignore. */
gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xmem_transfer_memory(void)
{
    return refuse("xmem.dll!XMemTransferMemory (no public signature; "
                  "diagnostic host form is gdkhost_xmem_transfer_memory)",
                  GDKHOST_E_NOTIMPL, NULL);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xerror_report(void)
{
    return refuse("XGameRuntime.dll!XErrorReport (no public signature; "
                  "diagnostic host form is gdkhost_xerror_report)",
                  GDKHOST_E_NOTIMPL, NULL);
}

gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xpackage_unmount(void)
{
    return refuse("XGameRuntime.dll!XPackageUnmount (not a public GDK name; "
                  "the exact unmount is XPackageCloseMountHandle)",
                  GDKHOST_E_NOTIMPL, NULL);
}

uint64_t GDKHOST_CALL gdkhost_refusal_count(void)
{
    return (uint64_t)g_refusals;
}

/* ------------------------------------------------------------------ */
/* provenance                                                         */
/* ------------------------------------------------------------------ */
static const gdkhost_standin_info k_standins[] = {
    { "d3d12_xs.dll", "D3D12CreateDevice", "gdkhost_d3d12_create_device", "SOURCED+OBSERVED",
      "d3d12.h PFN_D3D12_CREATE_DEVICE; call 0x2F2ED84" },
    { "d3d12_xs.dll", "D3D12SerializeRootSignature", "gdkhost_d3d12_serialize_root_signature",
      "SOURCED+OBSERVED", "d3d12.h PFN_D3D12_SERIALIZE_ROOT_SIGNATURE; calls 0x2F74ABD/0x2F74B3D" },
    { "d3d12_xs.dll", "D3D12XboxCreateDevice", "gdkhost_d3d12x_create_device",
      "SOURCED+OBSERVED",
      "Microsoft Xbox-ATG/DirectML samples: D3D12XboxCreateDevice(adapter, &params, "
      "IID_GRAPHICS_PPV_ARGS(&dev)); call 0x2F2EF86 (rcx=0, rdx=&params, r8=&IID_ID3D12Device, "
      "r9=&dev), HRESULT checked; params by pointer, Version +0x00 / ProcessDebugFlags +0x04" },
    { "d3d12_xs.dll", "D3D12XboxSetProcessDebugFlags", "gdkhost_d3d12x_set_process_debug_flags",
      "SOURCED+OBSERVED",
      "D3D12XBOX_PROCESS_DEBUG_FLAGS; call 0x2F2EE96: ecx = flags, HRESULT checked (jns)" },
    { "d3d12_xs.dll", "IID_ID3D12Device", "gdkhost_iid_ID3D12Device", "SOURCED",
      "d3d12.h DEFINE_GUID(IID_ID3D12Device) {189819f1-1db6-4b57-be54-1821339b85f7}; data import" },
    { "xmem.dll", "XMemAllocDefault", "gdkhost_xmem_alloc_default", "SOURCED",
      "docs.xbox.com XMEMALLOC_ROUTINE" },
    { "xmem.dll", "XMemFreeDefault", "gdkhost_xmem_free_default", "SOURCED",
      "docs.xbox.com XMemFreeDefault" },
    { "xmem.dll", "XMemVirtualAlloc", "gdkhost_xmem_virtual_alloc", "SOURCED+OBSERVED",
      "docs.xbox.com XMemMapPhysicalPages example + memory-manager page; 14 calls e.g. 0x2F1FCCF" },
    { "xmem.dll", "XMemAllocatePhysicalPages", "gdkhost_xmem_allocate_physical_pages",
      "SOURCED+OBSERVED", "docs.xbox.com XMemMapPhysicalPages example; calls 0x2F29885/0x2F30699" },
    { "xmem.dll", "XMemFreePhysicalPages", "gdkhost_xmem_free_physical_pages", "SOURCED+OBSERVED",
      "docs.xbox.com XMemFreePhysicalPages; call 0x2F2749F" },
    { "xmem.dll", "XMemMapPhysicalPages", "gdkhost_xmem_map_physical_pages", "SOURCED+OBSERVED",
      "docs.xbox.com XMemMapPhysicalPages; calls 0x2F298D7/0x2F306E5" },
    { "xmem.dll", "XMemMapPhysicalPagesScatter", "gdkhost_xmem_map_physical_pages_scatter",
      "SOURCED", "docs.xbox.com XMemMapPhysicalPagesScatter: BOOL(PVOID* VirtualAddressArray, "
      "ULONG_PTR NumberOfPages, PULONG_PTR PageArray); NULL PageArray or a zero entry unmaps; "
      "no call site in the Psychonauts 2 receipt set, so signature only" },
    { "xmem.dll", "XMemTransferMemory", "gdkhost_refuse_xmem_transfer_memory",
      "OBSERVED+ASSUMED",
      "no public signature; tail jump 0x24399C (0, 0x4000000), result ignored by "
      "0x244BA5. Bound as REFUSED (no-argument E_NOTIMPL) so the ABI gate cannot "
      "stop boot; gdkhost_xmem_transfer_memory stays a diagnostic extension" },
    { "XAudio2_9.dll", "#2", "gdkhost_xaudio2_resolve_ordinal2", "SOURCED+OBSERVED",
      "local ordinal 2 = CreateAudioReverb; call 0xF6971B (rcx=&out)" },
    { "XAudio2_9.dll", "#4", "gdkhost_xaudio2_resolve_ordinal4", "SOURCED+OBSERVED",
      "local ordinal 4 = CreateFX; call 0xF6A7FB (FXEQ CLSID, &out, 0, 0)" },
    { "XAudio2_9.dll", "#5", "gdkhost_xaudio2_resolve_ordinal5", "SOURCED+OBSERVED",
      "local ordinal 5 = X3DAudioCalculate; calls 0xF6C5A3/0xF6CC4A/0xF6CD96 (5 args)" },
    { "XAudio2_9.dll", "#6", "gdkhost_xaudio2_resolve_ordinal6", "SOURCED+OBSERVED",
      "local ordinal 6 = X3DAudioInitialize; call 0xF68B11 (0x3F, xmm1, handle)" },
    { "AcpHal.dll", "ApuCreateHeap", "gdkhost_apu_create_heap", "SOURCED+OBSERVED",
      "docs.xbox.com ApuCreateHeap: HRESULT(UINT32 cached, UINT32 non-cached); "
      "calls 0xF773FA/0xF7BBB3/0x234250B" },
    { "AcpHal.dll", "ApuAlloc", "gdkhost_apu_alloc", "SOURCED+OBSERVED",
      "docs.xbox.com ApuAlloc: HRESULT(void**, APU_ADDRESS*, UINT32, UINT32, UINT32); "
      "flags 1/2 at 0x23425CA/0x2342678; APU_ADDRESS 32-bit" },
    { "AcpHal.dll", "ApuFree", "gdkhost_apu_free", "SOURCED", "docs.xbox.com ApuFree: void(void*)" },
    { "AcpHal.dll", "ApuHeapGetState", "gdkhost_apu_heap_get_state", "SOURCED+OBSERVED",
      "docs.xbox.com ApuHeapGetState: HRESULT(ApuHeapState*, UINT32 flags); ApuHeapState is five "
      "UINT32 fields = 0x14 bytes; xvalkyrie acphal.cpp apu_heap_state fills the same five dwords" },
    { "AcpHal.dll", "ApuMapApuAddress", "gdkhost_apu_map_apu_address", "SOURCED+OBSERVED",
      "docs.xbox.com ApuMapApuAddress: void*(APU_ADDRESS); 32-bit argument at 0x3616CD0" },
    { "AcpHal.dll", "ApuMapVirtualAddress", "gdkhost_apu_map_virtual_address", "SOURCED+OBSERVED",
      "docs.xbox.com ApuMapVirtualAddress: APU_ADDRESS(const void*); dword result at 0x361480C" },
    { "AcpHal.dll", "AcpHalCreate", "gdkhost_acphal_create", "SOURCED+OBSERVED",
      "docs.xbox.com AcpHalCreate: HRESULT(IAcpHal**), E_OUTOFMEMORY; all 3 Psychonauts 2 calls "
      "(0x2342727/0x2342990/0x3614198) HRESULT-checked. IAcpHal slot order and the 0x48-byte "
      "one-argument client allocation come from the xvalkyrie ACP client (GPL-3.0, src/acphal.c) "
      "and the console title Series X Enhanced boot findings (size only)" },
    { "AcpHal.dll", "AcpHalAllocateShapeContexts", "gdkhost_acphal_allocate_shape_contexts",
      "SOURCED+OBSERVED", "docs.xbox.com AcpHalAllocateShapeContexts: HRESULT(SHAPE_CONTEXTS*), "
      "E_INVALIDARG / E_OUTOFMEMORY / ACP_E_ALREADY_ALLOCATED (0x8AC80001) and SRC == PCM + XMA; "
      "all 3 Psychonauts 2 calls (0x2342564/0x2342819/0x361413C) HRESULT-checked" },
    { "AcpHal.dll", "AcpHalReleaseShapeContexts", "gdkhost_acphal_release_shape_contexts",
      "SOURCED", "docs.xbox.com AcpHalReleaseShapeContexts: HRESULT(void), ACP_E_NOT_ALLOCATED; "
      "no call site in the Psychonauts 2 receipt set" },
    { "AcpHal.dll", "AcpHalCreate (negative control)", "gdkhost_refuse_acphal_create", "ASSUMED",
      "kept only as a diagnostic refusal helper; no longer the bound entry point" },
    { "AcpHal.dll", "AcpHalAllocateShapeContexts (negative control)",
      "gdkhost_refuse_acphal_allocate_shape_contexts", "ASSUMED",
      "kept only as a diagnostic refusal helper; no longer the bound entry point" },
    { "xapu.dll", "XApuConnect", "gdkhost_xapu_connect", "OBSERVED",
      "call 0x36D4ECB HRESULT-checked (jns); six-dword input at +0x00/+0x04/"
      "+0x08/+0x0C/+0x10/+0x14, output block and handle slot; the GPL-3.0 "
      "xvalkyrie xapu_connect has the same layout. Real host decoder queue "
      "(src/acphal.c); the no-argument refusal below is a negative control" },
    { "xapu.dll", "XApuDisconnect", "gdkhost_xapu_disconnect", "OBSERVED",
      "client handle from XApuConnect; live-client registry rejects a stale "
      "handle without dereferencing freed memory" },
    { "xapu.dll", "XApuEnqueueCommand", "gdkhost_xapu_enqueue_command",
      "OBSERVED",
      "calls 0x36D495D/0x36D4A91/0x36D4B86: 0x18-byte command (type +0x00, "
      "stream +0x04, sequence +0x08, options +0x0C, context +0x10), count at "
      "R8; process output is written only after VirtualQuery validation" },
    { "xapu.dll", "XApuDequeueResult", "gdkhost_xapu_dequeue_result",
      "OBSERVED",
      "calls 0x36D50E3/0x36D522C/0x36D546F: zeroed 0x50-byte result block, "
      "type +0x00 and context +0x10 read back; empty queue returns the "
      "documented 0x8AC81001" },
    { "xapu.dll", "XApuGetResultCount", "gdkhost_xapu_get_result_count",
      "OBSERVED",
      "count is returned in EAX and through the optional total slot; a "
      "no-argument refusal would have returned 0x80004001 as a count" },
    { "xapu.dll", "XApuGetUtilization", "gdkhost_xapu_get_utilization",
      "OBSERVED",
      "xvalkyrie xapu_utilization: two dwords (available / maximum streams); "
      "not imported by the Psychonauts 2 testbed" },
    { "XCRDAPI.dll", "DStorageGetFactory", "gdkhost_dstorage_get_factory", "SOURCED",
      "public dstorage.h DStorageGetFactory(REFIID, void**); calls 0xF732E4/0xF7C87A do not test the HRESULT, so a real factory replaces the old refusal" },
    { "XCRDAPI.dll", "DStorageGetFactory (negative control)", "gdkhost_refuse_dstorage_get_factory", "ASSUMED",
      "kept only as a diagnostic refusal helper; no longer the bound entry point" },
    { "xg_xs.dll", "XGCreateTextureComputer", "gdkhost_refuse_xg_create_texture_computer",
      "OBSERVED", "calls 0x2F31CBA/0x2F3632B HRESULT-checked; refused E_NOTIMPL" },
    { "dxcompiler_xs.dll", "DxcCreateInstance", "gdkhost_dxc_create_instance",
      "SOURCED+ASSUMED", "dxcapi.h DxcCreateInstance(REFCLSID, REFIID, LPVOID*); calls "
      "0x2F3527A/0x2F352DD ignore the HRESULT (lazy global), so the host forwards to a real "
      "Windows dxcompiler.dll (System32 / GDKHOST_DXC_PATH / Windows Kits 10) and keeps the "
      "module and object lifetime intact; E_HOST_MISSING when no module exists, never E_NOTIMPL" },
    { "dxcompiler_xs.dll", "DxcCreateInstance (negative control)",
      "gdkhost_refuse_dxc_create_instance", "ASSUMED",
      "kept only as a diagnostic refusal helper; no longer the bound entry point" },
    { "GameChat2.dll", "(14 HRESULT-checked delay imports)", "gdkhost_refuse_gamechat2",
      "OBSERVED", "every call site tests eax with js; GameChatFailFastWithInform is a "
      "separate policy boundary (noreturn, so a returning refusal would land on the "
      "caller's int3; chat is not hosted)" },
    { "GameChat2.dll", "GameChatFailFastWithInform (policy boundary)", "-",
      "OBSERVED",
      "27 call sites: mov ecx, eax (HRESULT) + lea rdx, [string] + call + int3, "
      "so the function is noreturn. It is listed in boundaries.symbols, not as a "
      "refusal, and the loader records a named boundary stop" },
    { "GameInput.dll", "#1", "gdkhost_gameinput_resolve_ordinal1",
      "SOURCED+OBSERVED",
      "System32 GameInput.dll ordinal 1 == named GameInputCreate; the "
      "Psychonauts 2 import is ordinal 1; xvalkyrie registers #1 to the same "
      "factory. The resolver verifies pointer equality before returning the "
      "host factory" },
    { "XGameRuntime.dll", "XGameEvent* (wildcard)", "gdkhost_refuse_xgame_event_family",
      "OBSERVED",
      "only XGameEventWrite has a public signature (its own exact entry); the rest of "
      "the family is undocumented, so the old (const char*, const char*) wildcard binding "
      "was a guessed ABI that dereferenced argument registers. Refused with E_NOTIMPL from "
      "a no-argument stub; abi stays source" },
    { "XGameRuntime.dll", "XGameTelemetry* (wildcard)",
      "gdkhost_refuse_xgame_telemetry_family", "OBSERVED",
      "deprecated/undocumented family with no public signature; same guessed-ABI hazard as "
      "XGameEvent*, refused with E_NOTIMPL from a no-argument stub; abi stays source" },
    { "XGameRuntime.dll", "XErrorReport", "gdkhost_refuse_xerror_report",
      "OBSERVED+ASSUMED",
      "real xgameruntime.dll export but no public GDK signature; xvalkyrie models "
      "void(HRESULT, const char*) (GPL-3.0), a single reference is not proof. Bound as "
      "REFUSED (no-argument E_NOTIMPL) so the ABI gate cannot stop boot; "
      "gdkhost_xerror_report stays the diagnostic/ring-buffer form used by the "
      "runtime-provider seam" },
    { "XGameRuntime.dll", "XPackageUnmount", "gdkhost_refuse_xpackage_unmount",
      "ASSUMED",
      "not a public GDK name (the public unmount is XPackageCloseMountHandle, already "
      "exact) and no reference implementation. Bound as REFUSED (no-argument "
      "E_NOTIMPL); gdkhost_xpackage_unmount stays a diagnostic extension" },
    { "gdk-selftest.dll", "AbiGateProbe", "gdkhost_selftest_abi_gate_probe",
      "ASSUMED",
      "synthetic ABI-gate negative control: no console module and no observed import "
      "names it. The guest-loader fixture fx_abi_gate.exe imports it so the gate still "
      "has a map record with abi=source to refuse; the host probe takes no arguments "
      "and returns S_OK" },
};

const gdkhost_standin_info* GDKHOST_CALL gdkhost_standin_provenance(uint32_t index)
{
    if (index >= GDKHOST_COUNTOF(k_standins)) return NULL;
    return &k_standins[index];
}
