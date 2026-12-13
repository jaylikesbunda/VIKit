use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::ConsoleProfile;

const GIB: u64 = 1 << 30;
const MIN_PLAUSIBLE_VRAM: u64 = 64 * (1 << 20);
const MAX_PLAUSIBLE_VRAM: u64 = 256 * GIB;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: String,
    pub vram_bytes: u64,
    pub vendor: String,
    /// The display driver's `DriverVersion` string, as the registry has it.
    pub driver_version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareInfo {
    pub ram_bytes: u64,
    pub vram_bytes: u64,
    pub gpu_names: Vec<String>,
    pub gpu_vendor: String,
    /// The first adapter's display driver version (`32.0.16.3505`).
    #[serde(default)]
    pub driver_version: Option<String>,
    /// Windows hardware-accelerated GPU scheduling, as the display driver
    /// reports it (`HwSchMode` only when the driver does not answer).
    #[serde(default)]
    pub hags_enabled: bool,
    pub cpu_name: String,
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    pub suggested_profile: ConsoleProfile,
    pub suggestion_reason: String,
}

impl HardwareInfo {
    pub fn is_nvidia(&self) -> bool {
        self.gpu_vendor.eq_ignore_ascii_case("nvidia")
    }

    /// Whether the card can generate frames with DLSS (RTX 40-series or
    /// newer). Best-effort from the adapter name: an unknown name is not
    /// claimed, and the launcher falls back to AMD FSR frame generation.
    pub fn supports_dlss_frame_generation(&self) -> bool {
        if !self.is_nvidia() {
            return false;
        }
        matches!(self.rtx_generation(), Some(40 | 50))
    }

    /// The RTX generation the adapter names point at (20, 30, 40 or 50).
    /// Best-effort: names are all the launcher has without opening a D3D
    /// device, and an unknown name claims nothing.
    pub fn rtx_generation(&self) -> Option<u32> {
        let names = self.gpu_names.join(" ").to_ascii_lowercase();
        if names.contains("rtx 20") {
            return Some(20);
        }
        if names.contains("rtx 30") {
            return Some(30);
        }
        if names.contains("rtx 40") {
            return Some(40);
        }
        if names.contains("rtx 50") {
            return Some(50);
        }
        // Model numbers without the generation word (`GeForce RTX 3060`).
        names
            .split(|c: char| !c.is_ascii_digit())
            .filter(|part| part.len() == 4)
            .find_map(|part| match &part[..2] {
                "20" => Some(20),
                "30" => Some(30),
                "40" => Some(40),
                "50" => Some(50),
                _ => None,
            })
    }

    /// The driver branch (`580` for `32.0.15.8097`), or None when the
    /// registry value is missing or malformed.
    pub fn driver_branch(&self) -> Option<u32> {
        self.driver_version.as_deref().and_then(driver_branch)
    }

    /// Whether the native DLSS FG path may be offered. Err says why not.
    pub fn dlss_native_status(&self) -> Result<(), String> {
        if !self.is_nvidia() {
            return Err("NVIDIA DLSS FG needs an NVIDIA RTX card.".into());
        }
        if self.supports_dlss_frame_generation() {
            Ok(())
        } else {
            Err("NVIDIA DLSS FG needs an RTX 40/50 card.".into())
        }
    }

    /// Whether the downloaded SM86 backend may be offered. Err says which
    /// requirement failed, in words the launcher shows.
    pub fn dlss_sm86_status(&self) -> Result<(), String> {
        if !self.is_nvidia() {
            return Err(
                "The SM86 backend needs an NVIDIA RTX card. AMD and Intel cards use AMD FSR FG."
                    .into(),
            );
        }
        if !matches!(self.rtx_generation(), Some(20 | 30 | 40 | 50)) {
            return Err("The SM86 backend needs an NVIDIA RTX 20/30/40/50 card.".into());
        }
        match self.driver_branch() {
            None => Err(
                "The NVIDIA driver version could not be read from the display-class registry."
                    .into(),
            ),
            Some(branch) if branch < 580 => Err(format!(
                "NVIDIA driver 580 or newer is required for the SM86 backend (found {}).",
                self.driver_version
                    .as_deref()
                    .and_then(driver_parts)
                    .map_or_else(
                        || self.driver_version.clone().unwrap_or_else(|| "an older driver".into()),
                        |(major, minor)| format!("{major}.{minor:02}")
                    )
            )),
            Some(_) if !self.hags_enabled => Err(
                "Hardware-accelerated GPU scheduling (HAGS) must be on: Windows Settings > System > Display > Graphics > Change default graphics settings."
                    .into(),
            ),
            Some(_) => Ok(()),
        }
    }

    #[allow(dead_code)]
    pub fn supports_dlss_sm86_frame_generation(&self) -> bool {
        self.dlss_sm86_status().is_ok()
    }

    /// What the launcher picks when the user has not chosen otherwise.
    #[allow(dead_code)]
    pub fn default_frame_gen_backend(&self) -> FrameGenBackend {
        if self.supports_dlss_frame_generation() {
            FrameGenBackend::Native
        } else if self.supports_dlss_sm86_frame_generation() {
            FrameGenBackend::Sm86
        } else {
            FrameGenBackend::Fsr
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameGenBackend {
    Native,
    Sm86,
    Fsr,
}

/// The marketing branch of an NVIDIA display driver version. Windows
/// stores something like `32.0.16.3505`; the last five digits are the
/// branch and minor version (`635.05`).
pub fn driver_branch(version: &str) -> Option<u32> {
    driver_parts(version).map(|(branch, _)| branch)
}

/// The branch and minor version (`(635, 5)` for `32.0.16.3505`).
pub fn driver_parts(version: &str) -> Option<(u32, u32)> {
    let digits: String = version.chars().filter(char::is_ascii_digit).collect();
    let tail = digits.get(digits.len().checked_sub(5)?..)?;
    Some((tail[..3].parse().ok()?, tail[3..].parse().ok()?))
}

pub fn detect_hardware() -> HardwareInfo {
    static CACHED: std::sync::OnceLock<HardwareInfo> = std::sync::OnceLock::new();
    CACHED.get_or_init(detect_hardware_fresh).clone()
}

pub fn detect_hardware_fresh() -> HardwareInfo {
    let ram_bytes = physical_memory_bytes();
    let gpus = detect_gpus();
    let vram_bytes = gpus.first().map_or(0, |gpu| gpu.vram_bytes);
    let gpu_names: Vec<String> = gpus.iter().map(|gpu| gpu.name.clone()).collect();
    let gpu_vendor = vendor_for(&gpu_names);
    let driver_version = gpus.first().and_then(|gpu| gpu.driver_version.clone());
    let hags_enabled = hags_enabled();
    let (cpu_name, cpu_cores, cpu_threads) = detect_cpu();
    let (suggested_profile, suggestion_reason) =
        suggest_profile(vram_bytes, ram_bytes, cpu_threads, &gpu_names);
    HardwareInfo {
        ram_bytes,
        vram_bytes,
        gpu_names,
        gpu_vendor,
        driver_version,
        hags_enabled,
        cpu_name,
        cpu_cores,
        cpu_threads,
        suggested_profile,
        suggestion_reason,
    }
}

/// Pick a console profile from what was actually detected. Each branch records
/// the fact that decided it, so the UI never has to guess why.
fn suggest_profile(
    vram_bytes: u64,
    ram_bytes: u64,
    cpu_threads: u32,
    gpu_names: &[String],
) -> (ConsoleProfile, String) {
    let vram = vram_bytes as f64 / GIB as f64;
    let ram = ram_bytes as f64 / GIB as f64;
    if vram_bytes == 0 && ram_bytes == 0 && cpu_threads == 0 {
        return (
            ConsoleProfile::SeriesX,
            "Memory and CPU could not be detected; Series X is the safe default".into(),
        );
    }
    let integrated = gpu_names.iter().any(|name| is_integrated_gpu(name));
    if vram_bytes > 0 && !integrated && vram <= 12.5 {
        return (
            ConsoleProfile::SeriesS,
            format!("{vram:.1} GB of dedicated video memory fits Series S"),
        );
    }
    if ram_bytes > 0 && ram <= 20.5 {
        return (
            ConsoleProfile::SeriesS,
            format!("{ram:.1} GB of system memory fits Series S"),
        );
    }
    if cpu_threads > 0 && cpu_threads <= 8 {
        return (
            ConsoleProfile::SeriesS,
            format!("{cpu_threads} CPU threads are closest to the Series S target"),
        );
    }
    let detail = if vram_bytes > 0 {
        format!("{vram:.1} GB VRAM")
    } else {
        "video memory unknown".into()
    };
    (
        ConsoleProfile::SeriesX,
        format!("{detail}, {ram:.1} GB RAM, {cpu_threads} threads are closest to Series X"),
    )
}

fn is_integrated_gpu(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("uhd graphics")
        || name.contains("iris")
        || name.contains("hd graphics")
        || name.contains("radeon(tm) graphics")
        || name.contains("radeon graphics")
        || name.contains("vega 8")
        || name.contains("vega 11")
        || name.contains("apple m")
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
    } else if all.contains("amd")
        || all.contains("radeon")
        || all.contains("advanced micro devices")
    {
        "amd".into()
    } else if all.contains("intel") || all.contains("arc") {
        "intel".into()
    } else {
        "unknown".into()
    }
}

fn is_software_adapter(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "microsoft basic display",
        "microsoft basic render",
        "remote display",
        "indirect display",
        "virtual display",
        "virtualbox",
        "vmware",
        "hyper-v",
        "citrix",
        "parsec",
        "dameware",
        "spacedesk",
        "displaylink",
    ]
    .iter()
    .any(|needle| name.contains(needle))
}

fn plausible_vram(bytes: u64) -> u64 {
    if !(MIN_PLAUSIBLE_VRAM..=MAX_PLAUSIBLE_VRAM).contains(&bytes) || bytes == u64::from(u32::MAX) {
        0
    } else {
        bytes
    }
}

#[cfg(windows)]
fn physical_memory_bytes() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{
        GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };

    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 && status.ullTotalPhys > 0 {
        return status.ullTotalPhys;
    }
    let mut kib = 0u64;
    if unsafe { GetPhysicallyInstalledSystemMemory(&mut kib) } != 0 {
        kib.saturating_mul(1024)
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

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let class_path =
        r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let class = hklm
        .open_subkey(class_path)
        .or_else(|_| {
            hklm.open_subkey(
                r"SYSTEM\ControlSet001\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}",
            )
        })
        .ok();
    let mut gpus: Vec<GpuInfo> = Vec::new();
    if let Some(class) = class {
        for key_name in class.enum_keys().filter_map(Result::ok) {
            if !key_name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Ok(key) = class.open_subkey(&key_name) else {
                continue;
            };
            let name: String = key.get_value("DriverDesc").unwrap_or_default();
            let name = name.trim().to_owned();
            if name.is_empty() || is_software_adapter(&name) {
                continue;
            }
            let vram_bytes = vram_from_key(&key);
            let vendor = vendor_for(std::slice::from_ref(&name));
            if let Some(existing) = gpus
                .iter_mut()
                .find(|gpu| gpu.name.eq_ignore_ascii_case(&name))
            {
                existing.vram_bytes = existing.vram_bytes.max(vram_bytes);
                if existing.driver_version.is_none() {
                    existing.driver_version = key
                        .get_value::<String, _>("DriverVersion")
                        .ok()
                        .map(|v| v.trim().to_owned())
                        .filter(|v| !v.is_empty());
                }
            } else {
                gpus.push(GpuInfo {
                    name,
                    vram_bytes,
                    vendor,
                    driver_version: key
                        .get_value::<String, _>("DriverVersion")
                        .ok()
                        .map(|v| v.trim().to_owned())
                        .filter(|v| !v.is_empty()),
                });
            }
        }
    }
    gpus.sort_by(|a, b| {
        b.vram_bytes
            .cmp(&a.vram_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
    gpus
}

#[cfg(windows)]
fn vram_from_key(key: &winreg::RegKey) -> u64 {
    let qword = key
        .get_value::<u64, _>("HardwareInformation.qwMemorySize")
        .ok()
        .map(plausible_vram)
        .filter(|value| *value > 0);
    if let Some(value) = qword {
        return value;
    }
    // Some drivers store the same QWORD as raw binary.
    if let Ok(raw) = key.get_raw_value("HardwareInformation.qwMemorySize") {
        if raw.bytes.len() >= 8 {
            let mut bytes = [0u8; 8];
            bytes.copy_from_slice(&raw.bytes[..8]);
            let value = plausible_vram(u64::from_le_bytes(bytes));
            if value > 0 {
                return value;
            }
        }
    }
    key.get_value::<u32, _>("HardwareInformation.MemorySize")
        .ok()
        .map(|value| plausible_vram(u64::from(value)))
        .filter(|value| *value > 0)
        .or_else(|| {
            key.get_value::<u32, _>("AdapterRAM")
                .ok()
                .map(|value| plausible_vram(u64::from(value)))
                .filter(|value| *value > 0 && *value != 4 * GIB)
        })
        .unwrap_or(0)
}

#[cfg(windows)]
fn detect_cpu() -> (String, u32, u32) {
    use windows_sys::Win32::System::SystemInformation::GetLogicalProcessorInformation;
    use windows_sys::Win32::System::SystemInformation::{
        RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let name = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
        .ok()
        .and_then(|key| key.get_value::<String, _>("ProcessorNameString").ok())
        .map(|name| name.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|name| !name.is_empty())
        .or_else(|| std::env::var("PROCESSOR_IDENTIFIER").ok())
        .unwrap_or_else(|| "Unknown CPU".into());

    let threads = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
    let mut length = 0u32;
    // SAFETY: a size query with no buffer.
    unsafe { GetLogicalProcessorInformation(std::ptr::null_mut(), &mut length) };
    let mut cores = 0u32;
    if length as usize >= std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>() {
        let count = length as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        let mut records: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> =
            vec![unsafe { std::mem::zeroed() }; count];
        // SAFETY: the buffer is exactly the size the API asked for.
        if unsafe { GetLogicalProcessorInformation(records.as_mut_ptr(), &mut length) } != 0 {
            cores = records
                .iter()
                .filter(|record| record.Relationship == RelationProcessorCore)
                .count() as u32;
        }
    }
    if cores == 0 {
        cores = (threads / 2).max(1);
    }
    (name, cores, threads)
}

#[cfg(not(windows))]
fn detect_gpus() -> Vec<GpuInfo> {
    Vec::new()
}

#[cfg(not(windows))]
fn detect_cpu() -> (String, u32, u32) {
    ("Unknown CPU".into(), 0, 0)
}

/// Windows hardware-accelerated GPU scheduling: `HwSchMode=2` means on.
/// A missing value counts as off, since the backend refuses without it.
#[cfg(windows)]
fn hags_enabled() -> bool {
    // The driver's own report first: Windows 11 turns HAGS on by default
    // for supported GPUs without writing `HwSchMode`, so a missing value is
    // not "off".
    if let Some(enabled) = hags_from_driver() {
        return enabled;
    }
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    match RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers")
        .and_then(|key| key.get_value::<u32, _>("HwSchMode"))
    {
        Ok(mode) => mode == 2,
        // No value and no driver answer: the Windows default, which the
        // launcher cannot read; do not block on it (the runtime falls back
        // to FSR FG if the backend cannot start).
        Err(_) => true,
    }
}

/// Whether any adapter reports hardware-accelerated GPU scheduling on, from
/// the kernel display interface (`KMTQAITYPE_WDDM_2_7_CAPS`). None when the
/// query is unavailable or no adapter answers.
#[cfg(windows)]
fn hags_from_driver() -> Option<bool> {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AdapterInfo {
        adapter: u32,
        luid_low: u32,
        luid_high: i32,
        sources: u32,
        precise_present_regions: i32,
    }
    #[repr(C)]
    struct EnumAdapters2 {
        count: u32,
        adapters: *mut AdapterInfo,
    }
    #[repr(C)]
    struct QueryAdapterInfo {
        adapter: u32,
        kind: u32,
        data: *mut core::ffi::c_void,
        size: u32,
    }
    #[repr(C)]
    struct CloseAdapter {
        adapter: u32,
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn D3DKMTEnumAdapters2(args: *mut EnumAdapters2) -> i32;
        fn D3DKMTQueryAdapterInfo(args: *mut QueryAdapterInfo) -> i32;
        fn D3DKMTCloseAdapter(args: *const CloseAdapter) -> i32;
    }
    const KMTQAITYPE_WDDM_2_7_CAPS: u32 = 70;

    let mut list = EnumAdapters2 {
        count: 0,
        adapters: std::ptr::null_mut(),
    };
    // SAFETY: a count query with no buffer.
    if unsafe { D3DKMTEnumAdapters2(&mut list) } < 0 || list.count == 0 {
        return None;
    }
    let mut adapters = vec![AdapterInfo::default(); list.count as usize];
    list.adapters = adapters.as_mut_ptr();
    // SAFETY: the buffer holds `count` records, as the first call asked.
    if unsafe { D3DKMTEnumAdapters2(&mut list) } < 0 {
        return None;
    }
    adapters.truncate(list.count as usize);
    let mut answer = None;
    for a in &adapters {
        let mut caps = 0u32;
        let mut query = QueryAdapterInfo {
            adapter: a.adapter,
            kind: KMTQAITYPE_WDDM_2_7_CAPS,
            data: (&mut caps as *mut u32).cast(),
            size: 4,
        };
        // SAFETY: `caps` is the 4-byte D3DKMT_WDDM_2_7_CAPS the query fills.
        if unsafe { D3DKMTQueryAdapterInfo(&mut query) } >= 0 {
            let (supported, enabled) = hags_bits(caps);
            if supported {
                answer = Some(answer.unwrap_or(false) || enabled);
            }
        }
    }
    for a in &adapters {
        // SAFETY: each handle came from the enumeration and is closed once.
        unsafe { D3DKMTCloseAdapter(&CloseAdapter { adapter: a.adapter }) };
    }
    answer
}

/// `D3DKMT_WDDM_2_7_CAPS`: bit 0 HwSchSupported, bit 1 HwSchEnabled.
fn hags_bits(caps: u32) -> (bool, bool) {
    (caps & 1 != 0, caps & 2 != 0)
}

#[cfg(not(windows))]
fn hags_enabled() -> bool {
    false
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
    #[cfg(windows)]
    #[test]
    #[ignore = "reads this machine's adapters"]
    fn hags_from_driver_on_this_machine() {
        println!(
            "hags from driver: {:?}, hags_enabled: {}",
            hags_from_driver(),
            hags_enabled()
        );
    }

    #[test]
    fn hags_bits_read_supported_and_enabled() {
        assert_eq!(hags_bits(0), (false, false));
        assert_eq!(hags_bits(1), (true, false));
        assert_eq!(hags_bits(3), (true, true));
        assert_eq!(hags_bits(0b111), (true, true));
    }

    use super::*;

    #[test]
    fn detects_gpu_vendor_from_names() {
        assert_eq!(vendor_for(&["NVIDIA Example".into()]), "nvidia");
        assert_eq!(vendor_for(&["AMD Radeon Example".into()]), "amd");
        assert_eq!(vendor_for(&["Advanced Micro Devices, Inc.".into()]), "amd");
        assert_eq!(vendor_for(&["Intel Arc Example".into()]), "intel");
        assert_eq!(vendor_for(&["Basic Display".into()]), "unknown");
    }

    #[test]
    fn skips_software_and_virtual_adapters() {
        assert!(is_software_adapter("Microsoft Basic Display Adapter"));
        assert!(is_software_adapter("VMware SVGA 3D"));
        assert!(is_software_adapter("Parsec Virtual Display"));
        assert!(!is_software_adapter("NVIDIA GeForce RTX 3060"));
        assert!(!is_software_adapter("AMD Radeon RX 7900 XTX"));
    }

    #[test]
    fn rejects_implausible_video_memory() {
        assert_eq!(plausible_vram(0), 0);
        assert_eq!(plausible_vram(u64::from(u32::MAX)), 0);
        assert_eq!(plausible_vram(64 << 20), 64 << 20);
        assert_eq!(plausible_vram(512 * GIB), 0);
    }

    #[test]
    fn a_twelve_gigabyte_card_is_series_s() {
        let (profile, reason) =
            suggest_profile(12 * GIB, 32 * GIB, 12, &["NVIDIA GeForce RTX 3060".into()]);
        assert_eq!(profile, ConsoleProfile::SeriesS);
        assert!(reason.contains("video memory"), "{reason}");
    }

    #[test]
    fn dlss_frame_generation_needs_a_40_series_or_newer_nvidia_card() {
        let card = |name: &str, vendor: &str| HardwareInfo {
            ram_bytes: 32 * GIB,
            vram_bytes: 12 * GIB,
            gpu_names: vec![name.into()],
            gpu_vendor: vendor.into(),
            driver_version: Some("32.0.15.8097".into()),
            hags_enabled: true,
            cpu_name: "Example CPU".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            suggested_profile: ConsoleProfile::SeriesS,
            suggestion_reason: "test".into(),
        };
        assert!(!card("NVIDIA GeForce RTX 3060", "nvidia").supports_dlss_frame_generation());
        assert!(!card("AMD Radeon RX 7900 XTX", "amd").supports_dlss_frame_generation());
        assert!(card("NVIDIA GeForce RTX 4070", "nvidia").supports_dlss_frame_generation());
        assert!(card("NVIDIA GeForce RTX 4090", "nvidia").supports_dlss_frame_generation());
        assert!(card("NVIDIA GeForce RTX 5070 Ti", "nvidia").supports_dlss_frame_generation());
    }

    #[test]
    fn reads_the_nvidia_driver_branch_from_the_registry_version() {
        assert_eq!(driver_branch("32.0.16.3505"), Some(635));
        assert_eq!(driver_parts("32.0.16.3505"), Some((635, 5)));
        assert_eq!(driver_branch("32.0.15.8097"), Some(580));
        assert_eq!(driver_branch("31.0.15.3699"), Some(536));
        assert_eq!(driver_branch(""), None);
        assert_eq!(driver_branch("not a version"), None);
    }

    #[test]
    fn an_rtx_3060_with_a_new_driver_gets_the_sm86_mode() {
        let card = |driver: &str, hags: bool| HardwareInfo {
            ram_bytes: 32 * GIB,
            vram_bytes: 12 * GIB,
            gpu_names: vec!["NVIDIA GeForce RTX 3060".into()],
            gpu_vendor: "nvidia".into(),
            driver_version: Some(driver.into()),
            hags_enabled: hags,
            cpu_name: "Example CPU".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            suggested_profile: ConsoleProfile::SeriesS,
            suggestion_reason: "test".into(),
        };
        assert!(card("32.0.16.3505", true).supports_dlss_sm86_frame_generation());
        assert!(!card("31.0.15.3699", true).supports_dlss_sm86_frame_generation());
        assert!(!card("32.0.16.3505", false).supports_dlss_sm86_frame_generation());
        let old = card("31.0.15.3699", true).dlss_sm86_status().unwrap_err();
        assert!(old.contains("580") && old.contains("536.99"), "{old}");
        let hags = card("32.0.16.3505", false).dlss_sm86_status().unwrap_err();
        assert!(
            hags.contains("HAGS") && hags.contains("Hardware-accelerated"),
            "{hags}"
        );
    }

    #[test]
    fn the_dlss_backend_choice_follows_generation_and_vendor() {
        let card = |name: &str, vendor: &str| HardwareInfo {
            ram_bytes: 32 * GIB,
            vram_bytes: 12 * GIB,
            gpu_names: vec![name.into()],
            gpu_vendor: vendor.into(),
            driver_version: Some("32.0.16.3505".into()),
            hags_enabled: true,
            cpu_name: "Example CPU".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            suggested_profile: ConsoleProfile::SeriesS,
            suggestion_reason: "test".into(),
        };
        let rtx2080 = card("NVIDIA GeForce RTX 2080", "nvidia");
        assert!(rtx2080.supports_dlss_sm86_frame_generation());
        assert!(!rtx2080.supports_dlss_frame_generation());
        assert_eq!(rtx2080.default_frame_gen_backend(), FrameGenBackend::Sm86);
        let rtx3060 = card("NVIDIA GeForce RTX 3060", "nvidia");
        assert!(rtx3060.supports_dlss_sm86_frame_generation());
        assert!(!rtx3060.supports_dlss_frame_generation());
        assert_eq!(rtx3060.default_frame_gen_backend(), FrameGenBackend::Sm86);
        assert!(rtx3060.dlss_native_status().unwrap_err().contains("40/50"));
        let rtx4070 = card("NVIDIA GeForce RTX 4070", "nvidia");
        assert!(rtx4070.supports_dlss_frame_generation());
        assert!(rtx4070.supports_dlss_sm86_frame_generation());
        assert_eq!(rtx4070.default_frame_gen_backend(), FrameGenBackend::Native);
        let rtx5070 = card("NVIDIA GeForce RTX 5070", "nvidia");
        assert!(rtx5070.supports_dlss_frame_generation());
        assert!(rtx5070.supports_dlss_sm86_frame_generation());
        assert_eq!(rtx5070.default_frame_gen_backend(), FrameGenBackend::Native);
        let gtx1660 = card("NVIDIA GeForce GTX 1660", "nvidia");
        assert!(!gtx1660.supports_dlss_frame_generation());
        assert!(!gtx1660.supports_dlss_sm86_frame_generation());
        assert_eq!(gtx1660.default_frame_gen_backend(), FrameGenBackend::Fsr);
        let amd = card("AMD Radeon RX 7900 XTX", "amd");
        assert!(!amd.supports_dlss_frame_generation());
        assert!(!amd.supports_dlss_sm86_frame_generation());
        assert_eq!(amd.default_frame_gen_backend(), FrameGenBackend::Fsr);
        assert!(amd.dlss_native_status().unwrap_err().contains("NVIDIA"));
        assert!(amd.dlss_sm86_status().unwrap_err().contains("FSR"));
        let intel = card("Intel Arc A770", "intel");
        assert!(!intel.supports_dlss_frame_generation());
        assert!(!intel.supports_dlss_sm86_frame_generation());
        assert_eq!(intel.default_frame_gen_backend(), FrameGenBackend::Fsr);
    }

    #[test]
    fn an_rtx_4070_defaults_to_native_dlss_with_the_sm86_alternative_and_amd_gets_fsr() {
        let card = |name: &str, vendor: &str| HardwareInfo {
            ram_bytes: 32 * GIB,
            vram_bytes: 12 * GIB,
            gpu_names: vec![name.into()],
            gpu_vendor: vendor.into(),
            driver_version: Some("32.0.16.3505".into()),
            hags_enabled: true,
            cpu_name: "Example CPU".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            suggested_profile: ConsoleProfile::SeriesS,
            suggestion_reason: "test".into(),
        };
        let rtx4070 = card("NVIDIA GeForce RTX 4070", "nvidia");
        assert!(rtx4070.supports_dlss_frame_generation());
        assert!(rtx4070.supports_dlss_sm86_frame_generation());
        assert_eq!(rtx4070.default_frame_gen_backend(), FrameGenBackend::Native);
        let amd = card("AMD Radeon RX 7900 XTX", "amd");
        assert!(!amd.supports_dlss_sm86_frame_generation());
        assert!(amd.dlss_sm86_status().unwrap_err().contains("FSR"));
    }

    #[test]
    fn a_discrete_card_with_roomy_memory_is_series_x() {
        let (profile, reason) =
            suggest_profile(24 * GIB, 32 * GIB, 16, &["NVIDIA GeForce RTX 4090".into()]);
        assert_eq!(profile, ConsoleProfile::SeriesX);
        assert!(reason.contains("24.0 GB VRAM"), "{reason}");
    }

    #[test]
    fn an_igpu_does_not_claim_its_shared_memory_as_dedicated() {
        let (profile, _) = suggest_profile(
            16 * GIB,
            16 * GIB,
            12,
            &["Intel(R) UHD Graphics 770".into()],
        );
        assert_eq!(profile, ConsoleProfile::SeriesS);
    }

    #[test]
    fn an_eight_thread_machine_falls_back_to_series_s() {
        let (profile, reason) = suggest_profile(0, 32 * GIB, 8, &[]);
        assert_eq!(profile, ConsoleProfile::SeriesS);
        assert!(reason.contains("threads"), "{reason}");
    }

    #[cfg(windows)]
    #[test]
    fn detects_this_machine_without_panicking() {
        let hardware = detect_hardware();
        eprintln!("detected hardware: {hardware:?}");
        assert!(!hardware.cpu_name.is_empty());
        assert!(hardware.cpu_threads > 0, "no logical processors detected");
        assert!(hardware.ram_bytes > 0, "no physical memory detected");
    }
}
