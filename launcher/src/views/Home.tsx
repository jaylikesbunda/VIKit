import type { LauncherActions } from '../actions';
import { Artwork } from '../components/Artwork';
import { Icon } from '../components/Icon';
import { PrimaryButton } from '../components/PrimaryButton';
import { Button } from '../components/ui';
import type { GameEntry, JobSnapshot } from '../types';
import { cacheStatus, formatDate, formatDuration } from '../utils';
import { CoverCard } from './Library';

interface Props {
  games: GameEntry[];
  jobs: JobSnapshot[];
  actions: LauncherActions;
  onOpenGame: (id: string) => void;
}

export function Home({ games, jobs, actions, onOpenGame }: Props) {
  const continueGame = [...games].filter((g) => g.lastPlayedAt).sort((a, b) => (b.lastPlayedAt ?? 0) - (a.lastPlayedAt ?? 0))[0] ?? games[0];
  const recent = [...games].filter((g) => g.id !== continueGame?.id).sort((a, b) => b.addedAt - a.addedAt).slice(0, 6);

  if (!continueGame) {
    return (
      <div className="flex h-full items-center justify-center overflow-y-auto p-8">
        <div className="w-full max-w-lg">
          <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-white/[0.05] text-mist-300"><Icon name="library" width={22} height={22} /></div>
          <h1 className="text-center text-xl font-semibold text-mist-50">Welcome</h1>
          <p className="mt-2 text-center text-sm text-mist-400">
            The launcher already carries the runtime, the D3D12 core and SDL3. Start with your own game dump.
          </p>
          <ol className="mt-6 space-y-3">
            <li className="flex gap-3 rounded-lg border border-white/[0.06] bg-ink-900/60 p-3">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-white/[0.07] text-[11px] font-semibold text-mist-200">1</span>
              <div className="min-w-0">
                <div className="text-sm text-mist-100">Add your game dump</div>
                <div className="mt-0.5 text-xs leading-5 text-mist-500">Point at the title's .exe or scan the dump folder. Nothing is uploaded.</div>
                <div className="mt-2 flex gap-2">
                  <Button size="sm" variant="primary" icon="plus" onClick={actions.addExecutable}>Add game</Button>
                  <Button size="sm" icon="folder" onClick={actions.scanFolder}>Scan folder</Button>
                </div>
              </div>
            </li>
            <li className="flex gap-3 rounded-lg border border-white/[0.06] bg-ink-900/60 p-3">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-white/[0.07] text-[11px] font-semibold text-mist-200">2</span>
              <div className="min-w-0">
                <div className="text-sm text-mist-100">Optional: attach a Title Pack</div>
                <div className="mt-0.5 text-xs leading-5 text-mist-500">A pack adds the title's shader rules and pipeline list. It is found automatically beside the game or under the launcher data folder.</div>
              </div>
            </li>
            <li className="flex gap-3 rounded-lg border border-white/[0.06] bg-ink-900/60 p-3">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-white/[0.07] text-[11px] font-semibold text-mist-200">3</span>
              <div className="min-w-0">
                <div className="text-sm text-mist-100">Prepare once, then Play</div>
                <div className="mt-0.5 text-xs leading-5 text-mist-500">Prepare translates shaders and pre-compiles the essential pipelines with visible progress. Play works too: the first launch compiles once and caches the result.</div>
              </div>
            </li>
          </ol>
        </div>
      </div>
    );
  }

  return (
    <div className="h-full overflow-y-auto px-8 py-7">
      <section className="group relative overflow-hidden rounded-lg ring-1 ring-white/[0.06]">
        <Artwork path={continueGame.heroPath ?? continueGame.coverPath} title={continueGame.title} seed={continueGame.id} wide className="aspect-[21/8] max-h-[440px] min-h-[300px] w-full" />
        <div className="absolute inset-0 bg-gradient-to-r from-ink-950/95 via-ink-950/55 to-transparent" />
        <div className="absolute inset-y-0 left-0 flex max-w-xl flex-col justify-end p-9">
          <div className="mb-3 text-[11px] font-semibold uppercase tracking-[0.12em] text-mist-400">Continue playing</div>
          <h1 className="text-[40px] font-bold leading-[1.05] tracking-[-0.03em] text-white">{continueGame.title}</h1>
          <div className="mt-3 flex flex-wrap items-center gap-x-4 gap-y-1 text-[13px] text-mist-300">
            <span className="flex items-center gap-1.5"><Icon name="clock" width={14} height={14} /> {formatDuration(continueGame.playtimeSeconds)} played</span>
            <span>Last played {formatDate(continueGame.lastPlayedAt)}</span>
            <span>{cacheStatus(continueGame)}</span>
          </div>
          <div className="mt-6 flex items-center gap-2">
            <PrimaryButton game={continueGame} jobs={jobs} actions={actions} large />
            <Button size="lg" onClick={() => onOpenGame(continueGame.id)}>View in library</Button>
          </div>
        </div>
      </section>

      <section className="mt-9">
        <div className="mb-4 flex items-center justify-between">
          <h2 className="text-[15px] font-semibold text-mist-100">Recently added</h2>
          <Button size="sm" variant="ghost" onClick={() => actions.navigate('library')}>View library <Icon name="chevronRight" width={14} height={14} /></Button>
        </div>
        <div className="grid grid-cols-[repeat(auto-fill,minmax(168px,1fr))] gap-x-5 gap-y-6">
          {recent.map((game) => <CoverCard key={game.id} game={game} jobs={jobs} actions={actions} onOpen={() => onOpenGame(game.id)} />)}
        </div>
      </section>
    </div>
  );
}
