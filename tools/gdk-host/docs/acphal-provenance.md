# AcpHal provenance and licensing (src/acphal.c)

Modified 2026-11-23 as part of the RAGE-on-Scarlett ABI preparation. This note
exists so the provenance of the one non-MIT file in `gdk-host` is not lost.

## What was adapted, and from where

| Item | Source |
|---|---|
| `src/acphal.c` (ACP client state, IAcpHal methods, message forms, SHAPE context allocation) | `<testbed>/xvalkyrie-src/src/runtime/modules/acphal.cpp` at commit `3958bf443a5859076b9e24dd06f3329d66e2353e`, namespace `xv::runtime::modules` (the `Hal`/`HalVtable`/`ShapeContexts` part of that file) |
| `AcpHalCreate`, `AcpHalAllocateShapeContexts`, `AcpHalReleaseShapeContexts` signatures and documented HRESULTs | docs.xbox.com `AcpHalCreate`, `AcpHalAllocateShapeContexts`, `AcpHalReleaseShapeContexts` |
| `IAcpHal` method list, `ACP_MESSAGE_TYPE` bits, `ACP_MESSAGE_COMMAND_COMPLETED` fields | docs.xbox.com `IAcpHal`, `ACP_MESSAGE_TYPE`, `ACP_MESSAGE`, `ACP_MESSAGE_COMMAND_COMPLETED` |
| IAcpHal slot order, trailing release slot, 32-byte message form, early-kit 24-byte form, 64 bytes per context entry | xvalkyrie's ACP client (observed there against real titles; **not** a public header) |
| `ACP_E_ALREADY_ALLOCATED = 0x8AC80001` | external report: audiokinetic.com/qa/4067 (a Wwise/UE title failing in `AcpHalAllocateShapeContexts` with that value) |
| One-argument `AcpHalCreate` and the 0x48-byte IAcpHal client allocation | console title Series X Enhanced boot findings (size only; no field is interpreted) |

Everything else (queue capacity, the cached APU pool, the 64-byte context
entry, the ACP_E_* code values other than `ALREADY_ALLOCATED`) is **ASSUMED**
and is labelled as such in the header and in `src/acphal.c`.

## Licensing

xvalkyrie is distributed under the **GNU General Public License version 3**
(its `LICENSE` and `THIRD-PARTY.md`). `src/acphal.c` is a derivative work of
that file and therefore stays **GPL-3.0-or-later**; it must not be relicensed
under `gdk-host`'s MIT terms. The GPL notice and the derivation are stated in
the file's header.

Consequences a distributor has to know:

* `gdk-host` as a whole (the archive that contains `acphal.o`) is a combined
  work with a GPL-3.0 component, so the combined binary is GPL-3.0, not MIT.
  The MIT `LICENSE` in this directory continues to cover the files that were
  not derived from xvalkyrie.
* The GPL text travels with the source: see `<testbed>/xvalkyrie-src/LICENSE`
  or <https://www.gnu.org/licenses/gpl-3.0.txt>.
* If the project needs an MIT-only library, `src/acphal.c` is the file to
  split out (for example into a separate GPL-3.0 optional module) rather than
  to relicense.

## Provenance separation

These are platform/RAGE ABI preparations, not target title evidence:

* the xvalkyrie testbed and the Psychonauts 2 call-site receipts are testbed
  evidence, cited as `OBSERVED` in `src/xbox_refusals.c` and
  `include/gdkhost/xbox_standins.h`;
* the 0x48-byte client allocation comes from the console title Series X Enhanced boot
  findings;
* no target title package, binary or receipt is used by any of these files.

## ABI status (guest-loader ABI gate)

`maps/hosted.json` now marks `AcpHalCreate`, `AcpHalAllocateShapeContexts` and
`AcpHalReleaseShapeContexts` as `abi: "exact"` and `status: HOSTED`, bound to
the real `gdkhost_acphal_*` entry points in this file (the `E_NOTIMPL` refusal
helpers remain diagnostic negative controls). The signatures and the
`SHAPE_CONTEXTS` field order come from the public docs.xbox.com pages cited
above; the struct is 0x60 bytes on x64 with a 32-bit `APU_ADDRESS`, and
xvalkyrie's `acphal.cpp` models only the first 0x40 bytes. The full promotion
audit, with the exact/refused lists, is in
[`abi-promotion.md`](abi-promotion.md).

Pass 2 (same day) also promoted the five APU heap calls — `ApuCreateHeap`,
`ApuAlloc`, `ApuFree`, `ApuMapApuAddress`, `ApuMapVirtualAddress` — to
`abi: "exact"` over `src/apu_heap.c`. Their prototypes are the public
docs.xbox.com ones (`APU_ADDRESS` is a 32-bit console address); only the pool
meaning of the `ApuAlloc` flags (1 = cached, 2 = non-cached) remains ASSUMED,
and that is a semantic, not an ABI, choice.


## Files touched by this change

| File | Change |
|---|---|
| `src/acphal.c` | new, GPL-3.0-or-later, adapted as above |
| `src/dxcompiler_xs.c` | new, MIT, `DxcCreateInstance` forwarder (original work) |
| `src/xmem_xbox.c` | `gdkhost_xmem_map_physical_pages_scatter()` added |
| `src/xbox_refusals.c` | provenance rows for the new entry points; AcpHal/dxc refusals marked as diagnostic negative controls |
| `src/apu_heap.c` | header comment only (AcpHalCreate is no longer refused) |
| `include/gdkhost/xbox_standins.h` | declarations, `SHAPE_CONTEXTS`, `ACP_MESSAGE`, `IAcpHal` vtable, ACP error codes |
| `tests/xbox_standins_test.c` | scatter / AcpHal / DxcCreateInstance tests |
| `README.md` | stand-in table and provenance section |
| `docs/acphal-provenance.md` | this note |

## Open questions for the ABI owner

1. **IAcpHal slot order.** The public page lists Connect, Disconnect,
   GetNumMessages, PopMessage, SubmitCommand; the adapted testbed orders them
   Connect, Disconnect, SubmitCommand, PopMessage, GetNumMessages, release. A
   call-site receipt for console title would settle it.
2. **ACP_MESSAGE layout.** The public `ACP_MESSAGE` puts the union at +16
   (commandType +16, commandId +24, audioFrame +32); the adapted form puts
   commandType at +8, commandId at +16, audioFrame at +24 (32 bytes, 24 on the
   early-kit path). Both are documented; only one matches the title.
3. **`ACP_E_*` values.** Only `ACP_E_ALREADY_ALLOCATED = 0x8AC80001` is
   externally confirmed; `NOT_ALLOCATED`, `ALREADY_CONNECTED`,
   `NOT_CONNECTED` and `QUEUE_FULL` use facility 0x8AC8 with allocated codes.
