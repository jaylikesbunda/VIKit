mod archive;
mod preflight;
pub mod v1;

pub use preflight::{check_mod_preflight, ModPreflight, ModPreflightAction};

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::config::{default_logs_dir, GameEntry, GlobalSettings};
use crate::hardware;
use crate::runtime::{probe_runtime_capabilities, resolve_runtime_for_game, RuntimeCapabilities};
use crate::sha256::sha256_file;
use crate::util::now_ts;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModKind {
    Viper,
    ScriptHook,
    Proxy,
    Archive,
    V1,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModEntry {
    pub id: String,
    pub kind: ModKind,
    pub name: String,
    pub file_name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub size_bytes: u64,
    pub has_config: bool,
    pub has_custom_ui: bool,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub active_variant: Option<String>,
    #[serde(default)]
    pub target_files: Vec<String>,
    #[serde(default)]
    pub v1_settings: Vec<serde_json::Value>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveConflict {
    pub file: String,
    pub mod_a: String,
    pub mod_b: String,
    pub variant_a: String,
    pub variant_b: String,
    pub offset: u64,
    pub length: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptHookStatus {
    pub core_present: bool,
    pub core_path: PathBuf,
    pub native_tables: Vec<String>,
    pub runtime_supported: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViperStatus {
    pub patcher_path: Option<PathBuf>,
    pub patched_exe_path: PathBuf,
    pub patched_exe_exists: bool,
    pub needs_repatch: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UltrawideOptions {
    pub auto_res: bool,
    pub res_x: Option<u32>,
    pub res_y: Option<u32>,
    pub borderless_fullscreen: String,
    pub fov_scale: Option<f32>,
    pub hud_scale: Option<f32>,
    pub disable_fsr: bool,
    pub ignore_gamever: bool,
}

impl Default for UltrawideOptions {
    fn default() -> Self {
        Self {
            auto_res: true,
            res_x: None,
            res_y: None,
            borderless_fullscreen: "true".into(),
            fov_scale: None,
            hud_scale: None,
            disable_fsr: false,
            ignore_gamever: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModProfile {
    pub name: String,
    #[serde(default)]
    pub enabled_mods: Vec<String>,
    #[serde(default)]
    pub archive_variants: BTreeMap<String, String>,
    #[serde(default)]
    pub load_order: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameModsSnapshot {
    pub game_id: String,
    pub runtime_name: String,
    pub runtime_path: Option<PathBuf>,
    pub runtime_supports_load_dlls: bool,
    pub mods: Vec<ModEntry>,
    pub viper: ViperStatus,
    pub scripthook: ScriptHookStatus,
    pub ultrawide: Option<UltrawideOptions>,
    pub conflicts: Vec<ArchiveConflict>,
    pub backup_count: usize,
    pub backup_bytes: u64,
    pub dirty_archive_slugs: Vec<String>,
    pub stale_stage_count: usize,
    pub has_untracked_archive_patches: bool,
    pub active_profile: String,
    pub profiles: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveState {
    #[serde(default)]
    applied: BTreeMap<String, String>,
    #[serde(default)]
    apply_order: Vec<String>,
    #[serde(default)]
    files: BTreeMap<String, archive::StockFile>,
    #[serde(default)]
    transaction_id: Option<String>,
    #[serde(default)]
    load_order: Vec<String>,
    #[serde(default)]
    active_profile: Option<String>,
    #[serde(default)]
    profiles: BTreeMap<String, ModProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoEntry {
    file: String,
    offset: u64,
    length: u64,
    data_offset: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UndoManifest {
    entries: Vec<UndoEntry>,
    #[serde(default)]
    apply_sequence: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveManifest {
    version: u32,
    // Optional archive mod IDs (for example "archive:shared-assets").
    #[serde(default)]
    requires: Vec<String>,
    files: Vec<ArchiveFileSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveFileSpec {
    path: String,
    size: u64,
    #[serde(default, rename = "sha256")]
    _sha256: String,
    variants: BTreeMap<String, ArchiveVariantSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveVariantSpec {
    size: u64,
    #[serde(default, rename = "sha256")]
    _sha256: String,
    payload: String,
    payload_sha256: String,
    hunks: Vec<ArchiveHunk>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveHunk {
    offset: u64,
    remove: u64,
    length: u64,
    data_offset: u64,
}

pub struct LaunchModPlan {
    pub exe_path: PathBuf,
    pub base_exe_path: PathBuf,
    pub base_image_name: String,
    pub base_blake3: Option<String>,
    pub patched_blake3: Option<String>,
    pub viper_patched: bool,
    pub load_dlls: Vec<PathBuf>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Canonical base-image variables a larp launch needs when executing a
/// Viper-patched derivative. Kept pure so composition with a v1 plan is
/// directly testable.
pub fn viper_identity_env(plan: &LaunchModPlan) -> Vec<(String, String)> {
    if !plan.viper_patched {
        return Vec::new();
    }
    let mut out = vec![
        (
            "LARP_TITLE_SOURCE_EXE".into(),
            plan.base_exe_path.to_string_lossy().into_owned(),
        ),
        ("LARP_TITLE_RUNTIME_PATCHED".into(), "viper".into()),
    ];
    if let Some(hash) = &plan.base_blake3 {
        out.push(("LARP_TITLE_BASE_BLAKE3".into(), hash.clone()));
    }
    out
}

fn proxy_vault_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("proxies").join("dxgi")
}

fn archive_root_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(".vikit-mods").join("archives")
}

fn backup_root_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(".vikit-mods").join("backups")
}

fn undo_root_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(".vikit-mods").join("undo")
}

fn archive_state_path(game_dir: &Path) -> PathBuf {
    game_dir.join(".vikit-mods").join("state.json")
}

fn load_archive_state(game_dir: &Path) -> ArchiveState {
    std::fs::read_to_string(archive_state_path(game_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

// Reject archive writes while either the runtime or the configured title is active.
#[cfg(all(windows, not(test)))]
pub(crate) fn ensure_game_stopped(game: &GameEntry) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let title = game
        .exe_path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("");
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(format!(
            "cannot check running processes: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut found = None;
    let mut ok = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while ok {
        let end = entry
            .szExeFile
            .iter()
            .position(|v| *v == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
        if name.eq_ignore_ascii_case("victory.exe")
            || (!title.is_empty() && name.eq_ignore_ascii_case(title))
        {
            found = Some(name);
            break;
        }
        ok = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe {
        CloseHandle(snapshot);
    }
    if let Some(name) = found {
        return Err(format!(
            "{name} is running. Close the game before changing its files."
        ));
    }
    Ok(())
}
#[cfg(any(not(windows), test))]
pub(crate) fn ensure_game_stopped(_game: &GameEntry) -> Result<(), String> {
    Ok(())
}

fn replace_file(source: &Path, dest: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };
        let from: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let to: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
        if unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(format!(
                "replacing {}: {}",
                dest.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(source, dest).map_err(|e| format!("replacing {}: {e}", dest.display()))
    }
}

fn save_archive_state(game_dir: &Path, state: &ArchiveState) -> Result<(), String> {
    let path = archive_state_path(game_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    let body =
        serde_json::to_string_pretty(state).map_err(|e| format!("serializing mod state: {e}"))?;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = std::fs::File::create(&temp).map_err(|e| format!("creating state: {e}"))?;
        file.write_all(body.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("writing state: {e}"))?;
        drop(file);
        replace_file(&temp, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Safe relative path join that refuses drive prefixes, absolute paths, and `..`.
pub fn resolve_safe_child(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return Err(format!("absolute path not allowed in manifest: {rel}"));
    }
    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            _ => return Err(format!("unsafe path component in manifest: {rel}")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("empty path in manifest".into());
    }
    Ok(root.join(clean))
}

fn windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_untrusted_rel(rel: &str, what: &str) -> Result<PathBuf, String> {
    let clean = resolve_safe_child(Path::new(""), rel)?;
    for comp in clean.components() {
        let Component::Normal(part) = comp else {
            return Err(format!("unsafe {what} path: {rel}"));
        };
        let name = part
            .to_str()
            .ok_or_else(|| format!("{what} paths must be valid Unicode"))?;
        if name.contains(':') || name.ends_with([' ', '.']) || windows_reserved_name(name) {
            return Err(format!("unsafe {what} path: {rel}"));
        }
    }
    Ok(clean)
}

fn relative_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn viper_patched_exe_path(exe_path: &Path) -> PathBuf {
    exe_path.with_extension("viper")
}

pub fn resolve_viper_patcher(settings: &GlobalSettings, game_dir: &Path) -> Option<PathBuf> {
    if let Some(path) = &settings.viper_patcher_path {
        if path.is_file() {
            return Some(path.clone());
        }
    }
    for name in ["viper.exe", "viper-patch.exe"] {
        let in_game = game_dir.join(name);
        if in_game.is_file() {
            return Some(in_game);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["viper.exe", "viper-patch.exe"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn mtime(path: &Path) -> Option<std::time::SystemTime> {
    path.metadata().ok()?.modified().ok()
}

fn blake3_hex(path: &Path) -> Option<String> {
    Some(
        blake3::hash(&std::fs::read(path).ok()?)
            .to_hex()
            .to_string(),
    )
}

fn viper_command(patcher: &Path, game_exe: &Path, output: &Path) -> Command {
    let mut cmd = Command::new(patcher);
    let patch_exe = patcher
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("viper-patch.exe"));
    if patch_exe {
        cmd.arg(game_exe).arg("-o").arg(output);
    } else {
        cmd.arg("patch").arg(game_exe);
    }
    cmd
}

fn pe_u16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn pe_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn pe_export_names(bytes: &[u8]) -> Vec<Vec<u8>> {
    if bytes.len() < 0x40 || bytes.get(..2) != Some(b"MZ") {
        return Vec::new();
    }
    let Some(pe) = pe_u32(bytes, 0x3c).map(|v| v as usize) else {
        return Vec::new();
    };
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Vec::new();
    }
    let coff = pe + 4;
    let Some(sections) = pe_u16(bytes, coff + 2).map(|v| v as usize) else {
        return Vec::new();
    };
    let Some(optional_size) = pe_u16(bytes, coff + 16).map(|v| v as usize) else {
        return Vec::new();
    };
    let optional = coff + 20;
    let Some(magic) = pe_u16(bytes, optional) else {
        return Vec::new();
    };
    let export_dir = match magic {
        0x20b => optional + 112,
        0x10b => optional + 96,
        _ => return Vec::new(),
    };
    let Some(export_rva) = pe_u32(bytes, export_dir) else {
        return Vec::new();
    };
    if export_rva == 0 {
        return Vec::new();
    }
    let first_section = optional + optional_size;
    let rva_to_file = |rva: u32| -> Option<usize> {
        for index in 0..sections {
            let at = first_section + index * 40;
            let virtual_size = pe_u32(bytes, at + 8)?;
            let virtual_address = pe_u32(bytes, at + 12)?;
            let raw_size = pe_u32(bytes, at + 16)?;
            let raw_ptr = pe_u32(bytes, at + 20)?;
            let span = virtual_size.max(raw_size);
            if rva >= virtual_address && rva < virtual_address.saturating_add(span) {
                return Some((rva - virtual_address) as usize + raw_ptr as usize);
            }
        }
        None
    };
    let Some(export_at) = rva_to_file(export_rva) else {
        return Vec::new();
    };
    let Some(count) = pe_u32(bytes, export_at + 24).map(|v| v as usize) else {
        return Vec::new();
    };
    let Some(names_rva) = pe_u32(bytes, export_at + 32) else {
        return Vec::new();
    };
    let Some(names_at) = rva_to_file(names_rva) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for index in 0..count.min(1_000_000) {
        let Some(name_rva) = pe_u32(bytes, names_at + index * 4) else {
            break;
        };
        let Some(mut at) = rva_to_file(name_rva) else {
            continue;
        };
        let start = at;
        while bytes.get(at).is_some_and(|b| *b != 0) {
            at += 1;
            if at - start > 4096 {
                break;
            }
        }
        if at > start && at - start <= 4096 {
            out.push(bytes[start..at].to_vec());
        }
    }
    out
}

fn dll_exports_any(path: &Path, names: &[&[u8]]) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let exports = pe_export_names(&bytes);
    names
        .iter()
        .any(|wanted| exports.iter().any(|name| name.as_slice() == *wanted))
}

pub fn inspect_game_mods(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
) -> GameModsSnapshot {
    let resolved_rt = resolve_runtime_for_game(settings, Some(game));
    let (runtime_path, runtime_name, runtime_caps) = match resolved_rt {
        Some((path, Some(profile))) => {
            let caps = probe_runtime_capabilities(&path);
            (Some(path), profile.name, caps)
        }
        Some((path, None)) => {
            let caps = probe_runtime_capabilities(&path);
            (Some(path), "Default VIKit Runtime".to_string(), caps)
        }
        None => (
            None,
            "No runtime configured".to_string(),
            RuntimeCapabilities::default(),
        ),
    };

    let mut mods = Vec::new();
    let mut enabled_viper_newest: Option<std::time::SystemTime> = None;
    let mut has_enabled_viper = false;

    // 1. VIper DLL mods in <gameDir>/mods and <gameDir>/mods/.disabled
    let mods_dir = game.game_dir.join("mods");
    let disabled_mods_dir = mods_dir.join(".disabled");
    for (dir, enabled) in [(&mods_dir, true), (&disabled_mods_dir, false)] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let is_dll = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("dll"));
                if !is_dll {
                    continue;
                }
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                if enabled {
                    has_enabled_viper = true;
                    if let Some(t) = mtime(&path) {
                        if enabled_viper_newest.is_none_or(|cur| t > cur) {
                            enabled_viper_newest = Some(t);
                        }
                    }
                    let toml_path = mods_dir.join(format!("{stem}.toml"));
                    if let Some(t) = mtime(&toml_path) {
                        if enabled_viper_newest.is_none_or(|cur| t > cur) {
                            enabled_viper_newest = Some(t);
                        }
                    }
                }
                let has_config = mods_dir.join(format!("{stem}.toml")).is_file();
                let has_custom_ui = mods_dir.join(format!("{stem}.ui.html")).is_file();
                let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
                mods.push(ModEntry {
                    id: format!("viper:{stem}"),
                    kind: ModKind::Viper,
                    name: pretty_mod_name(&stem),
                    file_name,
                    path,
                    enabled,
                    size_bytes,
                    has_config,
                    has_custom_ui,
                    variants: Vec::new(),
                    active_variant: None,
                    target_files: Vec::new(),
                    v1_settings: Vec::new(),
                    description: Some("Statically linked VIper DLL mod".into()),
                });
            }
        }
    }

    let patched_exe_path = viper_patched_exe_path(&game.exe_path);
    let patched_exe_exists = patched_exe_path.is_file();
    let needs_repatch = if !has_enabled_viper {
        false
    } else if !patched_exe_exists {
        true
    } else {
        match (enabled_viper_newest, mtime(&patched_exe_path)) {
            (Some(newest_mod), Some(patched_t)) => newest_mod > patched_t,
            _ => false,
        }
    };
    let viper = ViperStatus {
        patcher_path: resolve_viper_patcher(settings, &game.game_dir),
        patched_exe_path,
        patched_exe_exists,
        needs_repatch,
    };

    // 2. ScriptHook ASI plugins in <gameDir>/shvi/plugins and .disabled
    let shvi_dir = game.game_dir.join("shvi");
    let core_path = shvi_dir.join("shvi_core.dll");
    let core_present = core_path.is_file();
    let mut native_tables = Vec::new();
    if let Ok(entries) = std::fs::read_dir(shvi_dir.join("natives")) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    native_tables.push(name.to_string());
                }
            }
        }
    }
    native_tables.sort();

    let plugins_dir = shvi_dir.join("plugins");
    let disabled_plugins_dir = plugins_dir.join(".disabled");
    for (dir, enabled) in [(&plugins_dir, true), (&disabled_plugins_dir, false)] {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let is_asi = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("asi"));
                if !is_asi {
                    continue;
                }
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
                mods.push(ModEntry {
                    id: format!("scripthook:{stem}"),
                    kind: ModKind::ScriptHook,
                    name: pretty_mod_name(&stem),
                    file_name,
                    path,
                    enabled,
                    size_bytes,
                    has_config: false,
                    has_custom_ui: false,
                    variants: Vec::new(),
                    active_variant: None,
                    target_files: Vec::new(),
                    v1_settings: Vec::new(),
                    description: Some(
                        "ScriptHook ASI plugin (loaded via VICTORY_LOAD_DLLS)".into(),
                    ),
                });
            }
        }
    }

    let scripthook = ScriptHookStatus {
        core_present,
        core_path,
        native_tables,
        runtime_supported: runtime_caps.supports_load_dlls,
    };

    // 3. Proxy DLL (dxgi.dll / VI-Ultrawide)
    let vault = proxy_vault_dir(config_dir);
    let vault_dll = vault.join("dxgi.dll");
    let active_dll = runtime_path
        .as_deref()
        .and_then(|p| p.parent())
        .map(|d| d.join("dxgi.dll"));
    let deployed = active_dll.as_ref().is_some_and(|p| p.is_file());
    let mut ultrawide = None;
    if deployed || vault_dll.is_file() {
        let source_dll = if deployed {
            active_dll.clone().unwrap()
        } else {
            vault_dll.clone()
        };
        let size_bytes = source_dll.metadata().map(|m| m.len()).unwrap_or(0);
        let opts = read_ultrawide_options(config_dir, settings, game);
        ultrawide = Some(opts);
        mods.push(ModEntry {
            id: "proxy:dxgi".into(),
            kind: ModKind::Proxy,
            name: "DXGI Proxy (Ultrawide / Resolution)".into(),
            file_name: "dxgi.dll".into(),
            path: source_dll,
            enabled: deployed,
            size_bytes,
            has_config: true,
            has_custom_ui: false,
            variants: Vec::new(),
            active_variant: None,
            target_files: Vec::new(),
            v1_settings: Vec::new(),
            description: Some(
                "Drop-in dxgi.dll proxy next to victory.exe with uw-options.ini".into(),
            ),
        });
    }

    // 4. Archive hunk patch mods in <gameDir>/.vikit-mods/archives/<slug>/manifest.json
    let archive_state = load_archive_state(&game.game_dir);
    let mut loaded_manifests = Vec::new();
    let archives_dir = archive_root_dir(&game.game_dir);
    if let Ok(entries) = std::fs::read_dir(&archives_dir) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("manifest.json");
            let Ok(text) = std::fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(manifest) = serde_json::from_str::<ArchiveManifest>(&text) else {
                continue;
            };
            let slug = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let mod_id = format!("archive:{slug}");
            let active_variant = archive_state.applied.get(&mod_id).cloned();
            let mut variants: Vec<String> = manifest
                .files
                .first()
                .map(|f| f.variants.keys().cloned().collect())
                .unwrap_or_default();
            variants.retain(|variant| {
                manifest
                    .files
                    .iter()
                    .all(|file| file.variants.contains_key(variant))
            });
            variants.sort();
            let target_files: Vec<String> = manifest.files.iter().map(|f| f.path.clone()).collect();
            let size_bytes = dir_size_bytes(&dir);
            let display_name = pretty_mod_name(&slug);
            loaded_manifests.push((
                mod_id.clone(),
                display_name.clone(),
                active_variant.clone(),
                variants.clone(),
                manifest,
            ));
            mods.push(ModEntry {
                id: mod_id,
                kind: ModKind::Archive,
                name: display_name,
                file_name: "manifest.json".into(),
                path: dir,
                enabled: active_variant.is_some(),
                size_bytes,
                has_config: false,
                has_custom_ui: false,
                variants,
                active_variant,
                target_files,
                v1_settings: Vec::new(),
                description: Some("Binary hunk patch for game archive files".into()),
            });
        }
    }

    let dirty_archive_slugs = orphaned_undo_slugs(&game.game_dir, &archive_state);
    let transaction_pending = archive::pending(&game.game_dir);
    let stale_stage_count = stage_dirs(&game.game_dir).len() + usize::from(transaction_pending);
    let (backup_count, backup_bytes) = backup_stats(&game.game_dir);
    let has_untracked_archive_patches = transaction_pending
        || !dirty_archive_slugs.is_empty()
        || (archive_state.applied.is_empty() && backup_count > 0);
    let active: Vec<_> = loaded_manifests
        .iter()
        .filter_map(|(_, name, selected, _, manifest)| {
            Some((name.clone(), selected.as_ref()?.clone(), manifest))
        })
        .collect();
    let mut conflicts = detect_archive_conflicts(&active);
    for (id, name, selected, variants, manifest) in &loaded_manifests {
        for variant in variants.iter().filter(|v| Some(*v) != selected.as_ref()) {
            let candidate = (name.clone(), variant.clone(), manifest);
            for (other_id, other_name, other_variant, _, other_manifest) in &loaded_manifests {
                if other_id == id {
                    continue;
                }
                if let Some(other_variant) = other_variant {
                    conflicts.extend(archive_conflicts(
                        &candidate,
                        &(other_name.clone(), other_variant.clone(), other_manifest),
                    ));
                }
            }
        }
    }

    for installed in v1::scan(game) {
        let name = installed
            .manifest
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&installed.id)
            .to_string();
        let description = installed
            .manifest
            .get("description")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let settings_count = installed
            .manifest
            .get("settings")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        let state = v1::load_state(game);
        let v1_settings: Vec<serde_json::Value> = installed
            .manifest
            .get("settings")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|mut item| {
                if let Some(key) = item.get("key").and_then(serde_json::Value::as_str) {
                    if let Some(value) = state
                        .settings
                        .get(&installed.id)
                        .and_then(|values| values.get(key))
                    {
                        item["value"] = value.clone();
                    } else if let Some(value) = item.get("default") {
                        item["value"] = value.clone();
                    }
                }
                item
            })
            .collect();
        mods.push(ModEntry {
            id: format!("v1:{}", installed.id),
            kind: ModKind::V1,
            name,
            file_name: "vikit-mod.json".into(),
            path: installed.root.clone(),
            enabled: installed.enabled,
            size_bytes: installed.size_bytes,
            has_config: settings_count != 0,
            has_custom_ui: false,
            variants: Vec::new(),
            active_variant: None,
            target_files: Vec::new(),
            v1_settings,
            description,
        });
    }

    // Sort by persisted load_order first, then by kind & name for newly discovered mods.
    let order_index = |id: &str| -> usize {
        archive_state
            .load_order
            .iter()
            .position(|x| x == id)
            .unwrap_or(usize::MAX)
    };
    mods.sort_by(|a, b| {
        order_index(&a.id)
            .cmp(&order_index(&b.id))
            .then_with(|| a.kind.sort_rank().cmp(&b.kind.sort_rank()))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
    });

    let active_profile = archive_state
        .active_profile
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Default".into());
    let mut profiles: Vec<String> = archive_state.profiles.keys().cloned().collect();
    if !profiles.iter().any(|p| p == "Default") {
        profiles.insert(0, "Default".into());
    }
    if !profiles.iter().any(|p| p == &active_profile) {
        profiles.push(active_profile.clone());
    }

    GameModsSnapshot {
        game_id: game.id.clone(),
        runtime_name,
        runtime_path,
        runtime_supports_load_dlls: runtime_caps.supports_load_dlls,
        mods,
        viper,
        scripthook,
        ultrawide,
        conflicts,
        backup_count,
        backup_bytes,
        dirty_archive_slugs,
        stale_stage_count,
        has_untracked_archive_patches,
        active_profile,
        profiles,
    }
}

impl ModKind {
    fn sort_rank(self) -> u8 {
        match self {
            Self::Viper => 0,
            Self::ScriptHook => 1,
            Self::Proxy => 2,
            Self::Archive => 3,
            Self::V1 => 4,
        }
    }
}

fn detect_archive_conflicts(
    applied: &[(String, String, &ArchiveManifest)],
) -> Vec<ArchiveConflict> {
    let mut out = Vec::new();
    for (i, first) in applied.iter().enumerate() {
        for second in &applied[i + 1..] {
            out.extend(archive_conflicts(first, second));
        }
    }
    out
}

fn archive_conflicts(
    (name_a, var_a, man_a): &(String, String, &ArchiveManifest),
    (name_b, var_b, man_b): &(String, String, &ArchiveManifest),
) -> Vec<ArchiveConflict> {
    let mut conflicts = Vec::new();
    for fa in &man_a.files {
        for fb in &man_b.files {
            if !archive::same_target(&fa.path, &fb.path) {
                continue;
            }
            let (Some(va), Some(vb)) = (fa.variants.get(var_a), fb.variants.get(var_b)) else {
                continue;
            };
            for ha in &va.hunks {
                for hb in &vb.hunks {
                    if let Some((offset, length)) = overlap(ha, hb) {
                        conflicts.push(ArchiveConflict {
                            file: fa.path.clone(),
                            mod_a: name_a.clone(),
                            mod_b: name_b.clone(),
                            variant_a: var_a.clone(),
                            variant_b: var_b.clone(),
                            offset,
                            length,
                        });
                    }
                }
            }
        }
    }
    conflicts
}

fn overlap(a: &ArchiveHunk, b: &ArchiveHunk) -> Option<(u64, u64)> {
    if (a.remove == 0 && a.length == 0) || (b.remove == 0 && b.length == 0) {
        return None;
    }
    let a_end = a.offset.saturating_add(a.remove);
    let b_end = b.offset.saturating_add(b.remove);
    let start = a.offset.max(b.offset);
    let end = a_end.min(b_end);
    if start < end {
        Some((start, end - start))
    } else if (a.remove == 0 && a.offset >= b.offset && (a.offset < b_end || a.offset == b.offset))
        || (b.remove == 0 && b.offset >= a.offset && (b.offset < a_end || b.offset == a.offset))
    {
        // An insertion has no stock length, but cannot share its insertion point.
        Some((start, 0))
    } else {
        None
    }
}

fn orphaned_undo_slugs(game_dir: &Path, state: &ArchiveState) -> Vec<String> {
    let mut slugs = Vec::new();
    if let Ok(entries) = std::fs::read_dir(undo_root_dir(game_dir)) {
        for entry in entries.flatten() {
            let path = entry.path();
            if matches!(
                path.extension().and_then(|v| v.to_str()),
                Some("json" | "bin")
            ) {
                if let Some(slug) = path.file_stem().and_then(|v| v.to_str()) {
                    if !state.applied.contains_key(&format!("archive:{slug}")) {
                        slugs.push(slug.to_string());
                    }
                }
            }
        }
    }
    slugs.sort();
    slugs.dedup();
    slugs
}

fn stage_dirs(game_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(game_dir.join(".vikit-mods"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter(|e| e.file_name().to_string_lossy().starts_with("stage-"))
        .map(|e| e.path())
        .collect()
}

fn backup_stats(game_dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    for root in [
        backup_root_dir(game_dir),
        undo_root_dir(game_dir),
        game_dir.join(".vikit-mods/stock"),
    ] {
        if !root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
        {
            if entry.file_type().is_file() {
                count += 1;
                bytes = bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    (count, bytes)
}

fn dir_size_bytes(dir: &Path) -> u64 {
    WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
        .sum()
}

fn pretty_mod_name(stem: &str) -> String {
    let stripped = stem.strip_prefix("viper_").unwrap_or(stem);
    stripped
        .split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn reorder_mods(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    ordered_ids: Vec<String>,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    let old = locked_state(game)?;
    let mut next = old.clone();
    next.load_order = ordered_ids;
    let v1_order = next.load_order.clone();
    if let Some(profile) = next
        .active_profile
        .as_ref()
        .and_then(|id| next.profiles.get_mut(id))
    {
        profile.load_order.clone_from(&next.load_order);
    }
    if archive::ordered_ids(&old) == archive::ordered_ids(&next) {
        save_archive_state(&game.game_dir, &next)?;
    } else {
        require_no_orphans(game, &old)?;
        archive::rebuild(game, &old, next, false, |_| Ok(()))?;
    }
    v1::set_order(game, &v1_order)?;
    Ok(inspect_game_mods(config_dir, settings, game))
}

pub fn recover_interrupted_mod_operations(game: &GameEntry) -> Result<bool, String> {
    if !archive::pending(&game.game_dir) {
        return Ok(false);
    }
    ensure_game_stopped(game)?;
    let _lock = archive::lock(&game.game_dir)?;
    archive::recover(&game.game_dir)?;
    Ok(true)
}

fn locked_state(game: &GameEntry) -> Result<ArchiveState, String> {
    if archive::pending(&game.game_dir) {
        ensure_game_stopped(game)?;
    }
    archive::recover(&game.game_dir)
}

pub fn set_all_mods_enabled(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    enabled: bool,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    let old = locked_state(game)?;
    require_no_orphans(game, &old)?;
    let current = inspect_game_mods(config_dir, settings, game);
    let next = bulk_archive_selection(&old, &current, enabled)?;
    let changes = current
        .mods
        .iter()
        .filter(|m| m.kind != ModKind::Archive && m.enabled != enabled)
        .map(|m| (m.id.as_str(), enabled))
        .collect();
    apply_mod_selection(config_dir, settings, game, &old, next, changes)?;
    Ok(inspect_game_mods(config_dir, settings, game))
}

fn bulk_archive_selection(
    old: &ArchiveState,
    current: &GameModsSnapshot,
    enabled: bool,
) -> Result<ArchiveState, String> {
    let mut next = old.clone();
    if enabled {
        for m in current
            .mods
            .iter()
            .filter(|m| m.kind == ModKind::Archive && !m.enabled)
        {
            let variant = m
                .variants
                .first()
                .ok_or_else(|| format!("{} has no usable variants", m.name))?;
            next.applied.insert(m.id.clone(), variant.clone());
        }
    } else {
        next.applied.clear();
    }
    Ok(next)
}

fn profile_snapshot(name: &str, state: &ArchiveState, snap: &GameModsSnapshot) -> ModProfile {
    ModProfile {
        name: name.to_owned(),
        enabled_mods: snap
            .mods
            .iter()
            .filter(|m| m.enabled)
            .map(|m| m.id.clone())
            .collect(),
        archive_variants: state.applied.clone(),
        load_order: snap.mods.iter().map(|m| m.id.clone()).collect(),
    }
}

pub fn save_mod_profile(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    name: &str,
) -> Result<GameModsSnapshot, String> {
    let clean = name.trim();
    if clean.is_empty() || clean.len() > 48 {
        return Err("profile name must be 1 to 48 characters".into());
    }
    let _lock = archive::lock(&game.game_dir)?;
    let mut state = locked_state(game)?;
    let snap = inspect_game_mods(config_dir, settings, game);
    let profile = profile_snapshot(clean, &state, &snap);
    if !state.profiles.contains_key(&snap.active_profile) {
        let previous = profile_snapshot(&snap.active_profile, &state, &snap);
        state.profiles.insert(snap.active_profile.clone(), previous);
    }
    state.load_order.clone_from(&profile.load_order);
    state.profiles.insert(clean.into(), profile);
    state.active_profile = Some(clean.into());
    save_archive_state(&game.game_dir, &state)?;
    Ok(inspect_game_mods(config_dir, settings, game))
}

pub fn switch_mod_profile(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    name: &str,
) -> Result<GameModsSnapshot, String> {
    let clean = name.trim();
    let _lock = archive::lock(&game.game_dir)?;
    let old = locked_state(game)?;
    let before = inspect_game_mods(config_dir, settings, game);
    if clean == before.active_profile {
        return Ok(before);
    }
    require_no_orphans(game, &old)?;
    let (next, changes) = profile_selection(&old, &before, clean, true)?;
    let v1_order = next.load_order.clone();
    apply_mod_selection(config_dir, settings, game, &old, next, changes)?;
    v1::set_order(game, &v1_order)?;
    Ok(inspect_game_mods(config_dir, settings, game))
}

type ProfileSelection<'a> = (ArchiveState, Vec<(&'a str, bool)>);

fn profile_selection<'a>(
    old: &ArchiveState,
    before: &'a GameModsSnapshot,
    clean: &str,
    remember_current: bool,
) -> Result<ProfileSelection<'a>, String> {
    let target = match old.profiles.get(clean) {
        Some(profile) => profile.clone(),
        None if clean == "Default" => ModProfile::default(),
        None => return Err(format!("Unknown mod profile '{clean}'")),
    };
    if let Some(missing) = target
        .enabled_mods
        .iter()
        .find(|id| id.starts_with("archive:") && !before.mods.iter().any(|m| &m.id == *id))
    {
        return Err(format!(
            "Install {missing} before switching to profile '{clean}'"
        ));
    }
    let mut next = old.clone();
    if remember_current {
        next.profiles.insert(
            before.active_profile.clone(),
            profile_snapshot(&before.active_profile, old, before),
        );
    }
    next.active_profile = Some(clean.into());
    next.load_order = target.load_order;
    next.applied.clear();
    let mut changes = Vec::new();
    for m in &before.mods {
        let want = target.enabled_mods.contains(&m.id);
        if m.kind == ModKind::Archive {
            if want {
                let variant = target
                    .archive_variants
                    .get(&m.id)
                    .or(m.active_variant.as_ref())
                    .or_else(|| m.variants.first())
                    .ok_or_else(|| format!("{} has no usable variants", m.name))?;
                next.applied.insert(m.id.clone(), variant.clone());
            }
        } else if m.enabled != want {
            changes.push((m.id.as_str(), want));
        }
    }
    Ok((next, changes))
}

fn apply_mod_selection(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    old: &ArchiveState,
    next: ArchiveState,
    changes: Vec<(&str, bool)>,
) -> Result<(), String> {
    let mut proxy_applied = Vec::new();
    let change_plugins = |tx: &mut archive::Transaction<'_>| {
        for (id, enable) in changes {
            if id == "proxy:dxgi" {
                set_proxy_enabled(config_dir, settings, game, enable)?;
                proxy_applied.push((id, enable));
            } else {
                stage_plugin_toggle(tx, game, id, enable)?;
            }
        }
        Ok(())
    };
    let result = if next.applied == old.applied
        && archive::ordered_ids(old) == archive::ordered_ids(&next)
    {
        let mut tx_state = next.clone();
        let mut tx = archive::Transaction::start(&game.game_dir)?;
        change_plugins(&mut tx).and_then(|()| tx.commit(&mut tx_state))
    } else {
        archive::rebuild(game, old, next, false, change_plugins).map(|_| ())
    };
    if let Err(error) = result {
        let failures: Vec<_> = proxy_applied
            .into_iter()
            .rev()
            .filter_map(|(id, enabled)| {
                toggle_non_archive(config_dir, settings, game, id, !enabled).err()
            })
            .collect();
        if !failures.is_empty() {
            return Err(format!(
                "{error}. Plugin rollback failed: {}",
                failures.join(". ")
            ));
        }
        return Err(error);
    }
    Ok(())
}

pub fn delete_mod_profile(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    name: &str,
) -> Result<GameModsSnapshot, String> {
    if name.eq_ignore_ascii_case("Default") {
        return Err("cannot delete the Default profile".into());
    }
    let _lock = archive::lock(&game.game_dir)?;
    let mut state = locked_state(game)?;
    if state.active_profile.as_deref() == Some(name) {
        let before = inspect_game_mods(config_dir, settings, game);
        require_no_orphans(game, &state)?;
        let (mut next, changes) = profile_selection(&state, &before, "Default", false)?;
        next.profiles.remove(name);
        apply_mod_selection(config_dir, settings, game, &state, next, changes)?;
    } else {
        state.profiles.remove(name);
        save_archive_state(&game.game_dir, &state)?;
    }
    Ok(inspect_game_mods(config_dir, settings, game))
}

pub fn toggle_mod(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    mod_id: &str,
    enabled: bool,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    if mod_id.starts_with("archive:") && !enabled {
        disable_archive_mod_locked(game, mod_id)?;
    } else {
        toggle_non_archive(config_dir, settings, game, mod_id, enabled)?;
    }
    Ok(inspect_game_mods(config_dir, settings, game))
}

fn game_rel(game: &GameEntry, path: &Path) -> Result<String, String> {
    let rel = path
        .strip_prefix(&game.game_dir)
        .map_err(|_| format!("{} is outside the game folder", path.display()))?;
    let text = rel
        .to_str()
        .ok_or_else(|| "game paths must be valid Unicode".to_string())?;
    Ok(text.replace('\\', "/"))
}

fn stage_viper_toggle(
    tx: &mut archive::Transaction<'_>,
    game: &GameEntry,
    stem: &str,
    enabled: bool,
) -> Result<(), String> {
    validate_stem(stem)?;
    let patched = viper_patched_exe_path(&game.exe_path);
    if patched.is_file() {
        tx.remove_game_file(game_rel(game, &patched)?)?;
    }
    let mods_dir = game.game_dir.join("mods");
    let disabled_dir = mods_dir.join(".disabled");
    let active = mods_dir.join(format!("{stem}.dll"));
    let inactive = disabled_dir.join(format!("{stem}.dll"));
    let (source, dest) = if enabled {
        (&inactive, &active)
    } else {
        (&active, &inactive)
    };
    if dest.is_file() && source.is_file() {
        return Err(format!(
            "{stem} exists in both enabled and disabled locations; reconcile the duplicate before continuing"
        ));
    }
    if dest.is_file() {
        return Ok(());
    }
    if !source.is_file() {
        return Err(format!("VIper mod not found: {stem}"));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    tx.stage_game_file(game_rel(game, dest)?, source)?;
    tx.remove_game_file(game_rel(game, source)?)?;
    Ok(())
}

fn stage_scripthook_toggle(
    tx: &mut archive::Transaction<'_>,
    game: &GameEntry,
    stem: &str,
    enabled: bool,
) -> Result<(), String> {
    validate_stem(stem)?;
    let plugins_dir = game.game_dir.join("shvi").join("plugins");
    let disabled_dir = plugins_dir.join(".disabled");
    let active = plugins_dir.join(format!("{stem}.asi"));
    let inactive = disabled_dir.join(format!("{stem}.asi"));
    let (source, dest) = if enabled {
        (&inactive, &active)
    } else {
        (&active, &inactive)
    };
    if dest.is_file() && source.is_file() {
        return Err(format!(
            "{stem} exists in both enabled and disabled locations; reconcile the duplicate before continuing"
        ));
    }
    if dest.is_file() {
        return Ok(());
    }
    if !source.is_file() {
        return Err(format!("ScriptHook plugin not found: {stem}"));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    tx.stage_game_file(game_rel(game, dest)?, source)?;
    tx.remove_game_file(game_rel(game, source)?)?;
    Ok(())
}

fn stage_plugin_toggle(
    tx: &mut archive::Transaction<'_>,
    game: &GameEntry,
    mod_id: &str,
    enabled: bool,
) -> Result<(), String> {
    if let Some(stem) = mod_id.strip_prefix("viper:") {
        return stage_viper_toggle(tx, game, stem, enabled);
    }
    if let Some(stem) = mod_id.strip_prefix("scripthook:") {
        return stage_scripthook_toggle(tx, game, stem, enabled);
    }
    Err(format!("unknown plugin mod id: {mod_id}"))
}

fn set_proxy_enabled(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    enabled: bool,
) -> Result<(), String> {
    let Some((rt_path, _)) = resolve_runtime_for_game(settings, Some(game)) else {
        return Err("no active runtime binary found to deploy dxgi.dll beside".into());
    };
    let rt_dir = rt_path
        .parent()
        .ok_or_else(|| "could not resolve runtime directory".to_string())?;
    let vault = proxy_vault_dir(config_dir);
    std::fs::create_dir_all(&vault).map_err(|e| format!("creating {}: {e}", vault.display()))?;
    let vault_dll = vault.join("dxgi.dll");
    let vault_ini = vault.join("uw-options.ini");
    let rt_dll = rt_dir.join("dxgi.dll");
    let rt_ini = rt_dir.join("uw-options.ini");
    if enabled {
        if !vault_dll.is_file() && !rt_dll.is_file() {
            return Err("no dxgi.dll proxy found; import dxgi.dll first".into());
        }
        if !vault_dll.is_file() && rt_dll.is_file() {
            std::fs::copy(&rt_dll, &vault_dll)
                .map_err(|e| format!("backing up dxgi.dll to vault: {e}"))?;
        }
        if rt_dll.is_file() {
            let runtime_hash = sha256_file(&rt_dll)?;
            let vault_hash = sha256_file(&vault_dll)?;
            if !runtime_hash.eq_ignore_ascii_case(&vault_hash) {
                return Err(
                    "a different dxgi.dll is already beside the runtime; move it away or remove it before enabling this proxy"
                        .into(),
                );
            }
        } else {
            std::fs::copy(&vault_dll, &rt_dll).map_err(|e| format!("deploying dxgi.dll: {e}"))?;
        }
        if vault_ini.is_file() && !rt_ini.is_file() {
            let _ = std::fs::copy(&vault_ini, &rt_ini);
        }
    } else {
        if rt_dll.is_file() {
            if vault_dll.is_file() {
                let runtime_hash = sha256_file(&rt_dll)?;
                let vault_hash = sha256_file(&vault_dll)?;
                if !runtime_hash.eq_ignore_ascii_case(&vault_hash) {
                    return Err(
                        "the dxgi.dll beside the runtime does not match the launcher proxy; leaving it in place instead of deleting unknown files"
                            .into(),
                    );
                }
            } else {
                std::fs::copy(&rt_dll, &vault_dll)
                    .map_err(|e| format!("backing up dxgi.dll to vault: {e}"))?;
            }
            std::fs::remove_file(&rt_dll)
                .map_err(|e| format!("removing {}: {e}", rt_dll.display()))?;
        }
        if rt_ini.is_file() {
            let _ = std::fs::copy(&rt_ini, &vault_ini);
        }
    }
    Ok(())
}

fn toggle_non_archive(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    mod_id: &str,
    enabled: bool,
) -> Result<(), String> {
    if mod_id == "proxy:dxgi" {
        return set_proxy_enabled(config_dir, settings, game, enabled);
    }
    if let Some(id) = mod_id.strip_prefix("v1:") {
        return v1::set_enabled(game, id, enabled);
    }
    if mod_id.starts_with("archive:") {
        return Err("Choose an archive variant to enable this mod".into());
    }
    if !mod_id.starts_with("viper:") && !mod_id.starts_with("scripthook:") {
        return Err(format!("unknown mod id: {mod_id}"));
    }
    let mut state = archive::recover(&game.game_dir)?;
    let mut tx = archive::Transaction::start(&game.game_dir)?;
    stage_plugin_toggle(&mut tx, game, mod_id, enabled)?;
    tx.commit(&mut state)
}

pub fn import_mod_any(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    source: &Path,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    import_mod_any_inner(config_dir, settings, game, source)
}

fn import_mod_any_inner(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    source: &Path,
) -> Result<GameModsSnapshot, String> {
    if source.is_dir() {
        return import_mod_folder_inner(config_dir, settings, game, source);
    }
    if !source.is_file() {
        return Err(format!("mod path does not exist: {}", source.display()));
    }
    let is_zip = source
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if is_zip {
        return import_mod_zip(config_dir, settings, game, source);
    }
    import_mod_file_inner(config_dir, settings, game, source)
}

const MAX_ZIP_ENTRIES: usize = 512;
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ZIP_COMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

fn read_u16_le(data: &[u8], at: usize) -> Result<u16, String> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| "truncated zip metadata".to_string())?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], at: usize) -> Result<u32, String> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| "truncated zip metadata".to_string())?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn validate_zip_archive(zip_path: &Path) -> Result<(), String> {
    let archive_len = std::fs::metadata(zip_path)
        .map_err(|e| format!("reading zip metadata: {e}"))?
        .len();
    if archive_len > MAX_ZIP_COMPRESSED_BYTES {
        return Err("zip archive is too large (maximum compressed size is 512 MiB)".into());
    }
    let data = std::fs::read(zip_path).map_err(|e| format!("reading zip archive: {e}"))?;
    if data.len() < 22 {
        return Err("zip archive is truncated".into());
    }
    let search_start = data.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    for pos in (search_start..=data.len() - 4).rev() {
        if data[pos..pos + 4] == 0x0605_4b50u32.to_le_bytes() {
            eocd = Some(pos);
            break;
        }
    }
    let eocd = eocd.ok_or_else(|| "zip end of central directory not found".to_string())?;
    let entry_count = usize::from(read_u16_le(&data, eocd + 10)?);
    let central_size = read_u32_le(&data, eocd + 12)? as usize;
    let central_offset = read_u32_le(&data, eocd + 16)? as usize;
    if entry_count == 0xffff || central_size == 0xffff_ffff || central_offset == 0xffff_ffff {
        return Err("ZIP64 archives are not accepted".into());
    }
    if entry_count > MAX_ZIP_ENTRIES {
        return Err(format!(
            "zip archive has too many entries ({entry_count}; maximum {MAX_ZIP_ENTRIES})"
        ));
    }
    let central_end = central_offset
        .checked_add(central_size)
        .filter(|end| *end <= data.len())
        .ok_or_else(|| "zip central directory is outside the archive".to_string())?;

    let mut exact_names = std::collections::BTreeSet::new();
    let mut case_names = std::collections::BTreeSet::new();
    let mut total_uncompressed = 0u64;
    let mut at = central_offset;
    for _ in 0..entry_count {
        if read_u32_le(&data, at)? != 0x0201_4b50 {
            return Err("zip central directory is malformed".into());
        }
        let flags = read_u16_le(&data, at + 8)?;
        let method = read_u16_le(&data, at + 10)?;
        let uncompressed_size = u64::from(read_u32_le(&data, at + 24)?);
        let name_len = usize::from(read_u16_le(&data, at + 28)?);
        let extra_len = usize::from(read_u16_le(&data, at + 30)?);
        let comment_len = usize::from(read_u16_le(&data, at + 32)?);
        let mode = read_u32_le(&data, at + 38)? >> 16;
        let name_start = at + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|end| *end <= central_end)
            .ok_or_else(|| "zip entry name is outside the central directory".to_string())?;
        let name_bytes = &data[name_start..name_end];
        let utf8_flag = flags & (1 << 11) != 0;
        let name = if utf8_flag {
            String::from_utf8(name_bytes.to_vec())
                .map_err(|_| "zip entry name is not valid UTF-8".to_string())?
        } else if name_bytes.is_ascii() {
            String::from_utf8_lossy(name_bytes).into_owned()
        } else {
            return Err("non-ASCII zip entry names must use the UTF-8 flag".into());
        };
        if flags & 1 != 0 {
            return Err("encrypted zip entries are not accepted".into());
        }
        if method != 0 && method != 8 {
            return Err(format!("unsupported zip compression method {method}"));
        }
        let portable = name.replace('\\', "/");
        if portable.contains('\0') || portable.starts_with('/') {
            return Err(format!("unsafe zip path: {name}"));
        }
        let clean = validate_untrusted_rel(&portable, "zip")
            .map_err(|_| format!("unsafe zip path: {name}"))?;
        let exact_key = clean.to_string_lossy().replace('\\', "/");
        if !exact_names.insert(exact_key.clone()) {
            return Err(format!("duplicate zip entry: {name}"));
        }
        if !case_names.insert(exact_key.to_ascii_lowercase()) {
            return Err(format!(
                "zip entries differ only by case: case-only collision at {name}"
            ));
        }
        let kind = mode & 0o170000;
        if kind == 0o120000 || kind == 0o010000 {
            return Err("zip links are not allowed".into());
        }
        if kind != 0 && kind != 0o100000 && kind != 0o040000 {
            return Err(format!("unsupported zip entry type in {name}"));
        }
        total_uncompressed = total_uncompressed
            .checked_add(uncompressed_size)
            .ok_or_else(|| "zip uncompressed size overflow".to_string())?;
        if total_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err(
                "zip archive output is too large (maximum uncompressed size is 512 MiB)".into(),
            );
        }
        at = name_end
            .checked_add(extra_len)
            .and_then(|end| end.checked_add(comment_len))
            .filter(|end| *end <= central_end)
            .ok_or_else(|| "zip central directory entry is truncated".to_string())?;
    }
    Ok(())
}

fn validate_extracted_zip_tree(root: &Path) -> Result<(), String> {
    let mut file_count = 0usize;
    let mut total_size = 0u64;
    for entry in WalkDir::new(root).follow_links(false).into_iter() {
        let entry = entry.map_err(|e| format!("reading extracted zip tree: {e}"))?;
        let ty = entry.file_type();
        if ty.is_symlink() {
            return Err("zip links are not allowed".into());
        }
        if ty.is_file() {
            file_count += 1;
            total_size = total_size
                .checked_add(
                    entry
                        .metadata()
                        .map_err(|e| format!("reading extracted file: {e}"))?
                        .len(),
                )
                .ok_or_else(|| "extracted zip size overflow".to_string())?;
        } else if !ty.is_dir() {
            return Err("zip extraction produced a non-regular file".into());
        }
    }
    if file_count > MAX_ZIP_ENTRIES {
        return Err(format!(
            "zip archive extracted too many entries ({file_count}; maximum {MAX_ZIP_ENTRIES})"
        ));
    }
    if total_size > MAX_ZIP_UNCOMPRESSED_BYTES {
        return Err("zip archive extracted output is too large".into());
    }
    Ok(())
}

fn import_mod_zip(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    zip_path: &Path,
) -> Result<GameModsSnapshot, String> {
    validate_zip_archive(zip_path)?;
    let tmp = std::env::temp_dir().join(format!(
        "vikit-mod-zip-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("creating temp folder: {e}"))?;
    let mut cmd = Command::new("tar");
    cmd.arg("-xf").arg(zip_path).arg("-C").arg(&tmp);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("extracting zip archive: {e}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&tmp);
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("could not extract zip: {}", err.trim()));
    }

    if let Err(error) = validate_extracted_zip_tree(&tmp) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(error);
    }

    // Unwrap a single top-level directory (common in GitHub release zips).
    let mut target_dir = tmp.clone();
    if let Ok(entries) = std::fs::read_dir(&tmp) {
        let items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        if items.len() == 1 && items[0].is_dir() {
            target_dir = items[0].clone();
        }
    }

    let result = import_mod_folder_inner(config_dir, settings, game, &target_dir);
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn start_game_transaction(
    game: &GameEntry,
) -> Result<(ArchiveState, archive::Transaction<'_>), String> {
    let state = archive::recover(&game.game_dir)?;
    let tx = archive::Transaction::start(&game.game_dir)?;
    Ok((state, tx))
}

fn stage_copy_file(
    tx: &mut archive::Transaction<'_>,
    game: &GameEntry,
    source: &Path,
    dest: &Path,
) -> Result<(), String> {
    if !source.is_file() {
        return Err(format!("copy source is missing: {}", source.display()));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    tx.stage_game_file(game_rel(game, dest)?, source)
}

fn stage_copy_tree_filtered(
    tx: &mut archive::Transaction<'_>,
    game: &GameEntry,
    src: &Path,
    dst: &Path,
    exts: &[&str],
) -> Result<usize, String> {
    let mut copied = 0usize;
    for entry in WalkDir::new(src)
        .max_depth(4)
        .follow_links(false)
        .into_iter()
    {
        let entry = entry.map_err(|e| format!("reading import folder: {e}"))?;
        if entry.file_type().is_symlink() {
            return Err(format!(
                "import folder contains a link: {}",
                entry.path().display()
            ));
        }
        if !entry.file_type().is_file() {
            if !entry.file_type().is_dir() {
                return Err("import folder contains a non-regular file".into());
            }
            continue;
        }
        let path = entry.path();
        let allowed = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)));
        if !allowed {
            continue;
        }
        let rel = path
            .strip_prefix(src)
            .map_err(|_| "import file escaped its source folder".to_string())?;
        stage_copy_file(tx, game, path, &dst.join(rel))?;
        copied += 1;
    }
    Ok(copied)
}

fn loose_import_destination(game: &GameEntry, file_name: &str) -> Option<PathBuf> {
    let lower = file_name.to_ascii_lowercase();
    if lower == "viper.exe" || lower == "viper-patch.exe" {
        return Some(game.game_dir.join(&lower));
    }
    if lower == "shvi_core.dll" {
        return Some(game.game_dir.join("shvi").join("shvi_core.dll"));
    }
    if lower.ends_with(".asi") {
        return Some(game.game_dir.join("shvi").join("plugins").join(file_name));
    }
    if lower.ends_with(".dll") || lower.ends_with(".toml") || lower.ends_with(".ui.html") {
        return Some(game.game_dir.join("mods").join(file_name));
    }
    None
}

pub fn import_mod_file(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    source: &Path,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    import_mod_file_inner(config_dir, settings, game, source)
}

fn import_mod_file_inner(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    source: &Path,
) -> Result<GameModsSnapshot, String> {
    if !source.is_file() {
        return Err(format!("file does not exist: {}", source.display()));
    }
    let file_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid file name".to_string())?;
    let lower = file_name.to_ascii_lowercase();

    if lower == "manifest.json" {
        let parent = source
            .parent()
            .ok_or_else(|| "manifest has no parent folder".to_string())?;
        return import_mod_folder_inner(config_dir, settings, game, parent);
    }

    if lower == "dxgi.dll" {
        let vault = proxy_vault_dir(config_dir);
        std::fs::create_dir_all(&vault)
            .map_err(|e| format!("creating {}: {e}", vault.display()))?;
        std::fs::copy(source, vault.join("dxgi.dll"))
            .map_err(|e| format!("copying dxgi.dll to vault: {e}"))?;
        if let Some(parent) = source.parent() {
            let sibling_ini = parent.join("uw-options.ini");
            if sibling_ini.is_file() {
                let _ = std::fs::copy(&sibling_ini, vault.join("uw-options.ini"));
            }
        }
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    let destination = if lower == "shvi_core.dll" {
        Some(game.game_dir.join("shvi").join("shvi_core.dll"))
    } else if lower.ends_with(".asi") {
        Some(game.game_dir.join("shvi").join("plugins").join(file_name))
    } else if lower.ends_with(".dll") || lower.ends_with(".toml") || lower.ends_with(".ui.html") {
        Some(game.game_dir.join("mods").join(file_name))
    } else {
        None
    };
    let Some(destination) = destination else {
        return Err(
            "unsupported mod file; choose a .dll, .asi, dxgi.dll, .toml, .ui.html, or manifest.json"
                .into(),
        );
    };

    let (mut state, mut tx) = start_game_transaction(game)?;
    stage_copy_file(&mut tx, game, source, &destination)?;
    if lower.ends_with(".dll") && lower != "shvi_core.dll" {
        if let (Some(parent), Some(stem)) =
            (source.parent(), source.file_stem().and_then(|s| s.to_str()))
        {
            for ext in ["toml", "ui.html"] {
                let sidecar = parent.join(format!("{stem}.{ext}"));
                if sidecar.is_file() {
                    stage_copy_file(
                        &mut tx,
                        game,
                        &sidecar,
                        &game.game_dir.join("mods").join(format!("{stem}.{ext}")),
                    )?;
                }
            }
        }
    }
    tx.commit(&mut state)?;
    Ok(inspect_game_mods(config_dir, settings, game))
}

pub fn import_mod_folder(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    source_dir: &Path,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    import_mod_folder_inner(config_dir, settings, game, source_dir)
}

fn import_mod_folder_inner(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    source_dir: &Path,
) -> Result<GameModsSnapshot, String> {
    if !source_dir.is_dir() {
        return Err(format!("folder does not exist: {}", source_dir.display()));
    }

    if source_dir.join("vikit-mod.json").is_file() {
        v1::install_folder(game, source_dir)?;
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    // Case 1: Archive hunk patch package (contains manifest.json)
    let manifest_path = source_dir.join("manifest.json");
    if manifest_path.is_file() {
        let text = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("reading {}: {e}", manifest_path.display()))?;
        let manifest: ArchiveManifest = serde_json::from_str(&text)
            .map_err(|e| format!("invalid archive mod manifest.json: {e}"))?;
        if manifest.version != 1 {
            return Err(format!(
                "unsupported archive manifest version {}",
                manifest.version
            ));
        }
        if manifest.files.is_empty() {
            return Err("archive manifest contains no target files".into());
        }
        let folder_name = source_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("archive-mod");
        let trimmed_branch = folder_name
            .strip_suffix("-main")
            .or_else(|| folder_name.strip_suffix("-master"))
            .unwrap_or(folder_name);
        let slug: String = trimmed_branch
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let slug = slug.trim_matches('-').to_string();
        let slug = if slug.is_empty() {
            format!("mod-{}", now_ts())
        } else {
            slug
        };
        let mut target_keys = std::collections::BTreeSet::new();
        let mut payload_keys = std::collections::BTreeSet::new();
        let mut payload_copies = Vec::new();
        for file in &manifest.files {
            let clean_target = validate_untrusted_rel(&file.path, "archive target")?;
            archive::target_rel(&file.path)?;
            if !target_keys.insert(relative_key(&clean_target)) {
                return Err(format!(
                    "archive manifest lists target {} more than once",
                    file.path
                ));
            }
            for variant in file.variants.values() {
                if variant.payload_sha256.trim().is_empty() {
                    return Err(format!(
                        "archive payload {} has no SHA-256 hash",
                        variant.payload
                    ));
                }
                let clean_payload = validate_untrusted_rel(&variant.payload, "archive payload")?;
                if !payload_keys.insert(relative_key(&clean_payload)) {
                    return Err(format!(
                        "archive manifest uses payload {} more than once",
                        variant.payload
                    ));
                }
                let src_payload = archive::checked_child(source_dir, &variant.payload)?;
                let metadata = std::fs::symlink_metadata(&src_payload)
                    .map_err(|e| format!("reading {}: {e}", src_payload.display()))?;
                if !metadata.file_type().is_file() {
                    return Err(format!(
                        "missing payload file referenced by manifest: {}",
                        variant.payload
                    ));
                }
                let payload_hash = sha256_file(&src_payload)?;
                if !payload_hash.eq_ignore_ascii_case(&variant.payload_sha256) {
                    return Err(format!(
                        "payload hash mismatch for {} before import",
                        variant.payload
                    ));
                }
                payload_copies.push((src_payload, clean_payload, payload_hash));
            }
        }

        let state = archive_operation_state(game)?;
        if state.applied.contains_key(&format!("archive:{slug}"))
            || orphaned_undo_slugs(&game.game_dir, &state).contains(&slug)
        {
            return Err("Disable the existing archive mod before importing a replacement.".into());
        }
        let archives_root = archive_root_dir(&game.game_dir);
        let dest = archives_root.join(&slug);
        let (mut state, mut tx) = start_game_transaction(game)?;
        let mut new_files = std::collections::BTreeSet::new();
        let manifest_dest = dest.join("manifest.json");
        tx.stage_package_file(game_rel(game, &manifest_dest)?, &manifest_path)?;
        new_files.insert(game_rel(game, &manifest_dest)?.to_ascii_lowercase());
        for (src_payload, clean_payload, _) in &payload_copies {
            let dst_payload = dest.join(clean_payload);
            let rel = game_rel(game, &dst_payload)?;
            tx.stage_package_file(rel.clone(), src_payload)?;
            new_files.insert(rel.to_ascii_lowercase());
        }
        if dest.is_dir() {
            for entry in WalkDir::new(&dest).follow_links(false).into_iter() {
                let entry = entry.map_err(|e| format!("reading existing archive mod: {e}"))?;
                if entry.file_type().is_dir() {
                    continue;
                }
                if entry.file_type().is_symlink() || !entry.file_type().is_file() {
                    return Err(
                        "existing archive mod package contains a link or non-regular file".into(),
                    );
                }
                let rel = game_rel(game, entry.path())?;
                if !new_files.contains(&rel.to_ascii_lowercase()) {
                    tx.remove_package_file(rel)?;
                }
            }
        }
        tx.commit(&mut state)?;
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    // Case 2: ScriptHook kit folder (shvi_core.dll + natives/ + plugins/)
    if source_dir.join("shvi_core.dll").is_file() || source_dir.join("plugins").is_dir() {
        let shvi_dir = game.game_dir.join("shvi");
        let (mut state, mut tx) = start_game_transaction(game)?;
        let copied = stage_copy_tree_filtered(
            &mut tx,
            game,
            source_dir,
            &shvi_dir,
            &["dll", "asi", "json", "ini", "toml"],
        )?;
        if copied == 0 {
            return Err("no recognized ScriptHook files found in that folder".into());
        }
        tx.commit(&mut state)?;
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    // Case 3: Folder or release zip containing loose mod files (and/or viper.exe)
    let (mut state, mut tx) = start_game_transaction(game)?;
    let mut imported = 0usize;
    let mut destinations = std::collections::BTreeSet::new();
    let mut proxy_source = None;
    let mut proxy_ini = None;
    for entry in WalkDir::new(source_dir)
        .max_depth(3)
        .follow_links(false)
        .into_iter()
    {
        let entry = entry.map_err(|e| format!("reading import folder: {e}"))?;
        if entry.file_type().is_symlink() {
            return Err(format!(
                "import folder contains a link: {}",
                entry.path().display()
            ));
        }
        if !entry.file_type().is_file() {
            if !entry.file_type().is_dir() {
                return Err("import folder contains a non-regular file".into());
            }
            continue;
        }
        let path = entry.path();
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let lower = fname.to_ascii_lowercase();
        if lower == "dxgi.dll" {
            proxy_source = Some(path.to_path_buf());
            imported += 1;
            continue;
        }
        if lower == "uw-options.ini" {
            proxy_ini = Some(path.to_path_buf());
            continue;
        }
        let Some(dest) = loose_import_destination(game, fname) else {
            continue;
        };
        let key = game_rel(game, &dest)?.to_ascii_lowercase();
        if !destinations.insert(key) {
            return Err(format!(
                "two imported files target the same mod file: {fname}"
            ));
        }
        stage_copy_file(&mut tx, game, path, &dest)?;
        imported += 1;
    }
    if imported == 0 {
        return Err(
            "no recognized mod files found in that folder (expected manifest.json, shvi_core.dll, .dll, .asi, or dxgi.dll)"
                .into(),
        );
    }
    if let Some(source) = proxy_source {
        let vault = proxy_vault_dir(config_dir);
        std::fs::create_dir_all(&vault)
            .map_err(|e| format!("creating {}: {e}", vault.display()))?;
        std::fs::copy(&source, vault.join("dxgi.dll"))
            .map_err(|e| format!("copying dxgi.dll to vault: {e}"))?;
        if let Some(ini) = proxy_ini {
            let _ = std::fs::copy(&ini, vault.join("uw-options.ini"));
        }
    }
    tx.commit(&mut state)?;
    Ok(inspect_game_mods(config_dir, settings, game))
}

pub fn remove_mod(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    mod_id: &str,
) -> Result<GameModsSnapshot, String> {
    let _lock = archive::lock(&game.game_dir)?;
    if let Some(stem) = mod_id.strip_prefix("viper:") {
        validate_stem(stem)?;
        let (mut state, mut tx) = start_game_transaction(game)?;
        let patched = viper_patched_exe_path(&game.exe_path);
        if patched.is_file() {
            tx.remove_game_file(game_rel(game, &patched)?)?;
        }
        let mods_dir = game.game_dir.join("mods");
        for path in [
            mods_dir.join(format!("{stem}.dll")),
            mods_dir.join(".disabled").join(format!("{stem}.dll")),
            mods_dir.join(format!("{stem}.ui.html")),
        ] {
            if path.is_file() {
                tx.remove_game_file(game_rel(game, &path)?)?;
            }
        }
        tx.commit(&mut state)?;
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    if let Some(stem) = mod_id.strip_prefix("scripthook:") {
        validate_stem(stem)?;
        let plugins_dir = game.game_dir.join("shvi").join("plugins");
        let (mut state, mut tx) = start_game_transaction(game)?;
        for path in [
            plugins_dir.join(format!("{stem}.asi")),
            plugins_dir.join(".disabled").join(format!("{stem}.asi")),
        ] {
            if path.is_file() {
                tx.remove_game_file(game_rel(game, &path)?)?;
            }
        }
        tx.commit(&mut state)?;
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    if mod_id == "proxy:dxgi" {
        toggle_non_archive(config_dir, settings, game, mod_id, false)?;
        let vault_dll = proxy_vault_dir(config_dir).join("dxgi.dll");
        if vault_dll.is_file() {
            std::fs::remove_file(&vault_dll)
                .map_err(|e| format!("removing {}: {e}", vault_dll.display()))?;
        }
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    if let Some(id) = mod_id.strip_prefix("v1:") {
        v1::remove(game, id)?;
        return Ok(inspect_game_mods(config_dir, settings, game));
    }
    if mod_id.starts_with("archive:") {
        let slug = archive::slug(mod_id)?;
        disable_archive_mod_locked(game, mod_id)?;
        let old = archive::read_state(&game.game_dir)?;
        if let Some(path) = archive::legacy_backup_needed(&game.game_dir, mod_id, &old)? {
            return Err(format!(
                "Verify & Restore Stock Archives before removing the manifest for {path}"
            ));
        }
        let dir = archive_root_dir(&game.game_dir).join(slug);
        if dir.is_dir() {
            let (mut state, mut tx) = start_game_transaction(game)?;
            for entry in WalkDir::new(&dir).follow_links(false).into_iter() {
                let entry = entry.map_err(|e| format!("reading mod package: {e}"))?;
                if entry.file_type().is_symlink() || !entry.file_type().is_file() {
                    if entry.file_type().is_dir() {
                        continue;
                    }
                    return Err("mod package contains a link or non-regular file".into());
                }
                tx.remove_package_file(game_rel(game, entry.path())?)?;
            }
            tx.commit(&mut state)?;
            let _ = std::fs::remove_dir_all(&dir);
        }
        return Ok(inspect_game_mods(config_dir, settings, game));
    }

    Err(format!("unknown mod id: {mod_id}"))
}

pub fn read_viper_config(game: &GameEntry, mod_stem: &str) -> Result<String, String> {
    let path = viper_config_path(game, mod_stem)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!("reading {}: {err}", path.display())),
    }
}

pub fn write_viper_config(game: &GameEntry, mod_stem: &str, content: &str) -> Result<(), String> {
    let _lock = archive::lock(&game.game_dir)?;
    let path = viper_config_path(game, mod_stem)?;
    let (mut state, mut tx) = start_game_transaction(game)?;
    tx.write_game_file(game_rel(game, &path)?, content.as_bytes())?;
    tx.commit(&mut state)
}

pub fn read_viper_ui_html(game: &GameEntry, mod_stem: &str) -> Result<String, String> {
    validate_stem(mod_stem)?;
    let path = game
        .game_dir
        .join("mods")
        .join(format!("{mod_stem}.ui.html"));
    std::fs::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))
}

fn viper_config_path(game: &GameEntry, mod_stem: &str) -> Result<PathBuf, String> {
    if mod_stem == "__global__" {
        return Ok(game.game_dir.join("viper.toml"));
    }
    validate_stem(mod_stem)?;
    Ok(game.game_dir.join("mods").join(format!("{mod_stem}.toml")))
}

fn validate_stem(stem: &str) -> Result<(), String> {
    let valid_chars = stem
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.');
    let base = stem.split('.').next().unwrap_or(stem);
    let reserved = matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if stem.is_empty()
        || !valid_chars
        || stem.contains("..")
        || stem.ends_with('.')
        || stem.ends_with(' ')
        || reserved
    {
        return Err("invalid mod name".into());
    }
    Ok(())
}

pub fn read_ultrawide_options(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
) -> UltrawideOptions {
    let rt_ini = resolve_runtime_for_game(settings, Some(game))
        .and_then(|(p, _)| p.parent().map(|d| d.join("uw-options.ini")));
    let vault_ini = proxy_vault_dir(config_dir).join("uw-options.ini");
    let source = rt_ini
        .filter(|p| p.is_file())
        .or_else(|| vault_ini.is_file().then_some(vault_ini));
    let Some(path) = source else {
        return UltrawideOptions::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return UltrawideOptions::default();
    };
    parse_ultrawide_ini(&text)
}

pub fn write_ultrawide_options(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    opts: &UltrawideOptions,
) -> Result<(), String> {
    let body = format_ultrawide_ini(opts);
    let vault = proxy_vault_dir(config_dir);
    std::fs::create_dir_all(&vault).map_err(|e| format!("creating {}: {e}", vault.display()))?;
    std::fs::write(vault.join("uw-options.ini"), &body)
        .map_err(|e| format!("writing uw-options.ini in vault: {e}"))?;
    if let Some((rt_path, _)) = resolve_runtime_for_game(settings, Some(game)) {
        if let Some(rt_dir) = rt_path.parent() {
            if rt_dir.join("dxgi.dll").is_file() || rt_dir.join("uw-options.ini").is_file() {
                std::fs::write(rt_dir.join("uw-options.ini"), &body)
                    .map_err(|e| format!("writing uw-options.ini beside runtime: {e}"))?;
            }
        }
    }
    Ok(())
}

pub fn parse_ultrawide_ini(text: &str) -> UltrawideOptions {
    let mut opts = UltrawideOptions::default();
    for raw in text.lines() {
        let line = raw.split([';', '#']).next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "auto_res" => opts.auto_res = parse_bool(val, opts.auto_res),
            "res_x" => opts.res_x = val.parse::<u32>().ok().filter(|n| *n > 0),
            "res_y" => opts.res_y = val.parse::<u32>().ok().filter(|n| *n > 0),
            "borderless_fullscreen" => {
                let lower = val.to_ascii_lowercase();
                if matches!(lower.as_str(), "true" | "stretch" | "false") {
                    opts.borderless_fullscreen = lower;
                }
            }
            "fov_scale" => opts.fov_scale = val.parse::<f32>().ok().filter(|n| *n > 0.0),
            "hud_scale" => opts.hud_scale = val.parse::<f32>().ok().filter(|n| *n > 0.0),
            "disable_fsr" => opts.disable_fsr = parse_bool(val, opts.disable_fsr),
            "ignore_gamever" => opts.ignore_gamever = parse_bool(val, opts.ignore_gamever),
            _ => {}
        }
    }
    opts
}

fn parse_bool(val: &str, default: bool) -> bool {
    match val.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => true,
        "false" | "0" | "no" | "off" => false,
        _ => default,
    }
}

pub fn format_ultrawide_ini(opts: &UltrawideOptions) -> String {
    let opt_u32 = |v: Option<u32>| v.map(|n| n.to_string()).unwrap_or_default();
    let opt_f32 = |v: Option<f32>| v.map(|n| format!("{n:.2}")).unwrap_or_default();
    format!(
        "auto_res = {}\nres_x = {}\nres_y = {}\nborderless_fullscreen = {}\nfov_scale = {}\nhud_scale = {}\ndisable_fsr = {}\nignore_gamever = {}\n",
        opts.auto_res,
        opt_u32(opts.res_x),
        opt_u32(opts.res_y),
        opts.borderless_fullscreen,
        opt_f32(opts.fov_scale),
        opt_f32(opts.hud_scale),
        opts.disable_fsr,
        opts.ignore_gamever,
    )
}

pub fn run_viper_patch(settings: &GlobalSettings, game: &GameEntry) -> Result<String, String> {
    let Some(patcher) = resolve_viper_patcher(settings, &game.game_dir) else {
        return Err(
            "viper.exe (or viper-patch.exe) was not found; set its path in Settings > Runtimes or place it in the game folder"
                .into(),
        );
    };
    let patched = viper_patched_exe_path(&game.exe_path);
    let mut cmd = viper_command(&patcher, &game.exe_path, &patched);
    cmd.current_dir(&game.game_dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("running {}: {e}", patcher.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}").trim().to_string();
    if !output.status.success() {
        return Err(if combined.is_empty() {
            format!("{} exited with {}", patcher.display(), output.status)
        } else {
            combined
        });
    }
    if !patched.is_file() {
        return Err(format!(
            "patcher exited successfully but did not create {}",
            patched.display()
        ));
    }
    Ok(if combined.is_empty() {
        format!(
            "patched {}",
            viper_patched_exe_path(&game.exe_path).display()
        )
    } else {
        combined
    })
}

pub fn apply_archive_mod(
    game: &GameEntry,
    mod_id: &str,
    variant_name: &str,
) -> Result<String, String> {
    let _lock = archive::lock(&game.game_dir)?;
    let slug = archive::slug(mod_id)?;
    let old = archive_operation_state(game)?;
    require_no_orphans(game, &old)?;
    if old.applied.get(mod_id).is_some_and(|v| v == variant_name) {
        return Ok(format!(
            "{} ({variant_name}) is already enabled",
            pretty_mod_name(slug)
        ));
    }
    let mut next = old.clone();
    next.applied.insert(mod_id.into(), variant_name.into());
    archive::rebuild(game, &old, next, false, |_| Ok(()))?;
    Ok(format!(
        "Enabled {} ({variant_name})",
        pretty_mod_name(slug)
    ))
}

pub fn disable_archive_mod(game: &GameEntry, mod_id: &str) -> Result<String, String> {
    let _lock = archive::lock(&game.game_dir)?;
    disable_archive_mod_locked(game, mod_id)
}

fn archive_operation_state(game: &GameEntry) -> Result<ArchiveState, String> {
    ensure_game_stopped(game)?;
    archive::recover(&game.game_dir)
}

fn require_no_orphans(game: &GameEntry, state: &ArchiveState) -> Result<(), String> {
    let dirty = orphaned_undo_slugs(&game.game_dir, state);
    if !dirty.is_empty() {
        return Err(format!(
            "Unrecorded archive edits for {}. Use Verify & Restore Stock Archives first.",
            dirty.join(", ")
        ));
    }
    Ok(())
}

fn disable_archive_mod_locked(game: &GameEntry, mod_id: &str) -> Result<String, String> {
    let slug = archive::slug(mod_id)?;
    let old = archive_operation_state(game)?;
    let mut next = old.clone();
    let was_applied = next.applied.remove(mod_id).is_some();
    let dirty = orphaned_undo_slugs(&game.game_dir, &old);
    if dirty.iter().any(|other| other != slug) {
        return Err(
            "Use Verify & Restore Stock Archives to recover the other unrecorded edits first."
                .into(),
        );
    }
    if was_applied || !dirty.is_empty() {
        archive::rebuild(game, &old, next, false, |_| Ok(()))?;
    }
    Ok(format!("Disabled {}", pretty_mod_name(slug)))
}

pub fn restore_archive_backups(game: &GameEntry) -> Result<String, String> {
    let _lock = archive::lock(&game.game_dir)?;
    let old = archive_operation_state(game)?;
    let mut next = old.clone();
    next.applied.clear();
    let count = archive::rebuild(game, &old, next, true, |_| Ok(()))?;
    archive::cleanup_empty_stages(&game.game_dir);
    Ok(format!("Verified stock archives ({count} files checked)"))
}

fn copy_exact<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    mut remaining: u64,
    buf: &mut [u8],
) -> Result<(), String> {
    while remaining > 0 {
        let want = (buf.len() as u64).min(remaining) as usize;
        let n = reader
            .read(&mut buf[..want])
            .map_err(|e| format!("reading stream: {e}"))?;
        if n == 0 {
            return Err("unexpected end of file while applying archive patch".into());
        }
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("writing stream: {e}"))?;
        remaining -= n as u64;
    }
    Ok(())
}

pub fn lock_archives_for_job(game_dir: &Path) -> Result<std::fs::File, String> {
    archive::lock_for_job(game_dir)
}

pub fn set_v1_setting(
    game: &GameEntry,
    mod_id: &str,
    key: &str,
    value: serde_json::Value,
) -> Result<(), String> {
    let Some(id) = mod_id.strip_prefix("v1:") else {
        return Err("not a v1 mod id".into());
    };
    let installed = v1::scan(game)
        .into_iter()
        .find(|one| one.id == id)
        .ok_or_else(|| format!("unknown v1 mod `{id}`"))?;
    let schema = installed
        .manifest
        .get("settings")
        .and_then(serde_json::Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|one| one.get("key").and_then(serde_json::Value::as_str) == Some(key))
        })
        .ok_or_else(|| format!("unknown v1 setting `{key}`"))?;
    let valid = match schema
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
    {
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "choice" | "key" | "button" => value.is_string(),
        _ => false,
    };
    if !valid {
        return Err(format!("v1 setting `{key}` has the wrong type"));
    }
    if schema.get("type").and_then(serde_json::Value::as_str) == Some("choice") {
        let ok = schema
            .get("choices")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|choices| choices.iter().any(|one| one.get("value") == Some(&value)));
        if !ok {
            return Err(format!("v1 setting `{key}` is not a declared choice"));
        }
    }
    let mut state = v1::load_state(game);
    state
        .settings
        .entry(id.into())
        .or_default()
        .insert(key.into(), value);
    v1::save_state(game, &state)
}

pub fn prepare_launch_mods(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    runtime_path: &Path,
    no_mods: bool,
) -> Result<LaunchModPlan, String> {
    if archive::pending(&game.game_dir) {
        return Err(
            "An archive mod operation was interrupted. Open Mods and restore or recover the interrupted operation before launching."
                .into(),
        );
    }
    let mut plan = LaunchModPlan {
        exe_path: game.exe_path.clone(),
        base_exe_path: game.exe_path.clone(),
        base_image_name: game
            .exe_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        base_blake3: None,
        patched_blake3: None,
        viper_patched: false,
        load_dlls: Vec::new(),
        notes: Vec::new(),
        warnings: Vec::new(),
        env: Vec::new(),
    };
    if no_mods {
        plan.notes
            .push("vanilla launch: bypassing VIper, ScriptHook, and proxy staging".into());
        let snapshot = inspect_game_mods(config_dir, settings, game);
        if !load_archive_state(&game.game_dir).applied.is_empty()
            || snapshot.has_untracked_archive_patches
        {
            plan.warnings.push("Play without mods cannot undo archive edits already present on disk; restore them in Mods for an unmodified game.".into());
        }
        if runtime_path
            .parent()
            .is_some_and(|p| p.join("dxgi.dll").is_file())
            || game.game_dir.join("dxgi.dll").is_file()
        {
            plan.warnings.push("Play without mods cannot bypass a proxy DLL already present on disk; remove or disable it for an unmodified launch.".into());
        }
        return Ok(plan);
    }

    let is_larp = crate::runtime::is_larp_runtime(runtime_path);
    if let Some(plan_path) = v1::generate_plan(game)? {
        let path = plan_path.to_string_lossy().into_owned();
        // Exactly one runtime's variable: the other is not read at all.
        plan.env.push((
            if is_larp {
                "LARP_MOD_PLAN"
            } else {
                "VICTORY_MOD_PLAN"
            }
            .into(),
            path,
        ));
        plan.notes
            .push("VIKit mod format v1 launch plan active".into());
    }

    let snapshot = inspect_game_mods(config_dir, settings, game);
    let enabled_viper = snapshot
        .mods
        .iter()
        .filter(|m| m.kind == ModKind::Viper && m.enabled)
        .count();
    if enabled_viper > 0 {
        let mut patch_current = !snapshot.viper.needs_repatch;
        if snapshot.viper.needs_repatch {
            if snapshot.viper.patcher_path.is_some() {
                let msg = run_viper_patch(settings, game).map_err(|err| {
                    format!("VIper patch failed; launch was cancelled before any game start: {err}")
                })?;
                patch_current = true;
                plan.notes.push(format!("VIper patch: {msg}"));
            } else {
                return Err(
                    "VIper mods are enabled but viper.exe is not configured. Configure the patcher or disable the VIper mods before launching."
                        .into(),
                );
            }
        }
        let patched = viper_patched_exe_path(&game.exe_path);
        if patched.is_file() && patch_current {
            if plan.base_blake3.is_none() {
                plan.base_blake3 = blake3_hex(&game.exe_path);
            }
            if !probe_runtime_capabilities(runtime_path).supports_viper {
                plan.warnings.push(
                    "selected runtime does not advertise VIper support; the patched image may be treated as an unknown build"
                        .into(),
                );
            }
            plan.patched_blake3 = blake3_hex(&patched);
            plan.exe_path = patched;
            plan.viper_patched = true;
            plan.notes.push(format!(
                "launching VIper-patched executable ({enabled_viper} mod(s)); canonical image {}",
                plan.base_image_name
            ));
        }
    }

    let enabled_shvi = snapshot
        .mods
        .iter()
        .filter(|m| m.kind == ModKind::ScriptHook && m.enabled)
        .count();
    if snapshot.scripthook.core_present && enabled_shvi > 0 {
        let caps = probe_runtime_capabilities(runtime_path);
        plan.load_dlls.push(snapshot.scripthook.core_path.clone());
        let load_var = if is_larp {
            "LARP_LOAD_DLLS"
        } else {
            "VICTORY_LOAD_DLLS"
        };
        plan.notes.push(format!(
            "ScriptHook active ({enabled_shvi} .asi plugin(s)) via {load_var}"
        ));
        if !caps.supports_load_dlls {
            plan.warnings.push(format!(
                "selected runtime binary does not appear to support {load_var}; ScriptHook plugins may not load"
            ));
        }
        if !dll_exports_any(
            &snapshot.scripthook.core_path,
            &[b"larp_on_title_mapped", b"victory_on_title_mapped"],
        ) {
            plan.warnings.push(
                "shvi_core.dll exports neither larp_on_title_mapped nor victory_on_title_mapped; ScriptHook plugins will remain inert"
                    .into(),
            );
        }
    }

    if !snapshot.conflicts.is_empty() {
        plan.warnings.push(format!(
            "{} archive patch conflict(s) detected; check the Mods tab",
            snapshot.conflicts.len()
        ));
    }

    Ok(plan)
}

pub fn export_diagnostics_bundle(
    config_dir: &Path,
    settings: &GlobalSettings,
    game: &GameEntry,
    recent_logs: &[String],
) -> Result<PathBuf, String> {
    let logs_dir = default_logs_dir();
    std::fs::create_dir_all(&logs_dir)
        .map_err(|e| format!("creating {}: {e}", logs_dir.display()))?;
    let out_path = logs_dir.join(format!("vikit-diagnostics-{}.txt", now_ts()));
    let hw = hardware::detect_hardware();
    let snap = inspect_game_mods(config_dir, settings, game);

    let mut report = String::new();
    use std::fmt::Write;
    let _ = writeln!(report, "=== VIKit Launcher Diagnostics Report ===");
    let _ = writeln!(report, "Timestamp: {}", now_ts());
    let _ = writeln!(report, "Game: {}", game.title);
    let _ = writeln!(report, "Runtime: {}", snap.runtime_name);
    let _ = writeln!(
        report,
        "Runtime supports VICTORY_LOAD_DLLS: {}",
        snap.runtime_supports_load_dlls
    );
    let _ = writeln!(
        report,
        "Hardware: RAM {} GiB, VRAM {} GiB, GPUs: {}",
        hw.ram_bytes >> 30,
        hw.vram_bytes >> 30,
        hw.gpu_names.join(", ")
    );
    let _ = writeln!(report, "\n--- Installed Mods ({}) ---", snap.mods.len());
    for m in &snap.mods {
        let state = if m.enabled { "ON " } else { "OFF" };
        let variant = m
            .active_variant
            .as_deref()
            .map(|v| format!(" [variant: {v}]"))
            .unwrap_or_default();
        let _ = writeln!(
            report,
            "  [{state}] {:?}  {} ({}){}",
            m.kind, m.name, m.file_name, variant
        );
    }
    if !snap.conflicts.is_empty() {
        let _ = writeln!(
            report,
            "\n--- Archive Conflicts ({}) ---",
            snap.conflicts.len()
        );
        for c in &snap.conflicts {
            let _ = writeln!(
                report,
                "  {}: {} <-> {} at offset 0x{:x} ({} bytes)",
                c.file, c.mod_a, c.mod_b, c.offset, c.length
            );
        }
    }

    let log_candidates: Vec<(&str, PathBuf)> = vec![
        ("viper.log", game.game_dir.join("viper.log")),
        ("shvi.log", game.game_dir.join("shvi").join("shvi.log")),
    ];
    for (label, path) in log_candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let lines: Vec<&str> = text.lines().collect();
            let tail = &lines[lines.len().saturating_sub(80)..];
            let _ = writeln!(report, "\n--- {label} (last {} lines) ---", tail.len());
            for line in tail {
                let _ = writeln!(report, "{line}");
            }
        }
    }

    if !recent_logs.is_empty() {
        let tail = &recent_logs[recent_logs.len().saturating_sub(120)..];
        let _ = writeln!(
            report,
            "\n--- Launcher Recent Output (last {} lines) ---",
            tail.len()
        );
        for line in tail {
            let _ = writeln!(report, "{line}");
        }
    }

    std::fs::write(&out_path, report)
        .map_err(|e| format!("writing {}: {e}", out_path.display()))?;
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest(data: &[u8]) -> String {
        let mut h = crate::sha256::Sha256::new();
        h.update(data);
        h.finalize_hex()
    }

    fn fixture(two_stage_failure: bool) -> (tempfile::TempDir, GameEntry) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("game");
        let mod_dir = root.join(".vikit-mods/archives/example");
        std::fs::create_dir_all(&mod_dir).unwrap();
        std::fs::write(root.join("archive.bin"), b"abcdefgh").unwrap();
        std::fs::write(mod_dir.join("payload.bin"), b"XX").unwrap();
        let mut files = vec![
            serde_json::json!({"path":"archive.bin", "size":8, "sha256":digest(b"abcdefgh"),
          "variants":{"normal":{"size":8, "sha256":"", "payload":"payload.bin", "payloadSha256":digest(b"XX"),
          "hunks":[{"offset":2,"remove":2,"length":2,"dataOffset":0}]}}}),
        ];
        if two_stage_failure {
            std::fs::write(root.join("stream.dat"), b"stock").unwrap();
            files.push(serde_json::json!({"path":"stream.dat", "size":5, "sha256":digest(b"stock"),
              "variants":{"normal":{"size":6, "sha256":"", "payload":"payload.bin", "payloadSha256":digest(b"XX"),
              "hunks":[{"offset":99,"remove":1,"length":2,"dataOffset":0}]}}}));
        }
        std::fs::write(
            mod_dir.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({"version":1,"files":files})).unwrap(),
        )
        .unwrap();
        let game = GameEntry::new("Test".into(), root.join("title.exe"), 1);
        (tmp, game)
    }

    #[test]
    fn failed_second_stage_rolls_back_and_cleans() {
        let (_tmp, game) = fixture(true);
        assert!(apply_archive_mod(&game, "archive:example", "normal").is_err());
        assert_eq!(
            std::fs::read(game.game_dir.join("archive.bin")).unwrap(),
            b"abcdefgh"
        );
        assert_eq!(
            std::fs::read(game.game_dir.join("stream.dat")).unwrap(),
            b"stock"
        );
        assert!(stage_dirs(&game.game_dir).is_empty());
        assert!(!undo_root_dir(&game.game_dir).join("example.json").exists());
        assert!(!undo_root_dir(&game.game_dir).join("example.bin").exists());
        assert!(load_archive_state(&game.game_dir).applied.is_empty());
    }

    fn write_legacy_undo(
        game: &GameEntry,
        slug: &str,
        offset: u64,
        bytes: &[u8],
        sequence: Option<u64>,
    ) {
        let root = undo_root_dir(&game.game_dir);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(format!("{slug}.bin")), bytes).unwrap();
        let undo = UndoManifest {
            entries: vec![UndoEntry {
                file: "archive.bin".into(),
                offset,
                length: bytes.len() as u64,
                data_offset: 0,
            }],
            apply_sequence: sequence,
        };
        std::fs::write(
            root.join(format!("{slug}.json")),
            serde_json::to_vec(&undo).unwrap(),
        )
        .unwrap();
    }

    fn write_mod(game: &GameEntry, slug: &str, variants: &[(&str, u64, u64, &[u8])]) {
        let root = archive_root_dir(&game.game_dir).join(slug);
        std::fs::create_dir_all(&root).unwrap();
        let mut recipes = serde_json::Map::new();
        for &(name, offset, remove, payload) in variants {
            let file = format!("{name}.bin");
            std::fs::write(root.join(&file), payload).unwrap();
            recipes.insert(name.into(), serde_json::json!({
                "size": 8 - remove + payload.len() as u64,
                "payload": file, "payloadSha256": digest(payload),
                "hunks": [{"offset": offset, "remove": remove, "length": payload.len(), "dataOffset": 0}]
            }));
        }
        std::fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1, "files": [{"path": "archive.bin", "size": 8,
                "sha256": digest(b"abcdefgh"), "variants": recipes}]
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn archive_bytes(game: &GameEntry) -> Vec<u8> {
        std::fs::read(game.game_dir.join("archive.bin")).unwrap()
    }

    #[test]
    fn verified_multi_undo_restore_uses_apply_order_and_keeps_profiles() {
        let (tmp, game) = fixture(false);
        std::fs::write(game.game_dir.join("archive.bin"), b"abYYefgh").unwrap();
        write_legacy_undo(&game, "z-first", 2, b"cd", None);
        write_legacy_undo(&game, "a-last", 2, b"XX", None);
        write_mod(&game, "z-first", &[("normal", 2, 2, b"XX")]);
        write_mod(&game, "a-last", &[("normal", 2, 2, b"YY")]);
        let order = vec![
            "archive:a-last".into(),
            "viper:test".into(),
            "archive:z-first".into(),
        ];
        let mut state = ArchiveState {
            applied: BTreeMap::from([
                ("archive:z-first".into(), "normal".into()),
                ("archive:a-last".into(), "normal".into()),
            ]),
            load_order: order.clone(),
            apply_order: vec!["archive:z-first".into(), "archive:a-last".into()],
            active_profile: Some("Story".into()),
            ..Default::default()
        };
        state.profiles.insert(
            "Story".into(),
            ModProfile {
                name: "Story".into(),
                ..Default::default()
            },
        );
        save_archive_state(&game.game_dir, &state).unwrap();
        let snap = inspect_game_mods(tmp.path(), &GlobalSettings::default(), &game);
        assert!(snap.dirty_archive_slugs.is_empty());
        restore_archive_backups(&game).unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefgh");
        assert_eq!(
            std::fs::read_dir(undo_root_dir(&game.game_dir))
                .unwrap()
                .count(),
            0
        );
        let restored = archive::read_state(&game.game_dir).unwrap();
        assert!(restored.applied.is_empty());
        assert_eq!(restored.load_order, order);
        assert_eq!(restored.active_profile.as_deref(), Some("Story"));
        assert!(restored.profiles.contains_key("Story"));
    }

    #[test]
    fn orphaned_undo_restores_in_sequence_even_with_empty_state() {
        let (tmp, game) = fixture(false);
        std::fs::write(game.game_dir.join("archive.bin"), b"abYYefgh").unwrap();
        write_legacy_undo(&game, "z-first", 2, b"cd", Some(1));
        write_legacy_undo(&game, "a-last", 2, b"XX", Some(2));
        let stage = game.game_dir.join(".vikit-mods/stage-old");
        std::fs::create_dir(&stage).unwrap();
        let snap = inspect_game_mods(tmp.path(), &GlobalSettings::default(), &game);
        assert_eq!(snap.dirty_archive_slugs, ["a-last", "z-first"]);
        restore_archive_backups(&game).unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefgh");
        assert!(!stage.exists());
    }

    #[test]
    fn corrupt_undo_is_refused_without_changing_archive() {
        let (_tmp, game) = fixture(false);
        std::fs::write(game.game_dir.join("archive.bin"), b"abXXefgh").unwrap();
        write_legacy_undo(&game, "example", 2, b"ZZ", None);
        assert!(restore_archive_backups(&game).is_err());
        assert_eq!(archive_bytes(&game), b"abXXefgh");
        assert!(undo_root_dir(&game.game_dir).join("example.json").exists());
    }

    #[test]
    fn restore_combines_legacy_undo_with_verified_full_backup() {
        let (_tmp, game) = fixture(true);
        let backups = backup_root_dir(&game.game_dir);
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join("stream.dat"), b"stock").unwrap();
        std::fs::write(game.game_dir.join("stream.dat"), b"patched stream").unwrap();
        std::fs::write(game.game_dir.join("archive.bin"), b"abXXefgh").unwrap();
        write_legacy_undo(&game, "example", 2, b"cd", None);
        restore_archive_backups(&game).unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefgh");
        assert_eq!(
            std::fs::read(game.game_dir.join("stream.dat")).unwrap(),
            b"stock"
        );
        assert_eq!(backup_stats(&game.game_dir).0, 0);
    }

    #[test]
    fn bad_stock_backup_is_refused_without_writing_target() {
        let (_tmp, game) = fixture(true);
        let backups = backup_root_dir(&game.game_dir);
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join("stream.dat"), b"wrong").unwrap();
        assert!(restore_archive_backups(&game).is_err());
        assert_eq!(archive_bytes(&game), b"abcdefgh");
        assert_eq!(
            std::fs::read(game.game_dir.join("stream.dat")).unwrap(),
            b"stock"
        );
    }

    #[test]
    fn non_overlapping_length_changes_stack_and_disable_independently() {
        let (tmp, game) = fixture(false);
        let settings = GlobalSettings::default();
        write_mod(&game, "insert", &[("long", 1, 0, b"123456")]);
        write_mod(&game, "last", &[("short", 6, 2, b"Y")]);
        write_mod(&game, "boundary", &[("normal", 4, 1, b"Z")]);
        let order = vec![
            "archive:last".into(),
            "viper:example".into(),
            "archive:insert".into(),
            "archive:boundary".into(),
        ];
        reorder_mods(tmp.path(), &settings, &game, order.clone()).unwrap();
        apply_archive_mod(&game, "archive:insert", "long").unwrap();
        apply_archive_mod(&game, "archive:last", "short").unwrap();
        apply_archive_mod(&game, "archive:boundary", "normal").unwrap();
        assert_eq!(archive_bytes(&game), b"a123456bcdZfY");
        save_mod_profile(tmp.path(), &settings, &game, "All").unwrap();
        let before = archive::read_state(&game.game_dir).unwrap();
        disable_archive_mod(&game, "archive:insert").unwrap();
        assert_eq!(archive_bytes(&game), b"abcdZfY");
        let state = archive::read_state(&game.game_dir).unwrap();
        assert_eq!(state.apply_order, ["archive:last", "archive:boundary"]);
        assert_eq!(state.load_order, before.load_order);
        assert_eq!(state.active_profile, before.active_profile);
        assert_eq!(state.profiles["All"].archive_variants, before.applied);
        disable_archive_mod(&game, "archive:last").unwrap();
        assert_eq!(archive_bytes(&game), b"abcdZfgh");
        disable_archive_mod(&game, "archive:boundary").unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefgh");
    }

    #[test]
    fn conflicting_ranges_are_reported_before_any_change() {
        let (tmp, game) = fixture(false);
        write_mod(&game, "conflict", &[("alt", 3, 2, b"ZZ")]);
        apply_archive_mod(&game, "archive:example", "normal").unwrap();
        let before = std::fs::read(archive_state_path(&game.game_dir)).unwrap();
        let err = apply_archive_mod(&game, "archive:conflict", "alt").unwrap_err();
        assert!(err.contains("overlap in archive.bin at byte 3"));
        let snapshot = inspect_game_mods(tmp.path(), &GlobalSettings::default(), &game);
        let conflict = &snapshot.conflicts[0];
        assert_eq!(
            (
                conflict.offset,
                conflict.length,
                conflict.variant_a.as_str()
            ),
            (3, 1, "alt")
        );
        assert_eq!(archive_bytes(&game), b"abXXefgh");
        assert_eq!(
            std::fs::read(archive_state_path(&game.game_dir)).unwrap(),
            before
        );
    }

    #[test]
    fn enabled_variant_switch_reverts_old_bytes_and_failed_switch_keeps_current() {
        let (_tmp, game) = fixture(false);
        write_mod(
            &game,
            "example",
            &[
                ("normal", 2, 2, b"XX"),
                ("new", 5, 1, b"LONG"),
                ("bad", 7, 1, b"Z"),
            ],
        );
        apply_archive_mod(&game, "archive:example", "normal").unwrap();
        apply_archive_mod(&game, "archive:example", "new").unwrap();
        assert_eq!(archive_bytes(&game), b"abcdeLONGgh");
        let before = std::fs::read(archive_state_path(&game.game_dir)).unwrap();
        std::fs::write(
            archive_root_dir(&game.game_dir).join("example/bad.bin"),
            b"?",
        )
        .unwrap();
        assert!(apply_archive_mod(&game, "archive:example", "bad").is_err());
        assert_eq!(archive_bytes(&game), b"abcdeLONGgh");
        assert_eq!(
            std::fs::read(archive_state_path(&game.game_dir)).unwrap(),
            before
        );
    }

    #[test]
    fn switch_profile_rebuilds_archive_set_and_remembers_variant_with_plugins() {
        let (tmp, game) = fixture(false);
        let settings = GlobalSettings::default();
        write_mod(
            &game,
            "example",
            &[("first", 2, 2, b"XX"), ("second", 5, 1, b"Z")],
        );
        write_mod(&game, "other", &[("normal", 6, 2, b"YY")]);
        let plugins = game.game_dir.join("shvi/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("demo.asi"), b"synthetic plugin").unwrap();
        apply_archive_mod(&game, "archive:example", "second").unwrap();
        save_mod_profile(tmp.path(), &settings, &game, "Story").unwrap();
        disable_archive_mod(&game, "archive:example").unwrap();
        toggle_mod(tmp.path(), &settings, &game, "scripthook:demo", false).unwrap();
        apply_archive_mod(&game, "archive:other", "normal").unwrap();
        save_mod_profile(tmp.path(), &settings, &game, "Other").unwrap();
        switch_mod_profile(tmp.path(), &settings, &game, "Story").unwrap();
        assert_eq!(archive_bytes(&game), b"abcdeZgh");
        assert!(plugins.join("demo.asi").is_file());
        switch_mod_profile(tmp.path(), &settings, &game, "Other").unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefYY");
        assert!(plugins.join(".disabled/demo.asi").is_file());
        let before = std::fs::read(archive_state_path(&game.game_dir)).unwrap();
        std::fs::write(
            archive_root_dir(&game.game_dir).join("example/second.bin"),
            b"?",
        )
        .unwrap();
        assert!(switch_mod_profile(tmp.path(), &settings, &game, "Story").is_err());
        assert_eq!(archive_bytes(&game), b"abcdefYY");
        assert!(plugins.join(".disabled/demo.asi").is_file());
        assert_eq!(
            std::fs::read(archive_state_path(&game.game_dir)).unwrap(),
            before
        );
    }

    #[test]
    fn removing_an_enabled_archive_keeps_other_mods_enabled() {
        let (tmp, game) = fixture(false);
        write_mod(&game, "other", &[("normal", 6, 2, b"YY")]);
        apply_archive_mod(&game, "archive:example", "normal").unwrap();
        apply_archive_mod(&game, "archive:other", "normal").unwrap();
        let snap = remove_mod(
            tmp.path(),
            &GlobalSettings::default(),
            &game,
            "archive:example",
        )
        .unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefYY");
        assert!(!archive_root_dir(&game.game_dir).join("example").exists());
        assert!(snap
            .mods
            .iter()
            .any(|m| m.id == "archive:other" && m.enabled));
    }

    fn preview_toggle(
        tmp: &tempfile::TempDir,
        game: &GameEntry,
        id: &str,
        variant: Option<&str>,
    ) -> serde_json::Value {
        let report = check_mod_preflight(
            tmp.path(),
            &GlobalSettings::default(),
            game,
            ModPreflightAction::Toggle {
                mod_id: id.into(),
                enabled: true,
                variant: variant.map(str::to_owned),
            },
        )
        .unwrap();
        serde_json::to_value(report).unwrap()
    }

    #[test]
    fn preflight_estimates_full_output_and_leaves_files_and_state_untouched() {
        let (tmp, game) = fixture(false);
        write_mod(&game, "example", &[("long", 2, 2, b"WXYZ")]);
        let report = preview_toggle(&tmp, &game, "archive:example", Some("long"));
        assert_eq!(report["disk"][0]["requiredBytes"], 10);
        assert_eq!(report["disk"][0]["copyFallbackBytes"], 36);
        assert_eq!(archive_bytes(&game), b"abcdefgh");
        assert!(!archive_state_path(&game.game_dir).exists());
        assert!(!game.game_dir.join(".vikit-mods/archive.lock").exists());

        std::fs::write(game.game_dir.join("archive.bin"), b"badbytes").unwrap();
        let incompatible = preview_toggle(&tmp, &game, "archive:example", Some("long"));
        assert!(incompatible["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["category"] == "compatibility"
                    && item["blocking"] == true
                    && item["message"]
                        .as_str()
                        .unwrap()
                        .contains("SHA-256 mismatch")
            }));
    }

    #[test]
    fn preflight_checks_exact_variant_and_archive_dependencies() {
        let (tmp, game) = fixture(false);
        write_mod(
            &game,
            "candidate",
            &[("overlap", 3, 1, b"Z"), ("separate", 6, 1, b"Z")],
        );
        let path = archive_root_dir(&game.game_dir).join("candidate/manifest.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest["requires"] = serde_json::json!(["archive:example"]);
        std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let missing = preview_toggle(&tmp, &game, "archive:candidate", Some("separate"));
        assert!(missing["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| { item["category"] == "dependencies" && item["blocking"] == true }));
        assert!(apply_archive_mod(&game, "archive:candidate", "separate").is_err());
        apply_archive_mod(&game, "archive:example", "normal").unwrap();
        let state_before = std::fs::read(archive_state_path(&game.game_dir)).unwrap();
        let overlapping = preview_toggle(&tmp, &game, "archive:candidate", Some("overlap"));
        assert_eq!(overlapping["conflicts"][0]["offset"], 3);
        let separate = preview_toggle(&tmp, &game, "archive:candidate", Some("separate"));
        assert!(separate["conflicts"].as_array().unwrap().is_empty());
        assert!(separate["issues"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["blocking"] == false));
        assert_eq!(
            std::fs::read(archive_state_path(&game.game_dir)).unwrap(),
            state_before
        );

        apply_archive_mod(&game, "archive:candidate", "separate").unwrap();
        assert!(disable_archive_mod(&game, "archive:example").is_err());
        assert_eq!(archive_bytes(&game), b"abXXefZh");
    }

    #[test]
    fn preflight_reports_missing_scripthook_core_without_enabling_plugin() {
        let (tmp, game) = fixture(false);
        let disabled = game.game_dir.join("shvi/plugins/.disabled");
        std::fs::create_dir_all(&disabled).unwrap();
        let plugin = disabled.join("demo.asi");
        std::fs::write(&plugin, b"synthetic plugin").unwrap();
        let report = preview_toggle(&tmp, &game, "scripthook:demo", None);
        assert!(report["issues"].as_array().unwrap().iter().any(|item| {
            item["category"] == "dependencies"
                && item["blocking"] == true
                && item["message"].as_str().unwrap().contains("shvi_core.dll")
        }));
        assert!(plugin.is_file());
    }

    #[test]
    fn ultrawide_ini_round_trips() {
        let opts = UltrawideOptions {
            auto_res: false,
            res_x: Some(3440),
            res_y: Some(1440),
            borderless_fullscreen: "stretch".into(),
            fov_scale: Some(1.25),
            hud_scale: Some(0.9),
            disable_fsr: true,
            ignore_gamever: false,
        };
        let ini = format_ultrawide_ini(&opts);
        let parsed = parse_ultrawide_ini(&ini);
        assert_eq!(parsed, opts);
    }

    #[test]
    fn refuses_path_traversal_in_manifest() {
        let root = Path::new("game");
        assert!(resolve_safe_child(root, "../escape.rpf").is_err());
        assert!(resolve_safe_child(root, "data/sub/archive.pack").is_ok());
    }

    #[test]
    fn archive_hunk_patch_and_restore_work_end_to_end() {
        let temp = tempfile::tempdir().unwrap();
        let tmp = temp.path();
        let game_dir = tmp.join("game");
        let mod_src = tmp.join("mod-src");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(mod_src.join("payload")).unwrap();

        let original = b"AAAA_BBBB_CCCC_DDDD";
        let expected = b"AAAA_XXXX_CCCC_DDDD";
        let archive_path = game_dir.join("archive.bin");
        std::fs::write(&archive_path, original).unwrap();
        std::fs::write(mod_src.join("payload").join("alt.bin"), b"XXXX").unwrap();

        let orig_hash = sha256_file(&archive_path).unwrap();
        let payload_hash = sha256_file(&mod_src.join("payload").join("alt.bin")).unwrap();
        let mut h = crate::sha256::Sha256::new();
        h.update(expected);
        let target_hash = h.finalize_hex();

        let manifest = serde_json::json!({
            "version": 1,
            "files": [{
                "path": "archive.bin",
                "size": original.len(),
                "sha256": orig_hash,
                "variants": {
                    "alt": {
                        "size": expected.len(),
                        "sha256": target_hash,
                        "payload": "payload/alt.bin",
                        "payloadSha256": payload_hash,
                        "hunks": [{
                            "offset": 5,
                            "remove": 4,
                            "length": 4,
                            "dataOffset": 0
                        }]
                    }
                }
            }]
        });
        std::fs::write(
            mod_src.join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let game = GameEntry::new("Test".into(), game_dir.join("title.exe"), 1);
        let settings = GlobalSettings::default();
        let snap = import_mod_folder(tmp, &settings, &game, &mod_src).unwrap();
        assert_eq!(snap.mods.len(), 1);
        assert_eq!(snap.mods[0].kind, ModKind::Archive);

        apply_archive_mod(&game, &snap.mods[0].id, "alt").unwrap();
        assert_eq!(std::fs::read(&archive_path).unwrap(), expected);

        restore_archive_backups(&game).unwrap();
        assert_eq!(std::fs::read(&archive_path).unwrap(), original);
    }
    #[test]
    fn validate_stem_rejects_windows_device_and_trailing_dot_names() {
        for stem in [
            "CON", "con", "NUL", "PRN", "AUX", "COM1", "LPT1", "name.", "name .",
        ] {
            assert!(
                validate_stem(stem).is_err(),
                "unsafe stem accepted: {stem:?}"
            );
        }
        assert!(validate_stem("ordinary-name_1").is_ok());
    }

    #[test]
    fn scripthook_toggle_rejects_traversal_instead_of_moving_outside_game() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("shvi/plugins/.disabled")).unwrap();
        std::fs::write(game_dir.join("escape.asi"), b"plugin").unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let settings = GlobalSettings::default();
        let result = toggle_mod(
            tmp.path(),
            &settings,
            &game,
            "scripthook:../../../escape",
            true,
        );
        assert!(result.is_err(), "traversing ScriptHook id was accepted");
        assert_eq!(
            std::fs::read(game_dir.join("escape.asi")).unwrap(),
            b"plugin"
        );
        assert!(!tmp.path().join("escape.asi").exists());
    }

    #[test]
    fn scripthook_remove_rejects_traversal_instead_of_deleting_outside_game() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("shvi/plugins")).unwrap();
        std::fs::write(game_dir.join("escape.asi"), b"inside").unwrap();
        std::fs::write(tmp.path().join("escape.asi"), b"outside").unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let settings = GlobalSettings::default();
        let result = remove_mod(tmp.path(), &settings, &game, "scripthook:../../../escape");
        assert!(result.is_err(), "traversing ScriptHook id was accepted");
        assert_eq!(
            std::fs::read(game_dir.join("escape.asi")).unwrap(),
            b"inside"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("escape.asi")).unwrap(),
            b"outside"
        );
    }

    #[test]
    fn archive_import_failure_leaves_no_partial_package() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let mod_src = tmp.path().join("mod-src");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(mod_src.join("payload")).unwrap();
        std::fs::write(mod_src.join("payload/one.bin"), b"one").unwrap();
        let manifest = serde_json::json!({
            "version": 1,
            "files": [
                {"path":"one.bin","size":3,"sha256":"","variants":{"normal":{"size":3,"sha256":"","payload":"payload/one.bin","payloadSha256":digest(b"one"),"hunks":[{"offset":0,"remove":3,"length":3,"dataOffset":0}]}}},
                {"path":"two.bin","size":3,"sha256":"","variants":{"normal":{"size":3,"sha256":"","payload":"payload/missing.bin","payloadSha256":digest(b"two"),"hunks":[{"offset":0,"remove":3,"length":3,"dataOffset":0}]}}}
            ]
        });
        std::fs::write(
            mod_src.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = import_mod_folder(tmp.path(), &GlobalSettings::default(), &game, &mod_src);
        assert!(result.is_err(), "missing payload should make import fail");
        assert!(
            !game_dir.join(".vikit-mods/archives/mod-src").exists(),
            "failed import left a partial package behind"
        );
    }

    #[test]
    fn archive_import_validates_payload_hashes_before_accepting_package() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let mod_src = tmp.path().join("mod-src");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(mod_src.join("payload")).unwrap();
        std::fs::write(mod_src.join("payload/one.bin"), b"actual").unwrap();
        let manifest = serde_json::json!({
            "version": 1,
            "files": [{"path":"data.bin","size":6,"sha256":"","variants":{"normal":{"size":6,"sha256":"","payload":"payload/one.bin","payloadSha256":digest(b"expected"),"hunks":[{"offset":0,"remove":6,"length":6,"dataOffset":0}]}}}]
        });
        std::fs::write(
            mod_src.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = import_mod_folder(tmp.path(), &GlobalSettings::default(), &game, &mod_src);
        assert!(
            result.is_err(),
            "wrong payload hash should make import fail"
        );
        assert!(!game_dir.join(".vikit-mods/archives/mod-src").exists());
    }

    #[test]
    fn archive_import_rejects_duplicate_and_case_colliding_payload_paths() {
        for payloads in [
            vec!["payload/one.bin", "payload/one.bin"],
            vec!["payload/one.bin", "payload/ONE.bin"],
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let game_dir = tmp.path().join("game");
            let mod_src = tmp.path().join("mod-src");
            std::fs::create_dir_all(&game_dir).unwrap();
            std::fs::create_dir_all(mod_src.join("payload")).unwrap();
            std::fs::write(mod_src.join("payload/one.bin"), b"same").unwrap();
            let payload_hash = digest(b"same");
            let files: Vec<_> = payloads.iter().enumerate().map(|(idx, payload)| serde_json::json!({
                "path": format!("data-{idx}.bin"), "size": 4, "sha256": "",
                "variants": {"normal":{"size":4,"sha256":"","payload":payload,"payloadSha256":payload_hash,"hunks":[{"offset":0,"remove":4,"length":4,"dataOffset":0}]}}
            })).collect();
            std::fs::write(
                mod_src.join("manifest.json"),
                serde_json::to_vec(&serde_json::json!({"version":1,"files":files})).unwrap(),
            )
            .unwrap();
            let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
            let result = import_mod_folder(tmp.path(), &GlobalSettings::default(), &game, &mod_src);
            assert!(
                result.is_err(),
                "colliding payload paths accepted: {payloads:?}"
            );
        }
    }

    #[test]
    fn deleting_active_profile_applies_the_replacement_profile() {
        let (tmp, game) = fixture(false);
        let target = game.game_dir.join("archive.bin");
        save_mod_profile(tmp.path(), &GlobalSettings::default(), &game, "Default").unwrap();
        apply_archive_mod(&game, "archive:example", "normal").unwrap();
        save_mod_profile(tmp.path(), &GlobalSettings::default(), &game, "Patched").unwrap();
        disable_archive_mod(&game, "archive:example").unwrap();
        save_mod_profile(tmp.path(), &GlobalSettings::default(), &game, "Stock").unwrap();
        switch_mod_profile(tmp.path(), &GlobalSettings::default(), &game, "Patched").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"abXXefgh");
        delete_mod_profile(tmp.path(), &GlobalSettings::default(), &game, "Patched").unwrap();
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"abcdefgh",
            "deleting the active profile left its patch physically applied"
        );
    }

    #[test]
    fn launch_fails_closed_when_enabled_viper_mod_has_no_patcher() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("mods")).unwrap();
        std::fs::write(game_dir.join("mods/test.dll"), b"dll").unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = prepare_launch_mods(
            tmp.path(),
            &GlobalSettings::default(),
            &game,
            &game.exe_path,
            false,
        );
        assert!(result.is_err(), "missing patcher produced a launch plan");
    }

    #[test]
    fn launch_is_blocked_by_pending_archive_transaction() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let tx_dir = game_dir.join(".vikit-mods/archive-transaction");
        std::fs::create_dir_all(&tx_dir).unwrap();
        std::fs::write(
            tx_dir.join("journal.json"),
            serde_json::to_vec(&serde_json::json!({"id":"orphaned","swaps":[],"retire":[]}))
                .unwrap(),
        )
        .unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = prepare_launch_mods(
            tmp.path(),
            &GlobalSettings::default(),
            &game,
            &game.exe_path,
            false,
        );
        assert!(
            result.is_err(),
            "pending transaction produced a launch plan"
        );
    }

    fn runtime_settings(tmp: &Path) -> GlobalSettings {
        let runtime_dir = tmp.join("runtime");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let runtime_path = runtime_dir.join("victory.exe");
        std::fs::write(&runtime_path, b"runtime").unwrap();
        GlobalSettings {
            active_runtime_id: Some("runtime-a".into()),
            runtimes: vec![crate::config::RuntimeProfile {
                id: "runtime-a".into(),
                name: "Runtime A".into(),
                path: runtime_path,
                cache_dir: None,
                env_overrides: BTreeMap::new(),
                notes: String::new(),
                added_at: 0,
            }],
            ..GlobalSettings::default()
        }
    }

    #[test]
    fn importing_proxy_does_not_immediately_deploy_beside_runtime() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let settings = runtime_settings(tmp.path());
        let mut game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        game.runtime_override = Some("runtime-a".into());
        let src = tmp.path().join("dxgi.dll");
        std::fs::write(&src, b"proxy").unwrap();
        import_mod_file(tmp.path(), &settings, &game, &src).unwrap();
        assert!(
            !settings.runtimes[0]
                .path
                .parent()
                .unwrap()
                .join("dxgi.dll")
                .exists(),
            "importing a proxy deployed it without an explicit enable"
        );
    }

    #[test]
    fn disabling_proxy_refuses_to_delete_distinct_unknown_runtime_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let settings = runtime_settings(tmp.path());
        let mut game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        game.runtime_override = Some("runtime-a".into());
        let vault = tmp.path().join("proxies/dxgi");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("dxgi.dll"), b"launcher-proxy").unwrap();
        let rt_dll = settings.runtimes[0].path.parent().unwrap().join("dxgi.dll");
        std::fs::write(&rt_dll, b"unknown-proxy").unwrap();
        let result = toggle_mod(tmp.path(), &settings, &game, "proxy:dxgi", false);
        assert!(
            result.is_err(),
            "distinct runtime-adjacent proxy was silently treated as launcher-owned"
        );
        assert_eq!(std::fs::read(&rt_dll).unwrap(), b"unknown-proxy");
    }

    struct ZipEntrySpec<'a> {
        name: &'a str,
        data: &'a [u8],
        mode: u32,
        declared_size: Option<u32>,
    }

    impl<'a> ZipEntrySpec<'a> {
        fn file(name: &'a str, data: &'a [u8]) -> Self {
            Self {
                name,
                data,
                mode: 0o100644,
                declared_size: None,
            }
        }
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in data {
            crc ^= u32::from(*byte);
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

    fn push_u16(out: &mut Vec<u8>, value: u16) {
        out.extend(value.to_le_bytes());
    }
    fn push_u32(out: &mut Vec<u8>, value: u32) {
        out.extend(value.to_le_bytes());
    }

    fn make_test_zip(entries: &[ZipEntrySpec<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for entry in entries {
            let offset = out.len() as u32;
            let crc = crc32(entry.data);
            let compressed_size = entry.data.len() as u32;
            let uncompressed_size = entry.declared_size.unwrap_or(compressed_size);
            push_u32(&mut out, 0x0403_4b50);
            push_u16(&mut out, 20);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u16(&mut out, 0);
            push_u32(&mut out, crc);
            push_u32(&mut out, compressed_size);
            push_u32(&mut out, uncompressed_size);
            push_u16(&mut out, entry.name.len() as u16);
            push_u16(&mut out, 0);
            out.extend(entry.name.as_bytes());
            out.extend(entry.data);

            push_u32(&mut central, 0x0201_4b50);
            push_u16(&mut central, 20);
            push_u16(&mut central, 20);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u32(&mut central, crc);
            push_u32(&mut central, compressed_size);
            push_u32(&mut central, uncompressed_size);
            push_u16(&mut central, entry.name.len() as u16);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u16(&mut central, 0);
            push_u32(&mut central, entry.mode << 16);
            push_u32(&mut central, offset);
            central.extend(entry.name.as_bytes());
        }
        let central_offset = out.len() as u32;
        out.extend(&central);
        push_u32(&mut out, 0x0605_4b50);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, entries.len() as u16);
        push_u16(&mut out, entries.len() as u16);
        push_u32(&mut out, central.len() as u32);
        push_u32(&mut out, central_offset);
        push_u16(&mut out, 0);
        out
    }

    fn zip_error(tmp: &Path, game: &GameEntry, zip: &Path) -> String {
        match import_mod_zip(tmp, &GlobalSettings::default(), game, zip) {
            Ok(_) => panic!("malicious zip was accepted"),
            Err(error) => error,
        }
    }

    #[test]
    fn zip_import_rejects_traversal_and_absolute_paths_before_extraction() {
        for bad_name in ["../evil.dll", "/evil.dll", "C:/evil.dll"] {
            let tmp = tempfile::tempdir().unwrap();
            let game_dir = tmp.path().join("game");
            std::fs::create_dir_all(&game_dir).unwrap();
            let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
            let bytes = make_test_zip(&[ZipEntrySpec::file(bad_name, b"bad")]);
            let zip = tmp.path().join("bad.zip");
            std::fs::write(&zip, bytes).unwrap();
            let error = zip_error(tmp.path(), &game, &zip);
            assert!(
                error.contains("unsafe zip path"),
                "unexpected error for {bad_name}: {error}"
            );
            assert!(!tmp.path().join("evil.dll").exists());
        }
    }

    #[test]
    fn zip_import_rejects_duplicate_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let bytes = make_test_zip(&[
            ZipEntrySpec::file("test.dll", b"one"),
            ZipEntrySpec::file("test.dll", b"two"),
        ]);
        let zip = tmp.path().join("duplicate.zip");
        std::fs::write(&zip, bytes).unwrap();
        let error = zip_error(tmp.path(), &game, &zip);
        assert!(
            error.contains("duplicate zip entry"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn zip_import_rejects_case_only_collisions() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let bytes = make_test_zip(&[
            ZipEntrySpec::file("Test.dll", b"one"),
            ZipEntrySpec::file("test.dll", b"two"),
        ]);
        let zip = tmp.path().join("case.zip");
        std::fs::write(&zip, bytes).unwrap();
        let error = zip_error(tmp.path(), &game, &zip);
        assert!(
            error.contains("case-only collision"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn zip_import_rejects_too_many_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let owned: Vec<(String, Vec<u8>)> = (0..513)
            .map(|idx| (format!("mod-{idx}.dll"), b"x".to_vec()))
            .collect();
        let specs: Vec<_> = owned
            .iter()
            .map(|(name, data)| ZipEntrySpec::file(name, data))
            .collect();
        let bytes = make_test_zip(&specs);
        let zip = tmp.path().join("many.zip");
        std::fs::write(&zip, bytes).unwrap();
        let error = zip_error(tmp.path(), &game, &zip);
        assert!(
            error.contains("too many entries"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn zip_import_rejects_oversized_declared_output_before_extraction() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let mut spec = ZipEntrySpec::file("big.dll", b"tiny");
        spec.declared_size = Some((512 * 1024 * 1024) + 1);
        let bytes = make_test_zip(&[spec]);
        let zip = tmp.path().join("oversized.zip");
        std::fs::write(&zip, bytes).unwrap();
        let error = zip_error(tmp.path(), &game, &zip);
        assert!(error.contains("too large"), "unexpected error: {error}");
    }

    #[test]
    fn zip_import_rejects_symlink_entries_before_extraction() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let link = ZipEntrySpec {
            name: "link",
            data: b"target",
            mode: 0o120777,
            declared_size: None,
        };
        let bytes = make_test_zip(&[link, ZipEntrySpec::file("link/evil.dll", b"bad")]);
        let zip = tmp.path().join("links.zip");
        std::fs::write(&zip, bytes).unwrap();
        let error = zip_error(tmp.path(), &game, &zip);
        assert!(
            error.contains("links are not allowed"),
            "unexpected error: {error}"
        );
    }

    fn write_single_payload_manifest(mod_src: &Path, target: &str) {
        std::fs::create_dir_all(mod_src.join("payload")).unwrap();
        std::fs::write(mod_src.join("payload/one.bin"), b"one").unwrap();
        let manifest = serde_json::json!({
            "version": 1,
            "files": [{"path":target,"size":3,"sha256":"","variants":{"normal":{"size":3,"sha256":"","payload":"payload/one.bin","payloadSha256":digest(b"one"),"hunks":[{"offset":0,"remove":3,"length":3,"dataOffset":0}]}}}]
        });
        std::fs::write(
            mod_src.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn archive_import_rejects_reserved_and_trailing_dot_target_names() {
        for target in ["CON.dat", "nul.dat", "bad."] {
            let tmp = tempfile::tempdir().unwrap();
            let game_dir = tmp.path().join("game");
            let mod_src = tmp.path().join("mod-src");
            std::fs::create_dir_all(&game_dir).unwrap();
            std::fs::create_dir_all(&mod_src).unwrap();
            write_single_payload_manifest(&mod_src, target);
            let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
            let result = import_mod_folder(tmp.path(), &GlobalSettings::default(), &game, &mod_src);
            assert!(result.is_err(), "unsafe target accepted: {target}");
        }
    }

    #[test]
    fn archive_import_rejects_payload_directory_links() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let mod_src = tmp.path().join("mod-src");
        let outside = tmp.path().join("outside-payload");
        std::fs::create_dir_all(&game_dir).unwrap();
        std::fs::create_dir_all(&mod_src).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("one.bin"), b"one").unwrap();
        let link = mod_src.join("payload");
        #[cfg(windows)]
        {
            let status = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .status()
                .unwrap();
            if !status.success() {
                return;
            }
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let manifest = serde_json::json!({
            "version": 1,
            "files": [{"path":"data.bin","size":3,"sha256":"","variants":{"normal":{"size":3,"sha256":"","payload":"payload/one.bin","payloadSha256":digest(b"one"),"hunks":[{"offset":0,"remove":3,"length":3,"dataOffset":0}]}}}]
        });
        std::fs::write(
            mod_src.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = import_mod_folder(tmp.path(), &GlobalSettings::default(), &game, &mod_src);
        let error = match result {
            Ok(_) => panic!("payload directory link was accepted"),
            Err(error) => error,
        };
        assert!(error.contains("link"), "unexpected error: {error}");
    }

    #[test]
    fn current_backup_restore_does_not_depend_on_mod_package() {
        let (_tmp, game) = fixture(false);
        apply_archive_mod(&game, "archive:example", "normal").unwrap();
        assert_eq!(archive_bytes(&game), b"abXXefgh");
        std::fs::remove_dir_all(archive_root_dir(&game.game_dir).join("example")).unwrap();
        restore_archive_backups(&game).unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefgh");
    }

    #[test]
    fn legacy_undo_restore_does_not_depend_on_mod_package() {
        let (_tmp, game) = fixture(false);
        std::fs::write(game.game_dir.join("archive.bin"), b"abXXefgh").unwrap();
        write_legacy_undo(&game, "example", 2, b"cd", None);
        write_mod(&game, "example", &[("normal", 2, 2, b"XX")]);
        std::fs::remove_dir_all(archive_root_dir(&game.game_dir).join("example")).unwrap();
        restore_archive_backups(&game).unwrap();
        assert_eq!(archive_bytes(&game), b"abcdefgh");
    }

    fn ts_interface_fields(types: &str, name: &str) -> std::collections::BTreeSet<String> {
        let marker = format!("export interface {name} {{");
        let start = types
            .find(&marker)
            .unwrap_or_else(|| panic!("missing TypeScript interface {name}"));
        let mut depth = 1usize;
        let mut fields = std::collections::BTreeSet::new();
        for line in types[start + marker.len()..].lines() {
            let trimmed = line.trim();
            if depth == 1 {
                if trimmed.starts_with('}') {
                    break;
                }
                if let Some((field, _)) = trimmed.split_once(':') {
                    if !field.is_empty()
                        && field
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '?')
                    {
                        fields.insert(field.trim_end_matches('?').to_string());
                    }
                }
            }
            depth =
                (depth + trimmed.matches('{').count()).saturating_sub(trimmed.matches('}').count());
        }
        fields
    }

    fn serde_object_keys<T: Serialize>(value: &T) -> std::collections::BTreeSet<String> {
        serde_json::to_value(value)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }

    fn assert_frontend_type_keys<T: Serialize>(types: &str, name: &str, value: &T) {
        assert_eq!(
            ts_interface_fields(types, name),
            serde_object_keys(value),
            "TypeScript interface {name} does not match Rust serialization"
        );
    }

    fn ts_string_union(types: &str, name: &str) -> std::collections::BTreeSet<String> {
        let marker = format!("export type {name} =");
        let start = types
            .find(&marker)
            .unwrap_or_else(|| panic!("missing TypeScript type {name}"));
        let tail = &types[start..];
        let end = tail
            .find(';')
            .expect("TypeScript type alias must end with semicolon");
        let body = &tail[..end];
        body.split('\'')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn frontend_types_match_backend_serialized_shapes() {
        let types = include_str!("../../src/types.ts");
        let path = PathBuf::from("example.bin");
        let entry = ModEntry {
            id: "archive:example".into(),
            kind: ModKind::Archive,
            name: "Example".into(),
            file_name: "manifest.json".into(),
            path: path.clone(),
            enabled: true,
            size_bytes: 1,
            has_config: false,
            has_custom_ui: false,
            variants: vec!["normal".into()],
            active_variant: Some("normal".into()),
            target_files: vec!["archive.bin".into()],
            v1_settings: Vec::new(),
            description: None,
        };
        let conflict = ArchiveConflict {
            file: "archive.bin".into(),
            mod_a: "a".into(),
            mod_b: "b".into(),
            variant_a: "normal".into(),
            variant_b: "normal".into(),
            offset: 0,
            length: 1,
        };
        let viper = ViperStatus {
            patcher_path: None,
            patched_exe_path: path.clone(),
            patched_exe_exists: false,
            needs_repatch: false,
        };
        let scripthook = ScriptHookStatus {
            core_present: false,
            core_path: path.clone(),
            native_tables: Vec::new(),
            runtime_supported: false,
        };
        let ultrawide = UltrawideOptions::default();
        let snapshot = GameModsSnapshot {
            game_id: "game".into(),
            runtime_name: "runtime".into(),
            runtime_path: None,
            runtime_supports_load_dlls: false,
            mods: vec![],
            viper,
            scripthook,
            ultrawide: Some(ultrawide.clone()),
            conflicts: vec![],
            backup_count: 0,
            backup_bytes: 0,
            dirty_archive_slugs: vec![],
            stale_stage_count: 0,
            has_untracked_archive_patches: false,
            active_profile: "Default".into(),
            profiles: vec![],
        };
        assert_frontend_type_keys(types, "ModEntry", &entry);
        assert_frontend_type_keys(types, "ArchiveConflict", &conflict);
        assert_frontend_type_keys(
            types,
            "ViperStatus",
            &ViperStatus {
                patcher_path: None,
                patched_exe_path: path.clone(),
                patched_exe_exists: false,
                needs_repatch: false,
            },
        );
        assert_frontend_type_keys(
            types,
            "ScriptHookStatus",
            &ScriptHookStatus {
                core_present: false,
                core_path: path,
                native_tables: Vec::new(),
                runtime_supported: false,
            },
        );
        assert_frontend_type_keys(types, "UltrawideOptions", &ultrawide);
        assert_frontend_type_keys(types, "GameModsSnapshot", &snapshot);
        assert_frontend_type_keys(types, "ModPreflight", &ModPreflight::default());

        let mod_kinds: std::collections::BTreeSet<String> = [
            ModKind::Viper,
            ModKind::ScriptHook,
            ModKind::Proxy,
            ModKind::Archive,
            ModKind::V1,
        ]
        .into_iter()
        .map(|kind| {
            serde_json::to_value(kind)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
        assert_eq!(ts_string_union(types, "ModKind"), mod_kinds);
        let categories: std::collections::BTreeSet<String> = [
            preflight::Category::Compatibility,
            preflight::Category::Dependencies,
            preflight::Category::DiskSpace,
        ]
        .into_iter()
        .map(|category| {
            serde_json::to_value(category)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
        assert_eq!(ts_string_union(types, "ModPreflightCategory"), categories);
    }

    #[cfg(windows)]
    #[test]
    fn failed_multi_file_import_rolls_back_earlier_files() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let source_dir = tmp.path().join("source");
        std::fs::create_dir_all(game_dir.join("mods")).unwrap();
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(source_dir.join("sample.dll"), b"new dll").unwrap();
        std::fs::write(source_dir.join("sample.toml"), b"new config").unwrap();
        std::fs::write(game_dir.join("mods/sample.toml"), b"old config").unwrap();
        let _locked_sidecar = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(game_dir.join("mods/sample.toml"))
            .unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = import_mod_file(
            tmp.path(),
            &GlobalSettings::default(),
            &game,
            &source_dir.join("sample.dll"),
        );
        assert!(
            result.is_err(),
            "locked sidecar should make the import fail"
        );
        assert!(
            !game_dir.join("mods/sample.dll").exists(),
            "first imported file was not rolled back"
        );
        assert_eq!(
            std::fs::read(game_dir.join("mods/sample.toml")).unwrap(),
            b"old config"
        );
    }

    #[cfg(windows)]
    #[test]
    fn failed_multi_file_remove_rolls_back_earlier_files() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("mods")).unwrap();
        std::fs::write(game_dir.join("mods/sample.dll"), b"dll").unwrap();
        std::fs::write(game_dir.join("mods/sample.ui.html"), b"html").unwrap();
        let _locked_ui = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(game_dir.join("mods/sample.ui.html"))
            .unwrap();
        let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
        let result = remove_mod(
            tmp.path(),
            &GlobalSettings::default(),
            &game,
            "viper:sample",
        );
        assert!(result.is_err(), "locked UI file should make removal fail");
        assert_eq!(
            std::fs::read(game_dir.join("mods/sample.dll")).unwrap(),
            b"dll",
            "first removed file was not rolled back"
        );
    }

    #[test]
    fn interrupted_viper_move_recovers_through_startup_path() {
        for committed in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let game_dir = tmp.path().join("game");
            std::fs::create_dir_all(game_dir.join("mods/.disabled")).unwrap();
            std::fs::write(game_dir.join("mods/.disabled/sample.dll"), b"dll").unwrap();
            std::fs::write(game_dir.join("game.exe"), b"exe").unwrap();
            let game = GameEntry::new("Test".into(), game_dir.join("game.exe"), 1);
            let (mut state, mut tx) = start_game_transaction(&game).unwrap();
            stage_plugin_toggle(&mut tx, &game, "viper:sample", true).unwrap();
            tx.publish().unwrap();
            replace_file(&tx.test_new_path(0), &game_dir.join("mods/sample.dll")).unwrap();
            std::fs::remove_file(game_dir.join("mods/.disabled/sample.dll")).unwrap();
            if committed {
                state.transaction_id = Some(tx.test_journal_id());
                save_archive_state(&game_dir, &state).unwrap();
            }
            drop(tx);
            assert!(recover_interrupted_mod_operations(&game).unwrap());
            assert_eq!(
                game_dir.join("mods/sample.dll").is_file(),
                committed,
                "committed move should finish; uncommitted move should roll back"
            );
            assert_eq!(
                game_dir.join("mods/.disabled/sample.dll").is_file(),
                !committed
            );
            assert!(!archive::pending(&game_dir));
        }
    }

    fn synthetic_pe_with_export(name: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x600];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        let coff = 0x84;
        bytes[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
        bytes[coff + 16..coff + 18].copy_from_slice(&0xf0u16.to_le_bytes());
        let optional = coff + 20;
        bytes[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        bytes[optional + 112..optional + 116].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[optional + 116..optional + 120].copy_from_slice(&0x40u32.to_le_bytes());
        let section = optional + 0xf0;
        bytes[section..section + 6].copy_from_slice(b".edata");
        bytes[section + 8..section + 12].copy_from_slice(&0x100u32.to_le_bytes());
        bytes[section + 12..section + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[section + 16..section + 20].copy_from_slice(&0x200u32.to_le_bytes());
        bytes[section + 20..section + 24].copy_from_slice(&0x400u32.to_le_bytes());
        bytes[0x418..0x41c].copy_from_slice(&1u32.to_le_bytes());
        bytes[0x420..0x424].copy_from_slice(&0x1040u32.to_le_bytes());
        bytes[0x440..0x444].copy_from_slice(&0x1050u32.to_le_bytes());
        bytes[0x450..0x450 + name.len()].copy_from_slice(name);
        bytes
    }

    #[test]
    fn pe_export_names_reads_export_table() {
        let bytes = synthetic_pe_with_export(b"larp_on_title_mapped\0");
        let exports = pe_export_names(&bytes);
        assert!(exports.iter().any(|n| n == b"larp_on_title_mapped"));
        assert!(!exports.iter().any(|n| n == b"victory_on_title_mapped"));
    }

    #[test]
    fn viper_identity_env_composes_with_v1_plan() {
        let plan = LaunchModPlan {
            exe_path: PathBuf::from("title.viper"),
            base_exe_path: PathBuf::from("title.exe"),
            base_image_name: "title.exe".into(),
            base_blake3: Some("a".repeat(64)),
            patched_blake3: Some("b".repeat(64)),
            viper_patched: true,
            load_dlls: Vec::new(),
            notes: Vec::new(),
            warnings: Vec::new(),
            env: vec![("LARP_MOD_PLAN".into(), "plan.txt".into())],
        };
        let env = viper_identity_env(&plan);
        assert!(env
            .iter()
            .any(|(k, v)| k == "LARP_TITLE_SOURCE_EXE" && v.ends_with("title.exe")));
        assert!(env
            .iter()
            .any(|(k, v)| k == "LARP_TITLE_BASE_BLAKE3" && v.len() == 64));
        assert!(env
            .iter()
            .any(|(k, v)| k == "LARP_TITLE_RUNTIME_PATCHED" && v == "viper"));
        assert!(plan.env.iter().any(|(k, _)| k == "LARP_MOD_PLAN"));
        assert_eq!(plan.base_image_name, "title.exe");
        assert_eq!(plan.patched_blake3.as_deref().unwrap().len(), 64);
    }

    #[test]
    fn viper_command_uses_binary_specific_argv() {
        let game = Path::new(r"C:\game	itle.exe");
        let out = Path::new(r"C:\game	itle.viper");
        let combined = viper_command(Path::new("viper.exe"), game, out);
        let args: Vec<_> = combined.get_args().collect();
        assert_eq!(args, [std::ffi::OsStr::new("patch"), game.as_os_str()]);
        let standalone = viper_command(Path::new("viper-patch.exe"), game, out);
        let args: Vec<_> = standalone.get_args().collect();
        assert_eq!(
            args,
            [
                game.as_os_str(),
                std::ffi::OsStr::new("-o"),
                out.as_os_str()
            ]
        );
    }
}
