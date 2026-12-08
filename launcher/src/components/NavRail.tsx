import type { JobSnapshot } from '../types';
import { clsx } from '../utils';
import { Icon } from './Icon';
import { Logo } from './Logo';
import { WindowControls } from './WindowControls';

export type NavKey = 'home' | 'library' | 'downloads' | 'mods' | 'settings';

const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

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
    <header
      data-tauri-drag-region
      className="relative flex h-[46px] shrink-0 select-none items-center gap-6 border-b border-white/[0.06] bg-ink-925 pl-4 pr-0"
    >
      <span data-tauri-drag-region className="flex items-center">
        <Logo size={24} />
      </span>
      <nav className="flex h-full items-stretch gap-0.5">
        {items.map((item) => {
          const on = nav === item.key;
          return (
            <button
              key={item.key}
              type="button"
              data-nav={item.key}
              data-no-drag
              onClick={() => onNavigate(item.key)}
              className={clsx(
                'relative flex items-center gap-2 px-3 text-[11.5px] font-semibold uppercase tracking-[0.08em] outline-none transition focus-visible:text-white',
                on ? 'text-white' : 'text-mist-500 hover:text-mist-200',
              )}
            >
              {item.label}
              {item.key === 'downloads' && downloadCount > 0 && <span className="rounded bg-white/[0.12] px-1.5 text-[10px] text-mist-100">{downloadCount}</span>}
              {on && <span className="absolute inset-x-3 bottom-0 h-[2px] rounded-full bg-gradient-to-r from-[#FF5F6D] to-[#7C4DFF]" />}
            </button>
          );
        })}
      </nav>

      <div className="ml-auto flex h-full items-center gap-2.5 pr-1">
        {active && (
          <button type="button" data-no-drag onClick={() => onNavigate('downloads')} className="flex h-8 items-center gap-2.5 rounded-md bg-white/[0.05] px-3 text-xs text-mist-300 transition hover:bg-white/[0.08]">
            <Icon name="downloads" width={14} height={14} />
            <span className="max-w-[140px] truncate">{active.gameTitle}</span>
            <span className="h-1 w-16 overflow-hidden rounded-full bg-white/[0.1]">
              <span className="block h-full bg-mist-100" style={{ width: `${active.progress.percent ?? 0}%` }} />
            </span>
            <span className="tabular-nums text-mist-400">{active.progress.percent != null ? `${Math.round(active.progress.percent)}%` : '…'}</span>
          </button>
        )}
        <div className="relative w-[236px]" data-no-drag>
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
        <button type="button" data-no-drag onClick={onAdd} title="Add game" className="flex h-8 w-8 items-center justify-center rounded-md bg-white/[0.07] text-mist-200 transition hover:bg-white/[0.12]"><Icon name="plus" width={16} height={16} /></button>
        {isTauri && <span className="mx-1 h-5 w-px bg-white/[0.07]" data-no-drag />}
        <WindowControls />
      </div>
    </header>
  );
}
