use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::ConsoleProfile;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: String,
    pub vram_bytes: u64,
    pub vendor: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareInfo {
    pub ram_bytes: u64,
    pub vram_bytes: u64,
    pub gpu_names: Vec<String>,
    pub gpu_vendor: String,
    pub suggested_profile: ConsoleProfile,
    pub suggestion_reason: String,
}

impl HardwareInfo {
    pub fn is_nvidia(&self) -> bool {
        self.gpu_vendor.eq_ignore_ascii_case("nvidia")
    }
}

pub fn detect_hardware() -> HardwareInfo {
    let ram_bytes = physical_memory_bytes();
    let gpus = detect_gpus();
    let vram_bytes = gpus.iter().map(|g| g.vram_bytes).max().unwrap_or(0);
    let gpu_names: Vec<String> = gpus.iter().map(|g| g.name.clone()).collect();
    let gpu_vendor = vendor_for(&gpu_names);
    let ram_gb = ram_bytes as f64 / 1024.0 / 1024.0 / 1024.0;
    let vram_gb = vram_bytes as f64 / 1024.0 / 1024.0 / 1024.0;
    let series_s = (vram_gb > 0.0 && vram_gb <= 12.5) || (ram_gb > 0.0 && ram_gb <= 20.5);
    let suggested_profile = if series_s {
        ConsoleProfile::SeriesS
    } else {
        ConsoleProfile::SeriesX
    };
    let suggestion_reason = if vram_bytes == 0 && ram_bytes == 0 {
        "hardware memory could not be detected; Series X is the default".to_string()
    } else {
        format!("{vram_gb:.1} GB VRAM / {ram_gb:.1} GB RAM detected")
    };
    HardwareInfo {
        ram_bytes,
        vram_bytes,
        gpu_names,
        gpu_vendor,
        suggested_profile,
        suggestion_reason,
    }
}

fn vendor_for(names: &[String]) -> String {
    let all = names.join(" ").to_ascii_lowercase();
    if all.contains("nvidia")
        || all.contains("geforce")
        || all.contains("quadro")
        || all.contains("rtx")
        || all.contains("gtx")
    {
        "nvidia".into()
    } else if all.contains("amd") || all.contains("radeon") {
        "amd".into()
    } else if all.contains("intel") || all.contains("arc") {
        "intel".into()
    } else {
        "unknown".into()
    }
}

#[cfg(windows)]
fn physical_memory_bytes() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
        status.ullTotalPhys
    } else {
        0
    }
}

#[cfg(not(windows))]
fn physical_memory_bytes() -> u64 {
    0
}

#[cfg(windows)]
fn detect_gpus() -> Vec<GpuInfo> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let mut gpus = Vec::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let Ok(class) = hklm
        .open_subkey(r"SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}")
    else {
        return gpus;
    };
    for key_name in class.enum_keys().filter_map(Result::ok) {
        if !key_name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(key) = class.open_subkey(&key_name) else {
            continue;
        };
        let name: String = key.get_value("DriverDesc").unwrap_or_default();
        if name.trim().is_empty() {
            continue;
        }
        let vram_bytes = key
            .get_value::<u64, _>("HardwareInformation.qwMemorySize")
            .or_else(|_| {
                key.get_value::<u32, _>("HardwareInformation.qwMemorySize")
                    .map(u64::from)
            })
            .or_else(|_| key.get_value::<u32, _>("AdapterRAM").map(u64::from))
            .unwrap_or(0);
        gpus.push(GpuInfo {
            vendor: vendor_for(std::slice::from_ref(&name)),
            name,
            vram_bytes,
        });
    }
    gpus.sort_by_key(|g| std::cmp::Reverse(g.vram_bytes));
    gpus
}

#[cfg(not(windows))]
fn detect_gpus() -> Vec<GpuInfo> {
    Vec::new()
}

#[cfg(windows)]
pub fn disk_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free_available = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            &mut total,
            &mut total_free,
        )
    };
    if ok == 0 {
        None
    } else {
        Some((free_available, total))
    }
}

#[cfg(not(windows))]
pub fn disk_space(_path: &Path) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_gpu_vendor_from_names() {
        assert_eq!(vendor_for(&["NVIDIA Example".into()]), "nvidia");
        assert_eq!(vendor_for(&["AMD Radeon Example".into()]), "amd");
        assert_eq!(vendor_for(&["Intel Arc Example".into()]), "intel");
        assert_eq!(vendor_for(&["Basic Display".into()]), "unknown");
    }
}
