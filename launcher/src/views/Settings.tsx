import { useEffect, useState, type ReactNode } from 'react';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import type { LauncherActions } from '../actions';
import { api, errorText } from '../api';
import { EnvEditor } from '../components/EnvEditor';
import { Icon, type IconName } from '../components/Icon';
import { ProgressBar } from '../components/ProgressBar';
import { Badge, Code, Group, Metric, Note, PathInput, Row, Section, Status, ToggleRow } from '../components/form';
import { Button, IconButton, inputClass, selectClass } from '../components/ui';
import { UpscalerAlert } from '../components/UpscalerAlert';
import type { CacheStats, DlssPreset, DlssgSm86Status, GlobalSettings, HardwareInfo, RuntimeProfile, RuntimeStatusEntry, TitlePackStatus, VictoryStatus } from '../types';
import { clsx, formatBytes, isLarpActive, renderScalePreview, titleScaleForPercent } from '../utils';

interface Props {
  settings: GlobalSettings;
  hardware: HardwareInfo | null;
  cacheStats: CacheStats | null;
  victory: VictoryStatus | null;
  runtimes: RuntimeStatusEntry[];
  actions: LauncherActions;
}

type Tab = 'general' | 'graphics' | 'performance' | 'storage' | 'runtimes' | 'advanced' | 'diagnostics' | 'system';
const tabs: Array<{ key: Tab; label: string; icon: IconName; hint: string }> = [
  { key: 'general', label: 'General', icon: 'sliders', hint: 'Runtime, library and shader preparation' },
  { key: 'graphics', label: 'Graphics', icon: 'bolt', hint: 'Display, upscaling and frame generation' },
  { key: 'performance', label: 'Performance', icon: 'gauge', hint: 'Overlay, latency, caches and input' },
  { key: 'storage', label: 'Storage', icon: 'drive', hint: 'Cache and maintenance' },
  { key: 'runtimes', label: 'Runtimes', icon: 'layers', hint: 'Runtime builds' },
  { key: 'advanced', label: 'Advanced', icon: 'terminal', hint: 'Switches and overrides' },
  { key: 'diagnostics', label: 'Diagnostics', icon: 'cpu', hint: 'Profiles and logs' },
  { key: 'system', label: 'System', icon: 'monitor', hint: 'Detected hardware' },
];

export function Settings({ settings, hardware, cacheStats, victory, runtimes, actions }: Props) {
  const [draft, setDraft] = useState(settings);
  const [tab, setTab] = useState<Tab>('general');
  const [saving, setSaving] = useState(false);
  const [installingStreamline, setInstallingStreamline] = useState(false);
  const [streamlineStatus, setStreamlineStatus] = useState<{ error: boolean; message: string } | null>(null);
  const [installingFsr, setInstallingFsr] = useState(false);
  const [fsrStatus, setFsrStatus] = useState<{ error: boolean; message: string } | null>(null);
  const [installingDlssgSm86, setInstallingDlssgSm86] = useState(false);
  const [dlssgSm86Status, setDlssgSm86Status] = useState<DlssgSm86Status | null>(null);
  const [dlssgProgress, setDlssgProgress] = useState<{ done: number; total: number } | null>(null);
  const [editingRuntime, setEditingRuntime] = useState<RuntimeProfile | null>(null);
  const [showAdvancedRuntime, setShowAdvancedRuntime] = useState(false);
  const [detected, setDetected] = useState(hardware);
  const [packStatus, setPackStatus] = useState<TitlePackStatus | null>(null);
  const isLarp = isLarpActive(runtimes);
  // The bundled runtime keeps latency and caches elsewhere: this tab is the
  // overlay and controllers only.
  const tabList = isLarp
    ? tabs.map((t) => (t.key === 'performance' ? { ...t, label: 'Overlay & input', hint: 'Performance overlay and controllers' } : t))
    : tabs;
  const current = tabList.find((t) => t.key === tab);
  useEffect(() => setDraft(settings), [settings]);
  useEffect(() => setDetected(hardware), [hardware]);
  useEffect(() => {
    let live = true;
    api.inspectTitlePack(draft.titlePackDir)
      .then((status) => live && setPackStatus(status))
      .catch(() => live && setPackStatus(null));
    return () => { live = false; };
  }, [draft.titlePackDir]);
  const dirty = JSON.stringify(draft) !== JSON.stringify(settings);
  const set = (patch: Partial<GlobalSettings>) => setDraft({ ...draft, ...patch });
  const setDiag = (patch: Partial<GlobalSettings['diagnostics']>) => set({ diagnostics: { ...draft.diagnostics, ...patch } });
  const refreshHardware = async () => {
    try {
      setDetected(await api.getHardwareInfo());
    } catch (error) {
      actions.notify(errorText(error), 'error');
    }
  };

  const browseFile = async (apply: (path: string) => void) => {
    const path = await open({ filters: [{ name: 'Executable', extensions: ['exe'] }] });
    if (typeof path === 'string') apply(path);
  };
  const browseDir = async (apply: (path: string) => void) => {
    const path = await open({ directory: true });
    if (typeof path === 'string') apply(path);
  };
  const installStreamline = async () => {
    setInstallingStreamline(true);
    setStreamlineStatus(null);
    try {
      const dlssDir = await api.installNvidiaStreamline();
      setDraft((previous) => ({ ...previous, dlssDir }));
      setStreamlineStatus({ error: false, message: 'Streamline is ready. Save changes to use this folder on the next launch.' });
    } catch (error) {
      setStreamlineStatus({ error: true, message: errorText(error) });
    } finally {
      setInstallingStreamline(false);
    }
  };
  const installFidelityFx = async () => {
    setInstallingFsr(true);
    setFsrStatus(null);
    try {
      const fsrDir = await api.installAmdFidelityFx();
      setDraft((previous) => ({ ...previous, fsrDir }));
      setFsrStatus({ error: false, message: 'AMD FidelityFX SDK v2.3.0 (FSR 3.1 / FSR 4 + FG) is verified and ready. Save changes to keep this folder.' });
    } catch (error) {
      setFsrStatus({ error: true, message: errorText(error) });
    } finally {
      setInstallingFsr(false);
    }
  };
  const refreshDlssgSm86 = async () => {
    try {
      setDlssgSm86Status(await api.getDlssgSm86Status());
    } catch {
      setDlssgSm86Status(null);
    }
  };
  useEffect(() => { void refreshDlssgSm86(); }, [detected]);
  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    listen<{ done: number; total: number }>('dlssg-sm86-progress', (event) => {
      if (live) setDlssgProgress(event.payload);
    }).then((stop) => { unlisten = stop; }).catch(() => {});
    return () => { live = false; unlisten?.(); };
  }, []);
  useEffect(() => {
    const onFocus = () => { void refreshDlssgSm86(); };
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, []);
  useEffect(() => {
    if (!dlssgSm86Status) return;
    const names = detected?.gpuNames.join(' ') ?? '';
    const rtx20or30 = detected?.gpuVendor === 'nvidia' && /(rtx 20|rtx 30|2\d{3}|3\d{3})/i.test(names);
    setDraft((previous) => {
      if (previous.frameGenMode === 'dlss' && rtx20or30) {
        return dlssgSm86Status.available
          ? { ...previous, frameGenMode: 'dlss-sm86', frameGen: true }
          : { ...previous, frameGenMode: 'fsr', frameGenMultiplier: 2 };
      }
      if (previous.frameGenMode === 'dlss-sm86' && !dlssgSm86Status.available) {
        return { ...previous, frameGenMode: 'fsr', frameGenMultiplier: 2 };
      }
      return previous;
    });
  }, [dlssgSm86Status, detected]);
  const installDlssgSm86 = async (): Promise<boolean> => {
    setInstallingDlssgSm86(true);
    setDlssgProgress(null);
    try {
      await api.installDlssgSm86();
      await refreshDlssgSm86();
      return true;
    } catch (error) {
      actions.notify(errorText(error), 'error');
      return false;
    } finally {
      setInstallingDlssgSm86(false);
      setDlssgProgress(null);
    }
  };
  const removeDlssgSm86 = async () => {
    try {
      await api.removeDlssgSm86();
      await refreshDlssgSm86();
      if (draft.frameGenMode === 'dlss-sm86') set({ frameGenMode: 'fsr', frameGenMultiplier: 2 });
    } catch (error) {
      actions.notify(errorText(error), 'error');
    }
  };
  const save = async () => {
    setSaving(true);
    try { await actions.updateSettings(draft); } finally { setSaving(false); }
  };

  return (
    <div className="grid h-full min-h-0 grid-cols-[220px_minmax(0,1fr)]">
      <aside className="flex flex-col gap-0.5 border-r border-white/[0.05] bg-ink-925/60 p-3">
        <div className="px-3 pb-3 pt-2 text-[15px] font-semibold text-mist-50">Settings</div>
        {tabList.map((t) => (
          <button key={t.key} type="button" onClick={() => setTab(t.key)} className={clsx('flex h-9 w-full items-center gap-3 rounded-lg px-3 text-left text-[13px] font-medium outline-none transition focus-visible:ring-2 focus-visible:ring-white/30', tab === t.key ? 'bg-white/[0.08] text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.04)]' : 'text-mist-400 hover:bg-white/[0.04] hover:text-mist-100')}>
            <Icon name={t.icon} width={15} height={15} className="shrink-0" />
            <span className="truncate">{t.label}</span>
          </button>
        ))}
      </aside>

      <div className="relative flex min-h-0 flex-col overflow-hidden">
        <div className="min-h-0 flex-1 overflow-y-auto">
          <div className="max-w-3xl px-10 py-8 pb-28">
          <div className="mb-8 flex items-end justify-between gap-4">
            <div>
              <h1 className="text-[22px] font-semibold tracking-[-0.02em] text-mist-50">{current?.label}</h1>
              <p className="mt-1 text-[13px] text-mist-500">{current?.hint}</p>
            </div>
            {tab === 'system' && <Button size="sm" icon="refresh" onClick={refreshHardware}>Refresh</Button>}
          </div>

          {tab === 'general' && (
            <div className="space-y-8">
              <Section title="Runtime">
                <Group>
                  <Row label="Runtime" description={victory?.embedded ? `Built-in runtime (${victory.resolved})` : victory?.available ? `Using ${victory.resolved}` : 'None found. Choose one, or place it beside the launcher.'}>
                    <PathInput value={draft.victoryPath} placeholder={victory?.embedded ? 'Built-in runtime' : (victory?.detected ?? 'Auto-detect')} onChange={(v) => set({ victoryPath: v })} onBrowse={() => browseFile((p) => set({ victoryPath: p }))} />
                  </Row>
                  {isLarp && (
                    <Row
                      label="Title Pack"
                      description={<>
                        <span className="block">Profile, shader rules and pipeline list. Blank: found per game.</span>
                        <span className="mt-2 block"><TitlePackPill status={packStatus} configured={Boolean(draft.titlePackDir)} /></span>
                      </>}
                    >
                      <PathInput value={draft.titlePackDir} placeholder="Auto-detect per game" onChange={(v) => set({ titlePackDir: v })} onBrowse={() => browseDir((p) => set({ titlePackDir: p }))} />
                    </Row>
                  )}
                  <Row label="Console profile" description="Auto picks from the detected hardware. Each game can override it.">
                    <div className="w-80"><select value={draft.profile} onChange={(e) => set({ profile: e.target.value as GlobalSettings['profile'] })} className={selectClass}><option value="auto">Auto ({detected?.suggestedProfile === 'series-s' ? 'Series S' : 'Series X'})</option><option value="series-s">Series S</option><option value="series-x">Series X</option></select></div>
                  </Row>
                </Group>
              </Section>

              <Section title="Library">
                <Group>
                  <ToggleRow checked={draft.autoFetchMetadata} onChange={(autoFetchMetadata) => set({ autoFetchMetadata })} label="Fetch details and artwork" description="Looks up new games on the Steam store." />
                  <Row label="SteamGridDB API key" description="Optional. Adds community covers, backgrounds and logos.">
                    <div className="w-80"><input type="password" value={draft.steamgriddbKey ?? ''} placeholder="Not set" onChange={(e) => set({ steamgriddbKey: e.target.value || null })} className={clsx(inputClass, 'font-mono')} autoComplete="off" spellCheck={false} /></div>
                  </Row>
                  <ToggleRow checked={draft.menu} onChange={(menu) => set({ menu })} label="In-game menu" description="Draws VIKit Menu over the game. Open it with F7 or RB + D-pad left." />
                  {isLarp && draft.menu && (
                    <div className="py-4"><Note>Mods may use the same keys. Set <Code>LARP_MENU_KEYS</Code> (for example <Code>open=F8</Code>) under Advanced to change them.</Note></div>
                  )}
                </Group>
              </Section>

              <Section title="Shader preparation">
                <Group>
                  <ToggleRow checked={draft.prepareAllBeforePlay} onChange={(prepareAllBeforePlay) => set({ prepareAllBeforePlay })} label="Prepare all shaders before playing" description="One longer wait after installs and updates, no pauses in play." />
                  {isLarp && (
                    <ToggleRow checked={draft.fastWarm} onChange={(fastWarm) => set({ fastWarm })} label="Fast first-run warm" description="Warms only the pipelines an earlier run drew. Off warms the full recorded library." />
                  )}
                  <Row label="Translation workers" description="Parallel translation jobs. Automatic: all but two cores.">
                    <div className="w-80"><input type="number" min={1} max={128} value={draft.prepareJobs ?? ''} placeholder="Automatic" onChange={(e) => set({ prepareJobs: e.target.value ? Number(e.target.value) : null })} className={inputClass} /></div>
                  </Row>
                  <Row label="Driver compile workers" description="Parallel driver compiles. More is not always faster.">
                    <div className="w-80"><input type="number" min={1} max={64} value={draft.prepareDriverWorkers ?? ''} placeholder="Automatic" onChange={(e) => set({ prepareDriverWorkers: e.target.value ? Number(e.target.value) : null })} className={inputClass} /></div>
                  </Row>
                </Group>
              </Section>
            </div>
          )}

          {tab === 'runtimes' && (
            <div className="space-y-8">
              <div className="flex items-center justify-between gap-4">
                <p className="text-[13px] text-mist-400">Each runtime keeps its own shader cache.</p>
                <div className="flex shrink-0 gap-2">
                  <Button size="sm" icon="refresh" onClick={actions.refreshRuntimes}>Refresh</Button>
                  <Button
                    size="sm"
                    variant="primary"
                    icon="plus"
                    onClick={() => {
                      setShowAdvancedRuntime(false);
                      setEditingRuntime({ id: '', name: '', path: '', cacheDir: null, envOverrides: {}, notes: '', addedAt: 0 });
                    }}
                  >
                    Add runtime
                  </Button>
                </div>
              </div>

              <div className="space-y-2.5">
                {runtimes.map((rt) => {
                  const profile = rt.id ? settings.runtimes.find((r) => r.id === rt.id) ?? null : null;
                  return (
                    <div key={rt.id ?? 'builtin'} className={clsx('rounded-xl border bg-ink-900 p-5 shadow-card transition', rt.isActive ? 'border-white/[0.16]' : 'border-white/[0.06]')}>
                      <div className="flex items-start justify-between gap-4">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-sm font-semibold text-mist-50">{rt.name}</span>
                            {rt.isActive && <Badge tone="ok">Active</Badge>}
                            {!rt.capabilities.exists && <Badge tone="error">File not found</Badge>}
                          </div>
                          {rt.notes && <div className="mt-1 text-xs text-mist-400">{rt.notes}</div>}
                          <div className="mt-3 flex flex-wrap gap-1.5">
                            <CapBadge label="Script mods" ok={rt.capabilities.supportsLoadDlls} />
                            <CapBadge label="Viper" ok={rt.capabilities.supportsViper} />
                            <CapBadge label="DLSS" ok={rt.capabilities.supportsDlss} />
                            <CapBadge label="FSR 3.1" ok={rt.capabilities.supportsFsr} />
                            {rt.capabilities.supportsLarp ? (
                              <>
                                <CapBadge label="Title Packs" ok />
                                <CapBadge label="DualSense" ok />
                              </>
                            ) : (
                              <CapBadge label="Ray Tracing" ok={rt.capabilities.supportsRt} />
                            )}
                            {rt.capabilities.hasDxgiProxy && <Badge tone="info">Ultrawide</Badge>}
                          </div>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {!rt.isActive && (
                            <Button size="sm" variant="primary" disabled={!rt.capabilities.exists} onClick={() => actions.setActiveRuntime(rt.id)}>Use this</Button>
                          )}
                          {profile && (
                            <>
                              <Button size="sm" variant="ghost" onClick={() => { setShowAdvancedRuntime(false); setEditingRuntime({ ...profile, envOverrides: { ...profile.envOverrides } }); }}>Edit</Button>
                              <Button size="sm" variant="danger" icon="trash" onClick={() => actions.removeRuntime(profile.id)}>Remove</Button>
                            </>
                          )}
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>

              {editingRuntime && (
                <div className="rounded-xl border border-white/[0.1] bg-ink-900 p-5 shadow-card">
                  <h2 className="mb-4 text-sm font-semibold text-mist-50">{editingRuntime.id ? 'Edit runtime' : 'Add runtime'}</h2>
                  <div className="space-y-4">
                    <label className="block">
                      <span className="mb-1.5 block text-xs font-medium text-mist-400">Executable</span>
                      <div className="flex gap-1.5">
                        <input value={editingRuntime.path} placeholder="Select larp.exe or another runtime…" onChange={(e) => setEditingRuntime({ ...editingRuntime, path: e.target.value })} className={inputClass} />
                        <Button onClick={() => browseFile((p) => setEditingRuntime({ ...editingRuntime, path: p, name: editingRuntime.name || p.split(/[\\/]/).slice(-2, -1)[0] || 'Custom Runtime' }))}>Browse</Button>
                      </div>
                    </label>
                    <label className="block">
                      <span className="mb-1.5 block text-xs font-medium text-mist-400">Name</span>
                      <input value={editingRuntime.name} placeholder="e.g. Community Build" onChange={(e) => setEditingRuntime({ ...editingRuntime, name: e.target.value })} className={inputClass} />
                    </label>

                    <div>
                      <button
                        type="button"
                        onClick={() => setShowAdvancedRuntime((v) => !v)}
                        className="inline-flex items-center gap-1.5 text-xs font-medium text-mist-400 hover:text-mist-100"
                      >
                        <Icon name="chevron" width={13} height={13} className={clsx('transition', showAdvancedRuntime && 'rotate-90')} />
                        Advanced options
                      </button>
                      {showAdvancedRuntime && (
                        <div className="mt-3 space-y-4 rounded-lg border border-white/[0.06] bg-ink-950/40 p-4">
                          <label className="block">
                            <span className="mb-1.5 block text-xs font-medium text-mist-400">Notes</span>
                            <input value={editingRuntime.notes} placeholder="Optional notes" onChange={(e) => setEditingRuntime({ ...editingRuntime, notes: e.target.value })} className={inputClass} />
                          </label>
                          <label className="block">
                            <span className="mb-1.5 block text-xs font-medium text-mist-400">Cache folder</span>
                            <div className="flex gap-1.5">
                              <input value={editingRuntime.cacheDir ?? ''} placeholder="Automatic isolated cache" onChange={(e) => setEditingRuntime({ ...editingRuntime, cacheDir: e.target.value || null })} className={inputClass} />
                              <Button onClick={() => browseDir((p) => setEditingRuntime({ ...editingRuntime, cacheDir: p }))}>Browse</Button>
                            </div>
                          </label>
                          <div>
                            <span className="mb-1.5 block text-xs font-medium text-mist-400">Environment overrides</span>
                            <EnvEditor isLarp={editingRuntime.path.split(/[\\/]/).pop()?.toLowerCase().includes('larp') || (runtimes.find((r) => r.path === editingRuntime.path)?.capabilities.supportsLarp ?? false)} value={editingRuntime.envOverrides} onChange={(envOverrides) => setEditingRuntime({ ...editingRuntime, envOverrides })} />
                          </div>
                        </div>
                      )}
                    </div>

                    <div className="flex justify-end gap-2 pt-2">
                      <Button variant="ghost" onClick={() => setEditingRuntime(null)}>Cancel</Button>
                      <Button
                        variant="primary"
                        onClick={async () => {
                          const ok = await actions.upsertRuntime(editingRuntime);
                          if (ok) setEditingRuntime(null);
                        }}
                      >
                        Save runtime
                      </Button>
                    </div>
                  </div>
                </div>
              )}

              <Group>
                <Row label="VIper mod patcher" description="Optional. viper.exe, to patch VIper mods automatically.">
                  <PathInput value={draft.viperPatcherPath} placeholder="Auto-detect" onChange={(v) => set({ viperPatcherPath: v })} onBrowse={() => browseFile((p) => set({ viperPatcherPath: p }))} />
                </Row>
              </Group>
            </div>
          )}

          {tab === 'graphics' && (isLarp ? (
            <LarpGraphics
              draft={draft}
              set={set}
              hardware={detected}
              installingFsr={installingFsr}
              fsrStatus={fsrStatus}
              onInstallFsr={installFidelityFx}
              installingStreamline={installingStreamline}
              streamlineStatus={streamlineStatus}
              onInstallStreamline={installStreamline}
              installingDlssgSm86={installingDlssgSm86}
              dlssgSm86Status={dlssgSm86Status}
              dlssgProgress={dlssgProgress}
              onInstallDlssgSm86={installDlssgSm86}
              onRemoveDlssgSm86={removeDlssgSm86}
              onOpenGraphicsSettings={() => { void api.openGraphicsSettings(); }}
            />
          ) : (
            <div className="space-y-8">
              <Section title="Display" description="Output resolution and the frame-rate target.">
                <Group>
                  <Row label="Resolution"><div className="w-80"><select value={draft.resolution} onChange={(e) => set({ resolution: e.target.value as GlobalSettings['resolution'] })} className={selectClass}><option value="auto">Auto (match monitor)</option><option value="1080p">1080p</option><option value="1080p-1440p">1080p → 1440p</option><option value="1440p">1440p</option><option value="4k">4K</option></select></div></Row>
                  <Row label="Render scale" description="Lower or raise the 3D resolution; the UI stays sharp. Ignored when an upscaler sets its own render size."><div className="w-80"><select value={draft.renderScale} onChange={(e) => set({ renderScale: Number(e.target.value) })} className={selectClass}><option value={0}>Game default (67%)</option><option value={100}>100% (native)</option><option value={85}>85%</option><option value={75}>75%</option><option value={67}>67%</option><option value={50}>50%</option><option value={33}>33%</option></select></div></Row>
                  <Row label="FPS cap" description="0 means uncapped."><div className="w-80"><input type="number" min={0} max={1000} value={draft.fpsCap} onChange={(e) => set({ fpsCap: Number(e.target.value) })} className={inputClass} /></div></Row>
                  <Row label="Ray tracing" description="Requires a Ray Tracing capable GPU and the matching runtime build."><div className="w-80"><select value={draft.rayTracing === 'auto' ? 'off' : draft.rayTracing} onChange={(e) => set({ rayTracing: e.target.value as GlobalSettings['rayTracing'] })} className={selectClass}><option value="off">Off</option><option value="rt-dxr">RT + Native DXR 1.1</option><option value="rt-trace">RT Trace (software)</option><option value="rt-bvh-aperture">RT + BVH Aperture</option></select></div></Row>
                </Group>
              </Section>

              <Section title="Upscaling" description="AMD FSR 3.1 works on all DX12 GPUs; NVIDIA DLSS needs an RTX GPU.">
                <UpscalerAlert
                  upscaler={draft.upscaler}
                  frameGenMode={draft.frameGenMode}
                  className="mb-3"
                  onInstalled={(kind, dir) =>
                    setDraft((previous) =>
                      kind === 'fsr' ? { ...previous, fsrDir: dir } : { ...previous, dlssDir: dir },
                    )
                  }
                />
                <Group>
                  <Row label="Upscaler">
                    <div className="w-80">
                      <select
                        value={draft.upscaler !== 'off' ? draft.upscaler : draft.dlssMode !== 'off' ? 'dlss' : 'off'}
                        onChange={(e) => {
                          const upscaler = e.target.value as GlobalSettings['upscaler'];
                          const nextMode = upscaler === 'off' ? 'off' : draft.dlssMode === 'off' ? 'quality' : draft.dlssMode;
                          const nextFgMode = upscaler === 'fsr' && draft.frameGenMode === 'dlss' ? 'fsr' : draft.frameGenMode;
                          set({ upscaler, dlssMode: nextMode, frameGenMode: nextFgMode, frameGen: nextFgMode === 'dlss' });
                        }}
                        className={selectClass}
                      >
                        <option value="auto">Auto (DLSS on RTX, else FSR)</option>
                        <option value="off">Off (title default)</option>
                        <option value="fsr">AMD FSR 3.1 / FSR 4 (all GPUs)</option>
                        <option value="dlss">NVIDIA DLSS (RTX)</option>
                      </select>
                    </div>
                  </Row>
                  <Row label="Quality" description="Render resolution preset for the selected upscaler.">
                    <div className="w-80">
                      <select
                        value={draft.dlssMode}
                        disabled={draft.upscaler === 'off' && draft.dlssMode === 'off'}
                        onChange={(e) => {
                          const dlssMode = e.target.value as GlobalSettings['dlssMode'];
                          const upscaler = dlssMode === 'off' ? 'off' : draft.upscaler === 'off' ? 'dlss' : draft.upscaler;
                          set({ dlssMode, upscaler });
                        }}
                        className={selectClass}
                      >
                        <option value="off">Off</option>
                        <option value="dlaa">Native AA / DLAA</option>
                        <option value="quality">Quality</option>
                        <option value="balanced">Balanced</option>
                        <option value="performance">Performance</option>
                      </select>
                    </div>
                  </Row>
                  {(draft.upscaler === 'fsr' || draft.upscaler === 'auto') && (
                    <Row label="FSR sharpening" description="Optional RCAS sharpening pass (0% disables sharpening).">
                      <div className="flex w-80 items-center gap-3">
                        <input type="range" min={0} max={100} step={5} value={draft.fsrSharpness} onChange={(e) => set({ fsrSharpness: Number(e.target.value) })} className="flex-1 accent-mist-200" />
                        <span className="w-10 text-right text-xs tabular-nums text-mist-200">{draft.fsrSharpness}%</span>
                      </div>
                    </Row>
                  )}
                  <Row label="AMD FidelityFX SDK" description="Folder containing amd_fidelityfx_loader_dx12.dll. Downloaded automatically on Play if blank.">
                    <PathInput value={draft.fsrDir} placeholder="Auto-download on Play" onChange={(v) => set({ fsrDir: v })} onBrowse={() => { void open({ directory: true }).then((p) => typeof p === 'string' && set({ fsrDir: p })); }} />
                  </Row>
                  <div className="space-y-2 py-4">
                    <Button size="sm" icon="downloads" disabled={installingFsr || saving} onClick={installFidelityFx}>
                      {installingFsr ? 'Downloading and verifying AMD FidelityFX SDK…' : 'Download AMD FidelityFX SDK'}
                    </Button>
                    <p className="text-xs text-mist-500">Downloads and SHA-256 verifies the official AMD FidelityFX SDK v2.3.0 package (121.5 MiB) from GPUOpen on GitHub.</p>
                    {fsrStatus && (
                      <p role={fsrStatus.error ? 'alert' : 'status'} className={clsx('text-xs', fsrStatus.error ? 'text-red-300' : 'text-emerald-300')}>
                        {fsrStatus.message}
                      </p>
                    )}
                  </div>
                </Group>
              </Section>

              <Section title="Frame generation" description="Inserted frames after the rendered frame; the runtime draws the menu after them.">
                <Group>
                  <Row label="Frame generation">
                    <div className="w-80">
                      <select
                        value={draft.frameGenMode === 'dlss-sm86' ? 'dlss' : draft.frameGenMode !== 'off' ? draft.frameGenMode : draft.frameGen ? 'dlss' : 'off'}
                        onChange={(e) => {
                          const frameGenMode = e.target.value as GlobalSettings['frameGenMode'];
                          set({ frameGenMode, frameGen: frameGenMode === 'dlss' });
                        }}
                        className={selectClass}
                      >
                        <option value="off">Off</option>
                        <option value="fsr">AMD FSR 3.1 Frame Generation (2x, all GPUs)</option>
                        <option value="dlss">NVIDIA DLSS Frame Generation</option>
                      </select>
                    </div>
                  </Row>
                  <Row label="NVIDIA Streamline" description="Folder containing sl.interposer.dll for DLSS and DLSS Frame Generation.">
                    <PathInput value={draft.dlssDir} placeholder="Not configured" onChange={(v) => set({ dlssDir: v })} onBrowse={() => browseDir((p) => set({ dlssDir: p }))} />
                  </Row>
                  <div className="space-y-2 py-4">
                    <Button size="sm" icon="downloads" disabled={installingStreamline || saving} onClick={installStreamline}>
                      {installingStreamline ? 'Downloading and verifying Streamline…' : 'Download NVIDIA Streamline'}
                    </Button>
                    <p className="text-xs text-mist-500">Downloads the official 2.14.16 package (263 MiB) from NVIDIA on GitHub and keeps it in VIKit app data.</p>
                    {streamlineStatus && (
                      <p role={streamlineStatus.error ? 'alert' : 'status'} className={clsx('text-xs', streamlineStatus.error ? 'text-red-300' : 'text-emerald-300')}>
                        {streamlineStatus.message}
                      </p>
                    )}
                  </div>
                </Group>
              </Section>
            </div>
          ))}

          {tab === 'performance' && (isLarp ? (
            <LarpPerformance draft={draft} set={set} />
          ) : (
            <div className="space-y-8">
              <Section title="Overlay" description="What VIKit shows over the title.">
                <Group>
                  <ToggleRow checked={draft.perfHud} onChange={(perfHud) => set({ perfHud })} label="Performance HUD" description="FPS, 1% and 0.1% lows, GPU load, memory and the active upscaler. Toggle with F10 or F3." />
                </Group>
              </Section>
              <Section title="Latency" description="Render-queue latency reduction on NVIDIA GPUs.">
                <Group>
                  <Row label="NVIDIA Reflex" description="Yields automatically when Streamline owns Reflex.">
                    <div className="w-80">
                      <select value={draft.reflexMode} onChange={(e) => set({ reflexMode: e.target.value as GlobalSettings['reflexMode'] })} className={selectClass}>
                        <option value="off">Off</option>
                        <option value="on">On</option>
                        <option value="boost">On + Boost</option>
                      </select>
                    </div>
                  </Row>
                </Group>
              </Section>
              <Section title="Disk caches" description="Reuse compiled pipelines and decoded storage between launches.">
                <Group>
                  <ToggleRow checked={draft.psoBlobs} onChange={(psoBlobs) => set({ psoBlobs })} label="PSO disk cache" description="Keeps compiled pipelines so later launches rebuild fewer." />
                  <ToggleRow checked={draft.dstorageStore} onChange={(dstorageStore) => set({ dstorageStore })} label="Decoded storage cache" description="Keeps decoded DirectStorage streams to save CPU while streaming." />
                </Group>
              </Section>
              <Section title="Input" description="Controller support outside XInput.">
                <Group>
                  <ToggleRow checked={draft.sdlPads} onChange={(sdlPads) => set({ sdlPads })} label="SDL3 gamepads" description="PlayStation, Nintendo and other USB or Bluetooth pads. Falls back to XInput." />
                </Group>
              </Section>
            </div>
          ))}

          {tab === 'storage' && (
            <div className="space-y-8">
              <Section title="Locations" action={<Button size="sm" variant="ghost" icon="refresh" onClick={actions.refreshCacheStats}>Refresh</Button>}>
                <Group>
                  <div className="grid grid-cols-3 gap-3 py-5">
                    <Metric label="Cache size" value={formatBytes(cacheStats?.sizeBytes)} />
                    <Metric label="Files" value={String(cacheStats?.fileCount ?? 0)} />
                    <Metric label="Disk free" value={formatBytes(cacheStats?.diskFreeBytes)} />
                  </div>
                  <Row label="Shader cache" description="Safe to delete. It is rebuilt on the next prepare.">
                    <PathInput value={draft.cacheDir} placeholder="Default location" onChange={(v) => set({ cacheDir: v })} onBrowse={() => browseDir((p) => set({ cacheDir: p }))} />
                  </Row>
                  {isLarp && (
                    <Row label="Save data" description="Blank: a per-game folder that survives runtime changes and updates.">
                      <PathInput value={draft.saveDataDir} placeholder="Automatic per game" onChange={(v) => set({ saveDataDir: v })} onBrowse={() => browseDir((p) => set({ saveDataDir: p }))} />
                    </Row>
                  )}
                  {isLarp && (
                    <Row label="DirectStorage cache" description="Decoded stream data kept on disk.">
                      <div className="flex w-80 items-center gap-2"><input type="number" min={1} max={4096} value={draft.dstorageCacheGb} onChange={(e) => set({ dstorageCacheGb: Number(e.target.value) })} className={inputClass} /><span className="text-xs text-mist-500">GB</span></div>
                    </Row>
                  )}
                  {isLarp && (
                    <ToggleRow checked={draft.saveBackupEnabled} onChange={(saveBackupEnabled) => set({ saveBackupEnabled })} label="Back up saves before launch" description="Writes a full automatic save archive before the runtime starts. Failure is logged but does not stop the game." />
                  )}
                  {isLarp && (
                    <Row label="Save backups kept" description="Older automatic save archives are removed after a successful backup.">
                      <div className="flex w-80 items-center gap-2"><input type="number" min={1} max={50} value={draft.saveBackupKeep} onChange={(e) => set({ saveBackupKeep: Number(e.target.value) })} className={inputClass} /><span className="text-xs text-mist-500">archives</span></div>
                    </Row>
                  )}
                </Group>
              </Section>
              <Section title="Open folder">
                <div className="flex flex-wrap gap-2">
                  <Button size="sm" icon="folder" onClick={actions.openCacheFolder}>Shader cache</Button>
                  <Button size="sm" icon="terminal" onClick={actions.openLogsFolder}>Logs</Button>
                  <Button size="sm" icon="folder" onClick={actions.openConfigFolder}>Launcher data</Button>
                </div>
              </Section>
            </div>
          )}

          {tab === 'advanced' && (
            <div className="space-y-8">
              {!isLarp && (
              <Section
                title="Runtime switches"
                description="Tested optimizations are on by default. Clearing an override restores the default."
                action={<Button size="sm" variant="ghost" onClick={() => set({ envOverrides: {} })} disabled={Object.keys(draft.envOverrides).length === 0}>Clear overrides</Button>}
              >
                <Group>
                  {runtimeToggles.map((t) => {
                    const checked = draft.envOverrides[t.key] !== undefined ? draft.envOverrides[t.key] === '1' : t.defaultOn;
                    return (
                      <ToggleRow key={t.key} checked={checked} onChange={(on) => set({ envOverrides: withOverride(draft.envOverrides, t.key, on === t.defaultOn ? null : on ? '1' : '0') })} label={t.label} description={t.description} />
                    );
                  })}
                  <Row label="Direct descriptor tracking" description="On skips the full descriptor-heap scan. Verify logs both.">
                    <div className="w-80"><select value={draft.envOverrides.VIKIT_DIRECT_DESCRIPTORS ?? ''} onChange={(e) => set({ envOverrides: withOverride(draft.envOverrides, 'VIKIT_DIRECT_DESCRIPTORS', e.target.value || null) })} className={selectClass}>
                      <option value="">Off</option><option value="verify">Verify</option><option value="1">On</option>
                    </select></div>
                  </Row>
                </Group>
              </Section>
              )}
              <Section title="Environment overrides" description={isLarp ? 'Raw LARP_* values for every launch. Not needed for normal play; a game\'s Properties override them for that game.' : 'Raw VICTORY_* and VIKIT_* values for every launch.'}>
                <EnvEditor isLarp={isLarp} value={draft.envOverrides} onChange={(envOverrides) => set({ envOverrides })} />
              </Section>
            </div>
          )}

          {tab === 'diagnostics' && isLarp && (
            <div className="space-y-8">
              <Section title="Crash diagnostics" description="Turn on, reproduce the crash, then read the job log on the Downloads page." action={<Button size="sm" icon="terminal" onClick={actions.openLogsFolder}>Open logs</Button>}>
                <Group>
                  <ToggleRow checked={draft.crashDiagnostics} onChange={(crashDiagnostics) => set({ crashDiagnostics })} label="GPU crash breadcrumbs" description="Names the faulting pipelines, commands and GPU address after a device removal. Negligible cost." />
                  <ToggleRow checked={draft.debugLayer} onChange={(debugLayer) => set({ debugLayer })} label="D3D12 debug layer" description="Exact API errors in the log. Halves the frame rate or worse; use only while reproducing." />
                  <div className="py-4"><Note>For a more detailed log, add <Code>LARP_LOG=info,larp_gpu=trace</Code> under Advanced.</Note></div>
                </Group>
              </Section>
              <Section title="Performance capture" description="Measurement only; nothing about the game changes." action={<Button size="sm" icon="folder" onClick={actions.openDiagnosticsFolder}>Open folder</Button>}>
                <Group>
                  <ToggleRow checked={draft.perfCapture} onChange={(perfCapture) => set({ perfCapture })} label="Capture frame timings" description="Each launch writes a CSV of frame times, CPU stages, GPU time and the longest waits." />
                </Group>
              </Section>
            </div>
          )}

          {tab === 'diagnostics' && !isLarp && (
            <div className="space-y-8">
              <Section title="Diagnostics runtime" description="Slower than the normal runtime; use it to measure, not to play." action={<Button size="sm" icon="terminal" onClick={actions.openLogsFolder}>Open logs</Button>}>
                <Group>
                  <ToggleRow checked={draft.diagnostics.enabled} onChange={(enabled) => setDiag({ enabled })} label="Launch with the diagnostics runtime" description={victory?.diagnostics ? `Ready (${victory.diagnostics})` : 'Not in this build. Place victory-diag.exe beside the launcher.'} />
                  <Row label="Profile at (seconds)" description="Timeline profile at these times after start, joined by + (e.g. 150+300). Empty: no profile.">
                    <div className="w-80"><input value={draft.diagnostics.profileAt} placeholder="No profile" onChange={(e) => setDiag({ profileAt: e.target.value })} className={clsx(inputClass, 'font-mono')} spellCheck={false} /></div>
                  </Row>
                  <Row label="Frames per profile" description="0 uses the runtime's default (3).">
                    <div className="w-80"><input type="number" min={0} max={600} value={draft.diagnostics.profileFrames} onChange={(e) => setDiag({ profileFrames: Number(e.target.value) || 0 })} className={inputClass} /></div>
                  </Row>
                  <Row label="A/B switches" description="<seconds>,<switch>[,<switch>..]: switches flip in turn while the game runs; frame times are logged per phase.">
                    <div className="w-80"><input value={draft.diagnostics.ab} placeholder="e.g. 30,VICTORY_FAULT_UNLOCKED" onChange={(e) => setDiag({ ab: e.target.value })} className={clsx(inputClass, 'font-mono')} spellCheck={false} /></div>
                  </Row>
                </Group>
              </Section>
            </div>
          )}

          {tab === 'system' && (
            <div className="space-y-8">
              <Section title="Hardware" description="Read at startup. Refresh after changing hardware or drivers.">
                <div className="grid gap-3 sm:grid-cols-2">
                  <Metric label="CPU" value={detected?.cpuName ?? 'Unknown'} detail={detected ? `${detected.cpuCores} cores · ${detected.cpuThreads} threads` : undefined} />
                  <Metric label="Memory" value={formatBytes(detected?.ramBytes)} />
                  <Metric label="GPU" value={detected?.gpuNames.join(', ') || detected?.gpuVendor || 'Unknown'} detail={detected?.gpuVendor && detected.gpuVendor !== 'unknown' ? detected.gpuVendor.toUpperCase() : undefined} />
                  <Metric label="Video memory" value={formatBytes(detected?.vramBytes)} />
                </div>
              </Section>
              <Section title="Suggested console profile">
                <Group>
                  <Row label={detected?.suggestedProfile === 'series-s' ? 'Series S' : 'Series X'} description={detected?.suggestionReason ?? 'Detecting hardware…'}>
                    <Button size="sm" onClick={() => setTab('general')}>Change</Button>
                  </Row>
                </Group>
              </Section>

            </div>
          )}
          </div>
        </div>

        {dirty && (
          <div className="pointer-events-none absolute inset-x-0 bottom-6 flex justify-center px-10">
            <div className="animate-fade-in pointer-events-auto flex items-center gap-8 rounded-xl border border-white/[0.08] bg-ink-800/95 py-2 pl-5 pr-2 shadow-soft backdrop-blur-sm">
              <span className="text-sm text-mist-200">Unsaved changes</span>
              <div className="flex gap-2">
                <Button variant="ghost" onClick={() => setDraft(settings)}>Discard</Button>
                <Button variant="primary" disabled={saving} onClick={save}>{saving ? 'Saving…' : 'Save'}</Button>
              </div>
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

function CapBadge({ label, ok }: { label: string; ok: boolean }) {
  return (
    <Badge tone={ok ? 'ok' : 'muted'}>
      <span className={clsx('h-1.5 w-1.5 rounded-full', ok ? 'bg-emerald-400' : 'bg-mist-600')} />
      {label}
    </Badge>
  );
}

function TitlePackPill({ status, configured }: { status: TitlePackStatus | null; configured: boolean }) {
  if (!configured) return null;
  if (!status) return <Badge tone="muted">Checking the folder…</Badge>;
  if (!status.exists) {
    return <Badge tone="error"><span className="h-1.5 w-1.5 rounded-full bg-red-400" />Folder not found</Badge>;
  }
  const parts = [
    status.profile && 'profile.json',
    status.shaderRules && 'shader-rules.json',
    status.shaderReplace && 'shader-replace/',
    status.pipelineRecipes && 'pipeline-recipes/',
    status.drawnPipelines && 'priority keys',
    status.dualsenseHooks && 'dualsense-hooks.txt',
  ].filter(Boolean) as string[];
  return (
    <Badge tone={status.valid ? 'ok' : 'warn'}>
      <span className={clsx('h-1.5 w-1.5 shrink-0 rounded-full', status.valid ? 'bg-emerald-400' : 'bg-amber-400')} />
      <span className="flex flex-wrap gap-x-1.5">
        {status.valid ? 'Verified' : 'Incomplete'}
        {parts.length > 0 && <span className="text-mist-400">· {parts.join(' · ')}</span>}
        {status.error && <span className="text-red-300">· {status.error}</span>}
      </span>
    </Badge>
  );

}

const presetLabel: Record<GlobalSettings['dlssMode'], string> = {
  off: 'Off',
  dlaa: 'DLAA (native AA)',
  quality: 'Quality (67%)',
  balanced: 'Balanced (58%)',
  performance: 'Performance (50%)',
  'ultra-performance': 'Ultra Performance (33%)',
};

const presetFactor: Record<GlobalSettings['dlssMode'], number> = {
  off: 2 / 3,
  dlaa: 1,
  quality: 2 / 3,
  balanced: 0.58,
  performance: 0.5,
  'ultra-performance': 1 / 3,
};

function LarpGraphics({
  draft,
  set,
  hardware,
  installingFsr,
  fsrStatus,
  onInstallFsr,
  installingStreamline,
  streamlineStatus,
  onInstallStreamline,
  installingDlssgSm86,
  dlssgSm86Status,
  dlssgProgress,
  onInstallDlssgSm86,
  onRemoveDlssgSm86,
  onOpenGraphicsSettings,
}: {
  draft: GlobalSettings;
  set: (patch: Partial<GlobalSettings>) => void;
  hardware: HardwareInfo | null;
  installingFsr: boolean;
  fsrStatus: { error: boolean; message: string } | null;
  onInstallFsr: () => void;
  installingStreamline: boolean;
  streamlineStatus: { error: boolean; message: string } | null;
  onInstallStreamline: () => void;
  installingDlssgSm86: boolean;
  dlssgSm86Status: DlssgSm86Status | null;
  dlssgProgress: { done: number; total: number } | null;
  onInstallDlssgSm86: () => Promise<boolean>;
  onRemoveDlssgSm86: () => void;
  onOpenGraphicsSettings: () => void;
}) {
  const nvidia = hardware?.gpuVendor === 'nvidia';
  const upscalerOn = draft.upscaler !== 'off';
  const rawPct = draft.renderScale > 0 ? draft.renderScale : Math.round(presetFactor[draft.dlssMode] * 100);
  const snapped = titleScaleForPercent(rawPct);
  // Without an upscaler the title only takes its listed ratios; show the
  // snapped value so the slider never claims a size the runtime cannot set.
  const pct = upscalerOn ? rawPct : Math.round(snapped.factor * 100);
  const preview = renderScalePreview(draft.resolution, draft.renderScale, presetFactor[draft.dlssMode], upscalerOn);
  const autoBudget = hardware?.vramBytes ? Math.max(2048, Math.floor(hardware.vramBytes / 1024 ** 2) - 2048) : null;
  const nativeDlssFg = Boolean(
    nvidia &&
      hardware &&
      /(rtx 40|rtx 50|4\d{3}|5\d{3})/i.test(hardware.gpuNames.join(' ')),
  );
  const rtx20or30 = Boolean(nvidia && hardware && /(rtx 20|rtx 30|2\d{3}|3\d{3})/i.test(hardware.gpuNames.join(' ')));
  const rtx20 = Boolean(nvidia && hardware && /(rtx 20|2\d{3})/i.test(hardware.gpuNames.join(' ')));
  const sm86Available = dlssgSm86Status?.available ?? false;
  const sm86Installed = Boolean(dlssgSm86Status?.installedDir);
  const nativeReason = !nvidia
    ? 'needs an NVIDIA RTX card'
    : !nativeDlssFg
      ? 'needs an RTX 40/50 card'
      : null;
  const sm86Reason = sm86Available
    ? null
    : dlssgSm86Status?.reason ?? 'checking the SM86 backend requirements…';
  const maxMultiplier =
    draft.frameGenMode === 'fsr'
      ? 2
      : draft.frameGenMode === 'dlss-sm86'
        ? sm86Available
          ? 6
          : 4
        : draft.frameGenMode === 'dlss'
          ? 4
          : rtx20or30 && sm86Available
            ? 6
            : 4;
  const [installOpen, setInstallOpen] = useState(false);
  const [installReason, setInstallReason] = useState<string | null>(null);
  useEffect(() => {
    if (draft.frameGenMultiplier > maxMultiplier) set({ frameGenMultiplier: maxMultiplier });
  }, [maxMultiplier, draft.frameGenMultiplier]);
  return (
    <div className="space-y-8">
      <Section title="Display">
        <Group>
          <Row label="Output resolution" description="Auto matches the monitor. The others report a fixed console mode.">
            <div className="w-80"><select value={draft.resolution} onChange={(e) => set({ resolution: e.target.value as GlobalSettings['resolution'] })} className={selectClass}><option value="auto">Auto (match monitor)</option><option value="1080p">1920×1080</option><option value="1440p">2560×1440</option><option value="1664x936">1664×936</option><option value="4k">3840×2160</option></select></div>
          </Row>
          <Row label="Refresh rate" description="Lets the title pace above 60 fps.">
            <div className="w-80"><select value={draft.displayRefresh} onChange={(e) => set({ displayRefresh: Number(e.target.value) })} className={selectClass}><option value={0}>Auto (60 Hz)</option><option value={60}>60 Hz (baseline)</option><option value={120}>120 Hz</option><option value={144}>144 Hz</option><option value={165}>165 Hz</option><option value={240}>240 Hz</option></select></div>
          </Row>
          <ToggleRow checked={draft.borderless} onChange={(borderless) => set({ borderless })} label="Borderless window" description="Covers the monitor without a frame." />
        </Group>
      </Section>

      <Section title="Upscaling" description="DLSS needs an RTX card. FSR works on any DX12 GPU.">
        <UpscalerAlert
          upscaler={draft.upscaler}
          frameGenMode={draft.frameGenMode}
          isLarp
          className="mb-3"
          onInstalled={(kind, dir) => set(kind === 'fsr' ? { fsrDir: dir } : { dlssDir: dir })}
        />
        <Group>
          <Row label="Upscaler" description="Auto picks DLSS on an RTX card, else FSR.">
            <div className="w-80">
              <select
                value={draft.upscaler === 'auto' ? 'auto' : draft.upscaler === 'off' && draft.dlssMode !== 'off' ? 'dlss' : draft.upscaler}
                onChange={(e) => {
                  const upscaler = e.target.value as GlobalSettings['upscaler'];
                  set({
                    upscaler,
                    dlssMode: upscaler === 'off' ? 'off' : draft.dlssMode === 'off' ? 'quality' : draft.dlssMode,
                    frameGenMode: upscaler === 'fsr' && draft.frameGenMode === 'dlss' ? 'fsr' : draft.frameGenMode,
                  });
                }}
                className={selectClass}
              >
                <option value="auto">Auto (DLSS on RTX, else FSR)</option>
                <option value="off">Off (title's own upscaler)</option>
                <option value="dlss">NVIDIA DLSS (RTX)</option>
                <option value="fsr">AMD FSR 3.1 / 4 (all GPUs)</option>
              </select>
            </div>
          </Row>
          <Row label="Preset" description="Render size as a share of the output.">
            <div className="w-80">
              <select
                value={draft.dlssMode === 'off' && draft.upscaler !== 'off' ? 'quality' : draft.dlssMode}
                disabled={draft.upscaler === 'off'}
                onChange={(e) => {
                  const dlssMode = e.target.value as GlobalSettings['dlssMode'];
                  set({ dlssMode, upscaler: dlssMode === 'off' ? 'off' : draft.upscaler === 'off' ? 'dlss' : draft.upscaler });
                }}
                className={selectClass}
              >
                <option value="off">Off (no upscaling)</option>
                <option value="dlaa">DLAA (native AA)</option>
                <option value="quality">Quality (67%)</option>
                <option value="balanced">Balanced (58%)</option>
                <option value="performance">Performance (50%)</option>
                <option value="ultra-performance">Ultra Performance (33%)</option>
              </select>
            </div>
          </Row>
          {(draft.upscaler === 'dlss' || draft.upscaler === 'auto') && (
            <Row label="DLSS model" description="The driver's render preset. Auto uses M.">
              <div className="w-80">
                <select value={draft.dlssPreset} onChange={(e) => set({ dlssPreset: e.target.value as DlssPreset })} className={selectClass}>
                  <option value="auto">Auto (M)</option>
                  {(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm'] as const).map((letter) => (
                    <option key={letter} value={letter}>{letter.toUpperCase()}</option>
                  ))}
                </select>
              </div>
            </Row>
          )}
          <Row label="Render scale" description={upscalerOn ? 'Overrides the preset; the UI stays sharp.' : `No upscaler: the title's own nearest ratio (${snapped.text}) is used.`}>
            <div className="w-80">
              <div className="flex items-center gap-3">
                <input type="range" min={33} max={100} step={1} value={pct} onChange={(e) => set({ renderScale: Number(e.target.value) })} className="flex-1 accent-mist-200" />
                <span className="w-10 text-right text-xs tabular-nums text-mist-200">{pct}%</span>
              </div>
              <div className="mt-1 flex items-center justify-between text-[11px] text-mist-500">
                <span className="tabular-nums">{preview}</span>
                {draft.renderScale > 0 && <button type="button" onClick={() => set({ renderScale: 0 })} className="text-mist-400 hover:text-white">Reset</button>}
              </div>
            </div>
          </Row>
          <Row label="Sharpening" description="NIS under DLSS, RCAS under FSR. 0 turns it off.">
            <div className="flex w-80 items-center gap-3">
              <input type="range" min={0} max={100} step={5} value={draft.fsrSharpness} onChange={(e) => set({ fsrSharpness: Number(e.target.value) })} className="flex-1 accent-mist-200" />
              <span className="w-10 text-right text-xs tabular-nums text-mist-200">{draft.fsrSharpness}%</span>
            </div>
          </Row>
        </Group>
      </Section>

      <Section title="Components" description="Official packages, SHA-256 verified. Left blank, they download on Play.">
        <Group>
          <Row label="NVIDIA DLSS" description={<Status busy={installingStreamline} status={streamlineStatus}>Streamline 2.14.16 · DLSS and DLSS FG</Status>}>
            <PathInput value={draft.dlssDir} placeholder="Download on Play" onChange={(v) => set({ dlssDir: v })} onBrowse={() => { void open({ directory: true }).then((p) => typeof p === 'string' && set({ dlssDir: p })); }} extra={<IconButton icon="downloads" label="Download NVIDIA DLSS now" disabled={installingStreamline} onClick={onInstallStreamline} />} />
          </Row>
          <Row label="AMD FidelityFX SDK" description={<Status busy={installingFsr} status={fsrStatus}>v2.3.0 · FSR 3.1 / 4 and FSR FG</Status>}>
            <PathInput value={draft.fsrDir} placeholder="Download on Play" onChange={(v) => set({ fsrDir: v })} onBrowse={() => { void open({ directory: true }).then((p) => typeof p === 'string' && set({ fsrDir: p })); }} extra={<IconButton icon="downloads" label="Download AMD FidelityFX SDK now" disabled={installingFsr} onClick={onInstallFsr} />} />
          </Row>
        </Group>
      </Section>

      <Section title="Frame generation & latency" description="Frame generation needs an upscaler. Changes apply at the next start.">
        <Group>
          <Row
            label="Frame generation"
            description={
              draft.frameGenMode === 'fsr'
                ? 'AMD FSR FG inserts one picture (2x) and works on all DX12 GPUs.'
                : draft.frameGenMode === 'dlss-sm86'
                  ? rtx20
                    ? 'NVIDIA DLSS FG through the SM86 backend on this RTX 20 card is experimental.'
                    : 'NVIDIA DLSS FG through the SM86 backend.'
                  : 'NVIDIA DLSS FG on this card, or the backend that serves it.'
            }
          >
            <div className="flex w-80 gap-1.5">
              <select
                value={draft.frameGenMode}
                onChange={async (e) => {
                  const frameGenMode = e.target.value as GlobalSettings['frameGenMode'];
                  setInstallReason(null);
                  if (frameGenMode === 'dlss' && !nativeDlssFg) {
                    setInstallReason(nativeReason ?? 'NVIDIA DLSS FG is not available on this card.');
                    return;
                  }
                  if (frameGenMode === 'dlss-sm86') {
                    if (!sm86Available) {
                      setInstallReason(sm86Reason);
                      return;
                    }
                    if (!sm86Installed) {
                      setInstallOpen(true);
                      return;
                    }
                  }
                  const nextMax =
                    frameGenMode === 'fsr'
                      ? 2
                      : frameGenMode === 'dlss-sm86'
                        ? 6
                        : frameGenMode === 'dlss'
                          ? 4
                          : rtx20or30 && sm86Available
                            ? 6
                            : 4;
                  set({
                    frameGenMode,
                    frameGen: frameGenMode === 'dlss' || frameGenMode === 'dlss-sm86',
                    frameGenMultiplier: frameGenMode === 'fsr' ? 2 : Math.min(draft.frameGenMultiplier, nextMax),
                  });
                }}
                className={selectClass}
              >
                <option value="off">Off</option>
                <option value="dlss" disabled={!nativeDlssFg}>
                  NVIDIA DLSS FG{nativeReason ? ` — ${nativeReason}` : ''}
                </option>
                <option value="dlss-sm86" disabled={!sm86Available}>
                  NVIDIA DLSS FG (SM86 backend{rtx20 ? ', experimental' : nativeDlssFg ? ', alternative' : ''}){sm86Reason ? ` — ${sm86Reason}` : ''}
                </option>
                <option value="fsr">AMD FSR FG</option>
              </select>
              <select
                value={Math.min(draft.frameGenMultiplier, maxMultiplier)}
                disabled={draft.frameGenMode === 'off' || draft.frameGenMode === 'fsr'}
                onChange={(e) => set({ frameGenMultiplier: Number(e.target.value) })}
                className={selectClass}
              >
                {Array.from({ length: maxMultiplier - 1 }, (_, i) => i + 2).map((n) => <option key={n} value={n}>{n}x</option>)}
              </select>
            </div>
          </Row>
          {rtx20or30 && !sm86Available && (
            <div className="py-4">
              <Note tone="warn">
                <span className="block">{sm86Reason}</span>
                {dlssgSm86Status?.hagsEnabled === false && (
                  <span className="mt-2 flex items-center justify-between gap-4">
                    <span>Turn on hardware-accelerated GPU scheduling, then restart.</span>
                    <Button size="sm" onClick={onOpenGraphicsSettings}>Open graphics settings</Button>
                  </span>
                )}
              </Note>
            </div>
          )}

          {installReason && <div className="py-4"><Note tone="warn">{installReason}</Note></div>}

          {draft.frameGenMode === 'dlss-sm86' && sm86Available && sm86Installed && (
            <div className="py-4">
              <Note>
                <span className="flex items-center justify-between gap-4">
                  <span className="min-w-0">SM86 backend 310.9.16 installed at <span className="break-all text-mist-300">{dlssgSm86Status?.installedDir}</span></span>
                  <Button size="sm" variant="danger" onClick={onRemoveDlssgSm86}>Remove</Button>
                </span>
              </Note>
            </div>
          )}

          {installOpen && (
            <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6 backdrop-blur-sm">
              <div className="animate-fade-in w-full max-w-2xl rounded-xl border border-white/10 bg-ink-900 p-6 shadow-soft">
                <h3 className="text-sm font-semibold text-mist-50">Enable DLSS FG with the SM86 backend?</h3>
                <p className="mt-2 text-xs leading-5 text-mist-400">
                  Downloads {formatBytes(dlssgSm86Status?.downloadBytes ?? 0)} from the official GitHub release:{' '}
                  <span className="break-all font-mono text-[10px] text-mist-300">{dlssgSm86Status?.sourceUrl}</span>
                </p>
                <pre className="mt-3 max-h-56 overflow-auto whitespace-pre-wrap rounded-lg bg-black/30 p-3 text-[10px] leading-4 text-mist-400 shadow-[inset_0_1px_2px_rgba(0,0,0,0.3)]">{dlssgSm86Status?.notice}</pre>
                {installingDlssgSm86 && (
                  <div className="mt-3 space-y-1">
                    <ProgressBar percent={dlssgProgress && dlssgProgress.total > 0 ? (dlssgProgress.done / dlssgProgress.total) * 100 : null} indeterminate={!dlssgProgress} />
                    <p className="text-[11px] text-mist-500">
                      {dlssgProgress ? `${formatBytes(dlssgProgress.done)} of ${formatBytes(dlssgProgress.total)}` : 'Starting download…'}
                    </p>
                  </div>
                )}
                <div className="mt-4 flex justify-end gap-2">
                  <Button
                    variant="ghost"
                    disabled={installingDlssgSm86}
                    onClick={() => {
                      setInstallOpen(false);
                      set({ frameGenMode: 'fsr', frameGenMultiplier: 2 });
                      setInstallReason('Cancelled; using AMD FSR Frame Generation (2x).');
                    }}
                  >
                    Cancel
                  </Button>
                  <Button
                    variant="primary"
                    disabled={installingDlssgSm86}
                    onClick={async () => {
                      const ok = await onInstallDlssgSm86();
                      setInstallOpen(false);
                      if (ok) {
                        set({ frameGenMode: 'dlss-sm86', frameGen: true, frameGenMultiplier: Math.min(draft.frameGenMultiplier, 6) });
                        setInstallReason(null);
                      } else {
                        set({ frameGenMode: 'fsr', frameGenMultiplier: 2 });
                        setInstallReason('Download failed; using AMD FSR Frame Generation (2x).');
                      }
                    }}
                  >
                    {installingDlssgSm86 ? 'Downloading and verifying…' : 'Download and enable'}
                  </Button>
                </div>
              </div>
            </div>
          )}
          <Row label="NVIDIA Reflex" description="Lower input latency. Boost also holds the card at its top clock.">
            <div className="w-80"><select value={draft.reflexMode} onChange={(e) => set({ reflexMode: e.target.value as GlobalSettings['reflexMode'] })} className={selectClass}><option value="off">Off</option><option value="on">On</option><option value="boost">On + Boost</option></select></div>
          </Row>
          <Row label="FPS cap" description="0 leaves the title uncapped.">
            <div className="w-80"><input type="number" min={0} max={1000} value={draft.fpsCap} onChange={(e) => set({ fpsCap: Number(e.target.value) })} className={inputClass} /></div>
          </Row>
        </Group>
      </Section>

      <Section title="Picture & memory">
        <Group>
          <Row label="Texture detail" description="Each level down saves about a quarter of texture memory.">
            <div className="w-80"><select value={draft.textureDetail} onChange={(e) => set({ textureDetail: e.target.value as GlobalSettings['textureDetail'] })} className={selectClass}><option value="full">Full</option><option value="one-level-down">1 level down</option><option value="two-levels-down">2 levels down</option></select></div>
          </Row>
          <Row label="VRAM budget" description="Auto leaves 2 GiB for Windows and the desktop.">
            <div className="flex w-80 items-center gap-2">
              <select value={draft.cardBudgetMb == null ? 'auto' : 'manual'} onChange={(e) => set({ cardBudgetMb: e.target.value === 'auto' ? null : autoBudget ?? 8192 })} className={selectClass}>
                <option value="auto">Auto{autoBudget ? ` (${autoBudget} MB)` : ''}</option>
                <option value="manual">Manual</option>
              </select>
              {draft.cardBudgetMb != null && <input type="number" min={256} max={262144} value={draft.cardBudgetMb} onChange={(e) => set({ cardBudgetMb: Number(e.target.value) })} className={inputClass} />}
            </div>
          </Row>
          <Row label="Ray-traced shadows" description="On keeps the console profile's own settings.">
            <div className="w-80">
              <select
                value={draft.rayTracing === 'off' ? 'off' : 'auto'}
                onChange={(e) => set({ rayTracing: e.target.value as GlobalSettings['rayTracing'] })}
                className={selectClass}
              >
                <option value="auto">On (console default)</option>
                <option value="off">Off</option>
              </select>
            </div>
          </Row>
          <Row label="Motion blur">
            <div className="w-80"><select value={draft.motionBlur} onChange={(e) => set({ motionBlur: e.target.value as GlobalSettings['motionBlur'] })} className={selectClass}><option value="auto">Auto (title's own)</option><option value="off">Off</option><option value="on">On</option></select></div>
          </Row>
          <ToggleRow checked={draft.disableVignette} onChange={(disableVignette) => set({ disableVignette })} label="Disable vignette" description="Leaves out the edge darkening." />
          <ToggleRow checked={draft.weatherFix} onChange={(weatherFix) => set({ weatherFix })} label="Weather fix" description="Restores the weather cycle when it sticks on one state." />
        </Group>
      </Section>
    </div>
  );
}

function LarpPerformance({ draft, set }: { draft: GlobalSettings; set: (patch: Partial<GlobalSettings>) => void }) {
  return (
    <div className="space-y-8">
      <Section title="Overlay">
        <Group>
          <ToggleRow checked={draft.perfHud} onChange={(perfHud) => set({ perfHud })} label="Performance overlay" description="FPS, frame time, VRAM and the active upscaler. F9 toggles it in game; F10 opens the settings menu." />
        </Group>
      </Section>
      <Section title="Controllers">
        <Group>
          <ToggleRow checked={draft.dualsense} onChange={(dualsense) => set({ dualsense })} label="DualSense features" description="Light bar, adaptive triggers and haptics over USB or Bluetooth." />
          <ToggleRow checked={draft.suppressSdlRumble} onChange={(suppressSdlRumble) => set({ suppressSdlRumble })} label="Suppress SDL rumble" description="Lets the DualSense path own vibration, so the pad gets one rumble stream." />
          <ToggleRow checked={draft.sdlPads} onChange={(sdlPads) => set({ sdlPads })} label="SDL3 gamepads" description="PlayStation, Nintendo and other USB or Bluetooth pads. Falls back to XInput." />
        </Group>
      </Section>
    </div>
  );
}
