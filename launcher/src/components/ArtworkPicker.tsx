import { useEffect, useState } from 'react';
import type { LauncherActions } from '../actions';
import { api, errorText } from '../api';
import type { ArtworkKind, ArtworkOption, GameEntry } from '../types';
import { clsx } from '../utils';
import { Icon } from './Icon';
import { Button, IconButton } from './ui';

const kinds: Array<{ key: ArtworkKind; label: string; aspect: string; cols: string }> = [
  { key: 'cover', label: 'Cover', aspect: 'aspect-[2/3]', cols: 'grid-cols-5' },
  { key: 'hero', label: 'Background', aspect: 'aspect-[96/31]', cols: 'grid-cols-2' },
  { key: 'logo', label: 'Logo', aspect: 'aspect-[16/9]', cols: 'grid-cols-3' },
];

export function ArtworkPicker({ game, actions, onClose, initialKind = 'cover', hasGridKey }: { game: GameEntry; actions: LauncherActions; onClose: () => void; initialKind?: ArtworkKind; hasGridKey: boolean }) {
  const [kind, setKind] = useState<ArtworkKind>(initialKind);
  const [options, setOptions] = useState<ArtworkOption[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [applying, setApplying] = useState<string | null>(null);
  const meta = kinds.find((k) => k.key === kind)!;

  useEffect(() => {
    let cancelled = false;
    setOptions(null);
    setError(null);
    api.artworkOptions(game.id, kind).then((list) => { if (!cancelled) setOptions(list); }).catch((e) => { if (!cancelled) { setError(errorText(e)); setOptions([]); } });
    return () => { cancelled = true; };
  }, [game.id, kind]);

  useEffect(() => {
    const esc = (event: KeyboardEvent) => { if (event.key === 'Escape') onClose(); };
    window.addEventListener('keydown', esc);
    return () => window.removeEventListener('keydown', esc);
  }, [onClose]);

  const apply = async (option: ArtworkOption) => {
    setApplying(option.url);
    try { await actions.applyRemoteArtwork(game, kind, option.url); } finally { setApplying(null); }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex h-[80vh] w-full max-w-4xl flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-6 py-4">
          <div>
            <h2 className="text-base font-semibold text-mist-50">Artwork</h2>
            <p className="mt-0.5 text-xs text-mist-500">{game.title}</p>
          </div>
          <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
        </div>
        <div className="flex items-center justify-between gap-3 border-b border-white/[0.05] px-6">
          <div className="flex">
            {kinds.map((k) => (
              <button key={k.key} type="button" onClick={() => setKind(k.key)} className={clsx('relative h-11 px-4 text-[13px] font-medium transition', kind === k.key ? 'text-white' : 'text-mist-500 hover:text-mist-200')}>
                {k.label}
                {kind === k.key && <span className="absolute inset-x-4 bottom-0 h-[2px] rounded-full bg-white" />}
              </button>
            ))}
          </div>
          <Button size="sm" icon="folder" onClick={() => actions.setArtwork(game, kind)}>Choose file…</Button>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-6">
          {options == null ? (
            <div className={clsx('grid gap-3', meta.cols)}>
              {Array.from({ length: 10 }).map((_, i) => <div key={i} className={clsx('animate-pulse rounded-md bg-white/[0.04]', meta.aspect)} />)}
            </div>
          ) : options.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center text-center">
              <Icon name="image" width={28} height={28} className="text-mist-600" />
              <div className="mt-3 text-sm text-mist-300">{error ?? 'No online artwork found'}</div>
              <div className="mt-1 max-w-sm text-xs text-mist-500">
                {game.metadata?.steamAppId ? '' : 'Identify the game first to get store artwork. '}
                {hasGridKey ? '' : 'Add a SteamGridDB API key in Settings → General for many more options.'}
              </div>
            </div>
          ) : (
            <div className={clsx('grid gap-3', meta.cols)}>
              {options.map((option) => (
                <button key={option.url} type="button" disabled={applying != null} onClick={() => apply(option)} className={clsx('group relative overflow-hidden rounded-md bg-ink-800 ring-1 ring-white/[0.06] transition hover:ring-white/40 disabled:cursor-wait', meta.aspect, kind === 'logo' && 'bg-[repeating-conic-gradient(#1e2024_0%_25%,#24262b_0%_50%)] bg-[length:16px_16px] p-3')}>
                  <img src={option.thumb} alt="" loading="lazy" className={clsx('h-full w-full', kind === 'logo' ? 'object-contain' : 'object-cover')} draggable={false} />
                  <span className="absolute left-1.5 top-1.5 rounded bg-black/60 px-1.5 py-px text-[10px] text-mist-300 opacity-0 transition group-hover:opacity-100">{option.source}</span>
                  {applying === option.url && <span className="absolute inset-0 flex items-center justify-center bg-black/60 text-xs text-white">Applying…</span>}
                </button>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
