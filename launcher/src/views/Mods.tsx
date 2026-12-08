import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { open } from '@tauri-apps/plugin-dialog';
import type { LauncherActions } from '../actions';
import { api, errorText } from '../api';
import { Artwork } from '../components/Artwork';
import { Icon } from '../components/Icon';
import { Button, IconButton, Menu, StatusDot, Toggle, inputClass, labelClass, selectClass } from '../components/ui';
import type { CatalogMod, GameEntry, GameModsSnapshot, ModEntry, ModFeed, ModKind, ModPreflight, ModPreflightAction, ModPreflightCategory, UltrawideOptions } from '../types';
import { clsx, formatBytes } from '../utils';

interface Props {
  games: GameEntry[];
  modFeeds: ModFeed[];
  selectedGameId: string | null;
  onSelectGame: (id: string | null) => void;
  actions: LauncherActions;
}

interface PreflightRequest {
  gameId: string;
  title: string;
  action: ModPreflightAction;
  commit?: () => Promise<void>;
  commitLabel?: string;
}

type CategoryKey = 'all' | 'gameplay' | 'script' | 'display' | 'appearance';

const CATEGORIES: Array<{ key: CategoryKey; label: string; kind?: ModKind }> = [
  { key: 'all', label: 'All mods' },
  { key: 'gameplay', label: 'Gameplay', kind: 'viper' },
  { key: 'script', label: 'Scripts', kind: 'script-hook' },
  { key: 'display', label: 'Display & UI', kind: 'proxy' },
  { key: 'appearance', label: 'Models & Textures', kind: 'archive' },
];

const kindDisplay: Record<ModKind, { label: string; subtitle: string; tone: string; category: CategoryKey }> = {
  viper: { label: 'Gameplay', subtitle: 'Gameplay plugin', tone: 'bg-purple-400/15 text-purple-300', category: 'gameplay' },
  'script-hook': { label: 'Scripts', subtitle: 'Script plugin', tone: 'bg-amber-400/15 text-amber-300', category: 'script' },
  proxy: { label: 'Display & UI', subtitle: 'Ultrawide, FOV & resolution', tone: 'bg-sky-400/15 text-sky-300', category: 'display' },
  archive: { label: 'Models & Textures', subtitle: 'Character or world asset mod', tone: 'bg-emerald-400/15 text-emerald-300', category: 'appearance' },
  v1: { label: 'Gameplay', subtitle: 'VIKit format v1 mod', tone: 'bg-purple-400/15 text-purple-200', category: 'gameplay' },
};

export function Mods({ games, modFeeds, selectedGameId, onSelectGame, actions }: Props) {
  const activeGame = useMemo(
    () => games.find((g) => g.id === selectedGameId) ?? games[0] ?? null,
    [games, selectedGameId],
  );
  const [subTab, setSubTab] = useState<'installed' | 'browse'>('installed');
  const [category, setCategory] = useState<CategoryKey>('all');
  const [statusFilter, setStatusFilter] = useState<'all' | 'enabled' | 'disabled'>('all');
  const [installedSearch, setInstalledSearch] = useState('');
  const [snapshot, setSnapshot] = useState<GameModsSnapshot | null>(null);
  const [catalogMods, setCatalogMods] = useState<CatalogMod[]>([]);
  const [catalogErrors, setCatalogErrors] = useState<string[]>([]);
  const [catalogLoading, setCatalogLoading] = useState(false);
  const [browseQuery, setBrowseQuery] = useState('');
  const [githubPreview, setGithubPreview] = useState<CatalogMod | null>(null);
  const [sourcesOpen, setSourcesOpen] = useState(false);
  const [busyMessage, setBusyMessage] = useState<string | null>(null);
  const [operationError, setOperationError] = useState<string | null>(null);
  const [preflight, setPreflight] = useState<PreflightRequest | null>(null);
  const [dragging, setDragging] = useState(false);
  const [variantChoice, setVariantChoice] = useState<Record<string, string>>({});
  const [v1SettingsTarget, setV1SettingsTarget] = useState<ModEntry | null>(null);
  const [viperConfigTarget, setViperConfigTarget] = useState<{ stem: string; name: string; hasCustomUi: boolean } | null>(null);
  const [ultrawideOpen, setUltrawideOpen] = useState(false);

  const refresh = useCallback(async () => {
    if (!activeGame) {
      setSnapshot(null);
      return;
    }
    try {
      const next = await api.getGameMods(activeGame.id);
      setSnapshot(next);
      setVariantChoice((prev) => {
        const updated = { ...prev };
        for (const m of next.mods) {
          if (m.kind === 'archive' && (m.activeVariant || !updated[m.id])) {
            updated[m.id] = m.activeVariant ?? m.variants[0] ?? '';
          }
        }
        return updated;
      });
    } catch (error) {
      actions.notify(errorText(error), 'error');
    }
  }, [activeGame, actions]);

  useEffect(() => {
    refresh();
  }, [refresh]);

  const loadCatalog = useCallback(async () => {
    setCatalogLoading(true);
    try {
      const res = await api.fetchModCatalog();
      setCatalogMods(res.mods);
      setCatalogErrors(res.errors);
    } catch (error) {
      actions.notify(errorText(error), 'error');
    } finally {
      setCatalogLoading(false);
    }
  }, [actions]);

  useEffect(() => {
    if (subTab === 'browse') loadCatalog();
  }, [subTab, modFeeds, loadCatalog]);

  const installPaths = useCallback(async (paths: string[]) => {
    if (!activeGame || paths.length === 0) return;
    setBusyMessage(paths.length === 1 ? 'Installing mod…' : `Installing ${paths.length} mods…`);
    try {
      let latest: GameModsSnapshot | null = null;
      for (const path of paths) {
        latest = await api.importModAny(activeGame.id, path);
      }
      if (latest) setSnapshot(latest);
      actions.notify(paths.length === 1 ? 'Mod installed' : `Installed ${paths.length} mods`, 'success');
      setSubTab('installed');
    } catch (error) {
      actions.notify(errorText(error), 'error');
    } finally {
      setBusyMessage(null);
    }
  }, [activeGame, actions]);

  useEffect(() => {
    if (!activeGame || !('__TAURI_INTERNALS__' in window)) return;
    let active = true;
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        if (!active) return;
        if (event.payload.type === 'enter' || event.payload.type === 'over') {
          setDragging(true);
        } else if (event.payload.type === 'leave') {
          setDragging(false);
        } else if (event.payload.type === 'drop') {
          setDragging(false);
          installPaths(event.payload.paths);
        }
      })
      .then((fn) => { unlisten = fn; })
      .catch(() => undefined);
    return () => {
      active = false;
      unlisten?.();
    };
  }, [activeGame, installPaths]);

  if (!activeGame) {
    return (
      <div className="flex h-full items-center justify-center p-8">
        <div className="max-w-sm text-center">
          <div className="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-white/[0.06] text-mist-200">
            <Icon name="mods" width={22} height={22} />
          </div>
          <h1 className="text-xl font-semibold text-mist-50">No managed games yet</h1>
          <p className="mt-2 text-sm text-mist-400">Add a game to your library first, then manage and browse mods for each game here.</p>
          <div className="mt-5 flex justify-center gap-2">
            <Button variant="primary" icon="plus" onClick={actions.addExecutable}>Add game</Button>
          </div>
        </div>
      </div>
    );
  }

  const runBusy = async (label: string, work: () => Promise<void>) => {
    setBusyMessage(label);
    setOperationError(null);
    try {
      await work();
    } catch (error) {
      setOperationError(errorText(error));
      await refresh();
    } finally {
      setBusyMessage(null);
    }
  };

  const addModFile = async () => {
    const selected = await open({
      multiple: true,
      filters: [{ name: 'Mods (.zip, .dll, .asi)', extensions: ['zip', 'dll', 'asi', 'toml', 'html', 'json'] }],
    });
    if (!selected) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    await installPaths(paths);
  };

  const addModFolder = async () => {
    const selected = await open({ directory: true, multiple: false });
    if (typeof selected !== 'string') return;
    await installPaths([selected]);
  };

  const reviewChange = (title: string, action: ModPreflightAction, commit?: () => Promise<void>, commitLabel?: string) => {
    if (busyMessage) return;
    setPreflight({ gameId: activeGame.id, title, action, commit, commitLabel });
  };

  const toggleMod = (mod: ModEntry, enabled: boolean) => {
    const variant = mod.kind === 'archive' && enabled ? variantChoice[mod.id] || mod.variants[0] : undefined;
    const title = `${enabled ? 'Enable' : 'Disable'} ${mod.name}${variant ? ` (${variant})` : ''}`;
    reviewChange(title, { kind: 'toggle', modId: mod.id, enabled, variant }, () => runBusy(`${title}…`, async () => {
      if (mod.kind === 'archive') {
        if (enabled && variant) await api.applyArchiveMod(activeGame.id, mod.id, variant);
        else if (!enabled) await api.disableArchiveMod(activeGame.id, mod.id);
        else throw new Error('Choose an archive variant before enabling this mod.');
        await refresh();
      } else {
        setSnapshot(await api.toggleMod(activeGame.id, mod.id, enabled));
      }
    }));
  };

  const changeArchiveVariant = (mod: ModEntry, variant: string) => {
    if (!mod.enabled) {
      setVariantChoice((prev) => ({ ...prev, [mod.id]: variant }));
      return;
    }
    if (variant === mod.activeVariant) return;
    reviewChange(`Switch ${mod.name} to ${variant}`, { kind: 'toggle', modId: mod.id, enabled: true, variant }, () => runBusy(`Switching ${mod.name}…`, async () => {
      await api.applyArchiveMod(activeGame.id, mod.id, variant);
      await refresh();
    }));
  };

  const remove = (mod: ModEntry) => {
    reviewChange(`Remove ${mod.name}`, { kind: 'toggle', modId: mod.id, enabled: false }, () => runBusy(`Removing ${mod.name}…`, async () => {
      setSnapshot(await api.removeMod(activeGame.id, mod.id));
      actions.notify(`Removed ${mod.name}`, 'success');
    }), 'Remove mod');
  };

  const exportDiagnostics = async () => {
    await runBusy('Creating troubleshooting report…', async () => {
      await api.exportDiagnosticsBundle(activeGame.id);
      actions.notify('Troubleshooting report saved in Logs folder', 'success');
      await actions.openLogsFolder();
    });
  };

  const moveMod = (modId: string, direction: -1 | 1) => {
    const ids = mods.map((m) => m.id);
    const idx = ids.indexOf(modId);
    const target = idx + direction;
    if (idx < 0 || target < 0 || target >= ids.length) return;
    [ids[idx], ids[target]] = [ids[target], ids[idx]];
    const commit = () => runBusy('Updating load order…', async () => {
      setSnapshot(await api.reorderMods(activeGame.id, ids));
    });
    const activeOrder = (order: string[]) => order.filter((id) => mods.some((m) => m.id === id && m.enabled && m.kind === 'archive')).join('|');
    if (activeOrder(ids) === activeOrder(mods.map((m) => m.id))) void commit();
    else reviewChange('Change archive load order', { kind: 'reorder', orderedIds: ids }, commit);
  };

  const bulkToggle = (enabled: boolean) => {
    reviewChange(enabled ? 'Enable all mods' : 'Disable all mods', { kind: 'bulk', enabled }, () => runBusy(enabled ? 'Enabling all mods…' : 'Disabling all mods…', async () => {
      setSnapshot(await api.setAllModsEnabled(activeGame.id, enabled));
      actions.notify(enabled ? 'All mods enabled' : 'All mods disabled', 'success');
    }));
  };

  const createProfile = async () => {
    const name = window.prompt('New mod profile name (e.g. Story, Testing, Vanilla):');
    if (!name || !name.trim()) return;
    await runBusy(`Saving profile "${name.trim()}"…`, async () => {
      setSnapshot(await api.saveModProfile(activeGame.id, name.trim()));
      actions.notify(`Saved profile "${name.trim()}"`, 'success');
    });
  };

  const switchProfile = (name: string) => {
    if (name === snapshot?.activeProfile) return;
    reviewChange(`Switch to profile "${name}"`, { kind: 'profile', name }, () => runBusy(`Switching to profile "${name}"…`, async () => {
      setSnapshot(await api.switchModProfile(activeGame.id, name));
      actions.notify(`Active profile: ${name}`, 'success');
    }));
  };

  const deleteActiveProfile = async () => {
    if (!snapshot || snapshot.activeProfile === 'Default') return;
    if (!window.confirm(`Delete profile "${snapshot.activeProfile}"?`)) return;
    await runBusy(`Deleting profile "${snapshot.activeProfile}"…`, async () => {
      setSnapshot(await api.deleteModProfile(activeGame.id, snapshot.activeProfile));
      actions.notify('Profile deleted', 'success');
    });
  };

  const copyModlist = () => {
    const lines = [
      `Modlist for ${activeGame.title} (${snapshot?.activeProfile ?? 'Default'} profile):`,
      ...mods.map((m, i) => `${i + 1}. [${m.enabled ? 'ON' : 'OFF'}] ${m.name} (${kindDisplay[m.kind].label}${m.activeVariant ? `, ${m.activeVariant}` : ''})`),
    ];
    navigator.clipboard?.writeText(lines.join('\n'));
    actions.notify('Copied modlist to clipboard', 'success');
  };

  const lookupGithub = async () => {
    const q = browseQuery.trim();
    if (!q) return;
    await runBusy(`Looking up ${q} on GitHub…`, async () => {
      const item = await api.inspectGithubMod(q);
      setGithubPreview(item);
    });
  };

  const addFeedFromQuery = async () => {
    const cleanUrl = browseQuery.trim();
    if (!cleanUrl) return;
    if (modFeeds.some((f) => f.url.trim() === cleanUrl)) {
      actions.notify('That mod source is already added', 'info');
      setBrowseQuery('');
      return;
    }
    const label = cleanUrl.replace(/^https?:\/\//, '').split('/').slice(0, 2).join('/') || 'Mod Source';
    await actions.updateModFeeds([
      ...modFeeds,
      { id: `feed-${Date.now()}`, name: label, url: cleanUrl, enabled: true },
    ]);
    setBrowseQuery('');
  };

  const installFromCatalog = async (item: CatalogMod) => {
    await runBusy(`Downloading & installing ${item.name}…`, async () => {
      const next = await api.installCatalogMod(activeGame.id, item);
      setSnapshot(next);
      actions.notify(`Installed ${item.name} for ${activeGame.title}`, 'success');
      setSubTab('installed');
    });
  };

  const mods = snapshot?.mods ?? [];
  const enabledCount = mods.filter((m) => m.enabled).length;
  const enabledScriptHook = mods.some((m) => m.kind === 'script-hook' && m.enabled);

  const categoryCounts: Record<CategoryKey, number> = {
    all: mods.length,
    gameplay: mods.filter((m) => m.kind === 'viper' || m.kind === 'v1').length,
    script: mods.filter((m) => m.kind === 'script-hook').length,
    display: mods.filter((m) => m.kind === 'proxy').length,
    appearance: mods.filter((m) => m.kind === 'archive').length,
  };

  const filteredInstalled = useMemo(() => {
    const q = installedSearch.trim().toLowerCase();
    return mods.filter((m) => {
      if (category !== 'all' && kindDisplay[m.kind].category !== category) return false;
      if (statusFilter === 'enabled' && !m.enabled) return false;
      if (statusFilter === 'disabled' && m.enabled) return false;
      if (q && !m.name.toLowerCase().includes(q) && !m.fileName.toLowerCase().includes(q)) return false;
      return true;
    });
  }, [mods, category, statusFilter, installedSearch]);

  const conflictingModNames = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const c of snapshot?.conflicts ?? []) {
      map.set(c.modA, [...(map.get(c.modA) ?? []), `${c.modB} (${c.file})`]);
      map.set(c.modB, [...(map.get(c.modB) ?? []), `${c.modA} (${c.file})`]);
    }
    return map;
  }, [snapshot?.conflicts]);

  const trimmedQuery = browseQuery.trim();
  const looksLikeFeedUrl = /^https?:\/\/.+\.(json|toml)(\?.*)?$/i.test(trimmedQuery);
  const looksLikeGithub = !looksLikeFeedUrl && (
    /^(https?:\/\/)?(www\.)?github\.com\/[^/\s]+\/[^/\s]+/i.test(trimmedQuery)
    || /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(trimmedQuery)
  );

  const filteredCatalog = useMemo(() => {
    const q = trimmedQuery.toLowerCase();
    return catalogMods.filter((m) => {
      if (category !== 'all' && m.category.toLowerCase() !== category) return false;
      if (!q || looksLikeGithub || looksLikeFeedUrl) return true;
      return (
        m.name.toLowerCase().includes(q)
        || m.author.toLowerCase().includes(q)
        || m.description.toLowerCase().includes(q)
        || m.category.toLowerCase().includes(q)
      );
    });
  }, [catalogMods, category, trimmedQuery, looksLikeGithub, looksLikeFeedUrl]);

  return (
    <div className="relative grid h-full min-h-0 grid-cols-[264px_minmax(0,1fr)] overflow-hidden">
      {dragging && (
        <div className="pointer-events-none absolute inset-4 z-40 flex flex-col items-center justify-center rounded-xl border-2 border-dashed border-white/40 bg-ink-950/90 backdrop-blur-sm">
          <div className="mb-3 flex h-14 w-14 items-center justify-center rounded-xl bg-white/[0.1] text-white">
            <Icon name="plus" width={26} height={26} />
          </div>
          <div className="text-lg font-semibold text-white">Drop to install for {activeGame.title}</div>
          <div className="mt-1 text-sm text-mist-400">Supports .zip downloads, mod folders, and plugin files</div>
        </div>
      )}

      {/* Left Vortex/Nexus-style Managed Games + Categories rail */}
      <aside className="flex min-h-0 flex-col border-r border-white/[0.05] bg-ink-925/70">
        <div className="px-4 pb-2 pt-4 text-[11px] font-semibold uppercase tracking-[0.08em] text-mist-500">
          Games · {games.length}
        </div>
        <div className="max-h-[42%] overflow-y-auto px-2 pb-2">
          {games.map((g) => {
            const selected = g.id === activeGame.id;
            return (
              <button
                key={g.id}
                type="button"
                onClick={() => onSelectGame(g.id)}
                className={clsx(
                  'flex h-10 w-full items-center gap-2.5 rounded-md px-2 text-left transition',
                  selected ? 'bg-white/[0.09] text-white' : 'text-mist-400 hover:bg-white/[0.04] hover:text-mist-100',
                )}
              >
                <Artwork path={g.coverPath} title={g.title} seed={g.id} compact className="h-6 w-[18px] shrink-0 rounded-[2px]" />
                <span className="min-w-0 flex-1 truncate text-[13px] font-medium">{g.title}</span>
                {selected && enabledCount > 0 && (
                  <span className="rounded bg-emerald-400/15 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
                    {enabledCount}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        <div className="mx-3 my-1 h-px bg-white/[0.05]" />

        <div className="px-4 pb-2 pt-3 text-[11px] font-semibold uppercase tracking-[0.08em] text-mist-500">
          Categories
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-2">
          {CATEGORIES.map((cat) => {
            const active = category === cat.key;
            const count = subTab === 'installed'
              ? categoryCounts[cat.key]
              : cat.key === 'all'
                ? catalogMods.length
                : catalogMods.filter((m) => m.category.toLowerCase() === cat.key).length;
            return (
              <button
                key={cat.key}
                type="button"
                onClick={() => setCategory(cat.key)}
                className={clsx(
                  'flex h-8 w-full items-center justify-between rounded-md px-2.5 text-[13px] transition',
                  active ? 'bg-white/[0.08] font-medium text-white' : 'text-mist-400 hover:bg-white/[0.04] hover:text-mist-100',
                )}
              >
                <span className="truncate">{cat.label}</span>
                <span className="text-[11px] tabular-nums text-mist-500">{count}</span>
              </button>
            );
          })}
        </div>
      </aside>

      {/* Main Mods Workspace */}
      <div className="flex min-h-0 min-w-0 flex-col overflow-hidden">
        <div className="border-b border-white/[0.05] bg-ink-925/40 px-7 py-4">
          <div className="flex items-center justify-between gap-4">
            <div className="flex min-w-0 items-center gap-3">
              <Artwork path={activeGame.coverPath} title={activeGame.title} seed={activeGame.id} compact className="h-10 w-8 shrink-0 rounded" />
              <div className="min-w-0">
                <h1 className="truncate text-lg font-semibold tracking-[-0.01em] text-mist-50">{activeGame.title}</h1>
                <p className="mt-0.5 truncate text-xs text-mist-400">
                  {enabledCount === 0 ? 'No active mods' : `${enabledCount} active ${enabledCount === 1 ? 'mod' : 'mods'}`}
                  <span className="text-mist-600"> · </span>
                  {snapshot?.runtimeName ?? 'Default runtime'}
                </p>
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              {snapshot && (
                <select
                  value={snapshot.activeProfile}
                  onChange={(e) => switchProfile(e.target.value)}
                  disabled={Boolean(busyMessage)}
                  className={clsx(selectClass, 'h-8 w-36 text-xs')}
                  title="Active mod profile"
                  aria-label="Mod profile"
                >
                  {snapshot.profiles.map((p) => (
                    <option key={p} value={p}>Profile: {p}</option>
                  ))}
                </select>
              )}
              <Menu
                trigger={(toggle) => <IconButton icon="more" label="More options" onClick={toggle} className="h-8 w-8" />}
                items={[
                  { label: 'Check installed mods', icon: 'check', onClick: () => reviewChange('Check installed mods', { kind: 'check' }) },
                  { label: 'Play without mods (Safe mode)', icon: 'play', onClick: () => actions.play(activeGame, true) },
                  { label: 'Add mod folder…', icon: 'folder', onClick: addModFolder },
                  'divider',
                  { label: 'Save new profile…', icon: 'plus', onClick: createProfile },
                  ...(snapshot && snapshot.activeProfile !== 'Default' ? [{ label: `Delete profile "${snapshot.activeProfile}"`, icon: 'trash' as const, danger: true, onClick: deleteActiveProfile }] : []),
                  { label: 'Copy modlist for Discord', icon: 'external', onClick: copyModlist },
                  'divider',
                  { label: 'Manage mod sources…', icon: 'downloads', onClick: () => setSourcesOpen(true) },
                  { label: 'Edit global mod settings', icon: 'sliders', onClick: () => setViperConfigTarget({ stem: '__global__', name: 'Global Mod Settings', hasCustomUi: false }) },
                  { label: 'Export troubleshooting report', icon: 'terminal', onClick: exportDiagnostics },
                ]}
              />
            </div>
          </div>

          <div className="mt-3.5 flex flex-wrap items-center justify-between gap-3">
            <div className="flex rounded-md bg-white/[0.05] p-0.5 text-xs font-medium">
              <button type="button" onClick={() => setSubTab('installed')} className={clsx('h-7 rounded px-3 transition', subTab === 'installed' ? 'bg-white/[0.12] text-white' : 'text-mist-400 hover:text-mist-100')}>
                Installed ({mods.length})
              </button>
              <button type="button" onClick={() => setSubTab('browse')} className={clsx('h-7 rounded px-3 transition', subTab === 'browse' ? 'bg-white/[0.12] text-white' : 'text-mist-400 hover:text-mist-100')}>
                Browse
              </button>
            </div>
            <div className="flex items-center gap-2">
              {subTab === 'installed' && (
                <Button size="sm" variant="ghost" onClick={() => reviewChange('Check installed mods', { kind: 'check' })} disabled={Boolean(busyMessage)}>Check setup</Button>
              )}
              <Button size="sm" icon="plus" onClick={addModFile} disabled={Boolean(busyMessage)}>Add mod</Button>
              <Button size="sm" variant="primary" icon="play" onClick={() => actions.play(activeGame, false)} disabled={Boolean(busyMessage)}>Play</Button>
            </div>
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-7 py-5">
          {busyMessage && (
            <div className="mb-4 flex items-center gap-3 rounded-lg border border-white/[0.1] bg-white/[0.05] px-4 py-3 text-sm text-mist-100">
              <StatusDot tone="busy" />
              <span>{busyMessage}</span>
            </div>
          )}

          {operationError && <div role="alert" className="mb-4 rounded-lg border border-red-400/40 bg-red-500/10 px-4 py-3 text-sm text-red-100">{operationError}</div>}
          {snapshot && (snapshot.hasUntrackedArchivePatches || snapshot.backupCount > 0 || snapshot.staleStageCount > 0) && (
            <div className="mb-4 rounded-lg border border-amber-400/40 bg-amber-500/10 px-4 py-3 text-sm text-amber-100">
              <div className="font-medium">Archive recovery and verification</div>
              <p className="my-2 text-xs">{snapshot.dirtyArchiveSlugs.length > 0 ? `Unrecorded archive edits: ${snapshot.dirtyArchiveSlugs.join(', ')}. ` : ''}{snapshot.backupCount} stock backup(s); {snapshot.staleStageCount} leftover stage folder(s). Close the game before restoring.</p>
              <Button size="sm" disabled={Boolean(busyMessage)} onClick={() => reviewChange('Restore stock archives', { kind: 'restore' }, () => runBusy('Verifying and restoring stock archives…', async () => {
                const result = await api.restoreArchiveBackups(activeGame.id);
                await refresh();
                actions.notify(result, 'success');
              }), 'Verify & restore')}>Verify &amp; Restore Stock Archives</Button>
            </div>
          )}
          {snapshot && snapshot.conflicts.length > 0 && (
            <div className="mb-4 rounded-lg border border-red-400/25 bg-red-500/10 px-4 py-3 text-sm text-red-100">
              <div className="font-medium">Archive mod variants overlap</div>
              <div className="mt-0.5 text-xs text-red-200/80">
                {snapshot.conflicts[0].modA} ({snapshot.conflicts[0].variantA}) and {snapshot.conflicts[0].modB} ({snapshot.conflicts[0].variantB}) overlap in {snapshot.conflicts[0].file}. Choose a compatible variant or disable one of the mods.
              </div>
            </div>
          )}

          {snapshot && enabledScriptHook && !snapshot.scripthook.corePresent && (
            <div className="mb-4 flex items-center justify-between gap-3 rounded-lg border border-amber-400/25 bg-amber-500/10 px-4 py-3 text-sm text-amber-100">
              <div>
                <div className="font-medium">ScriptHook core is needed for your script mods</div>
                <div className="mt-0.5 text-xs text-amber-200/80">Drop your ScriptHook folder or zip here to install it automatically.</div>
              </div>
              <Button size="sm" onClick={addModFile}>Add file</Button>
            </div>
          )}

          {snapshot && enabledScriptHook && snapshot.scripthook.corePresent && !snapshot.runtimeSupportsLoadDlls && (
            <div className="mb-4 flex items-center justify-between gap-3 rounded-lg border border-amber-400/25 bg-amber-500/10 px-4 py-3 text-sm text-amber-100">
              <div>
                <div className="font-medium">Your current runtime doesn&apos;t support script mods</div>
                <div className="mt-0.5 text-xs text-amber-200/80">Switch to VIKit&apos;s built-in runtime (or another compatible build).</div>
              </div>
              <Button size="sm" onClick={() => actions.setActiveRuntime(null)}>Use VIKit runtime</Button>
            </div>
          )}

          {snapshot?.viper.needsRepatch && !snapshot.viper.patcherPath && (
            <div className="mb-4 flex items-center justify-between gap-3 rounded-lg border border-purple-400/25 bg-purple-500/10 px-4 py-3 text-sm text-purple-100">
              <div>
                <div className="font-medium">One-time setup needed for gameplay mods</div>
                <div className="mt-0.5 text-xs text-purple-200/80">Point Settings &gt; Runtimes to viper.exe so VIKit can apply these mods automatically on Play.</div>
              </div>
              <Button size="sm" onClick={() => actions.navigate('settings')}>Open Settings</Button>
            </div>
          )}

          {subTab === 'browse' ? (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center gap-2">
                <div className="relative min-w-[260px] flex-1">
                  <Icon name="search" className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-mist-500" width={15} height={15} />
                  <input
                    value={browseQuery}
                    onChange={(e) => { setBrowseQuery(e.target.value); if (githubPreview) setGithubPreview(null); }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        if (looksLikeFeedUrl) addFeedFromQuery();
                        else if (looksLikeGithub) lookupGithub();
                      }
                    }}
                    placeholder="Search mods, paste a GitHub repo, or paste a feed URL (.json / .toml)…"
                    className={clsx(inputClass, 'pl-9')}
                  />
                </div>
                {looksLikeFeedUrl && (
                  <Button variant="primary" icon="plus" onClick={addFeedFromQuery} disabled={Boolean(busyMessage)}>
                    Add mod source
                  </Button>
                )}
                {looksLikeGithub && (
                  <Button variant="primary" icon="downloads" onClick={lookupGithub} disabled={Boolean(busyMessage)}>
                    Fetch from GitHub
                  </Button>
                )}
                <Button icon="sliders" onClick={() => setSourcesOpen(true)}>
                  Sources ({modFeeds.filter((f) => f.enabled).length})
                </Button>
                <IconButton icon="refresh" label="Refresh catalog" onClick={loadCatalog} disabled={catalogLoading} />
              </div>

              {catalogErrors.length > 0 && (
                <div className="rounded-lg border border-amber-400/25 bg-amber-500/10 px-4 py-3 text-xs text-amber-200">
                  {catalogErrors.map((e, i) => <div key={i}>{e}</div>)}
                </div>
              )}

              {githubPreview && (
                <div className="rounded-lg border border-white/20 bg-white/[0.04] p-4">
                  <div className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-mist-400">GitHub Repository</div>
                  <CatalogCard item={githubPreview} busy={Boolean(busyMessage)} onInstall={() => installFromCatalog(githubPreview)} />
                </div>
              )}

              {catalogLoading ? (
                <div className="py-12 text-center text-sm text-mist-500">Loading mod feeds…</div>
              ) : filteredCatalog.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-white/[0.1] bg-ink-900/50 px-6 py-14 text-center">
                  <div className="mb-3 flex h-11 w-11 items-center justify-center rounded-xl bg-white/[0.06] text-mist-200">
                    <Icon name="downloads" width={20} height={20} />
                  </div>
                  <h2 className="text-base font-semibold text-mist-50">
                    {modFeeds.length === 0 ? 'Browse without hosting a server' : 'No matching mods'}
                  </h2>
                  <p className="mt-1.5 max-w-md text-sm text-mist-400">
                    Paste any GitHub repo link above (like <code className="font-mono text-mist-200">owner/repo</code>) to install for {activeGame.title}, or add a community <code className="font-mono text-mist-200">catalog.json</code> feed in <strong>Sources</strong>.
                  </p>
                  <div className="mt-5 flex gap-2">
                    <Button variant="primary" icon="plus" onClick={() => setSourcesOpen(true)}>Add mod source</Button>
                  </div>
                </div>
              ) : (
                <div className="grid gap-3 md:grid-cols-2">
                  {filteredCatalog.map((item) => (
                    <div key={`${item.feedName}:${item.id}`} className="rounded-lg border border-white/[0.06] bg-ink-900 p-4 transition hover:border-white/[0.12]">
                      <CatalogCard item={item} busy={Boolean(busyMessage)} onInstall={() => installFromCatalog(item)} />
                    </div>
                  ))}
                </div>
              )}
            </div>
          ) : (
            <div className="space-y-3">
              {mods.length > 0 && (
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex flex-wrap items-center gap-2">
                    <div className="relative w-64">
                      <Icon name="search" className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-mist-500" width={14} height={14} />
                      <input
                        value={installedSearch}
                        onChange={(e) => setInstalledSearch(e.target.value)}
                        placeholder="Filter installed mods…"
                        className={clsx(inputClass, 'h-8 pl-8 text-xs')}
                      />
                    </div>
                    <div className="flex rounded-md bg-white/[0.04] p-0.5 text-xs">
                      {(['all', 'enabled', 'disabled'] as const).map((st) => (
                        <button
                          key={st}
                          type="button"
                          onClick={() => setStatusFilter(st)}
                          className={clsx('h-7 rounded px-2.5 capitalize transition', statusFilter === st ? 'bg-white/[0.1] text-white' : 'text-mist-400 hover:text-mist-100')}
                        >
                          {st}
                        </button>
                      ))}
                    </div>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Button size="sm" variant="ghost" onClick={() => bulkToggle(true)} disabled={Boolean(busyMessage) || enabledCount === mods.length}>Enable all</Button>
                    <Button size="sm" variant="ghost" onClick={() => bulkToggle(false)} disabled={Boolean(busyMessage) || enabledCount === 0}>Disable all</Button>
                  </div>
                </div>
              )}

              {filteredInstalled.length === 0 ? (
                <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-white/[0.1] bg-ink-900/50 px-6 py-16 text-center">
                  <div className="mb-4 flex h-12 w-12 items-center justify-center rounded-xl bg-white/[0.06] text-mist-200">
                    <Icon name="mods" width={22} height={22} />
                  </div>
                  <h2 className="text-base font-semibold text-mist-50">
                    {mods.length === 0 ? `Drop any mod for ${activeGame.title}` : 'No mods match this filter'}
                  </h2>
                  <p className="mt-1.5 max-w-sm text-sm text-mist-400">
                    {mods.length === 0
                      ? 'Drag and drop a .zip download, mod folder, or plugin file. VIKit sets it up automatically.'
                      : 'Switch categories on the left or clear your search filter.'}
                  </p>
                  {mods.length === 0 && (
                    <div className="mt-6 flex gap-2">
                      <Button variant="primary" icon="plus" onClick={addModFile}>Choose mod file or .zip</Button>
                      <Button icon="downloads" onClick={() => setSubTab('browse')}>Browse online</Button>
                    </div>
                  )}
                </div>
              ) : (
                <div className="overflow-hidden rounded-lg border border-white/[0.06] bg-ink-900">
                  <div className="grid grid-cols-[64px_52px_minmax(0,1fr)_136px_auto] items-center gap-3 border-b border-white/[0.05] bg-ink-925/60 px-4 py-2 text-[11px] font-semibold uppercase tracking-[0.06em] text-mist-500">
                    <span>Order</span>
                    <span>Status</span>
                    <span>Mod</span>
                    <span>Category</span>
                    <span className="text-right">Actions</span>
                  </div>
                  <div className="divide-y divide-white/[0.05]">
                    {filteredInstalled.map((mod) => {
                      const meta = kindDisplay[mod.kind];
                      const dirty = mod.kind === 'archive' && Boolean(snapshot?.dirtyArchiveSlugs.includes(mod.id.replace(/^archive:/, '')));
                      const orderIdx = mods.findIndex((m) => m.id === mod.id);
                      const modConflicts = conflictingModNames.get(mod.name) ?? [];
                      const stem = mod.id.includes(':') ? mod.id.split(':')[1] : mod.fileName.replace(/\.dll$/i, '');
                      const canConfigure = mod.kind === 'viper' || mod.kind === 'proxy' || (mod.kind === 'v1' && (mod.v1Settings?.length ?? 0) > 0);
                      const settingsValue = (key: string) => (mod.v1Settings ?? []).find((s) => (s as { key?: string }).key === key)?.value;
                      const menuOpen = mod.kind === 'v1' && settingsValue('openKey')
                        ? `${String(settingsValue('openKey'))} / ${String(settingsValue('openPad') ?? 'RB+Left')}`
                        : null;
                      return (
                        <div
                          key={mod.id}
                          className={clsx(
                            'group grid grid-cols-[64px_52px_minmax(0,1fr)_136px_auto] items-center gap-3 px-4 py-3 transition hover:bg-white/[0.02]',
                            !mod.enabled && 'opacity-75',
                          )}
                        >
                          <div className="flex items-center gap-1">
                            <span className="w-5 text-xs font-mono tabular-nums text-mist-400">{orderIdx + 1}</span>
                            <div className="flex flex-col">
                              <button
                                type="button"
                                disabled={orderIdx <= 0 || Boolean(busyMessage)}
                                onClick={() => moveMod(mod.id, -1)}
                                title="Move higher in load order"
                                className="flex h-3.5 w-4 items-center justify-center rounded text-[9px] text-mist-400 hover:bg-white/[0.08] hover:text-white disabled:opacity-25"
                              >
                                ▲
                              </button>
                              <button
                                type="button"
                                disabled={orderIdx >= mods.length - 1 || Boolean(busyMessage)}
                                onClick={() => moveMod(mod.id, 1)}
                                title="Move lower in load order"
                                className="flex h-3.5 w-4 items-center justify-center rounded text-[9px] text-mist-400 hover:bg-white/[0.08] hover:text-white disabled:opacity-25"
                              >
                                ▼
                              </button>
                            </div>
                          </div>

                          <div>
                            <button
                              type="button"
                              role="switch"
                              aria-checked={mod.enabled || dirty}
                              onClick={() => toggleMod(mod, !(mod.enabled || dirty))}
                              disabled={Boolean(busyMessage)}
                              className={clsx('relative h-5 w-9 shrink-0 rounded-full transition', mod.enabled ? 'bg-emerald-400' : 'bg-white/[0.12]')}
                              title={mod.enabled ? 'Turn off' : 'Turn on'}
                            >
                              <span className={clsx('absolute top-0.5 h-4 w-4 rounded-full shadow transition-all', mod.enabled ? 'left-[18px] bg-ink-950' : 'left-0.5 bg-mist-200')} />
                            </button>
                          </div>

                          <div className="min-w-0">
                            <div className="flex items-center gap-2">
                              <span className="truncate text-[13.5px] font-semibold text-mist-50">{mod.name}</span>
                              <span className="rounded bg-white/10 px-1.5 py-0.5 text-[10px]">{dirty ? 'Dirty / Needs Restore' : mod.enabled ? 'Enabled' : 'Disabled'}</span>
                              {modConflicts.length > 0 && (
                                <span
                                  title={`Conflicts with: ${modConflicts.join(', ')}`}
                                  className="rounded bg-red-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-red-300"
                                >
                                  Conflict
                                </span>
                              )}
                            </div>
                            <div className="mt-0.5 flex items-center gap-2 truncate text-[11px] text-mist-500">
                              <span>{mod.hasCustomUi ? 'Custom settings available' : meta.subtitle}</span>
                              {menuOpen && <span>· Open: {menuOpen}</span>}
                              {mod.sizeBytes > 0 && <span>· {formatBytes(mod.sizeBytes)}</span>}
                            </div>
                          </div>

                          <div>
                            <span className={clsx('inline-block rounded px-2 py-0.5 text-[10px] font-semibold uppercase tracking-wider', meta.tone)}>
                              {meta.label}
                            </span>
                          </div>

                          <div className="flex items-center justify-end gap-1.5">
                            {mod.kind === 'archive' && mod.variants.length > 1 && (
                              <div className="w-28">
                                <select
                                  value={mod.activeVariant ?? variantChoice[mod.id] ?? mod.variants[0]}
                                  onChange={(e) => changeArchiveVariant(mod, e.target.value)}
                                  disabled={Boolean(busyMessage)}
                                  className={clsx(selectClass, 'h-7 text-xs')}
                                  aria-label={`${mod.name} variant`}
                                >
                                  {mod.variants.map((v) => (
                                    <option key={v} value={v}>{v.charAt(0).toUpperCase() + v.slice(1)}</option>
                                  ))}
                                </select>
                              </div>
                            )}
                            {canConfigure && (
                              <Button
                                size="sm"
                                variant="ghost"
                                icon="sliders"
                                onClick={() => {
                                  if (mod.kind === 'proxy') setUltrawideOpen(true);
                                  else if (mod.kind === 'v1') setV1SettingsTarget(mod);
                                  else setViperConfigTarget({ stem, name: mod.name, hasCustomUi: mod.hasCustomUi });
                                }}
                              >
                                Settings
                              </Button>
                            )}
                            <IconButton
                              icon="folder"
                              label="Open mod folder"
                              onClick={() => actions.openFolder(mod.path.replace(/[\\/][^\\/]+$/, ''))}
                              className="bg-transparent text-mist-500 opacity-0 transition hover:bg-white/[0.08] hover:text-mist-100 group-hover:opacity-100"
                            />
                            <IconButton
                              icon="trash"
                              label={`Remove ${mod.name}`}
                              onClick={() => remove(mod)}
                              disabled={Boolean(busyMessage)}
                              className="bg-transparent text-mist-500 opacity-0 transition hover:bg-red-400/10 hover:text-red-300 group-hover:opacity-100"
                            />
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {preflight?.gameId === activeGame.id && (
        <ModPreflightDialog
          request={preflight}
          onDismiss={() => setPreflight(null)}
          onConfirm={() => {
            const commit = preflight.commit;
            setPreflight(null);
            void commit?.();
          }}
        />
      )}

      {v1SettingsTarget && (
        <V1SettingsModal
          gameId={activeGame.id}
          mod={v1SettingsTarget}
          onClose={() => setV1SettingsTarget(null)}
          onSaved={(next) => {
            setSnapshot(next);
            setV1SettingsTarget(null);
          }}
        />
      )}

      {viperConfigTarget && (
        <ViperConfigModal
          gameId={activeGame.id}
          stem={viperConfigTarget.stem}
          name={viperConfigTarget.name}
          hasCustomUi={viperConfigTarget.hasCustomUi}
          onClose={() => setViperConfigTarget(null)}
          onSaved={async () => {
            actions.notify('Settings saved', 'success');
            await refresh();
          }}
        />
      )}

      {ultrawideOpen && (
        <UltrawideModal
          gameId={activeGame.id}
          onClose={() => setUltrawideOpen(false)}
          onSaved={async () => {
            actions.notify('Display settings saved', 'success');
            await refresh();
          }}
        />
      )}

      {sourcesOpen && (
        <ModSourcesModal
          feeds={modFeeds}
          onClose={() => setSourcesOpen(false)}
          onSave={async (next) => {
            await actions.updateModFeeds(next);
            setSourcesOpen(false);
          }}
          onCopied={() => actions.notify('Copied starter catalog.json to clipboard', 'success')}
        />
      )}
    </div>
  );
}

function CatalogCard({ item, busy, onInstall }: { item: CatalogMod; busy: boolean; onInstall: () => void }) {
  return (
    <div className="flex items-start justify-between gap-4">
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-[14px] font-semibold text-mist-50">{item.name}</span>
          {item.version && <span className="rounded bg-white/[0.07] px-1.5 py-0.5 font-mono text-[10px] text-mist-300">{item.version}</span>}
          <span className="rounded bg-white/[0.06] px-1.5 py-0.5 text-[10px] font-semibold uppercase tracking-wider text-mist-300">{item.category}</span>
        </div>
        {item.author && <div className="mt-0.5 text-xs text-mist-500">by {item.author}</div>}
        {item.description && <p className="mt-1.5 line-clamp-2 text-xs text-mist-400">{item.description}</p>}
        <div className="mt-2 flex items-center gap-3 text-[11px] text-mist-500">
          {item.feedName && <span>{item.feedName}</span>}
          {item.sizeBytes != null && <span>{formatBytes(item.sizeBytes)}</span>}
        </div>
      </div>
      <Button size="sm" variant="primary" icon="downloads" onClick={onInstall} disabled={busy}>
        Install
      </Button>
    </div>
  );
}

const STARTER_CATALOG_JSON = JSON.stringify({
  mods: [
    {
      id: 'example-ultrawide',
      name: 'Ultrawide & FOV Fix',
      author: 'Community',
      description: 'Adds ultrawide resolutions, FOV scaling, and HUD scaling.',
      version: 'latest',
      category: 'display',
      githubRepo: 'owner/repo',
    },
  ],
}, null, 2);

type PreflightSectionKey = ModPreflightCategory | 'conflicts';

const preflightSections: { key: PreflightSectionKey; label: string; clear: string }[] = [
  { key: 'compatibility', label: 'Compatibility', clear: 'No known game or runtime incompatibilities.' },
  { key: 'dependencies', label: 'Dependencies', clear: 'No missing declared requirements.' },
  { key: 'conflicts', label: 'Conflicts', clear: 'No overlapping archive edits in this selection.' },
  { key: 'diskSpace', label: 'Disk space', clear: 'No archive staging or proxy deployment required.' },
];

function ModPreflightDialog({ request, onDismiss, onConfirm }: {
  request: PreflightRequest;
  onDismiss: () => void;
  onConfirm: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [report, setReport] = useState<ModPreflight | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const { action, gameId } = request;

  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => { element?.close(); };
  }, []);

  useEffect(() => {
    let cancelled = false;
    setReport(null);
    setError(null);
    api.checkModPreflight(gameId, action).then(
      (value) => { if (!cancelled) setReport(value); },
      (reason) => { if (!cancelled) setError(errorText(reason)); },
    );
    return () => { cancelled = true; };
  }, [action, gameId, attempt]);

  const blocked = (report?.conflicts.length ?? 0) > 0 || report?.issues.some((issue) => issue.blocking);
  return (
    <dialog
      ref={dialog}
      className="m-auto max-h-[88vh] w-[calc(100%-2rem)] max-w-[44rem] overflow-hidden rounded-xl border border-white/[0.12] bg-ink-900 p-0 text-mist-100 shadow-soft backdrop:bg-black/75"
      aria-labelledby="mod-preflight-title"
      onCancel={(event) => { event.preventDefault(); onDismiss(); }}
    >
      <div className="flex max-h-[85vh] flex-col">
        <div className="flex items-start justify-between gap-3 border-b border-white/[0.08] px-5 py-4">
          <div>
            <div className="text-xs font-medium text-mist-400">Mod preflight</div>
            <h2 id="mod-preflight-title" className="mt-1 text-lg font-semibold text-mist-50">{request.title}</h2>
          </div>
          <IconButton icon="x" label="Close preflight" onClick={onDismiss} className="bg-transparent" />
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
          {!report && !error && (
            <div role="status" className="flex items-center gap-2 text-sm text-mist-300">
              <StatusDot tone="busy" /> Checking local files and available space…
            </div>
          )}
          {error && <div role="alert" className="rounded-md border border-red-400/25 bg-red-500/10 p-3 text-sm text-red-200">{error}</div>}
          {report && (
            <>
              {blocked && (
                <p role="status" className="mb-4 rounded-md border border-red-400/25 bg-red-500/10 p-3 text-sm text-red-200">
                  Resolve the blockers below, then run the check again.
                </p>
              )}
              <div className="grid gap-3 sm:grid-cols-2">
                {preflightSections.map(({ key, label, clear }) => {
                  const issues = report.issues.filter((issue) => issue.category === key);
                  const conflicts = key === 'conflicts' ? report.conflicts : [];
                  const disk = key === 'diskSpace' ? report.disk : [];
                  const sectionBlocked = conflicts.length > 0 || issues.some((issue) => issue.blocking);
                  const sectionWarning = !sectionBlocked && issues.length > 0;
                  const status = sectionBlocked ? 'Blocked' : sectionWarning ? 'Review' : 'Clear';
                  return (
                    <section key={key} className="min-w-0 rounded-lg border border-white/[0.08] bg-ink-950/50 p-3.5">
                      <div className="flex items-center justify-between gap-2">
                        <h3 className="text-sm font-semibold text-mist-100">{label}</h3>
                        <span className={clsx('rounded px-1.5 py-0.5 text-xs', sectionBlocked ? 'bg-red-500/15 text-red-200' : sectionWarning ? 'bg-amber-500/15 text-amber-200' : 'bg-emerald-500/15 text-emerald-200')}>{status}</span>
                      </div>
                      {issues.length === 0 && conflicts.length === 0 && disk.length === 0 && <p className="mt-2 text-xs text-mist-400">{clear}</p>}
                      {issues.length > 0 && (
                        <ul className="mt-2 space-y-1.5 text-xs text-mist-200">
                          {issues.map((issue, index) => <li className="break-words" key={index}>{issue.message}</li>)}
                        </ul>
                      )}
                      {conflicts.length > 0 && (
                        <ul className="mt-2 space-y-2 text-xs text-mist-200">
                          {conflicts.map((conflict, index) => (
                            <li key={index}>
                              <div>{conflict.modA} ({conflict.variantA}) and {conflict.modB} ({conflict.variantB})</div>
                              <div className="break-words text-mist-400">{conflict.file} · byte {conflict.offset.toLocaleString()}{conflict.length > 0 ? ` · ${formatBytes(conflict.length)} overlapping` : ' · shared insertion point'}</div>
                            </li>
                          ))}
                        </ul>
                      )}
                      {disk.map((entry, index) => (
                        <dl key={index} className="mt-2 grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 text-xs">
                          <div className="col-span-2 break-all text-mist-400" title={entry.location}>{entry.location}</div>
                          <dt className="text-mist-400">Available</dt>
                          <dd className="text-right tabular-nums">{entry.availableBytes === null ? 'Unknown' : formatBytes(entry.availableBytes)}</dd>
                          <dt className="text-mist-400">Staging estimate</dt>
                          <dd className="text-right tabular-nums">{formatBytes(entry.requiredBytes)}</dd>
                          {entry.copyFallbackBytes > entry.requiredBytes && (
                            <>
                              <dt className="text-mist-400">If backups need copies</dt>
                              <dd className="text-right tabular-nums">Up to {formatBytes(entry.copyFallbackBytes)}</dd>
                            </>
                          )}
                        </dl>
                      ))}
                    </section>
                  );
                })}
              </div>
            </>
          )}
        </div>
        <div className="flex flex-wrap justify-end gap-2 border-t border-white/[0.08] px-5 py-3">
          {(error || blocked) && <Button variant="ghost" onClick={() => setAttempt((a) => a + 1)}>Check again</Button>}
          <Button variant="ghost" onClick={onDismiss}>{request.commit ? 'Cancel' : 'Close'}</Button>
          {request.commit && (
            <Button variant="primary" disabled={!report || Boolean(blocked)} onClick={onConfirm}>
              {request.commitLabel ?? 'Apply changes'}
            </Button>
          )}
        </div>
      </div>
    </dialog>
  );
}

function ModSourcesModal({
  feeds,
  onClose,
  onSave,
  onCopied,
}: {
  feeds: ModFeed[];
  onClose: () => void;
  onSave: (feeds: ModFeed[]) => Promise<void>;
  onCopied: () => void;
}) {
  const [draft, setDraft] = useState<ModFeed[]>(feeds);
  const [name, setName] = useState('');
  const [url, setUrl] = useState('');
  const [saving, setSaving] = useState(false);

  const addFeed = () => {
    const cleanUrl = url.trim();
    if (!cleanUrl) return;
    const cleanName = name.trim() || cleanUrl.replace(/^https?:\/\//, '').split('/')[0] || 'Mod Feed';
    setDraft([...draft, { id: `feed-${Date.now()}`, name: cleanName, url: cleanUrl, enabled: true }]);
    setName('');
    setUrl('');
  };

  const save = async () => {
    setSaving(true);
    try { await onSave(draft); } finally { setSaving(false); }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex max-h-[85vh] w-full max-w-xl flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-6 py-4">
          <div>
            <h2 className="text-base font-semibold text-mist-50">Mod Sources</h2>
            <p className="mt-0.5 text-xs text-mist-400">Point to any free GitHub raw <code className="font-mono">catalog.json</code> or <code className="font-mono">store-v1.toml</code> URL.</p>
          </div>
          <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
        </div>

        <div className="space-y-4 overflow-y-auto px-6 py-5">
          <div className="space-y-2">
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Source name (e.g. Community Mod List)" className={inputClass} />
            <div className="flex gap-2">
              <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://raw.githubusercontent.com/.../catalog.json" className={clsx(inputClass, 'font-mono text-xs')} />
              <Button variant="primary" icon="plus" onClick={addFeed}>Add</Button>
            </div>
          </div>

          {draft.length === 0 ? (
            <div className="rounded-md border border-dashed border-white/[0.08] p-4 text-center text-xs text-mist-500">
              No sources added yet. Host a single <code className="font-mono">catalog.json</code> in a free GitHub repo and paste its raw link above.
            </div>
          ) : (
            <div className="space-y-2">
              {draft.map((feed) => (
                <div key={feed.id} className="flex items-center justify-between gap-3 rounded-md border border-white/[0.06] bg-ink-950/60 px-3 py-2.5">
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium text-mist-100">{feed.name}</div>
                    <div className="truncate font-mono text-[11px] text-mist-500">{feed.url}</div>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={feed.enabled}
                    onClick={() => setDraft(draft.map((f) => f.id === feed.id ? { ...f, enabled: !f.enabled } : f))}
                    className={clsx('relative h-5 w-9 shrink-0 rounded-full transition', feed.enabled ? 'bg-emerald-400' : 'bg-white/[0.12]')}
                  >
                    <span className={clsx('absolute top-0.5 h-4 w-4 rounded-full transition-all', feed.enabled ? 'left-[18px] bg-ink-950' : 'left-0.5 bg-mist-300')} />
                  </button>
                  <IconButton icon="trash" label="Remove source" onClick={() => setDraft(draft.filter((f) => f.id !== feed.id))} className="bg-transparent text-mist-500 hover:bg-red-400/10 hover:text-red-300" />
                </div>
              ))}
            </div>
          )}

          <div className="flex items-center justify-between rounded-md bg-white/[0.03] px-3.5 py-2.5 text-xs text-mist-400">
            <span>Want to host your own free list on GitHub?</span>
            <Button size="sm" variant="ghost" onClick={() => { navigator.clipboard?.writeText(STARTER_CATALOG_JSON); onCopied(); }}>
              Copy starter catalog.json
            </Button>
          </div>
        </div>

        <div className="flex justify-end gap-2 border-t border-white/[0.06] bg-ink-925 px-6 py-3">
          <Button variant="ghost" onClick={onClose}>Cancel</Button>
          <Button variant="primary" disabled={saving} onClick={save}>{saving ? 'Saving…' : 'Save sources'}</Button>
        </div>
      </div>
    </div>
  );
}

function V1SettingsModal({
  gameId,
  mod,
  onClose,
  onSaved,
}: {
  gameId: string;
  mod: ModEntry;
  onClose: () => void;
  onSaved: (snapshot: GameModsSnapshot) => void;
}) {
  const [values, setValues] = useState<Record<string, unknown>>(() => Object.fromEntries((mod.v1Settings ?? []).map((item) => [String(item.key ?? ''), item.value ?? item.default ?? null])));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const settings = mod.v1Settings ?? [];

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      let next: GameModsSnapshot | null = null;
      for (const item of settings) {
        const key = String(item.key ?? '');
        if (!key) continue;
        next = await api.setV1ModSetting(gameId, mod.id, key, values[key]);
      }
      if (next) onSaved(next);
      else onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6" role="dialog" aria-modal="true">
      <div className="w-full max-w-xl rounded-xl border border-white/[0.1] bg-ink-925 p-5 shadow-2xl">
        <div className="mb-4 flex items-start justify-between gap-4">
          <div>
            <h2 className="text-lg font-semibold text-white">{mod.name}</h2>
            <p className="mt-1 text-xs text-mist-400">VIKit format v1 settings. Values are validated before launch and passed to the mod offline.</p>
          </div>
          <IconButton icon="x" label="Close" onClick={onClose} />
        </div>
        <div className="max-h-[55vh] space-y-4 overflow-y-auto pr-1">
          {settings.map((item) => {
            const key = String(item.key ?? '');
            const type = String(item.type ?? 'boolean');
            const label = String(item.label ?? key);
            const description = typeof item.description === 'string' ? item.description : '';
            const value = values[key];
            const set = (next: unknown) => setValues((old) => ({ ...old, [key]: next }));
            return (
              <label key={key} className="block rounded-lg border border-white/[0.06] bg-white/[0.03] p-3">
                <span className="block text-sm font-medium text-mist-100">{label}</span>
                {description && <span className="mt-0.5 block text-xs text-mist-500">{description}</span>}
                {type === 'boolean' ? (
                  <span className="mt-2 flex items-center gap-2 text-sm text-mist-200">
                    <input type="checkbox" checked={Boolean(value)} onChange={(e) => set(e.target.checked)} />
                    Enabled
                  </span>
                ) : type === 'choice' ? (
                  <select className={clsx(selectClass, 'mt-2 w-full')} value={String(value ?? '')} onChange={(e) => set(e.target.value)}>
                    {(Array.isArray(item.choices) ? item.choices : []).map((choice) => {
                      const row = choice as Record<string, unknown>;
                      return <option key={String(row.value)} value={String(row.value)}>{String(row.label ?? row.value)}</option>;
                    })}
                  </select>
                ) : type === 'integer' || type === 'number' ? (
                  <input className={clsx(inputClass, 'mt-2 w-full')} type="number" value={String(value ?? '')} onChange={(e) => set(type === 'integer' ? Number.parseInt(e.target.value || '0', 10) : Number.parseFloat(e.target.value || '0'))} />
                ) : (
                  <input className={clsx(inputClass, 'mt-2 w-full')} value={String(value ?? '')} onChange={(e) => set(e.target.value)} placeholder={type === 'button' ? 'Controller button' : 'Key'} />
                )}
              </label>
            );
          })}
        </div>
        {error && <div className="mt-3 rounded border border-red-400/40 bg-red-500/10 px-3 py-2 text-sm text-red-100">{error}</div>}
        <div className="mt-5 flex justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>Cancel</Button>
          <Button variant="primary" onClick={() => void save()} disabled={saving}>{saving ? 'Saving…' : 'Save settings'}</Button>
        </div>
      </div>
    </div>
  );
}

function ViperConfigModal({
  gameId,
  stem,
  name,
  hasCustomUi,
  onClose,
  onSaved,
}: {
  gameId: string;
  stem: string;
  name: string;
  hasCustomUi: boolean;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [mode, setMode] = useState<'ui' | 'toml'>(hasCustomUi ? 'ui' : 'toml');
  const [tomlText, setTomlText] = useState('');
  const [uiHtml, setUiHtml] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const iframeRef = useRef<HTMLIFrameElement>(null);

  useEffect(() => {
    api.readViperConfig(gameId, stem).then(setTomlText).catch(() => setTomlText(''));
    if (hasCustomUi) {
      api.readViperUiHtml(gameId, stem).then(setUiHtml).catch(() => setUiHtml(null));
    }
  }, [gameId, stem, hasCustomUi]);

  useEffect(() => {
    const onMessage = async (event: MessageEvent) => {
      if (!iframeRef.current || event.source !== iframeRef.current.contentWindow) return;
      const msg = event.data as { type?: string; id?: number; toml?: string };
      if (!msg || typeof msg.type !== 'string') return;
      if (msg.type === 'viperMod:getConfig') {
        const current = await api.readViperConfig(gameId, stem).catch(() => tomlText);
        setTomlText(current);
        iframeRef.current.contentWindow?.postMessage({ type: 'viperMod:reply', id: msg.id, value: current }, '*');
      } else if (msg.type === 'viperMod:save' && typeof msg.toml === 'string') {
        await api.writeViperConfig(gameId, stem, msg.toml);
        setTomlText(msg.toml);
        iframeRef.current.contentWindow?.postMessage({ type: 'viperMod:reply', id: msg.id, value: true }, '*');
        await onSaved();
      }
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [gameId, stem, tomlText, onSaved]);

  const wrappedSrcDoc = useMemo(() => {
    if (!uiHtml) return '';
    const bridge = `<script>
(() => {
  let nextId = 1;
  const pending = new Map();
  const listeners = [];
  window.addEventListener('message', (e) => {
    const d = e.data || {};
    if (d.type === 'viperMod:reply' && pending.has(d.id)) {
      pending.get(d.id)(d.value);
      pending.delete(d.id);
    }
  });
  function rpc(type, extra) {
    return new Promise((resolve) => {
      const id = nextId++;
      pending.set(id, resolve);
      window.parent.postMessage(Object.assign({ type, id }, extra || {}), '*');
    });
  }
  function parseToml(text) {
    const out = {};
    let sec = '';
    for (const raw of (text || '').split(/\\r?\\n/)) {
      const line = raw.replace(/#.*$/, '').trim();
      if (!line) continue;
      const m = line.match(/^\\[([^\\]]+)\\]$/);
      if (m) { sec = m[1].trim(); out[sec] = out[sec] || {}; continue; }
      const eq = line.indexOf('=');
      if (eq < 0) continue;
      const k = line.slice(0, eq).trim();
      let v = line.slice(eq + 1).trim();
      if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) v = v.slice(1, -1);
      else if (v === 'true') v = true;
      else if (v === 'false') v = false;
      else if (!isNaN(Number(v)) && v !== '') v = Number(v);
      const target = sec ? (out[sec] = out[sec] || {}) : out;
      target[k] = v;
    }
    return out;
  }
  function formatToml(obj) {
    const lines = [];
    for (const [sec, vals] of Object.entries(obj || {})) {
      if (vals && typeof vals === 'object' && !Array.isArray(vals)) {
        lines.push('[' + sec + ']');
        for (const [k, v] of Object.entries(vals)) {
          lines.push(k + ' = ' + (typeof v === 'string' ? JSON.stringify(v) : String(v)));
        }
        lines.push('');
      }
    }
    return lines.join('\\n');
  }
  window.viperMod = {
    name: ${JSON.stringify(stem)},
    getConfig: () => rpc('viperMod:getConfig'),
    getParsed: async () => parseToml(await rpc('viperMod:getConfig')),
    save: async (toml) => { await rpc('viperMod:save', { toml }); listeners.forEach((fn) => fn(toml)); },
    saveParsed: async (obj) => { const t = formatToml(obj); await rpc('viperMod:save', { toml: t }); listeners.forEach((fn) => fn(t)); },
    onConfig: (cb) => { listeners.push(cb); rpc('viperMod:getConfig').then((t) => cb(t)); },
  };
})();
</script>`;
    return uiHtml.includes('</head>') ? uiHtml.replace('</head>', `${bridge}</head>`) : `${bridge}${uiHtml}`;
  }, [uiHtml, stem]);

  const saveToml = async () => {
    setSaving(true);
    try {
      await api.writeViperConfig(gameId, stem, tomlText);
      await onSaved();
      onClose();
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex max-h-[86vh] w-full max-w-3xl flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-6 py-4">
          <h2 className="text-base font-semibold text-mist-50">{name}</h2>
          <div className="flex items-center gap-2">
            {hasCustomUi && uiHtml && (
              <div className="flex rounded-md bg-white/[0.05] p-0.5 text-xs">
                <button type="button" onClick={() => setMode('ui')} className={clsx('rounded px-2.5 py-1', mode === 'ui' ? 'bg-white/[0.12] text-white' : 'text-mist-400')}>Settings</button>
                <button type="button" onClick={() => setMode('toml')} className={clsx('rounded px-2.5 py-1', mode === 'toml' ? 'bg-white/[0.12] text-white' : 'text-mist-400')}>Advanced</button>
              </div>
            )}
            <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
          </div>
        </div>

        {mode === 'ui' && uiHtml ? (
          <iframe
            ref={iframeRef}
            title={`${name} settings`}
            sandbox="allow-scripts"
            srcDoc={wrappedSrcDoc}
            className="h-[520px] w-full border-0 bg-ink-950"
          />
        ) : (
          <div className="flex-1 overflow-y-auto p-6">
            <textarea
              value={tomlText}
              onChange={(e) => setTomlText(e.target.value)}
              rows={14}
              spellCheck={false}
              placeholder="# Mod settings&#10;[keys]&#10;[mod]"
              className="w-full rounded-md border border-white/[0.08] bg-ink-950 p-3 font-mono text-xs leading-5 text-mist-100 outline-none focus:border-white/25"
            />
          </div>
        )}

        <div className="flex justify-end gap-2 border-t border-white/[0.06] bg-ink-925 px-6 py-3">
          <Button variant="ghost" onClick={onClose}>Close</Button>
          {mode === 'toml' && (
            <Button variant="primary" disabled={saving} onClick={saveToml}>{saving ? 'Saving…' : 'Save'}</Button>
          )}
        </div>
      </div>
    </div>
  );
}

function UltrawideModal({
  gameId,
  onClose,
  onSaved,
}: {
  gameId: string;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [opts, setOpts] = useState<UltrawideOptions | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    api.readUltrawideOptions(gameId).then(setOpts).catch(() => undefined);
  }, [gameId]);

  const save = async () => {
    if (!opts) return;
    setSaving(true);
    try {
      await api.writeUltrawideOptions(gameId, opts);
      await onSaved();
      onClose();
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex w-full max-w-lg flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-6 py-4">
          <h2 className="text-base font-semibold text-mist-50">Display &amp; Ultrawide Settings</h2>
          <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
        </div>

        {opts ? (
          <div className="space-y-4 overflow-y-auto px-6 py-5">
            <Toggle checked={opts.autoRes} onChange={(autoRes) => setOpts({ ...opts, autoRes })} label="Match my monitor automatically" description="Best for most setups. Leave custom resolution blank." />
            {!opts.autoRes && (
              <div className="grid grid-cols-2 gap-4">
                <label className="block">
                  <span className={labelClass}>Width</span>
                  <input type="number" min={640} max={7680} placeholder="e.g. 3440" value={opts.resX ?? ''} onChange={(e) => setOpts({ ...opts, resX: e.target.value ? Number(e.target.value) : null })} className={inputClass} />
                </label>
                <label className="block">
                  <span className={labelClass}>Height</span>
                  <input type="number" min={360} max={4320} placeholder="e.g. 1440" value={opts.resY ?? ''} onChange={(e) => setOpts({ ...opts, resY: e.target.value ? Number(e.target.value) : null })} className={inputClass} />
                </label>
              </div>
            )}
            <label className="block">
              <span className={labelClass}>Window mode</span>
              <select value={opts.borderlessFullscreen} onChange={(e) => setOpts({ ...opts, borderlessFullscreen: e.target.value })} className={selectClass}>
                <option value="true">Borderless fullscreen (keep aspect)</option>
                <option value="stretch">Borderless fullscreen (fill screen)</option>
                <option value="false">Windowed</option>
              </select>
            </label>
            <div className="grid grid-cols-2 gap-4">
              <label className="block">
                <span className={labelClass}>Field of view ({(opts.fovScale ?? 1).toFixed(2)}×)</span>
                <input type="range" step={0.05} min={0.5} max={2.0} value={opts.fovScale ?? 1} onChange={(e) => setOpts({ ...opts, fovScale: Number(e.target.value) })} className="mt-2 w-full accent-white" />
              </label>
              <label className="block">
                <span className={labelClass}>HUD size ({(opts.hudScale ?? 1).toFixed(2)}×)</span>
                <input type="range" step={0.05} min={0.8} max={2.0} value={opts.hudScale ?? 1} onChange={(e) => setOpts({ ...opts, hudScale: Number(e.target.value) })} className="mt-2 w-full accent-white" />
              </label>
            </div>
            <Toggle checked={opts.disableFsr} onChange={(disableFsr) => setOpts({ ...opts, disableFsr })} label="Native sharpness (disable built-in FSR)" description="Sharper image, uses more GPU power." />
          </div>
        ) : (
          <div className="p-6 text-sm text-mist-500">Loading settings…</div>
        )}

        <div className="flex justify-end gap-2 border-t border-white/[0.06] bg-ink-925 px-6 py-3">
          <Button variant="ghost" onClick={onClose}>Cancel</Button>
          <Button variant="primary" disabled={saving || !opts} onClick={save}>{saving ? 'Saving…' : 'Save'}</Button>
        </div>
      </div>
    </div>
  );
}
