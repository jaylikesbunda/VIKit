// Layout pieces shared by the settings page and a game's Properties: titled
// sections, raised groups of rows, notes and badges, all on one radius and
// depth scale (controls 8px, containers 12px, badges 6px).
import type { ReactNode } from 'react';
import { clsx } from '../utils';
import { IconButton, Toggle, inputClass } from './ui';

export function Section({ title, description, action, children }: { title: string; description?: string; action?: ReactNode; children: ReactNode }) {
  return (
    <section>
      <div className="mb-3 flex items-end justify-between gap-4 px-1">
        <div>
          <h2 className="text-[13px] font-semibold text-mist-100">{title}</h2>
          {description && <p className="mt-0.5 max-w-2xl text-xs leading-5 text-mist-500">{description}</p>}
        </div>
        {action}
      </div>
      {children}
    </section>
  );
}

/** Rows divided by hairlines on one raised panel. */
export function Group({ children }: { children: ReactNode }) {
  return <div className="divide-y divide-white/[0.05] rounded-xl border border-white/[0.06] bg-ink-900 px-5 shadow-card">{children}</div>;
}

/** A raised panel for free-form content. */
export function Card({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={clsx('rounded-xl border border-white/[0.06] bg-ink-900 p-5 shadow-card', className)}>{children}</div>;
}

export function Row({ label, description, marked, children }: { label: string; description?: ReactNode; marked?: boolean; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-8 py-4">
      <div className="min-w-0">
        <div className="flex items-center gap-2 text-sm font-medium text-mist-100">
          {label}
          {marked && <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-sky-400" title="Overridden for this game" />}
        </div>
        {description && <div className="mt-0.5 text-xs leading-5 text-mist-500">{description}</div>}
      </div>
      <div className="flex shrink-0 justify-end">{children}</div>
    </div>
  );
}

export function ToggleRow(props: { checked: boolean; onChange: (value: boolean) => void; label: string; description?: string }) {
  return <div className="py-4"><Toggle {...props} /></div>;
}

export function Note({ tone = 'neutral', children }: { tone?: 'neutral' | 'warn'; children: ReactNode }) {
  return (
    <div className={clsx('rounded-lg px-3.5 py-2.5 text-xs leading-5 ring-1 ring-inset', tone === 'warn' ? 'bg-amber-400/[0.08] text-amber-200 ring-amber-400/15' : 'bg-white/[0.03] text-mist-400 ring-white/[0.05]')}>
      {children}
    </div>
  );
}

export function Code({ children }: { children: ReactNode }) {
  return <span className="rounded-md bg-white/[0.06] px-1 py-px font-mono text-[11px] text-mist-200">{children}</span>;
}

/** A row's description that turns into an install's progress or result. */
export function Status({ busy, status, children }: { busy: boolean; status: { error: boolean; message: string } | null; children: ReactNode }) {
  if (busy) return <span className="text-mist-300">Downloading and verifying…</span>;
  if (status) return <span role={status.error ? 'alert' : 'status'} className={status.error ? 'text-red-300' : 'text-emerald-300'}>{status.message}</span>;
  return <>{children}</>;
}

export function PathInput({ value, placeholder, onChange, onBrowse, extra, className = 'w-80' }: { value: string | null; placeholder: string; onChange: (v: string | null) => void; onBrowse: () => void; extra?: ReactNode; className?: string }) {
  return (
    <div className={clsx('flex gap-1.5', className)}>
      <input value={value ?? ''} placeholder={placeholder} onChange={(e) => onChange(e.target.value || null)} className={inputClass} />
      <IconButton icon="folder" label="Browse" onClick={onBrowse} />
      {extra}
    </div>
  );
}

export function Metric({ label, value, detail }: { label: string; value: string; detail?: string }) {
  return (
    <div className="rounded-lg border border-white/[0.05] bg-white/[0.03] p-3.5 shadow-card">
      <div className="text-[11px] font-medium text-mist-500">{label}</div>
      <div className="mt-1 truncate text-sm font-semibold text-mist-50">{value}</div>
      {detail && <div className="mt-0.5 truncate text-[11px] text-mist-500">{detail}</div>}
    </div>
  );
}

export function Badge({ tone, children }: { tone: 'ok' | 'muted' | 'info' | 'warn' | 'error'; children: ReactNode }) {
  return (
    <span
      className={clsx(
        'inline-flex max-w-full items-center gap-1.5 rounded-md px-2 py-0.5 text-[11px] font-medium',
        tone === 'ok' && 'bg-emerald-400/10 text-emerald-300',
        tone === 'muted' && 'bg-white/[0.05] text-mist-400',
        tone === 'info' && 'bg-sky-400/10 text-sky-300',
        tone === 'warn' && 'bg-amber-400/10 text-amber-200',
        tone === 'error' && 'bg-red-400/10 text-red-300',
      )}
    >
      {children}
    </span>
  );
}

/** A row of mutually exclusive choices, the chosen one raised. */
export function Segmented<T>({ value, options, onChange, className }: { value: T; options: Array<{ value: T; label: string }>; onChange: (value: T) => void; className?: string }) {
  return (
    <div role="radiogroup" className={clsx('flex h-9 rounded-lg border border-white/[0.07] bg-ink-950/70 p-0.5 shadow-[inset_0_1px_2px_rgba(0,0,0,0.3)]', className)}>
      {options.map((option) => {
        const active = option.value === value;
        return (
          <button
            key={String(option.label)}
            type="button"
            role="radio"
            aria-checked={active}
            onClick={() => onChange(option.value)}
            className={clsx(
              'min-w-0 flex-1 truncate rounded-md px-3 text-[13px] font-medium outline-none transition focus-visible:ring-2 focus-visible:ring-white/30',
              active ? 'bg-white/[0.1] text-white shadow-[inset_0_1px_0_rgba(255,255,255,0.06),0_1px_2px_rgba(0,0,0,0.3)]' : 'text-mist-400 hover:text-mist-100',
            )}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
