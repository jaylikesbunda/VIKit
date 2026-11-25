# PC runtime implementation checklist

Derived from the observed imports, the export surfaces, and the host probe in
`../maps/`. Each item names the symbols, the acceptance criterion, and the
failure mode if skipped.

Legend: **R** = must reimplement · **N** = safe no-op · **G** = real GPU work ·
**A** = real audio work · **I** = real I/O work · **X** = must refuse (boundary)

---

## Phase 0 — loader reality check (hours)

- [ ] **R/I** Replace the PE loader contract. Any module importing `xmem.dll` or
  `d3d12_xs.dll` cannot start on Windows. Confirm by running
  `python check/gdk_abi_check.py <module>`; expect `NEEDS-SHIM`.
  *Accept:* every ported binary imports only host-native modules, or the port's
  own modules.
- [ ] **R** Decide the module graph. A port does not ship `xmem.dll`/
  `d3d12_xs.dll`; it links the stub library or its own implementation.
  *Accept:* no shim DLL is named after a console system module.
- [ ] **X** Do not attempt to load the retail EXE. Verify the tree still has
  0 EXE. *Accept:* nothing in the port's build depends on
  `title.exe`.

## Phase 1 — memory (days)

- [ ] **R** Title allocator: `XMemAlloc` / `XMemFree` over a port arena
  (alignment, accounting, per-thread safety).
  *Accept:* allocate/free 1 GiB in a loop for 10 min with stable RSS; stats
  match allocation count.
- [ ] **R** Residency/query path used by BVH and FSR. If the port does not use
  those modules, compile them out.
  *Accept:* no call site passes a guessed `XMEM_ADDRESS_REGION`.
- [ ] **R** Budget policy: the console's physical/virtual split, SMT title-memory
  model and Lockhart/Anaconda budgets have no PC equivalent. Define a PC budget
  (VRAM-aware) and clamp asset streaming to it.
  *Accept:* no OOM on a 8 GB GPU profile; documented budget.
- [ ] **N** `XMemGetWorkingSetStatistics` may be dropped if FSR is dropped.
  *Accept:* feature gate, not a crash.

## Phase 2 — storage and VFS (days–weeks)

- [ ] **I** Content root + package-relative paths (`XPackageMount`,
  `XPackageGetMountPath`, `XPackageUnmount`).
  *Accept:* `G:\`-style console paths resolve through the VFS; no absolute
  console paths remain.
- [ ] **I** RPF9 mount for the port's own content (read-only), async I/O sized to
  the platform. *Accept:* streaming load times within 2× of console target.
- [ ] **I** Persistent local storage: the package declares 2048 MB PLS. Map it to
  a user-data directory with the same layout.
  *Accept:* settings/saves survive restart; path length limits tested.
- [ ] **N** `appdata0.rpf`-style seed data may be copied on first run.
- [ ] **X** Mounting the retail encrypted package or `gameos.xvd`.

## Phase 3 — graphics (weeks–months) **G**

- [ ] **G** `D3D12CreateDevice` on PC (`d3d12.dll`), feature level 12_0/12_1;
  choose adapter explicitly. *Accept:* device creation on the minimum supported
  GPU; clean device-removed handling.
- [ ] **G** Root signatures: forward `D3D12SerializeVersionedRootSignature` /
  `D3D12CreateRootSignatureDeserializer`. *Accept:* all shipped shader/root-sig
  blobs that are platform-neutral serialize identically.
- [ ] **G** Shader model / DXIL differences: console shaders may be Scarlett-
  targeted. Rebuild from source or ship PC DXIL.
  *Accept:* PSO creation succeeds for every material variant used in a test map.
- [ ] **G** Memory/residency: PC D3D12 residency (`ID3D12Device::MakeResident`)
  replaces Xbox title-memory residency.
  *Accept:* no residency stalls over a 10-minute traversal.
- [ ] **G** Ray tracing: implement `bvh.h` over DXR; **rebuild** BVH, do not
  consume `core_bvh4` BVH4 blobs. *Accept:* RT scene renders; fallback path when
  DXR is unavailable.
- [ ] **N/G** FidelityFX: link the PC SDK and route `ffx*` through the provider
  seam; otherwise render native. *Accept:* toggling upscaling never changes
  correctness, only resolution.
- [ ] **X** `ID3D12DeviceX` / `D3D12XBOX_*`: no emulation. Fail
  `E_NOINTERFACE` and take the PC path.

## Phase 4 — audio (days–weeks) **A**

- [ ] **A** XAudio2 2.9 engine: forward ordinal 1 (`XAudio2Create`).
  *Accept:* 48 kHz mixing graph runs; device-lost recovery works.
- [ ] **A** Voice graph: replace Xbox speaker/channel masks and processor
  indices with PC defaults; log masked bits.
  *Accept:* 5.1 and stereo downmix both correct.
- [ ] **A** Bink audio: through the licensed Bink provider, or route decoded
  PCM into XAudio2. *Accept:* A/V sync within one frame over 10 minutes.
- [ ] **N** Platform audio telemetry / chat capture (the package declares
  `microphone`); no-op unless the port implements voice.

## Phase 5 — networking (days) **I**

- [ ] **I** Link libcurl for `XCurl` (57 symbols identical). Keep
  `curl_global_init/cleanup` lifetime exactly once.
  *Accept:* HTTPS with the platform trust store; no custom CA bundle shipped.
- [ ] **I** Link upstream libHttpClient (MIT) for the 129 `HC*` symbols.
  *Accept:* HTTP + WebSocket integration test against a local server.
- [ ] **N** `HCTrace*`, `HCMock*`, `xcurl_global_*`: no-op.
- [ ] **X** Xbox Live token/signature paths. A port either uses its own backend
  with its own auth, or runs offline.

## Phase 6 — platform services (days)

- [ ] **R** Runtime lifetime: `XGameRuntimeInitialize/Uninitialize`, one-time
  init ordering (network/telemetry after graphics is fine; before is not).
  *Accept:* init/uninit 100× without handle or thread leaks.
- [ ] **R** Title identity: configure a port-owned id; never the retail
  `0x7952987A`. *Accept:* config-driven, asserted in tests.
- [ ] **N** Telemetry, analytics, error reporting: local log or nothing.
  *Accept:* no traffic to Xbox endpoints (verify with a proxy).
- [ ] **N** Achievements, presence, rich presence, cloud saves: absent.
  *Accept:* documented feature loss.
- [ ] **X** `XUserAddAsync`, `XUserGetTokenAndSignatureAsync`, `XStore*`,
  `XGameSave*`, `IXboxSRAManager::Attach`, ERA launch, catalog.

## Phase 7 — middleware (weeks, commercial)

- [ ] **R** Bink2: licence the PC SDK and back `gdkabi_bink_provider`, or drop
  video. *Accept:* no Scarlett Bink binary in the port.
- [ ] **R** Any other vendor middleware: obtain the PC build from the vendor.
- [ ] **X** Do not reverse-engineer codecs or container formats to avoid a
  licence.

## Phase 8 — conformance and shipping

- [ ] **R** Imports audit in CI:
  `python check/gdk_abi_check.py build\ --strict` must return 0 for every port
  binary. *Accept:* no `BOUNDARY`/`UNKNOWN` verdicts.
- [ ] **R** Stub selftest in CI (`tests/run_all.ps1`).
  *Accept:* 0 failures; boundary refusals asserted.
- [ ] **R** GPU matrix: min-spec, mid, high; DXR on/off; 8/12/16 GB VRAM.
- [ ] **R** Audio matrix: stereo, 5.1, 7.1, device hot-swap.
- [ ] **R** I/O matrix: HDD, SATA SSD, NVMe; case-sensitive path check.
- [ ] **X** Legal review of every shipped third-party binary and asset.

---

## What can be a no-op (with documented loss)

| Symbol group | Loss |
|---|---|
| `XGameTelemetry*`, `XGameEvent*`, `XSystemGetAnalyticsInfo` | no platform analytics |
| `XErrorReport` | no platform crash bucketing (write a local dump) |
| `HCTrace*`, `HCMock*`, `xcurl_global_*` | no library diagnostics / test doubles |
| `Bink*` when unlicensed | no video |
| `ffx*` when no provider | no upscaling |
| `XboxBvhBuilder::CpuValidateResultX` | no BVH debug validation |

## What always needs real behaviour

| Area | Why a no-op is wrong |
|---|---|
| `XMemAlloc/Free` | every subsystem allocates; a fake allocator corrupts state |
| `XPackageMount`/VFS | asset paths resolve through it |
| D3D12 device/queues/PSOs | nothing renders without it |
| XAudio2 engine + voices | silence, or a crash in the mixer |
| libcurl / libHttpClient | network features fail in confusing ways |
| Bink2 (if video is required) | missing frames, A/V desync |

## Suggested milestone order

1. Loader/import audit clean (Phase 0–1).
2. Boot to a loading screen with the VFS (Phase 2).
3. Render one frame and one audio buffer (Phase 3–4).
4. Stream a small map at target frame time.
5. Network stack + platform services.
6. Middleware licensing decisions.
7. Conformance matrix.
