import { useCallback, useEffect, useMemo, useState } from 'react';
import { open, save } from '@tauri-apps/plugin-dialog';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { api, errorText } from '../api';
import type { ArchiveInspection, SaveConflictChoice, SaveContainerInfo, SaveContainerSelector, SaveOverview } from '../types';
import { formatBytes, formatDate } from '../utils';
import { Badge, Card, Group, Note, Row, Section, Segmented, Status } from './form';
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
  const [conflict, setConflict] = useState<SaveConflictChoice>('keepBoth');
  const [inspection, setInspection] = useState<ArchiveInspection | null>(null);
  const [pendingArchive, setPendingArchive] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [status, setStatus] = useState<{ error: boolean; message: string } | null>(null);

  const refresh = useCallback(async () => {
    const [next, found] = await Promise.all([api.getSaveOverview(gameId), api.discoverGameSaves(gameId)]);
    setOverview(next);
    setExternal(found.filter((location) => !location.current));
  }, [gameId]);

  useEffect(() => {
    void refresh().catch((error) => setStatus({ error: true, message: errorText(error) }));
  }, [refresh]);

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
      if (result.conflictCount > 0) setStatus({ error: false, message: `Ready to import; ${result.conflictCount} existing container${result.conflictCount === 1 ? '' : 's'} will conflict.` });
      else setStatus({ error: false, message: 'Archive is valid and ready to import.' });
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
    const path = await save({
      defaultPath: containers ? 'selected-containers.viksaves' : 'save-backup.viksaves',
      filters: [{ name: 'VIKit save archive', extensions: ['viksaves', 'zip'] }],
    });
    if (typeof path !== 'string') return;
    await run('Backing up…', async () => {
      const result = await api.backupGameSaves(gameId, path, containers, containers == null);
      return `Backed up ${result.containers} container${result.containers === 1 ? '' : 's'} (${formatBytes(result.bytes)}) to ${result.path}.`;
    });
  };

  const chooseImport = async () => {
    const path = await open({ filters: [{ name: 'VIKit save archive', extensions: ['viksaves', 'zip'] }] });
    if (typeof path === 'string') void inspectArchive(path);
  };

  const importPending = async () => {
    if (!pendingArchive) return;
    await run('Importing…', async () => {
      const result = await api.importSaveArchive(gameId, pendingArchive, conflict);
      const backup = result.backupPath ? ` Existing data was first backed up to ${result.backupPath}.` : '';
      return `Imported ${result.importedContainers}, skipped ${result.skippedContainers}, kept both as ${result.renamedContainers}.${backup}`;
    });
    setInspection(null);
    setPendingArchive(null);
  };

  const exportContainer = async (container: SaveContainerInfo) => {
    const safeName = container.containerName.replace(/[^\w.-]+/g, '-');
    const path = await save({ defaultPath: `${safeName}-v${container.version}.viksaves`, filters: [{ name: 'VIKit save archive', extensions: ['viksaves', 'zip'] }] });
    if (typeof path !== 'string') return;
    await run('Exporting…', async () => {
      const result = await api.exportSaveContainer(gameId, container, path);
      return `Exported “${container.displayName}” without machine paths or user names (${formatBytes(result.bytes)}).`;
    });
  };

  const restoreBackup = (path: string) => {
    void inspectArchive(path);
  };

  const deleteContainer = async (container: SaveContainerInfo) => {
    if (!window.confirm(`Move “${container.displayName}” version ${container.version} to the Recycle Bin?`)) return;
    await run('Deleting…', async () => {
      await api.deleteSaveContainer(gameId, container);
      return `Moved “${container.displayName}” to the Recycle Bin.`;
    });
  };

  const importExternal = async (path: string, label: string) => {
    await run('Importing…', async () => {
      const result = await api.importExternalSaves(gameId, path, conflict);
      return `Copied ${result.importedContainers} container${result.importedContainers === 1 ? '' : 's'} from ${label}; the original folder was not moved or changed.`;
    });
  };

  const selectedContainers = useMemo(() => overview?.containers.filter((container) => selected.has(keyOf(container))) ?? [], [overview, selected]);
  const locked = disabled || Boolean(overview?.running) || busy != null;

  return (
    <div className="space-y-8">
      <Section
        title="Save containers"
        description="Newest committed versions only. Incomplete staging folders left by an interrupted write are ignored. Drop a .viksaves or .zip archive anywhere in this window to check it."
        action={(
          <div className="flex gap-2">
            <Button size="sm" icon="refresh" onClick={() => void refresh()} disabled={busy != null}>Refresh</Button>
            <Button size="sm" icon="folder" onClick={() => void api.openSavesFolder(gameId).catch((e) => setStatus({ error: true, message: errorText(e) }))}>Open folder</Button>
          </div>
        )}
      >
        {overview?.running && <div className="mb-3"><Note tone="warn">The game is running. Importing, restoring, or deleting saves is disabled until it exits.</Note></div>}
        <Card className="p-0">
          <div className="grid grid-cols-[24px_minmax(0,1.5fr)_80px_90px_120px_90px] items-center gap-3 border-b border-white/[0.06] px-4 py-2.5 text-[11px] font-medium text-mist-500">
            <span /><span>Container</span><span>Version</span><span>Size</span><span>Modified</span><span className="text-right">Actions</span>
          </div>
          {overview?.containers.length ? overview.containers.map((container) => {
            const key = keyOf(container);
            return (
              <div key={key} className="grid grid-cols-[24px_minmax(0,1.5fr)_80px_90px_120px_90px] items-center gap-3 border-b border-white/[0.04] px-4 py-3 last:border-0">
                <input
                  type="checkbox"
                  checked={selected.has(key)}
                  disabled={busy != null}
                  onChange={(event) => setSelected((old) => { const next = new Set(old); if (event.target.checked) next.add(key); else next.delete(key); return next; })}
                  className="h-3.5 w-3.5 accent-sky-400"
                />
                <div className="min-w-0">
                  <div className="truncate text-sm font-medium text-mist-100">{container.displayName || container.containerName}</div>
                  <div className="mt-0.5 truncate text-[11px] text-mist-500">{container.containerName} · {container.blobCount} blob{container.blobCount === 1 ? '' : 's'} · user {container.userId}</div>
                </div>
                <div className="text-sm tabular-nums text-mist-300">v{container.version}</div>
                <div className="text-sm tabular-nums text-mist-300">{formatBytes(container.sizeBytes)}</div>
                <div className="text-xs text-mist-400">{formatDate(container.modifiedAt)}</div>
                <div className="flex justify-end gap-1">
                  <IconButton icon="downloads" label="Export for sharing" disabled={busy != null} onClick={() => void exportContainer(container)} />
                  <IconButton icon="trash" label="Move to Recycle Bin" disabled={locked} onClick={() => void deleteContainer(container)} />
                </div>
              </div>
            );
          }) : <div className="px-4 py-8 text-center text-sm text-mist-500">{overview ? 'No committed save containers found.' : 'Scanning saves…'}</div>}
        </Card>
      </Section>

      <Section title="Backup and restore" description="Archives are ordinary zip files with a small JSON header. Shared exports contain only container data, not settings.ini, local storage, machine paths, or user names.">
        <Group>
          <Row label="Create backup" description="Backups write atomically beside the archive path; a failed write never replaces a good archive.">
            <div className="flex gap-2">
              <Button size="sm" icon="downloads" disabled={busy != null || !overview?.containers.length} onClick={() => void backup(null)}>Back up all</Button>
              <Button size="sm" variant="ghost" disabled={busy != null || selectedContainers.length === 0} onClick={() => void backup(selectedContainers)}>Back up selected ({selectedContainers.length})</Button>
            </div>
          </Row>
          <Row label="Import archive" description="The archive is validated first. Existing saves that would be replaced are backed up automatically.">
            <Button size="sm" icon="plus" disabled={locked} onClick={() => void chooseImport()}>Choose archive…</Button>
          </Row>
          <Row label="When a container exists" description="Keep both writes the incoming copy as a new version; skip leaves the current save untouched.">
            <Segmented value={conflict} onChange={setConflict} options={[{ value: 'replace', label: 'Replace' }, { value: 'keepBoth', label: 'Keep both' }, { value: 'skip', label: 'Skip' }]} className="w-80" />
          </Row>
          <Row label="Automatic backups" description="Configured at the top of this Saves page. Archives are kept next to the saves, never in the removable cache.">
            <Button size="sm" variant="ghost" icon="folder" onClick={() => void api.openSaveBackupsFolder(gameId).catch((e) => setStatus({ error: true, message: errorText(e) }))}>Open backups</Button>
          </Row>
          <Row label="Last backup" description={overview?.lastBackupAt ? 'Newest automatic backup in the save-backups folder.' : 'No automatic backup has been found yet.'}>
            <Badge tone={overview?.lastBackupAt ? 'ok' : 'muted'}>{time(overview?.lastBackupAt)}</Badge>
          </Row>
        </Group>
      </Section>

      {inspection && (
        <Section title="Archive check">
          <Card className="space-y-4">
            <div className="flex flex-wrap items-center gap-2">
              <Badge tone="ok">Valid archive</Badge>
              <Badge tone="muted">{inspection.containers.length} container{inspection.containers.length === 1 ? '' : 's'}</Badge>
              <Badge tone="muted">{formatBytes(inspection.totalBytes)}</Badge>
              {inspection.conflictCount > 0 && <Badge tone="warn">{inspection.conflictCount} conflict{inspection.conflictCount === 1 ? '' : 's'}</Badge>}
            </div>
            <div className="space-y-1 text-xs leading-5 text-mist-400">
              <div>Containers: {inspection.containers.map((container) => `${container.displayName} v${container.version}`).join(', ') || 'none'}</div>
              {inspection.includesSettings && <div>Includes settings.ini. The file is imported only into this game's data folder and is not rewritten.</div>}
            </div>
            <div className="flex justify-end gap-2">
              <Button size="sm" variant="ghost" onClick={() => { setInspection(null); setPendingArchive(null); }}>Cancel</Button>
              <Button size="sm" variant="primary" disabled={locked} onClick={() => void importPending()}>Import archive</Button>
            </div>
          </Card>
        </Section>
      )}

      {overview && overview.backups.length > 0 && (
        <Section title="Automatic backups" description="Restore one of the newest automatic backups. The conflict choice above controls existing containers.">
          <Card className="p-0">
            {overview.backups.slice(0, 5).map((backup) => (
              <div key={backup.path} className="flex items-center justify-between gap-4 border-b border-white/[0.04] px-4 py-3 last:border-0">
                <div className="min-w-0">
                  <div className="truncate text-sm text-mist-100">{backup.path.split(/[\\/]/).pop()}</div>
                  <div className="mt-0.5 text-xs text-mist-500">{time(backup.createdAt)} · {formatBytes(backup.sizeBytes)}</div>
                </div>
                <div className="flex items-center gap-2">
                  <Badge tone={backup.valid ? 'ok' : 'warn'}>{backup.valid ? 'valid' : 'not importable'}</Badge>
                  <Button size="sm" variant="ghost" disabled={locked || !backup.valid} onClick={() => void restoreBackup(backup.path)}>Restore</Button>
                </div>
              </div>
            ))}
          </Card>
        </Section>
      )}

      {external.length > 0 && (
        <Section title="Saves found elsewhere" description="These are copies in legacy or configured data folders. Import copies files only; the source is never moved or changed.">
          <Card className="p-0">
            {external.map((location) => (
              <div key={`${location.source}:${location.root}`} className="flex items-center justify-between gap-4 border-b border-white/[0.04] px-4 py-3 last:border-0">
                <div className="min-w-0">
                  <div className="truncate text-sm text-mist-100">{location.source}</div>
                  <div className="mt-0.5 truncate text-xs text-mist-500">{location.root}</div>
                  <div className="mt-0.5 text-xs text-mist-500">{location.containerCount} container{location.containerCount === 1 ? '' : 's'} · {formatBytes(location.totalSizeBytes)} · newest {time(location.newestModifiedAt)}</div>
                </div>
                <Button size="sm" disabled={locked || location.containerCount === 0} onClick={() => void importExternal(location.root, location.source)}>Import copy</Button>
              </div>
            ))}
          </Card>
        </Section>
      )}

      <div className="text-xs leading-5">
        {busy ? <span className="text-mist-300">{busy}</span> : <Status busy={false} status={status}>Backups and imports are validated before use. Exported sharing archives omit settings, local storage, user folder names, and machine paths.</Status>}
      </div>
    </div>
  );
}

