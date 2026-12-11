use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::{
    ConsoleProfile, DiagnosticsSettings, DlssMode, FrameGenMode, GameEntry, GlobalSettings,
    ProfileChoice, RayTracingMode, Resolution, RuntimeProfile, UpscalerBackend,
};
use crate::hardware::HardwareInfo;

#[derive(Clone, Debug)]
pub struct EnvironmentPlan {
    pub env: BTreeMap<String, String>,
    pub console: ConsoleProfile,
    pub warnings: Vec<String>,
    /// True when AMD FSR 3.1 / FSR FG is requested and the SDK DLLs need to be
    /// downloaded automatically before spawning the runtime.
    pub needs_fsr_download: bool,
    /// True when NVIDIA DLSS / DLSS FG is requested and the model DLLs
    /// (`nvngx_dlss.dll` / `nvngx_dlssg.dll`) need to be downloaded
    /// automatically before spawning the runtime.
    pub needs_dlss_download: bool,
    /// True when the RTX 20/30 frame-generation package is requested and
    /// has to be downloaded and verified before spawning the runtime.
    pub needs_dlssg_sm86_download: bool,
    /// The proxy INI to write from this launch's settings: folder and the
    /// generated frames per real frame (1..=5).
    pub dlssg_sm86_ini: Option<(PathBuf, u32)>,
}

/// Defaults: the switch set the reference test runs use (RT off). Advanced
/// users can override any of these per game or globally; the two path
/// variables are reapplied last. Pipelines from pieces, constant porting,
/// T1 placement and release-on-unmap are left to overrides: the reference
/// runs do not use them.
const BASELINE: &[(&str, &str)] = &[
    ("VICTORY_THIN", "0"),
    ("VICTORY_TABLE_LISTS", "1"),
    ("VICTORY_SCRATCH_CARD", "1"),
    ("VICTORY_FEED_MERGE", "1"),
    ("VICTORY_JOIN_PARTS", "8"),
    ("VICTORY_RELAY", "2"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_WIDE_BACK", "1"),
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    ("VICTORY_JOIN_COPIES", "1"),
    ("VICTORY_CARD_STEPS", "2"),
    ("VICTORY_CARD_AWAKE", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
    ("VICTORY_INDIRECT_WINDOW", "1"),
    ("VICTORY_INDIRECT_BATCH", "2"),
    ("VICTORY_UPLOAD_AHEAD", "1"),
    ("VICTORY_SHOW_AFTER", "1"),
    ("VICTORY_MAP_THREADS", "1"),
    ("VICTORY_WC_NO_BACK", "1"),
    ("VICTORY_WC_NO_BACK_MIN_KB", "1024"),
    ("VICTORY_SOFT_VIEWS", "1"),
    ("VICTORY_TEXTURE_POOL", "1"),
    ("VICTORY_RIPE_BLOCKS", "0"),
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_TEXTURE_CATCHUP", "0"),
    ("VICTORY_TEXTURE_STAGE_MS", "16"),
    ("VICTORY_LEVELS_ON_DEMAND", "0"),
    ("VICTORY_PRELUDE_UPLOADS", "1"),
    ("VICTORY_SHOW_NEW_LATER", "1"),
    ("VICTORY_POOL_SMALL", "0"),
    ("VICTORY_TABLED_REREAD", "1"),
    ("VICTORY_QUEUE_HOST_TEXTURES", "0"),
    ("VICTORY_HEAP_SYNC_FIRST", "1"),
    ("VICTORY_SYNC_IN_PLACE", "1"),
    ("VICTORY_SPANS_QUICK", "1"),
    ("VICTORY_SYNC_FINE", "1"),
    ("VICTORY_HEAP_SYNC_AT_SUBMIT", "1"),
    ("VICTORY_HELPER_PRIORITY", "1"),
    ("VICTORY_AMBIENT", "0.8"),
    ("VICTORY_AMBIENT_AIR", "1.5"),
    ("VICTORY_AMBIENT_SPECULAR", "0.8,1"),
    ("VICTORY_FILTER_3D", "1"),
    ("VICTORY_EARLY_DEPTH", "1"),
    ("VICTORY_PIPELINE_BOOK", "1"),
    ("VIKIT_POOL_BLOCK_PRIORITY", "1"),
    ("VIKIT_XMEM_DISCARD_UNMAPPED", "1"),
    ("VIKIT_GPU_DETILE", "1"),
    ("VIKIT_VIEW_DESC_CACHE", "1"),
    ("VIKIT_BW_TIER", "1"),
    ("VIKIT_REAL_OCCLUSION", "1"),
    ("VIKIT_SMART_SYNC", "1"),
    ("VIKIT_SUBRESOURCE_DETILE", "1"),
    ("VIKIT_P4_WS_TRIM", "1"),
    ("VICTORY_PIPELINE_SAMPLER_TABLE", "1"),
];

pub fn effective_profile(
    settings: &GlobalSettings,
    game: &GameEntry,
    hardware: &HardwareInfo,
) -> ConsoleProfile {
    if let Some(profile) = game.profile_override {
        return profile;
    }
    match settings.profile {
        ProfileChoice::Auto => hardware.suggested_profile,
        ProfileChoice::SeriesS => ConsoleProfile::SeriesS,
        ProfileChoice::SeriesX => ConsoleProfile::SeriesX,
    }
}

#[cfg(test)]
pub fn build_environment(
    settings: &GlobalSettings,
    game: &GameEntry,
    hardware: &HardwareInfo,
    cache_dir: &Path,
) -> EnvironmentPlan {
    build_environment_with_runtime(settings, None, game, hardware, cache_dir)
}

pub fn build_environment_with_runtime(
    settings: &GlobalSettings,
    runtime_profile: Option<&RuntimeProfile>,
    game: &GameEntry,
    hardware: &HardwareInfo,
    cache_dir: &Path,
) -> EnvironmentPlan {
    let mut env: BTreeMap<String, String> = BASELINE
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    let mut warnings = Vec::new();
    let console = effective_profile(settings, game, hardware);

    if hardware.is_nvidia() {
        env.insert("VICTORY_HOST_WAVE".into(), "32".into());
    }

    let resolution = game.resolution_override.unwrap_or(settings.resolution);
    if resolution == Resolution::Auto {
        env.insert("VICTORY_DISPLAY_MODE".into(), "auto".into());
    } else if console == ConsoleProfile::SeriesX {
        match resolution {
            Resolution::P1080To1440 => {
                env.insert("VICTORY_RENDER_1080P".into(), "1".into());
            }
            Resolution::P1440 => {
                env.insert("VICTORY_NATIVE_1440P".into(), "1".into());
            }
            Resolution::Auto | Resolution::P1080 | Resolution::P1664x936 | Resolution::Uhd4K => {}
        }
    }

    let fps_cap = game.fps_cap_override.unwrap_or(settings.fps_cap);
    if fps_cap > 0 {
        let interval = (1_000_000.0 / fps_cap as f64).round() as u64;
        env.insert("VICTORY_FRAME_INTERVAL_US".into(), interval.to_string());
    }

    match game.ray_tracing_override.unwrap_or(settings.ray_tracing) {
        RayTracingMode::Auto | RayTracingMode::Off => {}
        RayTracingMode::RtTrace | RayTracingMode::RtBvhAperture => {
            env.insert("VICTORY_RT_NATIVE".into(), "1".into());
            env.insert("VICTORY_RT_TRACE".into(), "1".into());
            if game.ray_tracing_override.unwrap_or(settings.ray_tracing)
                == RayTracingMode::RtBvhAperture
            {
                env.insert("VICTORY_BVH_APERTURE".into(), "1".into());
            }
        }
        RayTracingMode::RtDxr => {
            env.insert("VICTORY_RT_NATIVE".into(), "1".into());
            env.insert("VICTORY_RT_DXR".into(), "1".into());
            warnings.push(
                "native DXR 1.1 is experimental: its acceleration-structure builds can still hang the GPU (device removed)"
                    .into(),
            );
        }
    }

    let dlss_mode = game.dlss_mode_override.unwrap_or(settings.dlss_mode);
    let legacy_fg = game.frame_gen_override.unwrap_or(settings.frame_gen);
    let upscaler = match game.upscaler_override.unwrap_or(settings.upscaler) {
        UpscalerBackend::Auto => {
            if hardware.is_nvidia()
                && streamline_dir(settings)
                    .is_some_and(|dir| dir.join("sl.interposer.dll").is_file())
            {
                UpscalerBackend::Dlss
            } else {
                UpscalerBackend::Fsr
            }
        }
        UpscalerBackend::Off if dlss_mode != DlssMode::Off => UpscalerBackend::Dlss,
        other => other,
    };
    let fg_mode = match game
        .frame_gen_mode_override
        .unwrap_or(settings.frame_gen_mode)
    {
        FrameGenMode::Off if legacy_fg => FrameGenMode::Dlss,
        other => other,
    };
    let quality = if dlss_mode == DlssMode::Off && upscaler != UpscalerBackend::Off {
        DlssMode::Quality
    } else {
        dlss_mode
    };
    let mut needs_fsr_download = false;

    match upscaler {
        UpscalerBackend::Dlss => match streamline_dir(settings) {
            Some(dir) if dir.join("sl.interposer.dll").is_file() => {
                env.insert("VICTORY_UPSCALER".into(), "dlss".into());
                env.insert("VICTORY_DLSS".into(), "1".into());
                if let Some(mode) = quality.as_env() {
                    env.insert("VICTORY_UPSCALER_MODE".into(), mode.into());
                    env.insert("VICTORY_DLSS_MODE".into(), mode.into());
                }
                env.insert(
                    "VICTORY_STREAMLINE_DIR".into(),
                    dir.to_string_lossy().to_string(),
                );
                if matches!(fg_mode, FrameGenMode::Dlss | FrameGenMode::DlssSm86) {
                    env.insert("VICTORY_FRAMEGEN".into(), "1".into());
                }
            }
            Some(dir) => warnings.push(format!(
                "DLSS is enabled, but sl.interposer.dll was not found in {}; running without DLSS",
                dir.display()
            )),
            None => warnings.push(
                "DLSS is enabled, but no Streamline directory is configured; running without DLSS"
                    .into(),
            ),
        },
        UpscalerBackend::Fsr => {
            env.insert("VICTORY_UPSCALER".into(), "fsr".into());
            if let Some(mode) = quality.as_env() {
                env.insert("VICTORY_UPSCALER_MODE".into(), mode.into());
                env.insert("VICTORY_DLSS_MODE".into(), mode.into());
            }
            if settings.fsr_sharpness > 0 {
                let s = (settings.fsr_sharpness.min(100) as f32) / 100.0;
                env.insert("VICTORY_FSR_SHARPNESS".into(), format!("{s:.2}"));
            }
            if matches!(fg_mode, FrameGenMode::Dlss | FrameGenMode::DlssSm86) {
                warnings.push(
                    "NVIDIA DLSS Frame Generation requires NVIDIA DLSS upscaling; switch Frame Generation to AMD FSR 3.1 FG"
                        .into(),
                );
            }
        }
        UpscalerBackend::Off | UpscalerBackend::Auto => {
            if matches!(fg_mode, FrameGenMode::Dlss | FrameGenMode::DlssSm86) {
                warnings.push("frame generation requires a DLSS mode and is disabled".into());
            }
        }
    }

    let wants_ffx = upscaler == UpscalerBackend::Fsr || fg_mode == FrameGenMode::Fsr;
    if fg_mode == FrameGenMode::Fsr {
        env.insert("VICTORY_FRAMEGEN".into(), "fsr".into());
    }
    if wants_ffx {
        if let Some(dir) = resolve_fsr_dir(settings) {
            env.insert("VICTORY_FSR_DIR".into(), dir.to_string_lossy().to_string());
        } else {
            needs_fsr_download = true;
        }
    }

    // Render scale: the title's 3D scene at a percent of its output, on either
    // console (`VICTORY_RENDER_SCALE`). 0 is the title's own default (2/3), so
    // nothing is set. It replaces "1080p to 1440p", and an active upscaler
    // sets the scene's size itself, so it is left out when on.
    let requested = game.render_scale_override.unwrap_or(settings.render_scale);
    if requested > 0 {
        if upscaler == UpscalerBackend::Off {
            env.insert(
                "VICTORY_RENDER_SCALE".into(),
                requested.clamp(33, 100).to_string(),
            );
            env.remove("VICTORY_RENDER_1080P");
        } else {
            warnings.push("render scale is ignored: the upscaler sets the render size".into());
        }
    }

    if game.perf_hud_override.unwrap_or(settings.perf_hud) {
        env.insert("VICTORY_PERF_HUD".into(), "1".into());
    }
    if game.pso_blobs_override.unwrap_or(settings.pso_blobs) {
        env.insert("VICTORY_PSO_BLOBS".into(), "1".into());
    }
    if game
        .dstorage_store_override
        .unwrap_or(settings.dstorage_store)
    {
        env.insert("VICTORY_DSTORAGE_STORE".into(), "1".into());
    }
    if let Some(mode) = game
        .reflex_mode_override
        .unwrap_or(settings.reflex_mode)
        .as_env()
    {
        env.insert("VICTORY_REFLEX".into(), mode.into());
    }
    if game.sdl_pads_override.unwrap_or(settings.sdl_pads) {
        env.insert("VICTORY_SDL_PADS".into(), "1".into());
    }

    for (key, value) in &settings.env_overrides {
        env.insert(key.clone(), value.clone());
    }
    if game.menu_override.unwrap_or(settings.menu) {
        env.insert("VICTORY_MENU".into(), "1".into());
    }
    if let Some(profile) = runtime_profile {
        for (key, value) in &profile.env_overrides {
            env.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in &game.env_overrides {
        env.insert(key.clone(), value.clone());
    }

    if !settings.diagnostics.enabled {
        for key in ["VICTORY_TIMELINE", "VICTORY_AB"] {
            if env.contains_key(key) {
                warnings.push(format!(
                    "{key} only works with the diagnostics runtime (Settings > Diagnostics)"
                ));
            }
        }
    }

    env.insert(
        "VICTORY_CACHE_DIR".into(),
        cache_dir.to_string_lossy().to_string(),
    );
    env.insert(
        "VICTORY_GAME_DIR".into(),
        game.game_dir.to_string_lossy().to_string(),
    );
    env.insert("NO_COLOR".into(), "1".into());

    EnvironmentPlan {
        env,
        console,
        warnings,
        needs_fsr_download,
        needs_dlss_download: false,
        needs_dlssg_sm86_download: false,
        dlssg_sm86_ini: None,
    }
}

/// Builds the environment for the runtime at `runtime_binary`: the bundled
/// `larp` gets `LARP_*` switches (and none of the `VICTORY_*` baseline,
/// which is meaningless there); any other runtime keeps the VIKit plan.
pub fn build_environment_for_runtime(
    settings: &GlobalSettings,
    runtime_profile: Option<&RuntimeProfile>,
    runtime_binary: Option<&Path>,
    game: &GameEntry,
    hardware: &HardwareInfo,
    cache_dir: &Path,
) -> EnvironmentPlan {
    if runtime_binary.is_some_and(crate::runtime::is_larp_runtime) {
        return build_larp_environment(
            settings,
            runtime_profile,
            runtime_binary.unwrap_or_else(|| Path::new("larp.exe")),
            game,
            hardware,
            cache_dir,
        );
    }
    build_environment_with_runtime(settings, runtime_profile, game, hardware, cache_dir)
}

/// The `nvngx_dlss.dll` folder, where DLSS is set up (Streamline's managed
/// install carries the model beside its interposer).
pub fn resolve_dlss_model_dir_in(settings: &GlobalSettings, config_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = settings
        .dlss_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    {
        if dir.join("nvngx_dlss.dll").is_file() {
            return Some(dir);
        }
    }
    crate::streamline_setup::managed_dir_if_complete(config_dir)
}

fn dlss_model_dir(settings: &GlobalSettings) -> Option<PathBuf> {
    resolve_dlss_model_dir_in(settings, &crate::config::default_config_dir())
}

fn dlssg_model_dir(settings: &GlobalSettings) -> Option<PathBuf> {
    if let Some(dir) = settings
        .dlss_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    {
        if dir.join("nvngx_dlssg.dll").is_file() {
            return Some(dir);
        }
    }
    crate::streamline_setup::managed_dir_if_complete(&crate::config::default_config_dir())
        .filter(|dir| dir.join("nvngx_dlssg.dll").is_file())
}

fn dlssg_sm86_setup_dir() -> Option<PathBuf> {
    crate::dlssg_sm86_setup::managed_dir_if_complete(&crate::config::default_config_dir())
}

/// `larp run`'s environment: the settings mapped onto the runtime's own
/// switches. `LARP_DEFAULTS` is deliberately left unset, so the 39 proven
/// stutter/smoothness/audio defaults (`apps/larp/src/defaults.rs`) apply.
/// The `shader-replace` folder the runtime reads (`<hash>.<stage>.dxil`):
/// `LARP_SHADER_REPLACE` wins; else beside the binary, then the source
/// tree's `shaders/replace` (`target/release` -> `larp-core`).
fn larp_shader_replace_dir(binary: &Path) -> Option<PathBuf> {
    let dir = binary.parent()?;
    // Compiled replacements (`.dxil`), not the source tree's `.hlsl`.
    let has_dxil = |folder: &Path| {
        std::fs::read_dir(folder).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dxil"))
            })
        })
    };
    [
        // `target/release` -> the build's compiled replacements.
        dir.join("../shader-replace"),
        dir.join("shader-replace"),
        crate::config::default_config_dir().join("shader-replace"),
        dir.join("../../shaders/replace"),
        dir.join("../../../shaders/replace"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_dir() && has_dxil(candidate))
}

/// A stable per-game data directory (saves and title storage), outside the
/// cache and outside the source tree. It deliberately does not name the
/// runtime: switching runtimes (or updating the launcher) keeps the same
/// saves for the same game.
pub(crate) fn larp_data_dir(
    _runtime_profile: Option<&RuntimeProfile>,
    game: &GameEntry,
) -> PathBuf {
    crate::config::default_config_dir()
        .join("data")
        .join(&game.id)
}

/// `LARP_DATA_DIR` for a game: the user's folder when set, else the stable
/// launcher-owned one. A custom runtime keeps its own subtree so switching
/// runtimes never mixes saves.
pub(crate) fn effective_save_data_dir(
    settings: &GlobalSettings,
    runtime_profile: Option<&RuntimeProfile>,
    game: &GameEntry,
) -> PathBuf {
    game.save_data_dir_override
        .clone()
        .or_else(|| settings.save_data_dir.clone())
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| larp_data_dir(runtime_profile, game))
}

/// The title's own render-scale ratios, as `setting.choices` texts and the
/// factor each means. `LARP_SCALING_MODE` takes one of these texts when no
/// upscaler is on.
const TITLE_SCALE_CHOICES: &[(&str, f64)] = &[
    ("1/1", 1.0),
    ("1/2", 0.5),
    ("2/3", 2.0 / 3.0),
    ("3/4", 0.75),
    ("4/5", 0.8),
    ("5/6", 5.0 / 6.0),
    ("7/8", 0.875),
    ("9/10", 0.9),
    ("11/12", 11.0 / 12.0),
    ("14/15", 14.0 / 15.0),
    ("29/30", 29.0 / 30.0),
];

/// The title ratio closest to `percent` (33..=100). The title has no 1/3
/// choice, so 33% snaps to 1/2 (the smallest it offers); the UI shows the
/// snapped value.
pub(crate) fn title_scale_for_percent(percent: u8) -> (&'static str, f64) {
    let wanted = f64::from(percent.clamp(33, 100)) / 100.0;
    TITLE_SCALE_CHOICES
        .iter()
        .copied()
        .min_by(|a, b| {
            (a.1 - wanted)
                .abs()
                .partial_cmp(&(b.1 - wanted).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(("1/1", 1.0))
}

/// `--card-budget` in MB: the user's override, else the card's memory less
/// 2 GiB (never below 2 GiB) for the OS and the desktop compositor.
pub(crate) fn effective_card_budget(
    game: &GameEntry,
    settings: &GlobalSettings,
    hardware: &HardwareInfo,
) -> u64 {
    if let Some(mb) = game.card_budget_mb_override.or(settings.card_budget_mb) {
        return u64::from(mb);
    }
    let vram_mb = hardware.vram_bytes >> 20;
    vram_mb.saturating_sub(2048).max(2048)
}

/// The folder holding `SDL3.dll`: beside the runtime, else beside the
/// launcher (or in its `companion` folder).
fn larp_sdl_dir(runtime_binary: &Path) -> Option<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = runtime_binary.parent() {
        roots.push(dir.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
            roots.push(dir.join("companion"));
        }
    }
    roots.into_iter().find_map(|root| {
        [root.join("SDL3.dll"), root.join("sdl").join("SDL3.dll")]
            .into_iter()
            .find(|file| file.is_file())
            .and_then(|file| file.parent().map(Path::to_path_buf))
    })
}

/// The DualSense title-hook spec from `dualsense-hooks.txt` beside the
/// runtime, when that file has one.
fn larp_dualsense_hooks(runtime_binary: &Path) -> Option<String> {
    let dir = runtime_binary.parent()?;
    ["dualsense-hooks.txt", "larp-dualsense-hooks.txt"]
        .into_iter()
        .find_map(|name| {
            let text = std::fs::read_to_string(dir.join(name)).ok()?;
            let text = text.trim();
            (!text.is_empty()).then(|| text.to_owned())
        })
}

/// The Title Pack folder `larp` loads (`LARP_TITLE_PACK`): the launcher
/// setting, else the environment's own value, else `<game dir>\title-pack`,
/// else `%LOCALAPPDATA%\VIKitLauncher\packs\<blake3 of the title exe>`.
/// Only folders that exist are used; an explicit `LARP_TITLE_PACK` override
/// in the environment editor is applied later and still wins.
fn larp_title_pack_dir(
    settings: &GlobalSettings,
    game: &GameEntry,
) -> Result<Option<PathBuf>, String> {
    for (label, dir) in [
        (
            "game Title Pack override",
            game.title_pack_dir_override.as_ref(),
        ),
        (
            "global Title Pack override",
            settings.title_pack_dir.as_ref(),
        ),
    ] {
        if let Some(dir) = dir.filter(|dir| !dir.as_os_str().is_empty()) {
            validate_title_pack_dir(dir).map_err(|e| format!("{label} {}: {e}", dir.display()))?;
            return Ok(Some(dir.clone()));
        }
    }
    if let Some(dir) = std::env::var_os("LARP_TITLE_PACK")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        validate_title_pack_dir(&dir)?;
        return Ok(Some(dir));
    }
    let exe_sha256 = crate::sha256::sha256_file(&game.exe_path)?;
    match crate::runtime::ensure_embedded_title_pack(&exe_sha256) {
        Ok(dir) => Ok(Some(dir)),
        Err(embedded_error) => {
            // A user-supplied pack beside the dump or an explicitly
            // installed external pack is still allowed, but it must pass
            // the same component validation.
            let beside_game = game.game_dir.join("title-pack");
            if beside_game.is_dir() {
                validate_title_pack_dir(&beside_game)?;
                return Ok(Some(beside_game));
            }
            let packs = crate::config::default_config_dir().join("packs");
            let key = title_pack_key(&game.exe_path).ok_or_else(|| {
                format!("reading {} for its pack identity", game.exe_path.display())
            })?;
            let cached = packs.join(key);
            if cached.is_dir() {
                validate_title_pack_dir(&cached)?;
                return Ok(Some(cached));
            }
            Err(embedded_error)
        }
    }
}

/// Every component a preparation or run needs from a Title Pack.
pub fn validate_title_pack_dir(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("not a directory".into());
    }
    for name in ["profile.json", "shader-rules.json"] {
        if !dir.join(name).is_file() {
            return Err(format!("{name} is missing"));
        }
    }
    let replace = dir.join("shader-replace");
    if !replace.is_dir() {
        return Err("shader-replace/ is missing".into());
    }
    let has_dxil = std::fs::read_dir(&replace)
        .map_err(|e| format!("reading shader-replace/: {e}"))?
        .flatten()
        .any(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("dxil"))
        });
    if !has_dxil {
        return Err("shader-replace/ has no .dxil files".into());
    }
    let recipes = dir.join("pipeline-recipes");
    for name in ["manifest.json", "states.json", "pipelines.json"] {
        if !recipes.join(name).is_file() {
            return Err(format!("pipeline-recipes/{name} is missing"));
        }
    }
    Ok(())
}

/// Preflight the exact game build and pack before any preparation job is
/// queued. The error is intentionally specific: unsupported builds and
/// missing or corrupt assets must be actionable in the UI.
pub fn preflight_larp_game(settings: &GlobalSettings, game: &GameEntry) -> Result<PathBuf, String> {
    if !game.exe_path.is_file() {
        return Err(format!(
            "the game executable does not exist: {}",
            game.exe_path.display()
        ));
    }
    if !game.game_dir.is_dir() {
        return Err(format!(
            "the game folder does not exist: {}",
            game.game_dir.display()
        ));
    }
    let pack = larp_title_pack_dir(settings, game)?
        .ok_or_else(|| "no Title Pack was found for this game build".to_string())?;
    validate_title_pack_dir(&pack)?;
    let exe_sha = crate::sha256::sha256_file(&game.exe_path)?;
    let manifest_path = pack.join("pack.json");
    if manifest_path.is_file() {
        let text = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("reading {}: {e}", manifest_path.display()))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| format!("{} is invalid JSON: {e}", manifest_path.display()))?;
        let supported = value
            .get("supported_executables")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        if !supported
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|hash| hash.eq_ignore_ascii_case(&exe_sha))
        {
            return Err(format!(
                "the Title Pack does not support this game build (SHA-256 {exe_sha}); choose a matching external pack or update VIKit"
            ));
        }
    }
    Ok(pack)
}

/// The title executable's BLAKE3 as lowercase hex, the name of its imported
/// Title Pack under `packs\`.
fn title_pack_key(exe: &Path) -> Option<String> {
    let bytes = std::fs::read(exe).ok()?;
    Some(blake3::hash(&bytes).to_hex().to_string())
}

fn build_larp_environment(
    settings: &GlobalSettings,
    runtime_profile: Option<&RuntimeProfile>,
    runtime_binary: &Path,
    game: &GameEntry,
    hardware: &HardwareInfo,
    cache_dir: &Path,
) -> EnvironmentPlan {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let mut warnings = Vec::new();
    let console = effective_profile(settings, game, hardware);

    // Output size. `LARP_DISPLAY_MODE` sets the mode the console reports
    // (the DXGI mode list), `LARP_RESOLUTION` the title's own setting; auto
    // makes the runtime use the host monitor's native size.
    match game
        .resolution_override
        .unwrap_or(settings.resolution)
        .larp_size()
    {
        Some(size) => {
            env.insert("LARP_DISPLAY_MODE".into(), size.into());
            env.insert("LARP_RESOLUTION".into(), size.into());
        }
        None => {
            env.insert("LARP_DISPLAY_MODE".into(), "auto".into());
        }
    }

    // The mode list always carries 60 Hz; `LARP_DISPLAY_REFRESH` adds a rate
    // the title can pace at (the runtime takes 61..=240). 60 is the baseline,
    // so it is left out rather than warned about.
    let refresh = game
        .display_refresh_override
        .unwrap_or(settings.display_refresh);
    if refresh != 0 && refresh != 60 {
        env.insert("LARP_DISPLAY_REFRESH".into(), refresh.to_string());
    }

    let fps_cap = game.fps_cap_override.unwrap_or(settings.fps_cap);
    if fps_cap > 0 {
        env.insert("LARP_FRAME_RATE".into(), fps_cap.to_string());
    }

    let dlss_mode = game.dlss_mode_override.unwrap_or(settings.dlss_mode);
    let legacy_fg = game.frame_gen_override.unwrap_or(settings.frame_gen);
    let upscaler = match game.upscaler_override.unwrap_or(settings.upscaler) {
        UpscalerBackend::Auto => {
            // DLSS comes from the driver's NGX core on an RTX card: no
            // Streamline install is needed. Everything else gets FSR.
            if hardware.is_nvidia() {
                UpscalerBackend::Dlss
            } else {
                UpscalerBackend::Fsr
            }
        }
        UpscalerBackend::Off if dlss_mode != DlssMode::Off => UpscalerBackend::Dlss,
        other => other,
    };
    let fg_mode = match game
        .frame_gen_mode_override
        .unwrap_or(settings.frame_gen_mode)
    {
        FrameGenMode::Off if legacy_fg => FrameGenMode::Dlss,
        // A stale per-game choice on an RTX 40/50 card stays on the native path.
        FrameGenMode::DlssSm86 if hardware.supports_dlss_frame_generation() => FrameGenMode::Dlss,
        other => other,
    };
    let preset = if dlss_mode == DlssMode::Off && upscaler != UpscalerBackend::Off {
        DlssMode::Quality
    } else {
        dlss_mode
    };
    let mut needs_fsr_download = false;
    let mut needs_dlss_download = false;
    let mut needs_dlssg_sm86_download = false;
    let mut dlssg_sm86_ini = None;
    let sm86_status = hardware.dlss_sm86_status();

    let chosen = match upscaler {
        UpscalerBackend::Dlss if hardware.is_nvidia() => {
            // NGX needs `nvngx_dlss.dll` on the search path (`LARP_DLSS_PATH`).
            // When absent, download NVIDIA Streamline (which includes both
            // `nvngx_dlss.dll` and `nvngx_dlssg.dll`) automatically before launch.
            if let Some(dir) = dlss_model_dir(settings) {
                env.insert("LARP_DLSS_PATH".into(), dir.to_string_lossy().to_string());
            } else {
                needs_dlss_download = true;
            }
            "dlss"
        }
        UpscalerBackend::Dlss => {
            warnings.push(
                "NVIDIA DLSS needs an NVIDIA RTX card; using AMD FSR instead (it runs on every \
                 DX12 GPU)"
                    .into(),
            );
            if let Some(dir) = resolve_fsr_dir(settings) {
                env.insert("LARP_FSR_PATH".into(), dir.to_string_lossy().to_string());
            } else {
                needs_fsr_download = true;
            }
            "fsr"
        }
        UpscalerBackend::Fsr => {
            if let Some(dir) = resolve_fsr_dir(settings) {
                env.insert("LARP_FSR_PATH".into(), dir.to_string_lossy().to_string());
            } else {
                needs_fsr_download = true;
            }
            "fsr"
        }
        UpscalerBackend::Off | UpscalerBackend::Auto => "off",
    };
    env.insert("LARP_UPSCALER".into(), chosen.into());

    // The manual render scale (33..=100) is a part of the output size. With
    // an upscaler it goes to `LARP_UPSCALER_SCALE`; with none the title's own
    // ratio is the only control, so the nearest of its listed ratios is used.
    let manual_scale = game.render_scale_override.unwrap_or(settings.render_scale);
    if chosen != "off" {
        // `larp_hle::settings` reads `LARP_UPSCALER_SCALE` (0.33..=1.0;
        // >= 0.98 is DLAA).
        let scale = if manual_scale > 0 {
            Some(f64::from(manual_scale.clamp(33, 100)) / 100.0)
        } else {
            preset.larp_scale()
        };
        if let Some(scale) = scale {
            env.insert("LARP_UPSCALER_SCALE".into(), format!("{scale:.4}"));
        }
        if chosen == "dlss" {
            if let Some(letter) = game
                .dlss_preset_override
                .unwrap_or(settings.dlss_preset)
                .as_env()
            {
                env.insert("LARP_DLSS_PRESET".into(), letter.into());
            }
        }
    } else if manual_scale > 0 {
        let (ratio, _) = title_scale_for_percent(manual_scale);
        env.insert("LARP_SCALING_MODE".into(), ratio.into());
    }

    let requested_multiplier = game
        .frame_gen_multiplier_override
        .unwrap_or(settings.frame_gen_multiplier);
    let multiplier = requested_multiplier.clamp(
        2,
        if fg_mode == FrameGenMode::DlssSm86 && sm86_status.is_ok() {
            6
        } else if fg_mode == FrameGenMode::Fsr {
            2
        } else {
            4
        },
    );
    match fg_mode {
        FrameGenMode::Dlss if chosen != "off" => {
            // Either generator works with either upscaler; DLSS FG adds a
            // requirement of its own (RTX 40-series and `nvngx_dlssg.dll`).
            if hardware.supports_dlss_frame_generation() {
                if let Some(dir) = dlssg_model_dir(settings) {
                    env.insert("LARP_DLSS_PATH".into(), dir.to_string_lossy().to_string());
                } else {
                    needs_dlss_download = true;
                }
                env.insert("LARP_FRAME_GENERATION".into(), format!("{multiplier}x"));
                env.insert("LARP_FRAME_GENERATOR".into(), "dlss".into());
            } else {
                // DLSS Frame Generation needs an RTX 40-series card. AMD FSR
                // frame generation works with either upscaler on every DX12
                // GPU, so it is the clear fallback (and makes one extra
                // picture: 2x).
                warnings.push(
                    "NVIDIA DLSS Frame Generation needs an RTX 40-series or newer card; using AMD \
                     FSR 3.1 Frame Generation (2x) instead — it works on all DX12 GPUs"
                        .into(),
                );
                env.insert("LARP_FRAME_GENERATION".into(), "2x".into());
                env.insert("LARP_FRAME_GENERATOR".into(), "fsr".into());
                if !env.contains_key("LARP_FSR_PATH") {
                    if let Some(dir) = resolve_fsr_dir(settings) {
                        env.insert("LARP_FSR_PATH".into(), dir.to_string_lossy().to_string());
                    } else {
                        needs_fsr_download = true;
                    }
                }
            }
        }
        FrameGenMode::DlssSm86 if chosen != "off" => match sm86_status {
            Ok(()) => {
                // Keep our DLSS-SR model folder: the proxy redirects only
                // the `nvngx_dlssg.dll` request, and its INI leaves SR/RR off.
                if let Some(dir) = dlss_model_dir(settings) {
                    env.insert("LARP_DLSS_PATH".into(), dir.to_string_lossy().to_string());
                } else {
                    needs_dlss_download = true;
                }
                if let Some(dir) = dlssg_sm86_setup_dir() {
                    match crate::dlssg_sm86_setup::verify_installed(&dir) {
                        Ok(()) => {
                            env.insert(
                                "LARP_DLSSG_SM86".into(),
                                dir.to_string_lossy().to_string(),
                            );
                            env.insert("LARP_FRAME_GENERATION".into(), format!("{multiplier}x"));
                            env.insert("LARP_FRAME_GENERATOR".into(), "dlss".into());
                            dlssg_sm86_ini = Some((dir, u32::from(multiplier) - 1));
                        }
                        Err(why) => {
                            warnings.push(format!(
                                "The downloaded DLSSG SM86 files did not verify ({why}); using AMD FSR Frame Generation instead."
                            ));
                            env.insert("LARP_FRAME_GENERATION".into(), "2x".into());
                            env.insert("LARP_FRAME_GENERATOR".into(), "fsr".into());
                            if !env.contains_key("LARP_FSR_PATH") {
                                if let Some(dir) = resolve_fsr_dir(settings) {
                                    env.insert(
                                        "LARP_FSR_PATH".into(),
                                        dir.to_string_lossy().to_string(),
                                    );
                                } else {
                                    needs_fsr_download = true;
                                }
                            }
                        }
                    }
                } else {
                    needs_dlssg_sm86_download = true;
                    dlssg_sm86_ini = Some((
                        crate::dlssg_sm86_setup::install_dir(&crate::config::default_config_dir()),
                        u32::from(multiplier) - 1,
                    ));
                    env.insert("LARP_FRAME_GENERATION".into(), format!("{multiplier}x"));
                    env.insert("LARP_FRAME_GENERATOR".into(), "dlss".into());
                }
                if env.get("LARP_FRAME_GENERATOR").map(String::as_str) == Some("dlss") {
                    env.insert("LARP_FRAME_GENERATION".into(), format!("{multiplier}x"));
                    env.insert("LARP_FRAME_GENERATOR".into(), "dlss".into());
                }
            }
            Err(why) => {
                warnings.push(format!(
                    "NVIDIA DLSS FG (RTX 20/30) is not available: {why} Using AMD FSR Frame Generation (2x) instead."
                ));
                env.insert("LARP_FRAME_GENERATION".into(), "2x".into());
                env.insert("LARP_FRAME_GENERATOR".into(), "fsr".into());
                if !env.contains_key("LARP_FSR_PATH") {
                    if let Some(dir) = resolve_fsr_dir(settings) {
                        env.insert("LARP_FSR_PATH".into(), dir.to_string_lossy().to_string());
                    } else {
                        needs_fsr_download = true;
                    }
                }
            }
        },
        FrameGenMode::DlssSm86 => warnings.push(
            "frame generation needs DLSS or FSR upscaling; enable an upscaler or turn Frame \
             Generation off"
                .into(),
        ),
        FrameGenMode::Dlss => warnings.push(
            "frame generation needs DLSS or FSR upscaling; enable an upscaler or turn Frame \
             Generation off"
                .into(),
        ),
        FrameGenMode::Fsr if chosen != "off" => {
            if requested_multiplier > 2 {
                warnings.push(
                    "AMD FSR frame generation inserts one picture (2x); 3x and 4x need NVIDIA DLSS \
                     Frame Generation on an RTX 40-series card"
                        .into(),
                );
            }
            env.insert("LARP_FRAME_GENERATION".into(), "2x".into());
            env.insert("LARP_FRAME_GENERATOR".into(), "fsr".into());
            // Frame generation needs the FidelityFX runtime even when DLSS upscales.
            if !env.contains_key("LARP_FSR_PATH") {
                if let Some(dir) = resolve_fsr_dir(settings) {
                    env.insert("LARP_FSR_PATH".into(), dir.to_string_lossy().to_string());
                } else {
                    needs_fsr_download = true;
                }
            }
        }
        FrameGenMode::Fsr => warnings.push(
            "AMD FSR frame generation needs DLSS or FSR upscaling; enable an upscaler or turn \
             Frame Generation off"
                .into(),
        ),
        FrameGenMode::Off => {}
    }

    // Sharpening runs under both upscalers (`LARP_SHARPENING`: NIS under
    // DLSS, FSR's own under FSR).
    let sharpening = game
        .fsr_sharpness_override
        .unwrap_or(settings.fsr_sharpness);
    // Sharpening rides an upscaler: with none, the title never applies it.
    if sharpening > 0 && chosen != "off" {
        let strength = (sharpening.min(100) as f32) / 100.0;
        env.insert("LARP_SHARPENING".into(), format!("{strength:.2}"));
    }
    if let Some(mode) = game
        .reflex_mode_override
        .unwrap_or(settings.reflex_mode)
        .as_env()
    {
        env.insert("LARP_REFLEX".into(), mode.into());
    }

    // Picture options.
    env.insert(
        "LARP_TEXTURE_DETAIL".into(),
        game.texture_detail_override
            .unwrap_or(settings.texture_detail)
            .as_env()
            .into(),
    );
    if let Some(mode) = game
        .motion_blur_override
        .unwrap_or(settings.motion_blur)
        .as_env()
    {
        env.insert("LARP_MOTION_BLUR".into(), mode.into());
    }
    if game
        .disable_vignette_override
        .unwrap_or(settings.disable_vignette)
    {
        env.insert("LARP_NO_VIGNETTE".into(), "1".into());
    }
    if game.weather_fix_override.unwrap_or(settings.weather_fix) {
        env.insert("LARP_WEATHER_FIX".into(), "classic".into());
    }
    if game.borderless_override.unwrap_or(settings.borderless) {
        env.insert("LARP_BORDERLESS".into(), "1".into());
    }

    // The DualSense path (`larp-loader`): light bar, adaptive triggers and
    // audio haptics. Title hooks come from `LARP_DUALSENSE_HOOKS` (a user or
    // profile override wins), else a hooks file beside the runtime.
    if game.dualsense_override.unwrap_or(settings.dualsense) {
        env.insert("LARP_DUALSENSE".into(), "1".into());
        if let Some(hooks) = larp_dualsense_hooks(runtime_binary) {
            env.insert("LARP_DUALSENSE_HOOKS".into(), hooks);
        }
    }
    // The DualSense path owns vibration; SDL must not also rumble the pad.
    if game
        .suppress_sdl_rumble_override
        .unwrap_or(settings.suppress_sdl_rumble)
    {
        env.insert("LARP_SDL_RUMBLE".into(), "0".into());
    }
    // SDL3 for DualShock/DualSense pads, when it was installed; the switch
    // can still turn it off (XInput then sees Xbox pads only).
    let sdl_on = game.sdl_pads_override.unwrap_or(settings.sdl_pads);
    env.insert("LARP_SDL".into(), if sdl_on { "1" } else { "0" }.into());
    if sdl_on {
        if let Some(dir) = larp_sdl_dir(runtime_binary) {
            env.insert("LARP_SDL_PATH".into(), dir.to_string_lossy().to_string());
        } else {
            warnings.push(
                "SDL3.dll was not found beside the launcher or runtime; DualSense/DualShock \
                 pads fall back to XInput"
                    .into(),
            );
        }
    }
    if game.perf_hud_override.unwrap_or(settings.perf_hud) {
        env.insert("LARP_PERF_OVERLAY".into(), "1".into());
    }
    // Fast first-run warm: only the pipelines an earlier run drew. Off leaves
    // the full pass (the runtime's own default, and `larp warm` without
    // `--used`).
    if game.fast_warm_override.unwrap_or(settings.fast_warm) {
        env.insert("LARP_WARM".into(), "used".into());
    }
    // The layer's own hygiene: the newest complete save version, the
    // driver's shader-cache views trimmed, and a bounded decoded store.
    env.insert("LARP_SAVE_NEWEST".into(), "1".into());
    env.insert("LARP_DRIVER_CACHE_TRIM".into(), "1".into());
    env.insert(
        "LARP_DSTORAGE_CACHE_GB".into(),
        game.dstorage_cache_gb_override
            .unwrap_or(settings.dstorage_cache_gb)
            .to_string(),
    );
    env.insert(
        "LARP_DATA_DIR".into(),
        effective_save_data_dir(settings, runtime_profile, game)
            .to_string_lossy()
            .to_string(),
    );
    if let Some(dir) = larp_shader_replace_dir(runtime_binary) {
        env.insert(
            "LARP_SHADER_REPLACE".into(),
            dir.to_string_lossy().to_string(),
        );
    } else {
        warnings.push(
            "the shader-replace folder was not found beside the runtime (or at \
             larp-core/shaders/replace); larp stops at its start without it"
                .into(),
        );
    }
    let d3d12_ok = runtime_binary
        .parent()
        .map(|dir| dir.join("D3D12").join("D3D12Core.dll").is_file())
        .unwrap_or(false);
    if !d3d12_ok {
        warnings.push(
            "D3D12\\D3D12Core.dll is not beside the runtime; larp's host device needs the Agility \
             SDK 1.621 runtime there"
                .into(),
        );
    }
    match larp_title_pack_dir(settings, game) {
        Ok(Some(dir)) => {
            env.insert("LARP_TITLE_PACK".into(), dir.to_string_lossy().to_string());
            env.insert(
                "LARP_SHADER_REPLACE".into(),
                dir.join("shader-replace").to_string_lossy().to_string(),
            );
        }
        Ok(None) => {}
        Err(error) => warnings.push(format!("Title Pack: {error}")),
    }

    for (key, value) in &settings.env_overrides {
        env.insert(key.clone(), value.clone());
    }
    // VIKit's in-game menu (`larp-core::menu`, the `v1` mod menu ABI). The
    // legacy runtime is toggled with `VICTORY_MENU`, above.
    if game.menu_override.unwrap_or(settings.menu) {
        env.insert("LARP_MENU".into(), "1".into());
    }
    // Diagnostics. DRED auto-breadcrumbs and page-fault reporting cost
    // nothing measurable and answer "what faulted" when the device is
    // removed; the debug layer names API misuse exactly but is slow enough
    // to halve the frame rate, so it is for reproductions only. The
    // performance capture is measurement-only (`LARP_SUBMIT_SPLIT=report`
    // documents "no change of behaviour"): a per-frame CSV the user can
    // share, with the CPU stage and per-thread breakdown and the card's
    // time beside it.
    if settings.crash_diagnostics {
        env.insert("LARP_D3D12_DRED".into(), "1".into());
    }
    if settings.debug_layer {
        env.insert("LARP_D3D12_DEBUG".into(), "1".into());
    }
    // Ray tracing on the larp runtime is the title's own ray-traced effects:
    // there is no alternate tracer to choose, so the modes collapse to a
    // switch. Off forces every ray-traced shadow field down (quality 0, the
    // booleans off); any of the on modes leaves the console profile's
    // values to stand. The fields are the runtime's untested page: the
    // values reach the title's settings either way, but whether a quality
    // of 0 fully disables an effect is for the user to confirm in game.
    if game.ray_tracing_override.unwrap_or(settings.ray_tracing) == RayTracingMode::Off {
        env.insert("LARP_RT_DIRECTIONAL_SHADOWS".into(), "0".into());
        env.insert("LARP_RT_LOCAL_SHADOWS".into(), "0".into());
        env.insert("LARP_RT_LOD_SHADOWS".into(), "off".into());
        env.insert("LARP_RT_DYNAMIC_SHADOWS".into(), "off".into());
    }
    if settings.perf_capture {
        let dir = crate::config::diagnostics_dir();
        match std::fs::create_dir_all(&dir) {
            Ok(()) => {
                let csv = dir.join(format!(
                    "frames-{}-{}.csv",
                    crate::config::timestamp_now(),
                    std::process::id()
                ));
                env.insert("LARP_BENCH_CSV".into(), csv.to_string_lossy().to_string());
                env.insert("LARP_SUBMIT_SPLIT".into(), "report".into());
                env.insert("LARP_CARD_FRAME_MS".into(), "report".into());
                env.insert("LARP_STALL_STACKS".into(), "report".into());
                env.insert("LARP_FRAME_TIMES".into(), "1".into());
            }
            Err(error) => warnings.push(format!(
                "performance capture: cannot create {}: {error}",
                dir.display()
            )),
        }
    }
    if let Some(profile) = runtime_profile {
        for (key, value) in &profile.env_overrides {
            env.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in &game.env_overrides {
        env.insert(key.clone(), value.clone());
    }

    env.insert(
        "LARP_CACHE_DIR".into(),
        cache_dir.to_string_lossy().to_string(),
    );
    env.insert(
        "LARP_GAME_DIR".into(),
        game.game_dir.to_string_lossy().to_string(),
    );
    if let Ok(bytes) = std::fs::read(&game.exe_path) {
        env.insert(
            "LARP_TITLE_EXE_DIGEST".into(),
            blake3::hash(&bytes).to_hex()[..32].to_owned(),
        );
    }
    env.insert("NO_COLOR".into(), "1".into());

    EnvironmentPlan {
        env,
        console,
        warnings,
        needs_fsr_download,
        needs_dlss_download,
        needs_dlssg_sm86_download,
        dlssg_sm86_ini,
    }
}

/// Adds the diagnostics runtime's switches to a run's environment: a
/// timeline profile written to `profile_file` (and beside it, one file per
/// time point) and switches flipped while the title runs. What is not well
/// formed is left out with a warning.
pub fn apply_diagnostics(plan: &mut EnvironmentPlan, d: &DiagnosticsSettings, profile_file: &Path) {
    if !d.enabled {
        return;
    }
    let at = d.profile_at.trim();
    if !at.is_empty() {
        let times_ok = at
            .split('+')
            .all(|s| s.trim().parse::<f64>().is_ok_and(|v| v >= 0.0));
        if times_ok {
            let frames = if d.profile_frames > 0 {
                d.profile_frames
            } else {
                3
            };
            plan.env.insert(
                "VICTORY_TIMELINE".into(),
                format!("{at},{frames},{}", profile_file.display()),
            );
        } else {
            plan.warnings.push(format!(
                "profile times '{at}' are not seconds joined by '+' (e.g. 150+300); no profile recorded"
            ));
        }
    }
    let ab = d.ab.trim();
    if !ab.is_empty() {
        if ab_well_formed(ab) {
            plan.env.insert("VICTORY_AB".into(), ab.into());
        } else {
            plan.warnings.push(format!(
                "A/B '{ab}' is not '<seconds over 1>,<switch>[,<switch>..]' with 1 to 8 switches; no A/B run"
            ));
        }
    }
}

/// As the runtime reads `VICTORY_AB`: seconds above 1, then 1 to 8 switches.
fn ab_well_formed(text: &str) -> bool {
    let mut parts = text.split(',').map(str::trim);
    let seconds_ok = parts
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .is_some_and(|s| s > 1.0);
    let switches = parts.filter(|s| !s.is_empty()).count();
    seconds_ok && (1..=8).contains(&switches)
}

pub fn resolve_streamline_dir(settings: &GlobalSettings, config_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = settings
        .dlss_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    {
        if dir.join("sl.interposer.dll").is_file() {
            return Some(dir);
        }
    }
    crate::streamline_setup::managed_dir_if_complete(config_dir)
}

fn streamline_dir(settings: &GlobalSettings) -> Option<PathBuf> {
    if let Some(dir) = settings
        .dlss_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    {
        return Some(dir);
    }
    crate::streamline_setup::managed_dir_if_complete(&crate::config::default_config_dir())
}

pub fn resolve_fsr_dir_in(settings: &GlobalSettings, config_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = settings
        .fsr_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
    {
        if crate::ffx_setup::installation_complete(&dir) {
            return Some(dir);
        }
    }
    crate::ffx_setup::managed_dir_if_complete(config_dir)
}

fn resolve_fsr_dir(settings: &GlobalSettings) -> Option<PathBuf> {
    resolve_fsr_dir_in(settings, &crate::config::default_config_dir())
}

pub fn known_shader_book(cache_dir: &Path) -> PathBuf {
    cache_dir.join("pipelines").join("known-shaders.bin")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hardware(profile: ConsoleProfile, vendor: &str) -> HardwareInfo {
        HardwareInfo {
            ram_bytes: 32u64 << 30,
            vram_bytes: 16u64 << 30,
            gpu_names: vec!["Example GPU".into()],
            gpu_vendor: vendor.into(),
            driver_version: Some("32.0.16.3505".into()),
            hags_enabled: true,
            cpu_name: "Example CPU".into(),
            cpu_cores: 6,
            cpu_threads: 12,
            suggested_profile: profile,
            suggestion_reason: "test".into(),
        }
    }

    fn game() -> GameEntry {
        GameEntry::new(
            "Example".into(),
            PathBuf::from("games/example/title.exe"),
            1,
        )
    }

    #[test]
    fn includes_required_pipeline_defaults() {
        let plan = build_environment(
            &GlobalSettings::default(),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "unknown"),
            Path::new("cache"),
        );
        for key in [
            "VICTORY_EARLY_DEPTH",
            "VICTORY_PIPELINE_SAMPLER_TABLE",
            "VICTORY_PIPELINE_BOOK",
            "VICTORY_SOFT_VIEWS",
            "VIKIT_P4_WS_TRIM",
        ] {
            assert!(plan.env.contains_key(key), "{key}");
        }
        for key in [
            "VICTORY_PIPELINE_PIECES",
            "VICTORY_PIPELINE_PIECES_ONLY",
            "VICTORY_PORT_CONSTANTS",
            "VIKIT_PLACE_T1",
            "VIKIT_RELEASE_ON_UNMAP",
            "VICTORY_RT_DXR",
            "VICTORY_TIMELINE",
            "VICTORY_AB",
        ] {
            assert!(!plan.env.contains_key(key), "{key}");
        }
        assert_eq!(plan.env["VICTORY_CACHE_DIR"], "cache");
    }

    #[test]
    fn nvidia_gets_host_wave_32() {
        let plan = build_environment(
            &GlobalSettings::default(),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "nvidia"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_HOST_WAVE"], "32");
    }

    #[test]
    fn fps_cap_becomes_frame_interval() {
        let settings = GlobalSettings {
            fps_cap: 60,
            ..GlobalSettings::default()
        };
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "unknown"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_FRAME_INTERVAL_US"], "16667");
    }

    #[test]
    fn rt_bvh_mode_sets_all_rt_flags() {
        let settings = GlobalSettings {
            ray_tracing: RayTracingMode::RtBvhAperture,
            ..GlobalSettings::default()
        };
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "unknown"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_RT_NATIVE"], "1");
        assert_eq!(plan.env["VICTORY_RT_TRACE"], "1");
        assert_eq!(plan.env["VICTORY_BVH_APERTURE"], "1");
    }

    #[test]
    fn rt_dxr_mode_sets_native_dxr_flags() {
        let settings = GlobalSettings {
            ray_tracing: RayTracingMode::RtDxr,
            ..GlobalSettings::default()
        };
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_RT_NATIVE"], "1");
        assert_eq!(plan.env["VICTORY_RT_DXR"], "1");
        assert_eq!(plan.env["VIKIT_GPU_DETILE"], "1");
        assert_eq!(plan.env["VIKIT_VIEW_DESC_CACHE"], "1");
        assert_eq!(plan.env["VIKIT_XMEM_DISCARD_UNMAPPED"], "1");
        assert_eq!(plan.env["VICTORY_SOFT_VIEWS"], "1");
    }

    fn plan_with_scale(
        global: u8,
        game_override: Option<u8>,
        profile: ConsoleProfile,
    ) -> EnvironmentPlan {
        let settings = GlobalSettings {
            render_scale: global,
            upscaler: UpscalerBackend::Off,
            ..GlobalSettings::default()
        };
        let mut g = game();
        g.render_scale_override = game_override;
        build_environment(
            &settings,
            &g,
            &hardware(profile, "unknown"),
            Path::new("cache"),
        )
    }

    #[test]
    fn render_scale_zero_sets_nothing() {
        let plan = plan_with_scale(0, None, ConsoleProfile::SeriesS);
        assert!(!plan.env.contains_key("VICTORY_RENDER_SCALE"));
        assert!(plan.warnings.is_empty());
    }

    #[test]
    fn render_scale_100_sets_the_native_value() {
        let plan = plan_with_scale(100, None, ConsoleProfile::SeriesX);
        assert_eq!(plan.env["VICTORY_RENDER_SCALE"], "100");
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
    }

    #[test]
    fn render_scale_sets_the_percent_on_both_consoles() {
        for profile in [ConsoleProfile::SeriesS, ConsoleProfile::SeriesX] {
            for percent in [85, 75, 67, 50, 33] {
                let plan = plan_with_scale(percent, None, profile);
                assert_eq!(plan.env["VICTORY_RENDER_SCALE"], percent.to_string());
                assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
            }
        }
    }

    #[test]
    fn render_scale_replaces_1080p_to_1440p() {
        let settings = GlobalSettings {
            render_scale: 75,
            upscaler: UpscalerBackend::Off,
            ..GlobalSettings::default()
        };
        let mut g = game();
        g.resolution_override = Some(Resolution::P1080To1440);
        let plan = build_environment(
            &settings,
            &g,
            &hardware(ConsoleProfile::SeriesX, "unknown"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_RENDER_SCALE"], "75");
        assert!(!plan.env.contains_key("VICTORY_RENDER_1080P"));
    }

    #[test]
    fn game_render_scale_override_beats_global() {
        let plan = plan_with_scale(50, Some(75), ConsoleProfile::SeriesS);
        assert_eq!(plan.env["VICTORY_RENDER_SCALE"], "75");
        let plan = plan_with_scale(50, Some(100), ConsoleProfile::SeriesS);
        assert_eq!(plan.env["VICTORY_RENDER_SCALE"], "100");
        let plan = plan_with_scale(50, Some(0), ConsoleProfile::SeriesS);
        assert!(!plan.env.contains_key("VICTORY_RENDER_SCALE"));
    }

    #[test]
    fn render_scale_outside_range_clamps() {
        let low = plan_with_scale(10, None, ConsoleProfile::SeriesS);
        assert_eq!(low.env["VICTORY_RENDER_SCALE"], "33");
        let high = plan_with_scale(200, None, ConsoleProfile::SeriesS);
        assert_eq!(high.env["VICTORY_RENDER_SCALE"], "100");
    }

    #[test]
    fn render_scale_is_ignored_with_dlss() {
        let settings = GlobalSettings {
            render_scale: 75,
            dlss_mode: DlssMode::Quality,
            ..GlobalSettings::default()
        };
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "unknown"),
            Path::new("cache"),
        );
        assert!(!plan.env.contains_key("VICTORY_RENDER_SCALE"));
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("upscaler sets the render size")),
            "{:?}",
            plan.warnings
        );
    }

    #[test]
    fn diagnostics_add_profile_and_ab() {
        let d = DiagnosticsSettings {
            enabled: true,
            profile_at: "150+300".into(),
            profile_frames: 10,
            ab: "30,VICTORY_FAULT_UNLOCKED,VICTORY_GUARD_HOT".into(),
        };
        let settings = GlobalSettings {
            diagnostics: d.clone(),
            ..GlobalSettings::default()
        };
        let mut plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        apply_diagnostics(&mut plan, &d, Path::new("p/timeline.json"));
        let file = Path::new("p/timeline.json").display().to_string();
        assert_eq!(plan.env["VICTORY_TIMELINE"], format!("150+300,10,{file}"));
        assert_eq!(
            plan.env["VICTORY_AB"],
            "30,VICTORY_FAULT_UNLOCKED,VICTORY_GUARD_HOT"
        );
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
    }

    #[test]
    fn diagnostics_refuse_malformed_and_need_enabling() {
        let d = DiagnosticsSettings {
            enabled: true,
            profile_at: "soon".into(),
            profile_frames: 0,
            ab: "1,VICTORY_X".into(),
        };
        let mut plan = build_environment(
            &GlobalSettings::default(),
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        apply_diagnostics(&mut plan, &d, Path::new("t.json"));
        assert!(!plan.env.contains_key("VICTORY_TIMELINE"));
        assert!(!plan.env.contains_key("VICTORY_AB"));
        assert_eq!(plan.warnings.len(), 2);

        let off = DiagnosticsSettings {
            enabled: false,
            ..d
        };
        let mut plan = build_environment(
            &GlobalSettings::default(),
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        apply_diagnostics(&mut plan, &off, Path::new("t.json"));
        assert!(plan.warnings.is_empty());

        let mut settings = GlobalSettings::default();
        settings
            .env_overrides
            .insert("VICTORY_AB".into(), "30,VICTORY_X".into());
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("diagnostics runtime")));
    }

    #[test]
    fn menu_toggle_sets_the_environment_and_a_game_can_override_it() {
        let mut settings = GlobalSettings::default();
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        assert!(!plan.env.contains_key("VICTORY_MENU"));

        settings.menu = true;
        let plan = build_environment(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_MENU"], "1");

        let mut off = game();
        off.menu_override = Some(false);
        let plan = build_environment(
            &settings,
            &off,
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );
        assert!(!plan.env.contains_key("VICTORY_MENU"));
    }

    #[test]
    fn wave7_performance_and_hardware_defaults_and_overrides() {
        use crate::config::ReflexMode;

        let defaults = GlobalSettings::default();
        let plan = build_environment(
            &defaults,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "nvidia"),
            Path::new("cache"),
        );
        assert!(!plan.env.contains_key("VICTORY_PERF_HUD"));
        assert_eq!(plan.env["VICTORY_PSO_BLOBS"], "1");
        assert_eq!(plan.env["VICTORY_DSTORAGE_STORE"], "1");
        assert!(!plan.env.contains_key("VICTORY_REFLEX"));
        assert_eq!(plan.env["VICTORY_SDL_PADS"], "1");

        let enabled = GlobalSettings {
            perf_hud: true,
            pso_blobs: false,
            dstorage_store: false,
            reflex_mode: ReflexMode::Boost,
            sdl_pads: false,
            ..GlobalSettings::default()
        };
        let plan = build_environment(
            &enabled,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "nvidia"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_PERF_HUD"], "1");
        assert!(!plan.env.contains_key("VICTORY_PSO_BLOBS"));
        assert!(!plan.env.contains_key("VICTORY_DSTORAGE_STORE"));
        assert_eq!(plan.env["VICTORY_REFLEX"], "boost");
        assert!(!plan.env.contains_key("VICTORY_SDL_PADS"));

        let mut g = game();
        g.perf_hud_override = Some(false);
        g.pso_blobs_override = Some(true);
        g.dstorage_store_override = Some(true);
        g.reflex_mode_override = Some(ReflexMode::On);
        g.sdl_pads_override = Some(true);
        let plan = build_environment(
            &enabled,
            &g,
            &hardware(ConsoleProfile::SeriesX, "nvidia"),
            Path::new("cache"),
        );
        assert!(!plan.env.contains_key("VICTORY_PERF_HUD"));
        assert_eq!(plan.env["VICTORY_PSO_BLOBS"], "1");
        assert_eq!(plan.env["VICTORY_DSTORAGE_STORE"], "1");
        assert_eq!(plan.env["VICTORY_REFLEX"], "on");
        assert_eq!(plan.env["VICTORY_SDL_PADS"], "1");
    }

    #[test]
    fn resolution_auto_sets_display_mode_for_both_consoles() {
        let settings = GlobalSettings {
            resolution: Resolution::Auto,
            ..GlobalSettings::default()
        };
        for profile in [ConsoleProfile::SeriesS, ConsoleProfile::SeriesX] {
            let plan = build_environment(
                &settings,
                &game(),
                &hardware(profile, "nvidia"),
                Path::new("cache"),
            );
            assert_eq!(plan.env["VICTORY_DISPLAY_MODE"], "auto");
            assert!(!plan.env.contains_key("VICTORY_NATIVE_1440P"));
            assert!(!plan.env.contains_key("VICTORY_RENDER_1080P"));
        }

        let mut g = game();
        g.resolution_override = Some(Resolution::Auto);
        let plan = build_environment(
            &GlobalSettings::default(),
            &g,
            &hardware(ConsoleProfile::SeriesS, "amd"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_DISPLAY_MODE"], "auto");
    }

    #[test]
    fn default_settings_match_monitor_and_use_native_upscaler() {
        let plan = build_environment(
            &GlobalSettings::default(),
            &game(),
            &hardware(ConsoleProfile::SeriesS, "amd"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["VICTORY_DISPLAY_MODE"], "auto");
        assert_eq!(plan.env["VICTORY_UPSCALER"], "fsr");
        assert_eq!(plan.env["VICTORY_UPSCALER_MODE"], "quality");
    }

    #[test]
    fn larp_runtime_gets_larp_switches_and_no_victory_baseline() {
        let dir = std::env::temp_dir().join(format!("vikit-larp-env-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("larp.exe");
        std::fs::write(&binary, b"MZ\x90\x00LARP_UPSCALER").unwrap();

        let settings = GlobalSettings {
            fps_cap: 60,
            upscaler: UpscalerBackend::Fsr,
            dlss_mode: DlssMode::Quality,
            ..GlobalSettings::default()
        };
        let plan = build_environment_for_runtime(
            &settings,
            None,
            Some(&binary),
            &game(),
            &hardware(ConsoleProfile::SeriesS, "nvidia"),
            Path::new("cache"),
        );

        assert!(!plan.env.contains_key("VICTORY_THIN"), "{:?}", plan.env);
        // No Victory-only switch ever leaks into a larp launch: every
        // VICTORY_/VIKIT_ control is dead there.
        assert!(
            plan.env
                .keys()
                .all(|key| !key.starts_with("VICTORY_") && !key.starts_with("VIKIT_")),
            "dead Victory/VIKit switch on the larp path: {:?}",
            plan.env
                .keys()
                .filter(|key| key.starts_with("VICTORY_") || key.starts_with("VIKIT_"))
                .collect::<Vec<_>>()
        );
        assert!(!plan.env.contains_key("LARP_DEFAULTS"));
        assert_eq!(plan.env["LARP_UPSCALER"], "fsr");
        assert_eq!(plan.env["LARP_UPSCALER_SCALE"], "0.6667");
        assert_eq!(plan.env["LARP_FRAME_RATE"], "60");
        assert_eq!(plan.env["LARP_BORDERLESS"], "1");
        assert_eq!(plan.env["LARP_DUALSENSE"], "1");
        assert_eq!(plan.env["LARP_CACHE_DIR"], "cache");
        assert_eq!(plan.env["LARP_GAME_DIR"], game().game_dir.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn larp_scale_maps_dlaa_to_native() {
        let dir = std::env::temp_dir().join(format!("vikit-larp-dlaa-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("larp.exe");
        std::fs::write(&binary, b"MZ\x90\x00LARP_UPSCALER").unwrap();

        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Dlss,
            dlss_mode: DlssMode::Dlaa,
            ..GlobalSettings::default()
        };
        let plan = build_environment_for_runtime(
            &settings,
            None,
            Some(&binary),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "nvidia"),
            Path::new("cache"),
        );
        // With no DLSS model folder on the test machine the runtime falls
        // back to its own upscaler, so the scale is the meaningful check.
        if plan.env["LARP_UPSCALER"] != "off" {
            assert_eq!(plan.env["LARP_UPSCALER_SCALE"], "1.0000");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn larp_binary(dir: &Path) -> PathBuf {
        let binary = dir.join("larp.exe");
        std::fs::write(&binary, b"MZ\x90\x00LARP_UPSCALER").unwrap();
        binary
    }

    #[test]
    fn larp_fsr_with_a_complete_folder_does_not_ask_for_a_download() {
        let dir = std::env::temp_dir().join(format!("vikit-larp-fsr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = larp_binary(&dir);
        let fsr = dir.join("fsr");
        std::fs::create_dir_all(&fsr).unwrap();
        for name in [
            "amd_fidelityfx_loader_dx12.dll",
            "amd_fidelityfx_upscaler_dx12.dll",
            "amd_fidelityfx_framegeneration_dx12.dll",
        ] {
            std::fs::write(fsr.join(name), b"dll").unwrap();
        }
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Fsr,
            fsr_dir: Some(fsr.clone()),
            ..GlobalSettings::default()
        };
        let plan = build_environment_for_runtime(
            &settings,
            None,
            Some(&binary),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "amd"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["LARP_UPSCALER"], "fsr");
        assert_eq!(plan.env["LARP_FSR_PATH"], fsr.to_string_lossy());
        assert!(!plan.needs_fsr_download);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn larp_fsr_and_fsr_frame_generation_without_a_folder_ask_for_a_download() {
        // The managed install may already exist on this machine.
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Fsr,
            fsr_dir: Some(PathBuf::from("Z:/no-such-fsr-folder")),
            ..GlobalSettings::default()
        };
        if resolve_fsr_dir(&settings).is_some() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("vikit-larp-fsr-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = larp_binary(&dir);
        let plan = build_environment_for_runtime(
            &settings,
            None,
            Some(&binary),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "amd"),
            Path::new("cache"),
        );
        assert!(plan.needs_fsr_download);
        assert!(!plan.env.contains_key("LARP_FSR_PATH"));

        let fg = GlobalSettings {
            frame_gen_mode: FrameGenMode::Fsr,
            fsr_dir: Some(PathBuf::from("Z:/no-such-fsr-folder")),
            ..GlobalSettings::default()
        };
        let plan = build_environment_for_runtime(
            &fg,
            None,
            Some(&binary),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "amd"),
            Path::new("cache"),
        );
        assert!(plan.needs_fsr_download);
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "fsr");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn larp_title_pack_uses_the_setting_then_the_game_folder() {
        fn make_pack(dir: &Path) {
            std::fs::create_dir_all(dir.join("shader-replace")).unwrap();
            std::fs::create_dir_all(dir.join("pipeline-recipes")).unwrap();
            for name in [
                "profile.json",
                "shader-rules.json",
                "pipeline-recipes/manifest.json",
                "pipeline-recipes/states.json",
                "pipeline-recipes/pipelines.json",
            ] {
                std::fs::write(dir.join(name), b"{}").unwrap();
            }
            std::fs::write(dir.join("shader-replace/example.compute.dxil"), b"shader").unwrap();
        }

        let dir = std::env::temp_dir().join(format!("vikit-larp-pack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = larp_binary(&dir);
        let pack = dir.join("pack");
        make_pack(&pack);
        let settings = GlobalSettings {
            title_pack_dir: Some(pack.clone()),
            ..GlobalSettings::default()
        };
        let plan = build_environment_for_runtime(
            &settings,
            None,
            Some(&binary),
            &game(),
            &hardware(ConsoleProfile::SeriesX, "amd"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["LARP_TITLE_PACK"], pack.to_string_lossy());

        // A per-game folder beats the global one.
        let other = dir.join("pack-game");
        make_pack(&other);
        let mut game_pack = game();
        game_pack.title_pack_dir_override = Some(other.clone());
        let plan = build_environment_for_runtime(
            &settings,
            None,
            Some(&binary),
            &game_pack,
            &hardware(ConsoleProfile::SeriesX, "amd"),
            Path::new("cache"),
        );
        assert_eq!(plan.env["LARP_TITLE_PACK"], other.to_string_lossy());

        // The game folder fallback, when no setting is present.
        let game_dir = dir.join("game");
        std::fs::create_dir_all(&game_dir).unwrap();
        let beside = game_dir.join("title-pack");
        make_pack(&beside);
        let title = game_dir.join("title.exe");
        std::fs::write(&title, b"MZ").unwrap();
        let title_game = GameEntry::new("Title".into(), title, 1);
        let fallback = GlobalSettings {
            title_pack_dir: None,
            ..GlobalSettings::default()
        };
        if std::env::var_os("LARP_TITLE_PACK").is_none() {
            let plan = build_environment_for_runtime(
                &fallback,
                None,
                Some(&binary),
                &title_game,
                &hardware(ConsoleProfile::SeriesX, "amd"),
                Path::new("cache"),
            );
            assert_eq!(plan.env["LARP_TITLE_PACK"], beside.to_string_lossy());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn larp_plan(
        settings: &GlobalSettings,
        game: &GameEntry,
        hardware: &HardwareInfo,
    ) -> EnvironmentPlan {
        let dir = std::env::temp_dir().join(format!(
            "vikit-larp-env-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("larp.exe");
        std::fs::write(&binary, b"MZ\x90\x00LARP_UPSCALER").unwrap();
        let plan = build_environment_for_runtime(
            settings,
            None,
            Some(&binary),
            game,
            hardware,
            Path::new("cache"),
        );
        let _ = std::fs::remove_dir_all(&dir);
        plan
    }

    fn nvidia() -> HardwareInfo {
        hardware(ConsoleProfile::SeriesX, "nvidia")
    }

    #[test]
    fn larp_display_options_are_wired() {
        let mut settings = GlobalSettings {
            resolution: Resolution::P1080To1440,
            display_refresh: 144,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_DISPLAY_MODE"], "2560x1440");
        assert_eq!(plan.env["LARP_RESOLUTION"], "2560x1440");
        assert_eq!(plan.env["LARP_DISPLAY_REFRESH"], "144");

        settings.display_refresh = 60;
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert!(
            !plan.env.contains_key("LARP_DISPLAY_REFRESH"),
            "60 Hz is the runtime's baseline and is never emitted"
        );

        settings.resolution = Resolution::P1664x936;
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_DISPLAY_MODE"], "1664x936");
    }

    #[test]
    fn larp_picture_options_are_wired() {
        let settings = GlobalSettings {
            texture_detail: crate::config::TextureDetail::OneLevelDown,
            motion_blur: crate::config::MotionBlur::Off,
            disable_vignette: true,
            weather_fix: true,
            borderless: false,
            dualsense: false,
            suppress_sdl_rumble: false,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_TEXTURE_DETAIL"], "1 level down");
        assert_eq!(plan.env["LARP_MOTION_BLUR"], "off");
        assert_eq!(plan.env["LARP_NO_VIGNETTE"], "1");
        assert_eq!(plan.env["LARP_WEATHER_FIX"], "classic");
        assert!(!plan.env.contains_key("LARP_BORDERLESS"));
        assert!(!plan.env.contains_key("LARP_DUALSENSE"));
        assert!(!plan.env.contains_key("LARP_SDL_RUMBLE"));

        let defaults = larp_plan(&GlobalSettings::default(), &game(), &nvidia());
        assert_eq!(defaults.env["LARP_TEXTURE_DETAIL"], "full");
        assert!(!defaults.env.contains_key("LARP_MOTION_BLUR"));
        assert_eq!(defaults.env["LARP_BORDERLESS"], "1");
        assert_eq!(defaults.env["LARP_DUALSENSE"], "1");
        assert_eq!(defaults.env["LARP_SDL_RUMBLE"], "0");
        assert_eq!(defaults.env["LARP_WARM"], "used");
        assert_eq!(defaults.env["LARP_DSTORAGE_CACHE_GB"], "64");
    }

    #[test]
    fn larp_menu_toggle_sets_larp_menu_and_respects_per_game_overrides() {
        let defaults = larp_plan(&GlobalSettings::default(), &game(), &nvidia());
        assert!(!defaults.env.contains_key("LARP_MENU"));

        let settings = GlobalSettings {
            menu: true,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_MENU"], "1");

        let mut off = game();
        off.menu_override = Some(false);
        let plan = larp_plan(&settings, &off, &nvidia());
        assert!(!plan.env.contains_key("LARP_MENU"));

        let mut on = game();
        on.menu_override = Some(true);
        let plan = larp_plan(&GlobalSettings::default(), &on, &nvidia());
        assert_eq!(plan.env["LARP_MENU"], "1");
    }

    #[test]
    fn larp_diagnostics_toggles_wire_dred_debug_layer_and_perf_capture() {
        let defaults = larp_plan(&GlobalSettings::default(), &game(), &nvidia());
        for key in [
            "LARP_D3D12_DRED",
            "LARP_D3D12_DEBUG",
            "LARP_BENCH_CSV",
            "LARP_SUBMIT_SPLIT",
            "LARP_CARD_FRAME_MS",
            "LARP_STALL_STACKS",
            "LARP_FRAME_TIMES",
        ] {
            assert!(!defaults.env.contains_key(key), "{key} set by default");
        }

        let settings = GlobalSettings {
            crash_diagnostics: true,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_D3D12_DRED"], "1");
        assert!(!plan.env.contains_key("LARP_D3D12_DEBUG"));
        assert!(!plan.env.contains_key("LARP_BENCH_CSV"));

        let settings = GlobalSettings {
            debug_layer: true,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_D3D12_DEBUG"], "1");
        assert!(!plan.env.contains_key("LARP_D3D12_DRED"));

        let settings = GlobalSettings {
            perf_capture: true,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        let csv = plan.env["LARP_BENCH_CSV"].clone();
        assert!(
            csv.contains("diagnostics"),
            "capture in the diagnostics folder: {csv}"
        );
        assert!(csv.ends_with(".csv"), "capture is a CSV: {csv}");
        assert_eq!(plan.env["LARP_SUBMIT_SPLIT"], "report");
        assert_eq!(plan.env["LARP_CARD_FRAME_MS"], "report");
        assert_eq!(plan.env["LARP_STALL_STACKS"], "report");
        assert_eq!(plan.env["LARP_FRAME_TIMES"], "1");
        // The name carries the launcher pid: two launches inside one second
        // still name fresh files (the runtime expects one that does not
        // exist yet).
        let again = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_BENCH_CSV"], again.env["LARP_BENCH_CSV"]);
    }

    #[test]
    fn larp_ray_tracing_off_forces_the_shadow_fields_down() {
        let settings = GlobalSettings {
            ray_tracing: crate::config::RayTracingMode::Off,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_RT_DIRECTIONAL_SHADOWS"], "0");
        assert_eq!(plan.env["LARP_RT_LOCAL_SHADOWS"], "0");
        assert_eq!(plan.env["LARP_RT_LOD_SHADOWS"], "off");
        assert_eq!(plan.env["LARP_RT_DYNAMIC_SHADOWS"], "off");

        // Default (`Auto`) and any on mode leaves the console profile's values to stand.
        let plan = larp_plan(&GlobalSettings::default(), &game(), &nvidia());
        assert!(!plan.env.contains_key("LARP_RT_DIRECTIONAL_SHADOWS"));
        let settings = GlobalSettings {
            ray_tracing: crate::config::RayTracingMode::RtTrace,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert!(!plan.env.contains_key("LARP_RT_DIRECTIONAL_SHADOWS"));

        // A game override wins over the global setting.
        let mut on = game();
        on.ray_tracing_override = Some(crate::config::RayTracingMode::RtTrace);
        let plan = larp_plan(
            &GlobalSettings {
                ray_tracing: crate::config::RayTracingMode::Off,
                ..GlobalSettings::default()
            },
            &on,
            &nvidia(),
        );
        assert!(!plan.env.contains_key("LARP_RT_DIRECTIONAL_SHADOWS"));
    }

    #[test]
    fn larp_fast_warm_and_cache_cap_have_per_game_overrides() {
        let settings = GlobalSettings::default();
        let mut g = game();
        g.fast_warm_override = Some(false);
        g.dstorage_cache_gb_override = Some(16);
        let plan = larp_plan(&settings, &g, &nvidia());
        assert!(!plan.env.contains_key("LARP_WARM"));
        assert_eq!(plan.env["LARP_DSTORAGE_CACHE_GB"], "16");
    }

    #[test]
    fn larp_manual_render_scale_wins_over_the_preset_and_snaps_without_one() {
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Fsr,
            dlss_mode: DlssMode::Quality,
            render_scale: 50,
            fsr_dir: Some(PathBuf::from("Z:/no-such-fsr-folder")),
            ..GlobalSettings::default()
        };
        let plan = larp_plan(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "amd"),
        );
        assert_eq!(plan.env["LARP_UPSCALER"], "fsr");
        assert_eq!(plan.env["LARP_UPSCALER_SCALE"], "0.5000");

        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Off,
            render_scale: 67,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_UPSCALER"], "off");
        assert_eq!(plan.env["LARP_SCALING_MODE"], "2/3");
        assert!(!plan.env.contains_key("LARP_UPSCALER_SCALE"));
    }

    #[test]
    fn title_scale_snaps_to_the_nearest_ratio() {
        assert_eq!(title_scale_for_percent(100).0, "1/1");
        assert_eq!(title_scale_for_percent(75).0, "3/4");
        assert_eq!(title_scale_for_percent(67).0, "2/3");
        assert_eq!(title_scale_for_percent(50).0, "1/2");
        assert_eq!(title_scale_for_percent(33).0, "1/2");
    }

    #[test]
    fn larp_dlss_requests_download_when_model_absent_and_wires_path_when_present() {
        let dir = std::env::temp_dir().join(format!("vikit-larp-dlss-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nvngx_dlss.dll"), b"model").unwrap();
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Auto,
            dlss_dir: Some(dir.clone()),
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_UPSCALER"], "dlss");
        assert_eq!(plan.env["LARP_DLSS_PATH"], dir.to_string_lossy());
        assert!(!plan.needs_dlss_download);
        let _ = std::fs::remove_dir_all(&dir);

        let missing = GlobalSettings {
            upscaler: UpscalerBackend::Dlss,
            dlss_dir: Some(PathBuf::from("Z:/no-such-dlss-folder")),
            ..GlobalSettings::default()
        };
        let plan_missing = larp_plan(&missing, &game(), &nvidia());
        assert_eq!(plan_missing.env["LARP_UPSCALER"], "dlss");
        assert!(
            plan_missing.needs_dlss_download || plan_missing.env.contains_key("LARP_DLSS_PATH")
        );

        let auto_amd = larp_plan(
            &GlobalSettings {
                upscaler: UpscalerBackend::Auto,
                ..GlobalSettings::default()
            },
            &game(),
            &hardware(ConsoleProfile::SeriesS, "amd"),
        );
        assert_eq!(auto_amd.env["LARP_UPSCALER"], "fsr");
    }

    #[test]
    fn larp_dlss_preset_and_ultra_performance_and_fsr_fallback() {
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Dlss,
            dlss_mode: DlssMode::UltraPerformance,
            dlss_preset: crate::config::DlssPreset::K,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_UPSCALER"], "dlss");
        assert_eq!(plan.env["LARP_UPSCALER_SCALE"], "0.3333");
        assert_eq!(plan.env["LARP_DLSS_PRESET"], "K");

        let amd = larp_plan(
            &settings,
            &game(),
            &hardware(ConsoleProfile::SeriesX, "amd"),
        );
        assert_eq!(amd.env["LARP_UPSCALER"], "fsr");
        assert!(
            amd.warnings
                .iter()
                .any(|w| w.contains("needs an NVIDIA RTX")),
            "{:?}",
            amd.warnings
        );
    }

    #[test]
    fn larp_dlss_frame_generation_warns_and_falls_back_on_a_30_series_card() {
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Dlss,
            dlss_mode: DlssMode::Quality,
            frame_gen_mode: FrameGenMode::Dlss,
            frame_gen_multiplier: 4,
            ..GlobalSettings::default()
        };
        let rtx3060 = HardwareInfo {
            gpu_names: vec!["NVIDIA GeForce RTX 3060".into()],
            ..hardware(ConsoleProfile::SeriesS, "nvidia")
        };
        let plan = larp_plan(&settings, &game(), &rtx3060);
        assert_eq!(plan.env["LARP_FRAME_GENERATION"], "2x");
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "fsr");
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("RTX 40-series") && w.contains("FSR 3.1 Frame Generation")),
            "{:?}",
            plan.warnings
        );

        let rtx4070 = HardwareInfo {
            gpu_names: vec!["NVIDIA GeForce RTX 4070".into()],
            ..hardware(ConsoleProfile::SeriesX, "nvidia")
        };
        // On RTX 40+, missing nvngx_dlssg.dll triggers an automatic download
        // of NVIDIA Streamline before launch rather than silently dropping DLSS FG.
        let empty =
            std::env::temp_dir().join(format!("vikit-larp-no-model-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        let no_model_settings = GlobalSettings {
            dlss_dir: Some(empty.clone()),
            ..settings.clone()
        };
        let no_model = larp_plan(&no_model_settings, &game(), &rtx4070);
        let _ = std::fs::remove_dir_all(&empty);
        assert_eq!(no_model.env["LARP_FRAME_GENERATION"], "4x");
        assert_eq!(no_model.env["LARP_FRAME_GENERATOR"], "dlss");
        assert!(no_model.needs_dlss_download || no_model.env.contains_key("LARP_DLSS_PATH"));

        let dir = std::env::temp_dir().join(format!("vikit-larp-dlssg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nvngx_dlss.dll"), b"model").unwrap();
        std::fs::write(dir.join("nvngx_dlssg.dll"), b"model").unwrap();
        let with_model = GlobalSettings {
            dlss_dir: Some(dir.clone()),
            ..settings.clone()
        };
        let plan = larp_plan(&with_model, &game(), &rtx4070);
        assert_eq!(plan.env["LARP_FRAME_GENERATION"], "4x");
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "dlss");
        assert_eq!(plan.env["LARP_DLSS_PATH"], dir.to_string_lossy());
        assert!(!plan.needs_dlss_download);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn larp_sm86_frame_generation_is_wired_only_when_all_requirements_pass() {
        let settings = GlobalSettings {
            frame_gen_mode: FrameGenMode::DlssSm86,
            frame_gen_multiplier: 4,
            ..GlobalSettings::default()
        };
        let rtx3060 = HardwareInfo {
            gpu_names: vec!["NVIDIA GeForce RTX 3060".into()],
            driver_version: Some("32.0.16.3505".into()),
            hags_enabled: true,
            ..hardware(ConsoleProfile::SeriesS, "nvidia")
        };
        let plan = larp_plan(&settings, &game(), &rtx3060);
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "dlss");
        assert_eq!(plan.env["LARP_FRAME_GENERATION"], "4x");
        assert!(plan.needs_dlssg_sm86_download || plan.env.contains_key("LARP_DLSSG_SM86"));
        assert_eq!(plan.dlssg_sm86_ini.as_ref().map(|(_, n)| *n), Some(3));

        let old_driver = HardwareInfo {
            driver_version: Some("31.0.15.3699".into()),
            ..rtx3060.clone()
        };
        let plan = larp_plan(&settings, &game(), &old_driver);
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "fsr");
        assert_eq!(plan.env["LARP_FRAME_GENERATION"], "2x");
        assert!(plan.warnings.iter().any(|w| w.contains("580")), "{:?}", plan.warnings);

        let no_hags = HardwareInfo { hags_enabled: false, ..rtx3060 };
        let plan = larp_plan(&settings, &game(), &no_hags);
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "fsr");
        assert!(plan.warnings.iter().any(|w| w.contains("HAGS")), "{:?}", plan.warnings);
    }

    #[test]
    fn larp_dlss_upscaling_with_fsr_frame_gen_wires_both_paths() {
        let dir = std::env::temp_dir().join(format!("vikit-larp-combo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dlss = dir.join("dlss");
        let fsr = dir.join("fsr");
        std::fs::create_dir_all(&dlss).unwrap();
        std::fs::create_dir_all(&fsr).unwrap();
        std::fs::write(dlss.join("nvngx_dlss.dll"), b"dll").unwrap();
        for name in [
            "amd_fidelityfx_loader_dx12.dll",
            "amd_fidelityfx_upscaler_dx12.dll",
            "amd_fidelityfx_framegeneration_dx12.dll",
        ] {
            std::fs::write(fsr.join(name), b"dll").unwrap();
        }
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Dlss,
            dlss_mode: DlssMode::Quality,
            frame_gen_mode: FrameGenMode::Fsr,
            dlss_dir: Some(dlss.clone()),
            fsr_dir: Some(fsr.clone()),
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_UPSCALER"], "dlss");
        assert_eq!(plan.env["LARP_DLSS_PATH"], dlss.to_string_lossy());
        assert_eq!(plan.env["LARP_FRAME_GENERATION"], "2x");
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "fsr");
        assert_eq!(plan.env["LARP_FSR_PATH"], fsr.to_string_lossy());
        assert!(!plan.needs_dlss_download);
        assert!(!plan.needs_fsr_download);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn larp_fsr_frame_generation_is_one_picture_only() {
        let settings = GlobalSettings {
            upscaler: UpscalerBackend::Dlss,
            dlss_mode: DlssMode::Quality,
            frame_gen_mode: FrameGenMode::Fsr,
            frame_gen_multiplier: 3,
            ..GlobalSettings::default()
        };
        let plan = larp_plan(&settings, &game(), &nvidia());
        assert_eq!(plan.env["LARP_FRAME_GENERATION"], "2x");
        assert_eq!(plan.env["LARP_FRAME_GENERATOR"], "fsr");
        assert!(
            plan.warnings
                .iter()
                .any(|w| w.contains("inserts one picture")),
            "{:?}",
            plan.warnings
        );
        assert!(plan.needs_fsr_download || plan.env.contains_key("LARP_FSR_PATH"));
    }

    #[test]
    fn larp_sharpening_applies_to_both_upscalers() {
        for upscaler in [UpscalerBackend::Dlss, UpscalerBackend::Fsr] {
            let settings = GlobalSettings {
                upscaler,
                dlss_mode: DlssMode::Quality,
                fsr_sharpness: 40,
                ..GlobalSettings::default()
            };
            let vendor = if upscaler == UpscalerBackend::Dlss {
                "nvidia"
            } else {
                "amd"
            };
            let plan = larp_plan(
                &settings,
                &game(),
                &hardware(ConsoleProfile::SeriesX, vendor),
            );
            assert_eq!(plan.env["LARP_SHARPENING"], "0.40");
        }
    }

    #[test]
    fn larp_save_dir_override_and_card_budget_are_effective() {
        let settings = GlobalSettings {
            save_data_dir: Some(PathBuf::from("S:/saves")),
            ..GlobalSettings::default()
        };
        let mut g = game();
        g.card_budget_mb_override = Some(6144);
        let plan = larp_plan(&settings, &g, &nvidia());
        assert_eq!(plan.env["LARP_DATA_DIR"], "S:/saves");
        assert_eq!(effective_card_budget(&g, &settings, &nvidia()), 6144);

        let mut g = game();
        let hw = HardwareInfo {
            vram_bytes: 8u64 << 30,
            ..hardware(ConsoleProfile::SeriesS, "nvidia")
        };
        // 8 GiB - 2 GiB = 6144 MB.
        assert_eq!(
            effective_card_budget(&g, &GlobalSettings::default(), &hw),
            6144
        );
        g.card_budget_mb_override = Some(4096);
        assert_eq!(effective_card_budget(&g, &settings, &hw), 4096);
    }

    #[test]
    fn saves_stay_with_the_game_across_runtime_switches() {
        let settings = GlobalSettings::default();
        let g = game();
        let builtin = effective_save_data_dir(&settings, None, &g);
        let custom = RuntimeProfile {
            id: "custom-fork".into(),
            name: "Fork".into(),
            path: PathBuf::from("fork.exe"),
            ..RuntimeProfile::default()
        };
        let switched = effective_save_data_dir(&settings, Some(&custom), &g);
        assert_eq!(builtin, switched);
        assert!(builtin.ends_with(&g.id));
    }

    #[test]
    fn larp_per_game_overrides_beat_globals() {
        let settings = GlobalSettings {
            display_refresh: 240,
            texture_detail: crate::config::TextureDetail::TwoLevelsDown,
            motion_blur: crate::config::MotionBlur::On,
            ..GlobalSettings::default()
        };
        let mut g = game();
        g.display_refresh_override = Some(120);
        g.texture_detail_override = Some(crate::config::TextureDetail::Full);
        g.motion_blur_override = Some(crate::config::MotionBlur::Off);
        g.dualsense_override = Some(false);
        let plan = larp_plan(&settings, &g, &nvidia());
        assert_eq!(plan.env["LARP_DISPLAY_REFRESH"], "120");
        assert_eq!(plan.env["LARP_TEXTURE_DETAIL"], "full");
        assert_eq!(plan.env["LARP_MOTION_BLUR"], "off");
        assert!(!plan.env.contains_key("LARP_DUALSENSE"));
    }

    #[test]
    fn title_pack_key_is_the_blake3_of_the_title_exe() {
        let dir = std::env::temp_dir().join(format!("vikit-larp-pack-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("title.exe");
        std::fs::write(&exe, b"MZ title bytes").unwrap();
        assert_eq!(
            title_pack_key(&exe).unwrap(),
            blake3::hash(b"MZ title bytes").to_hex().to_string()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
