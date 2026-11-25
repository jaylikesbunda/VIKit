# Guest presentation rehearsal

The runner builds an authored guest with MinGW-w64 and the Windows SDK HLSL
compiler. It runs that guest through `guest-loader` on a desktop session.
It needs a hardware D3D12 adapter and WARP for the complete matrix.

```powershell
powershell -File tools\guest-loader\build.ps1 -NoFixtures -UseBundledTables
python tools\windows-acceptance\presentation\run.py --out <local-output>
```

The positive cases require four successful DXGI `Present` calls on each
adapter, a window resize and backbuffer recreation, a targeted authored
`WM_KEYDOWN` through Win32 dispatch, and clean teardown. The negative case
asks DXGI for an invalid backbuffer index and requires a first-failure receipt.
DRED is enabled where available. The guest collects breadcrumbs and page-fault
data if its device is removed. The negative case exercises a DXGI refusal.

`--scenario warp` selects a smaller run on a WARP-only machine. `--direct`
runs the same authored executable directly for troubleshooting.
`--asset` is the local VPM1 mesh and RGBA texture interface used by
[the asset draw witness](../asset-draw/README.md). In asset mode the guest
checks nonuniform GPU readback. Keep generated binaries and receipts local.

## Mounted first-frame rehearsal

```powershell
python tools\windows-acceptance\presentation\startup.py --out <new-local-output>
```

The runner builds one authored guest and loads it through `guest-loader`.
The guest uses the hosted directory mount, resolves `ui/first-frame` in a
local authored pack, reads the VPM1 extent, uploads it and draws and presents
on hardware and WARP. The `summary.json` joins loader and guest milestones
and names the first observed failure. The per-scenario `guest.json` records
root layout, resource binding, sampler, vertex inputs, PSO result and readback.
Controls stop at an unbound fixture import, a missing pack, or actual D3D12
PSO rejection for an incorrect SRV register. No title or retail archive is
used. The existing boot rehearsal separately exercises delay and ordinal
imports.
