import { useEffect, useState } from 'react';
import type { LauncherActions } from '../actions';
import { api, errorText } from '../api';
import type { GameEntry, MetadataMatch } from '../types';
import { Icon } from './Icon';
import { Button, IconButton, Toggle, inputClass } from './ui';

export function IdentifyModal({ game, actions, onClose }: { game: GameEntry; actions: LauncherActions; onClose: () => void }) {
  const [query, setQuery] = useState(game.title);
  const [results, setResults] = useState<MetadataMatch[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [replaceArt, setReplaceArt] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);

  const search = async (term: string) => {
    if (!term.trim()) return;
    setResults(null);
    setError(null);
    try { setResults(await api.searchMetadata(term)); } catch (e) { setError(errorText(e)); setResults([]); }
  };

  useEffect(() => { void search(game.title); }, [game.title]);
  useEffect(() => {
    const esc = (event: KeyboardEvent) => { if (event.key === 'Escape') onClose(); };
    window.addEventListener('keydown', esc);
    return () => window.removeEventListener('keydown', esc);
  }, [onClose]);

  const pick = async (match: MetadataMatch) => {
    const key = `${match.source}:${match.appId}`;
    setBusy(key);
    try { await actions.fetchMetadata(game, match.appId, replaceArt, match.source); onClose(); } finally { setBusy(null); }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex max-h-[80vh] w-full max-w-lg flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-5 py-4">
          <div>
            <h2 className="text-base font-semibold text-mist-50">Identify game</h2>
            <p className="mt-0.5 text-xs text-mist-500">Match to Steam or SteamGridDB (title or SteamGridDB URL/ID) for details and artwork.</p>
          </div>
          <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
        </div>
        <form className="flex gap-2 px-5 pt-4" onSubmit={(e) => { e.preventDefault(); void search(query); }}>
          <div className="relative flex-1">
            <Icon name="search" width={15} height={15} className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-mist-500" />
            <input autoFocus value={query} onChange={(e) => setQuery(e.target.value)} className={`${inputClass} pl-9`} />
          </div>
          <Button type="submit">Search</Button>
        </form>
        <div className="min-h-[160px] flex-1 overflow-y-auto px-3 py-3">
          {results == null ? (
            <div className="space-y-1 px-2">{[0, 1, 2].map((i) => <div key={i} className="h-12 animate-pulse rounded-md bg-white/[0.04]" />)}</div>
          ) : results.length === 0 ? (
            <div className="px-2 py-8 text-center text-sm text-mist-500">{error ?? 'No matches'}</div>
          ) : results.map((match) => {
            const key = `${match.source}:${match.appId}`;
            return (
              <button key={key} type="button" disabled={busy != null} onClick={() => pick(match)} className="flex w-full items-center gap-3 rounded-md px-2 py-2 text-left transition hover:bg-white/[0.05] disabled:opacity-60">
                {match.thumb ? <img src={match.thumb} alt="" className="h-9 w-[86px] shrink-0 rounded-sm object-cover" /> : <span className="flex h-9 w-[86px] shrink-0 items-center justify-center rounded-sm bg-white/[0.05] text-[10px] font-medium uppercase tracking-wider text-mist-500">{match.source}</span>}
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13px] text-mist-100">{match.name}</span>
                  <span className="block text-[11px] text-mist-500">{match.source} · #{match.appId}</span>
                </span>
                <span className="text-xs text-mist-500">{busy === key ? 'Applying…' : 'Select'}</span>
              </button>
            );
          })}
        </div>
        <div className="border-t border-white/[0.06] bg-ink-925 px-5 py-3">
          <Toggle checked={replaceArt} onChange={setReplaceArt} label="Replace existing artwork" description="Otherwise only empty cover, background and logo slots are filled." />
        </div>
      </div>
    </div>
  );
}
