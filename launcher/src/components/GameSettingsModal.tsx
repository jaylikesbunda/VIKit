import { useEffect, useState, type ReactNode } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import type { GameEntry, GameMetadata, RuntimeStatusEntry } from '../types';
import { EnvEditor } from './EnvEditor';
import { Button, IconButton, inputClass, labelClass, selectClass } from './ui';

interface Props {
  game: GameEntry;
  runtimes: RuntimeStatusEntry[];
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

export function GameSettingsModal({ game, runtimes, onClose, onSave }: Props) {
  const [draft, setDraft] = useState<GameEntry>({ ...game, envOverrides: { ...game.envOverrides }, metadata: game.metadata ? { ...game.metadata } : null });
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
  const setMeta = (patch: Partial<GameMetadata>) => setDraft({ ...draft, metadata: { ...metadata, ...patch } });
  const list = (value: string) => value.split(',').map((v) => v.trim()).filter(Boolean);
  const browseExecutable = async () => {
    const path = await open({ filters: [{ name: 'Windows executable', extensions: ['exe'] }] });
    if (typeof path !== 'string') return;
    setDraft({ ...draft, exePath: path, gameDir: path.replace(/[\\/][^\\/]+$/, ''), title: draft.title || path.split(/[\\/]/).pop()?.replace(/\.exe$/i, '') || draft.title });
  };
  const browseFolder = async () => {
    const path = await open({ directory: true });
    if (typeof path === 'string') setDraft({ ...draft, gameDir: path });
  };
  const save = async () => {
    setSaving(true);
    try { await onSave(draft); onClose(); } finally { setSaving(false); }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex max-h-[88vh] w-full max-w-3xl flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-6 py-4">
          <div>
            <h2 className="text-base font-semibold text-mist-50">Properties</h2>
            <p className="mt-0.5 text-xs text-mist-500">Game details, launch overrides and environment. Blank overrides use the global default.</p>
          </div>
          <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
        </div>

        <div className="min-h-0 flex-1 space-y-7 overflow-y-auto px-6 py-5">
          <Section title="Game" description="Shown in the library and in the game's detail page.">
            <div className="grid gap-4 md:grid-cols-2">
              <Field label="Title"><input value={draft.title} onChange={(e) => setDraft({ ...draft, title: e.target.value })} className={inputClass} /></Field>
              <Field label="Release date"><input value={metadata.releaseDate ?? ''} placeholder="e.g. 2026" onChange={(e) => setMeta({ releaseDate: e.target.value || null })} className={inputClass} /></Field>
              <div className="md:col-span-2">
                <Field label="Description">
                  <textarea
                    value={metadata.description ?? ''}
                    onChange={(e) => setMeta({ description: e.target.value || null })}
                    rows={3}
                    placeholder="A short description for this game"
                    className={`${inputClass} min-h-[88px] resize-y py-2`}
                  />
                </Field>
              </div>
              <Field label="Developers"><input value={metadata.developers.join(', ')} placeholder="Comma separated" onChange={(e) => setMeta({ developers: list(e.target.value) })} className={inputClass} /></Field>
              <Field label="Publishers"><input value={metadata.publishers.join(', ')} placeholder="Comma separated" onChange={(e) => setMeta({ publishers: list(e.target.value) })} className={inputClass} /></Field>
              <Field label="Genres"><input value={metadata.genres.join(', ')} placeholder="Action, Adventure" onChange={(e) => setMeta({ genres: list(e.target.value) })} className={inputClass} /></Field>
              <Field label="Website"><input value={metadata.website ?? ''} placeholder="https://" onChange={(e) => setMeta({ website: e.target.value || null })} className={inputClass} /></Field>
            </div>
          </Section>

          <Section title="Files" description="The executable and folder VIKit uses for preparation and play.">
            <div className="space-y-4">
              <Field label="Executable">
                <div className="flex gap-1.5">
                  <input value={draft.exePath} onChange={(e) => setDraft({ ...draft, exePath: e.target.value })} className={inputClass} />
                  <Button onClick={browseExecutable}>Browse</Button>
                </div>
              </Field>
              <Field label="Game folder">
                <div className="flex gap-1.5">
                  <input value={draft.gameDir} onChange={(e) => setDraft({ ...draft, gameDir: e.target.value })} className={inputClass} />
                  <Button onClick={browseFolder}>Browse</Button>
                </div>
              </Field>
            </div>
          </Section>

          <Section title="Launch overrides" description={`Leave a field on “Use global” to inherit the launcher default.${isLarp ? ' These map to the bundled runtime\'s own switches.' : ''}`}>
            <div className="grid gap-4 md:grid-cols-2">
              <Field label="Runtime">
                <select value={draft.runtimeOverride ?? ''} onChange={(e) => setDraft({ ...draft, runtimeOverride: e.target.value || null })} className={selectClass}>
                  <option value="">Use global</option>
                  {runtimes.filter((r) => !r.isBuiltin && r.id).map((r) => (
                    <option key={r.id!} value={r.id!}>{r.name}</option>
                  ))}
                </select>
              </Field>
              <Field label="Console profile">
                <select value={draft.profileOverride ?? ''} onChange={(e) => setDraft({ ...draft, profileOverride: (e.target.value || null) as GameEntry['profileOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="series-s">Series S</option><option value="series-x">Series X</option>
                </select>
              </Field>
              <Field label="Output resolution">
                <select value={draft.resolutionOverride ?? ''} onChange={(e) => setDraft({ ...draft, resolutionOverride: (e.target.value || null) as GameEntry['resolutionOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="auto">Auto (monitor)</option><option value="1080p">1920×1080</option><option value="1440p">2560×1440</option><option value="1664x936">1664×936</option><option value="4k">3840×2160</option>
                </select>
              </Field>
              <Field label="Render scale">
                <select value={draft.renderScaleOverride ?? ''} onChange={(e) => setDraft({ ...draft, renderScaleOverride: e.target.value === '' ? null : Number(e.target.value) })} className={selectClass}>
                  <option value="">Use global</option><option value={0}>Preset default</option><option value={100}>100% (native)</option><option value={85}>85%</option><option value={75}>75%</option><option value={67}>67%</option><option value={50}>50%</option><option value={33}>33%</option>
                </select>
              </Field>
              <Field label="Upscaler">
                <select value={draft.upscalerOverride ?? ''} onChange={(e) => setDraft({ ...draft, upscalerOverride: (e.target.value || null) as GameEntry['upscalerOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="auto">Auto</option><option value="off">Off</option><option value="fsr">AMD FSR 3.1 / FSR 4</option><option value="dlss">NVIDIA DLSS</option>
                </select>
              </Field>
              <Field label="Upscaler preset">
                <select value={draft.dlssModeOverride ?? ''} onChange={(e) => setDraft({ ...draft, dlssModeOverride: (e.target.value || null) as GameEntry['dlssModeOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="off">Off</option><option value="dlaa">Native AA / DLAA</option><option value="quality">Quality (67%)</option><option value="balanced">Balanced (58%)</option><option value="performance">Performance (50%)</option><option value="ultra-performance">Ultra Performance (33%)</option>
                </select>
              </Field>
              <Field label="FPS cap">
                <input type="number" min={0} max={1000} value={draft.fpsCapOverride ?? ''} placeholder="Use global" onChange={(e) => setDraft({ ...draft, fpsCapOverride: e.target.value === '' ? null : Number(e.target.value) })} className={inputClass} />
              </Field>
              <Field label="Frame generation">
                <select value={draft.frameGenModeOverride ?? (draft.frameGenOverride == null ? '' : draft.frameGenOverride ? 'dlss' : 'off')} onChange={(e) => {
                  const val = (e.target.value || null) as GameEntry['frameGenModeOverride'];
                  setDraft({ ...draft, frameGenModeOverride: val, frameGenOverride: val === 'dlss' || val === 'dlss-sm86' ? true : val === 'off' ? false : null });
                }} className={selectClass}>
                  <option value="">Use global</option><option value="off">Off</option><option value="fsr">AMD FSR FG (2x)</option><option value="dlss">NVIDIA DLSS FG</option><option value="dlss-sm86">NVIDIA DLSS FG (SM86 backend)</option>
                </select>
              </Field>
              {isLarp ? (
                <>
                  <Field label="Frame generation amount">
                    <select value={draft.frameGenMultiplierOverride ?? ''} onChange={(e) => setDraft({ ...draft, frameGenMultiplierOverride: e.target.value === '' ? null : Number(e.target.value) })} className={selectClass}>
                      <option value="">Use global</option><option value={2}>2x</option><option value={3}>3x</option><option value={4}>4x</option><option value={5}>5x</option><option value={6}>6x</option>
                    </select>
                    <p className="mt-1 text-[10px] leading-4 text-mist-500">5x and 6x need the RTX 20/30 backend; other cards clamp to their maximum.</p>
                  </Field>
                  <Field label="DLSS preset">
                    <select value={draft.dlssPresetOverride ?? ''} onChange={(e) => setDraft({ ...draft, dlssPresetOverride: (e.target.value || null) as GameEntry['dlssPresetOverride'] })} className={selectClass}>
                      <option value="">Use global</option><option value="auto">Auto</option>
                      {(['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm'] as const).map((letter) => <option key={letter} value={letter}>{letter.toUpperCase()}</option>)}
                    </select>
                  </Field>
                  <Field label="Upscaler sharpening (%)">
                    <input type="number" min={0} max={100} value={draft.fsrSharpnessOverride ?? ''} placeholder="Use global" onChange={(e) => setDraft({ ...draft, fsrSharpnessOverride: e.target.value === '' ? null : Number(e.target.value) })} className={inputClass} />
                  </Field>
                  <Field label="Display refresh rate">
                    <select value={draft.displayRefreshOverride ?? ''} onChange={(e) => setDraft({ ...draft, displayRefreshOverride: e.target.value === '' ? null : Number(e.target.value) })} className={selectClass}>
                      <option value="">Use global</option><option value={0}>Auto (60 Hz)</option><option value={60}>60 Hz (baseline)</option><option value={120}>120 Hz</option><option value={144}>144 Hz</option><option value={165}>165 Hz</option><option value={240}>240 Hz</option>
                    </select>
                  </Field>
                  <Field label="Reflex">
                    <select value={draft.reflexModeOverride ?? ''} onChange={(e) => setDraft({ ...draft, reflexModeOverride: (e.target.value || null) as GameEntry['reflexModeOverride'] })} className={selectClass}>
                      <option value="">Use global</option><option value="off">Off</option><option value="on">On</option><option value="boost">On + Boost</option>
                    </select>
                  </Field>
                  <Field label="Texture detail">
                    <select value={draft.textureDetailOverride ?? ''} onChange={(e) => setDraft({ ...draft, textureDetailOverride: (e.target.value || null) as GameEntry['textureDetailOverride'] })} className={selectClass}>
                      <option value="">Use global</option><option value="full">Full</option><option value="one-level-down">1 level down</option><option value="two-levels-down">2 levels down</option>
                    </select>
                  </Field>
                  <Field label="Card budget (MB)">
                    <input type="number" min={256} max={262144} value={draft.cardBudgetMbOverride ?? ''} placeholder="Use global (auto)" onChange={(e) => setDraft({ ...draft, cardBudgetMbOverride: e.target.value === '' ? null : Number(e.target.value) })} className={inputClass} />
                  </Field>
                  <Field label="Ray-traced shadows">
                    <select value={draft.rayTracingOverride == null ? '' : draft.rayTracingOverride === 'off' ? 'off' : 'auto'} onChange={(e) => setDraft({ ...draft, rayTracingOverride: (e.target.value || null) as GameEntry['rayTracingOverride'] })} className={selectClass}>
                      <option value="">Use global</option><option value="auto">On (console default)</option><option value="off">Off</option>
                    </select>
                  </Field>
                  <Field label="Motion blur">
                    <select value={draft.motionBlurOverride ?? ''} onChange={(e) => setDraft({ ...draft, motionBlurOverride: (e.target.value || null) as GameEntry['motionBlurOverride'] })} className={selectClass}>
                      <option value="">Use global</option><option value="auto">Auto</option><option value="off">Off</option><option value="on">On</option>
                    </select>
                  </Field>
                  <Field label="Borderless window">
                    <select value={draft.borderlessOverride == null ? '' : draft.borderlessOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, borderlessOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On</option><option value="off">Off</option>
                    </select>
                  </Field>
                  <Field label="DualSense features">
                    <select value={draft.dualsenseOverride == null ? '' : draft.dualsenseOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, dualsenseOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On</option><option value="off">Off</option>
                    </select>
                  </Field>
                  <Field label="SDL3 gamepads">
                    <select value={draft.sdlPadsOverride == null ? '' : draft.sdlPadsOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, sdlPadsOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On</option><option value="off">Off (XInput only)</option>
                    </select>
                  </Field>
                  <Field label="VIKit in-game menu">
                    <select value={draft.menuOverride == null ? '' : draft.menuOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, menuOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On</option><option value="off">Off</option>
                    </select>
                  </Field>
                  <Field label="Performance overlay (F9)">
                    <select value={draft.perfHudOverride == null ? '' : draft.perfHudOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, perfHudOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On</option><option value="off">Off</option>
                    </select>
                  </Field>
                  <Field label="Fast first-run warm">
                    <select value={draft.fastWarmOverride == null ? '' : draft.fastWarmOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, fastWarmOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On (used list)</option><option value="off">Off (full pass)</option>
                    </select>
                  </Field>
                  <Field label="Title Pack folder">
                    <div className="flex gap-1.5">
                      <input value={draft.titlePackDirOverride ?? ''} placeholder="Use global (auto-detect)" onChange={(e) => setDraft({ ...draft, titlePackDirOverride: e.target.value || null })} className={inputClass} />
                      <Button onClick={async () => {
                        const path = await open({ directory: true });
                        if (typeof path === 'string') setDraft({ ...draft, titlePackDirOverride: path });
                      }}>Browse</Button>
                    </div>
                  </Field>
                  <Field label="Save data folder">
                    <div className="flex gap-1.5">
                      <input value={draft.saveDataDirOverride ?? ''} placeholder="Use global (per game)" onChange={(e) => setDraft({ ...draft, saveDataDirOverride: e.target.value || null })} className={inputClass} />
                      <Button onClick={async () => {
                        const path = await open({ directory: true });
                        if (typeof path === 'string') setDraft({ ...draft, saveDataDirOverride: path });
                      }}>Browse</Button>
                    </div>
                  </Field>
                </>
              ) : (
                <>
                  <Field label="Ray tracing">
                    <select value={draft.rayTracingOverride === 'auto' ? 'off' : (draft.rayTracingOverride ?? '')} onChange={(e) => setDraft({ ...draft, rayTracingOverride: (e.target.value || null) as GameEntry['rayTracingOverride'] })} className={selectClass}>
                      <option value="">Use global</option><option value="off">Off</option><option value="rt-dxr">RT + Native DXR 1.1</option><option value="rt-trace">RT Trace (software)</option><option value="rt-bvh-aperture">RT + BVH Aperture</option>
                    </select>
                  </Field>
                  <Field label="In-game menu">
                    <select value={draft.menuOverride == null ? '' : draft.menuOverride ? 'on' : 'off'} onChange={(e) => setDraft({ ...draft, menuOverride: e.target.value === '' ? null : e.target.value === 'on' })} className={selectClass}>
                      <option value="">Use global</option><option value="on">On</option><option value="off">Off</option>
                    </select>
                  </Field>
                </>
              )}
            </div>
          </Section>

          <Section title="Environment" description={`Per-game ${isLarp ? 'LARP_*' : 'VICTORY_* / VIKIT_*'} overrides applied before launch.`}>
            <EnvEditor isLarp={isLarp} value={draft.envOverrides} onChange={(envOverrides) => setDraft({ ...draft, envOverrides })} />
          </Section>
        </div>

        <div className="flex items-center justify-between gap-3 border-t border-white/[0.06] bg-ink-925 px-6 py-3">
          <span className="text-xs text-mist-500">{dirty ? 'Unsaved changes' : 'No changes'}</span>
          <div className="flex gap-2">
            <Button variant="ghost" onClick={onClose}>Cancel</Button>
            <Button variant="primary" disabled={saving || !dirty} onClick={save}>{saving ? 'Saving…' : 'Save changes'}</Button>
          </div>
        </div>
      </div>
    </div>
  );
}

function Section({ title, description, children }: { title: string; description?: string; children: ReactNode }) {
  return (
    <section>
      <div className="mb-3">
        <h3 className="text-[13px] font-semibold text-mist-100">{title}</h3>
        {description && <p className="mt-1 text-xs leading-5 text-mist-500">{description}</p>}
      </div>
      {children}
    </section>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return <label className="block"><span className={labelClass}>{label}</span>{children}</label>;
}
