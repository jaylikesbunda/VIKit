//! The RTX 20/30 DLSS frame-generation backend, when the launcher asks for
//! it (`LARP_DLSSG_SM86`): one proxy DLL loaded by its full path before NGX
//! starts, and the files whose SHA-256s go into the startup line.
//!
//! Every file the proxy loads is checked against the same pinned digests the
//! launcher verified before it is mapped. A mismatch loads nothing and the
//! caller falls back to FSR frame generation.
//!
//! The proxy is a loader, not a renderer: its `LoadLibrary*` hook acts on
//! NVIDIA DLSS module names only and forwards every other load unchanged.
//! Our title loader does not call `LoadLibrary` for title DLLs at all (it maps
//! them through `larp_loader` and `LateDlls`), and host/module loads keep
//! their names, so the hook has nothing of ours to redirect. Its INI is
//! written with `[Logging] Level=2`; every redirect it does make is logged at
//! info level in `dlssg_sm86\logs\dlssg_sm86.log`.
//!
//! The proxy's NVAPI architecture rewrite is for the caller-side
//! (Streamline/game) gate. DLSS-SR's preset choice reads the DXGI adapter
//! description and device id, and Reflex uses different NVAPI entry points,
//! so neither choice sees the rewrite. The NGX core's own architecture gate
//! is the one the backend bridges for the bundled DLSS-G runtime.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[derive(Debug)]
pub struct Loaded {
    pub dir: PathBuf,
    pub proxy: PathBuf,
    pub files: Vec<(&'static str, u64, String)>,
}

/// The four DLLs loaded by the proxy, with the release's exact bytes and
/// SHA-256. Keep this table equal to the launcher's `dlssg_sm86_setup::DLLS`.
pub const FILES: &[(&str, u64, &str)] = &[
    (
        "version.dll",
        881_952,
        "898190fe1521027cd6b3a2a881a2558a993be7dbf9c94ec90c6128e36f634a56",
    ),
    (
        "dlssg_sm86/backend/sm86_backend.dll",
        2_794_784,
        "2e73ff16db16cf75bd9aecfdbe918520c112db4595572602bab0be311e472fdb",
    ),
    (
        "dlssg_sm86/kernels/fg_kernels.dll",
        19_995_936,
        "1b98a185873edefbfac0fbc2874b1da85289b84c963d340f87c7cc5e7eaff7b3",
    ),
    (
        "dlssg_sm86/runtime/nvngx_dlssg.dll",
        7_506_544,
        "cadee1aa6db3907babdc3285da2aebc4553d92b89c38ba3eae8abd8bba1bea72",
    ),
];

/// Loads the proxy named by `LARP_DLSSG_SM86`, if it is set. `None`: the
/// switch is unset and nothing is loaded. `Some(Err)`: it was set but could
/// not be used, and the run continues without it.
pub fn load_from_env() -> Option<Result<Loaded, String>> {
    let value = std::env::var_os("LARP_DLSSG_SM86")?;
    if value.is_empty() {
        return None;
    }
    Some(load(Path::new(&value)))
}

fn load(dir: &Path) -> Result<Loaded, String> {
    let dir = std::fs::canonicalize(dir)
        .map_err(|e| format!("cannot open {}: {e}", dir.display()))?;
    let proxy = dir.join("version.dll");
    // Hashes first: on a mismatch LoadLibraryW is never reached.
    let files = verify_files(&dir)?;
    let loaded = load_module(&proxy)?;
    if !same_path(&loaded, &proxy) {
        return Err(format!(
            "version.dll is already loaded from {}, not {}",
            loaded.display(),
            proxy.display()
        ));
    }
    Ok(Loaded { dir, proxy, files })
}

fn verify_files(dir: &Path) -> Result<Vec<(&'static str, u64, String)>, String> {
    let mut files = Vec::with_capacity(FILES.len());
    for (name, expected_bytes, expected_sha) in FILES {
        let path = dir.join(name);
        let info = std::fs::metadata(&path)
            .map_err(|e| format!("DLSSG SM86 file {name} is missing or unreadable: {e}"))?;
        if info.len() != *expected_bytes {
            return Err(format!(
                "DLSSG SM86 file {name} is {} bytes, expected {expected_bytes}",
                info.len()
            ));
        }
        let sha = sha256_file(&path)?;
        if !sha.eq_ignore_ascii_case(expected_sha) {
            return Err(format!(
                "DLSSG SM86 file {name} has SHA-256 {sha}, expected {expected_sha}"
            ));
        }
        files.push((*name, info.len(), sha));
    }
    Ok(files)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    use std::io::Read;

    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 2 * 1024 * 1024];
    loop {
        let n = file
            .read(&mut buffer)
            .map_err(|e| format!("cannot hash {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

#[cfg(windows)]
fn load_module(path: &Path) -> Result<PathBuf, String> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut core::ffi::c_void;
        fn GetModuleFileNameW(module: *mut core::ffi::c_void, name: *mut u16, size: u32) -> u32;
    }

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated path. The module stays loaded for the run.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        return Err(format!(
            "LoadLibraryW({}) failed: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    let mut name = vec![0u16; 32_768];
    // SAFETY: a loaded module and a buffer of the length passed.
    let len = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
    if len == 0 {
        return Err("the loaded proxy has no module path".into());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(&name[..len as usize])))
}

#[cfg(not(windows))]
fn load_module(_path: &Path) -> Result<PathBuf, String> {
    Err("the RTX 20/30 DLSS backend is supported on Windows.".into())
}

impl Loaded {
    /// The details of the one startup line.
    pub fn details(&self) -> String {
        let files = self
            .files
            .iter()
            .map(|(name, bytes, sha)| format!("{name}={sha} ({bytes} bytes)"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "mode=on, proxy={} v{}, dlssg runtime 310.9.16 (bundled), files: {files}, proxy log {} (redirects at info level)",
            self.proxy.display(),
            self.dir
                .file_name()
                .map_or_else(|| "?".into(), |v| v.to_string_lossy()),
            self.dir.join("dlssg_sm86").join("logs").join("dlssg_sm86.log").display()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_mismatch_stops_before_any_module_is_loaded() {
        let dir = std::env::temp_dir().join(format!(
            "larp-dlssg-hash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("dlssg_sm86/backend")).unwrap();
        std::fs::create_dir_all(dir.join("dlssg_sm86/kernels")).unwrap();
        std::fs::create_dir_all(dir.join("dlssg_sm86/runtime")).unwrap();
        // Correct size, wrong bytes: the check that fails is the SHA-256.
        std::fs::write(dir.join("version.dll"), vec![0u8; 881_952]).unwrap();
        let error = load(&dir).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
