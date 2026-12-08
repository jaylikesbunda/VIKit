use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::{hardware, sha256::sha256_file};

// Official GPUOpen FidelityFX SDK v2.3.0 prebuilt release (FSR 3.1 / FSR 4 + FG).
const VERSION: &str = "2.3.0";
const DOWNLOAD: &str = "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/releases/download/v2.3.0/FidelityFX-Samples-v2.3.0-prebuilt.zip";
const EXPECTED_BYTES: u64 = 127_451_548;
const EXPECTED_SHA256: &str = "f90890b9323bb2f4f2404ac4cdc9395e8495ecdac6f7aa0bcdf1ad1848422273";
const ARCHIVE_SUBDIR: &str = "Samples/Upscalers/FidelityFX_FSR/dx12/x64/Release";
const FILES: &[&str] = &[
    "amd_fidelityfx_loader_dx12.dll",
    "amd_fidelityfx_upscaler_dx12.dll",
    "amd_fidelityfx_framegeneration_dx12.dll",
];
static INSTALL: Mutex<()> = Mutex::new(());

/// Returns the managed FidelityFX SDK folder if all required DX12 DLLs are present.
pub fn managed_dir_if_complete(config_dir: &Path) -> Option<PathBuf> {
    let dir = config_dir.join("fidelityfx").join(format!("v{VERSION}"));
    installation_complete(&dir).then_some(dir)
}

/// Checks whether a user-configured or managed folder contains all required DX12 DLLs.
pub fn installation_complete(directory: &Path) -> bool {
    FILES.iter().all(|name| {
        fs::metadata(directory.join(name)).is_ok_and(|info| info.is_file() && info.len() > 0)
    })
}

/// Downloads, SHA-256 verifies, and extracts the official AMD FidelityFX SDK
/// v2.3.0 DX12 runtime DLLs into `<config_dir>/fidelityfx/v2.3.0/`.
pub fn install(config_dir: &Path) -> Result<PathBuf, String> {
    let _guard = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let root = config_dir.join("fidelityfx");
    fs::create_dir_all(&root).map_err(|e| format!("creating FidelityFX install directory: {e}"))?;
    let destination = root.join(format!("v{VERSION}"));
    if installation_complete(&destination) {
        return Ok(destination);
    }
    if destination.exists() {
        return Err(format!(
            "The managed FidelityFX install at {} is incomplete. Move that folder aside and retry, or select a working FidelityFX folder.",
            destination.display()
        ));
    }
    if hardware::disk_space(&root).is_some_and(|(free, _)| free < 2 * EXPECTED_BYTES) {
        return Err(
            "Free at least 245 MiB on the VIKit app data drive before downloading and extracting AMD FidelityFX."
                .into(),
        );
    }

    let workspace = tempfile::Builder::new()
        .prefix(".fidelityfx-")
        .tempdir_in(&root)
        .map_err(|e| format!("creating FidelityFX staging directory: {e}"))?;
    let archive = workspace.path().join("fidelityfx-sdk.zip");
    download_archive(&archive)?;
    let extracted = workspace.path().join("extracted");
    fs::create_dir(&extracted)
        .map_err(|e| format!("creating FidelityFX extraction folder: {e}"))?;
    extract_archive(&archive, &extracted)?;
    let runtime_files = extracted.join(ARCHIVE_SUBDIR);
    if !installation_complete(&runtime_files) {
        return Err(
            "The verified AMD FidelityFX release did not contain all expected DX12 runtime DLLs."
                .into(),
        );
    }
    if let Err(e) = fs::rename(&runtime_files, &destination) {
        // Another launcher instance may have completed the install concurrently.
        if !installation_complete(&destination) {
            return Err(format!("publishing FidelityFX install: {e}"));
        }
    }
    Ok(destination)
}

fn download_archive(dest: &Path) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .timeout(Duration::from_secs(600))
        .build();
    let response = agent
        .get(DOWNLOAD)
        .call()
        .map_err(|e| format!("downloading AMD FidelityFX SDK: {e}"))?;
    let mut reader = response.into_reader().take(EXPECTED_BYTES + 1);
    let mut out =
        fs::File::create(dest).map_err(|e| format!("creating FidelityFX download: {e}"))?;
    let received =
        io::copy(&mut reader, &mut out).map_err(|e| format!("saving FidelityFX download: {e}"))?;
    drop(out);
    if received != EXPECTED_BYTES || sha256_file(dest)? != EXPECTED_SHA256 {
        return Err(
            "The download did not match the published AMD FidelityFX SDK v2.3.0 package. No runtime files were installed."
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
        .args(FILES.iter().map(|file| format!("{ARCHIVE_SUBDIR}/{file}")))
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("opening the verified AMD FidelityFX ZIP with Windows tar: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "extracting AMD FidelityFX SDK: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(not(windows))]
fn extract_archive(_archive: &Path, _dest: &Path) -> Result<(), String> {
    Err("Installing AMD FidelityFX SDK is supported on Windows.".into())
}
