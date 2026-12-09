import type { ArtworkKind, GameEntry, GlobalSettings, JobSnapshot, ModFeed, RuntimeProfile } from './types';
import type { NavKey } from './components/NavRail';

export interface LauncherActions {
  navigate: (nav: NavKey) => void;
  notify: (message: string, tone?: 'info' | 'error' | 'success') => void;
  addExecutable: () => Promise<void>;
  scanFolder: () => Promise<void>;
  prepare: (game: GameEntry, full?: boolean) => Promise<void>;
  play: (game: GameEntry, noMods?: boolean) => Promise<void>;
  locateExecutable: (game: GameEntry) => Promise<void>;
  stopJob: (job: JobSnapshot) => Promise<void>;
  pauseJob: (job: JobSnapshot) => Promise<void>;
  resumeJob: (job: JobSnapshot) => Promise<void>;
  updateGame: (game: GameEntry) => Promise<void>;
  removeGame: (game: GameEntry) => Promise<void>;
  setArtwork: (game: GameEntry, kind: ArtworkKind) => Promise<void>;
  applyRemoteArtwork: (game: GameEntry, kind: ArtworkKind, url: string) => Promise<void>;
  fetchMetadata: (game: GameEntry, appId: number | null, replaceArtwork: boolean, source?: string | null) => Promise<void>;
  updateSettings: (settings: GlobalSettings) => Promise<boolean>;
  upsertRuntime: (runtime: RuntimeProfile) => Promise<boolean>;
  removeRuntime: (runtimeId: string) => Promise<void>;
  setActiveRuntime: (runtimeId: string | null) => Promise<void>;
  refreshRuntimes: () => Promise<void>;
  updateModFeeds: (feeds: ModFeed[]) => Promise<void>;
  openFolder: (path: string) => Promise<void>;
  openCacheFolder: () => Promise<void>;
  openLogsFolder: () => Promise<void>;
  openConfigFolder: () => Promise<void>;
  openDiagnosticsFolder: () => Promise<void>;
  openSavesFolder: (game: GameEntry) => Promise<void>;
  copyDiagnostics: (game: GameEntry) => Promise<void>;
  refreshCacheStats: () => Promise<void>;
}
