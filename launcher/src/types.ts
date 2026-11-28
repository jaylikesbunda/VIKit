export type ConsoleProfile = 'series-s' | 'series-x';
export type ProfileChoice = 'auto' | ConsoleProfile;
export type Resolution = '1080p' | '1080p-1440p' | '1440p' | '4k';
export type RayTracingMode = 'off' | 'rt-trace' | 'rt-bvh-aperture' | 'rt-dxr';
export type DlssMode = 'off' | 'dlaa' | 'quality' | 'balanced' | 'performance';
export type JobKind = 'shaders' | 'warm-used' | 'warm-full' | 'run';
export type JobStatus = 'queued' | 'running' | 'cancelling' | 'paused' | 'completed' | 'failed' | 'cancelled';

export interface GlobalSettings {
  victoryPath: string | null;
  cacheDir: string | null;
  profile: ProfileChoice;
  resolution: Resolution;
  fpsCap: number;
  rayTracing: RayTracingMode;
  dlssDir: string | null;
  dlssMode: DlssMode;
  frameGen: boolean;
  prepareJobs: number | null;
  envOverrides: Record<string, string>;
  steamgriddbKey: string | null;
  autoFetchMetadata: boolean;
  diagnostics: DiagnosticsSettings;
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
  preparedWarmUsedAt: number | null;
  preparedWarmFullAt: number | null;
  profileOverride: ConsoleProfile | null;
  resolutionOverride: Resolution | null;
  fpsCapOverride: number | null;
  rayTracingOverride: RayTracingMode | null;
  dlssModeOverride: DlssMode | null;
  frameGenOverride: boolean | null;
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
}

export interface ArtworkOption {
  url: string;
  thumb: string;
  source: string;
}
