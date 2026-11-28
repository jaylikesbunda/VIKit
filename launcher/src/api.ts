import { invoke } from '@tauri-apps/api/core';
import type {
  ArtworkKind,
  ArtworkOption,
  MetadataMatch,
  CacheStats,
  GameEntry,
  HardwareInfo,
  JobSnapshot,
  LauncherConfig,
  ScanCandidate,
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
  applyMetadata: (gameId: string, appId: number | null, withArtwork: boolean, replaceArtwork: boolean) =>
    invoke<LauncherConfig>('apply_metadata', { gameId, appId, withArtwork, replaceArtwork }),
  artworkOptions: (gameId: string, kind: ArtworkKind) => invoke<ArtworkOption[]>('artwork_options', { gameId, kind }),
  applyRemoteArtwork: (gameId: string, kind: ArtworkKind, url: string) =>
    invoke<LauncherConfig>('apply_remote_artwork', { gameId, kind, url }),
  setArtwork: (gameId: string, kind: ArtworkKind, sourcePath: string) =>
    invoke<LauncherConfig>('set_artwork', { gameId, kind, sourcePath }),
  readImage: (path: string) => invoke<string>('read_image', { path }),
  prepareGame: (gameId: string, full = false) =>
    invoke<JobSnapshot[]>('prepare_game', { gameId, full }),
  playGame: (gameId: string) => invoke<JobSnapshot>('play_game', { gameId }),
  pauseJob: (jobId: string) => invoke<JobSnapshot>('pause_job', { jobId }),
  resumeJob: (jobId: string) => invoke<JobSnapshot>('resume_job', { jobId }),
  cancelJob: (jobId: string) => invoke<JobSnapshot>('cancel_job', { jobId }),
  listJobs: () => invoke<JobSnapshot[]>('list_jobs'),
  getCacheStats: () => invoke<CacheStats>('get_cache_stats'),
  getHardwareInfo: () => invoke<HardwareInfo>('get_hardware_info'),
  getVictoryStatus: () => invoke<VictoryStatus>('get_victory_status'),
  openFolder: (path: string) => invoke<void>('open_folder', { path }),
  openCacheFolder: () => invoke<void>('open_cache_folder'),
  openLogsFolder: () => invoke<void>('open_logs_folder'),
  openConfigFolder: () => invoke<void>('open_config_folder'),
};

const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

function mockGame(id: string, title: string, addedDaysAgo: number, playedAgo: number | null, playtime: number, prepared: boolean): GameEntry {
  const now = Math.floor(Date.now() / 1000);
  return {
    id, title, exePath: `${id}.exe`, gameDir: id, coverPath: null, heroPath: null, logoPath: null,
    metadata: prepared ? { steamAppId: null, description: 'A short store description appears here once metadata has been fetched for this title.', developers: ['Example Studio'], publishers: ['Example Publisher'], releaseDate: 'Mar 3, 2025', genres: ['Action', 'Adventure'], website: null, fetchedAt: now } : null,
    addedAt: now - addedDaysAgo * 86400, lastPlayedAt: playedAgo == null ? null : now - playedAgo, playtimeSeconds: playtime,
    preparedShadersAt: prepared ? now - 86400 : null, preparedWarmUsedAt: prepared ? now - 80000 : null, preparedWarmFullAt: null,
    profileOverride: null, resolutionOverride: null, fpsCapOverride: null, rayTracingOverride: null, dlssModeOverride: null, frameGenOverride: null, envOverrides: {},
  };
}

const mockJob: JobSnapshot = {
  id: 'preview-job', gameId: 'preview-3', gameTitle: 'Demo Scene', kind: 'shaders', status: 'running', phase: 'Translating shaders',
  command: 'victory shaders', createdAt: Math.floor(Date.now() / 1000) - 120, startedAt: Math.floor(Date.now() / 1000) - 120, endedAt: null,
  progress: { current: 18000, total: 42000, percent: 42.8, speedPerSecond: 310, etaSeconds: 78 }, exitCode: null, error: null,
  logTail: ['1000 shaders in the cache, 3 s', '18000 shaders in the cache, 58 s'],
};

const browserConfig: LauncherConfig = {
  version: 1,
  settings: {
    victoryPath: null,
    cacheDir: null,
    profile: 'auto',
    resolution: '1440p',
    fpsCap: 0,
    rayTracing: 'off',
    dlssDir: null,
    dlssMode: 'off',
    frameGen: false,
    prepareJobs: null,
    envOverrides: {},
    steamgriddbKey: null,
    autoFetchMetadata: true,
    diagnostics: { enabled: false, profileAt: '', profileFrames: 0, ab: '' },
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
    suggestedProfile: 'series-x',
    suggestionReason: 'browser preview',
  }),
  getVictoryStatus: async () => ({ configured: null, detected: null, resolved: null, available: false, embedded: false, diagnostics: null }),
  scanFolder: async () => [],
  searchMetadata: async (query) => [1, 2, 3].map((n) => ({ appId: n, name: `${query} ${n > 1 ? n : ''}`.trim(), thumb: null })),
  applyMetadata: async () => { throw new Error('metadata fetching requires the desktop app'); },
  artworkOptions: async () => [],
  applyRemoteArtwork: async () => { throw new Error('artwork download requires the desktop app'); },
  readImage: async (path) => {
    if (/^https?:\/\//.test(path)) return path;
    throw new Error('artwork preview requires the desktop app');
  },
};

export const api = isTauri ? realApi : browserApi;

export function errorText(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return String(error);
}
