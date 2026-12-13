#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod catalog;
mod checkpoint;
mod config;
mod dlssg_sm86_setup;
mod dump;
mod env;
mod ffx_setup;
mod hardware;
mod job_object;
mod jobs;
mod metadata;
mod mods;
mod runtime;
mod saves;
mod sha256;
mod streamline_setup;
mod util;

use std::path::PathBuf;

use catalog::{CatalogFetchResult, CatalogMod};
use config::{ConfigStore, GameEntry, GlobalSettings, LauncherConfig, ModFeed, RuntimeProfile};
use jobs::JobSnapshot;
use mods::{GameModsSnapshot, ModPreflight, ModPreflightAction, UltrawideOptions};
use runtime::{CacheStats, RuntimeStatusEntry, ScanCandidate, VictoryStatus};
use tauri::{Emitter, Manager, State};
use util::{normalize_path_input, now_ts, title_from_executable};

struct AppState {
    config: ConfigStore,
    jobs: jobs::ProcessManager,
}

#[tauri::command]
async fn get_config(state: State<'_, AppState>) -> Result<LauncherConfig, String> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let config = store.get();
        let needs_sync = config.games.iter().any(|g| {
            runtime::resolve_runtime_for_game(&config.settings, Some(g))
                .and_then(|(p, _)| runtime::runtime_id(&p))
                .is_some_and(|rt| g.clone().forget_stale_preparation(&rt))
        });
        let generation = hardware::detect_hardware().rtx_generation();
        let needs_mode_migration =
            config::migrated_frame_gen_mode(config.settings.frame_gen_mode, generation)
                != config.settings.frame_gen_mode
                || config.games.iter().any(|g| {
                    g.frame_gen_mode_override.is_some_and(|mode| {
                        config::migrated_frame_gen_mode(mode, generation) != mode
                    })
                });
        if needs_sync || needs_mode_migration {
            if let Ok(updated) = store.mutate(|c| {
                let settings = c.settings.clone();
                for game in &mut c.games {
                    if let Some(rt) = runtime::resolve_runtime_for_game(&settings, Some(game))
                        .and_then(|(p, _)| runtime::runtime_id(&p))
                    {
                        game.forget_stale_preparation(&rt);
                    }
                }
                c.settings.frame_gen_mode =
                    config::migrated_frame_gen_mode(c.settings.frame_gen_mode, generation);
                for game in &mut c.games {
                    game.frame_gen_mode_override = game
                        .frame_gen_mode_override
                        .map(|mode| config::migrated_frame_gen_mode(mode, generation));
                }
                c.clone()
            }) {
                return updated;
            }
        }
        config
    })
    .await
    .map_err(|e| format!("config task failed: {e}"))
}

#[tauri::command]
fn update_settings(
    state: State<'_, AppState>,
    settings: GlobalSettings,
) -> Result<LauncherConfig, String> {
    state.config.replace_settings(settings)
}

#[tauri::command]
fn upsert_game(state: State<'_, AppState>, game: GameEntry) -> Result<LauncherConfig, String> {
    state.config.upsert_game(game)
}

#[tauri::command]
fn add_game(
    state: State<'_, AppState>,
    exe_path: String,
    title: Option<String>,
) -> Result<LauncherConfig, String> {
    let exe_path = normalize_path_input(&exe_path);
    if !exe_path.is_file() {
        return Err(format!("executable does not exist: {}", exe_path.display()));
    }
    if exe_path
        .extension()
        .and_then(|e| e.to_str())
        .is_none_or(|e| !e.eq_ignore_ascii_case("exe"))
    {
        return Err("choose a Windows executable (.exe)".into());
    }
    let config = state.config.get();
    if config.games.iter().any(|game| game.exe_path == exe_path) {
        return Err("this executable is already in the library".into());
    }
    let dump_meta = dump::read_dump_metadata(&exe_path);
    let title = title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| dump_meta.title.clone())
        .unwrap_or_else(|| title_from_executable(&exe_path));
    let mut game = GameEntry::new(title, exe_path, now_ts());
    if let Ok(dir) = config_dir(&state) {
        if let Some(cover) = &dump_meta.cover_source {
            if let Ok(copied) = runtime::copy_artwork(&dir, &game.id, "cover", cover) {
                game.cover_path = Some(copied);
            }
        }
        if let Some(hero) = &dump_meta.hero_source {
            if let Ok(copied) = runtime::copy_artwork(&dir, &game.id, "hero", hero) {
                game.hero_path = Some(copied);
            }
        }
    }
    if dump_meta.publisher.is_some() || dump_meta.description.is_some() {
        game.metadata = Some(metadata::GameMetadata {
            description: dump_meta.description,
            publishers: dump_meta.publisher.into_iter().collect(),
            ..metadata::GameMetadata::default()
        });
    }
    // Selecting a dump resolves, extracts and hash-verifies the matching
    // bundled Title Pack immediately. An explicit external override remains
    // possible and is validated by the same preflight.
    if let Ok(sha) = sha256::sha256_file(&game.exe_path) {
        if let Ok(pack) = runtime::ensure_embedded_title_pack(&sha) {
            game.title_pack_dir_override = Some(pack);
        }
    }
    state.config.upsert_game(game)
}

#[tauri::command]
fn remove_game(state: State<'_, AppState>, game_id: String) -> Result<LauncherConfig, String> {
    if state
        .jobs
        .list()
        .iter()
        .any(|job| job.game_id == game_id && job.status.active())
    {
        return Err("cancel the active job for this game before removing it".into());
    }
    state.config.remove_game(&game_id)
}

#[tauri::command]
async fn scan_folder(path: String) -> Result<Vec<ScanCandidate>, String> {
    let path = normalize_path_input(&path);
    tauri::async_runtime::spawn_blocking(move || runtime::scan_folder_for_executables(&path))
        .await
        .map_err(|e| format!("scan task failed: {e}"))?
}

#[tauri::command]
fn set_artwork(
    state: State<'_, AppState>,
    game_id: String,
    kind: String,
    source_path: String,
) -> Result<LauncherConfig, String> {
    if !matches!(kind.as_str(), "cover" | "hero" | "logo") {
        return Err("artwork kind must be cover, hero or logo".into());
    }
    let source = normalize_path_input(&source_path);
    if !source.is_file() {
        return Err(format!("image does not exist: {}", source.display()));
    }
    let config_dir = state
        .config
        .path()
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| "could not resolve launcher config directory".to_string())?;
    let copied = runtime::copy_artwork(&config_dir, &game_id, &kind, &source)?;
    state
        .config
        .update_game_fields(&game_id, |game| set_art_path(game, &kind, copied))?;
    Ok(state.config.get())
}

fn config_dir(state: &AppState) -> Result<PathBuf, String> {
    state
        .config
        .path()
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| "could not resolve launcher config directory".to_string())
}

fn find_game(state: &AppState, game_id: &str) -> Result<GameEntry, String> {
    state
        .config
        .get()
        .games
        .into_iter()
        .find(|g| g.id == game_id)
        .ok_or_else(|| "game not found".to_string())
}

fn set_art_path(game: &mut GameEntry, kind: &str, path: PathBuf) {
    match kind {
        "cover" => game.cover_path = Some(path),
        "hero" => game.hero_path = Some(path),
        _ => game.logo_path = Some(path),
    }
}

#[tauri::command]
async fn search_metadata(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<metadata::MetadataMatch>, String> {
    let key = state.config.get().settings.steamgriddb_key;
    tauri::async_runtime::spawn_blocking(move || metadata::search_all(&query, key.as_deref()))
        .await
        .map_err(|e| format!("search task failed: {e}"))?
}

/// Fetches store/SteamGridDB details for `app_id` (or the best title match when omitted) and,
/// when `with_artwork` is set, downloads cover/hero/logo for any slot still empty
/// (or every slot when `replace_artwork` is set).
#[tauri::command]
async fn apply_metadata(
    state: State<'_, AppState>,
    game_id: String,
    app_id: Option<u64>,
    with_artwork: bool,
    replace_artwork: bool,
    source: Option<String>,
) -> Result<LauncherConfig, String> {
    let game = find_game(&state, &game_id)?;
    let dir = config_dir(&state)?;
    let sgdb_key = state.config.get().settings.steamgriddb_key;
    let title = game.title.clone();
    let id = game_id.clone();
    let (meta, art) = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
        let (picked_id, picked_source) = match app_id {
            Some(id) => (id, source.unwrap_or_else(|| "Steam".into())),
            None => {
                let matches = metadata::search_all(&title, sgdb_key.as_deref())?;
                metadata::best_auto_match(&title, &matches)
                    .map(|m| (m.app_id, m.source.clone()))
                    .ok_or_else(|| format!("no exact store match for \"{title}\""))?
            }
        };
        let is_sgdb = picked_source.eq_ignore_ascii_case("SteamGridDB");
        let meta = if is_sgdb {
            let key = sgdb_key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
                .ok_or_else(|| "SteamGridDB API key is not configured in Settings".to_string())?;
            metadata::fetch_sgdb_details(key, picked_id, now_ts())?
        } else {
            metadata::fetch_steam_details(picked_id, now_ts())?
        };
        let mut art = Vec::new();
        if with_artwork {
            for (kind, existing) in [
                ("cover", &game.cover_path),
                ("hero", &game.hero_path),
                ("logo", &game.logo_path),
            ] {
                if existing.is_some() && !replace_artwork {
                    continue;
                }
                let urls = if is_sgdb {
                    sgdb_key
                        .as_deref()
                        .map(|k| metadata::sgdb_art_urls(k, picked_id, kind))
                        .unwrap_or_default()
                } else {
                    metadata::steam_art_urls(picked_id, kind)
                };
                for url in urls {
                    if let Ok(path) = metadata::download_artwork(&dir, &id, kind, &url, now_ts()) {
                        art.push((kind, path));
                        break;
                    }
                }
            }
        }
        Ok((meta, art))
    })
    .await
    .map_err(|e| format!("metadata task failed: {e}"))??;
    state.config.update_game_fields(&game_id, |g| {
        let mut merged = meta;
        if let Some(existing) = &g.metadata {
            if merged.description.is_none() {
                merged.description = existing.description.clone();
            }
            if merged.developers.is_empty() {
                merged.developers = existing.developers.clone();
            }
            if merged.publishers.is_empty() {
                merged.publishers = existing.publishers.clone();
            }
            if merged.release_date.is_none() {
                merged.release_date = existing.release_date.clone();
            }
            if merged.genres.is_empty() {
                merged.genres = existing.genres.clone();
            }
            if merged.website.is_none() {
                merged.website = existing.website.clone();
            }
        }
        g.metadata = Some(merged);
        for (kind, path) in art {
            set_art_path(g, kind, path);
        }
    })?;
    Ok(state.config.get())
}

#[tauri::command]
async fn artwork_options(
    state: State<'_, AppState>,
    game_id: String,
    kind: String,
) -> Result<Vec<metadata::ArtworkOption>, String> {
    let game = find_game(&state, &game_id)?;
    let key = state.config.get().settings.steamgriddb_key;
    let app_id = game.metadata.as_ref().and_then(|m| m.steam_app_id);
    let sgdb_id = game.metadata.as_ref().and_then(|m| m.sgdb_game_id);
    tauri::async_runtime::spawn_blocking(move || {
        metadata::artwork_options(&kind, &game.title, app_id, sgdb_id, key.as_deref())
    })
    .await
    .map_err(|e| format!("artwork task failed: {e}"))?
}

#[tauri::command]
async fn apply_remote_artwork(
    state: State<'_, AppState>,
    game_id: String,
    kind: String,
    url: String,
) -> Result<LauncherConfig, String> {
    if !matches!(kind.as_str(), "cover" | "hero" | "logo") {
        return Err("artwork kind must be cover, hero or logo".into());
    }
    find_game(&state, &game_id)?;
    let dir = config_dir(&state)?;
    let (id, k) = (game_id.clone(), kind.clone());
    let path = tauri::async_runtime::spawn_blocking(move || {
        metadata::download_artwork(&dir, &id, &k, &url, now_ts())
    })
    .await
    .map_err(|e| format!("download task failed: {e}"))??;
    state
        .config
        .update_game_fields(&game_id, |g| set_art_path(g, &kind, path))?;
    Ok(state.config.get())
}

#[tauri::command]
async fn read_image(path: String) -> Result<String, String> {
    let path = normalize_path_input(&path);
    tauri::async_runtime::spawn_blocking(move || runtime::read_image_data_url(&path))
        .await
        .map_err(|e| format!("image read failed: {e}"))?
}

/// What the game page shows about the preparation of a game's shaders.
#[tauri::command]
async fn prepare_status(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<checkpoint::PrepareStatus, String> {
    let config = state.config.get();
    let game = config
        .games
        .iter()
        .find(|g| g.id == game_id)
        .cloned()
        .ok_or_else(|| "game not found".to_string())?;
    tauri::async_runtime::spawn_blocking(move || checkpoint::status(&config.settings, &game))
        .await
        .map_err(|e| format!("status task failed: {e}"))
}

#[tauri::command]
async fn prepare_game(
    state: State<'_, AppState>,
    game_id: String,
    full: Option<bool>,
) -> Result<Vec<JobSnapshot>, String> {
    let jobs = state.jobs.clone();
    let full = full.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || jobs.enqueue_prepare(&game_id, full))
        .await
        .map_err(|e| format!("prepare task failed: {e}"))?
}

#[tauri::command]
async fn play_game(
    state: State<'_, AppState>,
    game_id: String,
    no_mods: Option<bool>,
) -> Result<JobSnapshot, String> {
    let jobs = state.jobs.clone();
    let no_mods = no_mods.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || jobs.enqueue_play(&game_id, no_mods))
        .await
        .map_err(|e| format!("launch task failed: {e}"))?
}

#[tauri::command]
async fn pause_job(state: State<'_, AppState>, job_id: String) -> Result<JobSnapshot, String> {
    let jobs = state.jobs.clone();
    tauri::async_runtime::spawn_blocking(move || jobs.pause_job(&job_id))
        .await
        .map_err(|e| format!("pause task failed: {e}"))?
}

#[tauri::command]
async fn resume_job(state: State<'_, AppState>, job_id: String) -> Result<JobSnapshot, String> {
    let jobs = state.jobs.clone();
    tauri::async_runtime::spawn_blocking(move || jobs.resume_job(&job_id))
        .await
        .map_err(|e| format!("resume task failed: {e}"))?
}

#[tauri::command]
async fn cancel_job(state: State<'_, AppState>, job_id: String) -> Result<JobSnapshot, String> {
    let jobs = state.jobs.clone();
    tauri::async_runtime::spawn_blocking(move || jobs.cancel_job(&job_id))
        .await
        .map_err(|e| format!("cancel task failed: {e}"))?
}

#[tauri::command]
fn list_jobs(state: State<'_, AppState>) -> Vec<JobSnapshot> {
    state.jobs.list()
}

#[tauri::command]
async fn get_cache_stats(state: State<'_, AppState>) -> Result<CacheStats, String> {
    let settings = state.config.get().settings;
    tauri::async_runtime::spawn_blocking(move || runtime::cache_stats(&settings))
        .await
        .map_err(|e| format!("cache statistics task failed: {e}"))
}

#[tauri::command]
async fn get_hardware_info() -> Result<hardware::HardwareInfo, String> {
    tauri::async_runtime::spawn_blocking(hardware::detect_hardware)
        .await
        .map_err(|e| format!("hardware detection failed: {e}"))
}

#[tauri::command]
async fn get_victory_status(state: State<'_, AppState>) -> Result<VictoryStatus, String> {
    let settings = state.config.get().settings;
    tauri::async_runtime::spawn_blocking(move || runtime::victory_validation(&settings))
        .await
        .map_err(|e| format!("runtime status check failed: {e}"))
}

#[tauri::command]
async fn list_runtimes(state: State<'_, AppState>) -> Result<Vec<RuntimeStatusEntry>, String> {
    let settings = state.config.get().settings;
    tauri::async_runtime::spawn_blocking(move || runtime::list_runtime_statuses(&settings))
        .await
        .map_err(|e| format!("runtime scan task failed: {e}"))
}

#[tauri::command]
fn upsert_runtime(
    state: State<'_, AppState>,
    mut runtime: RuntimeProfile,
) -> Result<LauncherConfig, String> {
    runtime.path = normalize_path_input(&runtime.path.to_string_lossy());
    if let Some(ref cache) = runtime.cache_dir {
        let trimmed = cache.to_string_lossy().trim().to_string();
        runtime.cache_dir = if trimmed.is_empty() {
            None
        } else {
            Some(normalize_path_input(&trimmed))
        };
    }
    if runtime.id.trim().is_empty() {
        runtime.id = uuid::Uuid::new_v4().to_string();
    }
    if runtime.added_at == 0 {
        runtime.added_at = now_ts();
    }
    state.config.upsert_runtime(runtime)
}

#[tauri::command]
fn remove_runtime(
    state: State<'_, AppState>,
    runtime_id: String,
) -> Result<LauncherConfig, String> {
    state.config.remove_runtime(&runtime_id)
}

#[tauri::command]
fn set_active_runtime(
    state: State<'_, AppState>,
    runtime_id: Option<String>,
) -> Result<LauncherConfig, String> {
    state.config.set_active_runtime(runtime_id)
}

#[tauri::command]
async fn get_game_mods(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || mods::inspect_game_mods(&dir, &settings, &game))
        .await
        .map_err(|e| format!("mod scan failed: {e}"))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct UpscalerStatus {
    fsr_ready: bool,
    fsr_dir: Option<PathBuf>,
    dlss_ready: bool,
    dlss_dir: Option<PathBuf>,
    is_nvidia: bool,
}

#[tauri::command]
async fn get_upscaler_status(state: State<'_, AppState>) -> Result<UpscalerStatus, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    tauri::async_runtime::spawn_blocking(move || {
        let hw = hardware::detect_hardware();
        let fsr_dir = env::resolve_fsr_dir_in(&settings, &dir);
        let dlss_dir = env::resolve_dlss_model_dir_in(&settings, &dir)
            .or_else(|| env::resolve_streamline_dir(&settings, &dir));
        UpscalerStatus {
            fsr_ready: fsr_dir.is_some(),
            fsr_dir,
            dlss_ready: dlss_dir.is_some(),
            dlss_dir,
            is_nvidia: hw.is_nvidia(),
        }
    })
    .await
    .map_err(|e| format!("upscaler status check failed: {e}"))
}

#[tauri::command]
async fn install_nvidia_streamline(state: State<'_, AppState>) -> Result<PathBuf, String> {
    let dir = config_dir(&state)?;
    let installed = tauri::async_runtime::spawn_blocking(move || streamline_setup::install(&dir))
        .await
        .map_err(|e| format!("Streamline install failed: {e}"))??;
    let saved = installed.clone();
    let _ = state.config.mutate(|cfg| {
        cfg.settings.dlss_dir = Some(saved);
    });
    Ok(installed)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DlssgSm86Status {
    available: bool,
    reason: Option<String>,
    installed_dir: Option<PathBuf>,
    driver_version: Option<String>,
    hags_enabled: bool,
    notice: &'static str,
    download_bytes: u64,
    source_url: &'static str,
}

#[tauri::command]
fn get_dlssg_sm86_status(state: State<'_, AppState>) -> Result<DlssgSm86Status, String> {
    let dir = config_dir(&state)?;
    // Fresh, not cached: HAGS can change while the launcher is open, and the
    // UI asks again when its window regains focus.
    let hardware = hardware::detect_hardware_fresh();
    let requirement = hardware.dlss_sm86_status();
    let installed = dlssg_sm86_setup::managed_dir_if_complete(&dir);
    let verified = installed
        .as_ref()
        .map(|dir| dlssg_sm86_setup::verify_installed(dir));
    let verify_error = verified.as_ref().and_then(|v| v.as_ref().err()).cloned();
    Ok(DlssgSm86Status {
        available: requirement.is_ok() && verify_error.is_none(),
        reason: requirement.err().or_else(|| {
            verify_error.map(|why| format!("{why} Remove the backend and download it again."))
        }),
        installed_dir: installed.filter(|_| verified.as_ref().is_some_and(|v| v.is_ok())),
        driver_version: hardware.driver_version.clone(),
        hags_enabled: hardware.hags_enabled,
        notice: dlssg_sm86_setup::notice_text(),
        download_bytes: dlssg_sm86_setup::EXPECTED_BYTES,
        source_url: dlssg_sm86_setup::DOWNLOAD_URL,
    })
}

#[derive(Clone, serde::Serialize)]
struct DlssgSm86Progress {
    done: u64,
    total: u64,
}

#[tauri::command]
async fn install_dlssg_sm86(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<PathBuf, String> {
    let dir = config_dir(&state)?;
    let generated = u32::from(
        state
            .config
            .get()
            .settings
            .frame_gen_multiplier
            .saturating_sub(1)
            .clamp(1, 5),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let installed = dlssg_sm86_setup::install_with_progress(&dir, |done, total| {
            let _ = app.emit("dlssg-sm86-progress", DlssgSm86Progress { done, total });
        })?;
        dlssg_sm86_setup::write_ini(&installed, generated)?;
        Ok::<PathBuf, String>(installed)
    })
    .await
    .map_err(|e| format!("DLSSG SM86 install failed: {e}"))?
}

#[tauri::command]
fn remove_dlssg_sm86(state: State<'_, AppState>) -> Result<(), String> {
    dlssg_sm86_setup::remove(&config_dir(&state)?)
}

#[tauri::command]
fn open_windows_graphics_settings() -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg("ms-settings:display-advancedgraphics")
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("opening Windows graphics settings: {e}"))
}

#[tauri::command]
async fn install_amd_fidelityfx(state: State<'_, AppState>) -> Result<PathBuf, String> {
    let dir = config_dir(&state)?;
    let installed = tauri::async_runtime::spawn_blocking(move || ffx_setup::install(&dir))
        .await
        .map_err(|e| format!("AMD FidelityFX install failed: {e}"))??;
    let saved = installed.clone();
    let _ = state.config.mutate(|cfg| {
        cfg.settings.fsr_dir = Some(saved);
    });
    Ok(installed)
}

#[tauri::command]
async fn check_mod_preflight(
    state: State<'_, AppState>,
    game_id: String,
    action: ModPreflightAction,
) -> Result<ModPreflight, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::check_mod_preflight(&dir, &settings, &game, action)
    })
    .await
    .map_err(|e| format!("mod preflight failed: {e}"))?
}

#[tauri::command]
async fn toggle_mod(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
    enabled: bool,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::toggle_mod(&dir, &settings, &game, &mod_id, enabled)
    })
    .await
    .map_err(|e| format!("toggle mod task failed: {e}"))?
}

#[tauri::command]
async fn reorder_mods(
    state: State<'_, AppState>,
    game_id: String,
    ordered_ids: Vec<String>,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::reorder_mods(&dir, &settings, &game, ordered_ids)
    })
    .await
    .map_err(|e| format!("reorder mods failed: {e}"))?
}

#[tauri::command]
async fn set_all_mods_enabled(
    state: State<'_, AppState>,
    game_id: String,
    enabled: bool,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::set_all_mods_enabled(&dir, &settings, &game, enabled)
    })
    .await
    .map_err(|e| format!("bulk mod toggle failed: {e}"))?
}

#[tauri::command]
async fn save_mod_profile(
    state: State<'_, AppState>,
    game_id: String,
    name: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::save_mod_profile(&dir, &settings, &game, &name)
    })
    .await
    .map_err(|e| format!("save profile failed: {e}"))?
}

#[tauri::command]
async fn switch_mod_profile(
    state: State<'_, AppState>,
    game_id: String,
    name: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::switch_mod_profile(&dir, &settings, &game, &name)
    })
    .await
    .map_err(|e| format!("switch profile failed: {e}"))?
}

#[tauri::command]
async fn delete_mod_profile(
    state: State<'_, AppState>,
    game_id: String,
    name: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::delete_mod_profile(&dir, &settings, &game, &name)
    })
    .await
    .map_err(|e| format!("delete profile failed: {e}"))?
}

#[tauri::command]
async fn import_mod_any(
    state: State<'_, AppState>,
    game_id: String,
    source_path: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    let source = normalize_path_input(&source_path);
    tauri::async_runtime::spawn_blocking(move || {
        mods::import_mod_any(&dir, &settings, &game, &source)
    })
    .await
    .map_err(|e| format!("import mod task failed: {e}"))?
}

#[tauri::command]
async fn import_mod_file(
    state: State<'_, AppState>,
    game_id: String,
    source_path: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    let source = normalize_path_input(&source_path);
    tauri::async_runtime::spawn_blocking(move || {
        mods::import_mod_file(&dir, &settings, &game, &source)
    })
    .await
    .map_err(|e| format!("import mod task failed: {e}"))?
}

#[tauri::command]
async fn import_mod_folder(
    state: State<'_, AppState>,
    game_id: String,
    source_dir: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    let source = normalize_path_input(&source_dir);
    tauri::async_runtime::spawn_blocking(move || {
        mods::import_mod_folder(&dir, &settings, &game, &source)
    })
    .await
    .map_err(|e| format!("import mod folder task failed: {e}"))?
}

#[tauri::command]
async fn remove_mod(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || mods::remove_mod(&dir, &settings, &game, &mod_id))
        .await
        .map_err(|e| format!("remove mod task failed: {e}"))?
}

#[tauri::command]
async fn set_v1_mod_setting(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
    key: String,
    value: serde_json::Value,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        mods::set_v1_setting(&game, &mod_id, &key, value)?;
        Ok::<_, String>(mods::inspect_game_mods(&dir, &settings, &game))
    })
    .await
    .map_err(|e| format!("v1 mod setting task failed: {e}"))?
}

#[tauri::command]
fn read_viper_config(
    state: State<'_, AppState>,
    game_id: String,
    mod_stem: String,
) -> Result<String, String> {
    let game = find_game(&state, &game_id)?;
    mods::read_viper_config(&game, &mod_stem)
}

#[tauri::command]
fn write_viper_config(
    state: State<'_, AppState>,
    game_id: String,
    mod_stem: String,
    content: String,
) -> Result<(), String> {
    let game = find_game(&state, &game_id)?;
    mods::write_viper_config(&game, &mod_stem, &content)
}

#[tauri::command]
fn read_viper_ui_html(
    state: State<'_, AppState>,
    game_id: String,
    mod_stem: String,
) -> Result<String, String> {
    let game = find_game(&state, &game_id)?;
    mods::read_viper_ui_html(&game, &mod_stem)
}

#[tauri::command]
fn read_ultrawide_options(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<UltrawideOptions, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    Ok(mods::read_ultrawide_options(&dir, &settings, &game))
}

#[tauri::command]
fn write_ultrawide_options(
    state: State<'_, AppState>,
    game_id: String,
    options: UltrawideOptions,
) -> Result<(), String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    mods::write_ultrawide_options(&dir, &settings, &game, &options)
}

#[tauri::command]
async fn run_viper_patch(state: State<'_, AppState>, game_id: String) -> Result<String, String> {
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || mods::run_viper_patch(&settings, &game))
        .await
        .map_err(|e| format!("VIper patch task failed: {e}"))?
}

#[tauri::command]
async fn apply_archive_mod(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
    variant: String,
) -> Result<String, String> {
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || mods::apply_archive_mod(&game, &mod_id, &variant))
        .await
        .map_err(|e| format!("archive patch task failed: {e}"))?
}

#[tauri::command]
async fn disable_archive_mod(
    state: State<'_, AppState>,
    game_id: String,
    mod_id: String,
) -> Result<String, String> {
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || mods::disable_archive_mod(&game, &mod_id))
        .await
        .map_err(|e| format!("archive disable task failed: {e}"))?
}

#[tauri::command]
async fn restore_archive_backups(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<String, String> {
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || mods::restore_archive_backups(&game))
        .await
        .map_err(|e| format!("archive restore task failed: {e}"))?
}

#[tauri::command]
async fn fetch_mod_catalog(state: State<'_, AppState>) -> Result<CatalogFetchResult, String> {
    let feeds = state.config.get().settings.mod_feeds;
    tauri::async_runtime::spawn_blocking(move || catalog::fetch_catalog(&feeds))
        .await
        .map_err(|e| format!("catalog fetch failed: {e}"))
}

#[tauri::command]
async fn inspect_github_mod(
    repo: String,
    asset_match: Option<String>,
) -> Result<CatalogMod, String> {
    tauri::async_runtime::spawn_blocking(move || {
        catalog::inspect_github_repo(&repo, asset_match.as_deref())
    })
    .await
    .map_err(|e| format!("GitHub lookup failed: {e}"))?
}

#[tauri::command]
async fn install_catalog_mod(
    state: State<'_, AppState>,
    game_id: String,
    item: CatalogMod,
) -> Result<GameModsSnapshot, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        catalog::install_catalog_mod(&dir, &settings, &game, &item)
    })
    .await
    .map_err(|e| format!("mod install failed: {e}"))?
}

#[tauri::command]
fn update_mod_feeds(
    state: State<'_, AppState>,
    feeds: Vec<ModFeed>,
) -> Result<LauncherConfig, String> {
    state.config.mutate(|c| {
        c.settings.mod_feeds = feeds;
        c.clone()
    })
}

#[tauri::command]
async fn export_diagnostics_bundle(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<PathBuf, String> {
    let dir = config_dir(&state)?;
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    let recent_logs: Vec<String> = state
        .jobs
        .list()
        .into_iter()
        .find(|j| j.game_id == game_id)
        .map(|j| j.log_tail)
        .unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        mods::export_diagnostics_bundle(&dir, &settings, &game, &recent_logs)
    })
    .await
    .map_err(|e| format!("diagnostics export failed: {e}"))?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TitlePackStatus {
    path: Option<String>,
    exists: bool,
    profile: bool,
    shader_rules: bool,
    shader_replace: bool,
    drawn_pipelines: bool,
    dualsense_hooks: bool,
    pipeline_recipes: bool,
    valid: bool,
    error: Option<String>,
}

#[tauri::command]
fn inspect_title_pack(path: Option<String>) -> TitlePackStatus {
    let Some(path) = path.map(|p| normalize_path_input(&p)) else {
        return TitlePackStatus {
            path: None,
            exists: false,
            profile: false,
            shader_rules: false,
            shader_replace: false,
            drawn_pipelines: false,
            dualsense_hooks: false,
            pipeline_recipes: false,
            valid: false,
            error: Some("no Title Pack selected".into()),
        };
    };
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().map(PathBuf::from).unwrap_or(path)
    };
    let has = |name: &str| dir.join(name).is_file();
    let has_dir = |name: &str| dir.join(name).is_dir();
    let validation = env::validate_title_pack_dir(&dir);
    TitlePackStatus {
        path: Some(dir.to_string_lossy().to_string()),
        exists: dir.is_dir(),
        profile: has("profile.json"),
        shader_rules: has("shader-rules.json"),
        shader_replace: has_dir("shader-replace"),
        drawn_pipelines: has("drawn-pipelines.txt") || has("early-pipelines.txt"),
        dualsense_hooks: has("dualsense-hooks.txt"),
        pipeline_recipes: has("pipeline-recipes/manifest.json"),
        valid: validation.is_ok(),
        error: validation.err(),
    }
}

#[tauri::command]
fn embedded_bundle_manifest() -> String {
    runtime::bundle_manifest().to_owned()
}

#[tauri::command]
fn supported_title_executables() -> Vec<String> {
    runtime::supported_title_executables()
}

fn save_dir_for(state: &AppState, game: &GameEntry) -> String {
    let settings = state.config.get().settings;
    let profile =
        runtime::resolve_runtime_for_game(&settings, Some(game)).and_then(|(_, profile)| profile);
    env::effective_save_data_dir(&settings, profile.as_ref(), game)
        .to_string_lossy()
        .to_string()
}

#[tauri::command]
fn get_save_dir(state: State<'_, AppState>, game_id: String) -> Result<String, String> {
    let game = find_game(&state, &game_id)?;
    Ok(save_dir_for(&state, &game))
}

#[tauri::command]
fn open_saves_folder(state: State<'_, AppState>, game_id: String) -> Result<(), String> {
    let game = find_game(&state, &game_id)?;
    let path = normalize_path_input(&save_dir_for(&state, &game));
    std::fs::create_dir_all(&path).map_err(|e| format!("creating {}: {e}", path.display()))?;
    runtime::open_folder(&path)
}

fn save_context(config: &LauncherConfig, game: &GameEntry) -> Result<(PathBuf, u32), String> {
    let title_id = saves::title_id_for_exe(&game.exe_path).ok_or_else(|| {
        "could not read this game's title id from MicrosoftGame.config".to_string()
    })?;
    let profile = runtime::resolve_runtime_for_game(&config.settings, Some(game))
        .and_then(|(_, profile)| profile);
    Ok((
        env::effective_save_data_dir(&config.settings, profile.as_ref(), game),
        title_id,
    ))
}

fn game_is_running(jobs: &jobs::ProcessManager, game_id: &str) -> bool {
    jobs.list().iter().any(|job| {
        job.game_id == game_id
            && job.kind == jobs::JobKind::Run
            && (job.status.active() || job.status == jobs::JobStatus::Paused)
    })
}

fn save_context_for(
    state: &AppState,
    game_id: &str,
) -> Result<(LauncherConfig, GameEntry, PathBuf, u32), String> {
    let config = state.config.get();
    let game = config
        .games
        .iter()
        .find(|g| g.id == game_id)
        .cloned()
        .ok_or_else(|| "game not found".to_string())?;
    let (root, title_id) = save_context(&config, &game)?;
    Ok((config, game, root, title_id))
}

#[tauri::command]
async fn get_save_overview(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<saves::SaveOverview, String> {
    let (_, _, root, title_id) = save_context_for(&state, &game_id)?;
    let running = game_is_running(&state.jobs, &game_id);
    tauri::async_runtime::spawn_blocking(move || {
        let mut overview = saves::scan_overview(&root, title_id);
        overview.running = running;
        overview
    })
    .await
    .map_err(|e| format!("save scan failed: {e}"))
}

#[tauri::command]
async fn backup_game_saves(
    state: State<'_, AppState>,
    game_id: String,
    destination: String,
    containers: Option<Vec<saves::SaveContainerSelector>>,
    include_title_data: Option<bool>,
) -> Result<saves::ArchiveWriteResult, String> {
    let (_, game, root, title_id) = save_context_for(&state, &game_id)?;
    let destination = normalize_path_input(&destination);
    let include = include_title_data.unwrap_or(containers.is_none());
    tauri::async_runtime::spawn_blocking(move || {
        saves::create_archive(
            &root,
            title_id,
            Some(&game.exe_path),
            &destination,
            containers.as_deref(),
            include,
            if containers.is_some() {
                "containers"
            } else {
                "full"
            },
        )
    })
    .await
    .map_err(|e| format!("save backup failed: {e}"))?
}

#[tauri::command]
async fn export_save_container(
    state: State<'_, AppState>,
    game_id: String,
    container: saves::SaveContainerSelector,
    destination: String,
) -> Result<saves::ArchiveWriteResult, String> {
    let (_, game, root, title_id) = save_context_for(&state, &game_id)?;
    let destination = normalize_path_input(&destination);
    tauri::async_runtime::spawn_blocking(move || {
        saves::create_archive(
            &root,
            title_id,
            Some(&game.exe_path),
            &destination,
            Some(std::slice::from_ref(&container)),
            false,
            "container",
        )
    })
    .await
    .map_err(|e| format!("save export failed: {e}"))?
}

#[tauri::command]
async fn inspect_save_archive(
    state: State<'_, AppState>,
    game_id: String,
    path: String,
) -> Result<saves::ArchiveInspection, String> {
    let (_, _, root, title_id) = save_context_for(&state, &game_id)?;
    let path = normalize_path_input(&path);
    tauri::async_runtime::spawn_blocking(move || saves::inspect_archive(&root, title_id, &path))
        .await
        .map_err(|e| format!("save archive validation failed: {e}"))?
}

#[tauri::command]
async fn import_save_archive(
    state: State<'_, AppState>,
    game_id: String,
    path: String,
    conflict_choice: saves::ConflictChoice,
) -> Result<saves::ImportResult, String> {
    saves::ensure_not_running(game_is_running(&state.jobs, &game_id))?;
    let (_, game, root, title_id) = save_context_for(&state, &game_id)?;
    mods::ensure_game_stopped(&game)?;
    let path = normalize_path_input(&path);
    tauri::async_runtime::spawn_blocking(move || {
        saves::import_archive(
            &root,
            title_id,
            Some(&game.exe_path),
            &path,
            conflict_choice,
        )
    })
    .await
    .map_err(|e| format!("save import failed: {e}"))?
}

#[tauri::command]
async fn delete_save_container(
    state: State<'_, AppState>,
    game_id: String,
    container: saves::SaveContainerSelector,
) -> Result<(), String> {
    saves::ensure_not_running(game_is_running(&state.jobs, &game_id))?;
    let (_, game, root, title_id) = save_context_for(&state, &game_id)?;
    mods::ensure_game_stopped(&game)?;
    tauri::async_runtime::spawn_blocking(move || {
        saves::delete_container(&root, title_id, &container)
    })
    .await
    .map_err(|e| format!("save deletion failed: {e}"))?
}

fn discovery_candidates(
    config: &LauncherConfig,
    game: &GameEntry,
    current: &std::path::Path,
) -> Vec<(String, PathBuf)> {
    let mut out = vec![("Current location".to_string(), current.to_path_buf())];
    out.push((
        "Launcher default".to_string(),
        config::default_config_dir().join("data").join(&game.id),
    ));
    if let Some(path) = &config.settings.save_data_dir {
        out.push(("Configured global folder".to_string(), path.clone()));
    }
    if let Some(path) = &game.save_data_dir_override {
        out.push(("Configured game folder".to_string(), path.clone()));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        out.push(("larp data".to_string(), local.join("larp").join("data")));
        out.push((
            "victory data".to_string(),
            local.join("victory").join("data"),
        ));
    }
    out
}

#[tauri::command]
async fn discover_game_saves(
    state: State<'_, AppState>,
    game_id: String,
) -> Result<Vec<saves::ExternalSaveLocation>, String> {
    let (config, game, root, title_id) = save_context_for(&state, &game_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        saves::discover_locations(discovery_candidates(&config, &game, &root), &root, title_id)
    })
    .await
    .map_err(|e| format!("save discovery failed: {e}"))
}

#[tauri::command]
async fn inspect_external_saves(
    state: State<'_, AppState>,
    game_id: String,
    source_path: String,
) -> Result<saves::ArchiveInspection, String> {
    let (_, _, root, title_id) = save_context_for(&state, &game_id)?;
    let source = normalize_path_input(&source_path);
    tauri::async_runtime::spawn_blocking(move || saves::inspect_external(&root, title_id, &source))
        .await
        .map_err(|e| format!("save folder inspection failed: {e}"))?
}

#[tauri::command]
async fn import_external_saves(
    state: State<'_, AppState>,
    game_id: String,
    source_path: String,
    conflict_choice: saves::ConflictChoice,
) -> Result<saves::ImportResult, String> {
    saves::ensure_not_running(game_is_running(&state.jobs, &game_id))?;
    let (_, game, root, title_id) = save_context_for(&state, &game_id)?;
    mods::ensure_game_stopped(&game)?;
    let source = normalize_path_input(&source_path);
    tauri::async_runtime::spawn_blocking(move || {
        let source_title_dir = saves::resolve_source_title_dir(&source, title_id)?;
        saves::import_external(
            &root,
            title_id,
            Some(&game.exe_path),
            &source_title_dir,
            conflict_choice,
        )
    })
    .await
    .map_err(|e| format!("save import failed: {e}"))?
}

#[tauri::command]
fn open_save_backups_folder(state: State<'_, AppState>, game_id: String) -> Result<(), String> {
    let (_, _, root, title_id) = save_context_for(&state, &game_id)?;
    let path = saves::backup_dir(&root, title_id);
    std::fs::create_dir_all(&path).map_err(|e| format!("creating {}: {e}", path.display()))?;
    runtime::open_folder(&path)
}

/// A short, plain-text bundle for the Copy diagnostics button: paths, the
/// last job's command and its tail. Written to the clipboard by the UI.
#[tauri::command]
fn copy_diagnostics(state: State<'_, AppState>, game_id: String) -> Result<String, String> {
    let settings = state.config.get().settings;
    let game = find_game(&state, &game_id)?;
    let save_dir = save_dir_for(&state, &game);
    let (runtime_path, profile) = runtime::resolve_runtime_for_game(&settings, Some(&game))
        .map(|(path, profile)| (Some(path), profile))
        .unwrap_or((None, None));
    let cache = config::effective_cache_dir_for_runtime(&settings, profile.as_ref());
    let job = state.jobs.list().into_iter().find(|j| j.game_id == game_id);
    let mut text = String::new();
    text.push_str("VIKit Launcher diagnostics\n");
    text.push_str(&format!("game: {}\n", game.title));
    text.push_str(&format!("executable: {}\n", game.exe_path.display()));
    text.push_str(&format!("game folder: {}\n", game.game_dir.display()));
    text.push_str(&format!(
        "runtime: {}\n",
        runtime_path
            .as_deref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(not found)".into())
    ));
    text.push_str(&format!("cache: {}\n", cache.display()));
    text.push_str(&format!("saves: {save_dir}\n"));
    text.push_str(&format!(
        "console: {}\n",
        env::effective_profile(&settings, &game, &hardware::detect_hardware()).label()
    ));
    if let Some(job) = job {
        text.push_str(&format!("last job: {:?} {:?}\n", job.kind, job.status));
        text.push_str(&format!("command: {}\n", job.command));
        if let Some(error) = &job.error {
            text.push_str(&format!("error: {error}\n"));
        }
        text.push_str("last output:\n");
        for line in job
            .log_tail
            .iter()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            text.push_str(&format!("  {line}\n"));
        }
    } else {
        text.push_str("last job: none\n");
    }
    Ok(text)
}

#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    runtime::open_folder(&normalize_path_input(&path))
}

#[tauri::command]
fn open_cache_folder(state: State<'_, AppState>) -> Result<(), String> {
    let settings = state.config.get().settings;
    runtime::open_folder(&config::effective_cache_dir(&settings))
}

#[tauri::command]
fn open_logs_folder() -> Result<(), String> {
    runtime::open_folder(&config::default_logs_dir())
}

#[tauri::command]
fn open_diagnostics_folder() -> Result<(), String> {
    let dir = config::diagnostics_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    runtime::open_folder(&dir)
}

#[tauri::command]
fn open_config_folder(state: State<'_, AppState>) -> Result<(), String> {
    let dir = state
        .config
        .path()
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| "could not resolve launcher config directory".to_string())?;
    runtime::open_folder(&dir)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::CloseRequested { .. }) {
                let state = window.app_handle().state::<AppState>();
                state.jobs.stop_all();
            }
        })
        .setup(|app| {
            let config = ConfigStore::load()
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
            let games = config.get().games;
            std::thread::spawn(move || {
                // Warm hardware info and embedded runtime extraction in the background
                // so the window opens immediately and first clicks never stall.
                let _ = hardware::detect_hardware();
                let _ = runtime::ensure_embedded_runtime();
                for game in games {
                    if let Err(err) = mods::recover_interrupted_mod_operations(&game) {
                        eprintln!(
                            "could not recover interrupted mod operation for {}: {err}",
                            game.game_dir.display()
                        );
                    }
                }
            });
            let jobs = jobs::ProcessManager::new(app.handle().clone(), config.clone());
            app.manage(AppState { config, jobs });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            prepare_status,
            update_settings,
            upsert_game,
            add_game,
            remove_game,
            scan_folder,
            set_artwork,
            read_image,
            search_metadata,
            apply_metadata,
            artwork_options,
            apply_remote_artwork,
            prepare_game,
            play_game,
            pause_job,
            resume_job,
            cancel_job,
            list_jobs,
            get_cache_stats,
            get_hardware_info,
            get_victory_status,
            list_runtimes,
            upsert_runtime,
            remove_runtime,
            set_active_runtime,
            get_game_mods,
            check_mod_preflight,
            get_upscaler_status,
            get_dlssg_sm86_status,
            install_nvidia_streamline,
            install_dlssg_sm86,
            remove_dlssg_sm86,
            open_windows_graphics_settings,
            install_amd_fidelityfx,
            toggle_mod,
            reorder_mods,
            set_all_mods_enabled,
            save_mod_profile,
            switch_mod_profile,
            delete_mod_profile,
            import_mod_any,
            import_mod_file,
            import_mod_folder,
            remove_mod,
            set_v1_mod_setting,
            read_viper_config,
            write_viper_config,
            read_viper_ui_html,
            read_ultrawide_options,
            write_ultrawide_options,
            run_viper_patch,
            apply_archive_mod,
            disable_archive_mod,
            restore_archive_backups,
            fetch_mod_catalog,
            inspect_github_mod,
            install_catalog_mod,
            update_mod_feeds,
            export_diagnostics_bundle,
            open_folder,
            open_cache_folder,
            open_logs_folder,
            open_diagnostics_folder,
            open_config_folder,
            get_save_dir,
            open_saves_folder,
            get_save_overview,
            backup_game_saves,
            export_save_container,
            inspect_save_archive,
            import_save_archive,
            delete_save_container,
            discover_game_saves,
            inspect_external_saves,
            import_external_saves,
            open_save_backups_folder,
            copy_diagnostics,
            inspect_title_pack,
            embedded_bundle_manifest,
            supported_title_executables,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VIKit Launcher");
}
