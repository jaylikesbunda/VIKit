import type { JobSnapshot } from '../types';
import { clsx } from '../utils';
import { Icon } from './Icon';
import { Logo } from './Logo';

export type NavKey = 'home' | 'library' | 'downloads' | 'mods' | 'settings';

const items: Array<{ key: NavKey; label: string }> = [
  { key: 'home', label: 'Home' },
  { key: 'library', label: 'Library' },
  { key: 'downloads', label: 'Downloads' },
  { key: 'mods', label: 'Mods' },
  { key: 'settings', label: 'Settings' },
];

interface Props {
  nav: NavKey;
  onNavigate: (nav: NavKey) => void;
  downloadCount: number;
  jobs: JobSnapshot[];
  search: string;
  onSearch: (value: string) => void;
  onAdd: () => void;
}

export function NavBar({ nav, onNavigate, downloadCount, jobs, search, onSearch, onAdd }: Props) {
  const active = jobs.find((job) => job.kind !== 'run' && ['running', 'queued', 'paused', 'cancelling'].includes(job.status));
  return (
    <header className="flex h-14 shrink-0 items-center gap-8 border-b border-white/[0.05] bg-ink-925 px-5">
      <Logo size={20} />
      <nav className="flex h-full items-stretch gap-1">
        {items.map((item) => {
          const on = nav === item.key;
          return (
            <button
              key={item.key}
              type="button"
              data-nav={item.key}
              onClick={() => onNavigate(item.key)}
              className={clsx(
                'relative flex items-center gap-2 px-3 text-[13px] font-semibold uppercase tracking-[0.06em] outline-none transition focus-visible:text-white',
                on ? 'text-white' : 'text-mist-500 hover:text-mist-200',
              )}
            >
              {item.label}
              {item.key === 'downloads' && downloadCount > 0 && <span className="rounded bg-white/[0.12] px-1.5 text-[10px] text-mist-100">{downloadCount}</span>}
              {on && <span className="absolute inset-x-3 bottom-0 h-[2px] rounded-full bg-white" />}
            </button>
          );
        })}
      </nav>

      <div className="ml-auto flex items-center gap-3">
        {active && (
          <button type="button" onClick={() => onNavigate('downloads')} className="flex h-8 items-center gap-2.5 rounded-md bg-white/[0.05] px-3 text-xs text-mist-300 transition hover:bg-white/[0.08]">
            <Icon name="downloads" width={14} height={14} />
            <span className="max-w-[140px] truncate">{active.gameTitle}</span>
            <span className="h-1 w-16 overflow-hidden rounded-full bg-white/[0.1]">
              <span className="block h-full bg-mist-100" style={{ width: `${active.progress.percent ?? 0}%` }} />
            </span>
            <span className="tabular-nums text-mist-400">{active.progress.percent != null ? `${Math.round(active.progress.percent)}%` : '…'}</span>
          </button>
        )}
        <div className="relative w-[260px]">
          <Icon name="search" className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-mist-500" width={15} height={15} />
          <input
            value={search}
            onChange={(event) => onSearch(event.target.value)}
            data-search-input
            placeholder="Search library"
            className="h-8 w-full rounded-md border border-transparent bg-white/[0.05] pl-9 pr-14 text-[13px] text-mist-100 outline-none transition placeholder:text-mist-500 hover:bg-white/[0.07] focus:border-white/15 focus:bg-ink-900"
          />
          <kbd className="pointer-events-none absolute right-2 top-1/2 -translate-y-1/2 rounded border border-white/[0.08] px-1.5 py-px text-[10px] text-mist-500">Ctrl K</kbd>
        </div>
        <button type="button" onClick={onAdd} title="Add game" className="flex h-8 w-8 items-center justify-center rounded-md bg-white/[0.07] text-mist-200 transition hover:bg-white/[0.12]"><Icon name="plus" width={16} height={16} /></button>
      </div>
    </header>
  );
}
