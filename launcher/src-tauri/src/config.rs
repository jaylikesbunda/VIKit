use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CONFIG_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub settings: GlobalSettings,
    #[serde(default)]
    pub games: Vec<GameEntry>,
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            settings: GlobalSettings::default(),
            games: Vec::new(),
        }
    }
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum ProfileChoice {
    #[default]
    Auto,
    SeriesS,
    SeriesX,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConsoleProfile {
    SeriesS,
    SeriesX,
}

impl ConsoleProfile {
    pub fn as_cli(self) -> &'static str {
        match self {
            Self::SeriesS => "series-s",
            Self::SeriesX => "series-x",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SeriesS => "Series S",
            Self::SeriesX => "Series X",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
pub enum Resolution {
    #[serde(rename = "auto")]
    #[default]
    Auto,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1080p-1440p")]
    P1080To1440,
    #[serde(rename = "1440p")]
    P1440,
    /// The title's own fourth size (`1664x936`); only the `larp` runtime
    /// offers it, so the other path maps it to 1080p.
    #[serde(rename = "1664x936")]
    P1664x936,
    #[serde(rename = "4k")]
    Uhd4K,
}

impl Resolution {
    /// The output size `larp` reports for this choice, or `None` for auto.
    pub fn larp_size(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::P1080 => Some("1920x1080"),
            Self::P1080To1440 | Self::P1440 => Some("2560x1440"),
            Self::P1664x936 => Some("1664x936"),
            Self::Uhd4K => Some("3840x2160"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum RayTracingMode {
    #[default]
    Auto,
    Off,
    RtTrace,
    RtBvhAperture,
    RtDxr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum DlssMode {
    #[default]
    Off,
    Dlaa,
    Quality,
    Balanced,
    Performance,
    /// One third of the output per side, the title's smallest ratio.
    #[serde(rename = "ultra-performance")]
    UltraPerformance,
}

impl DlssMode {
    pub fn as_env(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Dlaa => Some("dlaa"),
            Self::Quality => Some("quality"),
            Self::Balanced => Some("balanced"),
            Self::Performance => Some("performance"),
            Self::UltraPerformance => Some("ultra performance"),
        }
    }

    /// The render scale `larp` reads from `LARP_UPSCALER_SCALE`.
    pub fn larp_scale(self) -> Option<f64> {
        match self {
            Self::Off => None,
            Self::Dlaa => Some(1.0),
            Self::Quality => Some(2.0 / 3.0),
            Self::Balanced => Some(0.58),
            Self::Performance => Some(0.5),
            Self::UltraPerformance => Some(1.0 / 3.0),
        }
    }
}

/// The driver's DLSS render preset (`LARP_DLSS_PRESET`): `Auto` leaves the
/// variable unset so the runtime keeps its own default.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DlssPreset {
    #[default]
    Auto,
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
}

impl DlssPreset {
    pub fn as_env(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::A => Some("A"),
            Self::B => Some("B"),
            Self::C => Some("C"),
            Self::D => Some("D"),
            Self::E => Some("E"),
            Self::F => Some("F"),
            Self::G => Some("G"),
            Self::H => Some("H"),
            Self::I => Some("I"),
            Self::J => Some("J"),
            Self::K => Some("K"),
            Self::L => Some("L"),
            Self::M => Some("M"),
        }
    }
}

/// How many texture levels below the title's own choice `larp` asks for
/// (`LARP_TEXTURE_DETAIL`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TextureDetail {
    #[default]
    Full,
    OneLevelDown,
    TwoLevelsDown,
}

impl TextureDetail {
    pub fn as_env(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::OneLevelDown => "1 level down",
            Self::TwoLevelsDown => "2 levels down",
        }
    }
}

/// `LARP_MOTION_BLUR`: `Auto` leaves the title's own value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MotionBlur {
    #[default]
    Auto,
    Off,
    On,
}

impl MotionBlur {
    pub fn as_env(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Off => Some("off"),
            Self::On => Some("on"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpscalerBackend {
    #[default]
    Auto,
    Off,
    Dlss,
    Fsr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FrameGenMode {
    #[default]
    Off,
    Dlss,
    /// DLSS frame generation through the SM86 backend.
    #[serde(rename = "dlss-sm86")]
    DlssSm86,
    Fsr,
}

/// 6f89139 merged the two DLSS choices. A plain `dlss` saved on an RTX 20/30
/// card meant the SM86 backend there; on RTX 40/50 it stays native.
pub fn migrated_frame_gen_mode(mode: FrameGenMode, rtx_generation: Option<u32>) -> FrameGenMode {
    match (mode, rtx_generation) {
        (FrameGenMode::Dlss, Some(20 | 30)) => FrameGenMode::DlssSm86,
        _ => mode,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ReflexMode {
    #[default]
    Off,
    On,
    Boost,
}

impl ReflexMode {
    pub fn as_env(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::On => Some("on"),
            Self::Boost => Some("boost"),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProfile {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default)]
    pub cache_dir: Option<PathBuf>,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub added_at: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedState {
    #[serde(default)]
    pub shaders_at: Option<u64>,
    #[serde(default)]
    pub warm_used_at: Option<u64>,
    #[serde(default)]
    pub warm_full_at: Option<u64>,
}

/// What the runtime said at the end of a session about the pipelines it
/// made at their first draw in the world (`pipelines      in play: ...`).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPipelines {
    /// Pipelines made at first draw in play.
    #[serde(default)]
    pub made: u64,
    /// Of those, compiled by the driver.
    #[serde(default)]
    pub compiled: u64,
    /// Of those, created from saved blobs.
    #[serde(default)]
    pub from_blobs: u64,
    /// Milliseconds the game waited on them.
    #[serde(default)]
    pub wait_ms: u64,
    /// Draws and dispatches dropped meanwhile.
    #[serde(default)]
    pub dropped: u64,
    /// When the session ended (unix seconds).
    #[serde(default)]
    pub at: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModFeed {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSettings {
    #[serde(default)]
    pub victory_path: Option<PathBuf>,
    #[serde(default)]
    pub cache_dir: Option<PathBuf>,
    /// A Title Pack folder to give `larp` (`LARP_TITLE_PACK`). Empty: detect
    /// `<game dir>\title-pack`, then `%LOCALAPPDATA%\VIKitLauncher\packs\<exe blake3>`.
    #[serde(default)]
    pub title_pack_dir: Option<PathBuf>,
    #[serde(default)]
    pub profile: ProfileChoice,
    #[serde(default)]
    pub resolution: Resolution,
    /// `LARP_DISPLAY_REFRESH`: 0 (the runtime's 60 Hz list), else the extra
    /// rate the console reports (61..=240). 60 is the baseline and is left out.
    #[serde(default)]
    pub display_refresh: u32,
    #[serde(default)]
    pub fps_cap: u32,
    /// Render scale in percent of the title's output (33..=100), or 0 for the
    /// title's own default; see `env.rs`.
    #[serde(default = "default_render_scale")]
    pub render_scale: u8,
    #[serde(default)]
    pub ray_tracing: RayTracingMode,
    #[serde(default)]
    pub dlss_dir: Option<PathBuf>,
    #[serde(default)]
    pub dlss_mode: DlssMode,
    #[serde(default)]
    pub frame_gen: bool,
    /// Show VIKit's in-game menu (`LARP_MENU=1` on the larp runtime,
    /// `VICTORY_MENU=1` on the legacy runtime). Off by default.
    #[serde(default)]
    pub menu: bool,
    /// GPU crash diagnostics (`LARP_D3D12_DRED=1` on the larp runtime): a
    /// device removal then names the exact faulting pipelines and the GPU
    /// address in the job log. Negligible cost.
    #[serde(default)]
    pub crash_diagnostics: bool,
    /// D3D12 debug layer (`LARP_D3D12_DEBUG=1` on the larp runtime): exact
    /// API misuse errors. Very slow; enable only to reproduce a crash.
    #[serde(default)]
    pub debug_layer: bool,
    /// Performance capture on the larp runtime: a per-frame CSV of frame,
    /// CPU stage, per-thread CPU and GPU times written to `diagnostics\`
    /// beside the config (`LARP_BENCH_CSV` with `LARP_SUBMIT_SPLIT=report`,
    /// `LARP_CARD_FRAME_MS=report`, `LARP_STALL_STACKS=report`,
    /// `LARP_FRAME_TIMES=1`). Measurement only; no change of behaviour.
    #[serde(default)]
    pub perf_capture: bool,
    #[serde(default)]
    pub upscaler: UpscalerBackend,
    #[serde(default)]
    pub fsr_dir: Option<PathBuf>,
    /// Upscaler sharpening 0..=100 (`LARP_SHARPENING` for NIS under DLSS and
    /// for FSR).
    #[serde(default)]
    pub fsr_sharpness: u8,
    /// Driver render preset for DLSS (`LARP_DLSS_PRESET`); `Auto` leaves it
    /// unset.
    #[serde(default)]
    pub dlss_preset: DlssPreset,
    #[serde(default)]
    pub frame_gen_mode: FrameGenMode,
    /// Pictures inserted to each rendered frame: 2, 3 or 4 (`2x`..`4x`).
    #[serde(default = "default_frame_gen_multiplier")]
    pub frame_gen_multiplier: u8,
    /// Streamed texture levels below the title's own (`LARP_TEXTURE_DETAIL`).
    #[serde(default)]
    pub texture_detail: TextureDetail,
    /// `--card-budget` in MB; `None` derives VRAM minus 2 GiB.
    #[serde(default)]
    pub card_budget_mb: Option<u32>,
    /// `LARP_BORDERLESS=1`; on by default, as the console has no window frame.
    #[serde(default = "default_true")]
    pub borderless: bool,
    /// `LARP_MOTION_BLUR=auto|off|on`.
    #[serde(default)]
    pub motion_blur: MotionBlur,
    /// `LARP_NO_VIGNETTE=1`.
    #[serde(default)]
    pub disable_vignette: bool,
    /// `LARP_WEATHER_FIX=classic`.
    #[serde(default)]
    pub weather_fix: bool,
    /// `LARP_DUALSENSE=1` (light bar, triggers, haptics).
    #[serde(default = "default_true")]
    pub dualsense: bool,
    /// `LARP_SDL_RUMBLE=0`: the DualSense path owns vibration.
    #[serde(default = "default_true")]
    pub suppress_sdl_rumble: bool,
    /// Warm only the pipelines an earlier run drew (`LARP_WARM=used`); off
    /// leaves the runtime's full pass.
    #[serde(default = "default_true")]
    pub fast_warm: bool,
    /// `LARP_DSTORAGE_CACHE_GB` (default 64).
    #[serde(default = "default_dstorage_cache_gb")]
    pub dstorage_cache_gb: u32,
    /// `LARP_DATA_DIR`: saves and title storage. Empty: a stable per-game
    /// folder under the launcher data directory (kept across runtime switches).
    #[serde(default)]
    pub save_data_dir: Option<PathBuf>,
    /// Back up save data before each launch.
    #[serde(default)]
    pub save_backup_enabled: bool,
    /// Newest automatic save backups kept per game.
    #[serde(default = "default_save_backup_keep")]
    pub save_backup_keep: u32,
    /// Release performance HUD (`VICTORY_PERF_HUD=1`). Off by default; F10/F3 toggles.
    #[serde(default)]
    pub perf_hud: bool,
    /// Per-pipeline host PSO disk blob cache (`VICTORY_PSO_BLOBS=1`).
    #[serde(default = "default_true")]
    pub pso_blobs: bool,
    /// Decoded DirectStorage BCPack disk store (`VICTORY_DSTORAGE_STORE=1`).
    #[serde(default = "default_true")]
    pub dstorage_store: bool,
    /// NVIDIA Reflex low-latency tick pacing (`VICTORY_REFLEX=off|on|boost`).
    #[serde(default)]
    pub reflex_mode: ReflexMode,
    /// Dynamic SDL3 gamepad backend (`VICTORY_SDL_PADS=1`, falls back to XInput).
    #[serde(default = "default_true")]
    pub sdl_pads: bool,
    /// Play prepares every shader (the full tier) when the current runtime
    /// has not, instead of only the essential ones.
    #[serde(default = "default_true")]
    pub prepare_all_before_play: bool,
    #[serde(default)]
    pub prepare_jobs: Option<usize>,
    /// D3D12 driver-compile workers for `larp prepare` (default: automatic).
    #[serde(default)]
    pub prepare_driver_workers: Option<usize>,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub steamgriddb_key: Option<String>,
    #[serde(default = "default_true")]
    pub auto_fetch_metadata: bool,
    #[serde(default)]
    pub diagnostics: DiagnosticsSettings,
    #[serde(default)]
    pub runtimes: Vec<RuntimeProfile>,
    #[serde(default)]
    pub active_runtime_id: Option<String>,
    #[serde(default)]
    pub viper_patcher_path: Option<PathBuf>,
    #[serde(default)]
    pub mod_feeds: Vec<ModFeed>,
}

/// Runs with the diagnostics runtime (`victory` built with the
/// `diagnostics` feature): a timeline profile and switches flipped while
/// the title runs. Slower than the plain runtime; for measuring only.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsSettings {
    /// Launch games with the diagnostics runtime.
    #[serde(default)]
    pub enabled: bool,
    /// Seconds after start to record a timeline at, `+`-joined
    /// (`VICTORY_TIMELINE`'s first part, e.g. `150+300`); empty: no profile.
    #[serde(default)]
    pub profile_at: String,
    /// Frames each timeline covers (0: the runtime's default).
    #[serde(default)]
    pub profile_frames: u32,
    /// `VICTORY_AB`: `<seconds>,<switch>[,<switch>..]`; empty: no A/B.
    #[serde(default)]
    pub ab: String,
}

fn default_true() -> bool {
    true
}

/// 0: the title's own default (2/3 of the output); see `env.rs`.
fn default_render_scale() -> u8 {
    0
}

fn default_frame_gen_multiplier() -> u8 {
    2
}

fn default_dstorage_cache_gb() -> u32 {
    64
}

fn default_save_backup_keep() -> u32 {
    5
}

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            victory_path: None,
            cache_dir: None,
            title_pack_dir: None,
            profile: ProfileChoice::Auto,
            resolution: Resolution::Auto,
            display_refresh: 0,
            fps_cap: 0,
            render_scale: default_render_scale(),
            ray_tracing: RayTracingMode::Auto,
            dlss_dir: None,
            dlss_mode: DlssMode::Off,
            frame_gen: false,
            menu: false,
            crash_diagnostics: false,
            debug_layer: false,
            perf_capture: false,
            upscaler: UpscalerBackend::Auto,
            fsr_dir: None,
            fsr_sharpness: 0,
            dlss_preset: DlssPreset::Auto,
            frame_gen_mode: FrameGenMode::Off,
            frame_gen_multiplier: default_frame_gen_multiplier(),
            texture_detail: TextureDetail::Full,
            card_budget_mb: None,
            borderless: true,
            motion_blur: MotionBlur::Auto,
            disable_vignette: false,
            weather_fix: false,
            dualsense: true,
            suppress_sdl_rumble: true,
            fast_warm: true,
            dstorage_cache_gb: default_dstorage_cache_gb(),
            save_data_dir: None,
            save_backup_enabled: false,
            save_backup_keep: default_save_backup_keep(),
            perf_hud: false,
            pso_blobs: true,
            dstorage_store: true,
            reflex_mode: ReflexMode::Off,
            sdl_pads: true,
            prepare_all_before_play: true,
            prepare_jobs: None,
            prepare_driver_workers: None,
            env_overrides: BTreeMap::new(),
            steamgriddb_key: None,
            auto_fetch_metadata: true,
            diagnostics: DiagnosticsSettings::default(),
            runtimes: Vec::new(),
            active_runtime_id: None,
            viper_patcher_path: None,
            mod_feeds: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameEntry {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub exe_path: PathBuf,
    #[serde(default)]
    pub game_dir: PathBuf,
    #[serde(default)]
    pub cover_path: Option<PathBuf>,
    #[serde(default)]
    pub hero_path: Option<PathBuf>,
    #[serde(default)]
    pub logo_path: Option<PathBuf>,
    #[serde(default)]
    pub metadata: Option<crate::metadata::GameMetadata>,
    #[serde(default)]
    pub added_at: u64,
    #[serde(default)]
    pub last_played_at: Option<u64>,
    #[serde(default)]
    pub playtime_seconds: u64,
    #[serde(default)]
    pub prepared_shaders_at: Option<u64>,
    #[serde(default)]
    pub prepared_warm_used_at: Option<u64>,
    #[serde(default)]
    pub prepared_warm_full_at: Option<u64>,
    /// The runtime (`runtime::runtime_id`) the shaders were translated with:
    /// a different runtime means translating again.
    #[serde(default)]
    pub prepared_runtime: Option<String>,
    /// Per-runtime preparation timestamps, keyed by `runtime::runtime_id`, so
    /// switching between runtime forks preserves each runtime's cache state.
    #[serde(default)]
    pub prepared_by_runtime: BTreeMap<String, PreparedState>,
    /// The last session's pipelines made during play (older configs: none).
    #[serde(default)]
    pub last_session_pipelines: Option<SessionPipelines>,
    #[serde(default)]
    pub runtime_override: Option<String>,
    #[serde(default)]
    pub title_pack_dir_override: Option<PathBuf>,
    #[serde(default)]
    pub profile_override: Option<ConsoleProfile>,
    #[serde(default)]
    pub resolution_override: Option<Resolution>,
    #[serde(default)]
    pub display_refresh_override: Option<u32>,
    #[serde(default)]
    pub fps_cap_override: Option<u32>,
    #[serde(default)]
    pub render_scale_override: Option<u8>,
    #[serde(default)]
    pub ray_tracing_override: Option<RayTracingMode>,
    #[serde(default)]
    pub dlss_mode_override: Option<DlssMode>,
    #[serde(default)]
    pub dlss_preset_override: Option<DlssPreset>,
    #[serde(default)]
    pub fsr_sharpness_override: Option<u8>,
    #[serde(default)]
    pub frame_gen_override: Option<bool>,
    #[serde(default)]
    pub frame_gen_multiplier_override: Option<u8>,
    #[serde(default)]
    pub menu_override: Option<bool>,
    #[serde(default)]
    pub upscaler_override: Option<UpscalerBackend>,
    #[serde(default)]
    pub frame_gen_mode_override: Option<FrameGenMode>,
    #[serde(default)]
    pub texture_detail_override: Option<TextureDetail>,
    #[serde(default)]
    pub card_budget_mb_override: Option<u32>,
    #[serde(default)]
    pub borderless_override: Option<bool>,
    #[serde(default)]
    pub motion_blur_override: Option<MotionBlur>,
    #[serde(default)]
    pub disable_vignette_override: Option<bool>,
    #[serde(default)]
    pub weather_fix_override: Option<bool>,
    #[serde(default)]
    pub dualsense_override: Option<bool>,
    #[serde(default)]
    pub suppress_sdl_rumble_override: Option<bool>,
    #[serde(default)]
    pub fast_warm_override: Option<bool>,
    #[serde(default)]
    pub dstorage_cache_gb_override: Option<u32>,
    #[serde(default)]
    pub save_data_dir_override: Option<PathBuf>,
    #[serde(default)]
    pub save_backup_enabled_override: Option<bool>,
    #[serde(default)]
    pub save_backup_keep_override: Option<u32>,
    #[serde(default)]
    pub perf_hud_override: Option<bool>,
    #[serde(default)]
    pub pso_blobs_override: Option<bool>,
    #[serde(default)]
    pub dstorage_store_override: Option<bool>,
    #[serde(default)]
    pub reflex_mode_override: Option<ReflexMode>,
    #[serde(default)]
    pub sdl_pads_override: Option<bool>,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
}

impl GameEntry {
    pub fn new(title: String, exe_path: PathBuf, now: u64) -> Self {
        let game_dir = exe_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| exe_path.clone());
        Self {
            id: Uuid::new_v4().to_string(),
            title,
            exe_path,
            game_dir,
            cover_path: None,
            hero_path: None,
            logo_path: None,
            metadata: None,
            added_at: now,
            last_played_at: None,
            playtime_seconds: 0,
            prepared_shaders_at: None,
            prepared_warm_used_at: None,
            prepared_warm_full_at: None,
            prepared_runtime: None,
            prepared_by_runtime: BTreeMap::new(),
            last_session_pipelines: None,
            runtime_override: None,
            title_pack_dir_override: None,
            profile_override: None,
            resolution_override: None,
            display_refresh_override: None,
            fps_cap_override: None,
            render_scale_override: None,
            ray_tracing_override: None,
            dlss_mode_override: None,
            dlss_preset_override: None,
            fsr_sharpness_override: None,
            frame_gen_override: None,
            frame_gen_multiplier_override: None,
            menu_override: None,
            upscaler_override: None,
            frame_gen_mode_override: None,
            texture_detail_override: None,
            card_budget_mb_override: None,
            borderless_override: None,
            motion_blur_override: None,
            disable_vignette_override: None,
            weather_fix_override: None,
            dualsense_override: None,
            suppress_sdl_rumble_override: None,
            fast_warm_override: None,
            dstorage_cache_gb_override: None,
            save_data_dir_override: None,
            save_backup_enabled_override: None,
            save_backup_keep_override: None,
            perf_hud_override: None,
            pso_blobs_override: None,
            dstorage_store_override: None,
            reflex_mode_override: None,
            sdl_pads_override: None,
            env_overrides: BTreeMap::new(),
        }
    }

    /// Syncs the top-level `prepared_*` fields to match `runtime` using
    /// `prepared_by_runtime`, preserving preparation records for other runtimes.
    /// Returns true if any top-level field changed.
    pub fn forget_stale_preparation(&mut self, runtime: &str) -> bool {
        // Migrate legacy top-level fields into `prepared_by_runtime` if needed.
        if let Some(prev_rt) = self.prepared_runtime.clone() {
            if self.prepared_shaders_at.is_some()
                || self.prepared_warm_used_at.is_some()
                || self.prepared_warm_full_at.is_some()
            {
                self.prepared_by_runtime
                    .entry(prev_rt)
                    .or_insert_with(|| PreparedState {
                        shaders_at: self.prepared_shaders_at,
                        warm_used_at: self.prepared_warm_used_at,
                        warm_full_at: self.prepared_warm_full_at,
                    });
            }
        }
        let target = self
            .prepared_by_runtime
            .get(runtime)
            .cloned()
            .unwrap_or_default();
        let target_rt = if target.shaders_at.is_some()
            || target.warm_used_at.is_some()
            || target.warm_full_at.is_some()
        {
            Some(runtime.to_string())
        } else {
            None
        };
        if self.prepared_shaders_at == target.shaders_at
            && self.prepared_warm_used_at == target.warm_used_at
            && self.prepared_warm_full_at == target.warm_full_at
            && self.prepared_runtime == target_rt
        {
            return false;
        }
        self.prepared_shaders_at = target.shaders_at;
        self.prepared_warm_used_at = target.warm_used_at;
        self.prepared_warm_full_at = target.warm_full_at;
        self.prepared_runtime = target_rt;
        true
    }

    pub fn record_prepared_shaders(&mut self, runtime: Option<String>, at: u64) {
        self.prepared_shaders_at = Some(at);
        self.prepared_runtime = runtime.clone();
        if let Some(rt) = runtime {
            self.prepared_by_runtime.entry(rt).or_default().shaders_at = Some(at);
        }
    }

    pub fn record_prepared_warm(&mut self, runtime: Option<String>, full: bool, at: u64) {
        if full {
            self.prepared_warm_full_at = Some(at);
        } else {
            self.prepared_warm_used_at = Some(at);
        }
        if let Some(rt) = runtime {
            let entry = self.prepared_by_runtime.entry(rt).or_default();
            if full {
                entry.warm_full_at = Some(at);
            } else {
                entry.warm_used_at = Some(at);
            }
        }
    }

    /// Whether the full pipeline warm was done with `runtime`
    /// (`runtime::runtime_id`): a different build of the runtime has done none.
    pub fn full_warm_done(&self, runtime: &str) -> bool {
        self.prepared_by_runtime
            .get(runtime)
            .is_some_and(|state| state.warm_full_at.is_some())
            || (self.prepared_runtime.as_deref() == Some(runtime)
                && self.prepared_warm_full_at.is_some())
    }

    #[cfg(test)]
    pub fn prepared(&self) -> bool {
        self.prepared_shaders_at.is_some()
            && (self.prepared_warm_used_at.is_some() || self.prepared_warm_full_at.is_some())
    }
}

pub fn validate_env_overrides(map: &BTreeMap<String, String>) -> Result<(), String> {
    for (key, value) in map {
        let valid_key = !key.is_empty()
            && (key.starts_with("VICTORY_")
                || key.starts_with("VIKIT_")
                || key.starts_with("LARP_"))
            && key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !valid_key {
            return Err(format!(
                "environment override '{key}' is invalid; use uppercase VICTORY_*, VIKIT_* or LARP_* names"
            ));
        }
        if value.contains('\n') || value.contains('\r') {
            return Err(format!("environment override '{key}' contains a newline"));
        }
    }
    Ok(())
}

pub fn validate_runtime_profile(profile: &RuntimeProfile) -> Result<(), String> {
    validate_env_overrides(&profile.env_overrides)?;
    if profile.name.trim().is_empty() {
        return Err("runtime name cannot be empty".into());
    }
    if profile.path.as_os_str().is_empty() {
        return Err("runtime executable path cannot be empty".into());
    }
    Ok(())
}

/// The rates the launcher offers: 0 (the runtime's 60 Hz list), or a rate the
/// title can look for (61..=240). 60 is the baseline and is never emitted.
pub fn display_refresh_is_valid(hz: u32) -> bool {
    hz == 0 || hz == 60 || (61..=240).contains(&hz)
}

fn validate_larp_tuning(
    refresh: u32,
    multiplier: u8,
    dstorage_gb: u32,
    card_budget_mb: Option<u32>,
    sharpening: u8,
) -> Result<(), String> {
    if !display_refresh_is_valid(refresh) {
        return Err("display refresh must be 0, 60 or between 61 and 240 Hz".into());
    }
    if !(2..=6).contains(&multiplier) {
        return Err("frame generation must insert 2 to 6 pictures".into());
    }
    if dstorage_gb == 0 || dstorage_gb > 4096 {
        return Err("DirectStorage cache cap must be between 1 and 4096 GB".into());
    }
    if card_budget_mb.is_some_and(|mb| mb < 256) {
        return Err("card budget must be at least 256 MB".into());
    }
    if sharpening > 100 {
        return Err("upscaler sharpening must be between 0 and 100%".into());
    }
    Ok(())
}

pub fn validate_settings(settings: &GlobalSettings) -> Result<(), String> {
    validate_env_overrides(&settings.env_overrides)?;
    for runtime in &settings.runtimes {
        validate_runtime_profile(runtime)?;
    }
    if settings.fps_cap > 1000 {
        return Err("FPS cap must be between 0 (uncapped) and 1000".into());
    }
    if settings.prepare_jobs.is_some_and(|n| n == 0 || n > 128) {
        return Err("prepare jobs must be between 1 and 128".into());
    }
    if settings.save_backup_keep == 0 || settings.save_backup_keep > 50 {
        return Err("automatic save backups must keep between 1 and 50 archives".into());
    }
    validate_larp_tuning(
        settings.display_refresh,
        settings.frame_gen_multiplier,
        settings.dstorage_cache_gb,
        settings.card_budget_mb,
        settings.fsr_sharpness,
    )?;
    Ok(())
}

pub fn validate_game(game: &GameEntry) -> Result<(), String> {
    validate_env_overrides(&game.env_overrides)?;
    if game.title.trim().is_empty() {
        return Err("game title cannot be empty".into());
    }
    if game.exe_path.as_os_str().is_empty() {
        return Err("game executable path cannot be empty".into());
    }
    if game.fps_cap_override.is_some_and(|n| n > 1000) {
        return Err("per-game FPS cap must be between 0 (uncapped) and 1000".into());
    }
    if let Some(hz) = game.display_refresh_override {
        if !display_refresh_is_valid(hz) {
            return Err("per-game display refresh must be 0, 60 or between 61 and 240 Hz".into());
        }
    }
    if let Some(n) = game.frame_gen_multiplier_override {
        if !(2..=4).contains(&n) {
            return Err("per-game frame generation must insert 2, 3 or 4 pictures".into());
        }
    }
    if let Some(gb) = game.dstorage_cache_gb_override {
        if gb == 0 || gb > 4096 {
            return Err("per-game DirectStorage cache cap must be between 1 and 4096 GB".into());
        }
    }
    if game.card_budget_mb_override.is_some_and(|mb| mb < 256) {
        return Err("per-game card budget must be at least 256 MB".into());
    }
    if game.fsr_sharpness_override.is_some_and(|v| v > 100) {
        return Err("per-game upscaler sharpening must be between 0 and 100%".into());
    }
    if game
        .save_backup_keep_override
        .is_some_and(|v| v == 0 || v > 50)
    {
        return Err("per-game automatic save backups must keep between 1 and 50 archives".into());
    }
    Ok(())
}

#[derive(Clone)]
pub struct ConfigStore {
    path: PathBuf,
    inner: Arc<Mutex<LauncherConfig>>,
}

impl ConfigStore {
    pub fn load() -> Result<Self, String> {
        Self::load_from(default_config_path())
    }

    pub fn load_from(path: PathBuf) -> Result<Self, String> {
        let config = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<LauncherConfig>(&text) {
                Ok(mut config) => {
                    config.version = CONFIG_VERSION;
                    config
                }
                Err(err) => {
                    let backup =
                        path.with_extension(format!("corrupt-{}.json", crate::util::now_ts()));
                    let _ = std::fs::copy(&path, &backup);
                    eprintln!("could not parse launcher config ({err}); starting with defaults. Backup: {}", backup.display());
                    LauncherConfig::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => LauncherConfig::default(),
            Err(err) => return Err(format!("reading {}: {err}", path.display())),
        };
        let store = Self {
            path,
            inner: Arc::new(Mutex::new(config)),
        };
        store.save()?;
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self) -> LauncherConfig {
        lock(&self.inner).clone()
    }

    pub fn save(&self) -> Result<(), String> {
        let config = lock(&self.inner).clone();
        self.write_config(&config)
    }

    pub fn mutate<R>(&self, f: impl FnOnce(&mut LauncherConfig) -> R) -> Result<R, String> {
        let mut guard = lock(&self.inner);
        let result = f(&mut guard);
        let copy = guard.clone();
        drop(guard);
        self.write_config(&copy)?;
        Ok(result)
    }

    pub fn replace_settings(&self, settings: GlobalSettings) -> Result<LauncherConfig, String> {
        validate_settings(&settings)?;
        self.mutate(|config| {
            config.settings = settings;
            config.clone()
        })
    }

    pub fn upsert_game(&self, game: GameEntry) -> Result<LauncherConfig, String> {
        validate_game(&game)?;
        self.mutate(|config| {
            if let Some(existing) = config.games.iter_mut().find(|g| g.id == game.id) {
                *existing = game;
            } else {
                config.games.push(game);
            }
            config.clone()
        })
    }

    pub fn remove_game(&self, id: &str) -> Result<LauncherConfig, String> {
        self.mutate(|config| {
            config.games.retain(|g| g.id != id);
            config.clone()
        })
    }

    pub fn upsert_runtime(&self, runtime: RuntimeProfile) -> Result<LauncherConfig, String> {
        validate_runtime_profile(&runtime)?;
        self.mutate(|config| {
            if let Some(existing) = config
                .settings
                .runtimes
                .iter_mut()
                .find(|r| r.id == runtime.id)
            {
                *existing = runtime;
            } else {
                config.settings.runtimes.push(runtime);
            }
            config.clone()
        })
    }

    pub fn remove_runtime(&self, id: &str) -> Result<LauncherConfig, String> {
        self.mutate(|config| {
            config.settings.runtimes.retain(|r| r.id != id);
            if config.settings.active_runtime_id.as_deref() == Some(id) {
                config.settings.active_runtime_id = None;
            }
            for game in &mut config.games {
                if game.runtime_override.as_deref() == Some(id) {
                    game.runtime_override = None;
                }
            }
            config.clone()
        })
    }

    pub fn set_active_runtime(&self, id: Option<String>) -> Result<LauncherConfig, String> {
        self.mutate(|config| {
            if let Some(ref target) = id {
                if !config.settings.runtimes.iter().any(|r| r.id == *target) {
                    return Err("runtime profile not found".to_string());
                }
            }
            config.settings.active_runtime_id = id;
            Ok(config.clone())
        })?
    }

    pub fn update_game_fields(
        &self,
        id: &str,
        f: impl FnOnce(&mut GameEntry),
    ) -> Result<(), String> {
        self.mutate(|config| {
            if let Some(game) = config.games.iter_mut().find(|g| g.id == id) {
                f(game);
            }
        })
    }

    fn write_config(&self, config: &LauncherConfig) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        let body =
            serde_json::to_string_pretty(config).map_err(|e| format!("serializing config: {e}"))?;
        let temp = self.path.with_extension("json.tmp");
        std::fs::write(&temp, body).map_err(|e| format!("writing {}: {e}", temp.display()))?;
        std::fs::rename(&temp, &self.path)
            .map_err(|e| format!("replacing {}: {e}", self.path.display()))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

pub fn default_config_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir)
        .join("VIKitLauncher")
}

pub fn default_config_path() -> PathBuf {
    default_config_dir().join("config.json")
}

pub fn default_cache_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("victory")
        .join("cache")
}

pub fn default_logs_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("victory")
        .join("logs")
}

/// Captured performance CSVs and crash reports (`Settings > Diagnostics`).
pub fn diagnostics_dir() -> PathBuf {
    default_config_dir().join("diagnostics")
}

/// The current UTC time as `yyyymmdd-hhmmss`, for unique, sortable capture
/// file names without a date crate (Howard Hinnant's civil-from-days).
pub fn timestamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86400) as i64;
    let day_secs = secs % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        day_secs / 3600,
        (day_secs / 60) % 60,
        day_secs % 60
    )
}

pub fn effective_cache_dir(settings: &GlobalSettings) -> PathBuf {
    settings.cache_dir.clone().unwrap_or_else(default_cache_dir)
}

/// Resolves the cache directory for a specific runtime profile. Custom runtime
/// forks get isolated cache directories by default so switching runtimes never
/// collides or forces redundant shader recompilation.
pub fn effective_cache_dir_for_runtime(
    settings: &GlobalSettings,
    profile: Option<&RuntimeProfile>,
) -> PathBuf {
    if let Some(profile) = profile {
        if let Some(custom) = &profile.cache_dir {
            if !custom.as_os_str().is_empty() {
                return custom.clone();
            }
        }
        let safe: String = profile
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let folder = if safe.is_empty() {
            "custom".to_string()
        } else {
            safe
        };
        return effective_cache_dir(settings).join("runtimes").join(folder);
    }
    effective_cache_dir(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_prefixed_environment_override() {
        let mut map = BTreeMap::new();
        map.insert("PATH".into(), "x".into());
        assert!(validate_env_overrides(&map).is_err());
    }

    #[test]
    fn accepts_prefixed_environment_override() {
        let mut map = BTreeMap::new();
        map.insert("VICTORY_TEST".into(), "1".into());
        map.insert("VIKIT_TEST".into(), "1".into());
        map.insert("LARP_TEST".into(), "1".into());
        assert!(validate_env_overrides(&map).is_ok());
    }

    #[test]
    fn game_is_prepared_only_after_shaders_and_warm() {
        let mut game = GameEntry::new("Example".into(), PathBuf::from("example.exe"), 1);
        assert!(!game.prepared());
        game.prepared_shaders_at = Some(2);
        assert!(!game.prepared());
        game.prepared_warm_used_at = Some(3);
        assert!(game.prepared());
    }

    #[test]
    fn full_warm_is_per_runtime() {
        let mut game = GameEntry::new("Example".into(), PathBuf::from("g/title.exe"), 1);
        assert!(!game.full_warm_done("a"));
        game.record_prepared_warm(Some("a".into()), false, 5);
        assert!(!game.full_warm_done("a"));
        game.record_prepared_warm(Some("a".into()), true, 6);
        assert!(game.full_warm_done("a"));
        assert!(!game.full_warm_done("b"));
        // Legacy top-level fields only.
        let mut legacy = GameEntry::new("Example".into(), PathBuf::from("g/title.exe"), 1);
        legacy.prepared_runtime = Some("a".into());
        legacy.prepared_warm_full_at = Some(7);
        assert!(legacy.full_warm_done("a"));
        assert!(!legacy.full_warm_done("b"));
    }

    #[test]
    fn old_game_entries_and_settings_load_with_defaults() {
        let game: GameEntry = serde_json::from_str(r#"{"id":"g"}"#).unwrap();
        assert_eq!(game.last_session_pipelines, None);
        let settings: GlobalSettings = serde_json::from_str("{}").unwrap();
        assert!(settings.prepare_all_before_play);
        let saved = SessionPipelines {
            made: 3,
            compiled: 2,
            from_blobs: 1,
            wait_ms: 40,
            dropped: 0,
            at: 9,
        };
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains("fromBlobs") && json.contains("waitMs"));
        assert_eq!(
            serde_json::from_str::<SessionPipelines>(&json).unwrap(),
            saved
        );
    }

    #[test]
    fn config_round_trips_camel_case() {
        let config = LauncherConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("envOverrides"));
        let back: LauncherConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.version, CONFIG_VERSION);
    }

    #[test]
    fn preparation_is_forgotten_for_another_runtime() {
        let mut game = GameEntry::new("Example".into(), PathBuf::from("g/title.exe"), 1);
        assert!(!game.forget_stale_preparation("a"));
        game.prepared_shaders_at = Some(2);
        game.prepared_warm_used_at = Some(3);
        game.prepared_runtime = Some("a".into());
        assert!(!game.forget_stale_preparation("a"));
        assert!(game.prepared());
        assert!(game.forget_stale_preparation("b"));
        assert!(!game.prepared());
        assert_eq!(game.prepared_runtime, None);
    }

    #[test]
    fn config_without_render_scale_fields_loads_with_defaults() {
        let mut settings = serde_json::to_value(GlobalSettings::default()).unwrap();
        settings.as_object_mut().unwrap().remove("renderScale");
        let settings: GlobalSettings = serde_json::from_value(settings).unwrap();
        assert_eq!(settings.render_scale, 0);

        let game = GameEntry::new("Example".into(), PathBuf::from("example.exe"), 1);
        let mut value = serde_json::to_value(&game).unwrap();
        value.as_object_mut().unwrap().remove("renderScaleOverride");
        let game: GameEntry = serde_json::from_value(value).unwrap();
        assert_eq!(game.render_scale_override, None);
    }

    #[test]
    fn larp_tuning_defaults_are_smart_out_of_the_box() {
        let settings = GlobalSettings::default();
        assert_eq!(settings.display_refresh, 0);
        assert_eq!(settings.frame_gen_multiplier, 2);
        assert_eq!(settings.texture_detail, TextureDetail::Full);
        assert_eq!(settings.card_budget_mb, None);
        assert!(settings.borderless);
        assert_eq!(settings.motion_blur, MotionBlur::Auto);
        assert!(!settings.disable_vignette);
        assert!(!settings.weather_fix);
        assert!(settings.dualsense);
        assert!(settings.suppress_sdl_rumble);
        assert!(settings.fast_warm);
        assert_eq!(settings.dstorage_cache_gb, 64);
        assert_eq!(settings.dlss_preset, DlssPreset::Auto);
    }

    #[test]
    fn config_without_larp_fields_loads_with_defaults() {
        let mut settings = serde_json::to_value(GlobalSettings::default()).unwrap();
        for key in [
            "displayRefresh",
            "dlssPreset",
            "frameGenMultiplier",
            "textureDetail",
            "cardBudgetMb",
            "borderless",
            "motionBlur",
            "disableVignette",
            "weatherFix",
            "dualsense",
            "suppressSdlRumble",
            "fastWarm",
            "dstorageCacheGb",
            "saveDataDir",
        ] {
            settings.as_object_mut().unwrap().remove(key);
        }
        let settings: GlobalSettings = serde_json::from_value(settings).unwrap();
        assert_eq!(settings.display_refresh, 0);
        assert_eq!(settings.dlss_preset, DlssPreset::Auto);
        assert_eq!(settings.frame_gen_multiplier, 2);
        assert_eq!(settings.texture_detail, TextureDetail::Full);
        assert_eq!(settings.card_budget_mb, None);
        assert!(settings.borderless);
        assert_eq!(settings.motion_blur, MotionBlur::Auto);
        assert!(settings.dualsense);
        assert!(settings.suppress_sdl_rumble);
        assert!(settings.fast_warm);
        assert_eq!(settings.dstorage_cache_gb, 64);
        assert_eq!(settings.save_data_dir, None);

        let game = GameEntry::new("Example".into(), PathBuf::from("example.exe"), 1);
        let value = serde_json::to_value(&game).unwrap();
        let game: GameEntry = serde_json::from_value(value).unwrap();
        assert_eq!(game.display_refresh_override, None);
        assert_eq!(game.frame_gen_multiplier_override, None);
        assert_eq!(game.texture_detail_override, None);
        assert_eq!(game.card_budget_mb_override, None);
        assert_eq!(game.borderless_override, None);
        assert_eq!(game.motion_blur_override, None);
        assert_eq!(game.dualsense_override, None);
        assert_eq!(game.fast_warm_override, None);
    }

    #[test]
    fn an_old_dlss_sm86_choice_loads_as_the_sm86_choice() {
        let mut value = serde_json::to_value(GlobalSettings::default()).unwrap();
        value["frameGenMode"] = serde_json::json!("dlss-sm86");
        let settings: GlobalSettings = serde_json::from_value(value).unwrap();
        assert_eq!(settings.frame_gen_mode, FrameGenMode::DlssSm86);

        let mut value = serde_json::to_value(GameEntry::new(
            "Example".into(),
            PathBuf::from("example.exe"),
            1,
        ))
        .unwrap();
        value["frameGenModeOverride"] = serde_json::json!("dlss-sm86");
        let game: GameEntry = serde_json::from_value(value).unwrap();
        assert_eq!(game.frame_gen_mode_override, Some(FrameGenMode::DlssSm86));
    }

    #[test]
    fn a_merged_dlss_choice_migrates_by_card_generation() {
        assert_eq!(
            migrated_frame_gen_mode(FrameGenMode::Dlss, Some(20)),
            FrameGenMode::DlssSm86
        );
        assert_eq!(
            migrated_frame_gen_mode(FrameGenMode::Dlss, Some(30)),
            FrameGenMode::DlssSm86
        );
        assert_eq!(
            migrated_frame_gen_mode(FrameGenMode::Dlss, Some(40)),
            FrameGenMode::Dlss
        );
        assert_eq!(
            migrated_frame_gen_mode(FrameGenMode::Dlss, Some(50)),
            FrameGenMode::Dlss
        );
        assert_eq!(
            migrated_frame_gen_mode(FrameGenMode::Fsr, Some(30)),
            FrameGenMode::Fsr
        );
    }

    #[test]
    fn larp_tuning_values_are_validated() {
        let mut settings = GlobalSettings::default();
        assert!(validate_settings(&settings).is_ok());

        settings.display_refresh = 241;
        assert!(validate_settings(&settings).is_err());
        settings.display_refresh = 120;
        assert!(validate_settings(&settings).is_ok());

        let settings = GlobalSettings {
            frame_gen_multiplier: 1,
            ..GlobalSettings::default()
        };
        assert!(validate_settings(&settings).is_err());
        let settings = GlobalSettings {
            frame_gen_multiplier: 4,
            ..GlobalSettings::default()
        };
        assert!(validate_settings(&settings).is_ok());
        let settings = GlobalSettings {
            frame_gen_multiplier: 6,
            ..GlobalSettings::default()
        };
        assert!(validate_settings(&settings).is_ok());

        let settings = GlobalSettings {
            dstorage_cache_gb: 0,
            ..GlobalSettings::default()
        };
        assert!(validate_settings(&settings).is_err());
        let settings = GlobalSettings {
            card_budget_mb: Some(128),
            ..GlobalSettings::default()
        };
        assert!(validate_settings(&settings).is_err());
        let settings = GlobalSettings {
            card_budget_mb: Some(8192),
            ..GlobalSettings::default()
        };
        assert!(validate_settings(&settings).is_ok());

        let mut game = GameEntry::new("Example".into(), PathBuf::from("example.exe"), 1);
        game.display_refresh_override = Some(30);
        assert!(validate_game(&game).is_err());
        game.display_refresh_override = Some(144);
        assert!(validate_game(&game).is_ok());
    }

    #[test]
    fn config_without_wave7_fields_loads_with_defaults() {
        let mut settings = serde_json::to_value(GlobalSettings::default()).unwrap();
        for key in [
            "perfHud",
            "psoBlobs",
            "dstorageStore",
            "reflexMode",
            "sdlPads",
        ] {
            settings.as_object_mut().unwrap().remove(key);
        }
        let settings: GlobalSettings = serde_json::from_value(settings).unwrap();
        assert!(!settings.perf_hud);
        assert!(settings.pso_blobs);
        assert!(settings.dstorage_store);
        assert_eq!(settings.reflex_mode, ReflexMode::Off);
        assert!(settings.sdl_pads);

        let game = GameEntry::new("Example".into(), PathBuf::from("example.exe"), 1);
        let mut value = serde_json::to_value(&game).unwrap();
        for key in [
            "perfHudOverride",
            "psoBlobsOverride",
            "dstorageStoreOverride",
            "reflexModeOverride",
            "sdlPadsOverride",
        ] {
            value.as_object_mut().unwrap().remove(key);
        }
        let game: GameEntry = serde_json::from_value(value).unwrap();
        assert_eq!(game.perf_hud_override, None);
        assert_eq!(game.pso_blobs_override, None);
        assert_eq!(game.dstorage_store_override, None);
        assert_eq!(game.reflex_mode_override, None);
        assert_eq!(game.sdl_pads_override, None);
    }
}
