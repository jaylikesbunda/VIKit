use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[allow(dead_code)]
mod sha256 {
    include!("src/sha256.rs");
}

static COMPONENTS: Mutex<Vec<serde_json::Value>> = Mutex::new(Vec::new());

fn sha256(bytes: &[u8]) -> String {
    let mut h = sha256::Sha256::new();
    h.update(bytes);
    h.finalize_hex()
}

fn is_release() -> bool {
    std::env::var("PROFILE").as_deref() == Ok("release")
}

fn required(name: &str) -> bool {
    is_release()
        && matches!(
            name,
            "VIKIT_EMBED_LARP"
                | "VIKIT_EMBED_D3D12_CORE"
                | "VIKIT_EMBED_SDL3"
                | "VIKIT_EMBED_TITLE_PACK"
                | "VIKIT_EMBED_NOTICES"
        )
}

/// Embeds the runtime that `var` names, if set: sets `cfg` and the
/// `<var>_PATH` / `<var>_HASH` compile-time variables.
fn embed(var: &str, cfg: &str) {
    println!("cargo::rustc-check-cfg=cfg({cfg})");
    println!("cargo:rerun-if-env-changed={var}");
    let Some(raw) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
        if required(var) {
            panic!("{var} is required for a release launcher but is not set");
        }
        return;
    };
    let path = PathBuf::from(&raw);
    let canonical = std::fs::canonicalize(&path).unwrap_or_else(|e| {
        panic!(
            "{var} points to '{}' which could not be read: {e}",
            path.display()
        )
    });
    let bytes = std::fs::read(&canonical)
        .unwrap_or_else(|e| panic!("could not read {var} '{}': {e}", canonical.display()));
    assert!(
        !bytes.is_empty(),
        "{var} '{}' is empty",
        canonical.display()
    );
    let hash = sha256(&bytes);
    println!("cargo:rerun-if-changed={}", canonical.display());
    println!("cargo:rustc-cfg={cfg}");
    println!("cargo:rustc-env={var}_PATH={}", canonical.display());
    println!("cargo:rustc-env={var}_HASH={hash}");
    COMPONENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(serde_json::json!({
            "name": var,
            "path": canonical.to_string_lossy(),
            "size": bytes.len(),
            "sha256": hash,
        }));
}

fn collect_files(dir: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        let metadata = std::fs::symlink_metadata(&path)
            .unwrap_or_else(|e| panic!("could not inspect bundle file {}: {e}", path.display()));
        let is_link = metadata.file_type().is_symlink();
        #[cfg(windows)]
        let is_link = {
            use std::os::windows::fs::MetadataExt;
            is_link || metadata.file_attributes() & 0x400 != 0
        };
        if is_link {
            continue;
        }
        if metadata.is_dir() {
            collect_files(&path, base, out);
        } else if metadata.is_file() {
            let relative = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("could not read bundle file {}: {e}", path.display()));
            out.insert(relative, bytes);
        }
    }
}

/// A self-describing bundle: magic, u32 count, then each file as
/// u32 path length, u64 data length, path and data.
fn bundle(magic: &[u8; 8], files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut blob = Vec::new();
    blob.extend_from_slice(magic);
    blob.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (name, bytes) in files {
        blob.extend_from_slice(&(name.len() as u32).to_le_bytes());
        blob.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        blob.extend_from_slice(name.as_bytes());
        blob.extend_from_slice(bytes);
    }
    blob
}

fn manifest_entries(files: &BTreeMap<String, Vec<u8>>) -> Vec<serde_json::Value> {
    files
        .iter()
        .map(|(name, bytes)| {
            serde_json::json!({
                "path": name,
                "size": bytes.len(),
                "sha256": sha256(bytes),
            })
        })
        .collect()
}

fn embed_title_pack() {
    println!("cargo::rustc-check-cfg=cfg(vikit_embedded_title_pack)");
    println!("cargo:rerun-if-env-changed=VIKIT_EMBED_TITLE_PACK");
    let Some(raw) = std::env::var_os("VIKIT_EMBED_TITLE_PACK").filter(|v| !v.is_empty()) else {
        if required("VIKIT_EMBED_TITLE_PACK") {
            panic!("VIKIT_EMBED_TITLE_PACK is required for a release launcher");
        }
        return;
    };
    let dir = std::fs::canonicalize(PathBuf::from(raw))
        .unwrap_or_else(|e| panic!("VIKIT_EMBED_TITLE_PACK could not be read: {e}"));
    assert!(dir.is_dir(), "VIKIT_EMBED_TITLE_PACK is not a directory");
    let pack_json = dir.join("pack.json");
    let supported = std::fs::read_to_string(&pack_json).unwrap_or_else(|e| {
        panic!("VIKIT_EMBED_TITLE_PACK must contain pack.json with supported_executables: {e}")
    });
    let parsed: serde_json::Value = serde_json::from_str(&supported)
        .unwrap_or_else(|e| panic!("pack.json is not valid JSON: {e}"));
    let executables = parsed
        .get("supported_executables")
        .and_then(serde_json::Value::as_array)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| panic!("pack.json must list supported_executables"));
    for name in [
        "profile.json",
        "shader-rules.json",
        "pipeline-recipes/manifest.json",
        "pipeline-recipes/states.json",
        "pipeline-recipes/pipelines.json",
    ] {
        assert!(
            dir.join(name).is_file(),
            "VIKIT_EMBED_TITLE_PACK is missing {name}"
        );
    }
    let replace = dir.join("shader-replace");
    let dxil_count = std::fs::read_dir(&replace)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| {
                    e.path()
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("dxil"))
                })
                .count()
        })
        .unwrap_or(0);
    assert!(
        dxil_count > 0,
        "VIKIT_EMBED_TITLE_PACK/shader-replace has no .dxil files"
    );
    let mut files = BTreeMap::new();
    collect_files(&dir, &dir, &mut files);
    let blob = bundle(b"LARPTP01", &files);
    let digest = sha256(&blob);
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("title-pack.bundle");
    std::fs::write(&out, &blob).expect("writing the title-pack bundle");
    let manifest = serde_json::json!({
        "format": 1,
        "pack_version": parsed.get("pack_version").cloned().unwrap_or(serde_json::Value::String("0.1.0".into())),
        "pack_digest": digest.clone(),
        "supported_executables": executables,
        "files": manifest_entries(&files),
    });
    let manifest_path = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join("title-pack-manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("manifest JSON"),
    )
    .expect("writing title-pack manifest");
    let supported_path = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join("title-pack-supported.json");
    std::fs::write(&supported_path, supported).expect("writing supported pack metadata");
    println!("cargo:rerun-if-changed={}", dir.display());
    println!("cargo:rustc-cfg=vikit_embedded_title_pack");
    println!(
        "cargo:rustc-env=VIKIT_EMBED_TITLE_PACK_PATH={}",
        out.display()
    );
    println!("cargo:rustc-env=VIKIT_EMBED_TITLE_PACK_HASH={digest}");
    println!(
        "cargo:rustc-env=VIKIT_EMBED_TITLE_PACK_MANIFEST={}",
        manifest_path.display()
    );
    println!(
        "cargo:rustc-env=VIKIT_EMBED_TITLE_PACK_SUPPORTED={}",
        supported_path.display()
    );
    COMPONENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(serde_json::json!({
            "name": "VIKIT_EMBED_TITLE_PACK",
            "path": dir.to_string_lossy(),
            "size": blob.len(),
            "sha256": digest,
            "files": files.len(),
            "dxil": dxil_count,
        }));
    println!(
        "cargo:warning=bundled Title Pack: {} files, {} DXIL replacements, {} bytes",
        files.len(),
        dxil_count,
        blob.len()
    );
}

fn embed_notices() {
    println!("cargo::rustc-check-cfg=cfg(vikit_embedded_notices)");
    println!("cargo:rerun-if-env-changed=VIKIT_EMBED_NOTICES");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("../.."));
    let dir = std::env::var_os("VIKIT_EMBED_NOTICES")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.clone());
    let mut files = BTreeMap::new();
    for name in ["LICENSE", "NOTICE"] {
        let path = dir.join(name);
        if path.is_file() {
            files.insert(
                name.to_owned(),
                std::fs::read(&path)
                    .unwrap_or_else(|e| panic!("could not read {}: {e}", path.display())),
            );
        }
    }
    let licenses = dir.join("LICENSES");
    if licenses.is_dir() {
        let mut nested = BTreeMap::new();
        collect_files(&licenses, &dir, &mut nested);
        files.extend(nested);
    }
    if files.is_empty() {
        if required("VIKIT_EMBED_NOTICES") {
            panic!("no LICENSE/NOTICE files found for the release bundle");
        }
        return;
    }
    let blob = bundle(b"LARPNT01", &files);
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("notices.bundle");
    std::fs::write(&out, &blob).expect("writing notices bundle");
    let digest = sha256(&blob);
    println!("cargo:rustc-cfg=vikit_embedded_notices");
    println!("cargo:rustc-env=VIKIT_EMBED_NOTICES_PATH={}", out.display());
    println!("cargo:rustc-env=VIKIT_EMBED_NOTICES_HASH={digest}");
    COMPONENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(serde_json::json!({
            "name": "VIKIT_EMBED_NOTICES",
            "path": dir.to_string_lossy(),
            "size": blob.len(),
            "sha256": digest,
            "files": files.len(),
        }));
    println!(
        "cargo:warning=bundled {} licence/notice file(s)",
        files.len()
    );
}

/// Bundles the compiled `shader-replace` folder beside the embedded runtime
/// into one blob, as a development fallback when no Title Pack is set.
fn embed_shader_replace() {
    println!("cargo::rustc-check-cfg=cfg(vikit_embedded_shader_replace)");
    println!("cargo:rerun-if-env-changed=VIKIT_EMBED_SHADER_REPLACE");
    let explicit = std::env::var_os("VIKIT_EMBED_SHADER_REPLACE").map(PathBuf::from);
    if explicit.is_none() && std::env::var_os("VIKIT_EMBED_LARP").is_none() {
        return;
    }
    let from_runtime = std::env::var_os("VIKIT_EMBED_LARP")
        .map(PathBuf::from)
        .and_then(|larp| {
            let release = larp.parent()?.to_path_buf();
            let target = release.parent()?.to_path_buf();
            [
                release.join("shader-replace"),
                target.join("shader-replace"),
            ]
            .into_iter()
            .find(|dir| dir.is_dir())
        });
    let Some(dir) = explicit.or(from_runtime).filter(|dir| dir.is_dir()) else {
        println!(
            "cargo:warning=no shader-replace folder found beside the embedded larp; a standalone \
             launcher needs the Title Pack's compiled replacements"
        );
        return;
    };
    let mut files = BTreeMap::new();
    if let Ok(read) = std::fs::read_dir(&dir) {
        for entry in read.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            match std::fs::read(&path) {
                Ok(bytes) => {
                    files.insert(name.to_owned(), bytes);
                }
                Err(err) => println!("cargo:warning=could not read {}: {err}", path.display()),
            }
        }
    }
    let blob = bundle(b"LARPSR01", &files);
    let hash = sha256(&blob);
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR")).join("shader-replace.bundle");
    std::fs::write(&out, &blob).expect("writing the shader-replace bundle");
    println!("cargo:rerun-if-changed={}", dir.display());
    println!("cargo:rustc-cfg=vikit_embedded_shader_replace");
    println!(
        "cargo:rustc-env=VIKIT_EMBED_SHADER_REPLACE_PATH={}",
        out.display()
    );
    println!("cargo:rustc-env=VIKIT_EMBED_SHADER_REPLACE_HASH={hash}");
    println!(
        "cargo:warning=bundled {} replacement shader file(s) from {} ({} bytes)",
        files.len(),
        dir.display(),
        blob.len()
    );
}

fn main() {
    embed("VIKIT_EMBED_VICTORY", "vikit_embedded_victory");
    embed("VIKIT_EMBED_LARP", "vikit_embedded_larp");
    embed_shader_replace();
    embed("VIKIT_EMBED_VICTORY_DIAG", "vikit_embedded_victory_diag");
    embed("VIKIT_EMBED_D3D12_CORE", "vikit_embedded_d3d12_core");
    embed("VIKIT_EMBED_SDL3", "vikit_embedded_sdl3");
    embed_title_pack();
    embed_notices();
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let manifest = serde_json::json!({
        "format": 1,
        "product": "vikit-launcher",
        "version": env!("CARGO_PKG_VERSION"),
        "release": is_release(),
        "components": COMPONENTS.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        "notes": "Every component is extracted atomically and checked against its SHA-256 before use.",
    });
    let manifest_path = out_dir.join("bundle-manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("bundle manifest JSON"),
    )
    .expect("writing bundle manifest");
    println!(
        "cargo:rustc-env=VIKIT_BUNDLE_MANIFEST={}",
        manifest_path.display()
    );
    tauri_build::build();
}
