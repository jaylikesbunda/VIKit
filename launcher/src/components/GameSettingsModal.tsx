import { useEffect, useState, type ReactNode } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import type { GameEntry, GameMetadata, GlobalSettings, RuntimeStatusEntry } from '../types';
import { clsx } from '../utils';
import { EnvEditor } from './EnvEditor';
import { Card, Group, PathInput, Row, Section, Segmented } from './form';
import { Icon, type IconName } from './Icon';
import { SavesPanel } from './SavesPanel';
import { Button, IconButton, inputClass, labelClass, selectClass } from './ui';

interface Props {
  game: GameEntry;
  runtimes: RuntimeStatusEntry[];
  settings: GlobalSettings;
  onClose: () => void;
  onSave: (game: GameEntry) => Promise<void>;
}

const emptyMetadata: GameMetadata = {
  steamAppId: null,
  description: null,
  developers: [],
  publishers: [],
  releaseDate: null,
  genres: [],
  website: null,
  fetchedAt: null,
};

type Cat = 'details' | 'files' | 'saves' | 'display' | 'upscaling' | 'framegen' | 'picture' | 'input' | 'environment';
type OverrideKey = Extract<keyof GameEntry, `${string}Override`>;

const cats: Array<{ key: Cat; label: string; icon: IconName; hint: string; keys: OverrideKey[]; larpOnly?: boolean }> = [
  { key: 'details', label: 'Details', icon: 'info', hint: 'Shown in the library and on the game page.', keys: [] },
  { key: 'files', label: 'Files & runtime', icon: 'folder', hint: 'What VIKit runs and where it keeps the game’s data.', keys: ['runtimeOverride', 'profileOverride', 'titlePackDirOverride', 'saveDataDirOverride', 'fastWarmOverride'] },
  { key: 'saves', label: 'Saves', icon: 'drive', hint: 'Back up, restore, share and import saved games.', keys: ['saveBackupEnabledOverride', 'saveBackupKeepOverride'] },
  { key: 'display', label: 'Display', icon: 'monitor', hint: 'The display mode the title sees.', keys: ['resolutionOverride', 'displayRefreshOverride', 'borderlessOverride'] },
  { key: 'upscaling', label: 'Upscaling', icon: 'bolt', hint: 'Render size and the upscaler that fills the output.', keys: ['upscalerOverride', 'dlssModeOverride', 'dlssPresetOverride', 'renderScaleOverride', 'fsrSharpnessOverride'] },
  { key: 'framegen', label: 'Frame generation', icon: 'gauge', hint: 'Generated frames, latency and the frame cap.', keys: ['frameGenModeOverride', 'frameGenOverride', 'frameGenMultiplierOverride', 'reflexModeOverride', 'fpsCapOverride'] },
  { key: 'picture', label: 'Picture & memory', icon: 'image', hint: 'Picture options the title exposes and its memory budget.', keys: ['textureDetailOverride', 'cardBudgetMbOverride', 'rayTracingOverride', 'motionBlurOverride', 'disableVignetteOverride', 'weatherFixOverride'] },
  { key: 'input', label: 'Overlay & input', icon: 'sliders', hint: 'What draws over the game and which pads it reads.', keys: ['perfHudOverride', 'menuOverride', 'dualsenseOverride', 'suppressSdlRumbleOverride', 'sdlPadsOverride'] },
  { key: 'environment', label: 'Environment', icon: 'terminal', hint: 'Raw runtime switches for this game only.', keys: [] },
];

const onOff = (value: boolean) => (value ? 'On' : 'Off');

export function GameSettingsModal({ game, runtimes, settings, onClose, onSave }: Props) {
  const [draft, setDraft] = useState<GameEntry>({ ...game, envOverrides: { ...game.envOverrides }, metadata: game.metadata ? { ...game.metadata } : null });
  const [cat, setCat] = useState<Cat>('details');
  const [saving, setSaving] = useState(false);
  const dirty = JSON.stringify(draft) !== JSON.stringify(game);

  useEffect(() => {
    const esc = (event: KeyboardEvent) => { if (event.key === 'Escape') onClose(); };
    window.addEventListener('keydown', esc);
    return () => window.removeEventListener('keydown', esc);
  }, [onClose]);

  const metadata = draft.metadata ?? emptyMetadata;
  const effectiveRuntime = draft.runtimeOverride
    ? runtimes.find((runtime) => runtime.id === draft.runtimeOverride)
    : runtimes.find((runtime) => runtime.isActive);
  const isLarp = effectiveRuntime?.capabilities.supportsLarp ?? true;
  const patch = (next: Partial<GameEntry>) => setDraft((previous) => ({ ...previous, ...next }));
  const setMeta = (next: Partial<GameMetadata>) => patch({ metadata: { ...metadata, ...next } });
  const list = (value: string) => value.split(',').map((v) => v.trim()).filter(Boolean);

  // The bare `frameGenOverride` follows the mode; it is reset with it but not counted.
  const overridden = (c: (typeof cats)[number]) =>
    c.key === 'environment'
      ? Object.keys(draft.envOverrides).length
      : c.keys.filter((k) => k !== 'frameGenOverride' && draft[k] != null).length;
  const reset = (c: (typeof cats)[number]) => {
    if (c.key === 'environment') patch({ envOverrides: {} });
    else patch(Object.fromEntries(c.keys.map((k) => [k, null])) as Partial<GameEntry>);
  };
  const current = cats.find((c) => c.key === cat)!;
  const currentCount = overridden(current);

  const browseExecutable = async () => {
    const path = await open({ filters: [{ name: 'Windows executable', extensions: ['exe'] }] });
    if (typeof path !== 'string') return;
    patch({ exePath: path, gameDir: path.replace(/[\\/][^\\/]+$/, ''), title: draft.title || path.split(/[\\/]/).pop()?.replace(/\.exe$/i, '') || draft.title });
  };
  const browseDir = async (apply: (path: string) => void) => {
    const path = await open({ directory: true });
    if (typeof path === 'string') apply(path);
  };
  const save = async () => {
    setSaving(true);
    try { await onSave(draft); onClose(); } finally { setSaving(false); }
  };

  const activeRuntime = runtimes.find((r) => r.isActive)?.name ?? 'Built-in';
  const profileLabel = (p: string) => (p === 'series-s' ? 'Series S' : p === 'series-x' ? 'Series X' : 'Auto');

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6 backdrop-blur-sm" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex h-[min(760px,90vh)] w-full max-w-5xl flex-col overflow-hidden md:grid md:grid-cols-[232px_minmax(0,1fr)] rounded-xl border border-white/[0.08] bg-ink-900 shadow-soft">
        <aside className="flex shrink-0 flex-row gap-0.5 overflow-x-auto border-b border-white/[0.05] bg-ink-925 p-3 md:min-h-0 md:flex-col md:overflow-visible md:border-b-0 md:border-r">
          <div className="hidden px-3 pb-4 pt-2 md:block">
            <div className="text-[11px] font-medium text-mist-500">Properties</div>
            <div className="mt-0.5 truncate text-[15px] font-semibold text-mist-50" title={draft.title}>{draft.title || 'Untitled game'}</div>
          </div>
          {cats.map((c) => {
            const count = overridden(c);
            return (
              <button
                key={c.key}
                type="button"
                onClick={() => setCat(c.key)}
                className={clsx(
                  'flex h-9 w-auto shrink-0 items-center gap-3 rounded-lg px-3 text-left md:w-full text-[13px] font-medium outline-none transition focus-visible:ring-2 focus-visible:ring-white/30',
                  cat === c.key ? 'bg-white/[0.08] text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.04)]' : 'text-mist-400 hover:bg-white/[0.04] hover:text-mist-100',
                )}
              >
                <Icon name={c.icon} width={15} height={15} className="shrink-0" />
                <span className="flex-1 truncate">{c.label}</span>
                {count > 0 && <span className="rounded-md bg-sky-400/15 px-1.5 text-[11px] font-semibold tabular-nums text-sky-300">{count}</span>}
              </button>
            );
          })}
        </aside>

        <div className="flex min-h-0 flex-col">
          <header className="flex items-start justify-between gap-4 px-8 pb-5 pt-7">
            <div>
              <h2 className="text-[20px] font-semibold tracking-[-0.02em] text-mist-50">{current.label}</h2>
              <p className="mt-1 text-[13px] text-mist-500">{current.hint}</p>
            </div>
            <div className="flex items-center gap-2">
              {currentCount > 0 && <Button size="sm" variant="ghost" icon="refresh" onClick={() => reset(current)}>Reset to global</Button>}
              <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent shadow-none" />
            </div>
          </header>

          <div className="min-h-0 flex-1 overflow-y-auto px-8 pb-8">
            {cat === 'details' && (
              <Card className="grid gap-4 md:grid-cols-2">
                <Field label="Title"><input value={draft.title} onChange={(e) => patch({ title: e.target.value })} className={inputClass} /></Field>
                <Field label="Release date"><input value={metadata.releaseDate ?? ''} placeholder="e.g. 2026" onChange={(e) => setMeta({ releaseDate: e.target.value || null })} className={inputClass} /></Field>
                <div className="md:col-span-2">
                  <Field label="Description">
                    <textarea value={metadata.description ?? ''} onChange={(e) => setMeta({ description: e.target.value || null })} rows={4} placeholder="A short description" className={clsx(inputClass, 'h-auto min-h-[104px] resize-y py-2 leading-6')} />
                  </Field>
                </div>
                <Field label="Developers"><input value={metadata.developers.join(', ')} placeholder="Comma separated" onChange={(e) => setMeta({ developers: list(e.target.value) })} className={inputClass} /></Field>
                <Field label="Publishers"><input value={metadata.publishers.join(', ')} placeholder="Comma separated" onChange={(e) => setMeta({ publishers: list(e.target.value) })} className={inputClass} /></Field>
                <Field label="Genres"><input value={metadata.genres.join(', ')} placeholder="Action, Adventure" onChange={(e) => setMeta({ genres: list(e.target.value) })} className={inputClass} /></Field>
                <Field label="Website"><input value={metadata.website ?? ''} placeholder="https://" onChange={(e) => setMeta({ website: e.target.value || null })} className={inputClass} /></Field>
              </Card>
            )}

            {cat === 'files' && (
              <div className="space-y-8">
                <Section title="Game files">
                  <Group>
                    <Row label="Executable">
                      <PathInput className="w-96" value={draft.exePath} placeholder="Choose the game's .exe" onChange={(v) => patch({ exePath: v ?? '' })} onBrowse={browseExecutable} />
                    </Row>
                    <Row label="Game folder">
                      <PathInput className="w-96" value={draft.gameDir} placeholder="Folder" onChange={(v) => patch({ gameDir: v ?? '' })} onBrowse={() => browseDir((p) => patch({ gameDir: p }))} />
                    </Row>
                  </Group>
                </Section>
                <Section title="Runtime">
                  <Group>
                    <Row label="Runtime" marked={draft.runtimeOverride != null}>
                      <Choice value={draft.runtimeOverride} global={activeRuntime} onChange={(v) => patch({ runtimeOverride: v })} options={runtimes.filter((r) => !r.isBuiltin && r.id).map((r) => [r.id!, r.name])} />
                    </Row>
                    <Row label="Console profile" marked={draft.profileOverride != null}>
                      <Choice value={draft.profileOverride} global={profileLabel(settings.profile)} onChange={(v) => patch({ profileOverride: v as GameEntry['profileOverride'] })} options={[['series-s', 'Series S'], ['series-x', 'Series X']]} />
                    </Row>
                    {isLarp && (
                      <>
                        <Row label="Title Pack" description="Blank uses the global choice." marked={draft.titlePackDirOverride != null}>
                          <PathInput value={draft.titlePackDirOverride} placeholder={settings.titlePackDir ?? 'Global (auto-detect)'} onChange={(v) => patch({ titlePackDirOverride: v })} onBrowse={() => browseDir((p) => patch({ titlePackDirOverride: p }))} />
                        </Row>
                        <Row label="Save data" description="Blank uses the global choice." marked={draft.saveDataDirOverride != null}>
                          <PathInput value={draft.saveDataDirOverride} placeholder={settings.saveDataDir ?? 'Global (per game)'} onChange={(v) => patch({ saveDataDirOverride: v })} onBrowse={() => browseDir((p) => patch({ saveDataDirOverride: p }))} />
                        </Row>
                        <Row label="Fast first-run warm" description="Warms only the pipelines an earlier run drew." marked={draft.fastWarmOverride != null}>
                          <Tri value={draft.fastWarmOverride} global={settings.fastWarm} onChange={(v) => patch({ fastWarmOverride: v })} />
                        </Row>
                      </>
                    )}
                  </Group>
                </Section>
              </div>
            )}

            {cat === 'saves' && (
              <div className="space-y-8">
                <SavesPanel gameId={game.id} />
                <Section title="Automatic backup settings">
                  <Group>
                    <Row label="Automatic backups" description="Create a backup each time the game starts." marked={draft.saveBackupEnabledOverride != null}>
                      <Tri value={draft.saveBackupEnabledOverride} global={settings.saveBackupEnabled} onChange={(v) => patch({ saveBackupEnabledOverride: v })} />
                    </Row>
                    <Row label="Keep" description="Older backups are removed automatically." marked={draft.saveBackupKeepOverride != null}>
                      <Amount value={draft.saveBackupKeepOverride} global={String(settings.saveBackupKeep)} min={1} max={50} unit="archives" onChange={(v) => patch({ saveBackupKeepOverride: v })} />
                    </Row>
                  </Group>
                </Section>
              </div>
            )}

            {cat === 'display' && (
              <Group>
                <Row label="Output resolution" marked={draft.resolutionOverride != null}>
                  <Choice value={draft.resolutionOverride} global={settings.resolution} onChange={(v) => patch({ resolutionOverride: v as GameEntry['resolutionOverride'] })} options={[['auto', 'Auto (monitor)'], ['1080p', '1920×1080'], ['1440p', '2560×1440'], ['1664x936', '1664×936'], ['4k', '3840×2160']]} />
                </Row>
                {isLarp && (
                  <>
                    <Row label="Refresh rate" description="Lets the title pace above 60 fps." marked={draft.displayRefreshOverride != null}>
                      <Choice value={num(draft.displayRefreshOverride)} global={String(settings.displayRefresh)} onChange={(v) => patch({ displayRefreshOverride: v == null ? null : Number(v) })} options={[['0', 'Auto (60 Hz)'], ['60', '60 Hz'], ['120', '120 Hz'], ['144', '144 Hz'], ['165', '165 Hz'], ['240', '240 Hz']]} />
                    </Row>
                    <Row label="Borderless window" marked={draft.borderlessOverride != null}>
                      <Tri value={draft.borderlessOverride} global={settings.borderless} onChange={(v) => patch({ borderlessOverride: v })} />
                    </Row>
                  </>
                )}
              </Group>
            )}

            {cat === 'upscaling' && (
              <Group>
                <Row label="Upscaler" marked={draft.upscalerOverride != null}>
                  <Choice value={draft.upscalerOverride} global={settings.upscaler} onChange={(v) => patch({ upscalerOverride: v as GameEntry['upscalerOverride'] })} options={[['auto', 'Auto'], ['off', 'Off'], ['dlss', 'NVIDIA DLSS'], ['fsr', 'AMD FSR 3.1 / 4']]} />
                </Row>
                <Row label="Preset" description="Render size as a share of the output." marked={draft.dlssModeOverride != null}>
                  <Choice value={draft.dlssModeOverride} global={settings.dlssMode} onChange={(v) => patch({ dlssModeOverride: v as GameEntry['dlssModeOverride'] })} options={[['off', 'Off'], ['dlaa', 'DLAA (native AA)'], ['quality', 'Quality (67%)'], ['balanced', 'Balanced (58%)'], ['performance', 'Performance (50%)'], ['ultra-performance', 'Ultra Performance (33%)']]} />
                </Row>
                {isLarp && (
                  <Row label="DLSS model" description="The driver's render preset." marked={draft.dlssPresetOverride != null}>
                    <Choice value={draft.dlssPresetOverride} global={settings.dlssPreset} onChange={(v) => patch({ dlssPresetOverride: v as GameEntry['dlssPresetOverride'] })} options={[['auto', 'Auto (M)'], ...(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm'] as const).map((l) => [l, l.toUpperCase()] as [string, string])]} />
                  </Row>
                )}
                <Row label="Render scale" description="Overrides the preset." marked={draft.renderScaleOverride != null}>
                  <Choice value={num(draft.renderScaleOverride)} global={String(settings.renderScale)} onChange={(v) => patch({ renderScaleOverride: v == null ? null : Number(v) })} options={[['0', 'Preset'], ['100', '100%'], ['85', '85%'], ['75', '75%'], ['67', '67%'], ['50', '50%'], ['33', '33%']]} />
                </Row>
                {isLarp && (
                  <Row label="Sharpening" description="0 turns it off." marked={draft.fsrSharpnessOverride != null}>
                    <Amount value={draft.fsrSharpnessOverride} global={`${settings.fsrSharpness}%`} min={0} max={100} unit="%" onChange={(v) => patch({ fsrSharpnessOverride: v })} />
                  </Row>
                )}
              </Group>
            )}

            {cat === 'framegen' && (
              <Group>
                <Row label="Frame generation" description="Applies at the next start." marked={(draft.frameGenModeOverride ?? draft.frameGenOverride) != null}>
                  <Choice
                    value={draft.frameGenModeOverride ?? (draft.frameGenOverride == null ? null : draft.frameGenOverride ? 'dlss' : 'off')}
                    global={settings.frameGenMode}
                    onChange={(v) => {
                      const mode = v as GameEntry['frameGenModeOverride'];
                      patch({ frameGenModeOverride: mode, frameGenOverride: mode === 'dlss' || mode === 'dlss-sm86' ? true : mode === 'off' ? false : null });
                    }}
                    options={[['off', 'Off'], ['dlss', 'NVIDIA DLSS FG'], ['dlss-sm86', 'NVIDIA DLSS FG (SM86)'], ['fsr', 'AMD FSR FG']]}
                  />
                </Row>
                {isLarp && (
                  <Row label="Generated frames" description="5x and 6x need the SM86 backend; others clamp." marked={draft.frameGenMultiplierOverride != null}>
                    <Choice value={num(draft.frameGenMultiplierOverride)} global={String(settings.frameGenMultiplier)} onChange={(v) => patch({ frameGenMultiplierOverride: v == null ? null : Number(v) })} options={[2, 3, 4, 5, 6].map((n) => [String(n), `${n}x`] as [string, string])} />
                  </Row>
                )}
                {isLarp && (
                  <Row label="NVIDIA Reflex" marked={draft.reflexModeOverride != null}>
                    <Choice value={draft.reflexModeOverride} global={settings.reflexMode} onChange={(v) => patch({ reflexModeOverride: v as GameEntry['reflexModeOverride'] })} options={[['off', 'Off'], ['on', 'On'], ['boost', 'On + Boost']]} />
                  </Row>
                )}
                <Row label="FPS cap" description="0 leaves the title uncapped." marked={draft.fpsCapOverride != null}>
                  <Amount value={draft.fpsCapOverride} global={settings.fpsCap === 0 ? 'uncapped' : String(settings.fpsCap)} min={0} max={1000} unit="fps" onChange={(v) => patch({ fpsCapOverride: v })} />
                </Row>
              </Group>
            )}

            {cat === 'picture' && (
              <Group>
                {isLarp ? (
                  <>
                    <Row label="Texture detail" description="Each level down saves about a quarter of texture memory." marked={draft.textureDetailOverride != null}>
                      <Choice value={draft.textureDetailOverride} global={settings.textureDetail} onChange={(v) => patch({ textureDetailOverride: v as GameEntry['textureDetailOverride'] })} options={[['full', 'Full'], ['one-level-down', '1 level down'], ['two-levels-down', '2 levels down']]} />
                    </Row>
                    <Row label="VRAM budget" marked={draft.cardBudgetMbOverride != null}>
                      <Amount value={draft.cardBudgetMbOverride} global={settings.cardBudgetMb == null ? 'auto' : `${settings.cardBudgetMb} MB`} min={256} max={262144} unit="MB" onChange={(v) => patch({ cardBudgetMbOverride: v })} />
                    </Row>
                    <Row label="Ray-traced shadows" marked={draft.rayTracingOverride != null}>
                      <Choice value={draft.rayTracingOverride == null ? null : draft.rayTracingOverride === 'off' ? 'off' : 'auto'} global={settings.rayTracing === 'off' ? 'off' : 'auto'} onChange={(v) => patch({ rayTracingOverride: v as GameEntry['rayTracingOverride'] })} options={[['auto', 'On'], ['off', 'Off']]} />
                    </Row>
                    <Row label="Motion blur" marked={draft.motionBlurOverride != null}>
                      <Choice value={draft.motionBlurOverride} global={settings.motionBlur} onChange={(v) => patch({ motionBlurOverride: v as GameEntry['motionBlurOverride'] })} options={[['auto', "Title's own"], ['off', 'Off'], ['on', 'On']]} />
                    </Row>
                    <Row label="Disable vignette" marked={draft.disableVignetteOverride != null}>
                      <Tri value={draft.disableVignetteOverride} global={settings.disableVignette} onChange={(v) => patch({ disableVignetteOverride: v })} />
                    </Row>
                    <Row label="Weather fix" description="Restores the weather cycle when it sticks." marked={draft.weatherFixOverride != null}>
                      <Tri value={draft.weatherFixOverride} global={settings.weatherFix} onChange={(v) => patch({ weatherFixOverride: v })} />
                    </Row>
                  </>
                ) : (
                  <Row label="Ray tracing" marked={draft.rayTracingOverride != null}>
                    <Choice value={draft.rayTracingOverride === 'auto' ? 'off' : draft.rayTracingOverride} global={settings.rayTracing === 'auto' ? 'off' : settings.rayTracing} onChange={(v) => patch({ rayTracingOverride: v as GameEntry['rayTracingOverride'] })} options={[['off', 'Off'], ['rt-dxr', 'Native DXR 1.1'], ['rt-trace', 'Trace (software)'], ['rt-bvh-aperture', 'BVH Aperture']]} />
                  </Row>
                )}
              </Group>
            )}

            {cat === 'input' && (
              <Group>
                {isLarp && (
                  <Row label="Performance overlay" description="F9 toggles it in game." marked={draft.perfHudOverride != null}>
                    <Tri value={draft.perfHudOverride} global={settings.perfHud} onChange={(v) => patch({ perfHudOverride: v })} />
                  </Row>
                )}
                <Row label="In-game menu" marked={draft.menuOverride != null}>
                  <Tri value={draft.menuOverride} global={settings.menu} onChange={(v) => patch({ menuOverride: v })} />
                </Row>
                {isLarp && (
                  <>
                    <Row label="DualSense features" marked={draft.dualsenseOverride != null}>
                      <Tri value={draft.dualsenseOverride} global={settings.dualsense} onChange={(v) => patch({ dualsenseOverride: v })} />
                    </Row>
                    <Row label="Suppress SDL rumble" marked={draft.suppressSdlRumbleOverride != null}>
                      <Tri value={draft.suppressSdlRumbleOverride} global={settings.suppressSdlRumble} onChange={(v) => patch({ suppressSdlRumbleOverride: v })} />
                    </Row>
                    <Row label="SDL3 gamepads" description="Off reads XInput pads only." marked={draft.sdlPadsOverride != null}>
                      <Tri value={draft.sdlPadsOverride} global={settings.sdlPads} onChange={(v) => patch({ sdlPadsOverride: v })} />
                    </Row>
                  </>
                )}
              </Group>
            )}

            {cat === 'environment' && (
              <Card>
                <p className="mb-4 text-xs leading-5 text-mist-500">{isLarp ? 'LARP_*' : 'VICTORY_* and VIKIT_*'} values applied after the global ones, for this game only.</p>
                <EnvEditor isLarp={isLarp} value={draft.envOverrides} onChange={(envOverrides) => patch({ envOverrides })} />
              </Card>
            )}
          </div>

          <footer className="flex items-center justify-between gap-3 border-t border-white/[0.06] bg-ink-925/80 px-8 py-3">
            <span className="flex items-center gap-2 text-xs text-mist-500">
              <span className="h-1.5 w-1.5 rounded-full bg-sky-400" /> Overridden for this game
            </span>
            <div className="flex items-center gap-2">
              {dirty && <span className="mr-2 text-xs text-mist-400">Unsaved changes</span>}
              <Button variant="ghost" onClick={onClose}>Cancel</Button>
              <Button variant="primary" disabled={saving || !dirty} onClick={save}>{saving ? 'Saving…' : 'Save'}</Button>
            </div>
          </footer>
        </div>
      </div>
    </div>
  );
}

const num = (value: number | null) => (value == null ? null : String(value));

function Field({ label, children }: { label: string; children: ReactNode }) {
  return <label className="block"><span className={labelClass}>{label}</span>{children}</label>;
}

/** A choice with "Global (…)" first, naming what the global setting is now. */
function Choice({ value, global, options, onChange }: { value: string | null; global: string; options: Array<[string, string]>; onChange: (value: string | null) => void }) {
  const globalLabel = options.find(([v]) => v === global)?.[1] ?? global;
  return (
    <div className="w-72">
      <select value={value ?? ''} onChange={(e) => onChange(e.target.value || null)} className={clsx(selectClass, value == null && 'text-mist-400')}>
        <option value="">Global ({globalLabel})</option>
        {options.map(([v, label]) => <option key={v} value={v}>{label}</option>)}
      </select>
    </div>
  );
}

/** Global, On or Off. */
function Tri({ value, global, onChange }: { value: boolean | null; global: boolean; onChange: (value: boolean | null) => void }) {
  return (
    <Segmented
      className="w-72"
      value={value}
      onChange={onChange}
      options={[
        { value: null, label: `Global · ${onOff(global)}` },
        { value: true, label: 'On' },
        { value: false, label: 'Off' },
      ]}
    />
  );
}

/** A number that is blank while the global value applies. */
function Amount({ value, global, min, max, unit, onChange }: { value: number | null; global: string; min: number; max: number; unit: string; onChange: (value: number | null) => void }) {
  return (
    <div className="flex w-72 items-center gap-2">
      <input type="number" min={min} max={max} value={value ?? ''} placeholder={`Global (${global})`} onChange={(e) => onChange(e.target.value === '' ? null : Number(e.target.value))} className={inputClass} />
      <span className="w-8 shrink-0 text-xs text-mist-500">{unit}</span>
    </div>
  );
}
