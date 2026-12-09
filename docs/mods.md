# VIKit mod format v1

VIKit mod format v1 is a title-neutral way to package local, offline,
single-player runtime modifications. It is designed around three rules:

1. the target title's files are never changed on disk;
2. a package never contains target-title code, data, assets, strings, or
   disassembly;
3. every patch is checked against the build it was written for and is
   refused, never forced, when that check fails.

This document is a technical specification, not legal advice. Distribution
law differs by jurisdiction; get qualified advice before publishing mods or
tools.

## Terms

- **target title**: the user-supplied executable being run by VIKit.
- **package**: a folder or zip archive containing exactly one mod.
- **mod id**: a reverse-DNS-style identifier, for example `dev.example.camera`.
- **RVA**: relative virtual address in the target executable image after it
  is mapped, before target code runs.
- **original bytes**: bytes already present in the target image.
- **replacement bytes**: bytes written by the mod author. They must be the
  author's own code or data and must not be copied from the target title.
- **loose file**: a file the target opens as a file. Archive/container members
  are not loose files.

## Package layout

A package is either a folder or a zip archive with `vikit-mod.json` at its
root:

```text
vikit-mod.json
plugin/example.dll          # optional, declared in the manifest
data/example.dat            # optional, declared in the manifest
```

Rules:

- Every regular file in the package must be declared in the manifest with
  its size and SHA-256. Undeclared files make the package invalid.
- Files must be regular files. Links, sockets, devices, and other special
  files are invalid.
- Paths use `/`, are UTF-8, must not be absolute, must not contain `..`,
  Windows drive syntax, NUL, trailing spaces or dots, or reserved Windows
  device names.
- A package may contain plugin DLLs, read-only data overrides, documentation,
  and the manifest. It must not contain a target-title executable, a copied
  target-title DLL, extracted target data, screenshots, audio, or assets.
- The launcher enforces this boundary by requiring declaration, size, and
  SHA-256 for every file and by refusing exact byte-for-byte matches with the
  configured target executable or same-sized target-package files it can
  inspect. This is a practical check, not proof of authorship; publishers
  remain responsible for the rule above.
- Zip packages use ordinary stored or deflated entries. Encrypted entries,
  ZIP64, links, duplicate names, case-only name collisions, very large input,
  and path traversal are invalid.

## Manifest

The manifest is UTF-8 JSON named `vikit-mod.json`. Unknown fields are invalid
at every object level defined by this specification; format consumers must not
silently ignore them. This does not reserve names inside user setting values,
which are values rather than schema objects.

```json
{
  "format": 1,
  "id": "dev.example.camera",
  "name": "Example camera mod",
  "version": "1.0.0",
  "authors": ["Example Author"],
  "license": "GPL-3.0-only",
  "description": "Short user-facing description.",
  "runtime": {
    "minVersion": "0.1.0",
    "format": 1
  },
  "target": {
    "image": "main",
    "executableSha256": "0000000000000000000000000000000000000000000000000000000000000000",
    "regions": [
      {
        "rva": "0x1000",
        "length": 16,
        "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
      }
    ]
  },
  "requires": [],
  "conflicts": [],
  "loadAfter": [],
  "loadBefore": [],
  "priority": 0,
  "settings": [],
  "content": {
    "patches": [],
    "detours": [],
    "plugins": [],
    "data": [],
    "files": []
  }
}
```

The hashes in that example are placeholders, not real values.

`content.files` declares regular package files that are neither plugins nor
data overrides:

```json
{
  "path": "docs/readme.md",
  "size": 128,
  "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
  "role": "documentation"
}
```

Version 1 roles are `documentation`, `license`, and `other`. Files in the
first two roles are passive text/documentation. An `other` file is never
loaded implicitly by the launcher or runtime; it exists only so a plugin can
ship its own original support data with an auditable hash. The manifest itself
is exempt from this list. Plugin and data entries are the declarations for
their files. Any other regular file makes the package invalid.

### Identity fields

- `format` must be the number `1`.
- `id` is required. Use lowercase ASCII letters, digits, `.`, `_`, or `-`;
  it must start with a letter and be at most 128 characters.
- `name`, `version`, `license`, and `description` are required strings.
- `authors` is a required array of non-empty strings.
- `version` is semantic-version shaped: `MAJOR.MINOR.PATCH`, optionally with
  pre-release/build metadata. Launchers may reject versions they cannot
  compare.

### Runtime and target compatibility

`runtime.minVersion` is the oldest runtime version the mod supports.
`runtime.format` is the loader format version and must be `1`.

`target` selects the build the mod was written for:

- `image` is a neutral image role. Version 1 defines only `"main"`.
- `executableSha256` is the SHA-256 of the unmodified target executable file.
- `regions` is optional extra evidence. Each entry names an RVA, byte length,
  and SHA-256 of the original bytes at that mapped RVA. Region hashes are
  checked in memory before target code runs.

A mod is incompatible when the executable hash or any declared region hash
does not match. A launcher may warn before launch; the runtime must still
check each patch independently because files can change or another source can
patch the same bytes.

### Dependencies, conflicts, and ordering

`requires` entries have this shape:

```json
{ "id": "dev.example.required", "version": ">=1.0.0" }
```

`conflicts` entries have this shape:

```json
{ "id": "dev.example.incompatible", "reason": "changes the same state" }
```

`loadAfter` and `loadBefore` are arrays of mod ids. Ordering is deterministic:

1. explicit dependencies come before their dependants;
2. `loadAfter`/`loadBefore` edges are honoured;
3. a small integer `priority` may be declared (default `0`; lower runs
   earlier);
4. ties sort by mod id byte order.

A cycle makes the involved mods invalid for that launch. The launcher must
show which mods form the cycle. Deterministic order must not depend on file
system enumeration order, locale, or hash-map iteration.

## User settings and input

Settings are declarative. The launcher owns presentation and stores only the
user-selected values in launcher-managed state.

```json
{
  "key": "enabled",
  "label": "Enable behaviour",
  "type": "boolean",
  "default": true,
  "description": "Turns the behaviour on or off."
}
```

Version 1 setting types:

| type | JSON value | Meaning |
| --- | --- | --- |
| `boolean` | boolean | user toggle |
| `integer` | integer | integer in `min`/`max` |
| `number` | number | finite number in `min`/`max` |
| `choice` | string | one of the declared `choices` |
| `key` | string | keyboard binding, using portable names such as `Z`, `F5`, `LeftShift` |
| `button` | string | controller button, using portable names such as `RightStick`, `LeftShoulder` |

Optional fields:

- `min`, `max`, `step` for numeric settings;
- `choices`, an array of `{ "value": "...", "label": "..." }`, for `choice`;
- `input` for key/button settings: `{ "mode": "toggle" }` or
  `{ "mode": "hold" }`;
- `advanced: true` for settings the launcher may fold away.

The launcher must validate type, range, duplicate keys, unknown portable key
or button names, duplicate input bindings, and unsupported input modes. The
runtime passes only validated settings to plugins. A missing setting uses the
manifest default. A mod must behave safely with defaults.

Input declarations describe user intent only. They do not grant access to
online services, macros, input injection into other processes, or automation
of multiplayer gameplay.

## Patch content

### Byte patches

A byte patch replaces a short span in memory at load time:

```json
{
  "id": "example-check",
  "kind": "bytes",
  "target": "main",
  "locator": { "rva": "0x1000" },
  "length": 1,
  "originalSha256": "0000000000000000000000000000000000000000000000000000000000000000",
  "replacement": "90",
  "when": "enabled"
}
```

Rules:

- `id` is unique within the mod.
- `kind` is `"bytes"`.
- `length` is 1 through 15 in version 1. The span must be complete machine
  instructions or a documented data span and must not cross a page boundary.
- `originalSha256` is SHA-256 of exactly `length` original bytes at the
  resolved location.
- `replacement` is lowercase or uppercase hexadecimal, exactly `2 * length`
  characters.
- The original bytes themselves must never appear in the manifest, package,
  public documentation, tests, or logs.
- `when` is optional. It names a boolean setting key. Absence means always.
  If the setting is false, the patch is reported as disabled rather than
  applied.

Before writing, the runtime checks image bounds, memory protection, page
containment, replacement length, and the SHA-256 of the live original bytes.
If any check fails, that patch is refused and the rest of the plan continues
unless the manifest marks the patch `required: true`; failure of a required
patch disables that mod. Nothing is ever forced.

### Pattern locators

Use an RVA whenever one is available. A pattern locator exists only for a
build-independent location that cannot be expressed as an RVA, and it still
must not contain original bytes:

```json
{
  "scan": {
    "startRva": "0x1000",
    "endRva": "0x2000",
    "alignment": 1,
    "length": 12,
    "crc32": "00000000",
    "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
  }
}
```

The scan searches the inclusive-start/exclusive-end image range at the given
alignment for a byte string of `length` bytes whose SHA-256 is `sha256`.
`crc32` is the IEEE CRC-32 of the same byte string and is only a candidate
filter; it is never sufficient by itself. Zero matches, multiple matches, or
a mismatched range is a refusal. Scan ranges must be as small as practical.
A scan locator is a statement about a hash, not a copy of a byte signature.

### Entry detours

An entry detour redirects the start of a function to a hook supplied by the
mod's plugin:

```json
{
  "id": "example-entry",
  "kind": "entry",
  "target": "main",
  "locator": { "rva": "0x2000" },
  "length": 8,
  "originalSha256": "0000000000000000000000000000000000000000000000000000000000000000",
  "ripRelative": [3],
  "plugin": "plugin/example.dll",
  "hook": "example_hook",
  "chain": { "id": "example-chain", "order": 0 },
  "when": "enabled"
}
```

Rules:

- `length` is 5 through 19 and covers complete instructions. Bytes after the
  first five bytes exist because a five-byte branch may end inside a final
  instruction.
- The span must not contain relative branches or calls. If it contains a
  RIP-relative operand, `ripRelative` gives the offset of each 32-bit
  displacement field so the trampoline can preserve its target.
- `originalSha256` validates exactly `length` original bytes.
- `plugin` is a declared plugin path and `hook` is a hook name exported in
  that plugin's v1 hook table.
- The mod author owns the machine-level calling-contract compatibility of the
  hook. The runtime cannot know the target function signature.

The runtime creates a trampoline containing the displaced instructions and a
branch back to the untouched continuation. Before target code runs, it writes
the trampoline address into the hook table entry's `original` storage.

### Detour chains

Two detours of one function are a conflict unless every participating patch
declares the same non-empty `chain.id` and a distinct integer `chain.order`.
Lower order runs first. For a chain `A, B`:

- the target enters `A`;
- `A`'s `original` is `B`;
- the last hook's `original` is the original-function trampoline.

A chain declaration is a machine-level compatibility contract: each hook must
be willing to be used as the next hook's original function. A missing mod,
duplicate order, chain declared for different lengths or locations, or a hook
that does not call through the expected contract is a conflict/refusal. A mod
must never use a chain to hide an overlap that its hooks cannot actually
compose.

### Conflict rules

For one target image, compute each byte patch and detour's resolved byte
range. Load order does not make an overlap legal.

- overlapping byte-patch ranges conflict;
- a byte patch overlapping a detour's displaced range conflicts;
- two detours of one function conflict unless the compatible-chain rules are
  met;
- two scan locators whose scan ranges overlap are conservative conflicts
  unless their resolved runtime locations are proven disjoint; launchers may
  ask the user to choose rather than guessing;
- an explicit `conflicts` entry conflicts even when byte ranges do not.

Conflicted mods are not partially overlapped. The launcher must either refuse
the combination before launch or, if one mod is already enabled and the user
explicitly chooses priority, disable the losing mod with a clear message. At
runtime each conflicting row is refused and logged by mod id and patch id.

## Plugin content

A plugin entry declares one plugin DLL:

```json
{
  "path": "plugin/example.dll",
  "size": 4096,
  "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
  "abi": 1
}
```

The file must exist inside the package at that path, be a regular file, and
match both size and SHA-256 before it is loaded. Plugin loading is offline
and process-local. Plugins are never downloaded or loaded implicitly by the
runtime; they only load when their mod is installed, enabled, compatible, and
included in the launch plan.

### Plugin ABI v1

The public C ABI is defined in `../core/include/vikit_mod_abi.h`. It uses
versioned structs, opaque host services, UTF-8 strings, and no Rust types.
A plugin may export:

- `vikit_mod_hooks_v1`, returning a static hook table; and/or
- `vikit_mod_init_v1`, called after patch installation and before target
  code starts.

Hook table entries contain a hook name, function pointer, and storage for the
original-trampoline address. The runtime only uses entries named by the
manifest. A plugin that cannot provide a required hook makes that detour a
refusal.

Plugins must not patch outside the ranges declared in their manifests. The
runtime cannot mechanically prove what native code does, so format v1 treats
plugin native code as trusted local code. This is why unsigned catalogues or
feeds must not auto-install plugin mods, and why the launcher must show the
plugin's hash, authors, licence, and settings before install.

Host services in ABI v1 provide:

- target image base and size;
- a logging callback;
- read-only access to validated mod settings.

They do not provide network access, target symbols, executable bytes, or a
way to bypass patch validation.

### Optional menu services

`VikitModHostV1.menu` appends an optional `VikitModMenuV1` table in a minor
bump: `struct_size` grows and no existing field moves, so old plugins are
unaffected and new plugins check the size before reading it. The runtime
provides the table only when the in-game menu is enabled for the launch; a
plugin must treat a null table as "no menu".

The table registers pages and items and updates their state:

```c
int32_t add_page(const char *mod_id, const char *page_id, const char *title);
int32_t add_item(const char *mod_id, const char *page_id,
                 const VikitModMenuItemV1 *item);
int32_t set_item_state(const char *mod_id, const char *item_id,
                       const VikitModMenuItemStateV1 *state);
int32_t pump(void);
```

Item types are action, toggle, integer slider, float slider, choice, submenu
and info. A submenu names another page of the same mod. Strings are
NUL-terminated UTF-8 and are only read during the call. Float item state is
the `f64` bit pattern in `value`, so no precision is lost across C.

Callbacks (`on_action`, `on_change`, `on_change_float`) run on the title's
script tick, never in the renderer. A mod that has a tick calls `pump` from it;
when no tick exists the host runs callbacks at the next present and logs that
it did so. A callback that panics or throws is caught; that mod's items are
disabled for the rest of the session and one error is logged. Item state is
saved per game under the game folder's `.vikit-mods` directory, so toggles,
sliders and choices return as the user left them.

Several mods share one menu: pages appear in load order, each item belongs to
its mod, and disabling a mod hides its items. With the menu switch unset the
table is absent, no pass is drawn and no input is captured.

The open binding defaults to F7 or RB + D-pad left. `LARP_MENU_KEYS` overrides
it for one launch (`open=F8`, comma-separated keyboard alternatives, or
`open=F8;open_pad=RB+Left`); a `menu-keys.txt` in the game's `.vikit-mods`
folder uses the same syntax when no environment override exists. Choose a key
outside the runtime overlay's F9/F10 and any Viper `viper.toml` bindings; the
menu poll consumes only its own rising edge so a customized overlap is not
also delivered to the runtime overlay or title.

## Data override content

A data override replaces reads of one loose file inside the target package
with a file owned by the mod:

```json
{
  "id": "example-data",
  "target": "media/example.dat",
  "path": "data/example.dat",
  "size": 128,
  "sha256": "0000000000000000000000000000000000000000000000000000000000000000"
}
```

Rules:

- `target` is a normalized package-relative loose-file path, not an archive
  member, device path, URL, save file, or launcher/runtime file.
- `path` is inside the mod package and matches size/SHA-256 before use.
- overrides are read-only: writes, deletes, renames, attribute changes, and
  directory creation still apply to the target path or are refused by normal
  host behaviour, never redirected into the package;
- archive/container mutation is outside format v1;
- two enabled overrides for one normalized target conflict, even if their
  bytes are identical. Explicitly declare a dependency/merge mod instead.

The runtime may refuse all data overrides on a build whose file redirection
layer cannot distinguish read and write access. Refusal must be explicit in
the launch log; silent partial application is invalid.

## Launch-time merge plan

The launcher computes one deterministic launch plan containing:

1. the runtime's own enabled hook-list sources;
2. every enabled compatible v1 mod in deterministic load order;
3. patch/detour rows, settings, plugin hashes, and data overrides.

The runtime accepts either:

- `VICTORY_MOD_PLAN` (see below; the preferred v1 mechanism); or
- several hook-list paths through `VICTORY_HOOK_LISTS`, separated by `;`.
  `VICTORY_LISTED_HOOKS` remains accepted as the legacy single-source form.

`VICTORY_MOD_PLAN` names a UTF-8 text file in `VIKIT-HOOK-PLAN/1` format. This
is an internal launch format, not the distribution format. Strings are hex
encoded as UTF-8 so paths and identifiers cannot corrupt the row layout. Rows
are whitespace separated:

```text
vikit-hook-plan 1
plugin <index-hex> <sha256-hex> <size-hex> <path-utf8-hex>
patch <mod-utf8-hex> <patch-utf8-hex> <image-utf8-hex> <rva-hex> <length-hex> <original-sha256-hex> <replacement-hex>
scanpatch <mod-utf8-hex> <patch-utf8-hex> <image-utf8-hex> <start-rva-hex> <end-rva-hex> <alignment-hex> <length-hex> <crc32-hex> <original-sha256-hex> <replacement-hex>
detour <mod-utf8-hex> <patch-utf8-hex> <image-utf8-hex> <rva-hex> <length-hex> <original-sha256-hex> <rip-offsets-hexcsv-or-dash> <plugin-index-hex> <hook-name-utf8-hex> <chain-order-signed-decimal-or-dash>
scandetour <mod-utf8-hex> <patch-utf8-hex> <image-utf8-hex> <start-rva-hex> <end-rva-hex> <alignment-hex> <length-hex> <crc32-hex> <original-sha256-hex> <rip-offsets-hexcsv-or-dash> <plugin-index-hex> <hook-name-utf8-hex> <chain-order-signed-decimal-or-dash>
setting <mod-utf8-hex> <key-utf8-hex> <value-utf8-hex>
disabled <mod-utf8-hex> <patch-utf8-hex> <reason-utf8-hex>
override <mod-utf8-hex> <override-utf8-hex> <target-utf8-hex> <replacement-path-utf8-hex> <sha256-hex> <size-hex>
end
```

The runtime must reject malformed rows, duplicate plugin indexes, duplicate
hook names in one plugin, duplicate override targets, undeclared settings,
and plans with no terminating `end`.

Every patch-like row is logged once with at least:

- mod id;
- patch id;
- result (`applied`, `disabled`, `refused`, or `conflict`);
- machine-neutral reason.

The log must not print original bytes, target strings, disassembly, or private
paths. Replacement bytes are not printed either; identifiers and counts are
enough.

## Lifecycle

### Install

Installation copies a validated package into a launcher-managed per-game mods
folder. It never writes into a target-title file. Existing package content
for the same mod id is replaced only as part of one transaction; failure
leaves either the old package or no package.

### Enable, order, disable

Enable state, settings, and deterministic load order are launcher-managed
state, separate from package content. Enabling performs:

1. manifest validation;
2. target build checks;
3. dependency/conflict checks;
4. byte-range overlap checks;
5. plugin and data file size/hash checks;
6. user input-binding conflict checks.

Disabling only removes the mod from the next launch plan. Because patches are
in memory, there is nothing to unpatch on disk.

### Update

Updating is install of a newer package plus explicit preservation or reset of
settings according to schema-compatible keys. Removed settings are dropped;
new settings receive defaults. A target-build or dependency failure keeps the
old version enabled when possible and shows the error.

### Uninstall

Uninstall removes the launcher-managed package and state for that mod. It
must not remove or rewrite target-title files. A correct uninstall leaves the
target folder byte-identical to its state before install except for removal
of launcher-managed files that the launcher itself added. Empty launcher
folders are removed.

### Launch with no mods

The launcher provides a no-mods launch. It does not pass v1 plans, plugin
DLLs, legacy script plugins, proxy staging, or mod patch hook lists. The
runtime's own compatibility/performance hook source may still be passed only
when the user explicitly configured it outside the mod system; the launcher
must label that honestly rather than calling the launch unmodified.

## Refusal boundaries

A mod or mechanism is invalid when it would:

- modify target-title files on disk;
- contain target-title executables, code bytes, extracted data, assets,
  strings, screenshots, audio, copied disassembly, or decompilation;
- defeat or weaken encryption, DRM, licensing, entitlement, activation,
  anti-tamper, or access controls;
- contact online services or affect multiplayer, matchmaking, anti-cheat,
  other players, or shared economies;
- bypass safety, parental-control, age, or content-protection systems;
- automate gameplay input in a way aimed at other players;
- require the runtime to ignore a failed hash, bounds, protection, or
  compatibility check.

Refusal is per patch when the rest of the mod can remain coherent. It is per
mod when a `required` patch, plugin integrity check, dependency, or chain is
affected. It is per launch when ordering or ownership cannot be determined.

## Legacy kinds

Format v1 does not replace the launcher's legacy mod kinds by itself:

- executable-copy patchers are legacy and deprecated for new work because
  they write modified target executables to disk;
- unmanaged script DLLs are legacy native code without declarative patch
  ownership or conflict metadata;
- archive hunk packages are legacy because they rewrite loose target files
  transactionally rather than applying overrides in memory;
- runtime-adjacent display proxies are outside the title-patch model.

New title-specific work should use format v1. Legacy kinds may remain for
compatibility, but the launcher must warn when they cannot participate in v1
conflict detection.
