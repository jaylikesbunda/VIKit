import { useCallback, useEffect, useMemo, useState } from 'react';
import type { LauncherActions } from '../actions';
import { api, errorText } from '../api';
import { Artwork } from '../components/Artwork';
import { ArtworkPicker } from '../components/ArtworkPicker';
import { GameSettingsModal } from '../components/GameSettingsModal';
import { IdentifyModal } from '../components/IdentifyModal';
import { LocalImage } from '../components/LocalImage';
import { Icon } from '../components/Icon';
import { LogDrawer } from '../components/LogDrawer';
import { PrimaryButton } from '../components/PrimaryButton';
import { ProgressBar } from '../components/ProgressBar';
import { Button, IconButton, Menu, Panel, StatusDot } from '../components/ui';
import { UpscalerAlert } from '../components/UpscalerAlert';
import type { ArtworkKind, GameEntry, GameModsSnapshot, GlobalSettings, JobSnapshot, ModEntry, PrepareStatus, RuntimeStatusEntry } from '../types';
import { activePrepareJob, cacheStatus, clsx, formatDate, formatDuration, gameIsPrepared, latestJobForGame, prepareNotice, runningGameJob } from '../utils';

interface Props {
  games: GameEntry[];
  jobs: JobSnapshot[];
  logs: Record<string, string[]>;
  settings: GlobalSettings;
  runtimes: RuntimeStatusEntry[];
  selectedGameId: string | null;
  onSelectGame: (id: string | null) => void;
  actions: LauncherActions;
}

type Sort = 'recent' | 'alpha' | 'added';

export function Library({ games, jobs, logs, settings, runtimes, selectedGameId, onSelectGame, actions }: Props) {
  const [sort, setSort] = useState<Sort>('recent');
  const sorted = useMemo(() => {
    const list = [...games];
    if (sort === 'alpha') list.sort((a, b) => a.title.localeCompare(b.title));
    else if (sort === 'added') list.sort((a, b) => b.addedAt - a.addedAt);
    else list.sort((a, b) => (b.lastPlayedAt ?? 0) - (a.lastPlayedAt ?? 0) || a.title.localeCompare(b.title));
    return list;
  }, [games, sort]);
  const selected = games.find((game) => game.id === selectedGameId) ?? null;

  return (
    <div className="grid h-full min-h-0 grid-cols-[264px_minmax(0,1fr)]">
      <aside className="flex min-h-0 flex-col border-r border-white/[0.05] bg-ink-925/60">
        <button
          type="button"
          onClick={() => onSelectGame(null)}
          className={clsx('mx-2 mt-2 flex h-9 items-center gap-2.5 rounded-md px-3 text-[13px] font-medium transition', !selected ? 'bg-white/[0.08] text-white' : 'text-mist-300 hover:bg-white/[0.04]')}
        >
          <Icon name="grid" width={15} height={15} /> Library home
        </button>
        <div className="flex items-center justify-between px-5 pb-1.5 pt-4">
          <span className="text-[11px] font-semibold uppercase tracking-[0.08em] text-mist-500">Games · {games.length}</span>
          <select value={sort} onChange={(e) => setSort(e.target.value as Sort)} className="h-6 rounded bg-transparent pl-1 text-[11px] text-mist-400 outline-none hover:text-mist-100" style={{ backgroundPosition: 'right 2px center' }}>
            <option value="recent">Recent</option><option value="alpha">A–Z</option><option value="added">Added</option>
          </select>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-3" data-game-list>
          {sorted.map((game) => {
            const on = game.id === selected?.id;
            const prep = activePrepareJob(jobs, game.id);
            const run = runningGameJob(jobs, game.id);
            return (
              <button
                key={game.id}
                type="button"
                data-game-id={game.id}
                onClick={() => onSelectGame(game.id)}
                className={clsx('flex h-9 w-full items-center gap-2.5 rounded-md px-2 text-left outline-none transition focus-visible:ring-2 focus-visible:ring-white/25', on ? 'bg-white/[0.08]' : 'hover:bg-white/[0.04]')}
              >
                <Artwork path={game.coverPath} title={game.title} seed={game.id} compact className="h-6 w-[18px] shrink-0 rounded-[2px]" />
                <span className={clsx('min-w-0 flex-1 truncate text-[13px]', on ? 'text-white' : gameIsPrepared(game) ? 'text-mist-200' : 'text-mist-400')}>{game.title}</span>
                {run ? <span className="text-[10px] font-semibold uppercase tracking-wider text-emerald-300/90">Running</span> : prep ? <span className="text-[11px] text-mist-400">{prep.progress.percent != null ? `${Math.round(prep.progress.percent)}%` : '…'}</span> : null}
              </button>
            );
          })}
          {games.length === 0 && <div className="px-3 py-6 text-center text-xs text-mist-500">No matching games</div>}
        </div>
        <div className="grid grid-cols-2 gap-1.5 border-t border-white/[0.05] p-2">
          <Button size="sm" variant="ghost" icon="plus" onClick={actions.addExecutable}>Add game</Button>
          <Button size="sm" variant="ghost" icon="folder" onClick={actions.scanFolder}>Scan folder</Button>
        </div>
      </aside>

      {selected ? (
        <GameDetail key={selected.id} game={selected} jobs={jobs} logs={logs} settings={settings} runtimes={runtimes} actions={actions} />
      ) : (
        <Collection games={sorted} jobs={jobs} actions={actions} onOpen={onSelectGame} />
      )}
    </div>
  );
}

function Collection({ games, jobs, actions, onOpen }: { games: GameEntry[]; jobs: JobSnapshot[]; actions: LauncherActions; onOpen: (id: string) => void }) {
  const [filter, setFilter] = useState<'all' | 'ready' | 'pending'>('all');
  const shown = games.filter((g) => filter === 'all' || (filter === 'ready' ? gameIsPrepared(g) : !gameIsPrepared(g)));

  if (games.length === 0) {
    return (
      <main className="flex items-center justify-center p-8">
        <div className="max-w-sm text-center">
          <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-white/[0.05] text-mist-300"><Icon name="library" width={22} height={22} /></div>
          <h1 className="text-xl font-semibold text-mist-50">Your library is empty</h1>
          <p className="mt-2 text-sm text-mist-400">Add a game executable or scan a folder to get started.</p>
          <div className="mt-5 flex justify-center gap-2">
            <Button variant="primary" icon="plus" onClick={actions.addExecutable}>Add game</Button>
            <Button icon="folder" onClick={actions.scanFolder}>Scan folder</Button>
          </div>
        </div>
      </main>
    );
  }

  return (
    <main className="min-h-0 overflow-y-auto px-8 py-7">
      <section>
        <div className="mb-4 flex items-center justify-between gap-3">
          <h2 className="text-[13px] font-semibold text-mist-200">All games <span className="ml-1 font-normal text-mist-500">{shown.length}</span></h2>
          <div className="flex rounded-md bg-white/[0.04] p-0.5">
            {(['all', 'ready', 'pending'] as const).map((key) => (
              <button key={key} type="button" onClick={() => setFilter(key)} className={clsx('h-7 rounded px-3 text-xs font-medium transition', filter === key ? 'bg-white/[0.1] text-white' : 'text-mist-400 hover:text-mist-100')}>
                {key === 'all' ? 'All' : key === 'ready' ? 'Ready to play' : 'Needs preparing'}
              </button>
            ))}
          </div>
        </div>
        <div className="grid grid-cols-[repeat(auto-fill,minmax(168px,1fr))] gap-x-5 gap-y-6">
          {shown.map((game) => <CoverCard key={game.id} game={game} jobs={jobs} actions={actions} onOpen={() => onOpen(game.id)} />)}
        </div>
      </section>
    </main>
  );
}

export function CoverCard({ game, jobs, actions, onOpen }: { game: GameEntry; jobs: JobSnapshot[]; actions: LauncherActions; onOpen: () => void }) {
  const prep = activePrepareJob(jobs, game.id);
  const ready = gameIsPrepared(game);
  return (
    <div className="group">
      <div className="relative overflow-hidden rounded-md ring-1 ring-white/[0.06] transition group-hover:-translate-y-0.5 group-hover:ring-white/20">
        <button type="button" onClick={onOpen} className="block w-full outline-none" aria-label={`Open ${game.title}`}>
          <Artwork path={game.coverPath} title={game.title} seed={game.id} className="aspect-[3/4]" />
        </button>
        <div className="pointer-events-none absolute inset-0 bg-black/0 transition group-hover:bg-black/30" />
        <button
          type="button"
          onClick={() => (ready ? actions.play(game) : actions.prepare(game))}
          className="absolute bottom-3 left-1/2 flex h-9 -translate-x-1/2 translate-y-2 items-center gap-2 rounded-md bg-mist-50 px-4 text-xs font-semibold text-ink-950 opacity-0 shadow-soft transition group-hover:translate-y-0 group-hover:opacity-100"
        >
          <Icon name={ready ? 'play' : 'downloads'} width={13} height={13} /> {ready ? 'Play' : 'Prepare'}
        </button>
        {prep && <ProgressBar className="absolute inset-x-0 bottom-0 rounded-none" percent={prep.progress.percent} indeterminate={prep.status === 'running' && prep.progress.percent == null} />}
      </div>
      <button type="button" onClick={onOpen} className="mt-2.5 block w-full text-left">
        <div className="truncate text-[13px] font-medium text-mist-100">{game.title}</div>
        <div className="mt-0.5 flex items-center gap-1.5 text-[11px] text-mist-500">
          <StatusDot tone={prep ? 'busy' : ready ? 'ready' : 'idle'} />
          {prep ? prep.phase : cacheStatus(game)}
        </div>
      </button>
    </div>
  );
}

function GameDetail({ game, jobs, logs, settings, runtimes, actions }: { game: GameEntry; jobs: JobSnapshot[]; logs: Record<string, string[]>; settings: GlobalSettings; runtimes: RuntimeStatusEntry[]; actions: LauncherActions }) {
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [identifyOpen, setIdentifyOpen] = useState(false);
  const [artKind, setArtKind] = useState<ArtworkKind | null>(null);
  const meta = game.metadata;
  const prep = activePrepareJob(jobs, game.id);
  const job = prep ?? latestJobForGame(jobs, game.id);
  const [prepStatus, setPrepStatus] = useState<PrepareStatus | null>(null);
  useEffect(() => {
    let current = true;
    api.prepareStatus(game.id).then((status) => { if (current) setPrepStatus(status); }).catch(() => { if (current) setPrepStatus(null); });
    return () => { current = false; };
  }, [game.id, game.preparedWarmUsedAt, game.preparedWarmFullAt, game.lastPlayedAt, prep?.id, prep?.status]);
  const notice = prepareNotice(game, prepStatus, Boolean(prep));

  const effectiveRuntime = (game.runtimeOverride
    ? runtimes.find((r) => r.id === game.runtimeOverride)
    : runtimes.find((r) => r.isActive)) ?? runtimes[0];
  const profile = game.profileOverride ?? settings.profile;
  const effectiveUpscaler = game.upscalerOverride ?? settings.upscaler;
  const effectiveFgMode = game.frameGenModeOverride ?? settings.frameGenMode;
  const isLarp = effectiveRuntime?.capabilities.supportsLarp ?? true;
  const resolution = game.resolutionOverride ?? settings.resolution;
  const preset = game.dlssModeOverride ?? settings.dlssMode;
  const refresh = game.displayRefreshOverride ?? settings.displayRefresh;
  const multiplier = game.frameGenMultiplierOverride ?? settings.frameGenMultiplier;
  const rows: Array<[string, string, boolean]> = isLarp
    ? [
        ['Runtime', effectiveRuntime?.name ?? 'Default', game.runtimeOverride != null],
        ['Console profile', profile === 'auto' ? 'Auto' : profile === 'series-s' ? 'Series S' : 'Series X', game.profileOverride != null],
        ['Output', resLabel(resolution), game.resolutionOverride != null],
        ['Refresh', refresh && refresh !== 60 ? `${refresh} Hz` : 'Auto (60 Hz)', game.displayRefreshOverride != null],
        ['Upscaler', upscalerLabel(effectiveUpscaler, preset), game.upscalerOverride != null || game.dlssModeOverride != null],
        ['Frame generation', effectiveFgMode === 'off' ? 'Off' : `${fgLabel(effectiveFgMode, false)} (${effectiveFgMode === 'fsr' ? 2 : multiplier}x)`, game.frameGenModeOverride != null || game.frameGenMultiplierOverride != null],
        ['Reflex', (game.reflexModeOverride ?? settings.reflexMode) === 'boost' ? 'On + Boost' : (game.reflexModeOverride ?? settings.reflexMode) === 'on' ? 'On' : 'Off', game.reflexModeOverride != null],
        ['FPS cap', (game.fpsCapOverride ?? settings.fpsCap) ? `${game.fpsCapOverride ?? settings.fpsCap} fps` : 'Uncapped', game.fpsCapOverride != null],
        ['Texture detail', ({ full: 'Full', 'one-level-down': '1 level down', 'two-levels-down': '2 levels down' } as Record<string, string>)[game.textureDetailOverride ?? settings.textureDetail] ?? 'Full', game.textureDetailOverride != null],
        ['Card budget', (game.cardBudgetMbOverride ?? settings.cardBudgetMb) ? `${game.cardBudgetMbOverride ?? settings.cardBudgetMb} MB` : 'Auto (VRAM − 2 GiB)', game.cardBudgetMbOverride != null],
        ['Performance overlay', (game.perfHudOverride ?? settings.perfHud) ? 'On (F9)' : 'Off', game.perfHudOverride != null],
      ]
    : [
        ['Runtime', effectiveRuntime?.name ?? 'Default', game.runtimeOverride != null],
        ['Console profile', profile === 'auto' ? 'Auto' : profile === 'series-s' ? 'Series S' : 'Series X', game.profileOverride != null],
        ['Resolution', resLabel(resolution), game.resolutionOverride != null],
        ['FPS cap', (game.fpsCapOverride ?? settings.fpsCap) ? `${game.fpsCapOverride ?? settings.fpsCap} fps` : 'Uncapped', game.fpsCapOverride != null],
        ['Ray tracing', rtLabel(game.rayTracingOverride ?? settings.rayTracing), game.rayTracingOverride != null],
        ['Upscaler', upscalerLabel(effectiveUpscaler, preset), game.upscalerOverride != null || game.dlssModeOverride != null],
        ['Frame generation', fgLabel(effectiveFgMode, game.frameGenOverride ?? settings.frameGen), game.frameGenModeOverride != null || game.frameGenOverride != null],
        ['In-game menu', (game.menuOverride ?? settings.menu) ? 'On' : 'Off', game.menuOverride != null],
      ];

  const steps = [
    { label: 'Translate shaders', at: game.preparedShadersAt, kind: 'shaders' },
    { label: 'Warm used pipelines', at: game.preparedWarmUsedAt, kind: 'warm-used' },
    { label: 'Warm full pipeline library', at: game.preparedWarmFullAt, kind: 'warm-full', optional: true },
  ];

  return (
    <main className="h-full min-h-0 overflow-y-auto">
      <div className="group/hero relative h-[min(46vh,420px)] min-h-[280px] overflow-hidden">
        <Artwork path={game.heroPath ?? game.coverPath} title={game.title} seed={game.id} wide className="absolute inset-0 h-full w-full" />
        <div className="absolute inset-0 bg-gradient-to-t from-ink-950 via-ink-950/30 to-transparent" />
        <button type="button" onClick={() => setArtKind('hero')} className="absolute right-5 top-5 flex h-8 items-center gap-2 rounded-md bg-black/50 px-3 text-xs font-medium text-mist-100 opacity-0 transition hover:bg-black/70 group-hover/hero:opacity-100">
          <Icon name="image" width={14} height={14} /> Change background
        </button>
        <div className="absolute bottom-7 left-8 right-8">
          {game.logoPath ? (
            <LocalImage path={game.logoPath} alt={game.title} className="max-h-[120px] max-w-[440px] object-contain object-left drop-shadow-[0_4px_18px_rgba(0,0,0,0.6)]" fallback={<Title text={game.title} />} />
          ) : <Title text={game.title} />}
        </div>
      </div>

      <div className="sticky top-0 z-20 border-y border-white/[0.05] bg-ink-900/95 backdrop-blur-sm">
        <div className="flex items-center gap-8 px-8 py-4">
          <PrimaryButton game={game} jobs={jobs} actions={actions} large />
          <Stat icon="clock" label="Play time" value={formatDuration(game.playtimeSeconds)} />
          <Stat icon="refresh" label="Last played" value={formatDate(game.lastPlayedAt)} />
          <Stat icon="layers" label="Cache" value={prep ? prep.phase : cacheStatus(game)} />
          <div className="ml-auto flex items-center gap-2">
            <IconButton size="lg" icon="mods" label="Manage mods" onClick={() => actions.navigate('mods')} />
            <IconButton size="lg" icon="folder" label="Browse local files" onClick={() => actions.openFolder(game.gameDir)} />
            <IconButton size="lg" icon="gear" label="Properties" onClick={() => setSettingsOpen(true)} />
            <Menu
              trigger={(toggle) => <IconButton size="lg" icon="more" label="More" onClick={toggle} />}
              items={[
                { label: 'Play without mods', icon: 'play', onClick: () => actions.play(game, true) },
                'divider',
                { label: 'Full pipeline warm', icon: 'layers', onClick: () => actions.prepare(game, true) },
                { label: 'Identify game…', icon: 'search', onClick: () => setIdentifyOpen(true) },
                { label: 'Change artwork…', icon: 'image', onClick: () => setArtKind('cover') },
                ...((meta?.steamAppId || meta?.sgdbGameId) ? [{ label: 'Refresh details', icon: 'refresh' as const, onClick: () => actions.fetchMetadata(game, meta.steamAppId ?? meta.sgdbGameId ?? null, false, meta.steamAppId ? 'Steam' : 'SteamGridDB') }] : []),
                'divider',
                { label: 'Remove from library', icon: 'trash', danger: true, onClick: () => actions.removeGame(game) },
              ]}
            />
          </div>
        </div>
      </div>

      <div className="grid gap-5 px-8 py-6 xl:grid-cols-[minmax(0,1fr)_320px]">
        <div className="min-w-0 space-y-5">
          <UpscalerAlert upscaler={effectiveUpscaler} frameGenMode={effectiveFgMode} isLarp={isLarp} />
          {job && job.status === 'failed' && !prep && (
            <Panel title="Launch failed">
              <p className="text-[13px] leading-6 text-red-200">{job.error ?? 'The runtime exited with an error.'}</p>
              <p className="mt-1 text-xs leading-5 text-mist-500">The shader and pipeline cache is safe. Open the log for the last lines, jump to the saves folder, or copy a diagnostics summary for a bug report.</p>
              <div className="mt-3 flex flex-wrap gap-2">
                <Button size="sm" icon="terminal" onClick={actions.openLogsFolder}>Open log</Button>
                <Button size="sm" icon="folder" onClick={() => actions.openSavesFolder(game)}>Open saves</Button>
                <Button size="sm" icon="copy" onClick={() => actions.copyDiagnostics(game)}>Copy diagnostics</Button>
              </div>
              <div className="mt-3"><LogDrawer job={job} lines={logs[job.id] ?? job.logTail} defaultOpen /></div>
            </Panel>
          )}
          {meta ? (
            <Panel title="About" action={<Button size="sm" variant="ghost" icon="refresh" onClick={() => actions.fetchMetadata(game, meta.steamAppId ?? meta.sgdbGameId ?? null, false, meta.steamAppId ? 'Steam' : 'SteamGridDB')}>Refresh</Button>}>
              {meta.description ? <p className="text-[13.5px] leading-6 text-mist-300">{meta.description}</p> : <p className="text-[13px] text-mist-500">No description yet. Edit properties to add one.</p>}
              <dl className="mt-4 grid grid-cols-2 gap-x-6 gap-y-3 text-[13px] xl:grid-cols-4">
                <Fact label="Developer" value={meta.developers.join(', ')} />
                <Fact label="Publisher" value={meta.publishers.join(', ')} />
                <Fact label="Release date" value={meta.releaseDate ?? ''} />
                <Fact label="Genre" value={meta.genres.slice(0, 3).join(', ')} />
              </dl>
            </Panel>
          ) : (
            <div className="flex items-center gap-4 rounded-lg border border-dashed border-white/[0.08] px-5 py-4">
              <Icon name="info" width={18} height={18} className="shrink-0 text-mist-500" />
              <div className="flex-1 text-[13px] text-mist-400">No details yet. Identify this game to fetch its description and artwork.</div>
              <Button size="sm" icon="search" onClick={() => setIdentifyOpen(true)}>Identify game</Button>
            </div>
          )}
          <Panel title="Preparation" action={!prep && <Button size="sm" variant={notice ? 'primary' : 'ghost'} icon="layers" onClick={() => actions.prepare(game, true)}>Full warm</Button>}>
            {notice && (
              <div role="status" className="mb-4 flex items-start gap-3 rounded-lg border border-amber-400/25 bg-amber-500/10 px-3.5 py-2.5 text-[13px] leading-5 text-amber-100">
                <Icon name="info" width={16} height={16} className="mt-0.5 shrink-0 text-amber-300" />
                <span>{notice}</span>
              </div>
            )}
            {prep && (
              <div className="mb-4 rounded-md bg-white/[0.03] p-3.5">
                <div className="flex items-center justify-between text-sm">
                  <span className="font-medium text-mist-100">{prep.status === 'paused' ? 'Paused' : prep.phase}</span>
                  <span className="text-xs text-mist-400">{prep.progress.current}{prep.progress.total ? ` / ${prep.progress.total}` : ''}{prep.progress.percent != null && ` · ${Math.round(prep.progress.percent)}%`}</span>
                </div>
                <ProgressBar className="mt-2.5" percent={prep.progress.percent} indeterminate={prep.status === 'running' && prep.progress.percent == null} />
              </div>
            )}
            <ol className="space-y-1">
              {steps.map((step, index) => {
                const done = Boolean(step.at);
                const activeStep = prep?.kind === step.kind;
                return (
                  <li key={step.kind} className="flex items-center gap-3 rounded-md px-1 py-2">
                    <span className={clsx('flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[11px] font-semibold', done ? 'bg-emerald-400/15 text-emerald-300' : activeStep ? 'bg-white/[0.12] text-white' : 'bg-white/[0.05] text-mist-500')}>
                      {done ? <Icon name="check" width={13} height={13} strokeWidth={2.4} /> : index + 1}
                    </span>
                    <span className="flex-1 text-sm text-mist-200">{step.label}{step.optional && <span className="ml-2 text-xs text-mist-500">optional</span>}</span>
                    <span className="text-xs text-mist-500">{done ? formatDate(step.at) : activeStep ? 'In progress' : 'Pending'}</span>
                  </li>
                );
              })}
            </ol>
            {job && <div className="mt-4"><LogDrawer job={job} lines={logs[job.id] ?? job.logTail} /></div>}
          </Panel>
        </div>

        <div className="space-y-5">
          <LibraryModsPanel game={game} actions={actions} />
          <Panel title="Launch configuration" bodyClass="p-0">
            <dl className="divide-y divide-white/[0.04]">
              {rows.map(([label, value, custom]) => (
                <div key={label} className="flex items-center justify-between px-4 py-2.5 text-[13px]">
                  <dt className="text-mist-400">{label}</dt>
                  <dd className="flex items-center gap-2 font-medium text-mist-100">{value}{custom && <span className="rounded bg-white/[0.07] px-1.5 py-px text-[10px] font-medium text-mist-300">Custom</span>}</dd>
                </div>
              ))}
            </dl>
          </Panel>
          <Panel title="Installation">
            <div className="text-[11px] font-medium text-mist-500">Executable</div>
            <div className="mt-1 break-all font-mono text-[11px] leading-[18px] text-mist-300">{game.exePath || 'Not set'}</div>
            <div className="mt-3 flex gap-1.5">
              <Button size="sm" variant="ghost" onClick={() => actions.locateExecutable(game)}>Locate executable…</Button>
            </div>
          </Panel>
          <button type="button" onClick={() => setArtKind('cover')} className="group/cover relative block w-full overflow-hidden rounded-lg ring-1 ring-white/[0.06] hover:ring-white/20">
            <Artwork path={game.coverPath} title={game.title} seed={game.id} className="aspect-[3/4]" />
            <span className="absolute bottom-3 left-1/2 -translate-x-1/2 rounded-md bg-black/60 px-3 py-1.5 text-xs text-mist-100 opacity-0 transition group-hover/cover:opacity-100">Change cover</span>
          </button>
        </div>
      </div>
      {identifyOpen && <IdentifyModal game={game} actions={actions} onClose={() => setIdentifyOpen(false)} />}
      {artKind && <ArtworkPicker game={game} actions={actions} initialKind={artKind} hasGridKey={Boolean(settings.steamgriddbKey)} onClose={() => setArtKind(null)} />}
      {settingsOpen && <GameSettingsModal game={game} runtimes={runtimes} settings={settings} onClose={() => setSettingsOpen(false)} onSave={actions.updateGame} />}
    </main>
  );
}

function LibraryModsPanel({ game, actions }: { game: GameEntry; actions: LauncherActions }) {
  const [snap, setSnap] = useState<GameModsSnapshot | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);

  const load = useCallback(() => {
    api.getGameMods(game.id).then(setSnap).catch(() => undefined);
  }, [game.id]);

  useEffect(() => {
    load();
  }, [load]);

  const toggle = async (mod: ModEntry) => {
    setBusyId(mod.id);
    try {
      if (mod.kind === 'archive') {
        if (mod.enabled) {
          await api.restoreArchiveBackups(game.id);
        } else {
          const variant = mod.activeVariant ?? mod.variants[0];
          if (variant) await api.applyArchiveMod(game.id, mod.id, variant);
        }
        load();
      } else {
        setSnap(await api.toggleMod(game.id, mod.id, !mod.enabled));
      }
    } catch (error) {
      actions.notify(errorText(error), 'error');
    } finally {
      setBusyId(null);
    }
  };

  const mods = snap?.mods ?? [];
  const activeCount = mods.filter((m) => m.enabled).length;
  const shown = mods.slice(0, 4);

  return (
    <Panel
      title={
        <span className="flex items-center gap-2">
          Mods
          {activeCount > 0 && (
            <span className="rounded bg-emerald-400/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
              {activeCount} active
            </span>
          )}
        </span>
      }
      bodyClass="p-0"
    >
      {shown.length === 0 ? (
        <div className="px-4 py-4 text-xs leading-5 text-mist-400">
          No mods installed yet. Add a mod or browse GitHub to customize this game.
        </div>
      ) : (
        <div className="divide-y divide-white/[0.04]">
          {shown.map((mod) => (
            <div key={mod.id} className="flex items-center justify-between gap-3 px-4 py-2.5">
              <div className="min-w-0 flex-1">
                <div className="truncate text-[13px] font-medium text-mist-100">{mod.name}</div>
                {mod.activeVariant && (
                  <div className="text-[11px] capitalize text-mist-500">{mod.activeVariant}</div>
                )}
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={mod.enabled}
                disabled={busyId !== null}
                onClick={() => toggle(mod)}
                className={clsx(
                  'relative h-5 w-9 shrink-0 rounded-full transition',
                  mod.enabled ? 'bg-emerald-400' : 'bg-white/[0.12]',
                  busyId === mod.id && 'opacity-50',
                )}
              >
                <span className={clsx('absolute top-0.5 h-4 w-4 rounded-full transition-all', mod.enabled ? 'left-[18px] bg-ink-950' : 'left-0.5 bg-mist-200')} />
              </button>
            </div>
          ))}
        </div>
      )}
      <div className="flex items-center justify-between border-t border-white/[0.05] px-4 py-2.5 text-xs">
        <button type="button" onClick={() => actions.navigate('mods')} className="text-mist-400 transition hover:text-white">
          Browse mods
        </button>
        <button type="button" onClick={() => actions.navigate('mods')} className="font-medium text-mist-200 transition hover:text-white">
          {mods.length > 0 ? `Manage my ${mods.length} ${mods.length === 1 ? 'mod' : 'mods'}` : 'Add mod'}
        </button>
      </div>
    </Panel>
  );
}

function Title({ text }: { text: string }) {
  return <h1 className="max-w-3xl text-[44px] font-bold leading-[1.05] tracking-[-0.03em] text-white drop-shadow-[0_2px_12px_rgba(0,0,0,0.5)]">{text}</h1>;
}

function Fact({ label, value }: { label: string; value: string }) {
  if (!value) return null;
  return <div className="min-w-0"><dt className="text-[11px] text-mist-500">{label}</dt><dd className="mt-0.5 truncate text-mist-100" title={value}>{value}</dd></div>;
}

function Stat({ icon, label, value }: { icon: 'clock' | 'refresh' | 'layers'; label: string; value: string }) {
  return (
    <div className="hidden min-w-0 items-center gap-3 lg:flex">
      <Icon name={icon} width={18} height={18} className="shrink-0 text-mist-500" />
      <div className="min-w-0">
        <div className="text-[10px] font-semibold uppercase tracking-[0.08em] text-mist-500">{label}</div>
        <div className="truncate text-[13px] font-medium text-mist-100">{value}</div>
      </div>
    </div>
  );
}

function resLabel(value: GlobalSettings['resolution']) {
  return { auto: 'Auto', '1080p': '1080p', '1080p-1440p': '1080p → 1440p', '1440p': '1440p', '1664x936': '1664×936', '4k': '4K' }[value];
}
function rtLabel(value: GlobalSettings['rayTracing']) {
  return { auto: 'Console default', off: 'Off', 'rt-trace': 'RT Trace', 'rt-bvh-aperture': 'RT + BVH', 'rt-dxr': 'Native DXR' }[value];
}
function dlssLabel(value: GlobalSettings['dlssMode']) {
  return { off: 'Off', dlaa: 'DLAA', quality: 'Quality', balanced: 'Balanced', performance: 'Performance', 'ultra-performance': 'Ultra Performance' }[value];
}
function upscalerLabel(backend: GlobalSettings['upscaler'], mode: GlobalSettings['dlssMode']) {
  if (backend === 'off') return mode === 'off' ? 'Off' : `DLSS (${dlssLabel(mode)})`;
  const name = backend === 'auto' ? 'Auto' : backend === 'fsr' ? 'FSR 3.1/4' : 'DLSS';
  return mode === 'off' ? `${name} (Quality)` : `${name} (${dlssLabel(mode)})`;
}
function fgLabel(mode: GlobalSettings['frameGenMode'], legacy: boolean) {
  if (mode === 'fsr') return 'AMD FSR 3.1 FG';
  if (mode === 'dlss-sm86') return 'NVIDIA DLSS FG (SM86 backend)';
  if (mode === 'dlss' || legacy) return 'NVIDIA DLSS FG';
  return 'Off';
}
