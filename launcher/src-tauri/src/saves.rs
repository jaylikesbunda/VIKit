use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::util::now_ts;

pub const ARCHIVE_EXTENSION: &str = "viksaves";
const HEADER_FILE: &str = "vikit-save.json";
const FORMAT_VERSION: u32 = 1;
const MANIFEST: &str = "manifest";
const READABLE: usize = 100;
const MAX_HEADER_BYTES: u64 = 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BLOBS: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveContainerSelector {
    pub user_id: String,
    pub service_config_id: String,
    pub container_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveContainerInfo {
    pub user_id: String,
    pub service_config_id: String,
    pub container_name: String,
    pub display_name: String,
    pub version: u64,
    pub size_bytes: u64,
    pub modified_at: Option<u64>,
    pub blob_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveBackupInfo {
    pub path: String,
    pub created_at: u64,
    pub size_bytes: u64,
    pub valid: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveOverview {
    pub title_id: String,
    pub data_dir: String,
    pub title_dir: String,
    pub backup_dir: String,
    pub containers: Vec<SaveContainerInfo>,
    pub total_size_bytes: u64,
    pub backup_count: usize,
    pub backup_bytes: u64,
    pub backups: Vec<SaveBackupInfo>,
    pub last_backup_at: Option<u64>,
    #[serde(default)]
    pub running: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveWriteResult {
    pub path: String,
    pub bytes: u64,
    pub containers: usize,
    pub storage_files: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportContainerSummary {
    pub user_id: String,
    pub service_config_id: String,
    pub container_name: String,
    pub display_name: String,
    pub version: u64,
    pub blob_count: usize,
    pub size_bytes: u64,
    pub conflict: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInspection {
    pub path: String,
    pub kind: String,
    pub title_id: String,
    pub created_at: u64,
    pub launcher_version: String,
    pub title_exe_blake3: Option<String>,
    pub containers: Vec<ImportContainerSummary>,
    pub container_count: usize,
    pub conflict_count: usize,
    pub total_bytes: u64,
    pub includes_storage: bool,
    pub includes_settings: bool,
    pub storage_file_count: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictChoice {
    Replace,
    KeepBoth,
    Skip,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported_containers: usize,
    pub skipped_containers: usize,
    pub renamed_containers: usize,
    pub bytes_written: u64,
    pub backup_path: Option<String>,
    pub copied_storage: bool,
    pub copied_settings: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSaveLocation {
    pub source: String,
    pub root: String,
    pub path: String,
    pub current: bool,
    pub container_count: usize,
    pub total_size_bytes: u64,
    pub newest_modified_at: Option<u64>,
    pub storage_bytes: u64,
    pub has_settings: bool,
}

#[derive(Clone, Debug)]
struct ScannedContainer {
    info: SaveContainerInfo,
    container_dir: PathBuf,
    version_dir: PathBuf,
    blob_names: Vec<String>,
    blob_sizes: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveBlobMeta {
    name: String,
    size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveContainerMeta {
    user_id: String,
    service_config_id: String,
    container_name: String,
    display_name: String,
    version: u64,
    blobs: Vec<ArchiveBlobMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveStorageMeta {
    path: String,
    size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveHeader {
    format_version: u32,
    kind: String,
    title_id: String,
    #[serde(default)]
    title_exe_blake3: Option<String>,
    created_at: u64,
    launcher_version: String,
    containers: Vec<ArchiveContainerMeta>,
    #[serde(default)]
    includes_storage: bool,
    #[serde(default)]
    includes_settings: bool,
    #[serde(default)]
    storage_files: Vec<ArchiveStorageMeta>,
}

pub fn ensure_not_running(running: bool) -> Result<(), String> {
    if running {
        Err("the game is running; close it before changing its saves".into())
    } else {
        Ok(())
    }
}

pub fn title_dir(data_root: &Path, title_id: u32) -> PathBuf {
    data_root.join(format!("{title_id:08X}"))
}

pub fn backup_dir(data_root: &Path, title_id: u32) -> PathBuf {
    title_dir(data_root, title_id).join("save-backups")
}

fn saves_dir(title_dir: &Path) -> PathBuf {
    title_dir.join("saves")
}

fn system_time_secs(time: std::io::Result<std::time::SystemTime>) -> Option<u64> {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

fn precise_stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_else(|_| now_ts() as u128)
}

fn file_name(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode_file_name(file: &str) -> Option<String> {
    if file.contains('.') {
        return None;
    }
    let mut out = Vec::new();
    let mut bytes = file.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

fn container_dir_name(name: &str) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    let mut readable = file_name(name);
    readable.truncate(READABLE);
    format!("{readable}~{hash:016x}")
}

fn valid_container_name(name: &str) -> bool {
    let (path, file) = name.rsplit_once('/').unwrap_or(("", name));
    name.len() <= 256
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'/')
        && !file.is_empty()
        && !file.ends_with('.')
        && !file.contains("..")
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn manifest_bytes(name: &str, display: &str, blobs: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in [name, display]
        .into_iter()
        .chain(blobs.iter().map(String::as_str))
    {
        out.extend_from_slice(&(s.len() as u32).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn parse_manifest(bytes: &[u8]) -> Option<(String, String, Vec<String>)> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = u32::from_le_bytes(*len) as usize;
        out.push(String::from_utf8(tail.get(..len)?.to_vec()).ok()?);
        rest = &tail[len..];
    }
    if out.len() < 2 {
        return None;
    }
    let blobs = out.split_off(2);
    let [name, display] = <[String; 2]>::try_from(out).ok()?;
    Some((name, display, blobs))
}

fn version_number(name: &str) -> Option<u64> {
    let digits = name.strip_prefix('v')?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

type ScannedVersion = (
    u64,
    PathBuf,
    String,
    String,
    Vec<String>,
    Vec<u64>,
    u64,
    Option<u64>,
);

fn scan_version(container_dir: &Path) -> Option<ScannedVersion> {
    let mut versions = Vec::new();
    for entry in std::fs::read_dir(container_dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".new") || !entry.file_type().ok()?.is_dir() {
            continue;
        }
        if let Some(number) = version_number(&name) {
            versions.push((number, entry.path()));
        }
    }
    versions.sort_by_key(|(number, _)| std::cmp::Reverse(*number));
    for (number, dir) in versions {
        let Ok(manifest) = std::fs::read(dir.join(MANIFEST)) else {
            continue;
        };
        let Some((name, display, blobs)) = parse_manifest(&manifest) else {
            continue;
        };
        if blobs.len() > MAX_ARCHIVE_BLOBS {
            continue;
        }
        let mut sizes = Vec::new();
        let mut complete = true;
        let mut total = 0u64;
        let mut modified = system_time_secs(std::fs::metadata(&dir).and_then(|m| m.modified()));
        for i in 0..blobs.len() {
            let path = dir.join(i.to_string());
            let Ok(meta) = std::fs::metadata(&path) else {
                complete = false;
                break;
            };
            if !meta.is_file() {
                complete = false;
                break;
            }
            sizes.push(meta.len());
            total = total.saturating_add(meta.len());
            if let Some(at) = system_time_secs(meta.modified()) {
                modified = Some(modified.map_or(at, |old| old.max(at)));
            }
        }
        if complete {
            return Some((number, dir, name, display, blobs, sizes, total, modified));
        }
    }
    None
}

fn scan_containers(title_dir: &Path) -> Vec<ScannedContainer> {
    let saves = saves_dir(title_dir);
    let mut out = Vec::new();
    let Ok(users) = std::fs::read_dir(&saves) else {
        return out;
    };
    for user in users.flatten() {
        let Ok(user_type) = user.file_type() else {
            continue;
        };
        if !user_type.is_dir() {
            continue;
        }
        let user_id = user.file_name().to_string_lossy().into_owned();
        let Ok(configs) = std::fs::read_dir(user.path()) else {
            continue;
        };
        for config in configs.flatten() {
            let Ok(config_type) = config.file_type() else {
                continue;
            };
            if !config_type.is_dir() {
                continue;
            }
            let config_file = config.file_name().to_string_lossy().into_owned();
            let config_id = decode_file_name(&config_file).unwrap_or(config_file);
            let Ok(entries) = std::fs::read_dir(config.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let folder = entry.file_name().to_string_lossy().into_owned();
                if !kind.is_dir() || folder.ends_with(".gone") || !folder.contains('~') {
                    continue;
                }
                let path = entry.path();
                let Some((
                    version,
                    version_dir,
                    name,
                    display,
                    blob_names,
                    blob_sizes,
                    size,
                    modified,
                )) = scan_version(&path)
                else {
                    continue;
                };
                if !folder.eq_ignore_ascii_case(&container_dir_name(&name)) {
                    continue;
                }
                out.push(ScannedContainer {
                    info: SaveContainerInfo {
                        user_id: user_id.clone(),
                        service_config_id: config_id.clone(),
                        container_name: name,
                        display_name: display,
                        version,
                        size_bytes: size,
                        modified_at: modified,
                        blob_count: blob_names.len(),
                    },
                    container_dir: path,
                    version_dir,
                    blob_names,
                    blob_sizes,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        (
            &a.info.user_id,
            &a.info.service_config_id,
            &a.info.container_name,
        )
            .cmp(&(
                &b.info.user_id,
                &b.info.service_config_id,
                &b.info.container_name,
            ))
    });
    out
}

fn dir_size(path: &Path) -> u64 {
    if !path.is_dir() {
        return 0;
    }
    WalkDir::new(path)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

fn file_count(path: &Path) -> usize {
    if !path.is_dir() {
        return 0;
    }
    WalkDir::new(path)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .count()
}

fn backup_stats(dir: &Path) -> (usize, u64, Option<u64>) {
    let mut count = 0;
    let mut bytes = 0u64;
    let mut newest = None;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(ARCHIVE_EXTENSION)
                || !path.is_file()
            {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                count += 1;
                bytes = bytes.saturating_add(meta.len());
                if let Some(at) = system_time_secs(meta.modified()) {
                    newest = Some(newest.map_or(at, |old: u64| old.max(at)));
                }
            }
        }
    }
    (count, bytes, newest)
}

fn list_backups(dir: &Path, title_id: u32) -> Vec<SaveBackupInfo> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some(ARCHIVE_EXTENSION)
                || !path.is_file()
            {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            let created_at = system_time_secs(meta.modified()).unwrap_or(0);
            out.push(SaveBackupInfo {
                path: path.to_string_lossy().into_owned(),
                created_at,
                size_bytes: meta.len(),
                valid: validate_archive(&path, title_id).is_ok(),
            });
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    out
}

pub fn scan_overview(data_root: &Path, title_id: u32) -> SaveOverview {
    let title = title_dir(data_root, title_id);
    let containers: Vec<_> = scan_containers(&title)
        .into_iter()
        .map(|c| c.info)
        .collect();
    let backup = backup_dir(data_root, title_id);
    let (backup_count, backup_bytes, last_backup_at) = backup_stats(&backup);
    SaveOverview {
        title_id: format!("{title_id:08X}"),
        data_dir: data_root.to_string_lossy().into_owned(),
        title_dir: title.to_string_lossy().into_owned(),
        backup_dir: backup.to_string_lossy().into_owned(),
        total_size_bytes: containers.iter().map(|c| c.size_bytes).sum(),
        containers,
        backup_count,
        backup_bytes,
        backups: list_backups(&backup, title_id),
        last_backup_at,
        running: false,
    }
}

fn find_file_ci(dir: &Path, target: &str) -> Option<PathBuf> {
    let direct = dir.join(target);
    if direct.is_file() {
        return Some(direct);
    }
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        if entry.path().is_file()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(target))
        {
            return Some(entry.path());
        }
    }
    None
}

fn parse_title_id(xml: &str) -> Option<u32> {
    let lower = xml.to_ascii_lowercase();
    let open = lower.find("<titleid")?;
    let start = lower[open..].find('>').map(|n| open + n + 1)?;
    let end = lower[start..].find("</titleid").map(|n| start + n)?;
    u32::from_str_radix(xml[start..end].trim(), 16).ok()
}

pub fn title_id_for_exe(exe_path: &Path) -> Option<u32> {
    let mut dir = exe_path.parent();
    for _ in 0..4 {
        let current = dir?;
        if let Some(manifest) = find_file_ci(current, "MicrosoftGame.config") {
            if let Ok(text) = std::fs::read_to_string(manifest) {
                if let Some(id) = parse_title_id(&text) {
                    return Some(id);
                }
            }
        }
        dir = current.parent();
    }
    None
}

fn selector_matches(container: &ScannedContainer, selector: &SaveContainerSelector) -> bool {
    container.info.user_id == selector.user_id
        && container.info.service_config_id == selector.service_config_id
        && container.info.container_name == selector.container_name
}

fn key_of(user: &str, config: &str, name: &str) -> String {
    format!("{user}\u{1f}{config}\u{1f}{name}")
}

fn scanned_key(container: &ScannedContainer) -> String {
    key_of(
        &container.info.user_id,
        &container.info.service_config_id,
        &container.info.container_name,
    )
}

fn safe_relative_component(part: &str) -> bool {
    if part.is_empty()
        || part == "."
        || part == ".."
        || part.ends_with(['.', ' '])
        || part.contains(['\\', '/', ':', '\0'])
    {
        return false;
    }
    let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
    !matches!(
        stem.as_str(),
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

fn slash_path(path: &Path) -> Result<String, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        let std::path::Component::Normal(part) = component else {
            return Err("archive paths may not contain parent or drive components".into());
        };
        let text = part
            .to_str()
            .ok_or_else(|| "a storage file name is not valid Unicode".to_string())?;
        if !safe_relative_component(text) {
            return Err(format!("storage file name '{text}' is not safe on Windows"));
        }
        parts.push(text);
    }
    if parts.is_empty() {
        return Err("empty archive path".into());
    }
    Ok(parts.join("/"))
}

fn safe_archive_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(safe_relative_component)
}

fn exe_blake3(path: Option<&Path>) -> Option<String> {
    let path = path?;
    let mut file = File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    io::copy(&mut file, &mut hasher).ok()?;
    Some(hasher.finalize().to_hex().to_string())
}

fn temp_output(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("save-archive");
    path.with_file_name(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        precise_stamp()
    ))
}

fn move_temp_into_place(temp: &Path, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    match std::fs::rename(temp, dest) {
        Ok(()) => Ok(()),
        Err(_) if dest.exists() => {
            recycle_path(dest)?;
            std::fs::rename(temp, dest).map_err(|e| format!("moving archive into place: {e}"))
        }
        Err(e) => Err(format!("moving archive into place: {e}")),
    }
}

// Sharing archives keep the runtime's fixed offline user id because the save
// layout needs it; it is not a machine or account name. Export commands pass
// `include_title_data = false`, so settings.ini and local storage never leave
// the machine in a shared container archive. Full backups are local-only and
// may include them. Archive paths are container indices, never host paths.
pub fn create_archive(
    data_root: &Path,
    title_id: u32,
    exe_path: Option<&Path>,
    dest: &Path,
    selectors: Option<&[SaveContainerSelector]>,
    include_title_data: bool,
    kind: &str,
) -> Result<ArchiveWriteResult, String> {
    if !matches!(kind, "full" | "containers" | "container") {
        return Err("archive kind must be full, containers or container".into());
    }
    let title = title_dir(data_root, title_id);
    let scanned = scan_containers(&title);
    let chosen = if let Some(selectors) = selectors {
        let mut chosen = Vec::new();
        let mut missing = Vec::new();
        for selector in selectors {
            if let Some(container) = scanned.iter().find(|c| selector_matches(c, selector)) {
                chosen.push(container.clone());
            } else {
                missing.push(selector.container_name.clone());
            }
        }
        if !missing.is_empty() {
            return Err(format!("container not found: {}", missing.join(", ")));
        }
        chosen
    } else {
        scanned
    };
    if kind == "container" && chosen.len() != 1 {
        return Err("a shared container archive needs exactly one container".into());
    }
    let mut container_meta = Vec::new();
    for container in &chosen {
        container_meta.push(ArchiveContainerMeta {
            user_id: container.info.user_id.clone(),
            service_config_id: container.info.service_config_id.clone(),
            container_name: container.info.container_name.clone(),
            display_name: container.info.display_name.clone(),
            version: container.info.version,
            blobs: container
                .blob_names
                .iter()
                .cloned()
                .zip(container.blob_sizes.iter().copied())
                .map(|(name, size)| ArchiveBlobMeta { name, size })
                .collect(),
        });
    }

    let mut storage_meta = Vec::new();
    let storage = title.join("storage");
    let include_storage = include_title_data && storage.is_dir();
    if include_storage {
        for entry in WalkDir::new(&storage)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
        {
            let rel = entry
                .path()
                .strip_prefix(&storage)
                .map_err(|e| e.to_string())?;
            storage_meta.push(ArchiveStorageMeta {
                path: slash_path(rel)?,
                size: entry.metadata().map_err(|e| e.to_string())?.len(),
            });
        }
        storage_meta.sort_by(|a, b| a.path.cmp(&b.path));
    }
    let include_settings = include_title_data && title.join("settings.ini").is_file();
    let header = ArchiveHeader {
        format_version: FORMAT_VERSION,
        kind: kind.to_string(),
        title_id: format!("{title_id:08X}"),
        title_exe_blake3: exe_blake3(exe_path),
        created_at: now_ts(),
        launcher_version: env!("CARGO_PKG_VERSION").to_string(),
        containers: container_meta,
        includes_storage: include_storage,
        includes_settings: include_settings,
        storage_files: storage_meta,
    };
    if header.containers.is_empty() && !header.includes_storage && !header.includes_settings {
        return Err("there is no save data to archive".into());
    }

    let temp = temp_output(dest);
    let write_result = (|| -> Result<(), String> {
        let file = File::create(&temp).map_err(|e| format!("creating {}: {e}", temp.display()))?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file(HEADER_FILE, options)
            .map_err(|e| format!("writing archive header: {e}"))?;
        serde_json::to_writer_pretty(&mut zip, &header)
            .map_err(|e| format!("writing archive header: {e}"))?;
        for (index, container) in chosen.iter().enumerate() {
            let base = format!("containers/{index}");
            zip.add_directory(format!("{base}/"), options)
                .map_err(|e| format!("writing archive container: {e}"))?;
            zip.start_file(format!("{base}/{MANIFEST}"), options)
                .map_err(|e| format!("writing archive manifest: {e}"))?;
            let manifest = std::fs::read(container.version_dir.join(MANIFEST))
                .map_err(|e| format!("reading save manifest: {e}"))?;
            zip.write_all(&manifest)
                .map_err(|e| format!("writing archive manifest: {e}"))?;
            zip.add_directory(format!("{base}/blobs/"), options)
                .map_err(|e| format!("writing archive container: {e}"))?;
            for blob in 0..container.blob_names.len() {
                zip.start_file(format!("{base}/blobs/{blob}"), options)
                    .map_err(|e| format!("writing archive blob: {e}"))?;
                let mut input = File::open(container.version_dir.join(blob.to_string()))
                    .map_err(|e| format!("reading save blob: {e}"))?;
                io::copy(&mut input, &mut zip).map_err(|e| format!("writing archive blob: {e}"))?;
            }
        }
        if include_storage {
            for meta in &header.storage_files {
                let source = storage.join(meta.path.replace('/', std::path::MAIN_SEPARATOR_STR));
                zip.start_file(format!("storage/{}", meta.path), options)
                    .map_err(|e| format!("writing storage file: {e}"))?;
                let mut input = File::open(&source)
                    .map_err(|e| format!("reading {}: {e}", source.display()))?;
                io::copy(&mut input, &mut zip).map_err(|e| format!("writing storage file: {e}"))?;
            }
        }
        if include_settings {
            zip.start_file("settings.ini", options)
                .map_err(|e| format!("writing settings: {e}"))?;
            let mut input = File::open(title.join("settings.ini"))
                .map_err(|e| format!("reading settings.ini: {e}"))?;
            io::copy(&mut input, &mut zip).map_err(|e| format!("writing settings: {e}"))?;
        }
        let file = zip
            .finish()
            .map_err(|e| format!("finishing archive: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("flushing archive: {e}"))?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    move_temp_into_place(&temp, dest)?;
    let bytes = std::fs::metadata(dest)
        .map_err(|e| format!("reading written archive: {e}"))?
        .len();
    Ok(ArchiveWriteResult {
        path: dest.to_string_lossy().into_owned(),
        bytes,
        containers: chosen.len(),
        storage_files: header.storage_files.len(),
    })
}

fn validate_user_id(user: &str) -> bool {
    !user.is_empty() && user.len() <= 16 && user.bytes().all(|b| b.is_ascii_hexdigit())
}

fn validate_archive(path: &Path, expected_title_id: u32) -> Result<ArchiveHeader, String> {
    let file = File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("reading save archive: {e}"))?;
    let mut names = HashSet::new();
    for index in 0..zip.len() {
        let entry = zip
            .by_index(index)
            .map_err(|e| format!("reading archive directory: {e}"))?;
        if !names.insert(entry.name().to_string()) {
            return Err(format!("archive has a duplicate entry: {}", entry.name()));
        }
    }
    let mut header_entry = zip
        .by_name(HEADER_FILE)
        .map_err(|_| "not a VIKit save archive (header missing)".to_string())?;
    if header_entry.size() > MAX_HEADER_BYTES {
        return Err("save archive header is too large".into());
    }
    let mut header_bytes = Vec::new();
    header_entry
        .read_to_end(&mut header_bytes)
        .map_err(|e| format!("reading archive header: {e}"))?;
    drop(header_entry);
    let mut header: ArchiveHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| format!("archive header is invalid: {e}"))?;
    if header.format_version != FORMAT_VERSION {
        return Err(format!(
            "unsupported save archive format {}",
            header.format_version
        ));
    }
    if !matches!(header.kind.as_str(), "full" | "containers" | "container") {
        return Err("save archive kind is invalid".into());
    }
    let expected = format!("{expected_title_id:08X}");
    if !header.title_id.eq_ignore_ascii_case(&expected) {
        return Err(format!(
            "this archive is for title {}, not {expected}",
            header.title_id
        ));
    }
    if header.kind == "container" && header.containers.len() != 1 {
        return Err("a shared container archive must contain exactly one container".into());
    }
    if header.containers.is_empty() && !header.includes_storage && !header.includes_settings {
        return Err("save archive is empty".into());
    }
    let mut keys = HashSet::new();
    for (index, container) in header.containers.iter_mut().enumerate() {
        if container.service_config_id.is_empty() {
            container.service_config_id = "default".into();
        }
        container.user_id.make_ascii_uppercase();
        if !valid_container_name(&container.container_name) {
            return Err(format!(
                "container name '{}' is invalid",
                container.container_name
            ));
        }
        if !validate_user_id(&container.user_id) {
            return Err("archive carries an invalid user id".into());
        }
        if container.service_config_id.bytes().any(|b| b < 0x20) {
            return Err("archive carries an invalid service configuration id".into());
        }
        if container.blobs.len() > MAX_ARCHIVE_BLOBS {
            return Err("archive container has too many blobs".into());
        }
        if !keys.insert(key_of(
            &container.user_id,
            &container.service_config_id,
            &container.container_name,
        )) {
            return Err(format!(
                "archive has duplicate container '{}'",
                container.container_name
            ));
        }
        let manifest_name = format!("containers/{index}/{MANIFEST}");
        let mut manifest_entry = zip.by_name(&manifest_name).map_err(|_| {
            format!(
                "archive is missing the manifest for '{}'",
                container.container_name
            )
        })?;
        if manifest_entry.size() > MAX_MANIFEST_BYTES {
            return Err("a save manifest in the archive is too large".into());
        }
        let mut manifest = Vec::new();
        manifest_entry
            .read_to_end(&mut manifest)
            .map_err(|e| format!("reading archive manifest: {e}"))?;
        drop(manifest_entry);
        let Some((name, display, blobs)) = parse_manifest(&manifest) else {
            return Err(format!(
                "manifest for '{}' is unreadable",
                container.container_name
            ));
        };
        if name != container.container_name
            || display != container.display_name
            || blobs.len() != container.blobs.len()
        {
            return Err(format!(
                "manifest for '{}' does not match the archive header",
                container.container_name
            ));
        }
        for (blob_index, blob) in container.blobs.iter().enumerate() {
            if blobs.get(blob_index) != Some(&blob.name) {
                return Err(format!(
                    "blob names for '{}' do not match the archive header",
                    container.container_name
                ));
            }
            let entry_name = format!("containers/{index}/blobs/{blob_index}");
            let entry = zip.by_name(&entry_name).map_err(|_| {
                format!(
                    "archive is missing blob {} of '{}'",
                    blob.name, container.container_name
                )
            })?;
            if entry.size() != blob.size {
                return Err(format!(
                    "blob '{}' of '{}' has the wrong size",
                    blob.name, container.container_name
                ));
            }
        }
    }
    if header.includes_settings && !names.contains("settings.ini") {
        return Err("archive header includes settings.ini but the file is missing".into());
    }
    if header.includes_storage {
        for file in &header.storage_files {
            if !safe_archive_relative(&file.path) {
                return Err(format!("storage path '{}' is unsafe", file.path));
            }
            let entry_name = format!("storage/{}", file.path);
            let entry = zip
                .by_name(&entry_name)
                .map_err(|_| format!("archive is missing storage file '{}'", file.path))?;
            if entry.size() != file.size {
                return Err(format!("storage file '{}' has the wrong size", file.path));
            }
        }
    } else if !header.storage_files.is_empty() {
        return Err("archive header lists storage files but says storage is excluded".into());
    }
    Ok(header)
}

fn validate_archive_payloads(path: &Path, title_id: u32) -> Result<ArchiveHeader, String> {
    let header = validate_archive(path, title_id)?;
    let file = File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("reading save archive: {e}"))?;
    let check_entry =
        |zip: &mut ZipArchive<File>, name: String, expected: Option<u64>| -> Result<(), String> {
            let mut entry = zip
                .by_name(&name)
                .map_err(|_| format!("archive is missing '{name}'"))?;
            let written = io::copy(&mut entry, &mut io::sink())
                .map_err(|e| format!("archive entry '{name}' is unreadable: {e}"))?;
            if expected.is_some_and(|size| written != size) {
                return Err(format!("archive entry '{name}' has the wrong length"));
            }
            Ok(())
        };
    for (index, container) in header.containers.iter().enumerate() {
        check_entry(&mut zip, format!("containers/{index}/{MANIFEST}"), None)?;
        for blob_index in 0..container.blobs.len() {
            check_entry(
                &mut zip,
                format!("containers/{index}/blobs/{blob_index}"),
                Some(container.blobs[blob_index].size),
            )?;
        }
    }
    for file in &header.storage_files {
        check_entry(&mut zip, format!("storage/{}", file.path), Some(file.size))?;
    }
    if header.includes_settings {
        check_entry(&mut zip, "settings.ini".into(), None)?;
    }
    Ok(header)
}

pub fn inspect_archive(
    data_root: &Path,
    title_id: u32,
    path: &Path,
) -> Result<ArchiveInspection, String> {
    let header = validate_archive_payloads(path, title_id)?;
    let existing: HashSet<String> = scan_containers(&title_dir(data_root, title_id))
        .iter()
        .map(scanned_key)
        .collect();
    let mut total = 0u64;
    let containers = header
        .containers
        .iter()
        .map(|container| {
            let size: u64 = container.blobs.iter().map(|b| b.size).sum();
            total = total.saturating_add(size);
            ImportContainerSummary {
                user_id: container.user_id.clone(),
                service_config_id: container.service_config_id.clone(),
                container_name: container.container_name.clone(),
                display_name: container.display_name.clone(),
                version: container.version,
                blob_count: container.blobs.len(),
                size_bytes: size,
                conflict: existing.contains(&key_of(
                    &container.user_id,
                    &container.service_config_id,
                    &container.container_name,
                )),
            }
        })
        .collect::<Vec<_>>();
    let conflict_count = containers.iter().filter(|c| c.conflict).count();
    Ok(ArchiveInspection {
        path: path.to_string_lossy().into_owned(),
        kind: header.kind,
        title_id: header.title_id,
        created_at: header.created_at,
        launcher_version: header.launcher_version,
        title_exe_blake3: header.title_exe_blake3,
        conflict_count,
        container_count: containers.len(),
        total_bytes: total.saturating_add(header.storage_files.iter().map(|f| f.size).sum::<u64>()),
        includes_storage: header.includes_storage,
        includes_settings: header.includes_settings,
        storage_file_count: header.storage_files.len(),
        containers,
    })
}

fn highest_version(container_dir: &Path) -> u64 {
    let mut highest = 0;
    if let Ok(entries) = std::fs::read_dir(container_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(number) =
                version_number(&name).or_else(|| name.strip_suffix(".new").and_then(version_number))
            {
                highest = highest.max(number);
            }
        }
    }
    highest
}

fn write_file_sync(path: &Path) -> Result<File, String> {
    File::create(path).map_err(|e| format!("creating {}: {e}", path.display()))
}

fn finish_blob(file: &mut File, expected: u64, written: u64) -> Result<(), String> {
    if written != expected {
        return Err(format!(
            "a save blob wrote {written} bytes, expected {expected}"
        ));
    }
    file.sync_all()
        .map_err(|e| format!("flushing save blob: {e}"))
}

fn normalized_config(config: &str) -> &str {
    if config.is_empty() {
        "default"
    } else {
        config
    }
}

fn next_version_number(root: &Path) -> u64 {
    highest_version(root).saturating_add(1).max(1)
}

fn unique_import_name(base: &str, taken: &BTreeSet<String>) -> Result<String, String> {
    for n in 1..1000u32 {
        let suffix = if n == 1 {
            "_imported".to_string()
        } else {
            format!("_imported{n}")
        };
        let keep = 256usize.saturating_sub(suffix.len());
        let mut candidate = base.chars().take(keep).collect::<String>();
        while !valid_container_name(&candidate) && !candidate.is_empty() {
            candidate.pop();
        }
        candidate.push_str(&suffix);
        if valid_container_name(&candidate) && !taken.contains(&candidate) {
            return Ok(candidate);
        }
    }
    Err("could not make a unique imported container name".into())
}

fn pre_import_backup(
    data_root: &Path,
    title_id: u32,
    exe_path: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let title = title_dir(data_root, title_id);
    if !title.is_dir() {
        return Ok(None);
    }
    let dir = backup_dir(data_root, title_id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let dest = dir.join(format!(
        "before-import-{}.{}",
        precise_stamp(),
        ARCHIVE_EXTENSION
    ));
    create_archive(data_root, title_id, exe_path, &dest, None, true, "full")?;
    Ok(Some(dest))
}

fn commit_zip_container(
    zip: &mut ZipArchive<File>,
    title: &Path,
    index: usize,
    meta: &ArchiveContainerMeta,
    target_name: &str,
) -> Result<u64, String> {
    let root = saves_dir(title)
        .join(&meta.user_id)
        .join(file_name(normalized_config(&meta.service_config_id)))
        .join(container_dir_name(target_name));
    let number = next_version_number(&root);
    let staged = root.join(format!("v{number}.new"));
    let final_dir = root.join(format!("v{number}"));
    let mut written_total = 0u64;
    let result = (|| -> Result<(), String> {
        if staged.exists() {
            std::fs::remove_dir_all(&staged)
                .map_err(|e| format!("removing an unfinished imported version: {e}"))?;
        }
        std::fs::create_dir_all(&staged)
            .map_err(|e| format!("creating {}: {e}", staged.display()))?;
        for (blob_index, blob) in meta.blobs.iter().enumerate() {
            let entry_name = format!("containers/{index}/blobs/{blob_index}");
            let mut input = zip
                .by_name(&entry_name)
                .map_err(|_| format!("archive is missing blob '{}'", blob.name))?;
            let output = staged.join(blob_index.to_string());
            let mut output = write_file_sync(&output)?;
            let written = io::copy(&mut input, &mut output)
                .map_err(|e| format!("writing blob '{}': {e}", blob.name))?;
            finish_blob(&mut output, blob.size, written)?;
            written_total = written_total.saturating_add(written);
        }
        let names: Vec<String> = meta.blobs.iter().map(|b| b.name.clone()).collect();
        let manifest = manifest_bytes(target_name, &meta.display_name, &names);
        let mut file = write_file_sync(&staged.join(MANIFEST))?;
        file.write_all(&manifest)
            .map_err(|e| format!("writing imported manifest: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("flushing imported manifest: {e}"))?;
        drop(file);
        std::fs::rename(&staged, &final_dir)
            .map_err(|e| format!("committing imported save version: {e}"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    result.map(|_| written_total)
}

fn commit_copied_container(
    title: &Path,
    source: &ScannedContainer,
    target_name: &str,
) -> Result<u64, String> {
    let root = saves_dir(title)
        .join(&source.info.user_id)
        .join(file_name(normalized_config(&source.info.service_config_id)))
        .join(container_dir_name(target_name));
    let number = next_version_number(&root);
    let staged = root.join(format!("v{number}.new"));
    let final_dir = root.join(format!("v{number}"));
    let mut written_total = 0u64;
    let result = (|| -> Result<(), String> {
        if staged.exists() {
            std::fs::remove_dir_all(&staged)
                .map_err(|e| format!("removing an unfinished imported version: {e}"))?;
        }
        std::fs::create_dir_all(&staged)
            .map_err(|e| format!("creating {}: {e}", staged.display()))?;
        for (blob_index, blob) in source.blob_names.iter().enumerate() {
            let mut input = File::open(source.version_dir.join(blob_index.to_string()))
                .map_err(|e| format!("reading source blob '{}': {e}", blob))?;
            let output = staged.join(blob_index.to_string());
            let mut output = write_file_sync(&output)?;
            let written = io::copy(&mut input, &mut output)
                .map_err(|e| format!("copying blob '{}': {e}", blob))?;
            finish_blob(&mut output, source.blob_sizes[blob_index], written)?;
            written_total = written_total.saturating_add(written);
        }
        let manifest = manifest_bytes(target_name, &source.info.display_name, &source.blob_names);
        let mut file = write_file_sync(&staged.join(MANIFEST))?;
        file.write_all(&manifest)
            .map_err(|e| format!("writing imported manifest: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("flushing imported manifest: {e}"))?;
        drop(file);
        std::fs::rename(&staged, &final_dir)
            .map_err(|e| format!("committing imported save version: {e}"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    result.map(|_| written_total)
}

#[cfg(windows)]
pub fn recycle_path(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
        SHFILEOPSTRUCTW,
    };

    if !path.exists() {
        return Ok(());
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide.push(0);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = wide.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16;
    let result = unsafe { SHFileOperationW(&mut op) };
    if result == 0 && op.fAnyOperationsAborted == 0 {
        Ok(())
    } else {
        Err(format!(
            "moving {} to the recycle bin failed ({result})",
            path.display()
        ))
    }
}

#[cfg(not(windows))]
pub fn recycle_path(path: &Path) -> Result<(), String> {
    let _ = path;
    Err("recycle-bin deletion is available on Windows only".into())
}

pub fn delete_container(
    data_root: &Path,
    title_id: u32,
    selector: &SaveContainerSelector,
) -> Result<(), String> {
    let title = title_dir(data_root, title_id);
    let container = scan_containers(&title)
        .into_iter()
        .find(|container| selector_matches(container, selector))
        .ok_or_else(|| "save container not found".to_string())?;
    recycle_path(&container.container_dir)
}

fn replace_staged_dir(final_dir: &Path, staged: &Path, base_name: &str) -> Result<(), String> {
    if !final_dir.exists() {
        return std::fs::rename(staged, final_dir)
            .map_err(|e| format!("moving imported {base_name} into place: {e}"));
    }
    let replaced = final_dir.with_file_name(format!("{base_name}.replaced-{}", precise_stamp()));
    if replaced.exists() {
        let _ = std::fs::remove_dir_all(&replaced);
    }
    std::fs::rename(final_dir, &replaced)
        .map_err(|e| format!("setting aside the existing {base_name}: {e}"))?;
    match std::fs::rename(staged, final_dir) {
        Ok(()) => {
            let _ = recycle_path(&replaced);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::rename(&replaced, final_dir);
            Err(format!("moving imported {base_name} into place: {error}"))
        }
    }
}

fn restore_zip_storage(
    zip: &mut ZipArchive<File>,
    title: &Path,
    files: &[ArchiveStorageMeta],
) -> Result<u64, String> {
    let final_dir = title.join("storage");
    let staged = title.join("storage.import-new");
    if staged.exists() {
        std::fs::remove_dir_all(&staged)
            .map_err(|e| format!("removing unfinished storage import: {e}"))?;
    }
    let mut written_total = 0u64;
    let result = (|| -> Result<(), String> {
        std::fs::create_dir_all(&staged)
            .map_err(|e| format!("creating {}: {e}", staged.display()))?;
        for meta in files {
            let entry_name = format!("storage/{}", meta.path);
            let mut input = zip
                .by_name(&entry_name)
                .map_err(|_| format!("archive is missing storage file '{}'", meta.path))?;
            let output = staged.join(meta.path.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("creating {}: {e}", parent.display()))?;
            }
            let mut output_file = write_file_sync(&output)?;
            let written = io::copy(&mut input, &mut output_file)
                .map_err(|e| format!("writing storage file '{}': {e}", meta.path))?;
            finish_blob(&mut output_file, meta.size, written)?;
            written_total = written_total.saturating_add(written);
        }
        replace_staged_dir(&final_dir, &staged, "storage")
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    result.map(|_| written_total)
}

fn restore_zip_settings(zip: &mut ZipArchive<File>, title: &Path) -> Result<(), String> {
    let mut input = zip
        .by_name("settings.ini")
        .map_err(|_| "archive is missing settings.ini".to_string())?;
    let staged = title.join("settings.ini.import-new");
    let final_file = title.join("settings.ini");
    let mut output = write_file_sync(&staged)?;
    io::copy(&mut input, &mut output).map_err(|e| format!("writing settings.ini: {e}"))?;
    output
        .sync_all()
        .map_err(|e| format!("flushing settings.ini: {e}"))?;
    drop(output);
    replace_staged_file(&final_file, &staged, "settings.ini")
}

fn replace_staged_file(final_file: &Path, staged: &Path, base_name: &str) -> Result<(), String> {
    if !final_file.exists() {
        return std::fs::rename(staged, final_file)
            .map_err(|e| format!("moving imported {base_name} into place: {e}"));
    }
    let replaced = final_file.with_file_name(format!("{base_name}.replaced-{}", precise_stamp()));
    std::fs::rename(final_file, &replaced)
        .map_err(|e| format!("setting aside the existing {base_name}: {e}"))?;
    if let Err(error) = std::fs::rename(staged, final_file) {
        let _ = std::fs::rename(&replaced, final_file);
        return Err(format!("moving imported {base_name} into place: {error}"));
    }
    let _ = recycle_path(&replaced);
    Ok(())
}

fn copy_tree_contents(source: &Path, dest: &Path) -> Result<u64, String> {
    let mut copied = 0u64;
    for entry in WalkDir::new(source)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
    {
        let rel = entry
            .path()
            .strip_prefix(source)
            .map_err(|e| e.to_string())?;
        let output = dest.join(rel);
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        let mut input = File::open(entry.path())
            .map_err(|e| format!("reading {}: {e}", entry.path().display()))?;
        let mut output_file = write_file_sync(&output)?;
        let written = io::copy(&mut input, &mut output_file)
            .map_err(|e| format!("copying {}: {e}", entry.path().display()))?;
        output_file
            .sync_all()
            .map_err(|e| format!("flushing {}: {e}", output.display()))?;
        copied = copied.saturating_add(written);
    }
    Ok(copied)
}

pub fn import_archive(
    data_root: &Path,
    title_id: u32,
    exe_path: Option<&Path>,
    path: &Path,
    choice: ConflictChoice,
) -> Result<ImportResult, String> {
    let header = validate_archive_payloads(path, title_id)?;
    let title = title_dir(data_root, title_id);
    std::fs::create_dir_all(&title).map_err(|e| format!("creating {}: {e}", title.display()))?;
    let existing = scan_containers(&title);
    let existing_keys: HashSet<String> = existing.iter().map(scanned_key).collect();
    let replacing = choice == ConflictChoice::Replace
        && header.containers.iter().any(|c| {
            existing_keys.contains(&key_of(&c.user_id, &c.service_config_id, &c.container_name))
        });
    let overwriting_data = (header.includes_storage && title.join("storage").exists())
        || (header.includes_settings && title.join("settings.ini").exists());
    let backup_path = if replacing || overwriting_data {
        pre_import_backup(data_root, title_id, exe_path)?
    } else {
        None
    };
    let file = File::open(path).map_err(|e| format!("opening {}: {e}", path.display()))?;
    let mut zip = ZipArchive::new(file).map_err(|e| format!("reading save archive: {e}"))?;
    let mut imported = 0;
    let mut skipped = 0;
    let mut renamed = 0;
    let mut bytes_written = 0u64;
    for (index, meta) in header.containers.iter().enumerate() {
        let key = key_of(&meta.user_id, &meta.service_config_id, &meta.container_name);
        let conflict = existing_keys.contains(&key);
        if conflict && choice == ConflictChoice::Skip {
            skipped += 1;
            continue;
        }
        let target_name = if conflict && choice == ConflictChoice::KeepBoth {
            let taken: BTreeSet<String> = existing
                .iter()
                .filter(|c| {
                    c.info.user_id == meta.user_id
                        && c.info.service_config_id == meta.service_config_id
                })
                .map(|c| c.info.container_name.clone())
                .collect();
            renamed += 1;
            unique_import_name(&meta.container_name, &taken)?
        } else {
            meta.container_name.clone()
        };
        bytes_written = bytes_written.saturating_add(commit_zip_container(
            &mut zip,
            &title,
            index,
            meta,
            &target_name,
        )?);
        imported += 1;
    }
    let mut copied_storage = false;
    let mut copied_settings = false;
    if header.includes_storage {
        bytes_written = bytes_written.saturating_add(restore_zip_storage(
            &mut zip,
            &title,
            &header.storage_files,
        )?);
        copied_storage = true;
    }
    if header.includes_settings {
        restore_zip_settings(&mut zip, &title)?;
        copied_settings = true;
    }
    Ok(ImportResult {
        imported_containers: imported,
        skipped_containers: skipped,
        renamed_containers: renamed,
        bytes_written,
        backup_path: backup_path.map(|p| p.to_string_lossy().into_owned()),
        copied_storage,
        copied_settings,
    })
}

pub fn automatic_backup(
    data_root: &Path,
    title_id: u32,
    exe_path: Option<&Path>,
    keep: u32,
) -> Result<Option<PathBuf>, String> {
    let title = title_dir(data_root, title_id);
    if !title.is_dir()
        || scan_containers(&title).is_empty()
            && !title.join("storage").is_dir()
            && !title.join("settings.ini").is_file()
    {
        return Ok(None);
    }
    let dir = backup_dir(data_root, title_id);
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let dest = dir.join(format!("auto-{}.{}", precise_stamp(), ARCHIVE_EXTENSION));
    create_archive(data_root, title_id, exe_path, &dest, None, true, "full")?;
    let mut archives = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some(ARCHIVE_EXTENSION)
                && path.is_file()
            {
                let modified =
                    system_time_secs(entry.metadata().and_then(|m| m.modified())).unwrap_or(0);
                archives.push((modified, path));
            }
        }
    }
    archives.sort_by(|a, b| b.cmp(a));
    for (_, path) in archives.into_iter().skip(keep.max(1) as usize) {
        let _ = recycle_path(&path);
    }
    Ok(Some(dest))
}

pub fn discover_locations(
    candidates: Vec<(String, PathBuf)>,
    current_data_root: &Path,
    title_id: u32,
) -> Vec<ExternalSaveLocation> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (source, root) in candidates {
        let key = root
            .to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let path = title_dir(&root, title_id);
        if !path.is_dir() {
            continue;
        }
        let containers = scan_containers(&path);
        out.push(ExternalSaveLocation {
            source,
            root: root.to_string_lossy().into_owned(),
            path: path.to_string_lossy().into_owned(),
            current: root.as_path() == current_data_root,
            container_count: containers.len(),
            total_size_bytes: containers.iter().map(|c| c.info.size_bytes).sum(),
            newest_modified_at: containers.iter().filter_map(|c| c.info.modified_at).max(),
            storage_bytes: dir_size(&path.join("storage")),
            has_settings: path.join("settings.ini").is_file(),
        });
    }
    out
}

fn looks_like_title_save_dir(path: &Path) -> bool {
    path.is_dir()
        && (path.join("saves").is_dir()
            || path.join("storage").is_dir()
            || path.join("settings.ini").is_file())
}

pub fn resolve_source_title_dir(selected: &Path, title_id: u32) -> Result<PathBuf, String> {
    if !selected.is_dir() {
        return Err(format!(
            "save folder does not exist: {}",
            selected.display()
        ));
    }
    let wanted = format!("{title_id:08X}");
    let is_wanted_title_dir = |path: &Path| {
        looks_like_title_save_dir(path)
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(&wanted))
    };
    if is_wanted_title_dir(selected) {
        return Ok(selected.to_path_buf());
    }
    for candidate in [
        selected.join(&wanted),
        selected.join("data").join(&wanted),
        selected.join("victory").join("data").join(&wanted),
        selected.join("larp").join("data").join(&wanted),
    ] {
        if is_wanted_title_dir(&candidate) {
            return Ok(candidate);
        }
    }

    let mut visited = 0usize;
    for entry in WalkDir::new(selected)
        .min_depth(1)
        .max_depth(4)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_dir() {
            continue;
        }
        visited += 1;
        if visited > 10_000 {
            break;
        }
        let path = entry.path();
        if is_wanted_title_dir(path) {
            return Ok(path.to_path_buf());
        }
        for candidate in [
            path.join(&wanted),
            path.join("data").join(&wanted),
            path.join("victory").join("data").join(&wanted),
            path.join("larp").join("data").join(&wanted),
        ] {
            if is_wanted_title_dir(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(format!(
        "no saves for title {wanted} were found in {}",
        selected.display()
    ))
}

pub fn inspect_external(
    data_root: &Path,
    title_id: u32,
    selected: &Path,
) -> Result<ArchiveInspection, String> {
    let source_title_dir = resolve_source_title_dir(selected, title_id)?;
    let containers = scan_containers(&source_title_dir);
    let storage_dir = source_title_dir.join("storage");
    let settings_file = source_title_dir.join("settings.ini");
    let includes_storage = storage_dir.is_dir();
    let includes_settings = settings_file.is_file();
    if containers.is_empty() && !includes_storage && !includes_settings {
        return Err("no complete saves were found in that folder".into());
    }
    let existing = scan_containers(&title_dir(data_root, title_id));
    let existing_keys: HashSet<String> = existing.iter().map(scanned_key).collect();
    let summaries: Vec<ImportContainerSummary> = containers
        .iter()
        .map(|container| ImportContainerSummary {
            user_id: container.info.user_id.clone(),
            service_config_id: container.info.service_config_id.clone(),
            container_name: container.info.container_name.clone(),
            display_name: container.info.display_name.clone(),
            version: container.info.version,
            blob_count: container.info.blob_count,
            size_bytes: container.info.size_bytes,
            conflict: existing_keys.contains(&scanned_key(container)),
        })
        .collect();
    let settings_bytes = settings_file
        .metadata()
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let total_bytes = summaries
        .iter()
        .map(|container| container.size_bytes)
        .sum::<u64>()
        .saturating_add(dir_size(&storage_dir))
        .saturating_add(settings_bytes);
    let created_at = containers
        .iter()
        .filter_map(|container| container.info.modified_at)
        .max()
        .unwrap_or_else(now_ts);
    Ok(ArchiveInspection {
        path: selected.to_string_lossy().into_owned(),
        kind: "folder".into(),
        title_id: format!("{title_id:08X}"),
        created_at,
        launcher_version: env!("CARGO_PKG_VERSION").into(),
        title_exe_blake3: None,
        container_count: summaries.len(),
        conflict_count: summaries
            .iter()
            .filter(|container| container.conflict)
            .count(),
        containers: summaries,
        total_bytes,
        includes_storage,
        includes_settings,
        storage_file_count: file_count(&storage_dir),
    })
}

pub fn import_external(
    data_root: &Path,
    title_id: u32,
    exe_path: Option<&Path>,
    source_title_dir: &Path,
    choice: ConflictChoice,
) -> Result<ImportResult, String> {
    let title = title_dir(data_root, title_id);
    let same = source_title_dir == title
        || std::fs::canonicalize(source_title_dir)
            .ok()
            .zip(std::fs::canonicalize(&title).ok())
            .is_some_and(|(a, b)| a == b);
    if same {
        return Err("this is already the game's current save folder".into());
    }
    if !source_title_dir.is_dir() {
        return Err(format!(
            "save folder does not exist: {}",
            source_title_dir.display()
        ));
    }
    let source_containers = scan_containers(source_title_dir);
    let has_storage = source_title_dir.join("storage").is_dir();
    let has_settings = source_title_dir.join("settings.ini").is_file();
    if source_containers.is_empty() && !has_storage && !has_settings {
        return Err("no complete saves were found in that folder".into());
    }
    std::fs::create_dir_all(&title).map_err(|e| format!("creating {}: {e}", title.display()))?;
    let existing = scan_containers(&title);
    let existing_keys: HashSet<String> = existing.iter().map(scanned_key).collect();
    let replacing = choice == ConflictChoice::Replace
        && source_containers
            .iter()
            .any(|c| existing_keys.contains(&scanned_key(c)));
    let overwriting_data = (has_storage && title.join("storage").exists())
        || (has_settings && title.join("settings.ini").exists());
    let backup_path = if replacing || overwriting_data {
        pre_import_backup(data_root, title_id, exe_path)?
    } else {
        None
    };
    let mut imported = 0;
    let mut skipped = 0;
    let mut renamed = 0;
    let mut bytes_written = 0u64;
    for container in &source_containers {
        let conflict = existing_keys.contains(&scanned_key(container));
        if conflict && choice == ConflictChoice::Skip {
            skipped += 1;
            continue;
        }
        let target_name = if conflict && choice == ConflictChoice::KeepBoth {
            let taken: BTreeSet<String> = existing
                .iter()
                .filter(|c| {
                    c.info.user_id == container.info.user_id
                        && c.info.service_config_id == container.info.service_config_id
                })
                .map(|c| c.info.container_name.clone())
                .collect();
            renamed += 1;
            unique_import_name(&container.info.container_name, &taken)?
        } else {
            container.info.container_name.clone()
        };
        bytes_written =
            bytes_written.saturating_add(commit_copied_container(&title, container, &target_name)?);
        imported += 1;
    }
    let mut copied_storage = false;
    let mut copied_settings = false;
    if has_storage {
        let staged = title.join("storage.import-new");
        if staged.exists() {
            std::fs::remove_dir_all(&staged)
                .map_err(|e| format!("removing unfinished storage import: {e}"))?;
        }
        std::fs::create_dir_all(&staged)
            .map_err(|e| format!("creating {}: {e}", staged.display()))?;
        let result =
            copy_tree_contents(&source_title_dir.join("storage"), &staged).and_then(|bytes| {
                replace_staged_dir(&title.join("storage"), &staged, "storage").map(|_| bytes)
            });
        match result {
            Ok(bytes) => {
                bytes_written = bytes_written.saturating_add(bytes);
                copied_storage = true;
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staged);
                return Err(error);
            }
        }
    }
    if has_settings {
        let staged = title.join("settings.ini.import-new");
        std::fs::copy(source_title_dir.join("settings.ini"), &staged)
            .map_err(|e| format!("copying settings.ini: {e}"))?;
        replace_staged_file(&title.join("settings.ini"), &staged, "settings.ini")?;
        copied_settings = true;
    }
    Ok(ImportResult {
        imported_containers: imported,
        skipped_containers: skipped,
        renamed_containers: renamed,
        bytes_written,
        backup_path: backup_path.map(|p| p.to_string_lossy().into_owned()),
        copied_storage,
        copied_settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TITLE: u32 = 0x0123abcd;
    const USER: &str = "0009000000000001";

    fn write_container(
        root: &Path,
        name: &str,
        display: &str,
        version: u64,
        blobs: &[(&str, &[u8])],
    ) -> PathBuf {
        let container = saves_dir(&title_dir(root, TITLE))
            .join(USER)
            .join("default")
            .join(container_dir_name(name));
        let dir = container.join(format!("v{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, (_, data)) in blobs.iter().enumerate() {
            std::fs::write(dir.join(i.to_string()), data).unwrap();
        }
        let names: Vec<String> = blobs.iter().map(|(name, _)| (*name).to_string()).collect();
        std::fs::write(dir.join(MANIFEST), manifest_bytes(name, display, &names)).unwrap();
        container
    }

    fn selector(name: &str) -> SaveContainerSelector {
        SaveContainerSelector {
            user_id: USER.into(),
            service_config_id: "default".into(),
            container_name: name.into(),
        }
    }

    #[test]
    fn archive_round_trip_restores_a_container() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        write_container(
            &source,
            "slot_one",
            "Slot One",
            3,
            &[("main", b"new-save"), ("extra", b"extra")],
        );
        std::fs::create_dir_all(title_dir(&source, TITLE).join("storage/nested")).unwrap();
        std::fs::write(
            title_dir(&source, TITLE).join("storage/nested/data"),
            b"storage",
        )
        .unwrap();
        std::fs::write(
            title_dir(&source, TITLE).join("settings.ini"),
            "[picture]\n",
        )
        .unwrap();
        let archive = temp.path().join("roundtrip.viksaves");
        create_archive(&source, TITLE, None, &archive, None, true, "full").unwrap();
        let inspection = inspect_archive(&target, TITLE, &archive).unwrap();
        assert_eq!(inspection.container_count, 1);
        assert!(inspection.includes_storage);
        assert!(inspection.includes_settings);
        let result =
            import_archive(&target, TITLE, None, &archive, ConflictChoice::Replace).unwrap();
        assert_eq!(result.imported_containers, 1);
        assert!(result.copied_storage);
        assert!(result.copied_settings);
        let scanned = scan_containers(&title_dir(&target, TITLE));
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].info.container_name, "slot_one");
        assert_eq!(
            std::fs::read(scanned[0].version_dir.join("0")).unwrap(),
            b"new-save"
        );
        assert_eq!(
            std::fs::read(title_dir(&target, TITLE).join("storage/nested/data")).unwrap(),
            b"storage"
        );
    }

    #[test]
    fn conflict_choices_replace_keep_both_and_skip() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let target = temp.path().join("target");
        write_container(&source, "slot_one", "Slot One", 2, &[("main", b"incoming")]);
        write_container(&target, "slot_one", "Slot One", 1, &[("main", b"existing")]);
        let archive = temp.path().join("conflict.viksaves");
        create_archive(&source, TITLE, None, &archive, None, false, "containers").unwrap();
        let inspection = inspect_archive(&target, TITLE, &archive).unwrap();
        assert_eq!(inspection.conflict_count, 1);

        import_archive(&target, TITLE, None, &archive, ConflictChoice::KeepBoth).unwrap();
        let scanned = scan_containers(&title_dir(&target, TITLE));
        assert_eq!(scanned.len(), 2);
        assert!(scanned
            .iter()
            .any(|c| c.info.container_name == "slot_one_imported"));

        import_archive(&target, TITLE, None, &archive, ConflictChoice::Skip).unwrap();
        let original = scan_containers(&title_dir(&target, TITLE))
            .into_iter()
            .find(|c| c.info.container_name == "slot_one")
            .unwrap();
        assert_eq!(
            std::fs::read(original.version_dir.join("0")).unwrap(),
            b"existing"
        );

        import_archive(&target, TITLE, None, &archive, ConflictChoice::Replace).unwrap();
        let original = scan_containers(&title_dir(&target, TITLE))
            .into_iter()
            .find(|c| c.info.container_name == "slot_one")
            .unwrap();
        assert_eq!(
            std::fs::read(original.version_dir.join("0")).unwrap(),
            b"incoming"
        );
        assert!(original.info.version > 1);
    }

    #[test]
    fn validation_refuses_a_title_mismatch() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        write_container(&source, "slot_one", "Slot One", 1, &[("main", b"data")]);
        let archive = temp.path().join("wrong-title.viksaves");
        create_archive(&source, TITLE, None, &archive, None, false, "containers").unwrap();
        let error = inspect_archive(&source, TITLE + 1, &archive).unwrap_err();
        assert!(error.contains("not"), "{error}");
    }

    #[test]
    fn a_torn_new_folder_is_ignored() {
        let temp = tempfile::tempdir().unwrap();
        write_container(
            temp.path(),
            "slot_one",
            "Slot One",
            1,
            &[("main", b"committed")],
        );
        let torn = saves_dir(&title_dir(temp.path(), TITLE))
            .join(USER)
            .join("default")
            .join(container_dir_name("slot_one"))
            .join("v9.new");
        std::fs::create_dir_all(&torn).unwrap();
        std::fs::write(torn.join("0"), b"torn").unwrap();
        let scanned = scan_containers(&title_dir(temp.path(), TITLE));
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].info.version, 1);
        assert_eq!(
            std::fs::read(scanned[0].version_dir.join("0")).unwrap(),
            b"committed"
        );
    }

    #[test]
    fn resolves_nested_legacy_download_folders() {
        let temp = tempfile::tempdir().unwrap();
        let outer = temp.path().join("downloaded-save");
        let data = outer.join("nested").join("victory").join("data");
        write_container(&data, "slot_one", "Slot One", 1, &[("main", b"data")]);
        let source_title = title_dir(&data, TITLE);
        for selected in [
            outer.clone(),
            outer.join("nested"),
            outer.join("nested").join("victory"),
            data.clone(),
            source_title.clone(),
        ] {
            assert_eq!(
                resolve_source_title_dir(&selected, TITLE).unwrap(),
                source_title
            );
        }
        let inspection = inspect_external(temp.path(), TITLE, &outer).unwrap();
        assert_eq!(inspection.kind, "folder");
        assert_eq!(inspection.container_count, 1);
        let result = import_external(
            temp.path(),
            TITLE,
            None,
            &source_title,
            ConflictChoice::Replace,
        )
        .unwrap();
        assert_eq!(result.imported_containers, 1);
        assert_eq!(scan_containers(&title_dir(temp.path(), TITLE)).len(), 1);
    }

    #[test]
    fn mutation_is_refused_while_running() {
        assert!(ensure_not_running(true).unwrap_err().contains("running"));
        assert!(ensure_not_running(false).is_ok());
    }

    #[test]
    fn shared_archive_has_no_machine_paths_or_settings() {
        let temp = tempfile::tempdir().unwrap();
        write_container(temp.path(), "slot_one", "Slot One", 1, &[("main", b"data")]);
        std::fs::write(
            title_dir(temp.path(), TITLE).join("settings.ini"),
            "[picture]\n",
        )
        .unwrap();
        let archive = temp.path().join("share.viksaves");
        create_archive(
            temp.path(),
            TITLE,
            None,
            &archive,
            Some(&[selector("slot_one")]),
            false,
            "container",
        )
        .unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(temp.path().to_string_lossy().as_ref()));
        let header = validate_archive(&archive, TITLE).unwrap();
        assert_eq!(header.containers.len(), 1);
        assert!(!header.includes_settings);
        assert!(!header.includes_storage);
    }
}
