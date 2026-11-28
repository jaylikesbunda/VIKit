use std::path::{Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::config::{default_config_dir, effective_cache_dir, GlobalSettings};
use crate::dump;
use crate::hardware;
use crate::util::{image_mime, is_probably_game_exe, title_from_executable};

#[cfg(vikit_embedded_victory)]
const EMBEDDED_VICTORY: &[u8] = include_bytes!(env!("VIKIT_EMBED_VICTORY_PATH"));
#[cfg(vikit_embedded_victory)]
const EMBEDDED_VICTORY_HASH: &str = env!("VIKIT_EMBED_VICTORY_HASH");

pub fn has_embedded_victory() -> bool {
    cfg!(vikit_embedded_victory)
}

#[cfg(vikit_embedded_victory_diag)]
const EMBEDDED_VICTORY_DIAG: &[u8] = include_bytes!(env!("VIKIT_EMBED_VICTORY_DIAG_PATH"));
#[cfg(vikit_embedded_victory_diag)]
const EMBEDDED_VICTORY_DIAG_HASH: &str = env!("VIKIT_EMBED_VICTORY_DIAG_HASH");

/// The diagnostics runtime: `victory-diag.exe` beside the launcher, else the
/// built-in one (extracted to its own folder, so neither prunes the other).
pub fn resolve_victory_diag_path() -> Option<PathBuf> {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        let candidate = dir.join("victory-diag.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    ensure_embedded_victory_diag()
}

#[cfg(vikit_embedded_victory_diag)]
fn ensure_embedded_victory_diag() -> Option<PathBuf> {
    extract_embedded_to(
        &default_config_dir().join("runtime-diag"),
        EMBEDDED_VICTORY_DIAG_HASH,
        EMBEDDED_VICTORY_DIAG,
    )
    .ok()
}

#[cfg(not(vikit_embedded_victory_diag))]
fn ensure_embedded_victory_diag() -> Option<PathBuf> {
    None
}

#[cfg(vikit_embedded_victory)]
fn ensure_embedded_victory() -> Option<PathBuf> {
    extract_embedded_to(
        &default_config_dir().join("runtime"),
        EMBEDDED_VICTORY_HASH,
        EMBEDDED_VICTORY,
    )
    .ok()
}

#[cfg(not(vikit_embedded_victory))]
fn ensure_embedded_victory() -> Option<PathBuf> {
    let _ = default_config_dir;
    None
}

#[cfg(any(vikit_embedded_victory, vikit_embedded_victory_diag, test))]
fn extract_embedded_to(dir: &Path, hash: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let name = format!("victory-{hash}.exe");
    let dest = dir.join(&name);
    let already_ok = dest
        .metadata()
        .map(|m| m.is_file() && m.len() == bytes.len() as u64)
        .unwrap_or(false);
    if !already_ok {
        let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
        if let Err(err) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            let raced_ok = dest
                .metadata()
                .map(|m| m.is_file() && m.len() == bytes.len() as u64)
                .unwrap_or(false);
            if !raced_ok {
                return Err(format!("installing {}: {err}", dest.display()));
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path == dest {
                continue;
            }
            if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                if fname.starts_with("victory-") && fname.ends_with(".exe") {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    Ok(dest)
}

/// Tells one runtime build from another: its size and when it was written.
pub fn runtime_id(path: &Path) -> Option<String> {
    let meta = path.metadata().ok()?;
    let written = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{}-{written}", meta.len()))
}

pub fn resolve_victory_path(settings: &GlobalSettings) -> Option<PathBuf> {
    if let Some(path) = &settings.victory_path {
        if path.is_file() {
            return Some(path.clone());
        }
    }
    auto_detect_victory().filter(|path| path.is_file())
}

pub fn auto_detect_victory() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("victory.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    ensure_embedded_victory()
}

pub fn victory_validation(settings: &GlobalSettings) -> VictoryStatus {
    let configured = settings.victory_path.clone();
    let detected = auto_detect_victory();
    let resolved = resolve_victory_path(settings);
    let embedded = has_embedded_victory()
        && configured.as_ref().is_none_or(|p| !p.is_file())
        && resolved.is_some();
    VictoryStatus {
        configured,
        detected,
        resolved: resolved.clone(),
        available: resolved.is_some(),
        embedded,
        diagnostics: resolve_victory_diag_path(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VictoryStatus {
    pub configured: Option<PathBuf>,
    pub detected: Option<PathBuf>,
    pub resolved: Option<PathBuf>,
    pub available: bool,
    pub embedded: bool,
    /// The diagnostics runtime, if there is one.
    pub diagnostics: Option<PathBuf>,
}

/// Copies optional companion files placed in a `companion` folder beside the
/// launcher (or beside the launcher itself) next to victory.exe. Existing
/// newer files beside victory.exe are left untouched.
pub fn sync_companion_files(victory: &Path) -> Vec<String> {
    const NAMES: &[&str] = &["xinput1_4.dll", "vikit-hud.exe", "placement.json"];
    let mut notes = Vec::new();
    let Some(victory_dir) = victory.parent() else {
        return notes;
    };
    let Ok(launcher_exe) = std::env::current_exe() else {
        return notes;
    };
    let Some(launcher_dir) = launcher_exe.parent() else {
        return notes;
    };
    let sources = [launcher_dir.join("companion"), launcher_dir.to_path_buf()];
    for name in NAMES {
        let mut newest: Option<PathBuf> = None;
        for root in &sources {
            let candidate = root.join(name);
            if !candidate.is_file() {
                continue;
            }
            let replace = match (
                &newest,
                candidate.metadata().and_then(|m| m.modified()).ok(),
            ) {
                (None, _) => true,
                (Some(current), Some(time)) => current
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|old| time > old)
                    .unwrap_or(false),
                _ => false,
            };
            if replace {
                newest = Some(candidate);
            }
        }
        let Some(source) = newest else {
            continue;
        };
        if source.parent() == Some(victory_dir) {
            continue;
        }
        let dest = victory_dir.join(name);
        let should_copy = match (
            source.metadata().and_then(|m| m.modified()),
            dest.metadata().and_then(|m| m.modified()),
        ) {
            (Ok(src), Ok(dst)) => src > dst,
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if !should_copy {
            continue;
        }
        match std::fs::copy(&source, &dest) {
            Ok(_) => notes.push(format!("deployed companion file {name}")),
            Err(err) => notes.push(format!("could not deploy {name}: {err}")),
        }
    }
    notes
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanCandidate {
    pub exe_path: PathBuf,
    pub title: String,
    pub size_bytes: u64,
    pub depth: usize,
}

pub fn scan_folder_for_executables(root: &Path) -> Result<Vec<ScanCandidate>, String> {
    if !root.is_dir() {
        return Err(format!("{} is not a folder", root.display()));
    }
    let mut candidates: Vec<(bool, ScanCandidate)> = Vec::new();
    for entry in WalkDir::new(root)
        .max_depth(5)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !is_probably_game_exe(path) {
            continue;
        }
        let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let dump_meta = dump::read_dump_metadata(path);
        let from_manifest = dump_meta.lists_executable(path);
        let title = dump_meta
            .title
            .unwrap_or_else(|| title_from_executable(path));
        candidates.push((
            from_manifest,
            ScanCandidate {
                exe_path: path.to_path_buf(),
                title,
                size_bytes,
                depth: entry.depth(),
            },
        ));
    }
    candidates.sort_by_key(|(from_manifest, c)| {
        (
            !*from_manifest,
            c.depth,
            std::cmp::Reverse(c.size_bytes),
            c.title.to_ascii_lowercase(),
        )
    });
    let mut out: Vec<ScanCandidate> = candidates.into_iter().map(|(_, c)| c).collect();
    out.truncate(32);
    Ok(out)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheStats {
    pub cache_dir: PathBuf,
    pub exists: bool,
    pub size_bytes: u64,
    pub file_count: u64,
    pub disk_free_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

pub fn cache_stats(settings: &GlobalSettings) -> CacheStats {
    let cache_dir = effective_cache_dir(settings);
    let mut size_bytes = 0u64;
    let mut file_count = 0u64;
    if cache_dir.is_dir() {
        for entry in WalkDir::new(&cache_dir)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
        {
            if entry.file_type().is_file() {
                file_count += 1;
                size_bytes =
                    size_bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    let disk_probe = first_existing_ancestor(&cache_dir);
    let (disk_free_bytes, disk_total_bytes) = disk_probe
        .as_deref()
        .and_then(hardware::disk_space)
        .map(|(free, total)| (Some(free), Some(total)))
        .unwrap_or((None, None));
    CacheStats {
        exists: cache_dir.is_dir(),
        cache_dir,
        size_bytes,
        file_count,
        disk_free_bytes,
        disk_total_bytes,
    }
}

fn first_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = Some(path);
    while let Some(p) = current {
        if p.exists() {
            return Some(p.to_path_buf());
        }
        current = p.parent();
    }
    None
}

pub fn read_image_data_url(path: &Path) -> Result<String, String> {
    const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;
    let mime = image_mime(path)
        .ok_or_else(|| "choose a PNG, JPEG, WebP, GIF, BMP, or SVG image".to_string())?;
    let meta = std::fs::metadata(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err("image is larger than 32 MB".into());
    }
    let bytes = std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

pub fn copy_artwork(
    config_dir: &Path,
    game_id: &str,
    kind: &str,
    source: &Path,
) -> Result<PathBuf, String> {
    if image_mime(source).is_none() {
        return Err("choose a PNG, JPEG, WebP, GIF, BMP, or SVG image".into());
    }
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("img")
        .to_ascii_lowercase();
    let safe_id: String = game_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let dir = config_dir.join("artwork");
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let dest = dir.join(format!("{safe_id}-{kind}.{ext}"));
    std::fs::copy(source, &dest)
        .map_err(|e| format!("copying artwork to {}: {e}", dest.display()))?;
    Ok(dest)
}

pub fn open_folder(path: &Path) -> Result<(), String> {
    if !path.exists() {
        std::fs::create_dir_all(path).map_err(|e| format!("creating {}: {e}", path.display()))?;
    }
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| format!("opening {}: {e}", path.display()))?;
    }
    #[cfg(not(windows))]
    {
        return Err("opening folders is only implemented on Windows".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_existing_ancestor_walks_up() {
        let root = std::env::temp_dir().join(format!("vikit-launcher-test-{}", std::process::id()));
        let missing = root.join("missing").join("cache");
        let found = first_existing_ancestor(&missing);
        assert!(found.is_some());
    }

    #[test]
    fn extract_embedded_writes_reuses_and_prunes_old_versions() {
        let root =
            std::env::temp_dir().join(format!("vikit-launcher-embed-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = extract_embedded_to(&root, "0000000000000001", b"old-runtime").unwrap();
        assert!(old.is_file());
        let newer = extract_embedded_to(&root, "0000000000000002", b"new-runtime-bytes").unwrap();
        assert!(newer.is_file());
        assert_eq!(std::fs::read(&newer).unwrap(), b"new-runtime-bytes");
        assert!(!old.exists(), "stale embedded runtime should be pruned");
        let reused = extract_embedded_to(&root, "0000000000000002", b"new-runtime-bytes").unwrap();
        assert_eq!(reused, newer);
        let _ = std::fs::remove_dir_all(&root);
    }
}
