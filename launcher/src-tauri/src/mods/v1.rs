//! VIKit mod format v1 validation, local state, conflict checks, and
//! launch-plan generation. This module is title-neutral and never embeds a
//! target name, target bytes, or private machine locations.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use walkdir::WalkDir;

use crate::config::GameEntry;
use crate::sha256::sha256_file;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct V1State {
    #[serde(default)]
    pub enabled: BTreeMap<String, bool>,
    #[serde(default)]
    pub load_order: Vec<String>,
    #[serde(default)]
    pub settings: BTreeMap<String, BTreeMap<String, Value>>,
}

#[derive(Clone, Debug)]
pub struct V1Installed {
    pub id: String,
    pub root: PathBuf,
    pub manifest: Value,
    pub enabled: bool,
    pub size_bytes: u64,
}

pub fn state_path(game: &GameEntry) -> PathBuf {
    game.game_dir.join(".vikit-mods").join("v1-state.json")
}

fn packages_root(game: &GameEntry) -> PathBuf {
    game.game_dir.join(".vikit-mods").join("v1")
}

fn launch_root(game: &GameEntry) -> PathBuf {
    game.game_dir.join(".vikit-mods").join("v1-launch")
}

pub fn load_state(game: &GameEntry) -> V1State {
    std::fs::read_to_string(state_path(game))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_state(game: &GameEntry, state: &V1State) -> Result<(), String> {
    let path = state_path(game);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("writing {}: {e}", path.display()))
}

fn s<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing or invalid `{key}`"))
}

fn a<'a>(v: &'a Value, key: &str) -> Result<&'a [Value], String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing or invalid `{key}`"))
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.as_bytes()[0].is_ascii_lowercase()
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

fn valid_key(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn sha(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hexnum(text: &str) -> Option<usize> {
    usize::from_str_radix(text.trim_start_matches("0x"), 16).ok()
}

fn rel(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['/', '\\'])
        && !path.contains("\\\\")
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains(['\\', ':']))
}

fn valid_semver(text: &str) -> bool {
    let core = text.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn setting_keys(manifest: &Value) -> Result<BTreeSet<String>, String> {
    let mut keys = BTreeSet::new();
    for item in a(manifest, "settings")? {
        let key = s(item, "key")?;
        if !valid_key(key) || !keys.insert(key.to_string()) {
            return Err(format!("invalid or duplicate setting key `{key}`"));
        }
        s(item, "label")?;
        let kind = s(item, "type")?;
        let default = item
            .get("default")
            .ok_or_else(|| format!("setting `{key}` has no default"))?;
        let ok = match kind {
            "boolean" => default.is_boolean(),
            "integer" => default.is_i64() || default.is_u64(),
            "number" => default.is_number(),
            "choice" => {
                default.is_string()
                    && a(item, "choices")?
                        .iter()
                        .any(|one| one.get("value") == Some(default))
            }
            "key" | "button" => default.is_string(),
            _ => false,
        };
        if !ok {
            return Err(format!("invalid setting `{key}`"));
        }
        if matches!(kind, "key" | "button") {
            if let Some(input) = item.get("input") {
                if !matches!(
                    input.get("mode").and_then(Value::as_str),
                    Some("toggle" | "hold")
                ) {
                    return Err(format!("input setting `{key}` has unsupported mode"));
                }
            }
        }
    }
    Ok(keys)
}

fn locator(item: &Value, length: usize) -> Result<(usize, usize, bool), String> {
    let loc = item.get("locator").ok_or("missing locator")?;
    if let Some(rva) = loc.get("rva").and_then(Value::as_str).and_then(hexnum) {
        return Ok((
            rva,
            rva.checked_add(length).ok_or("locator overflow")?,
            false,
        ));
    }
    let scan = loc.get("scan").ok_or("locator must contain rva or scan")?;
    let start = scan
        .get("startRva")
        .and_then(Value::as_str)
        .and_then(hexnum)
        .ok_or("bad scan startRva")?;
    let end = scan
        .get("endRva")
        .and_then(Value::as_str)
        .and_then(hexnum)
        .ok_or("bad scan endRva")?;
    let align = scan.get("alignment").and_then(Value::as_u64).unwrap_or(1);
    let slen = scan.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
    let crc = scan
        .get("crc32")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let digest = scan
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if start >= end
        || end - start > 1024 * 1024
        || align == 0
        || align > 4096
        || slen != length
        || crc.len() != 8
        || !crc.bytes().all(|b| b.is_ascii_hexdigit())
        || !sha(digest)
    {
        return Err("invalid scan locator".into());
    }
    Ok((start, end, true))
}

fn validate_patch(
    item: &Value,
    ids: &mut BTreeSet<String>,
    settings: &BTreeSet<String>,
    detour: bool,
) -> Result<(), String> {
    let id = s(item, "id")?;
    if !valid_key(id) || !ids.insert(id.into()) {
        return Err(format!("duplicate or invalid patch id `{id}`"));
    }
    if s(item, "kind")? != if detour { "entry" } else { "bytes" } || s(item, "target")? != "main" {
        return Err(format!("patch `{id}` has invalid kind or target"));
    }
    let length = item
        .get("length")
        .and_then(Value::as_u64)
        .ok_or("missing length")? as usize;
    if if detour {
        !(5..=19).contains(&length)
    } else {
        !(1..=15).contains(&length)
    } {
        return Err(format!("patch `{id}` length is outside v1 bounds"));
    }
    locator(item, length)?;
    if !sha(s(item, "originalSha256")?) {
        return Err(format!("patch `{id}` has invalid originalSha256"));
    }
    if detour {
        if !rel(s(item, "plugin")?) || !valid_key(s(item, "hook")?) {
            return Err(format!("detour `{id}` has invalid plugin or hook"));
        }
        if let Some(list) = item.get("ripRelative").and_then(Value::as_array) {
            let mut seen = BTreeSet::new();
            for one in list {
                let at = one
                    .as_u64()
                    .ok_or_else(|| format!("detour `{id}` ripRelative must be integers"))?
                    as usize;
                if at + 4 > length || !seen.insert(at) {
                    return Err(format!("detour `{id}` has invalid ripRelative"));
                }
            }
        }
        if let Some(chain) = item.get("chain") {
            if chain
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .is_empty()
                || chain.get("order").and_then(Value::as_i64).is_none()
            {
                return Err(format!("detour `{id}` has invalid chain"));
            }
        }
    } else {
        let replacement = s(item, "replacement")?;
        if replacement.len() != length * 2 || !replacement.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("patch `{id}` replacement length mismatch"));
        }
    }
    if let Some(when) = item.get("when").and_then(Value::as_str) {
        if !settings.contains(when) {
            return Err(format!("patch `{id}` names undeclared setting `{when}`"));
        }
    }
    Ok(())
}

fn relation_id<'a>(item: &'a Value, key: &str) -> Result<&'a str, String> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing id in `{key}`"))?;
    if !valid_id(id) {
        return Err(format!("invalid mod id in `{key}`"));
    }
    if key == "requires" && item.get("version").is_some_and(|v| !v.is_string()) {
        return Err("invalid requires version".into());
    }
    if key == "conflicts" && item.get("reason").is_some_and(|v| !v.is_string()) {
        return Err("invalid conflict reason".into());
    }
    Ok(id)
}

fn file_matches(root: &Path, path: &str, item: &Value) -> Result<(), String> {
    let full = root.join(path);
    let size = item
        .get("size")
        .and_then(Value::as_u64)
        .ok_or("missing file size")?;
    let meta = std::fs::metadata(&full).map_err(|e| format!("reading {path}: {e}"))?;
    if !meta.is_file()
        || meta.len() != size
        || !sha256_file(&full)?.eq_ignore_ascii_case(s(item, "sha256")?)
    {
        return Err(format!("{path} size or SHA-256 mismatch"));
    }
    Ok(())
}

pub fn validate_manifest(manifest: &Value, root: &Path, game: &GameEntry) -> Result<(), String> {
    if manifest.get("format").and_then(Value::as_u64) != Some(1) {
        return Err("v1 manifest format must be 1".into());
    }
    let id = s(manifest, "id")?;
    if !valid_id(id)
        || s(manifest, "name")?.is_empty()
        || s(manifest, "license")?.is_empty()
        || s(manifest, "description")?.is_empty()
    {
        return Err("invalid v1 identity fields".into());
    }
    if !valid_semver(s(manifest, "version")?)
        || a(manifest, "authors")?
            .iter()
            .filter_map(Value::as_str)
            .count()
            == 0
    {
        return Err("invalid v1 version or authors".into());
    }
    let runtime = manifest.get("runtime").ok_or("missing runtime")?;
    if runtime.get("format").and_then(Value::as_u64) != Some(1) || s(runtime, "minVersion").is_err()
    {
        return Err("unsupported runtime requirement".into());
    }
    let target = manifest.get("target").ok_or("missing target")?;
    if s(target, "image")? != "main" || !sha(s(target, "executableSha256")?) {
        return Err("invalid target declaration".into());
    }
    let exe_hash =
        sha256_file(&game.exe_path).map_err(|e| format!("hashing target executable: {e}"))?;
    if !exe_hash.eq_ignore_ascii_case(s(target, "executableSha256")?) {
        return Err("this v1 mod targets a different executable build".into());
    }
    for key in ["requires", "conflicts"] {
        for item in a(manifest, key)? {
            relation_id(item, key)?;
        }
    }
    for key in ["loadAfter", "loadBefore"] {
        for item in a(manifest, key)? {
            if !item.as_str().is_some_and(valid_id) {
                return Err(format!("invalid mod id in `{key}`"));
            }
        }
    }
    let settings = setting_keys(manifest)?;
    let content = manifest.get("content").ok_or("missing content")?;
    let mut ids = BTreeSet::new();
    for item in a(content, "patches")? {
        validate_patch(item, &mut ids, &settings, false)?;
    }
    for item in a(content, "detours")? {
        validate_patch(item, &mut ids, &settings, true)?;
    }
    let mut plugins = BTreeSet::new();
    for item in a(content, "plugins")? {
        let path = s(item, "path")?;
        if !rel(path)
            || !path.to_ascii_lowercase().ends_with(".dll")
            || !plugins.insert(path.to_ascii_lowercase())
            || item.get("abi").and_then(Value::as_u64) != Some(1)
            || !sha(s(item, "sha256")?)
        {
            return Err("invalid plugin declaration".into());
        }
        file_matches(root, path, item)?;
    }
    for item in a(content, "detours")? {
        let path = s(item, "plugin")?.to_ascii_lowercase();
        if !plugins.contains(&path) {
            return Err(format!("detour names undeclared plugin {path}"));
        }
    }
    let mut targets = BTreeSet::new();
    for item in a(content, "data")? {
        let id = s(item, "id")?;
        let target = s(item, "target")?;
        let path = s(item, "path")?;
        if !valid_key(id)
            || !ids.insert(id.into())
            || !rel(target)
            || !rel(path)
            || !targets.insert(target.to_ascii_lowercase())
        {
            return Err(format!("invalid data override `{id}`"));
        }
        if let Some(when) = item.get("when").and_then(Value::as_str) {
            if !settings.contains(when) {
                return Err(format!("data override `{id}` names undeclared setting"));
            }
        }
        file_matches(root, path, item)?;
    }
    let mut declared: BTreeSet<String> = plugins.iter().cloned().collect();
    for item in a(content, "data")? {
        declared.insert(s(item, "path")?.to_ascii_lowercase());
    }
    let mut file_paths = BTreeSet::new();
    for item in a(content, "files")? {
        let path = s(item, "path")?;
        let role = s(item, "role")?;
        if !rel(path)
            || !matches!(role, "documentation" | "license" | "other")
            || !file_paths.insert(path.to_ascii_lowercase())
            || !sha(s(item, "sha256")?)
        {
            return Err("invalid file declaration".into());
        }
        file_matches(root, path, item)?;
        declared.insert(path.to_ascii_lowercase());
    }
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.map_err(|e| format!("reading package: {e}"))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .map_err(|_| "bad package path".to_string())?;
        let text = relative
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if text != "vikit-mod.json" && !declared.contains(&text) {
            return Err(format!("undeclared package file `{text}`"));
        }
    }
    Ok(())
}

pub fn install_folder(game: &GameEntry, source: &Path) -> Result<String, String> {
    let manifest_path = source.join("vikit-mod.json");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("reading vikit-mod.json: {e}"))?;
    let manifest: Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid vikit-mod.json: {e}"))?;
    validate_manifest(&manifest, source, game)?;
    let id = s(&manifest, "id")?.to_string();
    let exe_meta = std::fs::metadata(&game.exe_path).map_err(|e| e.to_string())?;
    let exe_hash = sha256_file(&game.exe_path)?;
    let dest = packages_root(game).join(&id);
    let staging = packages_root(game).join(format!(".staging-{id}"));
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging).map_err(|e| format!("creating mod staging folder: {e}"))?;
    let mut files = 0usize;
    for entry in WalkDir::new(source).follow_links(false) {
        let entry = entry.map_err(|e| format!("reading mod package: {e}"))?;
        let path = entry.path();
        let relative = path
            .strip_prefix(source)
            .map_err(|_| "bad package path".to_string())?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if entry.file_type().is_symlink()
            || (!entry.file_type().is_file() && !entry.file_type().is_dir())
        {
            let _ = std::fs::remove_dir_all(&staging);
            return Err("v1 packages may contain only regular files and directories".into());
        }
        let out = staging.join(relative);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("creating package folder: {e}"))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.len() == exe_meta.len() && sha256_file(path)? == exe_hash {
            let _ = std::fs::remove_dir_all(&staging);
            return Err("v1 package appears to contain the target executable; refusing it".into());
        }
        std::fs::copy(path, &out).map_err(|e| format!("copying {}: {e}", path.display()))?;
        files += 1;
    }
    if files == 0 {
        let _ = std::fs::remove_dir_all(&staging);
        return Err("empty v1 package".into());
    }
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| format!("replacing old v1 mod: {e}"))?;
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&staging, &dest).map_err(|e| format!("installing v1 mod: {e}"))?;
    Ok(id)
}

fn dir_size(root: &Path) -> u64 {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

pub fn scan(game: &GameEntry) -> Vec<V1Installed> {
    let state = load_state(game);
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(packages_root(game)) else {
        return out;
    };
    for entry in entries.flatten() {
        let root = entry.path();
        if !root.is_dir() || entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join("vikit-mod.json")) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Ok(id) = s(&manifest, "id").map(str::to_string) else {
            continue;
        };
        let enabled = state.enabled.get(&id).copied().unwrap_or(false);
        let size_bytes = dir_size(&root);
        out.push(V1Installed {
            id,
            root,
            manifest,
            enabled,
            size_bytes,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn set_enabled(game: &GameEntry, id: &str, enabled: bool) -> Result<(), String> {
    if !scan(game).iter().any(|one| one.id == id) {
        return Err(format!("unknown v1 mod `{id}`"));
    }
    let mut state = load_state(game);
    state.enabled.insert(id.into(), enabled);
    if enabled && !state.load_order.iter().any(|one| one == id) {
        state.load_order.push(id.into());
    }
    save_state(game, &state)
}

pub fn set_order(game: &GameEntry, ordered_ids: &[String]) -> Result<(), String> {
    let known: BTreeSet<String> = scan(game).into_iter().map(|one| one.id).collect();
    let mut state = load_state(game);
    let mut order = Vec::new();
    for id in ordered_ids.iter().filter_map(|id| id.strip_prefix("v1:")) {
        if known.contains(id) && !order.iter().any(|one| one == id) {
            order.push(id.to_string());
        }
    }
    for id in &state.load_order {
        if known.contains(id) && !order.contains(id) {
            order.push(id.clone());
        }
    }
    state.load_order = order;
    save_state(game, &state)
}

pub fn remove(game: &GameEntry, id: &str) -> Result<(), String> {
    let root = packages_root(game).join(id);
    if root.strip_prefix(packages_root(game)).is_err() || !root.is_dir() {
        return Err("invalid v1 mod id".into());
    }
    std::fs::remove_dir_all(&root).map_err(|e| format!("removing v1 mod: {e}"))?;
    let mut state = load_state(game);
    state.enabled.remove(id);
    state.settings.remove(id);
    state.load_order.retain(|one| one != id);
    save_state(game, &state)
}

fn setting_value<'a>(state: &'a V1State, id: &str, item: &'a Value) -> Result<&'a Value, String> {
    let key = s(item, "key")?;
    let value = state
        .settings
        .get(id)
        .and_then(|m| m.get(key))
        .or_else(|| item.get("default"))
        .ok_or("missing setting value")?;
    let valid = match s(item, "type")? {
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "choice" | "key" | "button" => value.is_string(),
        _ => false,
    };
    if !valid {
        return Err(format!(
            "setting `{key}` in v1 mod `{id}` has the wrong type"
        ));
    }
    Ok(value)
}

fn when_enabled(state: &V1State, installed: &V1Installed, item: &Value) -> Result<bool, String> {
    let Some(when) = item.get("when").and_then(Value::as_str) else {
        return Ok(true);
    };
    let setting = a(&installed.manifest, "settings")?
        .iter()
        .find(|one| one.get("key").and_then(Value::as_str) == Some(when))
        .ok_or_else(|| format!("undeclared setting `{when}`"))?;
    if s(setting, "type")? != "boolean" {
        return Err(format!("setting `{when}` is not boolean"));
    }
    Ok(setting_value(state, &installed.id, setting)?
        .as_bool()
        .unwrap_or(false))
}

fn utf8_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for b in text.as_bytes() {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[allow(dead_code)] // Kept for plan validation paths (the runtime does the check).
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

fn ordered_enabled(game: &GameEntry) -> Result<Vec<V1Installed>, String> {
    let state = load_state(game);
    let all = scan(game);
    let map: BTreeMap<String, V1Installed> = all
        .into_iter()
        .filter(|m| m.enabled)
        .map(|m| (m.id.clone(), m))
        .collect();
    let mut base = Vec::new();
    for id in &state.load_order {
        if map.contains_key(id) && !base.contains(id) {
            base.push(id.clone());
        }
    }
    for id in map.keys() {
        if !base.contains(id) {
            base.push(id.clone());
        }
    }
    let pos: BTreeMap<String, usize> = base
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut indegree: BTreeMap<String, usize> = base.iter().cloned().map(|id| (id, 0)).collect();
    for id in &base {
        let m = &map[id];
        let mut add = |before: String, after: String| {
            if before != after
                && edges
                    .entry(before.clone())
                    .or_default()
                    .insert(after.clone())
            {
                *indegree.entry(after).or_insert(0) += 1;
            }
        };
        for item in a(&m.manifest, "requires")? {
            let dep = relation_id(item, "requires")?;
            if !map.contains_key(dep) {
                return Err(format!("v1 mod `{id}` requires missing mod `{dep}`"));
            }
            add(dep.into(), id.clone());
        }
        for item in a(&m.manifest, "conflicts")? {
            let dep = relation_id(item, "conflicts")?;
            if map.contains_key(dep) {
                return Err(format!("v1 mods `{id}` and `{dep}` declare a conflict"));
            }
        }
        for dep in a(&m.manifest, "loadAfter")?
            .iter()
            .filter_map(Value::as_str)
        {
            if map.contains_key(dep) {
                add(dep.into(), id.clone());
            }
        }
        for dep in a(&m.manifest, "loadBefore")?
            .iter()
            .filter_map(Value::as_str)
        {
            if map.contains_key(dep) {
                add(id.clone(), dep.into());
            }
        }
    }
    let mut ready: Vec<String> = base
        .iter()
        .filter(|id| indegree.get(*id).copied().unwrap_or(0) == 0)
        .cloned()
        .collect();
    ready.sort_by_key(|id| pos[id]);
    let mut result = Vec::new();
    while let Some(id) = ready.first().cloned() {
        ready.remove(0);
        result.push(id.clone());
        if let Some(next) = edges.get(&id) {
            for after in next {
                let degree = indegree.get_mut(after).unwrap();
                *degree -= 1;
                if *degree == 0 {
                    ready.push(after.clone());
                    ready.sort_by_key(|x| pos[x]);
                }
            }
        }
    }
    if result.len() != base.len() {
        return Err("v1 mod load-order hints form a cycle".into());
    }
    Ok(result.into_iter().map(|id| map[&id].clone()).collect())
}

fn patch_range(item: &Value) -> Result<(usize, usize, bool), String> {
    let length = item.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
    locator(item, length)
}

fn validate_combination(mods: &[V1Installed], state: &V1State) -> Result<(), String> {
    struct Row {
        mod_id: String,
        patch_id: String,
        start: usize,
        end: usize,
        detour: bool,
        chain: Option<(String, i64)>,
    }
    let mut rows = Vec::new();
    let mut data_targets: BTreeMap<String, String> = BTreeMap::new();
    let mut inputs: BTreeMap<String, String> = BTreeMap::new();
    for m in mods {
        for item in a(&m.manifest, "settings")? {
            setting_value(state, &m.id, item)?;
            if matches!(s(item, "type")?, "key" | "button") {
                let value = setting_value(state, &m.id, item)?
                    .as_str()
                    .unwrap_or_default();
                if !value.is_empty() {
                    if let Some(other) = inputs.insert(value.into(), m.id.clone()) {
                        return Err(format!(
                            "v1 mods `{other}` and `{}` use the same input binding `{value}`",
                            m.id
                        ));
                    }
                }
            }
        }
        let content = m.manifest.get("content").unwrap();
        for detour in [false, true] {
            let key = if detour { "detours" } else { "patches" };
            for item in a(content, key)? {
                if !when_enabled(state, m, item)? {
                    continue;
                }
                let (start, end, _) = patch_range(item)?;
                let chain = item.get("chain").map(|c| {
                    (
                        s(c, "id").unwrap_or_default().to_string(),
                        c.get("order").and_then(Value::as_i64).unwrap_or(0),
                    )
                });
                rows.push(Row {
                    mod_id: m.id.clone(),
                    patch_id: s(item, "id")?.into(),
                    start,
                    end,
                    detour,
                    chain,
                });
            }
        }
        for item in a(content, "data")? {
            if !when_enabled(state, m, item)? {
                continue;
            }
            let target = s(item, "target")?.to_ascii_lowercase();
            if let Some(other) = data_targets.insert(target.clone(), m.id.clone()) {
                return Err(format!(
                    "v1 mods `{other}` and `{}` override the same data target `{target}`",
                    m.id
                ));
            }
        }
    }
    for i in 0..rows.len() {
        for j in i + 1..rows.len() {
            let (x, y) = (&rows[i], &rows[j]);
            if x.start >= y.end || y.start >= x.end {
                continue;
            }
            let chained = x.detour
                && y.detour
                && x.start == y.start
                && x.end == y.end
                && x.chain
                    .as_ref()
                    .is_some_and(|a| y.chain.as_ref().is_some_and(|b| a.0 == b.0 && a.1 != b.1));
            if !chained {
                return Err(format!(
                    "v1 patch conflict: `{}` in `{}` overlaps `{}` in `{}`",
                    x.patch_id, x.mod_id, y.patch_id, y.mod_id
                ));
            }
        }
    }
    Ok(())
}

pub fn generate_plan(game: &GameEntry) -> Result<Option<PathBuf>, String> {
    let state = load_state(game);
    let mods = ordered_enabled(game)?;
    if mods.is_empty() {
        return Ok(None);
    }
    validate_combination(&mods, &state)?;
    let image = game
        .exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("target executable name is not Unicode")?;
    let image_hex = utf8_hex(image);
    let mut out = String::from("vikit-hook-plan 1\n");
    let mut plugins: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut plugin_rows = Vec::new();
    for m in &mods {
        for item in a(&m.manifest["content"], "plugins")? {
            let path = s(item, "path")?;
            let full = m.root.join(path);
            let index = plugins.len();
            plugins.insert((m.id.clone(), path.to_ascii_lowercase()), index);
            plugin_rows.push(format!(
                "plugin {:x} {} {:x} {}\n",
                index,
                s(item, "sha256")?.to_ascii_lowercase(),
                item.get("size").and_then(Value::as_u64).unwrap_or(0),
                utf8_hex(&full.to_string_lossy())
            ));
        }
    }
    out.push_str(&plugin_rows.concat());
    for m in &mods {
        let mod_hex = utf8_hex(&m.id);
        for item in a(&m.manifest, "settings")? {
            let key = s(item, "key")?;
            let value = setting_value(&state, &m.id, item)?;
            let text = match value {
                Value::String(x) => x.clone(),
                other => other.to_string(),
            };
            let _ = writeln!(
                out,
                "setting {} {} {}",
                mod_hex,
                utf8_hex(key),
                utf8_hex(&text)
            );
        }
        let content = &m.manifest["content"];
        for detour in [false, true] {
            let key = if detour { "detours" } else { "patches" };
            for item in a(content, key)? {
                let patch_hex = utf8_hex(s(item, "id")?);
                if !when_enabled(&state, m, item)? {
                    let _ = writeln!(
                        out,
                        "disabled {} {} {}",
                        mod_hex,
                        patch_hex,
                        utf8_hex("setting false")
                    );
                    continue;
                }
                let length = item.get("length").and_then(Value::as_u64).unwrap_or(0);
                let loc = item.get("locator").unwrap();
                let scan = loc.get("scan");
                let (prefix, mut fields) = if let Some(scan) = scan {
                    (
                        if detour { "scandetour" } else { "scanpatch" },
                        format!(
                            "{:x} {:x} {:x} {:x} {} {}",
                            hexnum(scan.get("startRva").and_then(Value::as_str).unwrap()).unwrap(),
                            hexnum(scan.get("endRva").and_then(Value::as_str).unwrap()).unwrap(),
                            scan.get("alignment").and_then(Value::as_u64).unwrap_or(1),
                            length,
                            scan.get("crc32").and_then(Value::as_str).unwrap(),
                            s(item, "originalSha256")?
                        ),
                    )
                } else {
                    (
                        if detour { "detour" } else { "patch" },
                        format!(
                            "{:x} {:x} {}",
                            hexnum(loc.get("rva").and_then(Value::as_str).unwrap()).unwrap(),
                            length,
                            s(item, "originalSha256")?
                        ),
                    )
                };
                if detour {
                    let rip = item
                        .get("ripRelative")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(Value::as_u64)
                                .map(|x| format!("{x:x}"))
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .filter(|x| !x.is_empty());
                    let plugin_path = s(item, "plugin")?.to_ascii_lowercase();
                    let plugin_index = plugins[&(m.id.clone(), plugin_path)];
                    let order = item
                        .get("chain")
                        .and_then(|c| c.get("order"))
                        .and_then(Value::as_i64)
                        .map(|x| x.to_string())
                        .unwrap_or_else(|| "-".into());
                    let rip = rip
                        .map(|value| format!("rip={value}"))
                        .unwrap_or_else(|| "-".into());
                    fields.push_str(&format!(
                        " {} {:x} {} {}",
                        rip,
                        plugin_index,
                        utf8_hex(s(item, "hook")?),
                        order
                    ));
                } else {
                    fields.push_str(&format!(" {}", s(item, "replacement")?));
                }
                let _ = writeln!(
                    out,
                    "{} {} {} {} {}",
                    prefix, mod_hex, patch_hex, image_hex, fields
                );
            }
        }
        for item in a(content, "data")? {
            if !when_enabled(&state, m, item)? {
                continue;
            }
            let full = m.root.join(s(item, "path")?);
            let _ = writeln!(
                out,
                "override {} {} {} {} {} {:x}",
                mod_hex,
                utf8_hex(s(item, "id")?),
                utf8_hex(s(item, "target")?),
                utf8_hex(&full.to_string_lossy()),
                s(item, "sha256")?,
                item.get("size").and_then(Value::as_u64).unwrap_or(0)
            );
        }
    }
    out.push_str("end\n");
    let root = launch_root(game);
    std::fs::create_dir_all(&root).map_err(|e| format!("creating v1 launch folder: {e}"))?;
    let path = root.join("plan.txt");
    std::fs::write(&path, out).map_err(|e| format!("writing v1 launch plan: {e}"))?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_paths_and_crc_are_validated() {
        assert!(valid_id("dev.example-mod"));
        assert!(!valid_id("Dev.example"));
        assert!(rel("plugin/mod.dll"));
        assert!(!rel("../mod.dll"));
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
