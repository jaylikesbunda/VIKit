# DStorage GPU destinations (host model)

`IDStorageQueueX` now services `DSTORAGE_REQUEST_DESTINATION_BUFFER`,
`_TEXTURE_REGION` and `_MULTIPLE_SUBRESOURCES` in addition to
`_DESTINATION_MEMORY`. This note records the model, the refusal policy and what
it deliberately does not claim.

Code: `src/xcrdapi.c` (`gpu_resource`, `queue_resolve_target`,
`queue_materialize`, `queue_upload`, `gpu_copy_buffer_region`,
`gpu_copy_texture_region`, `gpu_copy_tiled`). Declarations:
`include/gdkhost/xcrdapi.h`. Tests: `tests/dstorage_gpu_test.c` (121 checks).

## Why a registered resource instead of `ID3D12Resource*`

`CreateQueue` refuses a non-NULL `ID3D12Device` (`E_NOTIMPL`), because the host
has no device and must not dereference a console-only interface. A GPU
destination therefore cannot name a real D3D12 resource. It names a **host
resource** instead:

```c
gdkhost_dstorage_gpu_resource_desc desc = {0};
desc.struct_size = sizeof desc;
desc.version     = 1;
desc.base        = shadow;          /* CPU-visible, desc.size bytes */
desc.size        = sizeof shadow;
desc.tiling      = GDKHOST_DSTORAGE_TILING_LINEAR;
gdkhost_dstorage_register_gpu_resource(&desc, &handle);
```

`handle` is what the request puts in `.u.buffer.resource` /
`.u.texture.resource` / `.u.subresources.resource`. The shadow is whatever the
port owns: an upload-heap mapping, a WARP readback buffer, or a file-backed
surface in a test.

An **unregistered pointer is never dereferenced**. `gpu_resource_lookup`
compares the pointer against the registry and returns NULL otherwise, so a real
`ID3D12Resource*` is refused `E_NOTIMPL` with a named log line rather than
probed. This is the same policy the rest of the layer uses for opaque console
objects.

## Copy model

The host reproduces the two D3D12 calls the console path would issue, on a
CPU-visible shadow:

| destination | host operation |
|---|---|
| `BUFFER` | staging upload, then `CopyBufferRegion` (`memcpy` of one contiguous range) |
| `TEXTURE_REGION` | staging upload, then `CopyTextureRegion` row by row |
| `MULTIPLE_SUBRESOURCES` | one `CopyTextureRegion` per subresource, placed in order |
| `TILES` | refused `E_NOTIMPL`; the tile map is not modelled |

`CopyTextureRegion` writes `row_bytes` per row and leaves the `row_pitch`
padding untouched, exactly as the D3D12 call does. `row_pitch == 0` means
"tight". The geometry is validated before any byte is written:

* `row_bytes = ceil(width / block_width) * bytes_per_block`
* `rows      = ceil(height / block_height)`
* `placed    = (row_pitch ? row_pitch : row_bytes) * rows`
* `offset + placed <= resource.size`, else `E_INVALIDARG`

For a BC texture `bytes_per_block` is 8 (BC1/BC4) or 16 (BC3/BC5/BC6H/BC7) and
`block_width`/`block_height` are 4. The tight byte count
`row_bytes * rows` is exactly the decoded size a BCPack chunk declares, which is
what lets the BCPack verifier compute `N = decoded / bytes_per_block`.

### Staging upload

`IDStorageFactory::SetStagingBufferSize` bounds the staging buffer. The payload
is materialised once (fetch + optional decompress), then uploaded in slices no
larger than the configured staging size and copied into the resource. For a
texture the slice is raised to at least one whole row, so a sub-row staging
size can never overrun the buffer. `bytes_staged` counts every staged byte.

### Completion and status semantics

Unchanged. A GPU request is one queued command, so it still produces exactly one
status-array completion, one `EnqueueSetEvent` signal, one error-record entry
and one `requests_completed`/`requests_failed` increment. `queue_wait` covers
GPU work identically.

## Tiled destinations and the detile service

A tiled resource (`GDKHOST_DSTORAGE_TILING_XBOX`) must declare a non-zero
AddrLib swizzle mode at registration; without one the registration is
`E_INVALIDARG`.

Writing a tiled destination goes through the process-wide detile service:

```c
gdkhost_detile_service service = { my_detile, user };
gdkhost_dstorage_set_detile_service(&service);
```

The service receives a `gdkhost_detile_desc` with `direction =
GDKHOST_DETILE_TO_TILED`, the swizzle mode, the block geometry, the extent, the
mip level, the array slice, the linear row pitch, the destination offset and the
whole resource as `(destination, destination_size)`. It owns the swizzle maths;
the host never guesses it. `tools/detile` (`gfx10.Surface.encode_mip` /
`decode_mip`) is the Python reference for the same transform; a port registers a
native equivalent.

Refusals, all named in the log:

| case | HRESULT | reason |
|---|---|---|
| tiled destination, no service registered | `E_NOTIMPL` | "no detile service is registered" |
| tiled `BUFFER` destination | `E_NOTIMPL` | "no texture footprint" (a buffer has no block geometry to tile) |
| `DESTINATION_TILES` | `E_NOTIMPL` | the tile map is not modelled |
| unregistered resource pointer | `E_NOTIMPL` | the pointer is not a registered host resource |
| region outside the resource, bad geometry, extent mismatch | `E_INVALIDARG` | — |

A tiled surface is **never** written as if it were linear.

## Diagnostics

`gdkhost_dstorage_stats` gained a version-2 tail: `bytes_staged`, `gpu_copies`,
`detile_calls`, `bytes_tiled`. The getter honours `struct_size`, so a
version-1 caller keeps working (the version-1 prefix ends at
`offsetof(gdkhost_dstorage_stats, bytes_staged)`).

`gdkhost_dstorage_gpu_resource_count()` reports live registrations, which the
test uses as a teardown check.

## What this is not

* Not a D3D12 resource write. No device, no heap, no barrier, no fence. A port
  that needs a real GPU copy must supply its own device path.
* Not a tile-map model. `DESTINATION_TILES` stays refused.
* Not a GFX10 swizzle implementation. The detile service is the seam; the host
  refuses rather than guesses.
* Not a binary shim: it does not make a prebuilt retail PE's
  `XCRDAPI.dll!DStorageGetFactory` import resolve.

## Tests

`tests/dstorage_gpu_test.c` covers: registry validation, `BUFFER` copy with an
offset and with a 16-byte staging buffer, zlib into a `BUFFER`,
`TEXTURE_REGION` with and without pitch, a sub-row staging buffer,
`MULTIPLE_SUBRESOURCES` placement and enqueue-time ownership of the descriptor
array, tiled `TEXTURE_REGION` with and without a detile service (including the
exact descriptor the service receives), a failing service, tiled `BUFFER`,
`TILES`, unregistered pointers, out-of-range regions, extent mismatch, a real
BCPack chunk, GDeflate, file sources, status/completion/error-record semantics,
and the version-1 stats layout.
