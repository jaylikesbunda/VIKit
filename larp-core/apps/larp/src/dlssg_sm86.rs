//! The RTX 20/30 DLSS frame-generation backend, when the launcher asks for
//! it (`LARP_DLSSG_SM86`): one proxy DLL loaded by its full path before NGX
//! starts, and the files whose hashes go into the startup line.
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

pub struct Loaded {
    pub dir: PathBuf,
    pub proxy: PathBuf,
    pub files: Vec<(&'static str, u64, String)>,
}

const FILES: &[&str] = &[
    "version.dll",
    "dlssg_sm86/backend/sm86_backend.dll",
    "dlssg_sm86/kernels/fg_kernels.dll",
    "dlssg_sm86/runtime/nvngx_dlssg.dll",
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
    let mut files = Vec::new();
    for name in FILES {
        let path = dir.join(name);
        let (bytes, hash) = hash_file(&path)?;
        files.push((*name, bytes, hash));
    }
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

fn hash_file(path: &Path) -> Result<(u64, String), String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    let bytes = std::io::copy(&mut file, &mut hasher)
        .map_err(|e| format!("cannot hash {}: {e}", path.display()))?;
    Ok((bytes, hasher.finalize().to_hex().to_string()))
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
            .map(|(name, bytes, hash)| format!("{name}={hash} ({bytes} bytes)"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "mode=on, proxy={} v{}, dlssg runtime 310.9.16, files: {files}, proxy log {} (redirects at info level)",
            self.proxy.display(),
            self.dir
                .file_name()
                .map_or_else(|| "?".into(), |v| v.to_string_lossy()),
            self.dir.join("dlssg_sm86").join("logs").join("dlssg_sm86.log").display()
        )
    }
}
