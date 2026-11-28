import { useEffect, useState, type ReactNode } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import type { LauncherActions } from '../actions';
import { EnvEditor } from '../components/EnvEditor';
import { Icon, type IconName } from '../components/Icon';
import { Button, Toggle, inputClass, selectClass } from '../components/ui';
import type { CacheStats, GlobalSettings, HardwareInfo, VictoryStatus } from '../types';
import { clsx, formatBytes } from '../utils';

interface Props {
  settings: GlobalSettings;
  hardware: HardwareInfo | null;
  cacheStats: CacheStats | null;
  victory: VictoryStatus | null;
  actions: LauncherActions;
}

type Tab = 'general' | 'graphics' | 'storage' | 'advanced' | 'diagnostics' | 'system';
const tabs: Array<{ key: Tab; label: string; icon: IconName }> = [
  { key: 'general', label: 'General', icon: 'sliders' },
  { key: 'graphics', label: 'Graphics', icon: 'bolt' },
  { key: 'storage', label: 'Storage', icon: 'drive' },
  { key: 'advanced', label: 'Advanced', icon: 'terminal' },
  { key: 'diagnostics', label: 'Diagnostics', icon: 'cpu' },
  { key: 'system', label: 'System', icon: 'cpu' },
];

export function Settings({ settings, hardware, cacheStats, victory, actions }: Props) {
  const [draft, setDraft] = useState(settings);
  const [tab, setTab] = useState<Tab>('general');
  const [saving, setSaving] = useState(false);
  useEffect(() => setDraft(settings), [settings]);
  const dirty = JSON.stringify(draft) !== JSON.stringify(settings);
  const set = (patch: Partial<GlobalSettings>) => setDraft({ ...draft, ...patch });
  const setDiag = (patch: Partial<GlobalSettings['diagnostics']>) => set({ diagnostics: { ...draft.diagnostics, ...patch } });

  const browseFile = async (apply: (path: string) => void) => {
    const path = await open({ filters: [{ name: 'Executable', extensions: ['exe'] }] });
    if (typeof path === 'string') apply(path);
  };
  const browseDir = async (apply: (path: string) => void) => {
    const path = await open({ directory: true });
    if (typeof path === 'string') apply(path);
  };
  const save = async () => {
    setSaving(true);
    try { await actions.updateSettings(draft); } finally { setSaving(false); }
  };

  return (
    <div className="grid h-full min-h-0 grid-cols-[220px_minmax(0,1fr)]">
      <aside className="border-r border-white/[0.05] bg-ink-925/60 p-3">
        <div className="px-3 pb-3 pt-2 text-[15px] font-semibold text-mist-50">Settings</div>
        {tabs.map((t) => (
          <button key={t.key} type="button" onClick={() => setTab(t.key)} className={clsx('flex h-9 w-full items-center gap-3 rounded-md px-3 text-[13px] font-medium transition', tab === t.key ? 'bg-white/[0.08] text-white' : 'text-mist-400 hover:bg-white/[0.04] hover:text-mist-100')}>
            <Icon name={t.icon} width={15} height={15} /> {t.label}
          </button>
        ))}
      </aside>

      <div className="relative min-h-0 overflow-y-auto">
        <div className="max-w-3xl px-10 py-8 pb-28">
          <h1 className="mb-6 text-[22px] font-semibold tracking-[-0.02em] text-mist-50">{tabs.find((t) => t.key === tab)?.label}</h1>

          {tab === 'general' && (
            <Group>
              <Row label="VIKit runtime" description={victory?.embedded ? `Built-in runtime ready (${victory.resolved})` : victory?.available ? `Using ${victory.resolved}` : 'victory.exe not found — choose it manually'}>
                <PathInput value={draft.victoryPath} placeholder={victory?.embedded ? 'Built-in runtime' : (victory?.detected ?? 'Auto-detect')} onChange={(v) => set({ victoryPath: v })} onBrowse={() => browseFile((p) => set({ victoryPath: p }))} />
              </Row>
              <Row label="Hardware profile" description="Auto picks a profile from detected RAM and VRAM.">
                <select value={draft.profile} onChange={(e) => set({ profile: e.target.value as GlobalSettings['profile'] })} className={clsx(selectClass, 'w-56')}><option value="auto">Auto</option><option value="series-s">Series S</option><option value="series-x">Series X</option></select>
              </Row>
              <div className="py-4"><Toggle checked={draft.autoFetchMetadata} onChange={(autoFetchMetadata) => set({ autoFetchMetadata })} label="Fetch details and artwork automatically" description="Looks up new games on the Steam store when they are added." /></div>
              <Row label="SteamGridDB API key" description="Optional. Unlocks community covers, backgrounds and logos.">
                <input type="password" value={draft.steamgriddbKey ?? ''} placeholder="Not set" onChange={(e) => set({ steamgriddbKey: e.target.value || null })} className={clsx(inputClass, 'w-80 font-mono')} autoComplete="off" spellCheck={false} />
              </Row>
              <Row label="Prepare workers" description="Parallel shader translation jobs.">
                <input type="number" min={1} max={128} value={draft.prepareJobs ?? ''} placeholder="Automatic" onChange={(e) => set({ prepareJobs: e.target.value ? Number(e.target.value) : null })} className={clsx(inputClass, 'w-56')} />
              </Row>
            </Group>
          )}

          {tab === 'graphics' && (
            <Group>
              <Row label="Resolution"><select value={draft.resolution} onChange={(e) => set({ resolution: e.target.value as GlobalSettings['resolution'] })} className={clsx(selectClass, 'w-56')}><option value="1080p">1080p</option><option value="1080p-1440p">1080p → 1440p</option><option value="1440p">1440p</option><option value="4k">4K</option></select></Row>
              <Row label="FPS cap" description="0 means uncapped."><input type="number" min={0} max={1000} value={draft.fpsCap} onChange={(e) => set({ fpsCap: Number(e.target.value) })} className={clsx(inputClass, 'w-56')} /></Row>
              <Row label="Ray tracing"><select value={draft.rayTracing} onChange={(e) => set({ rayTracing: e.target.value as GlobalSettings['rayTracing'] })} className={clsx(selectClass, 'w-56')}><option value="off">Off</option><option value="rt-dxr">RT + Native DXR 1.1</option><option value="rt-trace">RT Trace (software)</option><option value="rt-bvh-aperture">RT + BVH Aperture</option></select></Row>
              <Row label="DLSS mode"><select value={draft.dlssMode} onChange={(e) => set({ dlssMode: e.target.value as GlobalSettings['dlssMode'] })} className={clsx(selectClass, 'w-56')}><option value="off">Off</option><option value="dlaa">DLAA</option><option value="quality">Quality</option><option value="balanced">Balanced</option><option value="performance">Performance</option></select></Row>
              <Row label="Streamline folder" description="Folder containing sl.interposer.dll.">
                <PathInput value={draft.dlssDir} placeholder="Not configured" onChange={(v) => set({ dlssDir: v })} onBrowse={() => browseDir((p) => set({ dlssDir: p }))} />
              </Row>
              <div className="py-4"><Toggle checked={draft.frameGen} onChange={(frameGen) => set({ frameGen })} label="Frame generation" description="Only applies when DLSS is active." /></div>
            </Group>
          )}

          {tab === 'storage' && (
            <Group>
              <Row label="Cache location" description="Shader and pipeline cache.">
                <PathInput value={draft.cacheDir} placeholder="Default location" onChange={(v) => set({ cacheDir: v })} onBrowse={() => browseDir((p) => set({ cacheDir: p }))} />
              </Row>
              <div className="grid grid-cols-3 gap-3 py-5">
                <Metric label="Cache size" value={formatBytes(cacheStats?.sizeBytes)} />
                <Metric label="Files" value={String(cacheStats?.fileCount ?? 0)} />
                <Metric label="Disk free" value={formatBytes(cacheStats?.diskFreeBytes)} />
              </div>
              <div className="flex flex-wrap gap-2 py-4">
                <Button size="sm" icon="folder" onClick={actions.openCacheFolder}>Open cache</Button>
                <Button size="sm" icon="terminal" onClick={actions.openLogsFolder}>Open logs</Button>
                <Button size="sm" icon="folder" onClick={actions.openConfigFolder}>Launcher data</Button>
                <Button size="sm" variant="ghost" icon="refresh" onClick={actions.refreshCacheStats}>Refresh</Button>
              </div>
            </Group>
          )}

          {tab === 'advanced' && (
            <div>
              <h2 className="mb-1 text-sm font-semibold text-mist-100">Runtime optimization switches</h2>
              <p className="mb-2 text-xs text-mist-500">Proven optimizations are enabled by default; toggling any switch writes an explicit override below.</p>
              <div className="mb-8">
                <Group>
                  {runtimeToggles.map((t) => {
                    const checked = draft.envOverrides[t.key] !== undefined ? draft.envOverrides[t.key] === '1' : t.defaultOn;
                    return (
                      <div key={t.key} className="py-4">
                        <Toggle checked={checked} onChange={(on) => set({ envOverrides: withOverride(draft.envOverrides, t.key, on === t.defaultOn ? null : on ? '1' : '0') })} label={t.label} description={`${t.description} (${t.key})`} />
                      </div>
                    );
                  })}
                  <Row label="Direct descriptor tracking" description="Verify logs both channels; On skips the full descriptor-heap scan (VIKIT_DIRECT_DESCRIPTORS).">
                    <select value={draft.envOverrides.VIKIT_DIRECT_DESCRIPTORS ?? ''} onChange={(e) => set({ envOverrides: withOverride(draft.envOverrides, 'VIKIT_DIRECT_DESCRIPTORS', e.target.value || null) })} className={clsx(selectClass, 'w-56')}>
                      <option value="">Off</option><option value="verify">Verify</option><option value="1">On</option>
                    </select>
                  </Row>
                </Group>
              </div>
              <p className="mb-4 text-sm text-mist-400">Raw VICTORY_* / VIKIT_* environment overrides applied to every launch.</p>
              <EnvEditor value={draft.envOverrides} onChange={(envOverrides) => set({ envOverrides })} />
            </div>
          )}

          {tab === 'diagnostics' && (
            <div>
              <p className="mb-4 text-sm text-mist-400">Profile and A/B runs use the diagnostics runtime. It is slower than the normal runtime; use it to measure, not to play.</p>
              <Group>
                <div className="py-4"><Toggle checked={draft.diagnostics.enabled} onChange={(enabled) => setDiag({ enabled })} label="Launch with the diagnostics runtime" description={victory?.diagnostics ? `Ready (${victory.diagnostics})` : 'Not available in this build: place victory-diag.exe beside the launcher'} /></div>
                <Row label="Profile at (seconds)" description="Timeline profile at these times after start, joined by + (e.g. 150+300). Empty: no profile.">
                  <input value={draft.diagnostics.profileAt} placeholder="No profile" onChange={(e) => setDiag({ profileAt: e.target.value })} className={clsx(inputClass, 'w-56 font-mono')} spellCheck={false} />
                </Row>
                <Row label="Frames per profile" description="0 uses the runtime's default (3).">
                  <input type="number" min={0} max={600} value={draft.diagnostics.profileFrames} onChange={(e) => setDiag({ profileFrames: Number(e.target.value) || 0 })} className={clsx(inputClass, 'w-56')} />
                </Row>
                <Row label="A/B switches" description="<seconds>,<switch>[,<switch>..]: switches flip in turn while the game runs; frame times are logged per phase.">
                  <input value={draft.diagnostics.ab} placeholder="e.g. 30,VICTORY_FAULT_UNLOCKED" onChange={(e) => setDiag({ ab: e.target.value })} className={clsx(inputClass, 'w-80 font-mono')} spellCheck={false} />
                </Row>
              </Group>
              <div className="flex flex-wrap gap-2 py-4">
                <Button size="sm" icon="terminal" onClick={actions.openLogsFolder}>Open logs and profiles</Button>
              </div>
            </div>
          )}

          {tab === 'system' && (
            <Group>
              <Row label="Suggested profile"><span className="text-sm font-medium text-mist-100">{hardware?.suggestedProfile === 'series-s' ? 'Series S' : 'Series X'}</span></Row>
              <Row label="Memory"><span className="text-sm text-mist-100">{formatBytes(hardware?.ramBytes)}</span></Row>
              <Row label="Video memory"><span className="text-sm text-mist-100">{formatBytes(hardware?.vramBytes)}</span></Row>
              <Row label="GPU"><span className="text-right text-sm text-mist-100">{hardware?.gpuNames.join(', ') || hardware?.gpuVendor || 'Unknown'}</span></Row>
              <div className="py-4 text-xs leading-5 text-mist-500">{hardware?.suggestionReason ?? 'Detecting…'}</div>
            </Group>
          )}
        </div>

        {dirty && (
          <div className="animate-fade-in sticky bottom-0 flex items-center justify-between border-t border-white/[0.06] bg-ink-900/95 px-10 py-3 backdrop-blur-sm">
            <span className="text-sm text-mist-300">You have unsaved changes</span>
            <div className="flex gap-2">
              <Button variant="ghost" onClick={() => setDraft(settings)}>Discard</Button>
              <Button variant="primary" disabled={saving} onClick={save}>{saving ? 'Saving…' : 'Save changes'}</Button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

const runtimeToggles: Array<{ key: string; label: string; description: string; defaultOn: boolean }> = [
  { key: 'VIKIT_GPU_DETILE', label: 'GPU texture detiling', description: 'Detile console textures on the GPU compute queue instead of the CPU', defaultOn: true },
  { key: 'VIKIT_VIEW_DESC_CACHE', label: 'Descriptor view cache', description: 'Reuse static null and per-thread texture descriptors via fast copies', defaultOn: true },
  { key: 'VIKIT_XMEM_DISCARD_UNMAPPED', label: 'Discard freed physical pages', description: 'Release physical RAM once freed console pages have no active views', defaultOn: true },
  { key: 'VIKIT_POOL_BLOCK_PRIORITY', label: 'VRAM pool priority & sweep', description: 'Evict cold texture pools and idle render targets earlier to keep VRAM headroom', defaultOn: true },
  { key: 'VIKIT_REAL_OCCLUSION', label: 'Occlusion queries', description: 'Real occlusion queries and predication so hidden draws are skipped on the GPU', defaultOn: true },
  { key: 'VIKIT_SUBRESOURCE_DETILE', label: 'Partial texture updates', description: 'Re-detile and upload only the mips and slices that changed', defaultOn: true },
  { key: 'VIKIT_SMART_SYNC', label: 'Lighter pipeline syncs', description: 'Skip full UAV barriers for cache-only sync points', defaultOn: true },
  { key: 'VIKIT_P4_WS_TRIM', label: 'Aggressive working-set trim', description: 'Losslessly trim unused process RAM when free system memory drops below 6 GiB', defaultOn: true },
];

function withOverride(env: Record<string, string>, key: string, value: string | null): Record<string, string> {
  const next = { ...env };
  if (value === null) delete next[key];
  else next[key] = value;
  return next;
}

function Group({ children }: { children: ReactNode }) {
  return <div className="divide-y divide-white/[0.05] border-y border-white/[0.05]">{children}</div>;
}
function Row({ label, description, children }: { label: string; description?: string; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-8 py-4">
      <div className="min-w-0">
        <div className="text-sm text-mist-100">{label}</div>
        {description && <div className="mt-0.5 truncate text-xs text-mist-500">{description}</div>}
      </div>
      <div className="flex shrink-0 justify-end">{children}</div>
    </div>
  );
}
function PathInput({ value, placeholder, onChange, onBrowse }: { value: string | null; placeholder: string; onChange: (v: string | null) => void; onBrowse: () => void }) {
  return (
    <div className="flex w-80 gap-1.5">
      <input value={value ?? ''} placeholder={placeholder} onChange={(e) => onChange(e.target.value || null)} className={inputClass} />
      <Button onClick={onBrowse}>Browse</Button>
    </div>
  );
}
function Metric({ label, value }: { label: string; value: string }) {
  return <div className="rounded-md bg-white/[0.03] p-3"><div className="text-[11px] text-mist-500">{label}</div><div className="mt-1 text-lg font-semibold tabular-nums text-mist-50">{value}</div></div>;
}
