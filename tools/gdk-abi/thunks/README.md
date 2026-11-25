# gdk-abi/thunks — static GDK runtime thunk-layer recovery

Read-only scanner for the GDK "runtime thunk" layer that package DLLs link
statically.  Every input is opened `rb` and parsed with pefile + capstone;
nothing is mapped, loaded or executed, and inputs are never written.

## What it recovers

The thunk layer loads the runtime module (`LoadLibraryExW(L"xgameruntime.dll",
NULL, 0x800[|0x200])`), resolves `QueryApiImpl`, `InitializeApiImpl[Ex|Ex2]`,
`UninitializeApiImpl` and `XErrorReport` with `GetProcAddress`, and implements
each public API as

```
QueryApiImpl(&CLSID, &IID, &obj);  hr = obj->vtbl[slot](obj, args...);  obj->vtbl[2](obj);
```

`thunkscan.py` finds the loader, the cached `QueryApiImpl` pointer, the query
wrapper(s), every query site (CLSID, IID, out-param), every vtable call on the
returned object (slot, forwarded parameters, how the result is consumed) and
every caller of each thunk with decoded argument shapes.  `apimap.py` then
attaches public API names **only with evidence** (see its docstring): a family
is evaluated against the Microsoft Learn signatures of XAsync / XAsyncProvider
/ XTaskQueue / XThread only when it contains an anchor, and each slot needs a
unique admissible candidate plus call-context facts (enum immediates, callback
code pointers, identity strings, HRESULT constants, handle flow, public struct
layouts) for `high`; shape-only uniqueness is `medium`; everything else stays
`unknown` (with a non-evidence hint where declaration order suggests a name).

## Files

| file | purpose |
|---|---|
| `pe_static.py` | read-only PE view: sections, imports/exports, .pdata, ILT stubs, CFG dispatch |
| `flow.py` | basic-block abstract interpreter (register/stack provenance, out-params, `__chkstk`) |
| `thunkscan.py` | full scan of every function; writes the raw JSON |
| `targeted.py` | same output for huge images: numpy rel32 cross-reference search, analyses only the relevant functions (validated identical to the full scan on libHttpClient.GDK.dll: 404/404 query sites, 259/259 caller sites) |
| `apimap.py` | evidence-based naming; writes `thunk-abi.json` / `thunk-abi.md` |

## Usage

```
python -B thunkscan.py .\package --json raw.json
python -B apimap.py raw.json --json thunk-abi.json --md thunk-abi.md
python -B targeted.py <large.exe> --json raw-large.json
```

Receipts for the target title package: `extract/vice-parity/runtime-thunks/`
(`thunk-abi.json`, `thunk-abi.md`, `static/thunk-raw.json`).  Testbed evidence
(e.g. Psychonauts 2) is kept separately under
`extract/vice-parity/runtime-thunks/testbed/` and is never target title evidence.
