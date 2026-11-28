use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::{
    ConsoleProfile, DiagnosticsSettings, DlssMode, GameEntry, GlobalSettings, ProfileChoice,
    RayTracingMode, Resolution,
};
use crate::hardware::HardwareInfo;

#[derive(Clone, Debug)]
pub struct EnvironmentPlan {
    pub env: BTreeMap<String, String>,
    pub console: ConsoleProfile,
    pub warnings: Vec<String>,
}

/// Defaults: the switch set the reference test runs use (RT off). Advanced
/// users can override any of these per game or globally; the two path
/// variables are reapplied last. Pipelines from pieces, constant porting,
/// T1 placement and release-on-unmap are left to overrides: the reference
/// runs do not use them.
const BASELINE: &[(&str, &str)] = &[
    ("VICTORY_THIN", "1"),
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
    ("VICTORY_AMBIENT_SPECULAR", "1"),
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

pub fn build_environment(
    settings: &GlobalSettings,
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
    if console == ConsoleProfile::SeriesX {
        match resolution {
            Resolution::P1080To1440 => {
                env.insert("VICTORY_RENDER_1080P".into(), "1".into());
            }
            Resolution::P1440 => {
                env.insert("VICTORY_NATIVE_1440P".into(), "1".into());
            }
            Resolution::P1080 | Resolution::Uhd4K => {}
        }
    }

    let fps_cap = game.fps_cap_override.unwrap_or(settings.fps_cap);
    if fps_cap > 0 {
        let interval = (1_000_000.0 / fps_cap as f64).round() as u64;
        env.insert("VICTORY_FRAME_INTERVAL_US".into(), interval.to_string());
    }

    match game.ray_tracing_override.unwrap_or(settings.ray_tracing) {
        RayTracingMode::Off => {}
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
    let frame_gen = game.frame_gen_override.unwrap_or(settings.frame_gen);
    if dlss_mode != DlssMode::Off {
        match streamline_dir(settings) {
            Some(dir) if dir.join("sl.interposer.dll").is_file() => {
                env.insert("VICTORY_DLSS".into(), "1".into());
                if let Some(mode) = dlss_mode.as_env() {
                    env.insert("VICTORY_DLSS_MODE".into(), mode.into());
                }
                env.insert(
                    "VICTORY_STREAMLINE_DIR".into(),
                    dir.to_string_lossy().to_string(),
                );
                if frame_gen {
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
        }
    } else if frame_gen {
        warnings.push("frame generation requires a DLSS mode and is disabled".into());
    }

    for (key, value) in &settings.env_overrides {
        env.insert(key.clone(), value.clone());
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

fn streamline_dir(settings: &GlobalSettings) -> Option<PathBuf> {
    settings
        .dlss_dir
        .clone()
        .filter(|p| !p.as_os_str().is_empty())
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
}
