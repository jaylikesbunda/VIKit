export type ConsoleProfile = 'series-s' | 'series-x';
export type ProfileChoice = 'auto' | ConsoleProfile;
export type Resolution = 'auto' | '1080p' | '1080p-1440p' | '1440p' | '1664x936' | '4k';
export type RayTracingMode = 'auto' | 'off' | 'rt-trace' | 'rt-bvh-aperture' | 'rt-dxr';
export type DlssMode = 'off' | 'dlaa' | 'quality' | 'balanced' | 'performance' | 'ultra-performance';
export type DlssPreset = 'auto' | 'a' | 'b' | 'c' | 'd' | 'e' | 'f' | 'g' | 'h' | 'i' | 'j' | 'k' | 'l' | 'm';
export type TextureDetail = 'full' | 'one-level-down' | 'two-levels-down';
export type MotionBlur = 'auto' | 'off' | 'on';
export type UpscalerBackend = 'auto' | 'off' | 'dlss' | 'fsr';
export type FrameGenMode = 'off' | 'dlss' | 'dlss-sm86' | 'fsr';
export type ReflexMode = 'off' | 'on' | 'boost';
export type JobKind = 'shaders' | 'warm-used' | 'warm-full' | 'prepare-playable' | 'prepare-full' | 'run';
export type JobStatus = 'queued' | 'running' | 'cancelling' | 'paused' | 'completed' | 'failed' | 'cancelled';

export interface RuntimeProfile {
  id: string;
  name: string;
  path: string;
  cacheDir: string | null;
  envOverrides: Record<string, string>;
  notes: string;
  addedAt: number;
}

/** What the runtime reported about pipelines made during the last session. */
export interface SessionPipelines {
  made: number;
  compiled: number;
  fromBlobs: number;
  waitMs: number;
  dropped: number;
  at: number;
}

/** The runtime's shader preparation checkpoint, as the game page shows it. */
export interface PrepareStatus {
  /** The selected runtime keeps a checkpoint (the bundled runtime does). */
  supported: boolean;
  tier: 'none' | 'playable' | 'full';
  complete: boolean;
  runtimeVersion?: string | null;
  doneCount: number;
  /** Prepared by an older build of the runtime. */
  stale: boolean;
}

export interface PreparedState {
  shadersAt: number | null;
  warmUsedAt: number | null;
  warmFullAt: number | null;
}

export interface RuntimeCapabilities {
  exists: boolean;
  sizeBytes: number | null;
  modifiedAt: number | null;
  runtimeId: string | null;
  supportsLoadDlls: boolean;
  supportsViper: boolean;
  /** The bundled `larp` runtime (`LARP_*` switches). */
  supportsLarp: boolean;
  supportsDlss: boolean;
  supportsFsr: boolean;
  supportsRt: boolean;
  hasDxgiProxy: boolean;
}

export interface RuntimeStatusEntry {
  id: string | null;
  name: string;
  path: string | null;
  cacheDir: string;
  isBuiltin: boolean;
  isActive: boolean;
  notes: string;
  capabilities: RuntimeCapabilities;
}

export type ModKind = 'viper' | 'script-hook' | 'proxy' | 'archive' | 'v1';

export interface ModEntry {
  id: string;
  kind: ModKind;
  name: string;
  fileName: string;
  path: string;
  enabled: boolean;
  sizeBytes: number;
  hasConfig: boolean;
  hasCustomUi: boolean;
  variants: string[];
  activeVariant: string | null;
  targetFiles: string[];
  v1Settings?: Record<string, unknown>[];
  description: string | null;
}

export interface ArchiveConflict {
  file: string;
  modA: string;
  modB: string;
  variantA: string;
  variantB: string;
  offset: number;
  length: number;
}

export type ModPreflightAction =
  | { kind: 'check' }
  | { kind: 'toggle'; modId: string; enabled: boolean; variant?: string }
  | { kind: 'profile'; name: string }
  | { kind: 'bulk'; enabled: boolean }
  | { kind: 'reorder'; orderedIds: string[] }
  | { kind: 'restore' };

export type ModPreflightCategory = 'compatibility' | 'dependencies' | 'diskSpace';

export interface ModPreflight {
  issues: { category: ModPreflightCategory; blocking: boolean; message: string }[];
  conflicts: ArchiveConflict[];
  disk: {
    location: string;
    requiredBytes: number;
    copyFallbackBytes: number;
    availableBytes: number | null;
  }[];
}

export interface ScriptHookStatus {
  corePresent: boolean;
  corePath: string;
  nativeTables: string[];
  runtimeSupported: boolean;
}

export interface ViperStatus {
  patcherPath: string | null;
  patchedExePath: string;
  patchedExeExists: boolean;
  needsRepatch: boolean;
}

export interface UltrawideOptions {
  autoRes: boolean;
  resX: number | null;
  resY: number | null;
  borderlessFullscreen: 'true' | 'stretch' | 'false' | string;
  fovScale: number | null;
  hudScale: number | null;
  disableFsr: boolean;
  ignoreGamever: boolean;
}

export interface GameModsSnapshot {
  gameId: string;
  runtimeName: string;
  runtimePath: string | null;
  runtimeSupportsLoadDlls: boolean;
  mods: ModEntry[];
  viper: ViperStatus;
  scripthook: ScriptHookStatus;
  ultrawide: UltrawideOptions | null;
  conflicts: ArchiveConflict[];
  backupCount: number;
  backupBytes: number;
  dirtyArchiveSlugs: string[];
  staleStageCount: number;
  hasUntrackedArchivePatches: boolean;
  activeProfile: string;
  profiles: string[];
}

export interface ModFeed {
  id: string;
  name: string;
  url: string;
  enabled: boolean;
}

export interface CatalogMod {
  id: string;
  name: string;
  author: string;
  description: string;
  version: string;
  category: string;
  feedName: string;
  homepage: string | null;
  githubRepo: string | null;
  assetMatch: string | null;
  downloadUrl: string | null;
  fileName: string | null;
  sizeBytes: number | null;
  sha256: string | null;
}

export interface CatalogFetchResult {
  mods: CatalogMod[];
  errors: string[];
}

export type SaveConflictChoice = 'replace' | 'keepBoth' | 'skip';

export interface SaveContainerSelector {
  userId: string;
  serviceConfigId: string;
  containerName: string;
}

export interface SaveContainerInfo extends SaveContainerSelector {
  displayName: string;
  version: number;
  sizeBytes: number;
  modifiedAt: number | null;
  blobCount: number;
}

export interface SaveBackupInfo {
  path: string;
  createdAt: number;
  sizeBytes: number;
  valid: boolean;
}

export interface SaveOverview {
  titleId: string;
  dataDir: string;
  titleDir: string;
  backupDir: string;
  containers: SaveContainerInfo[];
  totalSizeBytes: number;
  backupCount: number;
  backupBytes: number;
  backups: SaveBackupInfo[];
  lastBackupAt: number | null;
  running: boolean;
}

export interface ArchiveWriteResult {
  path: string;
  bytes: number;
  containers: number;
  storageFiles: number;
}

export interface ImportContainerSummary extends SaveContainerSelector {
  displayName: string;
  version: number;
  blobCount: number;
  sizeBytes: number;
  conflict: boolean;
}

export interface ArchiveInspection {
  path: string;
  kind: string;
  titleId: string;
  createdAt: number;
  launcherVersion: string;
  titleExeBlake3: string | null;
  containers: ImportContainerSummary[];
  containerCount: number;
  conflictCount: number;
  totalBytes: number;
  includesStorage: boolean;
  includesSettings: boolean;
  storageFileCount: number;
}

export interface ImportResult {
  importedContainers: number;
  skippedContainers: number;
  renamedContainers: number;
  bytesWritten: number;
  backupPath: string | null;
  copiedStorage: boolean;
  copiedSettings: boolean;
}

export interface ExternalSaveLocation {
  source: string;
  root: string;
  path: string;
  current: boolean;
  containerCount: number;
  totalSizeBytes: number;
  newestModifiedAt: number | null;
  storageBytes: number;
  hasSettings: boolean;
}

export interface GlobalSettings {
  victoryPath: string | null;
  cacheDir: string | null;
  /** A Title Pack folder for larp (`LARP_TITLE_PACK`); empty: auto-detect. */
  titlePackDir: string | null;
  profile: ProfileChoice;
  resolution: Resolution;
  /** Extra display rate the console reports (`LARP_DISPLAY_REFRESH`); 0/60 is the baseline. */
  displayRefresh: number;
  fpsCap: number;
  /** Render scale in percent of the title's output (33..=100); 0: the title's default. */
  renderScale: number;
  rayTracing: RayTracingMode;
  dlssDir: string | null;
  dlssMode: DlssMode;
  /** Driver DLSS render preset (`LARP_DLSS_PRESET`); auto keeps the runtime default. */
  dlssPreset: DlssPreset;
  frameGen: boolean;
  menu: boolean;
  /** GPU crash diagnostics (DRED breadcrumbs + page fault in the job log). */
  crashDiagnostics: boolean;
  /** D3D12 debug layer; very slow, for crash reproduction only. */
  debugLayer: boolean;
  /** Per-frame performance CSV capture into the diagnostics folder. */
  perfCapture: boolean;
  upscaler: UpscalerBackend;
  fsrDir: string | null;
  /** Upscaler sharpening 0..100 (NIS under DLSS, FSR's own under FSR). */
  fsrSharpness: number;
  frameGenMode: FrameGenMode;
  /** Pictures inserted to each rendered frame: 2, 3 or 4. */
  frameGenMultiplier: number;
  /** `LARP_TEXTURE_DETAIL`. */
  textureDetail: TextureDetail;
  /** `--card-budget` in MB; null derives VRAM minus 2 GiB. */
  cardBudgetMb: number | null;
  borderless: boolean;
  motionBlur: MotionBlur;
  disableVignette: boolean;
  weatherFix: boolean;
  dualsense: boolean;
  suppressSdlRumble: boolean;
  fastWarm: boolean;
  dstorageCacheGb: number;
  saveDataDir: string | null;
  saveBackupEnabled: boolean;
  saveBackupKeep: number;
  perfHud: boolean;
  psoBlobs: boolean;
  dstorageStore: boolean;
  reflexMode: ReflexMode;
  sdlPads: boolean;
  prepareAllBeforePlay: boolean;
  prepareJobs: number | null;
  prepareDriverWorkers: number | null;
  envOverrides: Record<string, string>;
  steamgriddbKey: string | null;
  autoFetchMetadata: boolean;
  diagnostics: DiagnosticsSettings;
  runtimes: RuntimeProfile[];
  activeRuntimeId: string | null;
  viperPatcherPath: string | null;
  modFeeds: ModFeed[];
}

export interface DiagnosticsSettings {
  enabled: boolean;
  profileAt: string;
  profileFrames: number;
  ab: string;
}

export interface GameEntry {
  id: string;
  title: string;
  exePath: string;
  gameDir: string;
  coverPath: string | null;
  heroPath: string | null;
  logoPath: string | null;
  metadata: GameMetadata | null;
  addedAt: number;
  lastPlayedAt: number | null;
  playtimeSeconds: number;
  preparedShadersAt: number | null;
  preparedRuntime?: string | null;
  preparedByRuntime?: Record<string, PreparedState>;
  preparedWarmUsedAt: number | null;
  preparedWarmFullAt: number | null;
  lastSessionPipelines?: SessionPipelines | null;
  runtimeOverride: string | null;
  titlePackDirOverride: string | null;
  profileOverride: ConsoleProfile | null;
  resolutionOverride: Resolution | null;
  displayRefreshOverride: number | null;
  fpsCapOverride: number | null;
  renderScaleOverride: number | null;
  rayTracingOverride: RayTracingMode | null;
  dlssModeOverride: DlssMode | null;
  dlssPresetOverride: DlssPreset | null;
  fsrSharpnessOverride: number | null;
  frameGenOverride: boolean | null;
  frameGenMultiplierOverride: number | null;
  menuOverride: boolean | null;
  upscalerOverride: UpscalerBackend | null;
  frameGenModeOverride: FrameGenMode | null;
  textureDetailOverride: TextureDetail | null;
  cardBudgetMbOverride: number | null;
  borderlessOverride: boolean | null;
  motionBlurOverride: MotionBlur | null;
  disableVignetteOverride: boolean | null;
  weatherFixOverride: boolean | null;
  dualsenseOverride: boolean | null;
  suppressSdlRumbleOverride: boolean | null;
  fastWarmOverride: boolean | null;
  dstorageCacheGbOverride: number | null;
  saveDataDirOverride: string | null;
  saveBackupEnabledOverride: boolean | null;
  saveBackupKeepOverride: number | null;
  perfHudOverride: boolean | null;
  psoBlobsOverride: boolean | null;
  dstorageStoreOverride: boolean | null;
  reflexModeOverride: ReflexMode | null;
  sdlPadsOverride: boolean | null;
  envOverrides: Record<string, string>;
}

export interface LauncherConfig {
  version: number;
  settings: GlobalSettings;
  games: GameEntry[];
}

export interface JobProgress {
  current: number;
  total: number | null;
  percent: number | null;
  speedPerSecond: number | null;
  etaSeconds: number | null;
  compiled: number;
  cached: number;
  aliased: number;
  failed: number;
}

export interface JobSnapshot {
  id: string;
  gameId: string;
  gameTitle: string;
  kind: JobKind;
  status: JobStatus;
  phase: string;
  command: string;
  createdAt: number;
  startedAt: number | null;
  endedAt: number | null;
  progress: JobProgress;
  exitCode: number | null;
  error: string | null;
  logTail: string[];
}

export interface JobLogEvent {
  jobId: string;
  line: string;
  stream: 'stdout' | 'stderr' | string;
  at: number;
}

export interface HardwareInfo {
  ramBytes: number;
  vramBytes: number;
  gpuNames: string[];
  gpuVendor: string;
  driverVersion: string | null;
  hagsEnabled: boolean;
  cpuName: string;
  cpuCores: number;
  cpuThreads: number;
  suggestedProfile: ConsoleProfile;
  suggestionReason: string;
}

export interface CacheStats {
  cacheDir: string;
  exists: boolean;
  sizeBytes: number;
  fileCount: number;
  diskFreeBytes: number | null;
  diskTotalBytes: number | null;
}

export interface VictoryStatus {
  configured: string | null;
  detected: string | null;
  resolved: string | null;
  available: boolean;
  embedded: boolean;
  diagnostics: string | null;
  embeddedD3d12Core?: string | null;
  embeddedSdl3?: string | null;
}

export interface TitlePackStatus {
  path: string | null;
  exists: boolean;
  profile: boolean;
  shaderRules: boolean;
  shaderReplace: boolean;
  drawnPipelines: boolean;
  dualsenseHooks: boolean;
  pipelineRecipes: boolean;
  valid: boolean;
  error: string | null;
}

export interface ScanCandidate {
  exePath: string;
  title: string;
  sizeBytes: number;
  depth: number;
}

export type ArtworkKind = 'cover' | 'hero' | 'logo';

export interface GameMetadata {
  steamAppId: number | null;
  sgdbGameId?: number | null;
  description: string | null;
  developers: string[];
  publishers: string[];
  releaseDate: string | null;
  genres: string[];
  website: string | null;
  fetchedAt: number | null;
}

export interface MetadataMatch {
  appId: number;
  name: string;
  thumb: string | null;
  source: string;
}

export interface ArtworkOption {
  url: string;
  thumb: string;
  source: string;
}

export interface UpscalerStatus {
  fsrReady: boolean;
  fsrDir: string | null;
  dlssReady: boolean;
  dlssDir: string | null;
  isNvidia: boolean;
}

export interface DlssgSm86Status {
  available: boolean;
  reason: string | null;
  installedDir: string | null;
  driverVersion: string | null;
  hagsEnabled: boolean;
  notice: string;
  downloadBytes: number;
  sourceUrl: string;
}
