//! VIKit mod-plan v1 loading and in-memory patch application.
//!
//! The plan contains no original target bytes: only lengths and SHA-256
//! digests. Every row is checked immediately before use and refused on any
//! mismatch. Native plugins are optional and supply only the hook entry points
//! named by detour rows through the documented ABI.
//!
//! Ported from `core/crates/victory-loader/src/listed_hooks/mod_plan.rs`; the
//! menu-page ABI is carried by the same `v1` `MenuServices` table as the
//! legacy runtime and is inert unless `LARP_MENU=1` (or `VICTORY_MENU=1`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{CStr, OsStr};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, VirtualQuery,
};

use crate::detour;
use crate::sha256::{digest_hex, file_hex};

const MAX_SCAN_SPAN: usize = 1024 * 1024;
const MAX_PATCH: usize = 15;
const MAX_DISPLACED: usize = 19;

#[derive(Clone, Debug)]
struct PluginRow {
    index: usize,
    sha256: String,
    size: usize,
    path: PathBuf,
}

#[derive(Clone, Debug)]
struct PatchRow {
    mod_id: String,
    patch_id: String,
    image: String,
    locator: Locator,
    length: usize,
    original_sha256: String,
    replacement: Vec<u8>,
}

#[derive(Clone, Debug)]
struct DetourRow {
    mod_id: String,
    patch_id: String,
    image: String,
    locator: Locator,
    length: usize,
    original_sha256: String,
    rip_relative: Vec<usize>,
    plugin_index: usize,
    hook_name: String,
    chain_order: Option<i32>,
}

#[derive(Clone, Debug)]
enum Locator {
    Rva(usize),
    Scan {
        start: usize,
        end: usize,
        alignment: usize,
        crc32: u32,
    },
}

#[derive(Clone, Debug)]
enum Row {
    Patch(PatchRow),
    Detour(DetourRow),
    Disabled {
        mod_id: String,
        patch_id: String,
        reason: String,
    },
}

#[derive(Clone, Debug)]
pub struct DataOverride {
    pub mod_id: String,
    pub id: String,
    pub target: String,
    pub replacement: PathBuf,
}

#[derive(Clone, Debug, Default)]
struct OverrideRow {
    mod_id: String,
    id: String,
    target: String,
    replacement: PathBuf,
    sha256: String,
    size: usize,
}

#[derive(Default)]
struct Plan {
    plugins: Vec<PluginRow>,
    rows: Vec<Row>,
    settings: BTreeMap<(String, String), String>,
    overrides: Vec<OverrideRow>,
}

#[derive(Clone, Debug, Default)]
pub struct ModPlanReport {
    pub plugins_loaded: u32,
    pub patches_applied: u32,
    pub patches_disabled: u32,
    pub patches_refused: u32,
    pub conflicts: u32,
    pub overrides: Vec<DataOverride>,
}

/// The image rows are checked against: RVA bounds and mapped executable pages.
struct Image {
    base: usize,
    size: usize,
}

impl Image {
    fn code_bytes(&self, rva: usize, len: usize) -> Option<(usize, Vec<u8>)> {
        if rva.checked_add(len)? > self.size {
            return None;
        }
        let at = self.base.checked_add(rva)?;
        let mut region = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: VirtualQuery writes to a local structure and accepts any address.
        let found = unsafe { VirtualQuery(at as *const _, &mut region, size_of_val(&region)) };
        if found == 0
            || region.AllocationBase as usize != self.base
            || region.State != MEM_COMMIT
            || region.Protect & PAGE_GUARD != 0
            || !matches!(
                region.Protect & 0xff,
                PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
            )
            || at.checked_add(len)?
                > (region.BaseAddress as usize).checked_add(region.RegionSize)?
        {
            return None;
        }
        // SAFETY: the queried range is committed executable memory of the image.
        let bytes = unsafe { std::slice::from_raw_parts(at as *const u8, len) }.to_vec();
        Some((at, bytes))
    }
}

fn hex(word: &str) -> Option<usize> {
    usize::from_str_radix(word.trim_start_matches("0x"), 16).ok()
}

fn unhex(word: &str) -> Option<Vec<u8>> {
    if !word.is_ascii() || word.len() % 2 != 0 {
        return None;
    }
    (0..word.len() / 2)
        .map(|i| u8::from_str_radix(&word[2 * i..2 * i + 2], 16).ok())
        .collect()
}

fn text(word: &str) -> Option<String> {
    String::from_utf8(unhex(word)?).ok()
}

fn number(word: &str) -> Option<usize> {
    hex(word)
}

fn sha(word: &str) -> Option<String> {
    let lower = word.to_ascii_lowercase();
    (lower.len() == 64 && lower.bytes().all(|b| b.is_ascii_hexdigit())).then_some(lower)
}

fn crc_word(word: &str) -> Option<u32> {
    u32::from_str_radix(word.trim_start_matches("0x"), 16).ok()
}

fn rip_list(word: &str) -> Option<Vec<usize>> {
    if word == "-" {
        return Some(Vec::new());
    }
    let list = word.strip_prefix("rip=")?;
    if list.is_empty() {
        return None;
    }
    list.split(',').map(hex).collect()
}

fn locator(words: &[&str], scanned: bool) -> Option<(Locator, usize)> {
    if scanned {
        let start = number(*words.first()?)?;
        let end = number(*words.get(1)?)?;
        let alignment = number(*words.get(2)?)?.max(1);
        let length = number(*words.get(3)?)?;
        let crc32 = crc_word(*words.get(4)?)?;
        let digest = sha(*words.get(5)?)?;
        if start >= end || end - start > MAX_SCAN_SPAN || alignment == 0 || alignment > 4096 {
            return None;
        }
        Some((
            Locator::Scan {
                start,
                end,
                alignment,
                crc32,
            },
            (length, digest).0,
        ))
    } else {
        let rva = number(*words.first()?)?;
        let length = number(*words.get(1)?)?;
        let digest = sha(*words.get(2)?)?;
        Some((Locator::Rva(rva), (length, digest).0))
    }
}

fn parse_patch(words: &[&str], scanned: bool) -> Option<PatchRow> {
    let fixed = if scanned { 10 } else { 7 };
    if words.len() != fixed {
        return None;
    }
    let mod_id = text(words[0])?;
    let patch_id = text(words[1])?;
    let image = text(words[2])?;
    let (locator, length) = locator(&words[3..], scanned)?;
    let digest_index = if scanned { 8 } else { 5 };
    let replacement_index = if scanned { 9 } else { 6 };
    let original_sha256 = sha(words[digest_index])?;
    let replacement = unhex(words[replacement_index])?;
    if replacement.len() != length || length == 0 || length > MAX_PATCH {
        return None;
    }
    Some(PatchRow {
        mod_id,
        patch_id,
        image,
        locator,
        length,
        original_sha256,
        replacement,
    })
}

fn parse_detour(words: &[&str], scanned: bool) -> Option<DetourRow> {
    let fixed = if scanned { 13 } else { 10 };
    if words.len() != fixed {
        return None;
    }
    let mod_id = text(words[0])?;
    let patch_id = text(words[1])?;
    let image = text(words[2])?;
    let (locator, length) = locator(&words[3..], scanned)?;
    if !(5..=MAX_DISPLACED).contains(&length) {
        return None;
    }
    let base = if scanned { 8 } else { 5 };
    let original_sha256 = sha(words[base])?;
    let rip_relative = rip_list(words[base + 1])?;
    if rip_relative.iter().any(|&at| at + 4 > length) {
        return None;
    }
    let plugin_index = number(words[base + 2])?;
    let hook_name = text(words[base + 3])?;
    let chain_order = match words[base + 4] {
        "-" => None,
        value => value.parse::<i32>().ok(),
    };
    Some(DetourRow {
        mod_id,
        patch_id,
        image,
        locator,
        length,
        original_sha256,
        rip_relative,
        plugin_index,
        hook_name,
        chain_order,
    })
}

fn parse_plan(input: &str) -> Result<Plan, String> {
    let mut lines = input.lines();
    if lines.next().map(str::trim) != Some("vikit-hook-plan 1") {
        return Err("plan does not start with `vikit-hook-plan 1`".into());
    }
    let mut plan = Plan::default();
    let mut plugin_indexes = BTreeSet::new();
    let mut ended = false;
    for raw in lines {
        let line = raw.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.first().copied() {
            Some("end") if words.len() == 1 => {
                ended = true;
                break;
            }
            Some("plugin") if words.len() == 5 => {
                let index = number(words[1]).ok_or("bad plugin index")?;
                if !plugin_indexes.insert(index) {
                    return Err("duplicate plugin index".into());
                }
                let sha256 = sha(words[2]).ok_or("bad plugin SHA-256")?;
                let size = number(words[3]).ok_or("bad plugin size")?;
                let path = text(words[4]).map(PathBuf::from).ok_or("bad plugin path")?;
                plan.plugins.push(PluginRow {
                    index,
                    sha256,
                    size,
                    path,
                });
            }
            Some("patch") => {
                let row = parse_patch(&words[1..], false).ok_or("malformed patch row")?;
                plan.rows.push(Row::Patch(row));
            }
            Some("scanpatch") => {
                let row = parse_patch(&words[1..], true).ok_or("malformed scanpatch row")?;
                plan.rows.push(Row::Patch(row));
            }
            Some("detour") => {
                let row = parse_detour(&words[1..], false).ok_or("malformed detour row")?;
                plan.rows.push(Row::Detour(row));
            }
            Some("scandetour") => {
                let row = parse_detour(&words[1..], true).ok_or("malformed scandetour row")?;
                plan.rows.push(Row::Detour(row));
            }
            Some("disabled") if words.len() == 4 => {
                plan.rows.push(Row::Disabled {
                    mod_id: text(words[1]).ok_or("bad disabled mod id")?,
                    patch_id: text(words[2]).ok_or("bad disabled patch id")?,
                    reason: text(words[3]).ok_or("bad disabled reason")?,
                });
            }
            Some("setting") if words.len() == 4 => {
                let mod_id = text(words[1]).ok_or("bad setting mod")?;
                let key = text(words[2]).ok_or("bad setting key")?;
                let value = text(words[3]).ok_or("bad setting value")?;
                plan.settings.insert((mod_id, key), value);
            }
            Some("override") if words.len() == 7 => {
                plan.overrides.push(OverrideRow {
                    mod_id: text(words[1]).ok_or("bad override mod")?,
                    id: text(words[2]).ok_or("bad override id")?,
                    target: text(words[3]).ok_or("bad override target")?,
                    replacement: text(words[4])
                        .map(PathBuf::from)
                        .ok_or("bad override path")?,
                    sha256: sha(words[5]).ok_or("bad override SHA-256")?,
                    size: number(words[6]).ok_or("bad override size")?,
                });
            }
            _ => {
                return Err(format!(
                    "malformed plan row: {}",
                    words.first().unwrap_or(&"<empty>")
                ));
            }
        }
    }
    if !ended {
        return Err("plan has no terminating end row".into());
    }
    Ok(plan)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn resolve(
    image: &Image,
    locator: &Locator,
    length: usize,
    digest: &str,
) -> Option<(usize, Vec<u8>)> {
    let rva = match locator {
        Locator::Rva(rva) => *rva,
        Locator::Scan {
            start,
            end,
            alignment,
            crc32: wanted_crc,
        } => {
            let span = end.checked_sub(*start)?;
            if span == 0 || span > MAX_SCAN_SPAN || length == 0 || length > span {
                return None;
            }
            let (_, bytes) = image.code_bytes(*start, span)?;
            let mut found = Vec::new();
            let step = (*alignment).max(1);
            let mut pos = 0usize;
            while pos + length <= bytes.len() {
                let window = &bytes[pos..pos + length];
                if crc32(window) == *wanted_crc && digest_hex(window) == digest {
                    found.push(*start + pos);
                    if found.len() > 1 {
                        return None;
                    }
                }
                pos = pos.checked_add(step)?;
            }
            *found.first()?
        }
    };
    let (target, bytes) = image.code_bytes(rva, length)?;
    (digest_hex(&bytes) == digest).then_some((target, bytes))
}

fn key_range(row: &Row) -> Option<(usize, usize, bool, Option<i32>, usize)> {
    match row {
        Row::Patch(p) => {
            let (start, end) = match p.locator {
                Locator::Rva(rva) => (rva, rva.checked_add(p.length)?),
                Locator::Scan { start, end, .. } => (start, end),
            };
            Some((start, end, false, None, p.length))
        }
        Row::Detour(d) => {
            let (start, end) = match d.locator {
                Locator::Rva(rva) => (rva, rva.checked_add(d.length)?),
                Locator::Scan { start, end, .. } => (start, end),
            };
            Some((start, end, true, d.chain_order, d.length))
        }
        Row::Disabled { .. } => None,
    }
}

fn conflicting_rows(rows: &[Row]) -> HashSet<usize> {
    let mut out = HashSet::new();
    for i in 0..rows.len() {
        let Some(a) = key_range(&rows[i]) else {
            continue;
        };
        for j in i + 1..rows.len() {
            let Some(b) = key_range(&rows[j]) else {
                continue;
            };
            if a.0 >= b.1 || b.0 >= a.1 {
                continue;
            }
            let same_detour_target = a.2 && b.2 && a.0 == b.0 && a.4 == b.4;
            let chained = same_detour_target && a.3.is_some() && b.3.is_some() && a.3 != b.3;
            if !chained {
                out.insert(i);
                out.insert(j);
            }
        }
    }
    out
}

#[repr(C)]
struct HookEntry {
    name: *const i8,
    hook: usize,
    original: *mut u64,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
struct HookTable {
    struct_size: u32,
    abi_version: u32,
    count: u32,
    reserved: u32,
    hooks: *const HookEntry,
}

#[repr(C)]
struct HostServices {
    struct_size: u32,
    abi_version: u32,
    image_base: usize,
    image_size: u64,
    log: unsafe extern "system" fn(u32, *const u8, usize),
    setting: unsafe extern "system" fn(*const i8, *const i8, *mut i8, u32, *mut u32) -> i32,
    /// The `v1` menu page/services table (`vikit_mod_abi.h`). Present even
    /// with the menu off: its functions refuse while `LARP_MENU` is unset, as
    /// the legacy runtime does.
    menu: *const MenuV1,
}

/// `VikitModMenuItemV1`, byte for byte from `vikit_mod_abi.h`.
#[repr(C)]
struct MenuItemV1 {
    struct_size: u32,
    item_type: u32,
    id: *const i8,
    label: *const i8,
    min: i64,
    max: i64,
    step: i64,
    min_float: f64,
    max_float: f64,
    step_float: f64,
    choices: *const *const i8,
    choice_count: u32,
    value: i64,
    flags: u32,
    submenu: *const i8,
    on_action: Option<unsafe extern "C-unwind" fn(*mut core::ffi::c_void)>,
    on_change: Option<unsafe extern "C-unwind" fn(*mut core::ffi::c_void, i64)>,
    on_change_float: Option<unsafe extern "C-unwind" fn(*mut core::ffi::c_void, f64)>,
    user: *mut core::ffi::c_void,
}

/// `VikitModMenuItemStateV1`, byte for byte from `vikit_mod_abi.h`.
#[repr(C)]
struct MenuItemStateV1 {
    struct_size: u32,
    flags: u32,
    value: i64,
    enabled: u32,
    reserved: u32,
}

/// `VikitModMenuV1`, the `v1` menu host table.
#[repr(C)]
struct MenuV1 {
    struct_size: u32,
    abi_version: u32,
    add_page: unsafe extern "system" fn(*const i8, *const i8, *const i8) -> i32,
    add_item: unsafe extern "system" fn(*const i8, *const i8, *const MenuItemV1) -> i32,
    set_item_state: unsafe extern "system" fn(*const i8, *const i8, *const MenuItemStateV1) -> i32,
    pump: unsafe extern "system" fn() -> i32,
}

unsafe extern "system" fn menu_add_page(
    mod_id: *const i8,
    page_id: *const i8,
    title: *const i8,
) -> i32 {
    let (Some(mod_id), Some(page_id), Some(title)) =
        (c_string(mod_id), c_string(page_id), c_string(title))
    else {
        return larp_core::menu::INVALID_ARGUMENT;
    };
    larp_core::menu::add_page(&mod_id, &page_id, &title)
}

unsafe extern "system" fn menu_add_item(
    mod_id: *const i8,
    page_id: *const i8,
    item: *const MenuItemV1,
) -> i32 {
    if item.is_null() {
        return larp_core::menu::INVALID_ARGUMENT;
    }
    let (Some(mod_id), Some(page_id)) = (c_string(mod_id), c_string(page_id)) else {
        return larp_core::menu::INVALID_ARGUMENT;
    };
    // SAFETY: the ABI promises a struct of at least struct_size bytes during
    // the call.
    let item = unsafe { &*item };
    if item.struct_size < size_of::<MenuItemV1>() as u32 || item.flags & !1 != 0 {
        return larp_core::menu::INVALID_ARGUMENT;
    }
    let (Some(id), Some(label)) = (c_string(item.id), c_string(item.label)) else {
        return larp_core::menu::INVALID_ARGUMENT;
    };
    let submenu = c_string(item.submenu);
    let mut choices = Vec::new();
    if !item.choices.is_null() {
        for i in 0..item.choice_count as usize {
            // SAFETY: the ABI promises that many entries.
            let choice = unsafe { *item.choices.add(i) };
            if let Some(text) = c_string(choice) {
                choices.push(text);
            }
        }
    }
    let def = larp_core::menu::ItemDef {
        id,
        label,
        kind: item.item_type,
        min: item.min,
        max: item.max,
        step: item.step,
        fmin: item.min_float,
        fmax: item.max_float,
        fstep: item.step_float,
        choices,
        value: item.value,
        enabled: item.flags & 1 != 0,
        submenu,
        callbacks: larp_core::menu::Callbacks {
            action: item.on_action,
            change: item.on_change,
            change_float: item.on_change_float,
            user: item.user as usize,
        },
    };
    larp_core::menu::add_item(&mod_id, &page_id, def)
}

unsafe extern "system" fn menu_set_item_state(
    mod_id: *const i8,
    item_id: *const i8,
    state: *const MenuItemStateV1,
) -> i32 {
    if state.is_null() {
        return larp_core::menu::INVALID_ARGUMENT;
    }
    let (Some(mod_id), Some(item_id)) = (c_string(mod_id), c_string(item_id)) else {
        return larp_core::menu::INVALID_ARGUMENT;
    };
    // SAFETY: the ABI promises a struct of at least struct_size bytes.
    let state = unsafe { &*state };
    if state.struct_size < size_of::<MenuItemStateV1>() as u32 {
        return larp_core::menu::INVALID_ARGUMENT;
    }
    larp_core::menu::set_item_state(
        &mod_id,
        &item_id,
        state.value,
        state.enabled != 0,
        state.flags & 1 != 0,
    )
}

unsafe extern "system" fn menu_pump() -> i32 {
    // A mod with a script tick calls this from that tick.
    larp_core::menu::note_tick();
    larp_core::menu::pump();
    larp_core::menu::OK
}

static MENU_V1: MenuV1 = MenuV1 {
    struct_size: size_of::<MenuV1>() as u32,
    abi_version: 1,
    add_page: menu_add_page,
    add_item: menu_add_item,
    set_item_state: menu_set_item_state,
    pump: menu_pump,
};

#[repr(C)]
struct PluginInfo {
    struct_size: u32,
    abi_version: u32,
    plugin_version: u32,
    flags: u32,
}

type HooksExport = unsafe extern "system" fn() -> *const HookTable;
type InitExport = unsafe extern "system" fn(*const HostServices, *mut PluginInfo) -> i32;

fn wide(path: &OsStr) -> Vec<u16> {
    path.encode_wide().chain(Some(0)).collect()
}

fn c_string(ptr: *const i8) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the plugin ABI requires a NUL-terminated static UTF-8 string.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn load_plugins(
    rows: &[PluginRow],
) -> (
    u32,
    HashMap<(usize, String), (usize, *mut u64)>,
    Vec<*mut core::ffi::c_void>,
) {
    let mut loaded = 0;
    let mut hooks = HashMap::new();
    let mut modules = Vec::new();
    for row in rows {
        tracing::info!(plugin_index = row.index, "v1 mod plan: plugin check");
        let Ok(meta) = std::fs::metadata(&row.path) else {
            tracing::warn!(
                plugin_index = row.index,
                result = "refused",
                reason = "missing plugin",
                "v1 mod plugin"
            );
            continue;
        };
        if meta.len() != row.size as u64
            || file_hex(&row.path).ok().as_deref() != Some(row.sha256.as_str())
        {
            tracing::warn!(
                plugin_index = row.index,
                result = "refused",
                reason = "plugin hash or size mismatch",
                "v1 mod plugin"
            );
            continue;
        }
        tracing::info!(
            plugin_index = row.index,
            "v1 mod plan: plugin hash ok, loading"
        );
        // SAFETY: the package has been size/hash checked. The module is never unloaded.
        let module = unsafe { LoadLibraryW(wide(row.path.as_os_str()).as_ptr()) };
        if module.is_null() {
            tracing::warn!(
                plugin_index = row.index,
                result = "refused",
                reason = "plugin load failed",
                "v1 mod plugin"
            );
            continue;
        }
        tracing::info!(plugin_index = row.index, "v1 mod plan: plugin loaded");
        modules.push(module);
        loaded += 1;
        // SAFETY: export name is static and NUL-terminated.
        let Some(export) =
            (unsafe { GetProcAddress(module, c"vikit_mod_hooks_v1".as_ptr().cast()) })
        else {
            continue;
        };
        let export: HooksExport = unsafe { std::mem::transmute(export) };
        // SAFETY: the ABI requires a static table.
        let table = unsafe { export() };
        if table.is_null() {
            continue;
        }
        // SAFETY: the ABI requires the table and entries to remain valid.
        let table = unsafe { &*table };
        if table.abi_version != 1
            || table.struct_size < size_of::<HookTable>() as u32
            || table.hooks.is_null()
        {
            continue;
        }
        let entries = unsafe { std::slice::from_raw_parts(table.hooks, table.count as usize) };
        let mut names = HashSet::new();
        for entry in entries {
            let Some(name) = c_string(entry.name) else {
                continue;
            };
            if entry.hook == 0 || entry.original.is_null() || !names.insert(name.clone()) {
                continue;
            }
            hooks.insert((row.index, name), (entry.hook, entry.original));
        }
    }
    (loaded, hooks, modules)
}

fn settings() -> &'static Mutex<BTreeMap<(String, String), String>> {
    static SETTINGS: OnceLock<Mutex<BTreeMap<(String, String), String>>> = OnceLock::new();
    SETTINGS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

unsafe extern "system" fn service_log(level: u32, bytes: *const u8, len: usize) {
    if bytes.is_null() && len != 0 {
        return;
    }
    // SAFETY: the ABI supplies len bytes at bytes.
    let text = unsafe { std::slice::from_raw_parts(bytes, len) };
    let text = String::from_utf8_lossy(text);
    match level {
        1 => tracing::error!(plugin = true, "{text}"),
        2 => tracing::warn!(plugin = true, "{text}"),
        4 => tracing::debug!(plugin = true, "{text}"),
        _ => tracing::info!(plugin = true, "{text}"),
    }
}

unsafe extern "system" fn service_setting(
    mod_id: *const i8,
    key: *const i8,
    out: *mut i8,
    capacity: u32,
    out_len: *mut u32,
) -> i32 {
    if mod_id.is_null() || key.is_null() || out_len.is_null() {
        return 3;
    }
    let (Some(mod_id), Some(key)) = (c_string(mod_id), c_string(key)) else {
        return 3;
    };
    let map = settings().lock().unwrap_or_else(|e| e.into_inner());
    let Some(value) = map.get(&(mod_id, key)) else {
        // SAFETY: checked non-null above.
        unsafe { *out_len = 0 };
        return 1;
    };
    let bytes = value.as_bytes();
    // SAFETY: checked non-null above.
    unsafe { *out_len = bytes.len() as u32 };
    if !out.is_null() && capacity as usize >= bytes.len() {
        // SAFETY: caller guarantees capacity writable bytes.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast(), bytes.len()) };
    }
    if (capacity as usize) < bytes.len() {
        16
    } else {
        0
    }
}

fn log_row(mod_id: &str, patch_id: &str, result: &'static str, reason: &str) {
    tracing::info!(mod_id, patch_id, result, reason, "v1 mod patch");
}

fn verify_overrides(rows: &[OverrideRow], report: &mut ModPlanReport) {
    let mut targets = BTreeSet::new();
    for row in rows {
        let normalized = normalize_override_target(&row.target);
        let valid = !normalized.is_empty()
            && !normalized.starts_with('/')
            && !normalized.contains(':')
            && normalized
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
        if !valid {
            report.patches_refused += 1;
            tracing::warn!(
                mod_id = row.mod_id,
                patch_id = row.id,
                result = "refused",
                reason = "invalid data override target",
                "v1 mod patch"
            );
            continue;
        }
        if !targets.insert(normalized) {
            report.conflicts += 1;
            tracing::warn!(
                mod_id = row.mod_id,
                patch_id = row.id,
                result = "conflict",
                reason = "duplicate data override target",
                "v1 mod patch"
            );
            continue;
        }
        let ok = std::fs::metadata(&row.replacement)
            .map(|m| m.len() == row.size as u64)
            .unwrap_or(false)
            && file_hex(&row.replacement).ok().as_deref() == Some(row.sha256.as_str());
        if !ok {
            report.patches_refused += 1;
            tracing::warn!(
                mod_id = row.mod_id,
                patch_id = row.id,
                result = "refused",
                reason = "data override hash or size mismatch",
                "v1 mod patch"
            );
            continue;
        }
        report.overrides.push(DataOverride {
            mod_id: row.mod_id.clone(),
            id: row.id.clone(),
            target: row.target.clone(),
            replacement: row.replacement.clone(),
        });
    }
}

fn normalize_override_target(target: &str) -> String {
    let mut text = target.replace('\\', "/").to_ascii_lowercase();
    while let Some(rest) = text.strip_prefix("./") {
        text = rest.to_owned();
    }
    text.trim_start_matches('/').to_owned()
}

fn override_registry() -> &'static Mutex<BTreeMap<String, DataOverride>> {
    static REGISTRY: OnceLock<Mutex<BTreeMap<String, DataOverride>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Publishes validated v1 data overrides for the filesystem redirection layer.
pub fn publish_data_overrides(overrides: &[DataOverride]) {
    let mut registry = override_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    registry.clear();
    for one in overrides {
        registry.insert(normalize_override_target(&one.target), one.clone());
    }
}

/// The override for a normalized package-relative target, if one was published.
pub fn data_override(target: &str) -> Option<DataOverride> {
    override_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&normalize_override_target(target))
        .cloned()
}

/// Clears every published override (tests and process teardown only).
pub fn clear_data_overrides() {
    override_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

/// One byte range in the title that the runtime itself intends to patch or
/// detour. `rva` and `len` are image-relative.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSite {
    pub name: String,
    pub rva: usize,
    pub len: usize,
}

static INTERNAL_HOOK_SITES: Mutex<Vec<HookSite>> = Mutex::new(Vec::new());
static DEFER_PLUGIN_INIT: AtomicBool = AtomicBool::new(false);
static PENDING_PLUGIN_INIT: Mutex<Option<(usize, usize, Vec<usize>)>> = Mutex::new(None);

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

fn internal_conflict(rva: usize, len: usize) -> Option<HookSite> {
    let sites = INTERNAL_HOOK_SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut found: Vec<&HookSite> = sites
        .iter()
        .filter(|site| {
            site.len != 0
                && overlaps(
                    (rva, rva.saturating_add(len)),
                    (site.rva, site.rva.saturating_add(site.len)),
                )
        })
        .collect();
    found.sort_by_key(|site| (site.rva, site.name.clone()));
    found.first().map(|site| (*site).clone())
}

static APPLIED_WRITE_RANGES: Mutex<Vec<(usize, usize, String)>> = Mutex::new(Vec::new());

fn note_applied_write(target: usize, len: usize, label: String) {
    APPLIED_WRITE_RANGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((target, target.saturating_add(len), label));
}

/// The v1 row whose already-written bytes overlap `[target, target+len)`.
/// Runtime write primitives use this as a last line of defence for hook sites
/// that are not representable in the data-driven preflight tables.
pub(crate) fn applied_write_conflict(target: usize, len: usize) -> Option<String> {
    let end = target.saturating_add(len);
    APPLIED_WRITE_RANGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(start, stop, _)| target < *stop && *start < end)
        .map(|(_, _, label)| label.clone())
}

#[cfg(test)]
fn clear_applied_write_ranges() {
    APPLIED_WRITE_RANGES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn initialise_modules(base: usize, size: usize, modules: &[usize], report: &mut ModPlanReport) {
    let services = HostServices {
        struct_size: size_of::<HostServices>() as u32,
        abi_version: 1,
        image_base: base,
        image_size: size as u64,
        log: service_log,
        setting: service_setting,
        menu: &MENU_V1,
    };
    for (index, module) in modules.iter().copied().enumerate() {
        let module = module as *mut core::ffi::c_void;
        // SAFETY: export lookup on a module kept loaded for the process.
        let Some(export) =
            (unsafe { GetProcAddress(module, c"vikit_mod_init_v1".as_ptr().cast()) })
        else {
            continue;
        };
        tracing::info!(index, "v1 mod plan: plugin init");
        let init: InitExport = unsafe { std::mem::transmute(export) };
        let mut info = PluginInfo {
            struct_size: size_of::<PluginInfo>() as u32,
            abi_version: 1,
            plugin_version: 0,
            flags: 0,
        };
        // SAFETY: ABI-shaped pointers; the plugin owns its behaviour.
        let rc = unsafe { init(&services, &mut info) };
        tracing::info!(index, rc, "v1 mod plan: plugin init returned");
        if rc != 0 || info.abi_version != 1 {
            report.patches_refused += 1;
            tracing::warn!(
                result = "refused",
                reason = "plugin initialisation failed",
                rc,
                "v1 mod plugin"
            );
        }
    }
}

/// A v1 plan whose byte patches and detours have been applied, with plugin
/// initialisation deferred until after the runtime's internal hooks.
pub struct ModPlanApplication {
    report: ModPlanReport,
}

impl ModPlanApplication {
    pub fn report(&self) -> &ModPlanReport {
        &self.report
    }

    /// Runs deferred `vikit_mod_init_v1` exports on a generously sized worker.
    pub fn finish_plugins(mut self) -> ModPlanReport {
        let pending = PENDING_PLUGIN_INIT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((base, size, modules)) = pending {
            let fallback = self.report.clone();
            let mut report = self.report;
            report = match std::thread::Builder::new()
                .name("larp-mod-init".into())
                .stack_size(16 * 1024 * 1024)
                .spawn(move || {
                    let mut report = report;
                    initialise_modules(base, size, &modules, &mut report);
                    report
                }) {
                Ok(handle) => handle.join().unwrap_or_else(|_| {
                    tracing::warn!("v1 mod plan: plugin-init worker panicked");
                    ModPlanReport {
                        patches_refused: 1,
                        ..fallback
                    }
                }),
                Err(error) => {
                    tracing::warn!(%error, "v1 mod plan: no plugin-init worker");
                    fallback.clone()
                }
            };
            self.report = report;
        }
        self.report
    }
}

/// Applies v1 byte patches and detours now, deferring plugin initialisation.
/// `internal_sites` are the runtime's planned writes; overlapping rows become
/// deterministic named conflicts. Call [`ModPlanApplication::finish_plugins`]
/// after installing those runtime hooks.
///
/// # Safety
/// Same image residency/lifetime contract as [`apply_mod_plan`].
pub unsafe fn start_mod_plan(
    name: &str,
    base: usize,
    size: usize,
    internal_sites: &[HookSite],
) -> ModPlanApplication {
    *INTERNAL_HOOK_SITES
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = internal_sites.to_vec();
    *PENDING_PLUGIN_INIT
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    DEFER_PLUGIN_INIT.store(true, Ordering::SeqCst);
    // SAFETY: forwarded contract.
    let report = unsafe { apply_mod_plan(name, base, size) };
    DEFER_PLUGIN_INIT.store(false, Ordering::SeqCst);
    ModPlanApplication { report }
}

/// Applies the v1 mod plan named by `LARP_MOD_PLAN` (or `VICTORY_MOD_PLAN`)
/// for one image.
///
/// The work runs on a thread with a generous stack: the loader can call this
/// from a thread whose remaining stack is too small for hashing, plugin loading
/// and a plugin's initialiser. The target image is not running yet, so the
/// thread change is invisible to the plan's effect.
///
/// # Safety
/// The image stays resident, no target code has run, and plugin hook function
/// signatures/contracts are owned by their mod packages.
pub unsafe fn apply_mod_plan(name: &str, base: usize, size: usize) -> ModPlanReport {
    let owned = name.to_owned();
    match std::thread::Builder::new()
        .name("larp-mod-plan".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            // SAFETY: the caller guarantees the image is resident and no
            // target code has run; the values were copied into the closure.
            unsafe { apply_mod_plan_inner(&owned, base, size) }
        }) {
        Ok(handle) => match handle.join() {
            Ok(report) => report,
            Err(_) => {
                tracing::warn!("v1 mod plan: worker panicked");
                ModPlanReport {
                    patches_refused: 1,
                    ..ModPlanReport::default()
                }
            }
        },
        Err(error) => {
            tracing::warn!(%error, "v1 mod plan: no worker thread");
            ModPlanReport {
                patches_refused: 1,
                ..ModPlanReport::default()
            }
        }
    }
}

unsafe fn apply_mod_plan_inner(name: &str, base: usize, size: usize) -> ModPlanReport {
    let mut report = ModPlanReport::default();
    let Some(path) =
        std::env::var_os("LARP_MOD_PLAN").or_else(|| std::env::var_os("VICTORY_MOD_PLAN"))
    else {
        return report;
    };
    tracing::info!("v1 mod plan: reading");
    let input = match std::fs::read_to_string(&path) {
        Ok(input) => input,
        Err(error) => {
            tracing::warn!(%error, "could not read LARP_MOD_PLAN");
            report.patches_refused += 1;
            return report;
        }
    };
    let plan = match parse_plan(&input) {
        Ok(plan) => plan,
        Err(error) => {
            tracing::warn!(%error, "refusing malformed v1 mod plan");
            report.patches_refused += 1;
            return report;
        }
    };
    tracing::info!(
        plugins = plan.plugins.len(),
        rows = plan.rows.len(),
        "v1 mod plan: parsed"
    );
    *settings().lock().unwrap_or_else(|e| e.into_inner()) = plan.settings.clone();
    verify_overrides(&plan.overrides, &mut report);
    publish_data_overrides(&report.overrides);
    for one in &report.overrides {
        tracing::info!(
            mod_id = one.mod_id,
            patch_id = one.id,
            result = "applied",
            "v1 data override"
        );
    }
    let image = Image { base, size };
    let conflicts = conflicting_rows(&plan.rows);
    for (index, row) in plan.rows.iter().enumerate() {
        match row {
            Row::Disabled {
                mod_id,
                patch_id,
                reason,
            } => {
                report.patches_disabled += 1;
                let reason = if reason.is_empty() {
                    "user setting"
                } else {
                    reason.as_str()
                };
                log_row(mod_id, patch_id, "disabled", reason);
            }
            Row::Patch(row) if conflicts.contains(&index) => {
                report.conflicts += 1;
                log_row(&row.mod_id, &row.patch_id, "conflict", "overlapping range");
            }
            Row::Detour(row) if conflicts.contains(&index) => {
                report.conflicts += 1;
                log_row(&row.mod_id, &row.patch_id, "conflict", "overlapping range");
            }
            _ => {}
        }
    }

    let (loaded, hooks, modules) = load_plugins(&plan.plugins);
    report.plugins_loaded = loaded;
    tracing::info!(plugins = loaded, "v1 mod plan: plugins loaded");

    for (index, row) in plan.rows.iter().enumerate() {
        let Row::Patch(row) = row else { continue };
        if conflicts.contains(&index) || !row.image.eq_ignore_ascii_case(name) {
            continue;
        }
        if row.replacement.len() != row.length || row.length == 0 || row.length > MAX_PATCH {
            report.patches_refused += 1;
            log_row(
                &row.mod_id,
                &row.patch_id,
                "refused",
                "bad replacement length",
            );
            continue;
        }
        let Some((target, bytes)) = resolve(&image, &row.locator, row.length, &row.original_sha256)
        else {
            report.patches_refused += 1;
            log_row(
                &row.mod_id,
                &row.patch_id,
                "refused",
                "original hash or locator mismatch",
            );
            continue;
        };
        let rva = target - base;
        if let Some(site) = internal_conflict(rva, row.length) {
            report.conflicts += 1;
            log_row(
                &row.mod_id,
                &row.patch_id,
                "conflict",
                &format!("overlaps runtime hook {} at {:#x}", site.name, site.rva),
            );
            continue;
        }
        if rva / 4096 != (rva + row.length - 1) / 4096 {
            report.patches_refused += 1;
            log_row(
                &row.mod_id,
                &row.patch_id,
                "refused",
                "range crosses a page",
            );
            continue;
        }
        // SAFETY: exact span hash was checked above; startup is before target code.
        match unsafe { detour::patch(target, &bytes, &row.replacement) } {
            Ok(()) => {
                note_applied_write(
                    target,
                    row.length,
                    format!("{}:{}", row.mod_id, row.patch_id),
                );
                report.patches_applied += 1;
                log_row(&row.mod_id, &row.patch_id, "applied", "hash checked");
            }
            Err(_) => {
                report.patches_refused += 1;
                log_row(
                    &row.mod_id,
                    &row.patch_id,
                    "refused",
                    "memory protection or write failed",
                );
            }
        }
    }

    #[derive(Clone)]
    struct PendingDetour {
        index: usize,
        row: DetourRow,
        target_rva: usize,
        bytes: Vec<u8>,
        hook: usize,
        original: *mut u64,
    }
    let mut pending = Vec::new();
    for (index, row) in plan.rows.iter().enumerate() {
        let Row::Detour(row) = row else { continue };
        if conflicts.contains(&index) || !row.image.eq_ignore_ascii_case(name) {
            continue;
        }
        let Some((target, bytes)) = resolve(&image, &row.locator, row.length, &row.original_sha256)
        else {
            report.patches_refused += 1;
            log_row(
                &row.mod_id,
                &row.patch_id,
                "refused",
                "original hash or locator mismatch",
            );
            continue;
        };
        let Some(&(hook, original)) = hooks.get(&(row.plugin_index, row.hook_name.clone())) else {
            report.patches_refused += 1;
            log_row(&row.mod_id, &row.patch_id, "refused", "plugin hook missing");
            continue;
        };
        let target_rva = target - base;
        if let Some(site) = internal_conflict(target_rva, row.length) {
            report.conflicts += 1;
            log_row(
                &row.mod_id,
                &row.patch_id,
                "conflict",
                &format!("overlaps runtime hook {} at {:#x}", site.name, site.rva),
            );
            continue;
        }
        pending.push(PendingDetour {
            index,
            row: row.clone(),
            target_rva,
            bytes,
            hook,
            original,
        });
    }

    let mut groups: BTreeMap<(usize, usize), Vec<PendingDetour>> = BTreeMap::new();
    for one in pending {
        groups
            .entry((one.target_rva, one.row.length))
            .or_default()
            .push(one);
    }
    for ((target_rva, _), mut group) in groups {
        group.sort_by_key(|one| {
            (
                one.row.chain_order.unwrap_or(i32::MAX),
                one.row.mod_id.clone(),
                one.index,
            )
        });
        let coherent = if group.len() == 1 {
            group[0].row.chain_order.is_none()
        } else {
            let mut orders = BTreeSet::new();
            group.iter().all(|one| {
                one.row
                    .chain_order
                    .is_some_and(|order| orders.insert(order))
            })
        };
        if !coherent {
            for one in &group {
                report.patches_refused += 1;
                log_row(
                    &one.row.mod_id,
                    &one.row.patch_id,
                    "conflict",
                    "incompatible detour chain",
                );
            }
            report.conflicts += group.len() as u32;
            continue;
        }
        let first = &group[0];
        // The detour's trampoline goes into our slot; the plugin's own
        // `original` storage then names the next hook or that trampoline.
        let slot: &'static AtomicUsize = Box::leak(Box::new(AtomicUsize::new(0)));
        // SAFETY: hash and shape were checked; plugin registration carries the hook ABI.
        let installed = unsafe {
            detour::detour(
                base + target_rva,
                &first.bytes,
                &first.row.rip_relative,
                first.hook,
                slot,
            )
        };
        match installed {
            Ok(()) => {
                note_applied_write(
                    base + target_rva,
                    first.row.length,
                    format!("{}:{}", first.row.mod_id, first.row.patch_id),
                );
                let trampoline = slot.load(Ordering::Acquire);
                for (i, one) in group.iter().enumerate() {
                    let next = if i + 1 == group.len() {
                        trampoline as u64
                    } else {
                        group[i + 1].hook as u64
                    };
                    // SAFETY: the ABI entry owns this storage for the process lifetime.
                    unsafe { *one.original = next };
                    report.patches_applied += 1;
                    log_row(
                        &one.row.mod_id,
                        &one.row.patch_id,
                        "applied",
                        "hash checked",
                    );
                }
            }
            Err(_) => {
                for one in &group {
                    report.patches_refused += 1;
                    log_row(
                        &one.row.mod_id,
                        &one.row.patch_id,
                        "refused",
                        "trampoline or write failed",
                    );
                }
            }
        }
    }

    let module_handles: Vec<usize> = modules.into_iter().map(|module| module as usize).collect();
    if DEFER_PLUGIN_INIT.load(Ordering::SeqCst) {
        *PENDING_PLUGIN_INIT
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some((base, size, module_handles));
        tracing::info!(
            "v1 mod plan: plugin initialisation deferred until runtime hooks are installed"
        );
    } else {
        initialise_modules(base, size, &module_handles, &mut report);
    }
    tracing::info!(
        plugins = report.plugins_loaded,
        applied = report.patches_applied,
        disabled = report.patches_disabled,
        refused = report.patches_refused,
        conflicts = report.conflicts,
        "v1 mod plan"
    );
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hextext(text: &str) -> String {
        text.bytes().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn parser_rejects_missing_end_and_accepts_minimal_plan() {
        assert!(parse_plan("vikit-hook-plan 1\n").is_err());
        let plan = parse_plan("vikit-hook-plan 1\nend\n").unwrap();
        assert!(plan.rows.is_empty());
    }

    #[test]
    fn parser_reads_hex_encoded_patch_and_setting() {
        let m = hextext("dev.test");
        let p = hextext("patch");
        let image = hextext("main.exe");
        let key = hextext("enabled");
        let value = hextext("true");
        let row = format!(
            "vikit-hook-plan 1\npatch {m} {p} {image} 1000 1 {} 90\nsetting {m} {key} {value}\nend\n",
            digest_hex(&[7])
        );
        let plan = parse_plan(&row).unwrap();
        assert_eq!(plan.rows.len(), 1);
        assert_eq!(
            plan.settings[&("dev.test".into(), "enabled".into())],
            "true"
        );
    }

    #[test]
    fn overlapping_rows_conflict() {
        let patch = |rva| {
            Row::Patch(PatchRow {
                mod_id: "m".into(),
                patch_id: "p".into(),
                image: "x".into(),
                locator: Locator::Rva(rva),
                length: 2,
                original_sha256: "0".repeat(64),
                replacement: vec![0; 2],
            })
        };
        let rows = vec![patch(0x10), patch(0x11)];
        assert_eq!(conflicting_rows(&rows).len(), 2);
    }

    #[test]
    fn crc32_matches_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn menu_abi_v1_layout_and_table_match_headers() {
        // `vikit_mod_abi.h` v1 layouts.
        assert_eq!(size_of::<HostServices>(), 48);
        assert_eq!(std::mem::offset_of!(HostServices, menu), 40);
        assert_eq!(size_of::<MenuV1>(), 40);
        assert_eq!(size_of::<MenuItemV1>(), 144);
        assert_eq!(size_of::<MenuItemStateV1>(), 24);
        assert_eq!(std::mem::offset_of!(MenuItemV1, submenu), 104);
        assert_eq!(std::mem::offset_of!(MenuItemV1, user), 136);
        assert_eq!(MENU_V1.struct_size, 40);
        assert_eq!(MENU_V1.abi_version, 1);
        assert!(MENU_V1.add_page as usize != 0);
        assert!(MENU_V1.add_item as usize != 0);
        assert!(MENU_V1.set_item_state as usize != 0);
        assert!(MENU_V1.pump as usize != 0);
    }

    #[test]
    fn menu_abi_refuses_null_pointers() {
        // SAFETY: the table's contract is checked before any dereference.
        unsafe {
            assert_eq!(
                menu_add_page(std::ptr::null(), std::ptr::null(), std::ptr::null()),
                larp_core::menu::INVALID_ARGUMENT
            );
            assert_eq!(
                menu_add_item(std::ptr::null(), std::ptr::null(), std::ptr::null()),
                larp_core::menu::INVALID_ARGUMENT
            );
            assert_eq!(
                menu_set_item_state(std::ptr::null(), std::ptr::null(), std::ptr::null()),
                larp_core::menu::INVALID_ARGUMENT
            );
        }
    }

    #[test]
    fn internal_conflict_is_deterministic_and_range_based() {
        *INTERNAL_HOOK_SITES
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = vec![
            HookSite {
                name: "z".into(),
                rva: 0x110,
                len: 4,
            },
            HookSite {
                name: "a".into(),
                rva: 0x100,
                len: 8,
            },
        ];
        assert_eq!(internal_conflict(0x107, 1).unwrap().name, "a");
        assert_eq!(internal_conflict(0x113, 1).unwrap().name, "z");
        assert!(internal_conflict(0x118, 1).is_none());
        INTERNAL_HOOK_SITES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    #[test]
    fn override_registry_normalizes_targets() {
        clear_data_overrides();
        publish_data_overrides(&[DataOverride {
            mod_id: "m".into(),
            id: "d".into(),
            target: r"Media\Example.DAT".into(),
            replacement: PathBuf::from("replacement.dat"),
        }]);
        let one = data_override("media/example.dat").unwrap();
        assert_eq!(one.mod_id, "m");
        assert!(data_override("./media/example.dat").is_some());
        clear_data_overrides();
    }

    #[test]
    fn invalid_override_targets_are_refused_before_use() {
        let root = std::env::temp_dir().join(format!("larp-override-row-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let replacement = root.join("replacement.dat");
        std::fs::write(&replacement, b"replacement").unwrap();
        let sha = file_hex(&replacement).unwrap();
        let row = |target: &str| OverrideRow {
            mod_id: "m".into(),
            id: "d".into(),
            target: target.into(),
            replacement: replacement.clone(),
            sha256: sha.clone(),
            size: 11,
        };
        let mut report = ModPlanReport::default();
        verify_overrides(&[row("../escape.dat"), row("media/ok.dat")], &mut report);
        assert_eq!(report.overrides.len(), 1);
        assert_eq!(report.overrides[0].target, "media/ok.dat");
        assert_eq!(report.patches_refused, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn applied_write_conflict_reports_overlap() {
        clear_applied_write_ranges();
        note_applied_write(0x1000, 8, "m:p".into());
        assert_eq!(applied_write_conflict(0x1007, 1).as_deref(), Some("m:p"));
        assert!(applied_write_conflict(0x1008, 1).is_none());
        clear_applied_write_ranges();
    }
}
