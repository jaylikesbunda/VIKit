import type { LauncherActions } from '../actions';
import { Artwork } from '../components/Artwork';
import { Icon } from '../components/Icon';
import { LogDrawer } from '../components/LogDrawer';
import { ProgressBar } from '../components/ProgressBar';
import { Button, PageHeader, Panel, StatusDot } from '../components/ui';
import type { CacheStats, GameEntry, JobSnapshot } from '../types';
import { formatBytes, formatDate, formatEta, jobKindLabel } from '../utils';

interface Props {
  jobs: JobSnapshot[];
  logs: Record<string, string[]>;
  cacheStats: CacheStats | null;
  games: GameEntry[];
  actions: LauncherActions;
}

const live = ['queued', 'running', 'cancelling', 'paused'];
const statusRank: Record<string, number> = { running: 0, cancelling: 1, paused: 2, queued: 3 };
const kindRank: Record<string, number> = {
  'prepare-playable': 0,
  'prepare-full': 0,
  shaders: 1,
  'warm-used': 2,
  'warm-full': 2,
  run: 3,
};

export function Downloads({ jobs, logs, cacheStats, games, actions }: Props) {
  const active = jobs
    .filter((job) => job.kind !== 'run' && live.includes(job.status))
    .sort((a, b) => (statusRank[a.status] ?? 9) - (statusRank[b.status] ?? 9) || (kindRank[a.kind] ?? 9) - (kindRank[b.kind] ?? 9));
  const [current, ...queued] = active;
  const finished = jobs.filter((job) => !live.includes(job.status)).slice(0, 12);
  const gameFor = (job: JobSnapshot) => games.find((g) => g.id === job.gameId);
  const usedPct = cacheStats?.diskTotalBytes && cacheStats.diskFreeBytes != null ? 100 - (cacheStats.diskFreeBytes / cacheStats.diskTotalBytes) * 100 : null;

  return (
    <div className="h-full overflow-y-auto px-8 py-7">
      <PageHeader title="Downloads" subtitle="Offline preparation: translate referenced shaders, compile native pipelines, and checkpoint every completed blob. Pause and resume are cache-safe.">
        <Button size="sm" variant="ghost" icon="folder" onClick={actions.openCacheFolder}>Cache</Button>
        <Button size="sm" variant="ghost" icon="terminal" onClick={actions.openLogsFolder}>Logs</Button>
      </PageHeader>

      {current ? (() => {
        const game = gameFor(current);
        return (
          <section className="overflow-hidden rounded-lg border border-white/[0.06] bg-ink-900">
            <div className="flex gap-5 p-5">
              <Artwork path={game?.heroPath ?? game?.coverPath ?? null} title={current.gameTitle} seed={current.gameId} className="aspect-video w-56 shrink-0 rounded-md" />
              <div className="flex min-w-0 flex-1 flex-col">
                <div className="flex items-start justify-between gap-4">
                  <div className="min-w-0">
                    <div className="text-[11px] font-semibold uppercase tracking-[0.08em] text-mist-500">{current.status === 'paused' ? 'Paused' : 'In progress'}</div>
                    <h2 className="mt-1 truncate text-lg font-semibold text-mist-50">{current.gameTitle}</h2>
                    <div className="text-sm text-mist-400">{jobKindLabel(current.kind)} · {current.phase}</div>
                  </div>
                  <div className="flex gap-2">
                    {current.status === 'running' && <Button icon="pause" onClick={() => actions.pauseJob(current)}>Pause</Button>}
                    {current.status === 'paused' && <Button variant="primary" icon="play" onClick={() => actions.resumeJob(current)}>Resume</Button>}
                    <Button variant="danger" disabled={current.status === 'cancelling'} onClick={() => actions.stopJob(current)}>
                      {current.status === 'cancelling' ? 'Stopping…' : 'Cancel'}
                    </Button>
                  </div>
                </div>
                <div className="mt-auto pt-4">
                  <div className="mb-2 flex items-end justify-between text-xs text-mist-400">
                    <span className="text-2xl font-semibold tabular-nums text-mist-50">{current.progress.percent != null ? `${Math.round(current.progress.percent)}%` : '-'}</span>
                    <span className="flex gap-5 tabular-nums">
                      <span>{current.progress.current}{current.progress.total ? ` / ${current.progress.total}` : ''} items</span>
                      <span>{current.progress.speedPerSecond ? `${current.progress.speedPerSecond.toFixed(1)}/s` : '-'}</span>
                      <span>ETA {formatEta(current.progress.etaSeconds)}</span>
                    </span>
                  </div>
                  <ProgressBar className="h-1.5" percent={current.progress.percent} indeterminate={current.status === 'running' && current.progress.percent == null} />
                  {(current.kind === 'prepare-playable' || current.kind === 'prepare-full') && (
                    <div className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-[11px] tabular-nums text-mist-500">
                      <span>compiled {current.progress.compiled}</span>
                      <span>cached {current.progress.cached}</span>
                      <span>aliases saved {current.progress.aliased}</span>
                      <span className={current.progress.failed ? 'text-red-300' : ''}>failed {current.progress.failed}</span>
                    </div>
                  )}
                </div>
              </div>
            </div>
            {current.error && <div className="mx-5 mb-4 rounded-md bg-red-400/10 px-3 py-2 text-sm text-red-200">{current.error}</div>}
            <div className="border-t border-white/[0.05] p-4"><LogDrawer job={current} lines={logs[current.id] ?? current.logTail} /></div>
          </section>
        );
      })() : (
        <section className="flex items-center gap-4 rounded-lg border border-white/[0.06] bg-ink-900 p-6">
          <div className="flex h-10 w-10 items-center justify-center rounded-md bg-white/[0.05] text-mist-400"><Icon name="downloads" width={18} height={18} /></div>
          <div>
            <div className="text-sm font-medium text-mist-100">Nothing downloading</div>
            <div className="text-xs text-mist-500">Prepare a game from the library to translate shaders and warm pipelines.</div>
          </div>
        </section>
      )}

      <div className="mt-6 grid gap-5 xl:grid-cols-[minmax(0,1fr)_300px]">
        <div className="space-y-5">
          <Panel title={`Up next${queued.length ? ` · ${queued.length}` : ''}`} bodyClass="p-0">
            {queued.length === 0 ? <div className="px-4 py-5 text-center text-xs text-mist-500">Queue is empty</div> : queued.map((job) => <Row key={job.id} job={job} game={gameFor(job)} actions={actions} />)}
          </Panel>
          {finished.length > 0 && (
            <Panel title="Completed" bodyClass="p-0">
              {finished.map((job) => <Row key={job.id} job={job} game={gameFor(job)} actions={actions} />)}
            </Panel>
          )}
        </div>
        <Panel title="Storage">
          <div className="text-2xl font-semibold tabular-nums text-mist-50">{formatBytes(cacheStats?.sizeBytes)}</div>
          <div className="text-xs text-mist-500">cache · {cacheStats?.fileCount ?? 0} files</div>
          {usedPct != null && <ProgressBar className="mt-4" percent={usedPct} />}
          <div className="mt-2 flex justify-between text-xs text-mist-500"><span>{formatBytes(cacheStats?.diskFreeBytes)} free</span><span>of {formatBytes(cacheStats?.diskTotalBytes)}</span></div>
          <div className="mt-4 truncate font-mono text-[11px] text-mist-500" title={cacheStats?.cacheDir}>{cacheStats?.cacheDir ?? '-'}</div>
        </Panel>
      </div>
    </div>
  );
}

function Row({ job, game, actions }: { job: JobSnapshot; game?: GameEntry; actions: LauncherActions }) {
  const isLive = live.includes(job.status);
  return (
    <div className="flex items-center gap-3 border-b border-white/[0.04] px-4 py-2.5 last:border-0">
      <Artwork path={game?.coverPath ?? null} title={job.gameTitle} seed={job.gameId} compact className="h-9 w-7 shrink-0 rounded-[3px]" />
      <div className="min-w-0 flex-1">
        <div className="truncate text-[13px] font-medium text-mist-100">{job.gameTitle}</div>
        <div className="truncate text-[11px] text-mist-500">{jobKindLabel(job.kind)}{job.error ? ` · ${job.error}` : ''}</div>
      </div>
      <span className="flex items-center gap-1.5 text-xs capitalize text-mist-400">
        <StatusDot tone={job.status === 'completed' ? 'ready' : job.status === 'failed' ? 'error' : job.status === 'running' ? 'busy' : 'idle'} />
        {job.status}
      </span>
      <span className="w-24 text-right text-[11px] text-mist-500">{formatDate(job.endedAt ?? job.createdAt)}</span>
      {isLive && <Button size="sm" variant="ghost" onClick={() => actions.stopJob(job)}>Cancel</Button>}
    </div>
  );
}
