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
  const recent = [...games].sort((a, b) => b.addedAt - a.addedAt).slice(0, 6);

  if (!continueGame) {
    return (
      <div className="flex h-full items-center justify-center p-8">
        <div className="max-w-sm text-center">
          <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-white/[0.05] text-mist-300"><Icon name="library" width={22} height={22} /></div>
          <h1 className="text-xl font-semibold text-mist-50">Welcome</h1>
          <p className="mt-2 text-sm text-mist-400">Add a game executable or scan a folder to build your library.</p>
          <div className="mt-5 flex justify-center gap-2">
            <Button variant="primary" icon="plus" onClick={actions.addExecutable}>Add game</Button>
            <Button icon="folder" onClick={actions.scanFolder}>Scan folder</Button>
          </div>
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
