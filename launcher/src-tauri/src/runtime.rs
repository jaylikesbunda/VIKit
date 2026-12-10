use std::path::{Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::config::{
    default_config_dir, effective_cache_dir, effective_cache_dir_for_runtime, GameEntry,
    GlobalSettings, RuntimeProfile,
};
use crate::dump;
use crate::hardware;
use crate::util::{image_mime, is_probably_game_exe, title_from_executable};

#[cfg(vikit_embedded_victory)]
const EMBEDDED_VICTORY: &[u8] = include_bytes!(env!("VIKIT_EMBED_VICTORY_PATH"));
#[cfg(vikit_embedded_victory)]
const EMBEDDED_VICTORY_HASH: &str = env!("VIKIT_EMBED_VICTORY_HASH");

/// `larp.exe`, the bundled open runtime, embedded separately when
/// `VIKIT_EMBED_LARP` is set at build time.
#[cfg(vikit_embedded_larp)]
const EMBEDDED_LARP: &[u8] = include_bytes!(env!("VIKIT_EMBED_LARP_PATH"));
#[cfg(vikit_embedded_larp)]
const EMBEDDED_LARP_HASH: &str = env!("VIKIT_EMBED_LARP_HASH");

/// The Agility SDK 621 runtime (`D3D12Core.dll`) `larp` loads from
/// `D3D12\` beside its executable.
#[cfg(vikit_embedded_d3d12_core)]
const EMBEDDED_D3D12_CORE: &[u8] = include_bytes!(env!("VIKIT_EMBED_D3D12_CORE_PATH"));
#[cfg(vikit_embedded_d3d12_core)]
const EMBEDDED_D3D12_CORE_HASH: &str = env!("VIKIT_EMBED_D3D12_CORE_HASH");

/// The official `SDL3.dll` build `larp` loads for DualShock/DualSense pads.
#[cfg(vikit_embedded_sdl3)]
const EMBEDDED_SDL3: &[u8] = include_bytes!(env!("VIKIT_EMBED_SDL3_PATH"));
#[cfg(vikit_embedded_sdl3)]
const EMBEDDED_SDL3_HASH: &str = env!("VIKIT_EMBED_SDL3_HASH");

/// The replacement-shader folder `larp run` requires beside its executable,
/// bundled at build time. Without it a standalone launcher cannot start a
/// title, so it is extracted with the runtime.
#[cfg(vikit_embedded_shader_replace)]
const EMBEDDED_SHADER_REPLACE: &[u8] = include_bytes!(env!("VIKIT_EMBED_SHADER_REPLACE_PATH"));
#[cfg(vikit_embedded_shader_replace)]
const EMBEDDED_SHADER_REPLACE_HASH: &str = env!("VIKIT_EMBED_SHADER_REPLACE_HASH");

/// The rights-cleared Title Pack and its compile-time SHA-256 manifest.
#[cfg(vikit_embedded_title_pack)]
const EMBEDDED_TITLE_PACK: &[u8] = include_bytes!(env!("VIKIT_EMBED_TITLE_PACK_PATH"));
#[cfg(vikit_embedded_title_pack)]
const EMBEDDED_TITLE_PACK_HASH: &str = env!("VIKIT_EMBED_TITLE_PACK_HASH");
#[cfg(vikit_embedded_title_pack)]
const EMBEDDED_TITLE_PACK_MANIFEST: &str = include_str!(env!("VIKIT_EMBED_TITLE_PACK_MANIFEST"));

/// The licences and notices bundled with the runtime and pack.
#[cfg(vikit_embedded_notices)]
#[allow(dead_code)]
const EMBEDDED_NOTICES: &[u8] = include_bytes!(env!("VIKIT_EMBED_NOTICES_PATH"));
#[cfg(vikit_embedded_notices)]
#[allow(dead_code)]
const EMBEDDED_NOTICES_HASH: &str = env!("VIKIT_EMBED_NOTICES_HASH");

/// The compile-time manifest of every embedded component.
const BUNDLE_MANIFEST: &str = include_str!(env!("VIKIT_BUNDLE_MANIFEST"));

pub fn bundle_manifest() -> &'static str {
    BUNDLE_MANIFEST
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
struct EmbeddedPackFile {
    path: String,
    size: u64,
    sha256: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Deserialize)]
struct EmbeddedPackManifest {
    format: u32,
    pack_version: String,
    pack_digest: String,
    supported_executables: Vec<String>,
    files: Vec<EmbeddedPackFile>,
}

#[cfg(vikit_embedded_title_pack)]
fn embedded_pack_manifest() -> Result<EmbeddedPackManifest, String> {
    let manifest: EmbeddedPackManifest = serde_json::from_str(EMBEDDED_TITLE_PACK_MANIFEST)
        .map_err(|e| format!("embedded Title Pack manifest is invalid: {e}"))?;
    if manifest.format != 1 {
        return Err(format!(
            "embedded Title Pack manifest format {} is not supported",
            manifest.format
        ));
    }
    if manifest.pack_digest != EMBEDDED_TITLE_PACK_HASH {
        return Err("embedded Title Pack manifest digest does not match the payload".into());
    }
    Ok(manifest)
}

#[cfg(not(vikit_embedded_title_pack))]
fn embedded_pack_manifest() -> Result<EmbeddedPackManifest, String> {
    Err("this launcher was built without an embedded Title Pack".into())
}

/// The executable identities the bundled pack supports (SHA-256).
pub fn supported_title_executables() -> Vec<String> {
    embedded_pack_manifest()
        .map(|m| m.supported_executables)
        .unwrap_or_default()
}

#[allow(dead_code)]
fn pack_root() -> PathBuf {
    default_config_dir().join("packs")
}

/// Extract, verify and return the bundled Title Pack for `exe_sha256`.
/// Extraction is staged beside the final directory and atomically renamed;
/// every file is checked against the compile-time SHA-256 manifest before
/// the pack is used.
pub fn ensure_embedded_title_pack(exe_sha256: &str) -> Result<PathBuf, String> {
    #[cfg(vikit_embedded_title_pack)]
    {
        let manifest = embedded_pack_manifest()?;
        let supported = manifest
            .supported_executables
            .iter()
            .any(|hash| hash.eq_ignore_ascii_case(exe_sha256));
        if !supported {
            return Err(format!(
                "this launcher has no bundled Title Pack for the selected game build (SHA-256 {exe_sha256}); supported: {}",
                manifest.supported_executables.join(", ")
            ));
        }
        let root = pack_root();
        std::fs::create_dir_all(&root).map_err(|e| format!("creating {}: {e}", root.display()))?;
        let final_dir = root.join(&manifest.pack_digest);
        if verify_pack_dir(&final_dir, &manifest).is_ok() {
            return Ok(final_dir);
        }
        let _lock = PackLock::acquire(&root)?;
        if verify_pack_dir(&final_dir, &manifest).is_ok() {
            return Ok(final_dir);
        }
        let staging = root.join(format!(
            ".staging-{}-{}",
            std::process::id(),
            &manifest.pack_digest[..12.min(manifest.pack_digest.len())]
        ));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)
            .map_err(|e| format!("creating {}: {e}", staging.display()))?;
        extract_pack_bundle(EMBEDDED_TITLE_PACK, &staging)?;
        verify_pack_dir(&staging, &manifest)?;
        if final_dir.exists() {
            if verify_pack_dir(&final_dir, &manifest).is_ok() {
                let _ = std::fs::remove_dir_all(&staging);
                return Ok(final_dir);
            }
            let _ = std::fs::remove_dir_all(&final_dir);
        }
        std::fs::rename(&staging, &final_dir).map_err(|e| {
            let _ = std::fs::remove_dir_all(&staging);
            format!("publishing Title Pack {}: {e}", final_dir.display())
        })?;
        verify_pack_dir(&final_dir, &manifest)?;
        Ok(final_dir)
    }
    #[cfg(not(vikit_embedded_title_pack))]
    {
        let _ = exe_sha256;
        Err("this launcher was built without an embedded Title Pack".into())
    }
}

#[allow(dead_code)]
fn verify_pack_dir(dir: &Path, manifest: &EmbeddedPackManifest) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("Title Pack {} does not exist", dir.display()));
    }
    for file in &manifest.files {
        let path = dir.join(&file.path);
        let meta = path
            .metadata()
            .map_err(|e| format!("Title Pack file {}: {e}", path.display()))?;
        if !meta.is_file() || meta.len() != file.size {
            return Err(format!(
                "Title Pack file {} has the wrong size (expected {}, got {})",
                path.display(),
                file.size,
                meta.len()
            ));
        }
        let actual = crate::sha256::sha256_file(&path)?;
        if !actual.eq_ignore_ascii_case(&file.sha256) {
            return Err(format!(
                "Title Pack file {} failed SHA-256 verification",
                path.display()
            ));
        }
    }
    for required in [
        "profile.json",
        "shader-rules.json",
        "shader-replace",
        "pipeline-recipes/manifest.json",
    ] {
        if !dir.join(required).exists() {
            return Err(format!(
                "Title Pack {} is missing {required}",
                dir.display()
            ));
        }
    }
    Ok(())
}

#[allow(dead_code)]
fn extract_pack_bundle(bytes: &[u8], dir: &Path) -> Result<(), String> {
    if !bytes.starts_with(b"LARPTP01") {
        return Err("embedded Title Pack has an unknown format".into());
    }
    let mut at = 8usize;
    if bytes.len() < 12 {
        return Err("embedded Title Pack is truncated".into());
    }
    let count = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    at += 4;
    for _ in 0..count {
        if at + 12 > bytes.len() {
            return Err("embedded Title Pack ends in a header".into());
        }
        let name_len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let data_len = u64::from_le_bytes(bytes[at + 4..at + 12].try_into().unwrap()) as usize;
        at += 12;
        if name_len == 0 || name_len > 4096 || at + name_len > bytes.len() {
            return Err("embedded Title Pack has a bad file name".into());
        }
        let name = std::str::from_utf8(&bytes[at..at + name_len])
            .map_err(|_| "embedded Title Pack has a non-UTF-8 file name")?
            .replace('\\', "/");
        at += name_len;
        if data_len > bytes.len() - at {
            return Err("embedded Title Pack ends inside a file".into());
        }
        let data = &bytes[at..at + data_len];
        at += data_len;
        if name.starts_with('/')
            || name
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || name.contains(':')
        {
            return Err(format!("embedded Title Pack names an unsafe path: {name}"));
        }
        let path = dir.join(&name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, data).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("installing {}: {e}", path.display()))?;
    }
    if at != bytes.len() {
        return Err("embedded Title Pack has trailing bytes".into());
    }
    Ok(())
}

#[allow(dead_code)]
struct PackLock {
    path: PathBuf,
}

impl PackLock {
    #[allow(dead_code)]
    fn acquire(root: &Path) -> Result<PackLock, String> {
        let path = root.join(".pack.lock");
        for _ in 0..300 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(PackLock { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if path
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(600))
                    {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(e) => return Err(format!("locking {}: {e}", path.display())),
            }
        }
        Err(format!(
            "another launcher instance kept {} locked for too long",
            path.display()
        ))
    }
}

impl Drop for PackLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Extract the bundled notices once, beside the runtime.
#[allow(dead_code)]
pub fn ensure_embedded_notices(dir: &Path) -> Result<PathBuf, String> {
    #[cfg(vikit_embedded_notices)]
    {
        let dest = dir.join("notices");
        if dest.is_dir()
            && std::fs::read_to_string(dir.join("notices.sha256"))
                .is_ok_and(|t| t.trim() == EMBEDDED_NOTICES_HASH)
        {
            return Ok(dest);
        }
        std::fs::create_dir_all(&dest).map_err(|e| format!("creating {}: {e}", dest.display()))?;
        extract_flat_bundle(EMBEDDED_NOTICES, b"LARPNT01", &dest)?;
        std::fs::write(
            dir.join("notices.sha256"),
            format!("{EMBEDDED_NOTICES_HASH}\n"),
        )
        .map_err(|e| format!("writing notices stamp: {e}"))?;
        Ok(dest)
    }
    #[cfg(not(vikit_embedded_notices))]
    {
        let _ = dir;
        Err("this launcher was built without bundled notices".into())
    }
}

#[allow(dead_code)]
fn extract_flat_bundle(bytes: &[u8], magic: &[u8; 8], dir: &Path) -> Result<(), String> {
    if !bytes.starts_with(magic) {
        return Err("embedded bundle has an unknown format".into());
    }
    if bytes.len() < 12 {
        return Err("embedded bundle is truncated".into());
    }
    let count = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut at = 12usize;
    for _ in 0..count {
        if at + 12 > bytes.len() {
            return Err("embedded bundle ends in a header".into());
        }
        let name_len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let data_len = u64::from_le_bytes(bytes[at + 4..at + 12].try_into().unwrap()) as usize;
        at += 12;
        if name_len == 0 || name_len > 4096 || at + name_len > bytes.len() {
            return Err("embedded bundle has a bad file name".into());
        }
        let name = std::str::from_utf8(&bytes[at..at + name_len])
            .map_err(|_| "embedded bundle has a non-UTF-8 file name")?
            .replace('\\', "/");
        at += name_len;
        if data_len > bytes.len() - at {
            return Err("embedded bundle ends inside a file".into());
        }
        let data = &bytes[at..at + data_len];
        at += data_len;
        if name.starts_with('/')
            || name
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || name.contains(':')
        {
            return Err(format!("embedded bundle names an unsafe path: {name}"));
        }
        let path = dir.join(&name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        std::fs::write(&path, data).map_err(|e| format!("writing {}: {e}", path.display()))?;
    }
    Ok(())
}

pub fn has_embedded_victory() -> bool {
    cfg!(vikit_embedded_victory) || cfg!(vikit_embedded_larp)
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

#[cfg(vikit_embedded_larp)]
fn ensure_embedded_larp() -> Result<PathBuf, String> {
    let dir = default_config_dir().join("runtime-larp");
    let runtime = extract_embedded_to(&dir, EMBEDDED_LARP_HASH, EMBEDDED_LARP)?;
    // A standalone release must not launch with a missing companion: the
    // runtime would fail later with a less actionable error.
    embedded_d3d12_core(&dir)?;
    embedded_sdl3(&dir)?;
    let _ = embedded_shader_replace(&dir);
    let _ = ensure_embedded_notices(&dir);
    Ok(runtime)
}

#[cfg(not(vikit_embedded_larp))]
fn ensure_embedded_larp() -> Result<PathBuf, String> {
    Err("this launcher was built without an embedded larp runtime".into())
}

/// Extract the embedded runtime and verify every required companion. Used
/// by job creation before a preparation starts.
pub fn ensure_embedded_runtime() -> Result<PathBuf, String> {
    ensure_embedded_larp()
}

#[cfg(any(
    vikit_embedded_victory,
    vikit_embedded_larp,
    vikit_embedded_victory_diag,
    test
))]
fn extract_embedded_to(dir: &Path, hash: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    // Name the file after the runtime it holds, so detection by file name
    // (`is_larp_runtime`) keeps working for the embedded binary.
    let stem = if contains_bytes(bytes, b"LARP_UPSCALER") {
        "larp"
    } else {
        "victory"
    };
    let name = format!("{stem}-{hash}.exe");
    let dest = dir.join(&name);
    let verified = |path: &Path| {
        path.metadata()
            .map(|m| m.is_file() && m.len() == bytes.len() as u64)
            .unwrap_or(false)
            && crate::sha256::sha256_file(path)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(hash))
    };
    let already_ok = verified(&dest);
    if !already_ok {
        let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
        if let Err(err) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            if !verified(&dest) {
                return Err(format!("installing {}: {err}", dest.display()));
            }
        }
    }
    if !verified(&dest) {
        return Err(format!(
            "{} failed SHA-256 verification after extraction",
            dest.display()
        ));
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path == dest {
                continue;
            }
            if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                if (fname.starts_with("victory-") || fname.starts_with("larp-"))
                    && fname.ends_with(".exe")
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    Ok(dest)
}

/// The runtime and the SDK files an embedded `larp` needs beside it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddedRuntimeAssets {
    /// The extracted (or provided) runtime executable.
    pub runtime: Option<PathBuf>,
    /// `<runtime dir>\D3D12\D3D12Core.dll`, when this build embeds it.
    pub d3d12_core: Option<PathBuf>,
    /// `<runtime dir>\SDL3.dll`, when this build embeds it.
    pub sdl3: Option<PathBuf>,
}

/// `D3D12\D3D12Core.dll` beside `dir`, extracted first when this build embeds
/// it. `d3d12SDKLayers.dll` is optional and never embedded.
#[cfg(vikit_embedded_d3d12_core)]
fn embedded_d3d12_core(dir: &Path) -> Result<PathBuf, String> {
    extract_embedded_named(
        &dir.join("D3D12"),
        "D3D12Core.dll",
        EMBEDDED_D3D12_CORE_HASH,
        EMBEDDED_D3D12_CORE,
    )
    .map_err(|err| format!("could not extract embedded D3D12Core.dll: {err}"))
}

#[cfg(not(vikit_embedded_d3d12_core))]
fn embedded_d3d12_core(_dir: &Path) -> Result<PathBuf, String> {
    Err("this launcher was built without the Agility D3D12Core.dll".into())
}

/// `SDL3.dll` beside `dir`, extracted first when this build embeds it.
#[cfg(vikit_embedded_sdl3)]
fn embedded_sdl3(dir: &Path) -> Result<PathBuf, String> {
    extract_embedded_named(dir, "SDL3.dll", EMBEDDED_SDL3_HASH, EMBEDDED_SDL3)
        .map_err(|err| format!("could not extract embedded SDL3.dll: {err}"))
}

#[cfg(not(vikit_embedded_sdl3))]
fn embedded_sdl3(_dir: &Path) -> Result<PathBuf, String> {
    Err("this launcher was built without SDL3.dll".into())
}

/// `<runtime dir>\shader-replace`, written first when this build embeds the
/// replacements. `larp run` and `translate` stop without it.
#[cfg(vikit_embedded_shader_replace)]
#[cfg_attr(not(vikit_embedded_larp), allow(dead_code))]
fn embedded_shader_replace(dir: &Path) -> Option<PathBuf> {
    extract_shader_replace(dir, EMBEDDED_SHADER_REPLACE_HASH, EMBEDDED_SHADER_REPLACE)
        .map_err(|err| eprintln!("could not extract embedded shader-replace folder: {err}"))
        .ok()
}

#[cfg(not(vikit_embedded_shader_replace))]
#[allow(dead_code)]
fn embedded_shader_replace(_dir: &Path) -> Option<PathBuf> {
    None
}

/// Extracts an embedded DLL under its real name (the loader looks it up by
/// that name) and stamps the build hash beside it, so a newer embedded file
/// replaces an older one without hashing the DLL on every launch. Old
/// versioned copies are pruned; user-supplied neighbours (`d3d12SDKLayers.dll`)
/// are left alone.
#[cfg(any(vikit_embedded_d3d12_core, vikit_embedded_sdl3, test))]
fn extract_embedded_named(
    dir: &Path,
    name: &str,
    hash: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let dest = dir.join(name);
    let verified = |path: &Path| {
        path.metadata()
            .map(|m| m.is_file() && m.len() == bytes.len() as u64)
            .unwrap_or(false)
            && crate::sha256::sha256_file(path)
                .is_ok_and(|actual| actual.eq_ignore_ascii_case(hash))
    };
    if !verified(&dest) {
        let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
        if let Err(err) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            if !verified(&dest) {
                return Err(format!("installing {}: {err}", dest.display()));
            }
        }
    }
    if !verified(&dest) {
        return Err(format!(
            "{} failed SHA-256 verification after extraction",
            dest.display()
        ));
    }
    prune_stale_extracted(dir, name);
    Ok(dest)
}

/// Writes the bundled replacement-shader files into `<dir>\shader-replace`.
/// `larp` stops at its start without that folder, so a standalone launcher
/// must provide it. The bundle is read once; a stamp skips the work on later
/// starts. Names are top-level only and refuse separators or `..`.
#[cfg(any(vikit_embedded_shader_replace, test))]
fn extract_shader_replace(dir: &Path, hash: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let dest = dir.join("shader-replace");
    let stamp = dir.join("shader-replace.bundle.sha256");
    if dest.is_dir() && std::fs::read_to_string(&stamp).is_ok_and(|t| t.trim() == hash) {
        return Ok(dest);
    }
    std::fs::create_dir_all(&dest).map_err(|e| format!("creating {}: {e}", dest.display()))?;
    extract_flat_bundle(bytes, b"LARPSR01", &dest)?;
    let _ = std::fs::write(&stamp, format!("{hash}\n"));
    Ok(dest)
}

/// Removes older extracted copies of `name` (`<stem>-<hash>.<ext>`) and
/// interrupted writes (`<name>.<pid>.tmp`), keeping the live file.
#[cfg(any(vikit_embedded_d3d12_core, vikit_embedded_sdl3, test))]
fn prune_stale_extracted(dir: &Path, name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let stem_prefix = format!("{}-", stem.to_ascii_lowercase());
    let ext_suffix = format!(".{}", ext.to_ascii_lowercase());
    let stamp_suffix = format!("{ext_suffix}.fnv");
    let tmp_prefix = format!("{}.", name.to_ascii_lowercase());
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname == name {
            continue;
        }
        let lower = fname.to_ascii_lowercase();
        let versioned = lower.starts_with(&stem_prefix) && lower.ends_with(&ext_suffix);
        let stale_stamp = lower.starts_with(&stem_prefix) && lower.ends_with(&stamp_suffix);
        let interrupted = lower.starts_with(&tmp_prefix) && lower.ends_with(".tmp");
        if versioned || stale_stamp || interrupted {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Extracts the embedded runtime and its SDK companions, returning the paths
/// (`None` for a build without `VIKIT_EMBED_LARP`). The extracted runtime is
/// already preferred by [`auto_detect_victory`]; this exposes the companions
/// to callers that report them.
pub fn embedded_runtime_assets() -> EmbeddedRuntimeAssets {
    let runtime = ensure_embedded_larp().ok();
    let dir = runtime
        .clone()
        .unwrap_or_else(|| default_config_dir().join("runtime-larp"));
    EmbeddedRuntimeAssets {
        runtime,
        d3d12_core: embedded_d3d12_core(&dir).ok(),
        sdl3: embedded_sdl3(&dir).ok(),
    }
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeCapabilities {
    pub exists: bool,
    pub size_bytes: Option<u64>,
    pub modified_at: Option<u64>,
    pub runtime_id: Option<String>,
    pub supports_load_dlls: bool,
    pub supports_viper: bool,
    /// The binary is our bundled `larp` runtime (`LARP_*` switches).
    pub supports_larp: bool,
    pub supports_dlss: bool,
    pub supports_fsr: bool,
    pub supports_rt: bool,
    pub has_dxgi_proxy: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatusEntry {
    pub id: Option<String>,
    pub name: String,
    pub path: Option<PathBuf>,
    pub cache_dir: PathBuf,
    pub is_builtin: bool,
    pub is_active: bool,
    pub notes: String,
    pub capabilities: RuntimeCapabilities,
}

/// Scans a runtime binary for feature markers (`VICTORY_LOAD_DLLS`, `VICTORY_DLSS`,
/// `VICTORY_RT_NATIVE`) and checks whether a `dxgi.dll` proxy sits beside it.
pub fn probe_runtime_capabilities(path: &Path) -> RuntimeCapabilities {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    type ProbeKey = (PathBuf, u64, u128);
    static CACHE: OnceLock<Mutex<HashMap<ProbeKey, RuntimeCapabilities>>> = OnceLock::new();

    let meta = match std::fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        _ => return RuntimeCapabilities::default(),
    };
    let size = meta.len();
    let size_bytes = Some(size);
    let modified_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let modified_at = Some((modified_nanos / 1_000_000_000) as u64);
    let has_dxgi_proxy = path
        .parent()
        .map(|dir| dir.join("dxgi.dll").is_file())
        .unwrap_or(false);

    let key = (path.to_path_buf(), size, modified_nanos);
    if let Ok(guard) = CACHE.get_or_init(|| Mutex::new(HashMap::new())).lock() {
        if let Some(cached) = guard.get(&key) {
            let mut out = cached.clone();
            out.has_dxgi_proxy = has_dxgi_proxy;
            return out;
        }
    }

    let mut caps = RuntimeCapabilities {
        exists: true,
        size_bytes,
        modified_at,
        runtime_id: runtime_id(path),
        supports_load_dlls: false,
        supports_viper: false,
        supports_larp: false,
        supports_dlss: false,
        supports_fsr: false,
        supports_rt: false,
        has_dxgi_proxy,
    };

    const MAX_SCAN: usize = 64 * 1024 * 1024;
    const CHUNK: usize = 512 * 1024;
    const OVERLAP: usize = 64;
    let Ok(mut file) = std::fs::File::open(path) else {
        return caps;
    };
    use std::io::Read;
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut carry = 0usize;
    let mut scanned = 0usize;
    while scanned < MAX_SCAN {
        let Ok(n) = file.read(&mut buf[carry..carry + CHUNK]) else {
            break;
        };
        if n == 0 {
            break;
        }
        let slice = &buf[..carry + n];
        if !caps.supports_load_dlls
            && (contains_bytes(slice, b"VICTORY_LOAD_DLLS")
                || contains_bytes(slice, b"LARP_LOAD_DLLS")
                || contains_bytes(slice, b"victory_on_title_mapped")
                || contains_bytes(slice, b"larp_on_title_mapped"))
        {
            caps.supports_load_dlls = true;
        }
        if !caps.supports_viper
            && (contains_bytes(slice, b"LARP_TITLE_BASE_BLAKE3")
                || contains_bytes(slice, b"LARP_TITLE_SOURCE_EXE"))
        {
            caps.supports_viper = true;
        }
        if !caps.supports_larp && contains_bytes(slice, b"LARP_UPSCALER") {
            caps.supports_larp = true;
            // `larp` has DLSS and FSR under one switch.
            caps.supports_dlss = true;
            caps.supports_fsr = true;
        }
        if !caps.supports_dlss
            && (contains_bytes(slice, b"VICTORY_DLSS")
                || contains_bytes(slice, b"LARP_DLSS_PATH")
                || contains_bytes(slice, b"LARP_UPSCALER"))
        {
            caps.supports_dlss = true;
        }
        if !caps.supports_fsr
            && (contains_bytes(slice, b"VICTORY_FSR_DIR")
                || contains_bytes(slice, b"LARP_FSR_PATH")
                || contains_bytes(slice, b"amd_fidelityfx_loader_dx12"))
        {
            caps.supports_fsr = true;
        }
        if !caps.supports_rt
            && (contains_bytes(slice, b"VICTORY_RT_NATIVE")
                || contains_bytes(slice, b"VICTORY_RT_DXR")
                || contains_bytes(slice, b"LARP_RT")
                || contains_bytes(slice, b"bvh"))
        {
            caps.supports_rt = true;
        }
        if caps.supports_load_dlls
            && caps.supports_viper
            && caps.supports_dlss
            && caps.supports_fsr
            && caps.supports_rt
            && caps.supports_larp
        {
            break;
        }
        scanned += n;
        let keep = (carry + n).min(OVERLAP);
        buf.copy_within((carry + n - keep)..(carry + n), 0);
        carry = keep;
    }
    // Victory's existing Viper workflow predates explicit canonical-image
    // markers; keep it enabled. Larp must advertise the new metadata contract.
    if !caps.supports_larp && caps.supports_load_dlls {
        caps.supports_viper = true;
    }
    if let Ok(mut guard) = CACHE.get_or_init(|| Mutex::new(HashMap::new())).lock() {
        guard.insert(key, caps.clone());
    }
    caps
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Whether `path` is the bundled `larp` runtime: its name says so, or its
/// bytes carry `LARP_UPSCALER` (an embedded copy keeps its marker even if
/// the extracted file is named after a hash).
pub fn is_larp_runtime(path: &Path) -> bool {
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().contains("larp"));
    named || probe_runtime_capabilities(path).supports_larp
}

/// Resolves the effective runtime executable and optional `RuntimeProfile`
/// for a game (per-game override -> global active runtime -> built-in/default).
pub fn resolve_runtime_for_game(
    settings: &GlobalSettings,
    game: Option<&GameEntry>,
) -> Option<(PathBuf, Option<RuntimeProfile>)> {
    let wanted_id = game
        .and_then(|g| g.runtime_override.as_deref())
        .or(settings.active_runtime_id.as_deref());
    if let Some(id) = wanted_id {
        if let Some(profile) = settings.runtimes.iter().find(|r| r.id == id) {
            if profile.path.is_file() {
                return Some((profile.path.clone(), Some(profile.clone())));
            }
        }
    }
    resolve_victory_path(settings).map(|path| (path, None))
}

pub fn list_runtime_statuses(settings: &GlobalSettings) -> Vec<RuntimeStatusEntry> {
    let mut out = Vec::new();
    let default_path = resolve_victory_path(settings);
    let default_caps = default_path
        .as_deref()
        .map(probe_runtime_capabilities)
        .unwrap_or_default();
    let default_name = if default_caps.supports_larp {
        "Bundled LARP Runtime".to_string()
    } else if has_embedded_victory() && settings.victory_path.as_ref().is_none_or(|p| !p.is_file())
    {
        "Built-in VIKit Runtime".to_string()
    } else if settings.victory_path.is_some() {
        "Default Runtime (Custom Path)".to_string()
    } else {
        "Default VIKit Runtime".to_string()
    };
    out.push(RuntimeStatusEntry {
        id: None,
        name: default_name,
        path: default_path,
        cache_dir: effective_cache_dir(settings),
        is_builtin: true,
        is_active: settings.active_runtime_id.is_none(),
        notes: "Primary launcher runtime and default shader cache.".into(),
        capabilities: default_caps,
    });
    for profile in &settings.runtimes {
        out.push(RuntimeStatusEntry {
            id: Some(profile.id.clone()),
            name: profile.name.clone(),
            path: Some(profile.path.clone()),
            cache_dir: effective_cache_dir_for_runtime(settings, Some(profile)),
            is_builtin: false,
            is_active: settings.active_runtime_id.as_deref() == Some(profile.id.as_str()),
            notes: profile.notes.clone(),
            capabilities: probe_runtime_capabilities(&profile.path),
        });
    }
    out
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
            // The bundled runtime first; a custom `victory.exe` beside the
            // launcher still works for older profiles.
            for name in ["larp.exe", "victory.exe"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Some(dev) = dev_larp_binary() {
        return Some(dev);
    }
    ensure_embedded_larp().ok().or_else(ensure_embedded_victory)
}

/// The `larp.exe` this source tree builds, for a launcher run from the
/// repository (`VIKIT_LARP_PATH` overrides it).
fn dev_larp_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("VIKIT_LARP_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(path);
    }
    let mut candidates = vec![
        // `larp-core` beside the working directory (repository root).
        PathBuf::from("larp-core/target/release/larp.exe"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // `launcher/src-tauri/target/release` -> `larp-core`.
            candidates.push(dir.join("../../../../larp-core/target/release/larp.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

pub fn victory_validation(settings: &GlobalSettings) -> VictoryStatus {
    let configured = settings.victory_path.clone();
    let detected = auto_detect_victory();
    let resolved = resolve_victory_path(settings);
    let embedded = has_embedded_victory()
        && configured.as_ref().is_none_or(|p| !p.is_file())
        && resolved.is_some();
    // Companions only exist beside an extracted embedded runtime; a custom
    // path or a dev `larp.exe` provides its own.
    let extracted_dir = default_config_dir().join("runtime-larp");
    let assets = if resolved
        .as_deref()
        .is_some_and(|path| path.starts_with(&extracted_dir))
    {
        embedded_runtime_assets()
    } else {
        EmbeddedRuntimeAssets::default()
    };
    VictoryStatus {
        configured,
        detected,
        resolved: resolved.clone(),
        available: resolved.is_some(),
        embedded,
        diagnostics: resolve_victory_diag_path(),
        embedded_d3d12_core: assets.d3d12_core,
        embedded_sdl3: assets.sdl3,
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
    /// The extracted Agility SDK DLL beside an embedded runtime.
    pub embedded_d3d12_core: Option<PathBuf>,
    /// The extracted SDL3 DLL beside an embedded runtime.
    pub embedded_sdl3: Option<PathBuf>,
}

/// Copies optional companion files placed in a `companion` folder beside the
/// launcher (or beside the launcher itself) next to victory.exe. Existing
/// newer files beside victory.exe are left untouched.
pub fn sync_companion_files(victory: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    // These companions are the VIKit victory runtime's own hooks (an XInput
    // proxy, its HUD and placement data); the bundled larp runtime uses its
    // own input/haptics and must not get them.
    if is_larp_runtime(victory) {
        return notes;
    }
    const NAMES: &[&str] = &["xinput1_4.dll", "vikit-hud.exe", "placement.json"];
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

fn should_skip_scan_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".git"
            | "node_modules"
            | "target"
            | ".vikit-mods"
            | "third_party"
            | "__pycache__"
            | ".venv"
            | "$recycle.bin"
            | "system volume information"
            | "windows"
            | "programdata"
    )
}

/// Checks whether a PE executable imports Xbox Series / GDK / D3D12.X runtime
/// DLLs so folder scanning never picks up random PC tools or helper binaries.
fn has_console_runtime_imports(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 2];
    if file.read_exact(&mut header).is_err() || &header != b"MZ" {
        return false;
    }
    const MARKERS: &[&[u8]] = &[
        b"d3d12_xs.dll",
        b"d3d12_x.dll",
        b"xg_xs.dll",
        b"xg_x.dll",
        b"xmem.dll",
        b"dstorage_xs.dll",
        b"dstorage_x.dll",
        b"xgameplatform.dll",
        b"acphal.dll",
    ];
    const MAX_SCAN: usize = 32 * 1024 * 1024;
    const CHUNK: usize = 512 * 1024;
    const OVERLAP: usize = 32;
    let mut buf = vec![0u8; CHUNK + OVERLAP];
    let mut carry = 0usize;
    let mut scanned = 0usize;
    while scanned < MAX_SCAN {
        let Ok(n) = file.read(&mut buf[carry..carry + CHUNK]) else {
            break;
        };
        if n == 0 {
            break;
        }
        let slice = &mut buf[..carry + n];
        for b in slice.iter_mut() {
            *b = b.to_ascii_lowercase();
        }
        if MARKERS.iter().any(|m| contains_bytes(slice, m)) {
            return true;
        }
        scanned += n;
        let keep = (carry + n).min(OVERLAP);
        buf.copy_within((carry + n - keep)..(carry + n), 0);
        carry = keep;
    }
    false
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
        .filter_entry(|e| {
            e.depth() == 0
                || !e.file_type().is_dir()
                || e.file_name()
                    .to_str()
                    .is_none_or(|name| !should_skip_scan_dir(name))
        })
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
        if !from_manifest && !has_console_runtime_imports(path) {
            continue;
        }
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

    fn digest(bytes: &[u8]) -> String {
        let mut hash = crate::sha256::Sha256::new();
        hash.update(bytes);
        hash.finalize_hex()
    }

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
        let old_hash = digest(b"old-runtime");
        let new_hash = digest(b"new-runtime-bytes");
        let old = extract_embedded_to(&root, &old_hash, b"old-runtime").unwrap();
        assert!(old.is_file());
        let newer = extract_embedded_to(&root, &new_hash, b"new-runtime-bytes").unwrap();
        assert!(newer.is_file());
        assert_eq!(std::fs::read(&newer).unwrap(), b"new-runtime-bytes");
        assert!(!old.exists(), "stale embedded runtime should be pruned");
        let reused = extract_embedded_to(&root, &new_hash, b"new-runtime-bytes").unwrap();
        assert_eq!(reused, newer);
        assert!(extract_embedded_to(&root, &"0".repeat(64), b"bad-hash").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_embedded_named_uses_real_name_stamps_and_prunes_stale_copies() {
        let root = std::env::temp_dir().join(format!(
            "vikit-launcher-named-embed-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("D3D12");
        std::fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("D3D12Core-0000000000000001.dll");
        std::fs::write(&stale, b"old-core").unwrap();
        let stale_stamp = dir.join("D3D12Core-0000000000000001.dll.fnv");
        std::fs::write(&stale_stamp, b"old\n").unwrap();
        let layers = dir.join("d3d12SDKLayers.dll");
        std::fs::write(&layers, b"debug-layer").unwrap();
        let interrupted = dir.join("D3D12Core.dll.999.tmp");
        std::fs::write(&interrupted, b"partial").unwrap();

        let first_hash = digest(b"core-v1");
        let new_hash = digest(b"core-v2-longer");
        let first = extract_embedded_named(&dir, "D3D12Core.dll", &first_hash, b"core-v1").unwrap();
        assert_eq!(first, dir.join("D3D12Core.dll"));
        assert_eq!(std::fs::read(&first).unwrap(), b"core-v1");
        assert!(!stale.exists(), "versioned stale copies are pruned");
        assert!(!stale_stamp.exists(), "stale version stamps are pruned");
        assert!(!interrupted.exists(), "interrupted writes are pruned");
        assert!(layers.exists(), "user-supplied layers DLL is untouched");

        // Same hash and size: the extracted file is reused.
        let reused =
            extract_embedded_named(&dir, "D3D12Core.dll", &first_hash, b"core-v1").unwrap();
        assert_eq!(reused, first);

        // A new embedded build replaces the old file under the same name.
        let upgraded =
            extract_embedded_named(&dir, "D3D12Core.dll", &new_hash, b"core-v2-longer").unwrap();
        assert_eq!(std::fs::read(&upgraded).unwrap(), b"core-v2-longer");
        assert!(extract_embedded_named(&dir, "bad.dll", &"0".repeat(64), b"bad-hash").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn shader_replace_bundle(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut blob = b"LARPSR01".to_vec();
        blob.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (name, data) in files {
            blob.extend_from_slice(&(name.len() as u32).to_le_bytes());
            blob.extend_from_slice(&(data.len() as u64).to_le_bytes());
            blob.extend_from_slice(name.as_bytes());
            blob.extend_from_slice(data);
        }
        blob
    }

    #[test]
    fn embedded_shader_replace_is_written_reused_and_refreshed() {
        let root = std::env::temp_dir().join(format!(
            "vikit-launcher-shader-replace-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let bundle = shader_replace_bundle(&[
            ("0123456789abcdef.vertex.dxil", b"vertex-shader"),
            ("0123456789abcdef.pixel.views", b"views"),
        ]);
        let dir = extract_shader_replace(&root, "h1", &bundle).unwrap();
        assert_eq!(
            std::fs::read(dir.join("0123456789abcdef.vertex.dxil")).unwrap(),
            b"vertex-shader"
        );

        // Same stamp: a user's edit survives (no rewrite on every launch).
        std::fs::write(dir.join("0123456789abcdef.pixel.views"), b"edited").unwrap();
        let again = extract_shader_replace(&root, "h1", &bundle).unwrap();
        assert_eq!(again, dir);
        assert_eq!(
            std::fs::read(dir.join("0123456789abcdef.pixel.views")).unwrap(),
            b"edited"
        );

        // A new bundle replaces the files under the same stamp name.
        let newer = shader_replace_bundle(&[("0123456789abcdef.pixel.views", b"new-views")]);
        extract_shader_replace(&root, "h2", &newer).unwrap();
        assert_eq!(
            std::fs::read(dir.join("0123456789abcdef.pixel.views")).unwrap(),
            b"new-views"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compile_time_bundle_manifest_is_complete_and_hashed() {
        let manifest: serde_json::Value =
            serde_json::from_str(BUNDLE_MANIFEST).expect("bundle manifest JSON");
        assert_eq!(manifest["format"], 1);
        assert_eq!(manifest["product"], "vikit-launcher");
        let components = manifest["components"].as_array().unwrap();
        for component in components {
            assert!(component["name"].as_str().is_some());
            let hash = component["sha256"].as_str().unwrap();
            assert_eq!(hash.len(), 64, "component hash is SHA-256");
        }
        if cfg!(vikit_embedded_title_pack) {
            assert!(components
                .iter()
                .any(|c| c["name"] == "VIKIT_EMBED_TITLE_PACK"));
        }
    }

    #[test]
    fn shader_replace_bundle_refuses_traversal_names() {
        let root = std::env::temp_dir().join(format!(
            "vikit-launcher-shader-replace-bad-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let bad = shader_replace_bundle(&[("..\\escape.dxil", b"x")]);
        assert!(extract_shader_replace(&root, "h", &bad).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn larp_runtime_never_gets_victory_only_companions() {
        let root = std::env::temp_dir().join(format!(
            "vikit-launcher-larp-companions-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let binary = root.join("larp.exe");
        std::fs::write(&binary, b"MZ\x90\x00LARP_UPSCALER").unwrap();
        // A named larp runtime returns before touching the launcher's own
        // companion folder: no XInput proxy, HUD or placement file is ever
        // copied beside it.
        assert!(sync_companion_files(&binary).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn probe_marks_the_bundled_runtime_as_larp_with_both_upscalers() {
        let root =
            std::env::temp_dir().join(format!("vikit-launcher-larp-probe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let binary = root.join("runtime.bin");
        std::fs::write(
            &binary,
            b"MZ\x90\x00LARP_UPSCALER LARP_LOAD_DLLS LARP_FSR_PATH LARP_TITLE_BASE_BLAKE3 LARP_TITLE_SOURCE_EXE",
        )
        .unwrap();
        let caps = probe_runtime_capabilities(&binary);
        assert!(caps.supports_larp);
        assert!(caps.supports_load_dlls);
        assert!(caps.supports_dlss);
        assert!(caps.supports_fsr);
        assert!(caps.supports_viper);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_ignores_regular_pc_exes_and_finds_console_titles() {
        let root =
            std::env::temp_dir().join(format!("vikit-launcher-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("random_tool.exe"), b"MZ\x90\x00kernel32.dll").unwrap();
        std::fs::write(root.join("victory.exe"), b"MZ\x90\x00d3d12_xs.dll").unwrap();
        std::fs::write(root.join("console_title.exe"), b"MZ\x90\x00d3d12_xs.dll").unwrap();

        let found = scan_folder_for_executables(&root).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].exe_path.ends_with("console_title.exe"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn victory_load_dlls_keeps_viper_support() {
        let root =
            std::env::temp_dir().join(format!("vikit-victory-viper-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let binary = root.join("victory.exe");
        std::fs::write(&binary, b"MZ VICTORY_LOAD_DLLS").unwrap();
        let caps = probe_runtime_capabilities(&binary);
        assert!(!caps.supports_larp);
        assert!(caps.supports_load_dlls);
        assert!(caps.supports_viper);
        let _ = std::fs::remove_dir_all(&root);
    }
}
