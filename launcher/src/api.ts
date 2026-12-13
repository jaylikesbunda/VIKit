import { invoke } from '@tauri-apps/api/core';
import type {
  ArtworkKind,
  ArtworkOption,
  MetadataMatch,
  CacheStats,
  CatalogFetchResult,
  CatalogMod,
  DlssgSm86Status,
  GameEntry,
  GameModsSnapshot,
  HardwareInfo,
  JobSnapshot,
  LauncherConfig,
  ModFeed,
  ModPreflight,
  ModPreflightAction,
  PrepareStatus,
  RuntimeProfile,
  RuntimeStatusEntry,
  ScanCandidate,
  SaveOverview,
  SaveContainerSelector,
  SaveConflictChoice,
  ImportResult,
  ExternalSaveLocation,
  ArchiveWriteResult,
  ArchiveInspection,
  TitlePackStatus,
  UltrawideOptions,
  UpscalerStatus,
  VictoryStatus,
} from './types';

const realApi = {
  getConfig: () => invoke<LauncherConfig>('get_config'),
  updateSettings: (settings: LauncherConfig['settings']) =>
    invoke<LauncherConfig>('update_settings', { settings }),
  upsertGame: (game: GameEntry) => invoke<LauncherConfig>('upsert_game', { game }),
  addGame: (exePath: string, title?: string) =>
    invoke<LauncherConfig>('add_game', { exePath, title: title ?? null }),
  removeGame: (gameId: string) => invoke<LauncherConfig>('remove_game', { gameId }),
  scanFolder: (path: string) => invoke<ScanCandidate[]>('scan_folder', { path }),
  searchMetadata: (query: string) => invoke<MetadataMatch[]>('search_metadata', { query }),
  applyMetadata: (gameId: string, appId: number | null, withArtwork: boolean, replaceArtwork: boolean, source?: string | null) =>
    invoke<LauncherConfig>('apply_metadata', { gameId, appId, withArtwork, replaceArtwork, source: source ?? null }),
  artworkOptions: (gameId: string, kind: ArtworkKind) => invoke<ArtworkOption[]>('artwork_options', { gameId, kind }),
  applyRemoteArtwork: (gameId: string, kind: ArtworkKind, url: string) =>
    invoke<LauncherConfig>('apply_remote_artwork', { gameId, kind, url }),
  setArtwork: (gameId: string, kind: ArtworkKind, sourcePath: string) =>
    invoke<LauncherConfig>('set_artwork', { gameId, kind, sourcePath }),
  readImage: (path: string) => invoke<string>('read_image', { path }),
  prepareStatus: (gameId: string) => invoke<PrepareStatus>('prepare_status', { gameId }),
  prepareGame: (gameId: string, full = false) =>
    invoke<JobSnapshot[]>('prepare_game', { gameId, full }),
  playGame: (gameId: string, noMods = false) =>
    invoke<JobSnapshot>('play_game', { gameId, noMods }),
  pauseJob: (jobId: string) => invoke<JobSnapshot>('pause_job', { jobId }),
  resumeJob: (jobId: string) => invoke<JobSnapshot>('resume_job', { jobId }),
  cancelJob: (jobId: string) => invoke<JobSnapshot>('cancel_job', { jobId }),
  listJobs: () => invoke<JobSnapshot[]>('list_jobs'),
  getCacheStats: () => invoke<CacheStats>('get_cache_stats'),
  getHardwareInfo: () => invoke<HardwareInfo>('get_hardware_info'),
  getVictoryStatus: () => invoke<VictoryStatus>('get_victory_status'),
  listRuntimes: () => invoke<RuntimeStatusEntry[]>('list_runtimes'),
  upsertRuntime: (runtime: RuntimeProfile) =>
    invoke<LauncherConfig>('upsert_runtime', { runtime }),
  removeRuntime: (runtimeId: string) =>
    invoke<LauncherConfig>('remove_runtime', { runtimeId }),
  setActiveRuntime: (runtimeId: string | null) =>
    invoke<LauncherConfig>('set_active_runtime', { runtimeId }),
  getGameMods: (gameId: string) => invoke<GameModsSnapshot>('get_game_mods', { gameId }),
  toggleMod: (gameId: string, modId: string, enabled: boolean) =>
    invoke<GameModsSnapshot>('toggle_mod', { gameId, modId, enabled }),
  getUpscalerStatus: () => invoke<UpscalerStatus>('get_upscaler_status'),
  getDlssgSm86Status: () => invoke<DlssgSm86Status>('get_dlssg_sm86_status'),
  installNvidiaStreamline: () => invoke<string>('install_nvidia_streamline'),
  installDlssgSm86: () => invoke<string>('install_dlssg_sm86'),
  removeDlssgSm86: () => invoke<void>('remove_dlssg_sm86'),
  openGraphicsSettings: () => invoke<void>('open_windows_graphics_settings'),
  installAmdFidelityFx: () => invoke<string>('install_amd_fidelityfx'),
  checkModPreflight: (gameId: string, action: ModPreflightAction) =>
    invoke<ModPreflight>('check_mod_preflight', { gameId, action }),
  reorderMods: (gameId: string, orderedIds: string[]) =>
    invoke<GameModsSnapshot>('reorder_mods', { gameId, orderedIds }),
  setAllModsEnabled: (gameId: string, enabled: boolean) =>
    invoke<GameModsSnapshot>('set_all_mods_enabled', { gameId, enabled }),
  saveModProfile: (gameId: string, name: string) =>
    invoke<GameModsSnapshot>('save_mod_profile', { gameId, name }),
  switchModProfile: (gameId: string, name: string) =>
    invoke<GameModsSnapshot>('switch_mod_profile', { gameId, name }),
  deleteModProfile: (gameId: string, name: string) =>
    invoke<GameModsSnapshot>('delete_mod_profile', { gameId, name }),
  importModAny: (gameId: string, sourcePath: string) =>
    invoke<GameModsSnapshot>('import_mod_any', { gameId, sourcePath }),
  importModFile: (gameId: string, sourcePath: string) =>
    invoke<GameModsSnapshot>('import_mod_file', { gameId, sourcePath }),
  importModFolder: (gameId: string, sourceDir: string) =>
    invoke<GameModsSnapshot>('import_mod_folder', { gameId, sourceDir }),
  removeMod: (gameId: string, modId: string) =>
    invoke<GameModsSnapshot>('remove_mod', { gameId, modId }),
  setV1ModSetting: (gameId: string, modId: string, key: string, value: unknown) =>
    invoke<GameModsSnapshot>('set_v1_mod_setting', { gameId, modId, key, value }),
  readViperConfig: (gameId: string, modStem: string) =>
    invoke<string>('read_viper_config', { gameId, modStem }),
  writeViperConfig: (gameId: string, modStem: string, content: string) =>
    invoke<void>('write_viper_config', { gameId, modStem, content }),
  readViperUiHtml: (gameId: string, modStem: string) =>
    invoke<string>('read_viper_ui_html', { gameId, modStem }),
  readUltrawideOptions: (gameId: string) =>
    invoke<UltrawideOptions>('read_ultrawide_options', { gameId }),
  writeUltrawideOptions: (gameId: string, options: UltrawideOptions) =>
    invoke<void>('write_ultrawide_options', { gameId, options }),
  runViperPatch: (gameId: string) => invoke<string>('run_viper_patch', { gameId }),
  applyArchiveMod: (gameId: string, modId: string, variant: string) =>
    invoke<string>('apply_archive_mod', { gameId, modId, variant }),
  disableArchiveMod: (gameId: string, modId: string) =>
    invoke<string>('disable_archive_mod', { gameId, modId }),
  restoreArchiveBackups: (gameId: string) =>
    invoke<string>('restore_archive_backups', { gameId }),
  fetchModCatalog: () => invoke<CatalogFetchResult>('fetch_mod_catalog'),
  inspectGithubMod: (repo: string, assetMatch?: string | null) =>
    invoke<CatalogMod>('inspect_github_mod', { repo, assetMatch: assetMatch ?? null }),
  installCatalogMod: (gameId: string, item: CatalogMod) =>
    invoke<GameModsSnapshot>('install_catalog_mod', { gameId, item }),
  updateModFeeds: (feeds: ModFeed[]) =>
    invoke<LauncherConfig>('update_mod_feeds', { feeds }),
  exportDiagnosticsBundle: (gameId: string) =>
    invoke<string>('export_diagnostics_bundle', { gameId }),
  openFolder: (path: string) => invoke<void>('open_folder', { path }),
  openCacheFolder: () => invoke<void>('open_cache_folder'),
  openLogsFolder: () => invoke<void>('open_logs_folder'),
  openDiagnosticsFolder: () => invoke<void>('open_diagnostics_folder'),
  openConfigFolder: () => invoke<void>('open_config_folder'),
  getSaveDir: (gameId: string) => invoke<string>('get_save_dir', { gameId }),
  openSavesFolder: (gameId: string) => invoke<void>('open_saves_folder', { gameId }),
  getSaveOverview: (gameId: string) => invoke<SaveOverview>('get_save_overview', { gameId }),
  backupGameSaves: (gameId: string, destination: string, containers?: SaveContainerSelector[] | null, includeTitleData?: boolean) =>
    invoke<ArchiveWriteResult>('backup_game_saves', { gameId, destination, containers: containers ?? null, includeTitleData: includeTitleData ?? null }),
  exportSaveContainer: (gameId: string, container: SaveContainerSelector, destination: string) =>
    invoke<ArchiveWriteResult>('export_save_container', { gameId, container, destination }),
  inspectSaveArchive: (gameId: string, path: string) =>
    invoke<ArchiveInspection>('inspect_save_archive', { gameId, path }),
  importSaveArchive: (gameId: string, path: string, conflictChoice: SaveConflictChoice) =>
    invoke<ImportResult>('import_save_archive', { gameId, path, conflictChoice }),
  deleteSaveContainer: (gameId: string, container: SaveContainerSelector) =>
    invoke<void>('delete_save_container', { gameId, container }),
  discoverGameSaves: (gameId: string) =>
    invoke<ExternalSaveLocation[]>('discover_game_saves', { gameId }),
  inspectExternalSaves: (gameId: string, sourcePath: string) =>
    invoke<ArchiveInspection>('inspect_external_saves', { gameId, sourcePath }),
  importExternalSaves: (gameId: string, sourcePath: string, conflictChoice: SaveConflictChoice) =>
    invoke<ImportResult>('import_external_saves', { gameId, sourcePath, conflictChoice }),
  openSaveBackupsFolder: (gameId: string) => invoke<void>('open_save_backups_folder', { gameId }),
  copyDiagnostics: (gameId: string) => invoke<string>('copy_diagnostics', { gameId }),
  inspectTitlePack: (path: string | null) =>
    invoke<TitlePackStatus>('inspect_title_pack', { path }),
};

const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

function mockGame(id: string, title: string, addedDaysAgo: number, playedAgo: number | null, playtime: number, prepared: boolean): GameEntry {
  const now = Math.floor(Date.now() / 1000);
  return {
    id, title, exePath: `${id}.exe`, gameDir: id, coverPath: null, heroPath: null, logoPath: null,
    metadata: prepared ? { steamAppId: null, description: 'A short store description appears here once metadata has been fetched for this title.', developers: ['Example Studio'], publishers: ['Example Publisher'], releaseDate: 'Mar 3, 2025', genres: ['Action', 'Adventure'], website: null, fetchedAt: now } : null,
    addedAt: now - addedDaysAgo * 86400, lastPlayedAt: playedAgo == null ? null : now - playedAgo, playtimeSeconds: playtime,
    preparedShadersAt: prepared ? now - 86400 : null, preparedWarmUsedAt: prepared ? now - 80000 : null, preparedWarmFullAt: null,
    runtimeOverride: null, titlePackDirOverride: null, profileOverride: null, resolutionOverride: null, displayRefreshOverride: null, fpsCapOverride: null, renderScaleOverride: null, rayTracingOverride: null, dlssModeOverride: null, dlssPresetOverride: null, fsrSharpnessOverride: null, frameGenOverride: null, frameGenMultiplierOverride: null, menuOverride: null, upscalerOverride: null, frameGenModeOverride: null, textureDetailOverride: null, cardBudgetMbOverride: null, borderlessOverride: null, motionBlurOverride: null, disableVignetteOverride: null, weatherFixOverride: null, dualsenseOverride: null, suppressSdlRumbleOverride: null, fastWarmOverride: null, dstorageCacheGbOverride: null, saveDataDirOverride: null, saveBackupEnabledOverride: null, saveBackupKeepOverride: null, perfHudOverride: null, psoBlobsOverride: null, dstorageStoreOverride: null, reflexModeOverride: null, sdlPadsOverride: null, envOverrides: {},
  };
}

const mockJob: JobSnapshot = {
  id: 'preview-job', gameId: 'preview-3', gameTitle: 'Demo Scene', kind: 'shaders', status: 'running', phase: 'Translating shaders',
  command: 'victory shaders', createdAt: Math.floor(Date.now() / 1000) - 120, startedAt: Math.floor(Date.now() / 1000) - 120, endedAt: null,
  progress: { current: 18000, total: 42000, percent: 42.8, speedPerSecond: 310, etaSeconds: 78, compiled: 18000, cached: 0, aliased: 0, failed: 0 }, exitCode: null, error: null,
  logTail: ['1000 shaders in the cache, 3 s', '18000 shaders in the cache, 58 s'],
};

const browserConfig: LauncherConfig = {
  version: 1,
  settings: {
    victoryPath: null,
    cacheDir: null,
    titlePackDir: null,
    profile: 'auto',
    resolution: '1440p',
    displayRefresh: 0,
    fpsCap: 0,
    renderScale: 0,
    rayTracing: 'auto',
    dlssDir: null,
    dlssMode: 'off',
    dlssPreset: 'auto',
    frameGen: false,
    menu: false,
    crashDiagnostics: false,
    debugLayer: false,
    perfCapture: false,
    upscaler: 'off',
    fsrDir: null,
    fsrSharpness: 0,
    frameGenMode: 'off',
    frameGenMultiplier: 2,
    textureDetail: 'full',
    cardBudgetMb: null,
    borderless: true,
    motionBlur: 'auto',
    disableVignette: false,
    weatherFix: false,
    dualsense: true,
    suppressSdlRumble: true,
    fastWarm: true,
    dstorageCacheGb: 64,
    saveDataDir: null,
    saveBackupEnabled: false,
    saveBackupKeep: 5,
    perfHud: false,
    psoBlobs: true,
    dstorageStore: true,
    reflexMode: 'off',
    sdlPads: true,
    prepareAllBeforePlay: true,
    prepareJobs: null,
    prepareDriverWorkers: null,
    envOverrides: {},
    steamgriddbKey: null,
    autoFetchMetadata: true,
    diagnostics: { enabled: false, profileAt: '', profileFrames: 0, ab: '' },
    runtimes: [],
    activeRuntimeId: null,
    viperPatcherPath: null,
    modFeeds: [],
  },
  games: [
    mockGame('preview-1', 'Example Title', 2, 3600, 7320, true),
    mockGame('preview-2', 'Sample Project', 5, 86400 * 3, 42000, true),
    mockGame('preview-3', 'Demo Scene', 9, null, 0, false),
    mockGame('preview-4', 'Test Build', 12, 86400 * 9, 900, false),
    mockGame('preview-5', 'Prototype', 20, null, 0, false),
  ],
};

// Browser preview only: a full LauncherConfig JSON in localStorage replaces the sample data.
async function previewConfig(): Promise<LauncherConfig> {
  try {
    const res = await fetch('/__preview-config.json');
    if (res.ok) return (await res.json()) as LauncherConfig;
  } catch { /* ignore */ }
  try {
    const raw = window.localStorage.getItem('vikit-preview-config');
    if (raw) return JSON.parse(raw) as LauncherConfig;
  } catch { /* fall back to samples */ }
  return browserConfig;
}

const browserApi: typeof realApi = {
  ...realApi,
  getConfig: () => previewConfig(),
  updateSettings: async (settings) => ({ ...browserConfig, settings }),
  upsertGame: async (game) => ({
    ...browserConfig,
    games: [...browserConfig.games.filter((g) => g.id !== game.id), game],
  }),
  listJobs: async () => [mockJob],
  getCacheStats: async () => ({
    cacheDir: 'Browser preview cache',
    exists: false,
    sizeBytes: 3.2 * 1024 ** 3,
    fileCount: 18000,
    diskFreeBytes: 30 * 1024 ** 3,
    diskTotalBytes: 500 * 1024 ** 3,
  }),
  getHardwareInfo: async () => ({
    ramBytes: 32 * 1024 ** 3,
    vramBytes: 16 * 1024 ** 3,
    gpuNames: ['Browser preview GPU'],
    gpuVendor: 'unknown',
    driverVersion: null,
    hagsEnabled: false,
    cpuName: 'Browser preview CPU',
    cpuCores: 6,
    cpuThreads: 12,
    suggestedProfile: 'series-x',
    suggestionReason: 'browser preview',
  }),
  getVictoryStatus: async () => ({ configured: null, detected: null, resolved: null, available: false, embedded: false, diagnostics: null }),
  listRuntimes: async () => [{
    id: null,
    name: 'Built-in VIKit Runtime',
    path: null,
    cacheDir: 'Browser preview cache',
    isBuiltin: true,
    isActive: true,
    notes: 'Primary launcher runtime',
    capabilities: { exists: true, sizeBytes: null, modifiedAt: null, runtimeId: null, supportsLoadDlls: true, supportsViper: true, supportsLarp: true, supportsDlss: true, supportsFsr: true, supportsRt: false, hasDxgiProxy: false },
  }],
  upsertRuntime: async (runtime) => ({ ...browserConfig, settings: { ...browserConfig.settings, runtimes: [...browserConfig.settings.runtimes.filter((r) => r.id !== runtime.id), runtime] } }),
  removeRuntime: async (runtimeId) => ({ ...browserConfig, settings: { ...browserConfig.settings, runtimes: browserConfig.settings.runtimes.filter((r) => r.id !== runtimeId) } }),
  setActiveRuntime: async (runtimeId) => ({ ...browserConfig, settings: { ...browserConfig.settings, activeRuntimeId: runtimeId } }),
  getUpscalerStatus: async () => ({ fsrReady: false, fsrDir: null, dlssReady: false, dlssDir: null, isNvidia: false }),
  getDlssgSm86Status: async () => ({ available: false, reason: 'Detection requires the desktop app.', installedDir: null, driverVersion: null, hagsEnabled: false, notice: '', downloadBytes: 0, sourceUrl: '' }),
  installNvidiaStreamline: async () => { throw new Error('Installing Streamline requires the Windows desktop app.'); },
  installDlssgSm86: async () => { throw new Error('Installing DLSSG for SM86 requires the Windows desktop app.'); },
  removeDlssgSm86: async () => { throw new Error('Removing DLSSG for SM86 requires the Windows desktop app.'); },
  openGraphicsSettings: async () => { throw new Error('Opening Windows settings requires the desktop app.'); },
  installAmdFidelityFx: async () => { throw new Error('Installing AMD FidelityFX SDK requires the Windows desktop app.'); },
  checkModPreflight: async () => { throw new Error('Mod preflight requires the desktop app to read local game files.'); },
  getGameMods: async (gameId) => ({
    gameId,
    runtimeName: 'Built-in VIKit Runtime',
    runtimePath: null,
    runtimeSupportsLoadDlls: true,
    mods: [],
    viper: { patcherPath: null, patchedExePath: 'title.viper', patchedExeExists: false, needsRepatch: false },
    scripthook: { corePresent: false, corePath: 'shvi/shvi_core.dll', nativeTables: [], runtimeSupported: true },
    ultrawide: null,
    conflicts: [],
    backupCount: 0,
    backupBytes: 0,
    dirtyArchiveSlugs: [],
    staleStageCount: 0,
    hasUntrackedArchivePatches: false,
    activeProfile: 'Default',
    profiles: ['Default'],
  }),
  fetchModCatalog: async () => ({ mods: [], errors: [] }),
  inspectGithubMod: async () => { throw new Error('GitHub mod lookup requires the desktop app window (not the browser preview)'); },
  installCatalogMod: async () => { throw new Error('Mod installation requires the desktop app window (not the browser preview)'); },
  importModAny: async () => { throw new Error('Mod import requires the desktop app window (not the browser preview)'); },
  importModFile: async () => { throw new Error('Mod import requires the desktop app window (not the browser preview)'); },
  importModFolder: async () => { throw new Error('Mod import requires the desktop app window (not the browser preview)'); },
  toggleMod: async () => { throw new Error('Mod toggling requires the desktop app window (not the browser preview)'); },
  removeMod: async () => { throw new Error('Mod removal requires the desktop app window (not the browser preview)'); },
  setV1ModSetting: async () => { throw new Error('V1 mod settings require the desktop app window (not the browser preview)'); },
  updateModFeeds: async (feeds) => ({ ...browserConfig, settings: { ...browserConfig.settings, modFeeds: feeds } }),
  scanFolder: async () => [],
  prepareStatus: async () => ({ supported: false, tier: 'none', complete: false, runtimeVersion: null, doneCount: 0, stale: false }),
  searchMetadata: async (query) => [1, 2, 3].map((n) => ({ appId: n, name: `${query} ${n > 1 ? n : ''}`.trim(), thumb: null, source: 'Steam' })),
  applyMetadata: async () => { throw new Error('metadata fetching requires the desktop app'); },
  artworkOptions: async () => [],
  applyRemoteArtwork: async () => { throw new Error('artwork download requires the desktop app'); },
  readImage: async (path) => {
    if (/^https?:\/\//.test(path)) return path;
    throw new Error('artwork preview requires the desktop app');
  },
  getSaveDir: async () => 'Browser preview saves',
  openSavesFolder: async () => { throw new Error('Opening the saves folder requires the desktop app.'); },
  getSaveOverview: async () => ({
    titleId: '00000000', dataDir: 'Browser preview saves', titleDir: 'Browser preview saves/00000000', backupDir: 'Browser preview saves/00000000/save-backups', running: false,
    containers: [{ userId: '0009000000000001', serviceConfigId: 'default', containerName: 'savegame', displayName: 'Story progress', version: 7, sizeBytes: 1048576, modifiedAt: Math.floor(Date.now() / 1000) - 3600, blobCount: 2 }],
    totalSizeBytes: 1048576, backupCount: 1, backupBytes: 524288,
    backups: [{ path: 'Browser preview backups/example.viksaves', createdAt: Math.floor(Date.now() / 1000) - 7200, sizeBytes: 524288, valid: true }],
    lastBackupAt: Math.floor(Date.now() / 1000) - 7200,
  }),
  backupGameSaves: async () => ({ path: 'Browser preview backup.viksaves', bytes: 524288, containers: 1, storageFiles: 1 }),
  exportSaveContainer: async () => ({ path: 'Browser preview export.viksaves', bytes: 524288, containers: 1, storageFiles: 0 }),
  inspectSaveArchive: async () => { throw new Error('Archive inspection requires the desktop app.'); },
  importSaveArchive: async () => { throw new Error('Save import requires the desktop app.'); },
  deleteSaveContainer: async () => { throw new Error('Save deletion requires the desktop app.'); },
  discoverGameSaves: async () => [],
  inspectExternalSaves: async () => { throw new Error('Save folder inspection requires the desktop app.'); },
  importExternalSaves: async () => { throw new Error('Save import requires the desktop app.'); },
  openSaveBackupsFolder: async () => { throw new Error('Opening the backup folder requires the desktop app.'); },
  copyDiagnostics: async (gameId) => `VIKit Launcher diagnostics\nbrowser preview\n${gameId}`,
  inspectTitlePack: async (path) => ({
    path,
    exists: Boolean(path),
    profile: Boolean(path),
    shaderRules: Boolean(path),
    shaderReplace: Boolean(path),
    drawnPipelines: Boolean(path),
    dualsenseHooks: false,
    pipelineRecipes: Boolean(path),
    valid: Boolean(path),
    error: null,
  }),
};

export const api = isTauri ? realApi : browserApi;

export function errorText(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return String(error);
}
