import type { GameEntry, JobSnapshot } from './types';

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null) return '—';
  if (bytes === 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  const index = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  const value = bytes / 1024 ** index;
  return `${value >= 10 || index === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[index]}`;
}

export function formatDuration(seconds: number | null | undefined): string {
  if (seconds == null) return '—';
  if (seconds < 60) return `${Math.round(seconds)}s`;
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.round((seconds % 3600) / 60);
  if (hours > 0) return `${hours}h ${minutes}m`;
  return `${minutes}m`;
}

export function formatDate(ts: number | null | undefined): string {
  if (!ts) return 'Never';
  return new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' }).format(ts * 1000);
}

export function formatEta(seconds: number | null | undefined): string {
  if (seconds == null) return '—';
  if (seconds < 60) return `${Math.ceil(seconds)}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ${Math.ceil(seconds % 60)}s`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

export function gameIsPrepared(game: GameEntry): boolean {
  return Boolean(game.preparedShadersAt && (game.preparedWarmUsedAt || game.preparedWarmFullAt));
}

export function activeJobsForGame(jobs: JobSnapshot[], gameId: string): JobSnapshot[] {
  return jobs.filter((job) => job.gameId === gameId && ['queued', 'running', 'cancelling', 'paused'].includes(job.status));
}

export function runningGameJob(jobs: JobSnapshot[], gameId: string): JobSnapshot | undefined {
  return jobs.find((job) => job.gameId === gameId && job.kind === 'run' && ['queued', 'running', 'cancelling'].includes(job.status));
}

export function activePrepareJob(jobs: JobSnapshot[], gameId: string): JobSnapshot | undefined {
  return jobs.find((job) => job.gameId === gameId && job.kind !== 'run' && ['queued', 'running', 'cancelling', 'paused'].includes(job.status));
}

export function latestJobForGame(jobs: JobSnapshot[], gameId: string): JobSnapshot | undefined {
  return [...jobs].sort((a, b) => b.createdAt - a.createdAt).find((job) => job.gameId === gameId);
}

export function jobKindLabel(kind: JobSnapshot['kind']): string {
  return {
    shaders: 'Shader translation',
    'warm-used': 'Used pipeline warm',
    'warm-full': 'Full pipeline warm',
    run: 'Game run',
  }[kind];
}

export function cacheStatus(game: GameEntry): string {
  if (gameIsPrepared(game)) return game.preparedWarmFullAt ? 'Fully warmed' : 'Ready';
  if (game.preparedShadersAt) return 'Shaders translated';
  return 'Not prepared';
}

export function monogram(title: string): string {
  const words = title.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return 'G';
  return words.slice(0, 2).map((word) => word[0]?.toUpperCase()).join('');
}

export function gradientFor(id: string): string {
  let hash = 0;
  for (let i = 0; i < id.length; i += 1) hash = (hash * 31 + id.charCodeAt(i)) >>> 0;
  const lift = 12 + (hash % 8);
  const lower = 7 + (hash % 5);
  return `linear-gradient(145deg, hsl(220 5% ${lift}%), hsl(220 4% ${lower}%) 72%, #0b0c0e)`;
}

export function clsx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

export function isExeMissing(game: GameEntry): boolean {
  return !game.exePath;
}
