# devicex-proxy

A self-written COM proxy around a real PC `ID3D12Device`, plus the static
inventory and ACCC/ACO analysis for the Xbox device extension observed in the
shipped FSR4 upscaler.

**Version 3** replaces the in-place vtable redirection with real COM wrappers,
places resources at raw guest GPU addresses through the gdk-host XMem GPU
registry, captures and substitutes pipeline states, and dispatches PresentX and
the frame-event calls to `tools/presentx-bridge`.  Version 2's Xbox call-shape
translations (STRICT / PROBE tiers) are unchanged.  See "Version 3" below.

**Version 3.4** adds the persistent hot-swappable shader cache
(`DEVICEX_SHADER_CACHE_DIR` / `--shader-cache`, `--allow-shape-stub` for
`NGG_SHAPE_V1` stubs) and a real public GFX10 T#/S# decode.  See "Version 3.4"
below.

The proxy makes the console-only path deterministic:

| call | result |
|---|---|
| standard `ID3D12Device*` method | forwarded to the wrapped device through a generated x86-64 thunk |
| `QueryInterface` for a device-family IID the wrapped device supports | returns the proxy |
| `QueryInterface` for an unknown / non-device IID | `E_NOINTERFACE` (`0x80004002`), logged |
| slot `+0x218` with `IID_ID3D12PipelineState` | `E_NOTIMPL` (`0x80004001`), logged, never forwarded |
| slot `+0x218` with an unknown IID | `E_NOINTERFACE`, logged |
| slot `+0x218` with a known PC protected-resource-session IID | forwarded to the public PC method that shares the slot |
| invalid pointer/IID/out arguments | `E_POINTER` (`0x80004003`), logged |

The call that the upscaler makes is:
`device->vtable[0x218](device, descriptor, &IID_ID3D12PipelineState, &out)`.
The proxy validates the descriptor, IID and out pointer, hashes the first
`min(size, 4096)` bytes of the blob, records the caller module and RVA, and
returns `E_NOTIMPL`.

## Version 3: real COM wrappers, XMem placement, PSO capture, PresentX

### Real COM wrappers

In Xbox-ABI mode every child object the proxy hands out is a **devicex COM
wrapper**, not the PC object with a redirected vtable:

| object | guest sees | PC slots | translated slots |
|---|---|---|---|
| `ID3D12CommandQueue` | wrapper | 0-18 forwarding thunks | 10 (unwrap + staging flush), 14, 15, 19-22/24-25/31 safe no-ops, 23 `SignalX`, 26 `GetDesc`, 30 `PresentX` |
| `ID3D12GraphicsCommandList` | wrapper | guest 0-27 forwarding thunks | 9, 10, 15-17, 25-27, 28-31 (→ PC 52-55), 32-55 (→ PC 28-51), 56-59 (PROBE only) |
| `ID3D12Resource` | wrapper | 0-16 forwarding thunks | 8/9 `Map`/`Unmap` (offset + dirty), 11 `GetGPUVirtualAddress` (guest VA) |
| `ID3D12DescriptorHeap` | wrapper | 0-10 | 9/10 return the handle in RAX (Xbox convention) |
| `ID3D12PipelineState` | wrapper | 0-7 | — (the create calls are captured on the device) |
| `ID3D12Device` | the proxy itself | 0-43 | 10, 11, 12, 14, 16-24, 27, 29, 36, 38, 41, 44, 48, 60, 62, 67, 76, 78-80, 86 |

The PC object keeps its own vtable, so the PC runtime may keep calling its own
slots on it (queue slots 19+, which the v2 in-place redirection could not
support).  `devicex_proxy_unwrap(guest)` returns the PC object,
`devicex_proxy_lookup_guest(proxy, real)` returns the wrapper, and
`devicex_proxy_is_wrapper(guest, &kind)` reports the kind.  Slots past the PC
interface of each object are logged `E_NOTIMPL` stubs.

The Xbox command-list layout is *not* the PC layout above slot 27 (SPEC
section 5.2), so the wrapper dispatches by guest slot: Xbox 28-31 (the query
methods) go to PC 52-55, Xbox 32-55 go to PC 28-51.  Xbox 56-59 are the
Fortnite-era positions and are forwarded only in PROBE, because the GTA-VI-era
layout may have shifted them by two (SPEC section 5.3).

Known limit: a method the proxy does not translate is a plain forwarding thunk,
so it takes **PC** objects.  A guest that passes a wrapped child to such a slot
would be passing the wrong object; every slot a title realistically uses with a
child object is translated (creators, views, copies, barriers, heaps, root
descriptors, VBV/IBV/SO, queries, bundles, indirect args).

### CreatePlacedResourceX and XMem

Device slot `+0x160` (44) is `CreatePlacedResourceX(va, pDesc, InitialState,
pClear, riid, ppv)` (SPEC section 2, MULTI-TB).  The proxy:

1. validates `riid` (`IID_ID3D12Resource`), the desc and the guest VA;
2. translates the Xbox desc fields (layout / flags / alignment) with the same
   STRICT / PROBE policy as the committed-resource paths;
3. resolves the VA through **`gdkhost_xmem_gpu_resolve`** and returns a wrapper
   over the host's backing `ID3D12Resource`, recording the guest VA, the
   allocation offset inside the backing resource, the allocation size, the
   host backend (staging vs CPU-visible) and the PC GPU VA;
4. refuses textures at a raw VA (`E_NOTIMPL`): the bytes are in an AMD GFX10
   swizzle and need `tools/detile`, which is not wired in.

Buffers are aliased directly.  Everything downstream uses the recorded range:

* `GetGPUVirtualAddress` on the wrapper returns the **guest** VA;
* `SetCompute/GraphicsRoot{ConstantBuffer,ShaderResource,UnorderedAccess}View`
  and the VBV/IBV/stream-output views translate a guest VA to
  `backing->GetGPUVirtualAddress() + (va - allocation_va)`;
* buffer SRV/UAV descriptors created on a placed view have `FirstElement`
  shifted by `offset / element_size` (structure stride, or the DXGI format's
  element size); an offset that is not a whole element, or a non-buffer view,
  is refused;
* `CopyBufferRegion` and `CopyTextureRegion` footprints add the allocation
  offset; `CopyResource` on a placed view is refused (a whole-resource copy of
  a sub-range is ambiguous);
* resource barriers are rewritten: the `StateBefore` of a placed resource is
  replaced by the state the PC backing resource is really in (gdk-host creates
  it in `COMMON`), and the tracked state is updated.  Per-resource PC state,
  the guest's initial state and the Xbox layout are readable through
  `devicex_proxy_resource_count/get`.

**CPU→GPU staging flush.** Before `ExecuteCommandLists` (and before
`PresentX`) the proxy flushes every pending XMem-backed resource whose host
backing is a staging mirror, through `gdkhost_xmem_gpu_flush` (and
`gdkhost_xmem_gpu_set_state` when available).  A CPU-visible (ReBAR) backing or
a UMA device needs no flush.  If a flush is needed and no host service is
bound, `ExecuteCommandLists` refuses with `E_NOTIMPL` instead of submitting
stale data.

### Host services

The proxy never links gdk-host or presentx-bridge.  `devicex_proxy_set_host`
takes a `devicex_host_services` struct with the exact `gdkhost_xmem_gpu_*` and
`pxb_*` signatures; `DEVICEX_AUTOLOAD_HOST=1` additionally lets the proxy bind
them from `gdkhost.dll` / `presentx_bridge.dll` if the process loads those.
Every feature whose service is missing refuses and logs; nothing is guessed.
`devicex_host_services.pxb_desc_size` carries the bridge's `sizeof(pxb_desc)`,
because presentx-bridge validates `desc.struct_size` exactly and its descriptor
has an append-only version-2 tail.

### PSO capture, translated-DXIL cache, dumps

`CreateGraphicsPipelineState` (slot 10), `CreateComputePipelineState`
(slot 11), the Xbox `+0x1F0` / `+0x1E0` shapes and the pipeline-state stream
(slot 86) all go through one capture path:

1. the shader `{pointer, size}` pairs are located in the descriptor/stream by
   scanning for readable DXBC containers (no struct-offset assumptions);
2. each stage is classified: PC-consumable (DXIL/SHEX/SHDR without `xbox.*`
   intrinsics), or **needs translation** (no PC part, or Xbox intrinsics);
3. `devicex_shader_hash` (FNV-1a 64) and the container MD5 are recorded with
   the caller module and RVA, the root signature (the proxy remembers the blob
   it created) and the returned PSO;
4. on a hit in the **translated-DXIL cache**
   (`devicex_proxy_set_dxil_cache`, hash → replacement container) the blob is
   substituted on a copy and the PSO is created from it;
5. on a miss the root signature, PSO desc, raw shader blobs, MD5 and caller RVA
   are written to `devicex_proxy_set_dump_dir` (default `DEVICEX_DUMP_DIR` or
   `devicex-dumps`) and the call is refused with `E_NOTIMPL` so the title's own
   fallback runs.

`DEVICEX_FLAG_DIAG_FALLBACK_SHADER` substitutes the self-authored diagnostic
compute shader (`tests/shaders/diag.hlsl`, compiled into
`include/devicex/devicex_diag_dxil.h`) for debugging.  It is clearly labelled:
the PSO is counted as `diag_fallback_psos`, and a frame presented after such a
PSO is counted as a diagnostic frame (`diag_fallback_presents`), never as a
rendered frame.

The pipeline-state stream walk reads the real PC
`D3D12_PIPELINE_STATE_STREAM_DESC` layout — a sequence of `{u32 type; payload}`
records with no size field, each 8-byte aligned, with the record size fixed by
the type (a table derived from `sizeof()` of the public `d3d12.h` structs, since
this file does not include the SDK header).  A self-describing Xbox shape
(`{u32 tag; u32 size; payload}`) is also accepted and converted to the PC layout
before it reaches the wrapped device.  Xbox tags 23 (AS) and 24 (MS) collide with
PC subobjects and are refused, while the Xbox stencil tag 26 carries a
`D3D12_DEPTH_STENCIL_DESC1` and is lowered to the PC `DEPTH_STENCIL1` subobject
(tag 21); a duplicate `DEPTH_STENCIL` (tag 11) is removed so D3D12 does not see
two depth-stencil states.  The Xbox stream entry is device slot 86 (`+0x2B0`), but
the wrapped PC device takes the same descriptor at `ID3D12Device2::
CreatePipelineState` (slot 47); that mapping is what lets a stream PSO actually
create against a real PC device.

### DXBC MD5

Patching the RTS0 flags invalidates the container checksum, so the proxy
recomputes it (`devicex_dxbc_rehash`: MD5 over the container with the 16
checksum bytes at +4 zeroed).  The value a compiler originally wrote is not
reproducible from the container alone — a D3D12 root-signature blob and a dxc
DXIL container were both checked against the zeroed-field rule and 20+ other
candidate rules without a match — so the field is rewritten as a consistent
digest of the patched bytes (which is what a consumer that verifies it would
compute).  PC drivers ignore the field.  `devicex_md5` passes the RFC 1321
vectors.

### PresentX and frame events

| call | slot | mapping |
|---|---|---|
| queue `SignalX(fence, value, flags)` | 23 | PC `Signal`; flags 0 and 0x08000000 accepted |
| queue `WaitX(fence, value)` | 15 | PC `Wait`; the Xbox slot is unmeasured, so only the PC shape is accepted (PROBE) |
| queue `PresentX(count, planes, params)` | 30 | `pxb_present_planes` |
| device `SetFrameIntervalX(output, us, period, flags)` | 78 | `pxb_set_frame_interval` (the output's adapter LUID is verified) |
| device `ScheduleFrameEventX(event, offset, signals, flags)` | 79 | `pxb_schedule_frame_event` (flags 1 = unschedule → interval 0) |
| device `WaitFrameEventX(event, timeout, ancillary, flags, token)` | 80 | `pxb_wait_frame_event` (`PXB_S_TIMEOUT` → `S_FALSE`, token 0) |

`PresentX` validates the plane record (72 bytes: token at +0, `ResourceCount`
at +8, `ppResources` at +0x10), refuses more than 2 planes, a `ResourceCount`
other than 1, a resource whose tracked state is unknown, a non-DIRECT queue and
(non-zero) unmeasured bytes past +0x18 in STRICT.  Planes are presented with
the PC resource, its tracked state and the token; a blank present maps to a
0-plane present.  The bridge always receives the **underlying PC** device and
queue.

### Boot-shape ABI prep (console title Series X Enhanced findings)

These are platform/RAGE ABI preparations from the console title Series X Enhanced boot
findings, not target title receipts:

* **`ID3D12CommandAllocator` slot 9 (`+0x48`, `SetOutOfMemoryCallback`)** is a
  real handler (`T-ALLOC-OOM-CALLBACK`), not a refusal.  RAGE calls it once per
  allocator (1,280+ times at boot).  It records `(callback, context)` on the
  wrapper and returns `S_OK`.  It is **never forwarded**: PC slot 9 of the same
  object is `ID3D12CommandAllocator1::SetBackgroundProcessingMode`, a different
  method with a different argument.  The callback is never invoked — the PC
  device reports allocation failure through `E_OUTOFMEMORY`, and calling an
  unmeasured console callback signature would be a guess.  Nothing is
  dereferenced, so a different argument shape cannot corrupt anything.
* **`QueryInterface` on a returned command list** (`T-LIST-QI`) is intercepted
  for `ID3D12GraphicsCommandList1..6` (and 7..10): the answer is the same
  devicex wrapper, and only when the wrapped PC object really supports that
  level, so a missing level still fails closed.  An unknown IID falls through to
  the PC object and returns `E_NOINTERFACE` (counted).  The measured Xbox
  `IID_ID3D12XboxDmaCommandList` (`30bc77b9-8379-4b25-95de-b8588c42275d`) is
  recognised and **refused**, because its console slot map (fill at 23,
  timestamp at 24) is not the public map.  The Xbox *CommandList6* IID value is
  not in our evidence, so it is not guessed: a host that measures it calls
  `devicex_proxy_set_xbox_list_iid` and `QueryInterface` then answers it locally
  (the PC List6 chain is served; Xbox-only extension slots still refuse).
  `devicex_proxy_list_iid_count/get` exposes the recognised table.
* **No fixed object/record caps.**  Every array that used to be a fixed 256 /
  1,024 entry table now grows on demand (`grow_array`, doubling, zeroed tail):
  the per-list resource reference array, the proxy flush-pending array, the
  layout records, the PSO records, the root-signature blobs, the translated-DXIL
  cache (no cap at all) and the live-proxy table.  Object counts were already
  unbounded (the wrapper registry is a linked list).  The device vtable covers
  256 slots (was 128) and a list wrapper always covers at least 160 slots (the
  Xbox list extension block runs to 148), so an unknown slot is refused instead
  of read out of bounds.  The acceptance suite creates **1,344 command
  allocators + 1,344 command lists** (2,688 live wrappers) and **1,100 layout
  records** in one proxy, and asserts the grown capacities.
* **Platform difference, logged:** the PC runtime allows only one command list
  in the recording state per allocator.  A console caller that opens several
  gets `E_INVALIDARG`, and the proxy now logs
  `T-LIST-PER-ALLOCATOR` with the open-list count instead of leaving the title
  with a bare HRESULT.  The boot-shape test therefore models the pool 1:1
  (1,344 lists over 1,344 allocators).

## Version 3.2: DXGI facade, descriptor shadows, CPU upload, tiled textures

Four opt-in integrations (all off by default, so a caller that sets no flag keeps
the version-3 behaviour).  Two of them are GPL-3.0 modules adapted from the
private Psychonauts 2 graphics-prep tree; their provenance is recorded separately
from the target title evidence in [`LICENSES/PROVENANCE.md`](LICENSES/PROVENANCE.md)
and the GPL text is in [`LICENSES/GPL-3.0.txt`](LICENSES/GPL-3.0.txt).

| flag | env | effect |
|---|---|---|
| `DEVICEX_FLAG_DXGI_FACADE` | `DEVICEX_DXGI_FACADE=1` | `QueryInterface(IDXGIDevice1)` returns a facade over the native adapter |
| `DEVICEX_FLAG_DESC_SHADOW` | `DEVICEX_DESC_SHADOW=1` | CBV_SRV_UAV / SAMPLER heaps get shadow memory below 4 GiB |
| `DEVICEX_FLAG_CPU_UPLOAD` | `DEVICEX_CPU_UPLOAD=1` | placed textures become committed DEFAULT shadows uploaded from guest memory |
| `DEVICEX_FLAG_TILED_TEXTURES` | `DEVICEX_TILED_TEXTURES=1` | Xbox-tiled placed textures are detiled by tools/texture-boot before upload |
| `DEVICEX_FLAG_SAFE_FEATURES` | `DEVICEX_SAFE_FEATURES=1` | `CheckFeatureSupport` reports RT/mesh/VRS tiers as NOT_SUPPORTED |
| `DEVICEX_FLAG_ALLOW_SHAPE_STUB` | `DEVICEX_ALLOW_SHAPE_STUB=1` | let the shader cache substitute `NGG_SHAPE_V1` shape stubs (`--allow-shape-stub`) |
| — | `DEVICEX_SHADER_CACHE_DIR` | load `<sha256>.dxil` + `<sha256>.meta` at create (no rebuild) |

### DXGI device / adapter / output facade

In Xbox-ABI mode, `QueryInterface` for `IID_IDXGIDevice1`, `IID_IDXGIDevice` or
`IID_IDXGIObject` on the device proxy returns a facade (`devicex_dxgi.cpp`) whose
`GetAdapter` is the genuine Windows adapter selected by the PC D3D12 device LUID.
The adapter, its factory (`GetParent(IID_IDXGIFactory1)`) and its outputs are
facades too:

* `IDXGIAdapter1::GetDesc` / `GetDesc1` delegate to the native adapter;
* `EnumOutputs(index)` returns an `IDXGIOutput` facade for `index < 1` (the
  console has one output) and `DXGI_ERROR_NOT_FOUND` beyond it; an output whose
  `IDXGIOutput` interface or `GetDesc` is unsupported fails closed;
* `EnumAdapters` / `EnumAdapters1` return adapter facades;
* `IDXGIAdapter2..4`, `IDXGIFactory2..7`, `IDXGIOutput1..6` and
  `CreateSwapChain` are refused (unmeasured for the console; the console path is
  PresentX, not a DXGI swap chain).  The facade's `IUnknown` is the device proxy,
  so identity is preserved.

`devicex_dxgi_set_max_outputs` changes the one-output limit.  No fallback
adapter is invented.

### Descriptor shadow heaps (GPL-3.0, `devicex_xdesc.cpp`)

For `CBV_SRV_UAV` and `SAMPLER` heaps the proxy allocates shadow memory below
4 GiB with the console descriptor stride (32 / 16 bytes), returns its address as
the console CPU **and** GPU handle (`GetDescriptorHandleIncrementSize` reports
32 / 16), and maps `Create*View` / `CreateSampler` handles onto the native heap
slots.  `CopyDescriptors(Simple)` and descriptor tables are mapped the same way.
Before `ExecuteCommandLists` the proxy decodes every dirty slot with
`GetWriteWatch`; a raw V# is decoded to a buffer view, a non-buffer T# to an
image view from the public GFX10 `SQ_IMG_RSRC_WORD0..7` layout, and a sampler
S# to a `D3D12_SAMPLER_DESC` from `SQ_IMG_SAMP_WORD0..3` (version 3.4).  A
descriptor the decoder refuses is traced (its raw words are recorded in a ring)
and a null view is written; the layout is never guessed.
`devicex_xdesc_set_decode_image/_sampler(0)` turns a decoder off (trace-only).

The device's Xbox flag byte at `+0x18` is kept nonzero while descriptor shadows
are on, so the title's inline `CreateConstantBufferView` /
`CopyDescriptorsSimple` paths call the proxy instead of writing shadow memory
behind it.  `devicex_proxy_set/get_device_flag_byte` exposes it.

### CPU upload of placed shadow textures (GPL-3.0, `devicex_cpuup.cpp`)

`CreatePlacedResourceX` for a non-RT/DS/UAV 2D/3D single-sample texture now
creates a **committed DEFAULT shadow** with the PC layout and tracks the guest
span with `devicex_cpuup_track` (exact `GetCopyableFootprints` offsets and
`RowPitch`; a span smaller than the footprint is refused).  Before
`ExecuteCommandLists` on a DIRECT queue the proxy uploads the changed
subresources; the first flush uploads all of them, later flushes only changed
ones (per-subresource 128-bit hash).  A title `CopyTextureRegionX` /
`CopyResourceX` into a tracked shadow marks it GPU-fed, suppressing uploads until
the guest bytes change again.  The proxy's barrier tracker is the authority on
the shadow's PC state and is pushed into the module before every flush.  Releasing
the wrapper untracks the shadow.  The resource record carries the guest span
(`xmem_size`), the resting state and the guest VA.

### Xbox-tiled placed textures and tools/texture-boot

An Xbox-tiled placed texture (`Layout` `0x100..0x1FF`) needs detiling.  With
`DEVICEX_FLAG_TILED_TEXTURES` the proxy creates the same committed DEFAULT
shadow, plans the PC footprint, and detiles the guest bytes into a linear
buffer that `devicex_cpuup` uploads.

The built-in detile service is **`tools/texture-boot/native`**: a small C port
of `tools/detile/gfx10.py`'s AddrLib subset (MIT; the in-tile equations are
generated from `tools/detile/gfx10_patterns.json`, itself generated from AMD's
`gfx10SwizzlePattern.h`).  `devicex_proxy_set_detile` overrides it with a host
callback; clearing the callback restores the built-in model.

| layout | AddrSwizzleMode | result |
|---|---|---|
| `0x101`/`0x102` | `SW_256B_S`/`_D` | supported for **single-mip** 2-D surfaces (the FSR4 shape); the 256 B mip tail is not modelled |
| `0x105` | `SW_4KB_S` | supported (the Scarlett 4 KB standard swizzle) |
| `0x106` | `SW_4KB_D` | supported |
| `0x108` | `SW_64KB_Z` | supported as AddrLib's `_D` model (the texture-boot mapping) |
| `0x109` | `SW_64KB_S` | supported |
| `0x10A` | `SW_64KB_D` | supported |
| `0x103` | `SW_256B_R` | refused by name (no 256 B rotated pattern in the public table) |
| `0x104`/`0x107`/`0x10B` | `SW_4KB_Z`/`_R`, `SW_64KB_R` | refused by name (depth/rotated modes) |
| `0x10D` | `SW_MISCDEF13` | refused by name (opaque layout) |
| `0x114`/`0x115`/`0x118`-`0x11B` | `*_X` | refused by name: XOR needs the console pipe/bank configuration |

The plan carries the exact console surface size (`tiled_size`), the named mode
and the PC upload subresource table (`offset`, `RowPitch`, `rows`, `row_size`),
so the detile service fills exactly what `GetCopyableFootprints` described.
`devicex_texboot_plan_for2`, `devicex_texboot_resolve` and
`devicex_texboot_detile_default` are the new C entry points; a host callback
may cover a layout the built-in model does not, in which case it owns the
footprint and the guest span is the only bound.  A
guest span smaller than the modelled console surface is refused with the two
numbers.  **`OpenExistingHeapFromAddress` is never used** for an
UNKNOWN-layout texture: the shadow is a real committed DEFAULT resource.

The acceptance suite tiles an RGBA8 64x64, a BC7 64x64 and a BC1 128x96 image
with the same native model, creates each as a placed-at-VA `Layout 0x105`
texture through the proxy, uploads it, copies the shadow to a readback buffer
and compares every row: **non-corrupted readback on the RTX 3060 and on WARP**.

### New exports

`devicex_proxy_set_detile`, `devicex_proxy_get_detile`,
`devicex_proxy_set_device_flag_byte`, `devicex_proxy_get_device_flag_byte`,
`devicex_proxy_integration_stats_get` (descriptor heaps, flushes, decodes,
traces, upload tracks/flushes/untracks/GPU writes, tiled shadows/refusals, DXGI
facades, the flag byte).  The GPL modules expose their own
`devicex_xdesc_*` / `devicex_cpuup_*` / `devicex_dxgi_*` / `devicex_texboot_*`
APIs in `include/devicex/`.

### Remaining refusals / gaps (version 3.2)

* Non-buffer T# and sampler S# layouts are decoded from the **public GFX10**
  `SQ_IMG_RSRC_WORD0..7` / `SQ_IMG_SAMP_WORD0..3` field order (version 3.4).
  A descriptor the decoder refuses (unknown IMG_FORMAT, reserved DST_SEL,
  unregistered base VA, shape/resource mismatch, border-colour register,
  FORCE_UNNORMALIZED) is traced and gets a null view.
* Xbox-tiled textures are detiled by `tools/texture-boot/native` (see version
  3.3); 256 B and XOR swizzles remain refused by name.
* The committed-buffer V# registry key is the PC GPU VA (an assumption); a title
  whose V# names a different address shows up as `unknown` in the xdesc stats.
* The T# base address for a placed texture is the placed VA (an assumption).
* `IDXGIOutput1..6`, `IDXGIAdapter2..4`, `IDXGIFactory2..7` and DXGI swap-chain
  creation are refused.
* CPU upload is one DIRECT queue and one device, as in the source module; the
  guest row pitch is the PC `RowPitch` (the module's open risk).
* A C++/PC caller that reads `GetCPUDescriptorHandleForHeapStart` through the PC
  interface gets the PC `sret` convention; the shadow handle is the Xbox `RAX`
  convention.  Console callers use the latter.

## Version 3.4: persistent shader cache, real public GFX10 T#/S# decode

Two additive changes.  The default behaviour of the rest of the proxy is
unchanged.

### Persistent hot-swappable shader cache

`tools/shader-translate/shader_cache.c` (compiled into the host by `build.ps1`)
is now wired into the proxy.  A directory of

```
<cache>/<code_sha256>.dxil   DXIL container
<cache>/<code_sha256>.meta   96-byte SHDXC01 sidecar (container FNV-1a 64)
<cache>/index.json           audit manifest, never read at runtime
```

is loaded with `devicex_proxy_load_shader_cache(proxy, dir, flags)`; the valid
entries are installed as the translated-DXIL cache (`devicex_proxy_set_dxil_cache`
row layout).  Adding, replacing or deleting one file is picked up by
`devicex_proxy_refresh_shader_cache()` and by the automatic re-scan before each
PSO capture (throttled to 250 ms) — **no C rebuild**.

| entry point | effect |
|---|---|
| `DEVICEX_SHADER_CACHE_DIR=<dir>` | loads the directory at `devicex_proxy_create()` |
| `--shader-cache <dir>` (test host) | loads the directory after create |
| `devicex_proxy_refresh_shader_cache` | re-scans now |
| `devicex_proxy_shader_cache_stats` | open / entries / refreshes / add / change / remove / shape stubs |

Installed cache generations are kept alive until destroy, so a capture that is
mid-read never sees freed replacement bytes.

**NGG shape stubs are opt-in.** `ngg_ms.py`'s native NGG fallback stamps
`NGG_SHAPE_V1`, `gate=ngg-shape-v1`, `semantic_equivalence=false`: a shape/PSO
stub, not a semantic translation.  `pso_cache.py build` records that as meta
flag `0x4`; the proxy skips such an entry unless `--allow-shape-stub`
(`DEVICEX_FLAG_ALLOW_SHAPE_STUB` / `DEVICEX_ALLOW_SHAPE_STUB=1`) is set, and
reports the skipped count.  The `shader_cache.c` side enforces it with
`SC_FLAG_ALLOW_SHAPE_STUB` + `sc_cache_skipped_shape_stubs`.

### Real public GFX10 T#/S# decode (`devicex_xdesc.cpp`)

`devicex_xdesc_decode_tdesc()` / `devicex_xdesc_decode_sdesc()` implement the
public field order (Mesa `gfx10-rsrc.json`, MIT):

| word | fields |
|---|---|
| T# WORD0 | `BASE_ADDRESS_LO[31:0]` |
| T# WORD1 | `BASE_ADDRESS_HI[7:0]`, `MIN_LOD[19:8]`, `FORMAT[28:20]`, `WIDTH_LO[31:30]` |
| T# WORD2 | `WIDTH_HI[11:0]`, `HEIGHT[27:14]`, `RESOURCE_LEVEL[31]` |
| T# WORD3 | `DST_SEL_X/Y/Z/W`, `BASE_LEVEL[15:12]`, `LAST_LEVEL[19:16]`, `SW_MODE[24:20]`, `BC_SWIZZLE[27:25]`, `TYPE[31:28]` |
| T# WORD4 | `DEPTH[12:0]`, `BASE_ARRAY[28:16]` |
| S# WORD0 | `CLAMP_X/Y/Z`, `MAX_ANISO_RATIO`, `DEPTH_COMPARE_FUNC`, `FORCE_UNNORMALIZED`, `FILTER_MODE` |
| S# WORD1 | `MIN_LOD[11:0]`, `MAX_LOD[23:12]` |
| S# WORD2 | `LOD_BIAS[13:0]` (signed 1/256), `XY_MAG_FILTER`, `XY_MIN_FILTER`, `Z_FILTER`, `MIP_FILTER` |
| S# WORD3 | `BORDER_COLOR_PTR[11:0]`, `BORDER_COLOR_TYPE[31:30]` |

* base VA = `BASE_ADDRESS_LO | BASE_ADDRESS_HI<<32`, kept in the 48-bit console
  VA space (the descriptor field is 40 bits);
* `IMG_FORMAT` (9 bits) maps to `DXGI_FORMAT` for the formats DXGI has; the
  rest are refused by number;
* `TYPE` maps 1D / 2D / 3D / CUBE / 1D_ARRAY / 2D_ARRAY / 2D_MSAA /
  2D_ARRAY_MSAA to the matching `D3D12_*_VIEW_DESC` dimension (CUBE requires a
  6-slice resource, MSAA takes its sample count from `LAST_LEVEL`);
* base/last level become `MostDetailedMip`/`MipLevels` (UAV `MipSlice`),
  `BASE_ARRAY`/`DEPTH` become `FirstArraySlice`/`ArraySize` (UAV `WSize` for 3D);
* `SW_MODE` is named (`SW_LINEAR`, `SW_4KB_S`, ...) and `DST_SEL` becomes the
  D3D12 `Shader4ComponentMapping`;
* S# `CLAMP_*` → address mode, filters → `D3D12_FILTER` (anisotropic,
  comparison, minimum/maximum reduction), `MIN/MAX_LOD` → float LOD,
  `LOD_BIAS` → `MipLODBias`, `BORDER_COLOR_TYPE` → the border colour.

The decoder runs in every tier; `devicex_xdesc_set_decode_image/_sampler(0)`
restores trace-only, and the old `set_assume_*` names are aliases.

## Version 3.3: frame pacing, PresentX rects, queue audit, safe features, dirty pages

Six changes, all additive.  Defaults are unchanged except where a call used to
deadlock or refuse a shape the evidence names.

### PresentX source/destination rects

The plane record is the public `D3D12XBOX_PRESENT_PLANE_PARAMETERS` shape
(72 bytes; also the layout xvalkyrie's `present.cpp` declares):

| offset | field | proxy handling |
|---|---|---|
| +0x00 | `Token` (u64) | forwarded |
| +0x08 | `ResourceCount` | must be 1 |
| +0x10 | `ppResources` | the proxy resource |
| +0x18 | `pSrcViewRects` (`D3D12_RECT*`) | one rect: zero = whole resource, otherwise validated against the resource and forwarded |
| +0x20 | `pDestPlacementBase` (`D3D12XBOX_VIEW_RECT*`, four normalised floats) | converted to canvas pixels and forwarded; `(0,0,1,1)` (full viewport) is accepted |
| +0x28 | `ColorSpace` | 0 forwarded; 12 (HDR10) accepted and logged (the bridge has no HDR path); others refused by value |
| +0x2C | `ScaleFilter` | 0 = point, 1 = linear → `PXB_PLANE_FILTER_LINEAR`; others refused by value |
| +0x30/+0x38 | `ExtendedDescCount`/`pExtendedDescs` | non-zero refused (no measured meaning) |
| +0x40 | `Flags` | non-zero refused |

The old STRICT refusal of every byte past +0x18 is gone: a non-zero
full-viewport rect is a normal console shape, not an unknown.  A rect outside
the resource, a non-normalised placement, an unknown colour space or scale
filter still fails closed with the field named.

### Display-flip frame event (ScheduleFrameEventX event 2)

`ScheduleFrameEventX(2, 0, pList, 0)` takes a
`D3D12XBOX_SCHEDULE_FRAME_OBJECT_LIST { UINT32 Count; HANDLE* pObjects }`
(SPEC section 7.1 / XCL).  The proxy duplicates the handles and **signals them
from `PresentX` after the bridge presents**, which is what makes a title's
`WaitForSingleObject(flip)` return instead of deadlocking.  `flags 1`
unschedules (the duplicates are closed).  A non-zero offset, a NULL list, more
than 64 handles or unreadable handles are refused.  Event 0 (origin) still maps
to `pxb_schedule_frame_event`; other event ids are refused.

### GetFrameStatisticsX (device slot 81, +0x288)

`GetFrameStatisticsX(token, kinds, pCount, pRecords)` builds 0x38-byte
`D3D12XBOX_FRAME_STATISTICS` records from the bridge's
`pxb_get_frame_statistics` (the proxy mirrors `pxb_frame_statistics`, 152
bytes; a bridge whose record size differs returns `E_INVALIDARG` and the call
refuses).

* `pCount` is capacity in / records out; `token 0` is `E_INVALIDARG`.
* `kinds` bits outside `0x00111103` are `E_INVALIDARG` (SPEC section 7.1).
* An unknown token (not the last presented frame) is `S_FALSE` with 0 records.
* Kinds produced: `0x1` frame interval, `0x2` frame event, `0x100` GPU duration
  (partial: `S_FALSE`, no host duration), `0x1000` presenting, `0x10000`
  display (sync/flip QPC at +0x10/+0x18, which is what Frosty reads).

### Queue slots 19-29 (audit against xvalkyrie's d3d12x `device.cpp`)

| slots | meaning (evidence) | proxy |
|---|---|---|
| 19-22, 24-25 | PIX capture / `SuspendX` / `ResumeX` / `InsertWaitOnPresentX` family; xvalkyrie installs an S_OK no-op and OMK warns the PC runtime calls its own 19-24 on the real queue | S_OK no-op, logged once per slot, nothing dereferenced |
| 23 | `SignalX` | PC `Signal` (unchanged) |
| 26 | `GetDesc` | forwards to the PC `GetDesc` at slot 18 (PC hidden-result convention) |
| 27-29 | page-mapping methods, semantics unknown | logged `E_NOTIMPL` (fail closed) |
| 30 | `PresentX` | bridge (unchanged) |
| 31 | `SetHDRToneMapperX` | S_OK no-op (the picture goes to the display as the title made it) |

### Opt-in safe feature floor (device slot 13)

`DEVICEX_SAFE_FEATURES=1` / `DEVICEX_FLAG_SAFE_FEATURES` makes
`CheckFeatureSupport` query the real device and then overwrite the tier in
`D3D12_FEATURE_DATA_D3D12_OPTIONS5` (`RaytracingTier`),
`D3D12_FEATURE_DATA_D3D12_OPTIONS6` (`VariableShadingRateTier`) and
`D3D12_FEATURE_DATA_D3D12_OPTIONS7` (`MeshShaderTier`) with
`D3D12_*_TIER_NOT_SUPPORTED`.  Every other feature query is forwarded
unchanged, and without the flag the device's own answer is returned.  On the
RTX 3060 the test observes `RaytracingTier 12 -> 0`, so the patch is not
vacuous; on WARP the raw value is already 0.

### Dirty-page staging flush (MEM_WRITE_WATCH / GetWriteWatch)

Before `ExecuteCommandLists` and `PresentX` the proxy still flushes every
pending XMem staging resource, but now:

1. it calls `GetWriteWatch(WRITE_WATCH_FLAG_RESET)` on the guest span;
2. if the span was allocated with `MEM_WRITE_WATCH`, it merges the returned
   pages into contiguous allocation-relative ranges and calls
   `gdkhost_xmem_gpu_flush(range, size)` for each (gdk-host rounds to 512
   bytes internally);
3. if the span was **not** allocated with `MEM_WRITE_WATCH` (the common case
   until a host asks XMem for it), or the page list would exceed 65536 pages,
   it keeps the whole-resource flush.

Counters (`devicex_integration_stats` version 2): `xmem_dirty_flushes`,
`xmem_dirty_ranges`, `xmem_write_watch_fallbacks`, `safe_feature_queries`.  The acceptance test
allocates a 256 KiB `MEM_WRITE_WATCH` span, touches two pages, and observes two
4 KiB flushes and no fallback; a plain span observes one whole-span flush and
one fallback.

### Version 3.3 tests

The acceptance suite adds: the tiled witness (RGBA8/BC7/BC1), the named mode
refusals, the exact-footprint gate, the host-callback override and plan fields,
PresentX rect acceptance/refusals, the flip-event signal, `GetFrameStatisticsX`
(against the double and, with `-WithPresentX`, the real bridge), queue slots
19-29/31, the safe-feature floor (flag and environment), and the dirty-page
flush with its fallback.  Counts are in "Build and test" below.

### Remaining traps (version 3.3)

* The dirty-page path only helps when the guest allocation carries
  `MEM_WRITE_WATCH`.  gdk-host's `XMemVirtualAlloc` passes the bit through when
  the title asks for it; a host that wants the bandwidth must allocate that
  way.  Otherwise the whole-resource fallback is used (correct, more traffic).
* The 256 B modes are single-mip only (no 256 B mip tail) and are verified by
  the native round trip and the end-to-end witness, not by the Python oracle
  (`gfx10.py` refuses 256 B).  `SW_256B_R` and the XOR (`_X`) modes are still
  refused by name.
* `ColorSpace 12` (HDR10) is presented through the bridge's SDR canvas: the
  colour values are not tone-mapped.
* The `0x100` GPU-duration kind is reported as partial (`S_FALSE`) with a zero
  duration; presentx-bridge has no GPU-timestamp query.
* The flip event only accepts offset 0 and at most 64 handles; the
  `pSignaledObjectIndex` word of a WAIT list is not written.

### Version 3.4 tests and traps

The acceptance suite adds 70 checks:

* 10 inline-PM4 layout checks (`tests/wrapper_checks.inc`,
  `run_inline_pm4_checks`): the console object record is a contract —
  `devicex_proxy_wrap_layout()` publishes it, `offsetof(real) == 0x600` is a
  compile-time assert and a run-time check that `+0x600` holds the real PC
  object; `+0x08..+0x5FF` is zero-filled on a fresh child wrapper; and a
  32-byte write at `+0x540` (what a title's `SetPipelineState` copies on the
  console) changes nothing else — the PC pointer, the proxy's counters and a
  forwarded slot keep working and the bytes the title wrote stay intact.

* 48 public-GFX10 descriptor checks (`tests/descriptor_checks.inc`): the pure
  `devicex_xdesc_decode_tdesc/_sdesc` on hand-built 2D, 2D_ARRAY, CUBE,
  1D/3D/2D_MSAA/2D_ARRAY_MSAA words and the refusal paths; then a real shadow
  descriptor heap holding a 2D, a 2D_ARRAY and a CUBE T# plus an S#, decoded
  into native views with **zero debug-layer errors**; an unregistered base VA
  and a border-REGISTER S# are refused by name and still produce zero errors.
* 12 shader-cache checks (`tests/shader_cache_checks.inc`): load, live add,
  live remove, the `NGG_SHAPE_V1` skip/allow gate, close, and
  `DEVICEX_SHADER_CACHE_DIR` at create.

Traps / limits:

* `SW_MODE` is named from the public AddrLib indices; an unnamed index keeps
  its number (`SW_MODE_<n>`).  The decoder does not claim the *tile pattern*.
* `BORDER_COLOR_TYPE 3` (REGISTER) cannot be decoded from the S#: the colour
  lives in the border-colour table.  It is refused by name (null sampler), not
  guessed.
* `FORCE_UNNORMALIZED` has no D3D12 sampler equivalent; such an S# is refused.
* The T# descriptor names a **40-bit** byte address (BASE_ADDRESS_LO +
  BASE_ADDRESS_HI<<32) inside the 48-bit console VA space; the decoder keeps
  the 64-bit value and masks it to 48 bits.
* `DEPTH` is treated as the last slice/layer (Mesa's gfx9+ comment), so a 3D
  view uses `WSize = DEPTH+1` and an array view `ArraySize = DEPTH-BASE_ARRAY+1`.
* The device forwarding thunk now takes the PC object offset as a parameter:
  the device proxy reads `real` at `+0x08`, a child wrapper at `+0x600`.  The
  previous shared thunk read `+0x600` for both, which is out of the device
  proxy object.
* A cache entry is a validated container, not a translation claim; the
  `.meta` container hash is not a signature.

### Runtime trace (`--trace <path>`)

`devicex_proxy_create()` reads `RUNTIME_TRACE_PATH` (then `PSOX_TRACE_PATH`,
then `RT_TRACE_PATH`) with `GetEnvironmentVariableA` — not `getenv`, because
the CRT snapshots the environment at startup and `guest-loader --trace` sets
the variable after that. When it is set, the proxy links `tools/runtime-trace`
(`src/runtime_trace.c`, compiled as C11) and opens the path with
`RT_FLAG_APPEND`, so its events land beside the loader's in one `trace.jsonl`.

| event | where |
|---|---|
| `proxy.create` | `devicex_proxy_create`, before the vtable is installed |
| `slot.refuse` / `slot.translate` | `proxy_log` — every refusal and translation the proxy logs |
| `pso.create` | `pso_record_success` (PC graphics/compute, Xbox `+0x1E0`/`+0x1F0`, stream `+0x2B0`) |
| `pso.miss` | `pso_resolve`, at the translated-DXIL cache miss (hash, stage, why, dump path) |
| `cmdlist.execute` | `queue_execute` (queue type, list count, HRESULT) |
| `presentx.present` / `presentx.refuse` / `presentx.occluded` | the PresentX slot 30 handler |
| `device.removed` | device slot 37 `GetDeviceRemovedReason`, and any `DXGI_ERROR_DEVICE_REMOVED`/`_RESET` from `ExecuteCommandLists` or `PresentX` |
| `proxy.destroy` | `proxy_release` |

Crash safety: one unbuffered `WriteFile` per line. The proxy flushes every 32
events, on `device.removed`, on a `PresentX` failure and on destroy; the
loader's VEH/UEF call `rt_flush()` on the same file (FlushFileBuffers is
per-file, not per-handle). The proxy deliberately does not install its own
VEH/UEF, so the loader's report-on-crash chain is untouched.

19 acceptance checks (`tests/trace_checks.inc`, `run_trace_checks`) prove it:
the file exists with non-zero lines, every line is one complete JSON object,
a pre-seeded `guest-loader/loader.start` line survives (two writers, one file),
and `proxy.create`, `slot.refuse`, `slot.translate`, `pso.create`,
`cmdlist.execute`, `proxy.destroy`, `trace.stop` and `device.removed` are all
present. The `device.removed` check uses a throw-away device
(`ID3D12Device5::RemoveDevice`) so the shared device stays usable.

## Xbox translation (v2)

Config flags (all off by default, so existing callers keep v1 behaviour plus
stricter argument-shape checks at `+0x1F0` / `+0x260`):

| flag | env | effect |
|---|---|---|
| `DEVICEX_FLAG_XBOX_ABI` | `DEVICEX_XBOX_ABI=1` | caller is Xbox code: device slots 44+ follow the Xbox layout, child objects are returned as devicex COM wrappers, `+0xC8` takes `(pResult, this, ...)` |
| `DEVICEX_FLAG_PROBE` | `DEVICEX_PROBE=1` | PROBE tier: also apply single-source / assumed translations, each logged `[probe]` |
| `DEVICEX_FLAG_IGNORE_ENV` | | ignore the environment variables |
| `DEVICEX_FLAG_PSO_DUMP` | | also dump PSOs that were accepted |
| `DEVICEX_FLAG_DIAG_FALLBACK_SHADER` | | diagnostic fallback shader on a cache miss (never a rendered frame) |
| `DEVICEX_FLAG_PRESENTX_HEADLESS` | `DEVICEX_PRESENTX_HEADLESS=1` | headless presentx-bridge target |
| `DEVICEX_FLAG_PRESENTX_VSYNC` | | vsync present |
| `DEVICEX_FLAG_PRESENTX_READBACK` | `DEVICEX_PRESENTX_READBACK=1` | read back every presented frame (frame hash) |
| `DEVICEX_FLAG_IGNORE_ENV` | | ignore the environment variables |
| — | `DEVICEX_AUTOLOAD_HOST=1` | bind gdkhost.dll / presentx_bridge.dll if present |
| — | `DEVICEX_DUMP_DIR` | PSO miss dump directory |

Tiers: **STRICT** = OBSERVED (our capture / disassembly) or DOC (public
Microsoft docs) evidence, or SPEC.md facts at MULTI confidence.  **PROBE** adds
SINGLE / ASSUMED ones.  Unknown slots always refuse; a call whose argument
shape does not fit the PC slot is never forwarded.

The full table (id, slot, Xbox shape, PC target, tier, provenance) is compiled
into the library (`devicex_translation_count/get`) and printed by
`tests/dump_translations.cpp`; the current copy is
`extract/vice-parity/d3d12x/translations-table.md`.

New exports (all additive): `devicex_proxy_get_stats`,
`devicex_proxy_layout_count/get` (Xbox texture layouts seen, for `tools/detile`),
`devicex_translation_count/get`, `devicex_root_signature_flags` (policy helper
for hosted `D3D12Serialize*RootSignature`), `devicex_dxil_xbox_intrinsics`
(LLVM-bitstream scan of a DXIL part for `xbox.*` intrinsics; agrees with
`dxc -dumpbin` on all 52 XboxBvhBuilder containers, `tests/dxil_scan.cpp`), and
from version 3: `devicex_proxy_set_host`, `devicex_proxy_get_host`,
`devicex_proxy_unwrap`, `devicex_proxy_lookup_guest`,
`devicex_proxy_is_wrapper`, `devicex_proxy_resource_count/get`,
`devicex_proxy_pso_count/get`, `devicex_proxy_set_dxil_cache`,
`devicex_proxy_load_shader_cache`, `devicex_proxy_refresh_shader_cache`,
`devicex_proxy_shader_cache_stats`, `devicex_xdesc_decode_tdesc`,
`devicex_xdesc_decode_sdesc`, `devicex_proxy_set_dump_dir`,
`devicex_shader_hash`, `devicex_md5`,
`devicex_dxbc_md5`, `devicex_dxbc_rehash`, `devicex_proxy_presentx_stats_get`.

MSVC: the source maps `_ReturnAddress()` itself; no forced include is needed.

## Build and test

```powershell
cd tools\devicex-proxy
powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1
# optional: link the real presentx-bridge for an end-to-end frame
powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1 -WithPresentX
# inner loop: compile only the proxy translation units, incremental, < 3 s
powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1 -ProxyOnly
```

`-ProxyOnly` is the fast compile loop: it builds `out\proxyonly\*.o` from the
proxy's own translation units, skips the DXIL regeneration, the test executable
and both backend runs, and skips any object newer than its source and every
header.  A no-op invocation is ~0.01 s and a one-file edit ~2.0-2.2 s; the
script exits 2 if an incremental rebuild exceeds the 3 s budget.  It uses `-O0`
on purpose: `devicex_proxy.c` is ~8k lines and takes 4.5 s at `-O2`.  The
acceptance build below is still `-O2` and remains the warning gate.

The script compiles a self-authored DXIL compute shader and the diagnostic
fallback shader with `dxc.exe`, builds `out\test_devicex_proxy.exe`, runs it on
the RTX 3060 and WARP, and runs the raw-PC control. `-SkipDXIL` reuses the
committed `tests\shaders\compute_dxil.h` and
`include\devicex\devicex_diag_dxil.h` instead of recompiling the HLSL.  It
writes:

* `out\results-rtx.json`, `out\results-warp.json` — **516 checks on WARP, 518
  on the RTX 3060** (40 base + 65 Xbox translation + 152 wrapper/XMem/PSO/
  PresentX, which includes the 10 inline-PM4 layout checks + 53 boot-shape +
  146 integration + 48 public-GFX10 T#/S# descriptor + 12 shader-cache;
  integration is 148 on hardware where the adapter has an output;
  **523/525** with `-WithPresentX`, which adds seven checks against the real
  bridge).  `out\results-*-px.json` and `out\results-*-plain.json` keep both
  runs side by side.
* `out\test-rtx.txt`, `out\test-warp.txt` — console logs
* `out\control-rtx.txt`, `out\control-warp.txt` — raw PC slot `+0x218` control

Expected: **516/516 checks on WARP and 518/518 on the RTX 3060** (523/525 with
`-WithPresentX`), `bit_identical=true`, `debug_layer_active=true` with **zero
debug-layer errors** (including the synthetic T#/S# views), and the raw control
returning a non-`E_NOTIMPL` result (`0x80070057 E_INVALIDARG` on this machine)
or crashing.  The control proves the proxy's refusal is not what the unwrapped
PC device does.

The D3D12 debug layer needs the OS "Graphics Tools" optional feature
(`System32\d3d12SDKLayers.dll`).  When present, the build passes
`--require-debug-layer` and the suite requires zero debug-layer errors across
all translated calls; when absent the results record `debug_layer_active=false`
and that check is reported as vacuous.  `-NoDebugLayer` (or
`--no-debug-layer`) keeps the layer off for hosts where the installed layer
faults inside `d3d12SDKLayers.dll` while a plain PC object is released; the
same check is then reported as vacuous.

The wrapper / placement / PSO / PresentX checks use test doubles that implement
the exact `gdkhost_xmem_gpu_*` and `pxb_*` ABIs, so the dispatch logic is
checked without loading either library; `-WithPresentX` links
`tools\presentx-bridge\build\mingw\libpresentx_bridge.a` and additionally
composes a real headless frame and checks its SHA-256 frame hash.

## Static inventory

`inventory\slotmap.py` builds the observed Xbox slot map (argument counts,
IIDs, struct writes, value-return use) from static disassembly;
`inventory\xdis.py` prints a window around an RVA; `inventory\dxil_xbox_ops.py`
lists `xbox.*` DXIL intrinsics with `dxc -dumpbin`.


`inventory\inventory.py` scans all 16 shipped DLLs, tracks vtable provenance,
and classifies each slot against the public Windows SDK vtable order.
`inventory\gen_slot_tables.py` regenerates the slot tables from `d3d12.h`.

```powershell
python tools\devicex-proxy\inventory\gen_slot_tables.py
python tools\devicex-proxy\inventory\inventory.py `
  --target <your-package> --include '*.dll' --out extract\devicex
python tools\devicex-proxy\inventory\xbox_surface.py `
  --target <your-package> --out extract\devicex
```

To rerun on an authorised EXE:

```powershell
python tools\devicex-proxy\inventory\inventory.py `
  --target <path-to-exe> --out <out-dir>
```

The scanner distinguishes a real vtable dispatch (`mov reg,[obj]; call
[reg+slot]`) from a direct function-pointer field (`call [obj+slot]`). The
latter is reported only with `--all`; Bink2Scarlett's two `+0x218` field calls
are the negative control for that distinction.

The static inventory helpers and their generated tables stay in the local
analysis workspace: they cite call-site evidence from a shipped binary, so the
public tree ships the proxy source, headers, authored HLSL and acceptance tests
instead. Where the helpers are present, their defaults point at a local
workspace: pass `--target`, `--out` and (for `inventory.py`) `--tables`
explicitly after `gen_slot_tables.py` has produced the table from your own
`d3d12.h`. `build.ps1 -WithInventory` runs them and takes `-InventoryOut`.

## ACCC/ACO analysis

```powershell
python tools\devicex-proxy\inventory\accc.py `
  --out extract\devicex\accc --extract --decode
```

`accc.py` parses the `DXBC` container chunks (`SFI0`, `ISG1`, `OSG1`, `PSV0`,
`RTS0`, `HASH`, `ACCC`), the `ACCC`/`FSPX` part table, the 16-byte hash and the
RDNA2 code stream. Extracted `*.code.bin` files are local analysis artefacts.

## Boundaries

* Only self-authored source is built; no package DLL is loaded, mapped or
  executed.
* The package `.\package` is read-only.
* No authentication, licensing, identity, Store or save code.
* `+0x218` (DeserializeComputePipelineStateX) is always refused with
  `E_NOTIMPL` so the title's own fallback runs; native console ISA is never
  forwarded, and DXIL that calls `xbox.*` intrinsics is refused in STRICT
  unless a translated-DXIL cache entry exists.
* `tools/gdk-host` and `tools/presentx-bridge` are dependencies only: the proxy
  calls their public C APIs through injected function pointers and never edits
  them.  It compiles unmodified into gdk-host
  (`src/devicex_bridge.c`), which is checked by that tree's own tests.
* Placed-at-VA **textures** are detiled by `tools/texture-boot/native` when
  `DEVICEX_TILED_TEXTURES` and `DEVICEX_CPU_UPLOAD` are on; an unmodelled
  swizzle is refused by name, never guessed.

## Version 3.5: host-side Space 0..7 logical-HLSL binder

`tools/shader-translate/leonida_hlsl.py --logical-hlsl` translates a shipped
RDNA2 program to logical SPIR-V and then to HLSL/DXIL, but its output declares a
descriptor ABI nobody filled in: a `%va_map` guest-VA page table, a `%va_heap`
window, a `%user_data` block, a `%desc_map` descriptor hash table and one
unbounded image/sampler array per register space.  `src/devicex_logical.cpp`
(`include/devicex/devicex_logical.h`) is that host side.

### The unified root signature

Eleven descriptor tables, 22 of D3D12's 64 root-signature DWORDs, 8 unbounded
ranges:

| param | table | space | registers |
|---:|---|---:|---|
| 0 | SRV, unbounded | 0 | `t0..` (`%images`) |
| 1 | SRV, unbounded | 1 | `t3..` (`%images_arr`) |
| 2 | SRV, unbounded | 2 | `t5..` (`%images_1d`) |
| 3 | SRV, unbounded | 3 | `t6..` (`%images_3d`) |
| 4 | SRV, unbounded | 4 | `t4..` (`%simages`) |
| 5 | SRV, unbounded | 5 | `t7..` (`%simages3d`) |
| 6 | UAV, unbounded | 6 | `u8..` (storage-view arrays) |
| 7 | SRV, 8 | 7 | `t2..t9` (`%desc_map` t2, `%va_map` t9) |
| 8 | UAV, 4 | 7 | `u10..u13` (`%va_heap` u10, `%user_data` u11) |
| 9 | CBV, 1 | 0 | `b0` (`SPIRV_Cross_NumWorkgroups`) |
| 10 | SAMPLER, unbounded | 0 | `s0..` (`%samplers` s1) |

Each unbounded table holds exactly one range, which is what D3D12 requires
("cannot append range with implicit lower bound after an unbounded range"); the
space-7 ranges are bounded so the two classes can share one table.

### The four space-7 buffers

| buffer | size | state | filled from |
|---|---|---|---|
| `%va_map` (t9) | 4 MiB + 4 (mask `2^18-1`, 262,144 entries of 4 uints) | SRV | `devicex_logical_va_publish()` — one entry per 4 MiB guest VA page |
| `%va_heap` (u10) | 256 MiB (64 page slots) on a discrete GPU; 16 MiB (4 page slots) on WARP/UMA | UAV | the host's CPU mirror, `devicex_logical_va_heap_commit()` |
| `%user_data` (u11) | 256 B (s0..s31 + 4 scalars at 128/132/136/140) | UAV | `devicex_logical_user_data()` |
| `%desc_map` (t2) | 4 + 40 x 16,384 (mask `2^14-1`) | SRV | `devicex_logical_desc_map_put()` |

`devicex_logical_va_publish()` writes `{va_page, heap_dword_base, 0, 0}` into the
eight slots the translator's FNV-1a bucket probes (`h = (2166136261 ^ va_page) *
16777619`, `slot = (h + k) & mask`) and refuses (returns -1, counted as
`page_collisions`) rather than overwriting a page that already owns a slot.  A
miss reads dword 0 of `%va_heap`, which the binder keeps zeroed.

### Spaces 0..6 from a decoded T#/S#

`devicex_logical_publish_tdesc()` decodes the raw T# with
`devicex_xdesc_decode_tdesc()`, looks the base address up in the
`devicex_xdesc` registry (`devicex_xdesc_lookup_texture`) and calls
`CreateShaderResourceView` into the (space, register) slot, then publishes the
`%desc_map` entry whose `index` is the register offset from that space's base
register — the value the translator's `desc_lookup` returns and the module uses
to index its unbounded array.  `devicex_logical_publish_sdesc()` does the same
for an S# with `CreateSampler` in the SAMPLER heap.  **A T# whose base names
nothing registered is refused** (index 0, `desc_refusals` incremented), and a
(space, register) outside the root signature is refused by name.

### Serving a cached `--logical-hlsl` DXIL on PSO creation

`sc_cache_fill_devicex()` now also reports, per entry, whether the producer
flagged it `SC_META_FLAG_LOGICAL_HLSL` (0x8 in the 96-byte sidecar;
`pso_cache.py --logical-hlsl` writes it, `leonida_hlsl.py prepopulate` sets it
for Tier 2).  `sc_devicex_entry.flags` carries it as
`SC_DEVICEX_FLAG_LOGICAL_HLSL`, and `devicex_dxil_cache_entry.flags` carries it
as `DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL`.  When such an entry is substituted on
a PSO capture and `DEVICEX_FLAG_LOGICAL_HLSL` (`DEVICEX_LOGICAL_HLSL=1`) is set,
the proxy replaces `pDesc->pRootSignature` with the binder's signature before
calling the real device, records `devicex_pso_record.logical_hlsl = 1`, counts
`devicex_stats.logical_psos`, and logs it.  A pipeline-state **stream**
(`+0x2B0`) is handled the same way: the stream is cloned, its `ROOT_SIGNATURE`
subobject is replaced with the binder's unified signature (or one is appended
when the guest stream names none), and only then is the PSO created.  A stream
with no logical root signature available (the flag is off) is refused by name,
never created against the guest signature.

| entry point | effect |
|---|---|
| `DEVICEX_FLAG_LOGICAL_HLSL` / `DEVICEX_LOGICAL_HLSL=1` | enable the binder and the signature swap |
| `devicex_proxy_logical_binder(proxy, &binder)` | the binder (created on first use over the wrapped device) |
| `devicex_proxy_set_logical_root_signature` | override the signature a host wants logical PSOs built with |
| `devicex_proxy_logical_root_signature_get` | 1 + the signature in use |

### Measured

`tests/logical_checks.inc` and `tests/stream_checks.inc` (the acceptance binary
reports **610 checks on the RTX 3060 and 608 on WARP, 0 failures**) plus
`tools/mini-scarlett/tools/logical_witness.py` (**100 witness checks, 0 failures,
0 skipped, 4 end-to-end, on the RTX 3060 and on WARP**):

* the unified signature is created and accepted by the driver (11 parameters,
  8 unbounded ranges, 22 DWORDs);
* `%va_heap` defaults to 256 MiB (64 page slots) on the RTX 3060 and to 16 MiB
  (4 page slots) on WARP; `devicex_logical_desc.va_heap_bytes` overrides either
  (the acceptance test passes the 16 MiB override so the window stays small);
* an authored ABI probe (`tests/shaders/logical_probe.hlsl`, which re-implements
  `va_index` and `desc_lookup` verbatim) dispatches and reads back **exact**
  values: the `%va_map` hit resolves to dword 1,048,592 of `%va_heap`, the
  unmapped page takes the zero fallback, `%user_data` s0..s31 and the four
  scalars arrive verbatim, `%desc_map` resolves the T# to bindless index 3, and
  the sampled texel is the t3 texture's colour (128/255, 192/255, 1, 1);
* a second dispatch through `t1` samples the t1 texture (16/255, 32/255,
  63/255, 1), and an unpublished T# yields index 0 and a null sample;
* one **real** translated compute shader (`cs_0cebd800`, 15,284-byte DXIL from
  the local DXIL cache) creates a PSO with the logical signature and dispatches
  on both adapters; with the guest VA page mapped its store lands at
  `%va_heap[1048576]`, with the page unmapped at `%va_heap[0]`.  Exactly
  6 (RTX) / 7 (WARP) dwords differ between the two runs — the dwords the module
  writes under the two page-table states (`0`, `1`, `1048576`, `1048577`,
  `1048608`, `1048609` on both adapters, plus `512` on WARP only) — so the module
  reads the live `%va_map`/`%va_heap` tables.  The WARP-only dword at index
  `512` (byte `0x800`) is one extra workgroup store that resolves into the
  published dummy page on WARP's execution model but into the zero fallback on
  the RTX's native wave32; the page table itself resolves identically on both
  adapters;
* the ninth page in a full `%va_map` probe bucket is refused, counted as
  `page_collisions`, and raises `logical.va_map.bucket_full` through the binder's
  warn sink, which the proxy writes to `trace.jsonl` (`logical.va_heap.full` is
  raised the same way when the window is full);
* a **real `ms_6_6` + `ps_6_6` pipeline-state stream** (authored
  `tests/shaders/stream_ms.hlsl` / `stream_ps.hlsl`, declaring `%images` t0
  space0, `%samplers` s1 space0 and `%va_heap` u10 space7) creates a PSO through
  slot 86 on both adapters; the caller's stream buffer is not written; a
  self-describing stream is converted to the PC layout; a shipped container in
  the stream is substituted from the logical cache and the guest
  `ROOT_SIGNATURE` (deliberately not covering the declared registers) is
  replaced with the binder's, after which the PSO creates; a stream with no
  `ROOT_SIGNATURE` gets one appended; and without `DEVICEX_FLAG_LOGICAL_HLSL`
  the logical stream is refused by name.

End-to-end output parity: `tools/shader-translate/logical_parity.py` runs five
strict-v1-proven shipped compute programs through the strict translator and
through external-translator `--logical-hlsl` + this binder on the RTX 3060 (and on WARP), and
the destination buffers are **byte-identical (5/5)**; see
`tools/shader-translate/external-translator-HLSL.md`.

## Remaining blockers (version 3)

* **The Xbox `ID3D12GraphicsCommandList6` IID value** is not in our evidence
  (the only measured Xbox list IID is the DMA list).  It is host-registered via
  `devicex_proxy_set_xbox_list_iid`, not guessed; until a host supplies the
  value, a `QueryInterface` for it fails closed with `E_NOINTERFACE`.
* **Xbox DMA (copy) lists** are recognised and refused: their console slot map
  (fill at 23, timestamp at 24) is not the public map, so a DMA-list wrapper
  needs its own dispatch table.
* **One open command list per allocator** is a PC runtime rule the console does
  not have; a title that opens several lists on one allocator gets
  `E_INVALIDARG` (now logged as `T-LIST-PER-ALLOCATOR`).
* **Placed-at-VA textures** are supported for the modelled GFX10 4 KB/64 KB
  standard/display swizzles (version 3.3); 256 B and XOR modes still refuse.
* **DeserializeCompute/GraphicsPipelineStateX parts** (`+0x218`, `+0x1C8`) are
  still opaque: the native-code blob and the console pipeline-cache parts have
  no decoder (SPEC section 11 gap 1).  `+0x218` remains `E_NOTIMPL`; its
  descriptor, blob hash, MD5 and caller RVA are captured.
* **Xbox command-list slots 56-59** are PROBE only: the GTA-VI-era layout may
  have inserted two methods before them (SPEC section 5.3).
* **Xbox queue slots 19-22/24-25/31** are safe no-ops (xvalkyrie evidence) and
  **27-29** (page mapping) still refuse; `WaitX` is only accepted in the PC
  `Wait` shape because the Xbox slot is unmeasured.
* **PresentX plane rects / colour space** are forwarded (version 3.3) using the
  public `D3D12XBOX_PRESENT_PLANE_PARAMETERS` field order; extended plane
  descriptors and plane flags still refuse.
* **Flip-notification frame event (event 2)** is served by signalling the
  title's handles from `PresentX`; `GetFrameStatisticsX` is translated (version
  3.3) with the GPU-duration kind partial.
* **The compiler's original DXBC checksum** cannot be reproduced from the
  container, so a patched blob gets a consistent MD5 of its new bytes (see
  "DXBC MD5").
* **Staging flush is range-tracked only when the guest span carries
  `MEM_WRITE_WATCH`**; otherwise it is still per pending resource.  Both paths
  are correct, the fallback moves more bytes.
* **Remaining fixed bounds** (all ABI or allocation bounds, not object-count
  caps): `DEVICEX_VTABLE_SLOTS` = 256 device slots, a list wrapper covers 160
  slots, `DEVICEX_ROOT_BLOB_LIMIT` = 4 KiB per remembered root signature, and
  the log ring (`log_limit`, 64 by default, 4096 maximum).  Every object and
  record array grows on demand.
* **The logical-HLSL binder does not translate anything.**  It fills the tables
  the translator's ABI names, from what the host knows (published guest VAs,
  decoded T#/S#, the host's user-data block).  Whether the translated arithmetic
  matches the shipped program is still not claimed; see
  `tools/shader-translate/external-translator-HLSL.md`.
* **`%desc_map`'s bindless index is per-array.**  The translator returns an
  index relative to the unbounded array the descriptor belongs to, so the binder
  publishes `register - base_register` for the array named by (space, register).
  A module that used one index across two arrays would need a second table.
* **A `%va_map` probe bucket holds 8 pages.**  A ninth page whose FNV-1a bucket
  is already full is refused (counted as `page_collisions`), never overwritten,
  and raises `logical.va_map.bucket_full` through the binder's warn sink so the
  proxy records it in `trace.jsonl`; the translator probes the same 8 slots.
* **The binder owns a private DIRECT queue** for its uploads and readbacks and
  waits for them, so a host must publish before submitting the dispatch that
  reads the tables.  It does not order itself against the guest's queue.
* **The `%va_heap` window is 64 page slots on a discrete GPU (256 MiB) and 4
  page slots on WARP/UMA (16 MiB).**  A module that touches more distinct 4 MiB
  guest pages than the window holds needs a larger
  `devicex_logical_desc.va_heap_bytes`; when it runs out the binder raises
  `logical.va_heap.full` (also recorded in `trace.jsonl`) and refuses the page.
