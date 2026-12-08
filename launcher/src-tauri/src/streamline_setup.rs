use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::{hardware, sha256::sha256_file};

// Keep this in sync with the Streamline ABI version expected by the VIKit runtime.
const VERSION: &str = "2.14.16";
const DOWNLOAD: &str = "https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip";
const EXPECTED_BYTES: u64 = 276_016_170;
const EXPECTED_SHA256: &str = "32041e51db0cab709a271b72a352281b690c2abbd669a827809401a5dd23956b";
const FILES: &[&str] = &[
    "sl.interposer.dll",
    "sl.common.dll",
    "sl.pcl.dll",
    "sl.reflex.dll",
    "sl.dlss.dll",
    "nvngx_dlss.dll",
    "sl.dlss_g.dll",
    "nvngx_dlssg.dll",
    "nvngx_dlss.license.txt",
    "reflex.license.txt",
];
static INSTALL: Mutex<()> = Mutex::new(());

pub fn install(config_dir: &Path) -> Result<PathBuf, String> {
    let _guard = INSTALL.lock().unwrap_or_else(|e| e.into_inner());
    let root = config_dir.join("streamline");
    fs::create_dir_all(&root).map_err(|e| format!("creating Streamline install directory: {e}"))?;
    let destination = root.join(format!("v{VERSION}"));
    if installation_complete(&destination) {
        return Ok(destination);
    }
    if destination.exists() {
        return Err(format!("The managed Streamline install at {} is incomplete. Move that folder aside and retry, or select a working Streamline folder.", destination.display()));
    }
    if hardware::disk_space(&root).is_some_and(|(free, _)| free < 2 * EXPECTED_BYTES) {
        return Err("Free at least 527 MiB on the VIKit app data drive before downloading and extracting Streamline.".into());
    }

    let workspace = tempfile::Builder::new()
        .prefix(".streamline-")
        .tempdir_in(&root)
        .map_err(|e| format!("creating Streamline staging directory: {e}"))?;
    let archive = workspace.path().join("streamline.zip");
    download_archive(&archive)?;
    let extracted = workspace.path().join("extracted");
    fs::create_dir(&extracted)
        .map_err(|e| format!("creating Streamline extraction folder: {e}"))?;
    extract_archive(&archive, &extracted)?;
    let runtime_files = extracted.join("bin/x64");
    fs::rename(
        extracted.join("license.txt"),
        runtime_files.join("Streamline-LICENSE.txt"),
    )
    .map_err(|e| format!("saving Streamline license: {e}"))?;
    if !installation_complete(&runtime_files) {
        return Err(
            "The verified NVIDIA release did not contain all expected Streamline runtime files."
                .into(),
        );
    }
    if let Err(e) = fs::rename(&runtime_files, &destination) {
        // A second launcher may have finished the same download in the meantime.
        if !installation_complete(&destination) {
            return Err(format!("publishing Streamline install: {e}"));
        }
    }
    Ok(destination)
}

/// Returns the managed Streamline folder if all required runtime DLLs are present.
pub fn managed_dir_if_complete(config_dir: &Path) -> Option<PathBuf> {
    let dir = config_dir.join("streamline").join(format!("v{VERSION}"));
    installation_complete(&dir).then_some(dir)
}

pub fn installation_complete(directory: &Path) -> bool {
    FILES
        .iter()
        .copied()
        .chain(["Streamline-LICENSE.txt"])
        .all(|name| {
            fs::metadata(directory.join(name)).is_ok_and(|info| info.is_file() && info.len() > 0)
        })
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
        .map_err(|e| format!("downloading NVIDIA Streamline: {e}"))?;
    let mut reader = response.into_reader().take(EXPECTED_BYTES + 1);
    let mut out =
        fs::File::create(dest).map_err(|e| format!("creating Streamline download: {e}"))?;
    let received =
        io::copy(&mut reader, &mut out).map_err(|e| format!("saving Streamline download: {e}"))?;
    drop(out);
    if received != EXPECTED_BYTES || sha256_file(dest)? != EXPECTED_SHA256 {
        return Err("The download did not match the published NVIDIA Streamline package. No runtime files were installed.".into());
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
        .args(FILES.iter().map(|file| format!("bin/x64/{file}")))
        .arg("license.txt")
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("opening the verified SDK ZIP with Windows tar: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "extracting Streamline SDK: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(not(windows))]
fn extract_archive(_archive: &Path, _dest: &Path) -> Result<(), String> {
    Err("Installing Streamline is supported on Windows.".into())
}
