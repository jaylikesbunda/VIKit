import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { open, save } from '@tauri-apps/plugin-dialog';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { api, errorText } from '../api';
import type { ArchiveInspection, SaveConflictChoice, SaveContainerInfo, SaveContainerSelector, SaveOverview } from '../types';
import { formatBytes, formatDate } from '../utils';
import { Badge, Card, Note, Section, Segmented } from './form';
import { Button, IconButton } from './ui';

const keyOf = (container: SaveContainerSelector) => `${container.userId}/${container.serviceConfigId}/${container.containerName}`;
const time = (ts: number | null | undefined) => (ts ? `${formatDate(ts)} ${new Date(ts * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}` : 'Never');

interface Props {
  gameId: string;
  disabled?: boolean;
}

export function SavesPanel({ gameId, disabled = false }: Props) {
  const [overview, setOverview] = useState<SaveOverview | null>(null);
  const [external, setExternal] = useState<Array<Awaited<ReturnType<typeof api.discoverGameSaves>>[number]>>([]);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [conflict, setConflict] = useState<SaveConflictChoice>('replace');
  const [inspection, setInspection] = useState<ArchiveInspection | null>(null);
  const [pendingArchive, setPendingArchive] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [status, setStatus] = useState<{ error: boolean; message: string } | null>(null);
  const inspectionRef = useRef<HTMLDivElement>(null);

  const refresh = useCallback(async () => {
    const [next, found] = await Promise.all([api.getSaveOverview(gameId), api.discoverGameSaves(gameId)]);
    setOverview(next);
    setExternal(found.filter((location) => !location.current));
  }, [gameId]);

  useEffect(() => {
    void refresh().catch((error) => setStatus({ error: true, message: errorText(error) }));
  }, [refresh]);

  useEffect(() => {
    if (inspection) inspectionRef.current?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
  }, [inspection]);

  const run = async (label: string, action: () => Promise<string>) => {
    setBusy(label);
    setStatus(null);
    try {
      setStatus({ error: false, message: await action() });
      await refresh();
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
    } finally {
      setBusy(null);
    }
  };

  const inspectArchive = useCallback(async (path: string) => {
    setBusy('Checking archive…');
    setStatus(null);
    try {
      const result = await api.inspectSaveArchive(gameId, path);
      setInspection(result);
      setPendingArchive(path);
      setStatus(null);
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
    } finally {
      setBusy(null);
    }
  }, [gameId]);

  const inspectFolder = useCallback(async (path: string) => {
    setBusy('Checking folder…');
    setStatus(null);
    try {
      const result = await api.inspectExternalSaves(gameId, path);
      setInspection(result);
      setPendingArchive(path);
      setStatus(null);
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
    } finally {
      setBusy(null);
    }
  }, [gameId]);

  useEffect(() => {
    if (!('__TAURI_INTERNALS__' in window)) return;
    let unlisten: (() => void) | undefined;
    void getCurrentWindow().onDragDropEvent((event) => {
      if (event.payload.type === 'drop') {
        const archive = event.payload.paths.find((path) => /\.(zip|viksaves)$/i.test(path)) ?? event.payload.paths[0];
        if (archive) void inspectArchive(archive);
      }
    }).then((off) => { unlisten = off; }).catch(() => undefined);
    return () => unlisten?.();
  }, [inspectArchive]);

  const backup = async (containers: SaveContainerSelector[] | null) => {
    let path: string | null;
    try {
      path = await save({
        defaultPath: containers ? 'selected-containers.viksaves' : 'save-backup.viksaves',
        filters: [{ name: 'VIKit save archive', extensions: ['viksaves', 'zip'] }],
      });
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
      return;
    }
    if (typeof path !== 'string') return;
    await run('Backing up…', async () => {
      const result = await api.backupGameSaves(gameId, path, containers, containers == null);
      return `Backup created (${formatBytes(result.bytes)}).`;
    });
  };

  const chooseImport = async () => {
    try {
      const path = await open({ filters: [{ name: 'VIKit save archive', extensions: ['viksaves', 'zip'] }] });
      if (typeof path === 'string') void inspectArchive(path);
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
    }
  };

  const importPending = async () => {
    if (!pendingArchive) return;
    const folder = inspection?.kind === 'folder';
    await run('Importing…', async () => {
      const result = folder
        ? await api.importExternalSaves(gameId, pendingArchive, conflict)
        : await api.importSaveArchive(gameId, pendingArchive, conflict);
      const backup = result.backupPath ? ' Existing data was backed up first.' : '';
      return `${folder ? 'Copied' : 'Imported'} ${result.importedContainers} saved game${result.importedContainers === 1 ? '' : 's'}.${backup}`;
    });
    setInspection(null);
    setPendingArchive(null);
  };

  const exportContainer = async (container: SaveContainerInfo) => {
    const safeName = container.containerName.replace(/[^\w.-]+/g, '-');
    let path: string | null;
    try {
      path = await save({ defaultPath: `${safeName}-v${container.version}.viksaves`, filters: [{ name: 'VIKit save archive', extensions: ['viksaves', 'zip'] }] });
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
      return;
    }
    if (typeof path !== 'string') return;
    await run('Preparing share copy…', async () => {
      const result = await api.exportSaveContainer(gameId, container, path);
      return `Share copy created (${formatBytes(result.bytes)}). Personal settings and machine paths are not included.`;
    });
  };

  const restoreBackup = (path: string) => {
    void inspectArchive(path);
  };

  const deleteContainer = async (container: SaveContainerInfo) => {
    if (!window.confirm(`Delete “${container.displayName}”? It will be moved to the Recycle Bin.`)) return;
    await run('Deleting…', async () => {
      await api.deleteSaveContainer(gameId, container);
      return `Moved “${container.displayName}” to the Recycle Bin.`;
    });
  };

  const chooseImportFolder = async () => {
    try {
      const path = await open({ directory: true });
      if (typeof path === 'string') void inspectFolder(path);
    } catch (error) {
      setStatus({ error: true, message: errorText(error) });
    }
  };

  const selectedContainers = useMemo(() => overview?.containers.filter((container) => selected.has(keyOf(container))) ?? [], [overview, selected]);
  const locked = disabled || Boolean(overview?.running) || busy != null;
  const containerCount = overview?.containers.length ?? 0;
  const totalSize = overview?.totalSizeBytes ?? 0;

  return (
    <div className="space-y-6">
      <Section title="Backup" description="Protect this progress, or bring in an archive or copied save folder. You can also drop an archive here.">
        <Card className="space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-4">
            <div className="min-w-0">
              <div className="text-sm font-medium text-mist-100">
                {overview ? `${containerCount} saved game${containerCount === 1 ? '' : 's'} · ${formatBytes(totalSize)}` : 'Scanning saves…'}
              </div>
              <div className="mt-1 text-xs text-mist-500">Last backup: {time(overview?.lastBackupAt)}</div>
            </div>
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="primary" icon="downloads" disabled={busy != null || containerCount === 0} onClick={() => void backup(null)}>Back up</Button>
              <Button size="sm" icon="plus" disabled={locked} onClick={() => void chooseImport()}>Import archive</Button>
              <Button size="sm" icon="folder" disabled={locked} onClick={() => void chooseImportFolder()}>Import folder</Button>
            </div>
          </div>
          {selectedContainers.length > 0 && (
            <div className="flex items-center justify-between gap-3 border-t border-white/[0.06] pt-3">
              <span className="text-xs text-mist-400">{selectedContainers.length} selected</span>
              <Button size="sm" variant="ghost" disabled={busy != null} onClick={() => void backup(selectedContainers)}>Back up selected</Button>
            </div>
          )}
        </Card>
      </Section>

      {inspection && (
        <div ref={inspectionRef}>
          <Card className="space-y-4 border-sky-400/20">
            <div>
              <div className="text-sm font-medium text-mist-100">Ready to import</div>
              <div className="mt-1 text-xs leading-5 text-mist-500">
                {inspection.containers.length} saved game{inspection.containers.length === 1 ? '' : 's'} · {formatBytes(inspection.totalBytes)}
                {inspection.conflictCount > 0 ? ` · ${inspection.conflictCount} already exist${inspection.conflictCount === 1 ? 's' : ''}` : ' · no conflicts'}
              </div>
            </div>
            {inspection.conflictCount > 0 && (
              <Segmented
                value={conflict}
                onChange={setConflict}
                options={[{ value: 'replace', label: 'Replace existing' }, { value: 'keepBoth', label: 'Keep both' }, { value: 'skip', label: 'Skip existing' }]}
                className="w-full max-w-xl"
              />
            )}
            <div className="flex justify-end gap-2">
              <Button size="sm" variant="ghost" onClick={() => { setInspection(null); setPendingArchive(null); }}>Cancel</Button>
              <Button size="sm" variant="primary" disabled={locked} onClick={() => void importPending()}>Import</Button>
            </div>
          </Card>
        </div>
      )}

      <Section
        title="Saved games"
        action={(
          <div className="flex gap-2">
            <IconButton icon="folder" label="Open save folder" onClick={() => void api.openSavesFolder(gameId).catch((e) => setStatus({ error: true, message: errorText(e) }))} />
            <IconButton icon="refresh" label="Refresh saves" onClick={() => void refresh()} disabled={busy != null} />
          </div>
        )}
      >
        {overview?.running && <div className="mb-3"><Note tone="warn">Close the game before restoring, importing, or deleting saves.</Note></div>}
        <Card className="p-0">
          {overview?.containers.length ? overview.containers.map((container) => {
            const key = keyOf(container);
            return (
              <div key={key} className="grid grid-cols-[22px_minmax(0,1fr)_auto_auto] items-center gap-3 border-b border-white/[0.04] px-4 py-3 last:border-0">
                <input
                  type="checkbox"
                  aria-label={`Select ${container.displayName || container.containerName}`}
                  checked={selected.has(key)}
                  disabled={busy != null}
                  onChange={(event) => setSelected((old) => { const next = new Set(old); if (event.target.checked) next.add(key); else next.delete(key); return next; })}
                  className="h-3.5 w-3.5 accent-sky-400"
                />
                <div className="min-w-0" title={`Version ${container.version} · ${container.blobCount} blob${container.blobCount === 1 ? '' : 's'}`}>
                  <div className="truncate text-sm font-medium text-mist-100">{container.displayName || container.containerName}</div>
                  <div className="mt-0.5 text-xs text-mist-500">{formatDate(container.modifiedAt)}</div>
                </div>
                <div className="text-sm tabular-nums text-mist-400">{formatBytes(container.sizeBytes)}</div>
                <div className="flex justify-end gap-1">
                  <IconButton icon="downloads" label="Share this save" disabled={busy != null} onClick={() => void exportContainer(container)} />
                  <IconButton icon="trash" label="Delete this save" disabled={locked} onClick={() => void deleteContainer(container)} />
                </div>
              </div>
            );
          }) : <div className="px-4 py-8 text-center text-sm text-mist-500">{overview ? 'No saved games yet.' : 'Scanning saves…'}</div>}
        </Card>
      </Section>

      {overview && overview.backups.length > 0 && (
        <Section
          title="Automatic backups"
          action={<Button size="sm" variant="ghost" icon="folder" onClick={() => void api.openSaveBackupsFolder(gameId).catch((e) => setStatus({ error: true, message: errorText(e) }))}>Open folder</Button>}
        >
          <Card className="p-0">
            {overview.backups.slice(0, 3).map((backup) => (
              <div key={backup.path} className="flex items-center justify-between gap-4 border-b border-white/[0.04] px-4 py-3 last:border-0">
                <div className="min-w-0">
                  <div className="text-sm text-mist-100">{time(backup.createdAt)}</div>
                  <div className="mt-0.5 text-xs text-mist-500">{formatBytes(backup.sizeBytes)}</div>
                </div>
                <div className="flex items-center gap-2">
                  {!backup.valid && <Badge tone="warn">Unavailable</Badge>}
                  <Button size="sm" variant="ghost" disabled={locked || !backup.valid} onClick={() => void restoreBackup(backup.path)}>Restore</Button>
                </div>
              </div>
            ))}
          </Card>
        </Section>
      )}

      {external.length > 0 && (
        <Section title="Other save copies" description="Copy saves found in legacy or configured folders. The originals are left unchanged.">
          <Card className="p-0">
            {external.map((location) => (
              <div key={`${location.source}:${location.root}`} className="flex items-center justify-between gap-4 border-b border-white/[0.04] px-4 py-3 last:border-0" title={location.root}>
                <div className="min-w-0">
                  <div className="truncate text-sm text-mist-100">{location.source}</div>
                  <div className="mt-0.5 text-xs text-mist-500">{location.containerCount} saved game{location.containerCount === 1 ? '' : 's'} · {formatBytes(location.totalSizeBytes)}</div>
                </div>
                <Button size="sm" disabled={locked || location.containerCount === 0} onClick={() => void inspectFolder(location.root)}>Import</Button>
              </div>
            ))}
          </Card>
        </Section>
      )}

      {(busy || status) && (
        <div className={`text-xs leading-5 ${status?.error ? 'text-red-300' : 'text-emerald-300'}`} role={status?.error ? 'alert' : 'status'}>
          {busy ?? status?.message}
        </div>
      )}
    </div>
  );
}
