import type { LauncherActions } from '../actions';
import type { GameEntry, JobSnapshot } from '../types';
import { activePrepareJob, clsx, gameIsPrepared, runningGameJob } from '../utils';
import { Icon, type IconName } from './Icon';

export function PrimaryButton({ game, jobs, actions, large = false, className }: { game: GameEntry; jobs: JobSnapshot[]; actions: LauncherActions; large?: boolean; className?: string }) {
  const running = runningGameJob(jobs, game.id);
  const preparing = activePrepareJob(jobs, game.id);
  const prepared = gameIsPrepared(game);

  let label = large ? 'One-click setup' : 'Prepare';
  let icon: IconName = 'downloads';
  let action = () => actions.prepare(game);
  let disabled = false;
  let muted = false;
  let pct: number | null = null;
  if (!game.exePath) {
    label = 'Locate';
    icon = 'folder';
    action = () => actions.locateExecutable(game);
  } else if (running) {
    label = running.status === 'cancelling' ? 'Stopping…' : 'Stop';
    icon = 'stop';
    muted = true;
    action = () => actions.stopJob(running);
    disabled = running.status === 'cancelling';
  } else if (preparing) {
    label = preparing.status === 'paused' ? 'Resume' : 'Pause';
    icon = preparing.status === 'paused' ? 'play' : 'pause';
    pct = preparing.progress.percent;
    action = () => (preparing.status === 'paused' ? actions.resumeJob(preparing) : actions.pauseJob(preparing));
  } else if (prepared) {
    label = 'Play';
    icon = 'play';
    action = () => actions.play(game);
  }

  return (
    <button
      type="button"
      disabled={disabled}
      onClick={action}
      className={clsx(
        'relative inline-flex items-center justify-center gap-2.5 overflow-hidden rounded-md font-semibold outline-none transition focus-visible:ring-2 focus-visible:ring-white/40 disabled:opacity-55',
        large ? 'h-12 min-w-[180px] px-8 text-[15px]' : 'h-9 min-w-[104px] px-4 text-sm',
        muted ? 'bg-white/[0.1] text-white hover:bg-white/[0.15]' : 'bg-mist-50 text-ink-950 hover:bg-white',
        className,
      )}
    >
      {pct != null && <span className="absolute inset-y-0 left-0 bg-black/[0.12] transition-[width]" style={{ width: `${pct}%` }} />}
      <Icon name={icon} width={large ? 18 : 15} height={large ? 18 : 15} className="relative" />
      <span className="relative">{label}{pct != null && ` · ${Math.round(pct)}%`}</span>
    </button>
  );
}
