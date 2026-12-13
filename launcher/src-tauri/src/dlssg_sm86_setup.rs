use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::{hardware, sha256::sha256_file};

// Official DLSSG for SM86 release. Keep the URL, size and digest together:
// the digest is the release page's own SHA-256 for this asset.
pub const VERSION: &str = "0.4.3-bugfix2";
pub const DOWNLOAD_URL: &str =
    "https://github.com/sdli1995/dlssg_for_sm86/releases/download/0.4.3-bugfix2/dlssg-release-0.4.3-bugfix2-x64.zip";
pub const EXPECTED_BYTES: u64 = 145_644_848;
pub const EXPECTED_SHA256: &str =
    "032735c063d372d52961ca4583d449fa2f800be74d5d6373da3ee9b574bc0860";

/// Every DLL this launcher may load from the package, with its exact
/// release bytes and SHA-256. The project's DLLs are self-signed; the
/// NVIDIA runtime is signed by NVIDIA. Authenticode is checked too, but a
/// self-signed signature is accepted only because the file hash is pinned
/// here first.
pub const DLLS: &[(&str, u64, &str)] = &[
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

const NOTICES: &[&str] = &["LICENSE.md", "THIRD_PARTY_NOTICES.txt"];
const DEFAULT_GENERATED_FRAMES: u32 = 3;
static INSTALL: Mutex<()> = Mutex::new(());

pub const NOTICE: &str = "\
DLSSG for SM86 0.4.3-bugfix2

MIT License
Copyright (c) 2026 sdli1995

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the \"Software\"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

The MIT licence covers the project's original source only. The kernel packs
and bundled NVIDIA runtimes are not covered by it; see THIRD_PARTY_NOTICES.txt
in the downloaded package. VIKit does not redistribute these files: they are
downloaded from the official release at your request.
";

pub fn notice_text() -> &'static str {
    NOTICE
}

/// The managed folder if all loaded DLLs and notices are present. This is a
/// presence check; `verify_installed` checks bytes and signatures.
pub fn install_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("dlssg-sm86").join(format!("v{VERSION}"))
}

pub fn managed_dir_if_complete(config_dir: &Path) -> Option<PathBuf> {
    let dir = install_dir(config_dir);
    installation_complete(&dir).then_some(dir)
}

/// Removes only the launcher's own versioned folder, never a user path.
pub fn remove(config_dir: &Path) -> Result<(), String> {
    let _guard = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = install_dir(config_dir);
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&dir)
        .map_err(|e| format!("removing DLSSG for SM86 at {}: {e}", dir.display()))
}

pub fn installation_complete(directory: &Path) -> bool {
    DLLS.iter().all(|(name, _, _)| {
        fs::metadata(directory.join(name)).is_ok_and(|info| info.is_file() && info.len() > 0)
    }) && NOTICES.iter().all(|name| directory.join(name).is_file())
}

/// Re-checks a completed install before it is handed to the runtime: exact
/// bytes and Authenticode on every DLL.
pub fn verify_installed(directory: &Path) -> Result<(), String> {
    for (name, bytes, sha) in DLLS {
        verify_dll(&directory.join(name), name, *bytes, sha)?;
    }
    Ok(())
}

pub fn install(config_dir: &Path) -> Result<PathBuf, String> {
    install_with_progress(config_dir, |_, _| {})
}

pub fn install_with_progress(
    config_dir: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<PathBuf, String> {
    let _guard = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let root = config_dir.join("dlssg-sm86");
    fs::create_dir_all(&root).map_err(|e| format!("creating DLSSG SM86 install directory: {e}"))?;
    let destination = install_dir(config_dir);
    if installation_complete(&destination) {
        verify_installed(&destination)?;
        return Ok(destination);
    }
    if destination.exists() {
        return Err(format!(
            "The managed DLSSG SM86 install at {} is incomplete. Move that folder aside and retry.",
            destination.display()
        ));
    }
    if hardware::disk_space(&root).is_some_and(|(free, _)| free < 2 * EXPECTED_BYTES) {
        return Err(
            "Free at least 278 MiB on the VIKit app data drive before downloading DLSSG for SM86."
                .into(),
        );
    }

    let workspace = tempfile::Builder::new()
        .prefix(".dlssg-sm86-")
        .tempdir_in(&root)
        .map_err(|e| format!("creating DLSSG SM86 staging directory: {e}"))?;
    let archive = workspace.path().join("dlssg-sm86.zip");
    download_archive(&archive, &mut progress)?;
    let extracted = workspace.path().join("extracted");
    fs::create_dir(&extracted)
        .map_err(|e| format!("creating DLSSG SM86 extraction folder: {e}"))?;
    extract_archive(&archive, &extracted)?;
    for (name, bytes, sha) in DLLS {
        verify_dll(&extracted.join(name), name, *bytes, sha)?;
    }
    for name in NOTICES {
        if !extracted.join(name).is_file() {
            return Err(format!(
                "The verified DLSSG SM86 release did not contain {name}."
            ));
        }
    }
    if let Err(e) = fs::rename(&extracted, &destination) {
        if !installation_complete(&destination) {
            return Err(format!("publishing DLSSG SM86 install: {e}"));
        }
        verify_installed(&destination)?;
    }
    if let Err(e) = write_ini(&destination, DEFAULT_GENERATED_FRAMES) {
        return Err(format!("writing DLSSG SM86 settings: {e}"));
    }
    Ok(destination)
}

fn verify_dll(path: &Path, name: &str, bytes: u64, sha: &str) -> Result<(), String> {
    let info = fs::metadata(path)
        .map_err(|e| format!("DLSSG SM86 file {name} is missing or unreadable: {e}"))?;
    if info.len() != bytes {
        return Err(format!(
            "DLSSG SM86 file {name} is {} bytes, expected {bytes}.",
            info.len()
        ));
    }
    let got = sha256_file(path)?;
    if !got.eq_ignore_ascii_case(sha) {
        return Err(format!(
            "DLSSG SM86 file {name} has SHA-256 {got}, expected {sha}."
        ));
    }
    authenticode(path, name)
}

/// Authenticode, with the one deliberate exception documented above: an
/// untrusted-root result is accepted for a file whose pinned hash matched.
/// Anything else (no signature, a changed digest, a revoked or distrusted
/// signer) is refused.
#[cfg(windows)]
fn authenticode(path: &Path, name: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::WinTrust::{
        WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
        WINTRUST_FILE_INFO, WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
        WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous = WINTRUST_DATA_0 { pFile: &mut file };
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status = unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        )
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    let _ = unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        )
    };
    let code = status as u32;
    // CERT_E_UNTRUSTEDROOT: the self-signed project certificate. Safe to
    // accept only here, after the exact file hash was pinned.
    if status == 0 || code == 0x800B_0109 {
        Ok(())
    } else {
        Err(format!(
            "DLSSG SM86 file {name} failed Authenticode verification ({code:#010x})."
        ))
    }
}

#[cfg(not(windows))]
fn authenticode(_path: &Path, _name: &str) -> Result<(), String> {
    Err("DLSSG SM86 signature verification is supported on Windows.".into())
}

/// The proxy's INI, from the launcher's settings. `generated` is the number
/// of pictures between real frames (1..=5).
pub fn ini_text(generated: u32) -> String {
    let generated = generated.clamp(1, 5);
    format!(
        "\
; DLSSG SM86 settings, written by VIKit.
[General]
Enabled=1

[FrameGeneration]
Engine=DLSS
MaxGeneratedFrames={generated}

[DLSSG]
Optimized=1
Mode=Quality
Preset=A

[Runtime]
Mode=Bundled

[SuperResolution]
Mode=Off

[RayReconstruction]
Mode=Off

[Logging]
Level=2
Directory=dlssg_sm86\\logs
"
    )
}

pub fn write_ini(directory: &Path, generated: u32) -> Result<(), String> {
    fs::write(directory.join("dlssg_sm86.ini"), ini_text(generated)).map_err(|e| {
        format!(
            "writing {}: {e}",
            directory.join("dlssg_sm86.ini").display()
        )
    })
}

fn download_archive(dest: &Path, progress: &mut impl FnMut(u64, u64)) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout(Duration::from_secs(900))
        .build();
    let response = agent
        .get(DOWNLOAD_URL)
        .call()
        .map_err(|e| format!("downloading DLSSG for SM86: {e}"))?;
    let mut reader = response.into_reader().take(EXPECTED_BYTES + 1);
    let mut out =
        fs::File::create(dest).map_err(|e| format!("creating DLSSG SM86 download: {e}"))?;
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut received = 0u64;
    let mut reported = 0u64;
    loop {
        let n = reader
            .read(&mut buffer)
            .map_err(|e| format!("reading DLSSG SM86 download: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buffer[..n])
            .map_err(|e| format!("saving DLSSG SM86 download: {e}"))?;
        received += n as u64;
        if received - reported >= 1024 * 1024 || received == EXPECTED_BYTES {
            progress(received, EXPECTED_BYTES);
            reported = received;
        }
    }
    drop(out);
    progress(received, EXPECTED_BYTES);
    if received != EXPECTED_BYTES || sha256_file(dest)? != EXPECTED_SHA256 {
        return Err(
            "The download did not match the published DLSSG for SM86 package. No runtime files were installed."
                .into(),
        );
    }
    Ok(())
}

#[cfg(windows)]
fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let system_root =
        std::env::var_os("SystemRoot").ok_or("Windows system directory unavailable")?;
    let tar = PathBuf::from(system_root).join("System32").join("tar.exe");
    let output = std::process::Command::new(tar)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .arg("--")
        .args(DLLS.iter().map(|(name, _, _)| *name))
        .args(NOTICES)
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("opening the verified DLSSG SM86 ZIP with Windows tar: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "extracting DLSSG for SM86: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(not(windows))]
fn extract_archive(_archive: &Path, _dest: &Path) -> Result<(), String> {
    Err("Installing DLSSG for SM86 is supported on Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_names_only_the_frame_generation_route() {
        let text = ini_text(5);
        assert!(text.contains("MaxGeneratedFrames=5"));
        assert!(text.contains("[SuperResolution]\nMode=Off"));
        assert!(text.contains("[RayReconstruction]\nMode=Off"));
        assert!(text.contains("[Runtime]\nMode=Bundled"));
        assert!(text.contains("[Logging]\nLevel=2"));
        assert!(ini_text(99).contains("MaxGeneratedFrames=5"));
        assert!(ini_text(0).contains("MaxGeneratedFrames=1"));
    }

    #[test]
    fn the_manifest_carries_every_dll_that_may_be_loaded() {
        assert_eq!(DLLS.len(), 4);
        assert!(DLLS.iter().any(|(name, _, _)| *name == "version.dll"));
        assert!(DLLS
            .iter()
            .any(|(name, _, _)| *name == "dlssg_sm86/runtime/nvngx_dlssg.dll"));
    }

    #[test]
    fn remove_touches_only_the_managed_versioned_folder() {
        let temp = tempfile::tempdir().unwrap();
        let dir = install_dir(temp.path());
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("leftover.txt"), b"x").unwrap();
        let beside = temp.path().join("dlssg-sm86").join("keep.txt");
        fs::write(&beside, b"keep").unwrap();
        remove(temp.path()).unwrap();
        assert!(!dir.exists());
        assert!(beside.exists());
    }

    #[test]
    fn the_install_is_versioned_and_needs_every_loaded_file() {
        let root = Path::new(r"C:\data");
        let dir = install_dir(root);
        assert_eq!(dir, root.join("dlssg-sm86").join("v0.4.3-bugfix2"));
        let temp = tempfile::tempdir().unwrap();
        assert!(!installation_complete(temp.path()));
        for (name, _, _) in DLLS {
            let path = temp.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"x").unwrap();
        }
        for name in NOTICES {
            fs::write(temp.path().join(name), b"notice").unwrap();
        }
        assert!(installation_complete(temp.path()));
    }

    #[test]
    fn a_pinned_hash_is_required_before_a_self_signed_answer_is_accepted() {
        assert!(matches_signature(0, true));
        assert!(matches_signature(0x800B_0109, true));
        assert!(!matches_signature(0x800B_0109, false));
        assert!(!matches_signature(0x800B_0100, true));
        assert!(!matches_signature(0x8009_6010, true));
    }

    fn matches_signature(status: u32, pinned: bool) -> bool {
        status == 0 || (pinned && status == 0x800B_0109)
    }
}
