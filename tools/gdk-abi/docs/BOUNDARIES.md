# Legal and technical boundaries

This project is a **static ABI map** and a **source-level stub layer for a
clean-room reimplementation**. It is not a compatibility runtime for the retail
binary.

The boundary is not a matter of taste: it is where "translate an API" turns into
"defeat a control". The first is engineering; the second is unlawful.

---

## 1. What this deliverable does

* Parses PE headers of the 16 shipped DLLs (imports, exports, sections, `.xbld`,
  PDB paths) — no module is loaded, mapped or executed.
* Probes the **local Windows host** for API-set and system-DLL symbol
  availability, using `LoadLibraryEx(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` and
  immediately unloading. System modules only; never a package file.
* Classifies every symbol and documents a port strategy.
* Provides headers, a hermetic stub library and a benign sample that compiles
  and runs, plus a PE auditor that reports what a runtime would have to provide.
* Refuses, in code, every licensing/launch control (see `era_boundary.c`).

## 2. What this deliverable explicitly does not do

| Refused | Why |
|---|---|
| Load, run or debug `title.exe` | The binary is absent, and executing a package binary is out of scope. |
| Patch, hook or re-import the retail executable | That is binary circumvention of the platform layer, not recompilation. |
| Provide `xmem.dll` / `d3d12_xs.dll` **named shim DLLs** for the retail process | Would make the retail Xbox binary load on PC by defeating the platform's module contract. The headers here are for recompiling clean-room code, not for side-loading into the retail PE. |
| Emulate `GamingProxyApp`, `xvmctrl`, `comsrvhost`, `xamss` / `IXboxSRAManager` | These are the console launch and entitlement path. |
| Decrypt or mount `gameos.xvd`, unwrap a CIK, use a retail ODK | Protected platform keys; unlawful without authorisation. |
| Synthesise or patch `Catalog000.bin` / package catalog | Code-integrity and licensing control. |
| Return fake Xbox users, Live tokens, signatures, entitlements, achievements or cloud saves | Authentication and licensing forgery. |
| Ship Microsoft's console binaries (`XCurl.dll`, `libHttpClient.GDK.dll`, OneCore CRT) on PC | Redistribution/OS-contract problem; PC equivalents exist. |
| Ship Bink2Scarlett or reverse-engineer Bink2 | Proprietary codec; licence or drop. |
| Parse BVH4 blobs by guessing the format | Undocumented Xbox format; rebuild from geometry. |

## 3. Why "fail closed" is a design rule, not a limitation

A stub that returns `S_OK` for a boundary API would let a ported engine believe
it has a signed-in user, a mounted retail package, or a valid entitlement. That
is worse than a clean error:

* it hides the fact that the port has no lawful entitlement,
* it can send forged identity to a live service,
* it turns a research artifact into a circumvention tool.

Every boundary function in this layer returns `GDKABI_E_BOUNDARY`
(`E_ACCESSDENIED`) and logs the refusal. `gdkabi_selftest` asserts that
behaviour, so it cannot regress silently.

## 4. What a lawful PC runtime still needs

Even a perfect ABI layer does not produce a runnable game. A lawful port needs:

1. **The code**, rebuilt from source or an official PC release. The Xbox EXE is
   not a PC binary and is absent from this tree.
2. **The content**, from an authorised distribution, in a format the port reads.
3. **A licence** for any third-party middleware (Bink2, codecs, fonts).
4. **Its own identity and distribution**, not the retail TitleId/StoreId.
5. **Its own online services**, or none. Xbox Live is not a free API surface.

## 5. Provenance notes that affect trust

From the companion reports (unchanged by this work):

* 12 Microsoft DLLs fail Authenticode **only** because a 4-byte catalog stamp was
  written into `IMAGE_LOAD_CONFIG.CodeIntegrity` after signing. Removing that
  block reproduces Microsoft's signed digest, including for `XCurl.dll` and
  `libHttpClient.GDK.dll`. The code is genuine; the packaging step is the
  difference.
* The package is a loose pre-container layout: no EXE, no `AppxSignature.p7x`,
  no block map, no XVC, no licence. `Catalog000.bin` is an opaque synthetic
  container and does **not** authenticate these files in this tree.
* `gameos.xvd` is a retail-ODK-encrypted, truncated, sparse EraOS image. It is
  not game content and cannot be mounted here.

Consequence for this deliverable: treat every byte-level claim about the package
as provisional, and never use the stamped binaries as a trust anchor.

## 6. If in doubt

Ask: *does this action require a key, a licence, a signature, an entitlement or a
console boot chain that I do not own?* If yes, it is out of scope. Translating a
function signature is fine. Supplying the thing the signature was protecting is
not.
