#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod dump;
mod env;
mod hardware;
mod jobs;
mod metadata;
mod runtime;
mod util;

use std::path::PathBuf;

use config::{ConfigStore, GameEntry, GlobalSettings, LauncherConfig};
use jobs::JobSnapshot;
use runtime::{CacheStats, ScanCandidate, VictoryStatus};
use tauri::{Manager, State};
use util::{normalize_path_input, now_ts, title_from_executable};

struct AppState {
    config: ConfigStore,
    jobs: jobs::ProcessManager,
}

#[tauri::command]
fn get_config(state: State<'_, AppState>) -> LauncherConfig {
    let config = state.config.get();
    // A new runtime (an updated launcher, or another victory.exe) has none of
    // the old translations: show those games as needing preparation again.
    let runtime =
        runtime::resolve_victory_path(&config.settings).and_then(|p| runtime::runtime_id(&p));
    if let Some(runtime) = runtime {
        if config
            .games
            .iter()
            .any(|g| g.clone().forget_stale_preparation(&runtime))
        {
            if let Ok(updated) = state.config.mutate(|c| {
                for game in &mut c.games {
                    game.forget_stale_preparation(&runtime);
                }
                c.clone()
            }) {
                return updated;
            }
        }
    }
    config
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
async fn search_metadata(query: String) -> Result<Vec<metadata::MetadataMatch>, String> {
    tauri::async_runtime::spawn_blocking(move || metadata::search_steam(&query))
        .await
        .map_err(|e| format!("search task failed: {e}"))?
}

/// Fetches store details for `app_id` (or the best title match when omitted) and,
/// when `with_artwork` is set, downloads cover/hero/logo for any slot still empty
/// (or every slot when `replace_artwork` is set).
#[tauri::command]
async fn apply_metadata(
    state: State<'_, AppState>,
    game_id: String,
    app_id: Option<u64>,
    with_artwork: bool,
    replace_artwork: bool,
) -> Result<LauncherConfig, String> {
    let game = find_game(&state, &game_id)?;
    let dir = config_dir(&state)?;
    let title = game.title.clone();
    let id = game_id.clone();
    let (meta, art) = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
        let app_id = match app_id {
            Some(id) => id,
            None => metadata::search_steam(&title)?
                .first()
                .map(|m| m.app_id)
                .ok_or_else(|| format!("no store match for \"{title}\""))?,
        };
        let meta = metadata::fetch_steam_details(app_id, now_ts())?;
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
                for url in metadata::steam_art_urls(app_id, kind) {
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
            if merged.publishers.is_empty() {
                merged.publishers = existing.publishers.clone();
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
    tauri::async_runtime::spawn_blocking(move || {
        metadata::artwork_options(&kind, &game.title, app_id, key.as_deref())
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
fn read_image(path: String) -> Result<String, String> {
    runtime::read_image_data_url(&normalize_path_input(&path))
}

#[tauri::command]
fn prepare_game(
    state: State<'_, AppState>,
    game_id: String,
    full: Option<bool>,
) -> Result<Vec<JobSnapshot>, String> {
    state.jobs.enqueue_prepare(&game_id, full.unwrap_or(false))
}

#[tauri::command]
fn play_game(state: State<'_, AppState>, game_id: String) -> Result<JobSnapshot, String> {
    state.jobs.enqueue_play(&game_id)
}

#[tauri::command]
fn pause_job(state: State<'_, AppState>, job_id: String) -> Result<JobSnapshot, String> {
    state.jobs.pause_job(&job_id)
}

#[tauri::command]
fn resume_job(state: State<'_, AppState>, job_id: String) -> Result<JobSnapshot, String> {
    state.jobs.resume_job(&job_id)
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>, job_id: String) -> Result<JobSnapshot, String> {
    state.jobs.cancel_job(&job_id)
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
fn get_hardware_info() -> hardware::HardwareInfo {
    hardware::detect_hardware()
}

#[tauri::command]
fn get_victory_status(state: State<'_, AppState>) -> VictoryStatus {
    runtime::victory_validation(&state.config.get().settings)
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
        .setup(|app| {
            let config = ConfigStore::load()
                .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
            let jobs = jobs::ProcessManager::new(app.handle().clone(), config.clone());
            app.manage(AppState { config, jobs });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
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
            open_folder,
            open_cache_folder,
            open_logs_folder,
            open_config_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VIKit Launcher");
}
