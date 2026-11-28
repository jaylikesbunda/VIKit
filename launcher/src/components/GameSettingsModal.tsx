import { useEffect, useState, type ReactNode } from 'react';
import type { GameEntry } from '../types';
import { EnvEditor } from './EnvEditor';
import { Button, IconButton, inputClass, labelClass, selectClass } from './ui';

interface Props {
  game: GameEntry;
  onClose: () => void;
  onSave: (game: GameEntry) => Promise<void>;
}

export function GameSettingsModal({ game, onClose, onSave }: Props) {
  const [draft, setDraft] = useState<GameEntry>({ ...game, envOverrides: { ...game.envOverrides } });
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    const esc = (event: KeyboardEvent) => { if (event.key === 'Escape') onClose(); };
    window.addEventListener('keydown', esc);
    return () => window.removeEventListener('keydown', esc);
  }, [onClose]);

  const save = async () => {
    setSaving(true);
    try { await onSave(draft); onClose(); } finally { setSaving(false); }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 p-6" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="animate-fade-in flex max-h-[86vh] w-full max-w-2xl flex-col overflow-hidden rounded-lg border border-white/[0.08] bg-ink-900 shadow-soft">
        <div className="flex items-center justify-between border-b border-white/[0.06] px-6 py-4">
          <div>
            <h2 className="text-base font-semibold text-mist-50">Properties</h2>
            <p className="mt-0.5 text-xs text-mist-500">{game.title} · blank values use the global defaults</p>
          </div>
          <IconButton icon="x" label="Close" onClick={onClose} className="bg-transparent" />
        </div>

        <div className="space-y-6 overflow-y-auto px-6 py-5">
          <Field label="Title"><input value={draft.title} onChange={(e) => setDraft({ ...draft, title: e.target.value })} className={inputClass} /></Field>

          <div>
            <div className="mb-3 text-[11px] font-semibold uppercase tracking-[0.08em] text-mist-500">Launch options</div>
            <div className="grid gap-4 md:grid-cols-2">
              <Field label="Console profile">
                <select value={draft.profileOverride ?? ''} onChange={(e) => setDraft({ ...draft, profileOverride: (e.target.value || null) as GameEntry['profileOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="series-s">Series S</option><option value="series-x">Series X</option>
                </select>
              </Field>
              <Field label="Resolution">
                <select value={draft.resolutionOverride ?? ''} onChange={(e) => setDraft({ ...draft, resolutionOverride: (e.target.value || null) as GameEntry['resolutionOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="1080p">1080p</option><option value="1080p-1440p">1080p → 1440p</option><option value="1440p">1440p</option><option value="4k">4K</option>
                </select>
              </Field>
              <Field label="FPS cap">
                <input type="number" min={0} max={1000} value={draft.fpsCapOverride ?? ''} placeholder="Use global" onChange={(e) => setDraft({ ...draft, fpsCapOverride: e.target.value === '' ? null : Number(e.target.value) })} className={inputClass} />
              </Field>
              <Field label="Ray tracing">
                <select value={draft.rayTracingOverride ?? ''} onChange={(e) => setDraft({ ...draft, rayTracingOverride: (e.target.value || null) as GameEntry['rayTracingOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="off">Off</option><option value="rt-dxr">RT + Native DXR 1.1</option><option value="rt-trace">RT Trace (software)</option><option value="rt-bvh-aperture">RT + BVH Aperture</option>
                </select>
              </Field>
              <Field label="DLSS mode">
                <select value={draft.dlssModeOverride ?? ''} onChange={(e) => setDraft({ ...draft, dlssModeOverride: (e.target.value || null) as GameEntry['dlssModeOverride'] })} className={selectClass}>
                  <option value="">Use global</option><option value="off">Off</option><option value="dlaa">DLAA</option><option value="quality">Quality</option><option value="balanced">Balanced</option><option value="performance">Performance</option>
                </select>
              </Field>
              <Field label="Frame generation">
                <select value={draft.frameGenOverride == null ? '' : draft.frameGenOverride ? 'yes' : 'no'} onChange={(e) => setDraft({ ...draft, frameGenOverride: e.target.value === '' ? null : e.target.value === 'yes' })} className={selectClass}>
                  <option value="">Use global</option><option value="yes">On</option><option value="no">Off</option>
                </select>
              </Field>
            </div>
          </div>

          <div>
            <div className="mb-3 text-[11px] font-semibold uppercase tracking-[0.08em] text-mist-500">Environment</div>
            <EnvEditor value={draft.envOverrides} onChange={(envOverrides) => setDraft({ ...draft, envOverrides })} />
          </div>
        </div>

        <div className="flex justify-end gap-2 border-t border-white/[0.06] bg-ink-925 px-6 py-3">
          <Button variant="ghost" onClick={onClose}>Cancel</Button>
          <Button variant="primary" disabled={saving} onClick={save}>{saving ? 'Saving…' : 'Save'}</Button>
        </div>
      </div>
    </div>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return <label className="block"><span className={labelClass}>{label}</span>{children}</label>;
}
