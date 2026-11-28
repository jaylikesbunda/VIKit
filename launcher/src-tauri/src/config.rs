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
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "1080p-1440p")]
    P1080To1440,
    #[serde(rename = "1440p")]
    #[default]
    P1440,
    #[serde(rename = "4k")]
    Uhd4K,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[derive(Default)]
pub enum RayTracingMode {
    #[default]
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
}

impl DlssMode {
    pub fn as_env(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Dlaa => Some("dlaa"),
            Self::Quality => Some("quality"),
            Self::Balanced => Some("balanced"),
            Self::Performance => Some("performance"),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalSettings {
    #[serde(default)]
    pub victory_path: Option<PathBuf>,
    #[serde(default)]
    pub cache_dir: Option<PathBuf>,
    #[serde(default)]
    pub profile: ProfileChoice,
    #[serde(default)]
    pub resolution: Resolution,
    #[serde(default)]
    pub fps_cap: u32,
    #[serde(default)]
    pub ray_tracing: RayTracingMode,
    #[serde(default)]
    pub dlss_dir: Option<PathBuf>,
    #[serde(default)]
    pub dlss_mode: DlssMode,
    #[serde(default)]
    pub frame_gen: bool,
    #[serde(default)]
    pub prepare_jobs: Option<usize>,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default)]
    pub steamgriddb_key: Option<String>,
    #[serde(default = "default_true")]
    pub auto_fetch_metadata: bool,
    #[serde(default)]
    pub diagnostics: DiagnosticsSettings,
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

impl Default for GlobalSettings {
    fn default() -> Self {
        Self {
            victory_path: None,
            cache_dir: None,
            profile: ProfileChoice::Auto,
            resolution: Resolution::P1440,
            fps_cap: 0,
            ray_tracing: RayTracingMode::Off,
            dlss_dir: None,
            dlss_mode: DlssMode::Off,
            frame_gen: false,
            prepare_jobs: None,
            env_overrides: BTreeMap::new(),
            steamgriddb_key: None,
            auto_fetch_metadata: true,
            diagnostics: DiagnosticsSettings::default(),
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
    #[serde(default)]
    pub profile_override: Option<ConsoleProfile>,
    #[serde(default)]
    pub resolution_override: Option<Resolution>,
    #[serde(default)]
    pub fps_cap_override: Option<u32>,
    #[serde(default)]
    pub ray_tracing_override: Option<RayTracingMode>,
    #[serde(default)]
    pub dlss_mode_override: Option<DlssMode>,
    #[serde(default)]
    pub frame_gen_override: Option<bool>,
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
            profile_override: None,
            resolution_override: None,
            fps_cap_override: None,
            ray_tracing_override: None,
            dlss_mode_override: None,
            frame_gen_override: None,
            env_overrides: BTreeMap::new(),
        }
    }

    /// Forgets what was prepared with another runtime than `runtime`
    /// (translated shaders are keyed by the translator, so a new runtime finds
    /// none of them). Whether anything was forgotten.
    pub fn forget_stale_preparation(&mut self, runtime: &str) -> bool {
        if self.prepared_shaders_at.is_none()
            && self.prepared_warm_used_at.is_none()
            && self.prepared_warm_full_at.is_none()
        {
            return false;
        }
        if self.prepared_runtime.as_deref() == Some(runtime) {
            return false;
        }
        self.prepared_shaders_at = None;
        self.prepared_warm_used_at = None;
        self.prepared_warm_full_at = None;
        self.prepared_runtime = None;
        true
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
            && (key.starts_with("VICTORY_") || key.starts_with("VIKIT_"))
            && key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if !valid_key {
            return Err(format!(
                "environment override '{key}' is invalid; use uppercase VICTORY_* or VIKIT_* names"
            ));
        }
        if value.contains('\n') || value.contains('\r') {
            return Err(format!("environment override '{key}' contains a newline"));
        }
    }
    Ok(())
}

pub fn validate_settings(settings: &GlobalSettings) -> Result<(), String> {
    validate_env_overrides(&settings.env_overrides)?;
    if settings.fps_cap > 1000 {
        return Err("FPS cap must be between 0 (uncapped) and 1000".into());
    }
    if settings.prepare_jobs.is_some_and(|n| n == 0 || n > 128) {
        return Err("prepare jobs must be between 1 and 128".into());
    }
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

pub fn effective_cache_dir(settings: &GlobalSettings) -> PathBuf {
    settings.cache_dir.clone().unwrap_or_else(default_cache_dir)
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
}
