//! Canonical title identity for runtime-patched executables.
//!
//! A patcher may produce a derivative executable (for example a statically
//! linked modded image). That file is what Windows must map, but build
//! identification, title packs and v1 mod rows still describe the original
//! image. The launcher passes the original path/hash through
//! `LARP_TITLE_SOURCE_EXE` and `LARP_TITLE_BASE_BLAKE3`; absent those
//! variables the executable's own hash is used exactly as before.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

#[derive(Clone, Debug)]
pub struct TitleIdentity {
    /// The original, unpatched executable when one was named.
    pub source_exe: Option<PathBuf>,
    /// File name used for v1 mod-plan row matching.
    pub image_name: String,
    /// BLAKE3 of the original image, lower-case hex, when known.
    pub base_blake3: Option<String>,
    /// The runtime patch mechanism named by the launcher, if any.
    pub runtime_patched: Option<String>,
}

impl TitleIdentity {
    /// The hash build-specific tables use. With no canonical override this is
    /// `image_hash` unchanged, preserving the unpatched launch behaviour.
    pub fn build_hash<'a>(&'a self, image_hash: &'a str) -> &'a str {
        self.base_blake3.as_deref().unwrap_or(image_hash)
    }

    /// The 32-digit preparation digest corresponding to [`Self::build_hash`].
    pub fn build_digest32<'a>(&'a self, image_digest: &'a str) -> String {
        self.base_blake3
            .as_ref()
            .map(|hash| hash[..32].to_owned())
            .unwrap_or_else(|| image_digest.to_owned())
    }

    /// Whether a derivative image is being run with explicit base metadata.
    pub fn is_patched(&self) -> bool {
        self.runtime_patched.is_some() || self.base_blake3.is_some() || self.source_exe.is_some()
    }
}

fn valid_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn hash_file(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// Resolves the canonical identity for `exe`. `cli_source` is `--title-source`;
/// when absent the environment is consulted. Both sources of metadata are
/// validated rather than trusted blindly.
pub fn resolve(exe: &Path, cli_source: Option<&Path>) -> Result<TitleIdentity> {
    let env_source = std::env::var_os("LARP_TITLE_SOURCE_EXE").map(PathBuf::from);
    let source_exe = cli_source.map(Path::to_path_buf).or(env_source);
    let runtime_patched = std::env::var("LARP_TITLE_RUNTIME_PATCHED")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let env_hash = std::env::var("LARP_TITLE_BASE_BLAKE3")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    if let Some(hash) = &env_hash
        && !valid_hash(hash)
    {
        bail!("LARP_TITLE_BASE_BLAKE3 is not a 64-digit BLAKE3 hex hash");
    }

    let mut base_blake3 = env_hash;
    if let Some(source) = &source_exe {
        if !source.is_file() {
            bail!(
                "title source executable does not exist: {}",
                source.display()
            );
        }
        let actual = hash_file(source)?;
        if let Some(expected) = &base_blake3
            && !expected.eq_ignore_ascii_case(&actual)
        {
            bail!(
                "title source hash mismatch: LARP_TITLE_BASE_BLAKE3 is {}, but {} hashes to {}",
                expected,
                source.display(),
                actual
            );
        }
        base_blake3 = Some(actual);
    }

    let image_name = source_exe
        .as_ref()
        .and_then(|p| p.file_name())
        .or_else(|| exe.file_name())
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(TitleIdentity {
        source_exe,
        image_name,
        base_blake3,
        runtime_patched,
    })
}

/// Set the legacy discovery variable used by `larp-game`'s pack lookup. This
/// is deliberately done only for an explicitly patched launch; an ordinary
/// launch keeps its environment and cache behaviour byte-for-byte.
pub fn publish_base_hash(identity: &TitleIdentity) {
    if let Some(hash) = &identity.base_blake3 {
        // SAFETY: startup is single-threaded and this is written before any
        // title-pack or pipeline worker can read it.
        unsafe { std::env::set_var("LARP_TITLE_BLAKE3", hash) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn canonical_hash_differs_from_patched_hash_only_with_metadata() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the lock above serializes this test's environment mutation.
        unsafe {
            std::env::remove_var("LARP_TITLE_SOURCE_EXE");
            std::env::remove_var("LARP_TITLE_BASE_BLAKE3");
            std::env::remove_var("LARP_TITLE_RUNTIME_PATCHED");
        }
        let root = std::env::temp_dir().join(format!("larp-identity-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let base = root.join("base.exe");
        let patched = root.join("patched.viper");
        std::fs::write(&base, b"base").unwrap();
        std::fs::write(&patched, b"patched").unwrap();
        let base_hash = blake3::hash(b"base").to_hex().to_string();
        // SAFETY: as above.
        unsafe {
            std::env::set_var("LARP_TITLE_SOURCE_EXE", &base);
            std::env::set_var("LARP_TITLE_BASE_BLAKE3", &base_hash);
            std::env::set_var("LARP_TITLE_RUNTIME_PATCHED", "viper");
        }
        let identity = resolve(&patched, None).unwrap();
        assert_eq!(identity.image_name, "base.exe");
        assert_eq!(identity.build_hash("patchedhash"), base_hash);
        assert!(identity.is_patched());
        // SAFETY: as above.
        unsafe {
            std::env::remove_var("LARP_TITLE_SOURCE_EXE");
            std::env::remove_var("LARP_TITLE_BASE_BLAKE3");
            std::env::remove_var("LARP_TITLE_RUNTIME_PATCHED");
        }
        let identity = resolve(&patched, None).unwrap();
        assert_eq!(identity.build_hash("patchedhash"), "patchedhash");
        assert!(!identity.is_patched());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mismatched_declared_hash_is_rejected() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("larp-identity-bad-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let base = root.join("base.exe");
        let patched = root.join("patched.viper");
        std::fs::write(&base, b"base").unwrap();
        std::fs::write(&patched, b"patched").unwrap();
        // SAFETY: serialized by ENV_LOCK.
        unsafe {
            std::env::set_var("LARP_TITLE_SOURCE_EXE", &base);
            std::env::set_var("LARP_TITLE_BASE_BLAKE3", "0".repeat(64));
        }
        assert!(resolve(&patched, None).is_err());
        // SAFETY: as above.
        unsafe {
            std::env::remove_var("LARP_TITLE_SOURCE_EXE");
            std::env::remove_var("LARP_TITLE_BASE_BLAKE3");
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
