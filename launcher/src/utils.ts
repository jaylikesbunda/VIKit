import type { GameEntry, JobSnapshot, PrepareStatus, Resolution, RuntimeStatusEntry } from './types';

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

/** A session that compiled this many shaders in play is worth a warning. */
export const COMPILED_IN_PLAY_NOTICE = 20;

/**
 * The amber notice on the game page's Preparation panel, or null when nothing
 * needs saying (no checkpoint to judge, a preparation under way, or all fine).
 */
export function prepareNotice(game: GameEntry, status: PrepareStatus | null, preparing: boolean): string | null {
  if (!status || !status.supported || preparing) return null;
  if (status.tier !== 'none' && status.stale) {
    return 'Shaders were prepared for an older version. Run Full warm to avoid pauses.';
  }
  const compiled = game.lastSessionPipelines?.compiled ?? 0;
  if (compiled >= COMPILED_IN_PLAY_NOTICE) {
    return `${compiled} shaders compiled during your last session, causing pauses. Run Full warm.`;
  }
  if (status.tier === 'none' && !gameIsPrepared(game)) return null;
  if (status.tier !== 'full' || !status.complete) {
    return 'Only the essential shaders are prepared. Others compile during play and can cause short pauses.';
  }
  return null;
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
    shaders: 'Shader translation (diagnostic)',
    'warm-used': 'Essential pipeline warm (diagnostic)',
    'warm-full': 'Full pipeline warm (diagnostic)',
    'prepare-playable': 'First-time preparation · playable',
    'prepare-full': 'First-time preparation · full catalog',
    run: 'Game run',
  }[kind];
}

/** Whether the active runtime is the bundled `larp` runtime. */
export function isLarpActive(runtimes: RuntimeStatusEntry[]): boolean {
  if (runtimes.length === 0) {
    // Before the first runtime scan: the bundled runtime is the default.
    return true;
  }
  const active = runtimes.find((runtime) => runtime.isActive);
  return active?.capabilities.supportsLarp ?? true;
}

/** The output size a resolution choice stands for (auto: a 1080p example). */
export function resolutionPixels(resolution: Resolution): [number, number] {
  switch (resolution) {
    case '1080p':
      return [1920, 1080];
    case '1080p-1440p':
    case '1440p':
      return [2560, 1440];
    case '1664x936':
      return [1664, 936];
    case '4k':
      return [3840, 2160];
    case 'auto':
    default:
      return [1920, 1080];
  }
}

/** The title's own render ratios (`LARP_SCALING_MODE`), nearest first. */
export const TITLE_SCALE_CHOICES: Array<{ text: string; factor: number }> = [
  { text: '1/1', factor: 1 },
  { text: '1/2', factor: 0.5 },
  { text: '2/3', factor: 2 / 3 },
  { text: '3/4', factor: 0.75 },
  { text: '4/5', factor: 0.8 },
  { text: '5/6', factor: 5 / 6 },
  { text: '7/8', factor: 0.875 },
  { text: '9/10', factor: 0.9 },
  { text: '11/12', factor: 11 / 12 },
  { text: '14/15', factor: 14 / 15 },
  { text: '29/30', factor: 29 / 30 },
];

/** The title ratio closest to a percent (33..=100). */
export function titleScaleForPercent(percent: number): { text: string; factor: number } {
  const wanted = Math.min(100, Math.max(33, percent)) / 100;
  return TITLE_SCALE_CHOICES.reduce((best, choice) =>
    Math.abs(choice.factor - wanted) < Math.abs(best.factor - wanted) ? choice : best,
  );
}

/** A render size on the runtime's 16-pixel grid. */
export function scaledPixels(width: number, height: number, factor: number): [number, number] {
  const grid = (value: number) => Math.max(16, Math.round((value * factor) / 16) * 16);
  return [grid(width), grid(height)];
}

/**
 * The live Render Scale preview: `1920×1080 × 67% → 1280×720`. With no
 * upscaler the title's nearest listed ratio is shown, because that is what
 * `LARP_SCALING_MODE` accepts.
 */
export function renderScalePreview(
  resolution: Resolution,
  percent: number,
  presetFactor: number,
  upscalerOn: boolean,
): string {
  const [width, height] = resolutionPixels(resolution);
  const factor = upscalerOn
    ? (percent > 0 ? percent / 100 : presetFactor)
    : titleScaleForPercent(percent > 0 ? percent : presetFactor * 100).factor;
  const [renderWidth, renderHeight] = scaledPixels(width, height, factor);
  const shown = Math.round(factor * 100);
  return `${width}×${height} × ${shown}% → ${renderWidth}×${renderHeight}`;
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
