import { useCallback, useEffect, useMemo, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import { api, errorText } from './api';
import type { LauncherActions } from './actions';
import { NavBar, type NavKey } from './components/NavRail';
import type { CacheStats, GameEntry, HardwareInfo, JobLogEvent, JobSnapshot, LauncherConfig, RuntimeStatusEntry, VictoryStatus } from './types';
import { Home } from './views/Home';
import { Library } from './views/Library';
import { Downloads } from './views/Downloads';
import { Mods } from './views/Mods';
import { Settings } from './views/Settings';

function dirname(path: string): string {
  const index = Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/'));
  return index > 0 ? path.slice(0, index) : path;
}

export default function App() {
  const [config, setConfig] = useState<LauncherConfig | null>(null);
  const [jobs, setJobs] = useState<JobSnapshot[]>([]);
  const [logs, setLogs] = useState<Record<string, string[]>>({});
  const [cacheStats, setCacheStats] = useState<CacheStats | null>(null);
  const [hardware, setHardware] = useState<HardwareInfo | null>(null);
  const [victory, setVictory] = useState<VictoryStatus | null>(null);
  const [runtimes, setRuntimes] = useState<RuntimeStatusEntry[]>([]);
  const [nav, setNav] = useState<NavKey>('home');
  const [search, setSearch] = useState('');
  const [selectedGameId, setSelectedGameId] = useState<string | null>(null);
  const [toast, setToast] = useState<{ message: string; tone: 'info' | 'error' | 'success' } | null>(null);

  const notify = useCallback((message: string, tone: 'info' | 'error' | 'success' = 'info') => {
    setToast({ message, tone });
    window.setTimeout(() => setToast(null), tone === 'error' ? 6200 : 3600);
  }, []);

  const refreshCacheStats = useCallback(async () => {
    try { setCacheStats(await api.getCacheStats()); } catch { /* non-fatal */ }
  }, []);

  const refreshRuntimes = useCallback(async () => {
    try { setRuntimes(await api.listRuntimes()); } catch { /* non-fatal */ }
  }, []);

  useEffect(() => {
    Promise.allSettled([api.getConfig(), api.listJobs(), api.getCacheStats(), api.getHardwareInfo(), api.getVictoryStatus(), api.listRuntimes()]).then((results) => {
      const [cfg, jobList, cache, hw, bin, rts] = results;
      if (cfg.status === 'fulfilled') {
        setConfig(cfg.value);
        
      } else notify(errorText(cfg.reason), 'error');
      if (jobList.status === 'fulfilled') {
        setJobs(jobList.value);
        const initialLogs: Record<string, string[]> = {};
        for (const job of jobList.value) initialLogs[job.id] = job.logTail;
        setLogs(initialLogs);
      }
      if (cache.status === 'fulfilled') setCacheStats(cache.value);
      if (hw.status === 'fulfilled') setHardware(hw.value);
      if (bin.status === 'fulfilled') setVictory(bin.value);
      if (rts.status === 'fulfilled') setRuntimes(rts.value);
    });
  }, [notify]);

  useEffect(() => {
    const pendingJobs = new Map<string, JobSnapshot>();
    const pendingLogs = new Map<string, string[]>();
    const flush = () => {
      if (pendingJobs.size > 0) {
        const batch = Array.from(pendingJobs.values());
        pendingJobs.clear();
        setJobs((current) => {
          const map = new Map(current.map((j) => [j.id, j]));
          for (const item of batch) map.set(item.id, item);
          return Array.from(map.values()).sort((a, b) => b.createdAt - a.createdAt);
        });
      }
      if (pendingLogs.size > 0) {
        const batch = new Map(pendingLogs);
        pendingLogs.clear();
        setLogs((current) => {
          const next = { ...current };
          for (const [jobId, added] of batch) {
            const lines = [...(next[jobId] ?? []), ...added];
            next[jobId] = lines.slice(-500);
          }
          return next;
        });
      }
    };
    const timer = window.setInterval(flush, 150);

    const unlisteners: Array<Promise<() => void>> = [
      listen<JobSnapshot>('job-update', (event) => {
        pendingJobs.set(event.payload.id, event.payload);
      }),
      listen<JobLogEvent>('job-log', (event) => {
        const list = pendingLogs.get(event.payload.jobId);
        if (list) list.push(event.payload.line);
        else pendingLogs.set(event.payload.jobId, [event.payload.line]);
      }),
      listen('config-changed', () => {
        api.getConfig().then(setConfig).catch(() => undefined);
      }),
    ];
    return () => {
      window.clearInterval(timer);
      unlisteners.forEach((unlisten) => unlisten.then((fn) => fn()).catch(() => undefined));
    };
  }, []);

  const guarded = useCallback(async (work: () => Promise<void>) => {
    try { await work(); } catch (error) { notify(errorText(error), 'error'); }
  }, [notify]);

  const actions: LauncherActions = useMemo(() => ({
    navigate: setNav,
    notify,
    addExecutable: async () => guarded(async () => {
      const path = await open({ multiple: false, filters: [{ name: 'Windows executable', extensions: ['exe'] }] });
      if (typeof path !== 'string') return;
      const next = await api.addGame(path);
      setConfig(next);
      const added = next.games.find((game) => game.exePath === path) ?? next.games[next.games.length - 1];
      if (added) setSelectedGameId(added.id);
      setNav('library');
      notify('Game added', 'success');
      if (added && next.settings.autoFetchMetadata) {
        api.applyMetadata(added.id, null, true, false).then(setConfig).catch(() => undefined);
      }
    }),
    scanFolder: async () => guarded(async () => {
      const path = await open({ directory: true, multiple: false });
      if (typeof path !== 'string') return;
      notify('Scanning folder…');
      const candidates = await api.scanFolder(path);
      if (candidates.length === 0) {
        notify('No suitable executables found');
        return;
      }
      let added = 0;
      for (const candidate of candidates) {
        try {
          const next = await api.addGame(candidate.exePath, candidate.title);
          setConfig(next);
          added += 1;
        } catch (error) {
          if (!errorText(error).includes('already')) throw error;
        }
      }
      const next = await api.getConfig();
      setConfig(next);
      if (next.settings.autoFetchMetadata) {
        for (const game of next.games.filter((g) => !g.metadata?.fetchedAt)) {
          api.applyMetadata(game.id, null, true, false).then(setConfig).catch(() => undefined);
        }
      }
      if (next.games.length) setSelectedGameId(next.games[next.games.length - 1].id);
      setNav('library');
      notify(added ? `Added ${added} ${added === 1 ? 'game' : 'games'}` : 'All discovered executables were already in the library', 'success');
    }),
    prepare: async (game, full = false) => guarded(async () => {
      await api.prepareGame(game.id, full);
      setNav('downloads');
      notify(full ? 'Full preparation queued' : 'Preparation queued', 'success');
    }),
    play: async (game, noMods = false) => guarded(async () => {
      await api.playGame(game.id, noMods);
      notify(
        noMods
          ? `Preparing, then starting ${game.title} (vanilla)`
          : `Preparing, then starting ${game.title}`,
        'success',
      );
      setNav('downloads');
    }),
    locateExecutable: async (game) => guarded(async () => {
      const path = await open({ multiple: false, filters: [{ name: 'Windows executable', extensions: ['exe'] }] });
      if (typeof path !== 'string') return;
      const next = await api.upsertGame({ ...game, exePath: path, gameDir: dirname(path) });
      setConfig(next);
      notify('Executable updated', 'success');
    }),
    stopJob: async (job) => guarded(async () => {
      const updated = await api.cancelJob(job.id);
      setJobs((current) => [updated, ...current.filter((j) => j.id !== updated.id)].sort((a, b) => b.createdAt - a.createdAt));
    }),
    pauseJob: async (job) => guarded(async () => {
      const updated = await api.pauseJob(job.id);
      setJobs((current) => [updated, ...current.filter((j) => j.id !== updated.id)].sort((a, b) => b.createdAt - a.createdAt));
    }),
    resumeJob: async (job) => guarded(async () => {
      const updated = await api.resumeJob(job.id);
      setJobs((current) => [updated, ...current.filter((j) => j.id !== updated.id)].sort((a, b) => b.createdAt - a.createdAt));
    }),
    updateGame: async (game) => guarded(async () => {
      const next = await api.upsertGame(game);
      setConfig(next);
      notify('Game settings saved', 'success');
    }),
    removeGame: async (game) => guarded(async () => {
      if (!window.confirm(`Remove ${game.title} from the library? Game files are not touched.`)) return;
      const next = await api.removeGame(game.id);
      setConfig(next);
      if (selectedGameId === game.id) setSelectedGameId(next.games[0]?.id ?? null);
      notify('Game removed', 'success');
    }),
    setArtwork: async (game, kind) => guarded(async () => {
      const path = await open({ multiple: false, filters: [{ name: 'Image', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif', 'bmp', 'svg'] }] });
      if (typeof path !== 'string') return;
      const next = await api.setArtwork(game.id, kind, path);
      setConfig(next);
      notify('Artwork updated', 'success');
    }),
    applyRemoteArtwork: async (game, kind, url) => guarded(async () => {
      setConfig(await api.applyRemoteArtwork(game.id, kind, url));
      notify('Artwork updated', 'success');
    }),
    fetchMetadata: async (game, appId, replaceArtwork, source) => guarded(async () => {
      notify(`Fetching details for ${game.title}…`);
      setConfig(await api.applyMetadata(game.id, appId, true, replaceArtwork, source));
      notify('Details updated', 'success');
    }),
    updateSettings: async (settings) => {
      try {
        const next = await api.updateSettings(settings);
        setConfig(next);
        setVictory(await api.getVictoryStatus());
        await refreshRuntimes();
        await refreshCacheStats();
        notify('Settings saved', 'success');
        return true;
      } catch (error) {
        notify(errorText(error), 'error');
        return false;
      }
    },
    upsertRuntime: async (runtime) => {
      try {
        const next = await api.upsertRuntime(runtime);
        setConfig(next);
        await refreshRuntimes();
        notify(`Saved runtime "${runtime.name}"`, 'success');
        return true;
      } catch (error) {
        notify(errorText(error), 'error');
        return false;
      }
    },
    removeRuntime: async (runtimeId) => guarded(async () => {
      const next = await api.removeRuntime(runtimeId);
      setConfig(next);
      await refreshRuntimes();
      notify('Runtime removed', 'success');
    }),
    setActiveRuntime: async (runtimeId) => guarded(async () => {
      await api.setActiveRuntime(runtimeId);
      const next = await api.getConfig();
      setConfig(next);
      await refreshRuntimes();
      notify('Active runtime updated', 'success');
    }),
    refreshRuntimes,
    updateModFeeds: async (feeds) => guarded(async () => {
      const next = await api.updateModFeeds(feeds);
      setConfig(next);
      notify('Mod sources updated', 'success');
    }),
    openFolder: async (path) => guarded(async () => { await api.openFolder(path); }),
    openCacheFolder: async () => guarded(async () => { await api.openCacheFolder(); }),
    openLogsFolder: async () => guarded(async () => { await api.openLogsFolder(); }),
    openConfigFolder: async () => guarded(async () => { await api.openConfigFolder(); }),
    openDiagnosticsFolder: async () => guarded(async () => { await api.openDiagnosticsFolder(); }),
    openSavesFolder: async (game) => guarded(async () => { await api.openSavesFolder(game.id); }),
    copyDiagnostics: async (game) => guarded(async () => {
      const text = await api.copyDiagnostics(game.id);
      try {
        await navigator.clipboard.writeText(text);
        notify('Diagnostics copied to the clipboard', 'success');
      } catch {
        notify('Could not copy automatically; export the diagnostics bundle instead', 'error');
      }
    }),
    refreshCacheStats,
  }), [guarded, notify, refreshCacheStats, refreshRuntimes, selectedGameId]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      const editing = target?.tagName === 'INPUT' || target?.tagName === 'TEXTAREA' || target?.tagName === 'SELECT';
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault();
        (document.querySelector('[data-search-input]') as HTMLInputElement | null)?.focus();
        return;
      }
      if (event.altKey && ['1', '2', '3', '4', '5'].includes(event.key)) {
        event.preventDefault();
        setNav((['home', 'library', 'downloads', 'mods', 'settings'] as NavKey[])[Number(event.key) - 1]);
        return;
      }
      if (editing || nav !== 'library' || !config) return;
      if (!filteredGames.length) return;
      const index = filteredGames.findIndex((game) => game.id === selectedGameId);
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        const delta = event.key === 'ArrowDown' ? 1 : -1;
        const next = filteredGames[Math.max(0, Math.min(filteredGames.length - 1, index + delta))];
        if (next) {
          setSelectedGameId(next.id);
          document.querySelector(`[data-game-id="${next.id}"]`)?.scrollIntoView({ block: 'nearest' });
        }
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  const filteredGames = useMemo(() => {
    const games = config?.games ?? [];
    const query = search.trim().toLowerCase();
    if (!query) return games;
    return games.filter((game) => game.title.toLowerCase().includes(query));
  }, [config, search]);

  const openGame = (id: string) => { setSelectedGameId(id); setNav('library'); };
  const downloadCount = jobs.filter((job) => job.kind !== 'run' && ['queued', 'running', 'cancelling', 'paused'].includes(job.status)).length;

  const onSearch = (value: string) => {
    setSearch(value);
    if (value.trim() && nav !== 'library') setNav('library');
  };

  return (
    <div className="flex h-screen flex-col overflow-hidden bg-ink-950 text-mist-100">
      <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
        <NavBar nav={nav} onNavigate={setNav} downloadCount={downloadCount} jobs={jobs} search={search} onSearch={onSearch} onAdd={actions.addExecutable} />
        <div className="min-h-0 flex-1 overflow-hidden">
          {!config ? (
            <div className="flex h-full items-center justify-center text-mist-500">Loading…</div>
          ) : nav === 'home' ? (
            <Home games={config.games} jobs={jobs} actions={actions} onOpenGame={openGame} />
          ) : nav === 'library' ? (
            <Library games={filteredGames} jobs={jobs} logs={logs} settings={config.settings} runtimes={runtimes} selectedGameId={selectedGameId} onSelectGame={setSelectedGameId} actions={actions} />
          ) : nav === 'downloads' ? (
            <Downloads jobs={jobs} logs={logs} cacheStats={cacheStats} games={config.games} actions={actions} />
          ) : nav === 'mods' ? (
            <Mods games={config.games} modFeeds={config.settings.modFeeds} selectedGameId={selectedGameId} onSelectGame={setSelectedGameId} actions={actions} />
          ) : (
            <Settings settings={config.settings} hardware={hardware} cacheStats={cacheStats} victory={victory} runtimes={runtimes} actions={actions} />
          )}
        </div>
      </div>
      {toast && (
        <div className={`animate-fade-in fixed bottom-5 right-5 z-50 flex items-center gap-2.5 rounded-md border border-white/[0.08] bg-ink-800 px-4 py-2.5 text-[13px] text-mist-100 shadow-soft`}>
          <span className={`h-1.5 w-1.5 rounded-full ${toast.tone === 'error' ? 'bg-red-400' : toast.tone === 'success' ? 'bg-emerald-400' : 'bg-mist-400'}`} />
          {toast.message}
        </div>
      )}
    </div>
  );
}
