import { useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from 'react';
import { clsx } from '../utils';
import { Icon, type IconName } from './Icon';

export const inputClass = 'h-9 w-full rounded-lg border border-white/[0.07] bg-ink-950/70 px-3 text-sm text-mist-100 shadow-[inset_0_1px_2px_rgba(0,0,0,0.3)] outline-none transition placeholder:text-mist-500 hover:border-white/[0.12] focus:border-white/25 disabled:cursor-not-allowed disabled:opacity-50';
export const selectClass = clsx(inputClass, 'bg-ink-850');
export const labelClass = 'mb-1.5 block text-xs font-medium text-mist-400';

type Variant = 'primary' | 'secondary' | 'ghost' | 'danger';

export function Button({ variant = 'secondary', icon, size = 'md', className, children, ...rest }: { variant?: Variant; icon?: IconName; size?: 'sm' | 'md' | 'lg' } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return (
    <button
      type="button"
      {...rest}
      className={clsx(
        'inline-flex shrink-0 items-center justify-center gap-2 rounded-lg font-medium outline-none transition focus-visible:ring-2 focus-visible:ring-white/30 disabled:cursor-not-allowed disabled:opacity-45',
        size === 'sm' && 'h-8 px-3 text-xs',
        size === 'md' && 'h-9 px-3.5 text-sm',
        size === 'lg' && 'h-11 px-6 text-[15px]',
        variant === 'primary' && 'bg-mist-50 text-ink-950 shadow-[0_1px_2px_rgba(0,0,0,0.4)] hover:bg-white',
        variant === 'secondary' && 'bg-white/[0.07] text-mist-100 shadow-[inset_0_1px_0_rgba(255,255,255,0.05),0_1px_2px_rgba(0,0,0,0.25)] hover:bg-white/[0.11]',
        variant === 'ghost' && 'text-mist-300 hover:bg-white/[0.06] hover:text-mist-100',
        variant === 'danger' && 'text-red-300/90 hover:bg-red-400/10',
        className,
      )}
    >
      {icon && <Icon name={icon} width={size === 'sm' ? 14 : 16} height={size === 'sm' ? 14 : 16} />}
      {children}
    </button>
  );
}

export function IconButton({ icon, label, className, size = 'md', ...rest }: { icon: IconName; label: string; size?: 'md' | 'lg' } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      {...rest}
      className={clsx(
        'inline-flex shrink-0 items-center justify-center rounded-lg bg-white/[0.07] text-mist-200 shadow-[inset_0_1px_0_rgba(255,255,255,0.05),0_1px_2px_rgba(0,0,0,0.25)] outline-none disabled:cursor-not-allowed disabled:opacity-45 transition hover:bg-white/[0.12] hover:text-white focus-visible:ring-2 focus-visible:ring-white/30',
        size === 'lg' ? 'h-11 w-11' : 'h-9 w-9',
        className,
      )}
    >
      <Icon name={icon} width={size === 'lg' ? 19 : 16} height={size === 'lg' ? 19 : 16} />
    </button>
  );
}

export function Panel({ title, action, children, className, bodyClass }: { title?: ReactNode; action?: ReactNode; children: ReactNode; className?: string; bodyClass?: string }) {
  return (
    <section className={clsx('rounded-xl border border-white/[0.06] bg-ink-900 shadow-card', className)}>
      {title && (
        <header className="flex h-11 items-center justify-between gap-3 border-b border-white/[0.05] px-4">
          <h2 className="text-[13px] font-semibold text-mist-100">{title}</h2>
          {action}
        </header>
      )}
      <div className={clsx('p-4', bodyClass)}>{children}</div>
    </section>
  );
}

export function PageHeader({ title, subtitle, children }: { title: string; subtitle?: string; children?: ReactNode }) {
  return (
    <div className="mb-6 flex flex-wrap items-end justify-between gap-4">
      <div>
        <h1 className="text-[26px] font-semibold tracking-[-0.02em] text-mist-50">{title}</h1>
        {subtitle && <p className="mt-1 text-sm text-mist-400">{subtitle}</p>}
      </div>
      {children && <div className="flex items-center gap-2">{children}</div>}
    </div>
  );
}

export function StatusDot({ tone }: { tone: 'ready' | 'busy' | 'idle' | 'error' }) {
  return (
    <span
      className={clsx(
        'inline-block h-1.5 w-1.5 shrink-0 rounded-full',
        tone === 'ready' && 'bg-emerald-400/90',
        tone === 'busy' && 'animate-pulse bg-mist-100',
        tone === 'idle' && 'bg-mist-600',
        tone === 'error' && 'bg-red-400',
      )}
    />
  );
}

export function Menu({ items, trigger }: { trigger: (toggle: () => void) => ReactNode; items: Array<{ label: string; icon?: IconName; onClick: () => void; danger?: boolean } | 'divider'> }) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return undefined;
    const close = (event: MouseEvent) => { if (!ref.current?.contains(event.target as Node)) setOpen(false); };
    const esc = (event: KeyboardEvent) => { if (event.key === 'Escape') setOpen(false); };
    window.addEventListener('mousedown', close);
    window.addEventListener('keydown', esc);
    return () => { window.removeEventListener('mousedown', close); window.removeEventListener('keydown', esc); };
  }, [open]);
  return (
    <div ref={ref} className="relative">
      {trigger(() => setOpen((v) => !v))}
      {open && (
        <div className="animate-fade-in absolute right-0 top-full z-40 mt-1.5 w-56 rounded-xl border border-white/[0.08] bg-ink-800 p-1 shadow-soft">
          {items.map((item, index) => item === 'divider' ? (
            <div key={`d${index}`} className="my-1 h-px bg-white/[0.06]" />
          ) : (
            <button
              key={item.label}
              type="button"
              onClick={() => { setOpen(false); item.onClick(); }}
              className={clsx('flex h-8 w-full items-center gap-2.5 rounded-lg px-2.5 text-left text-[13px] transition', item.danger ? 'text-red-300 hover:bg-red-400/10' : 'text-mist-200 hover:bg-white/[0.07] hover:text-white')}
            >
              {item.icon && <Icon name={item.icon} width={15} height={15} className="opacity-80" />}
              {item.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export function Toggle({ checked, onChange, label, description }: { checked: boolean; onChange: (value: boolean) => void; label: string; description?: string }) {
  return (
    <label className="flex cursor-pointer items-center justify-between gap-6">
      <span>
        <span className="block text-sm text-mist-100">{label}</span>
        {description && <span className="mt-0.5 block text-xs text-mist-500">{description}</span>}
      </span>
      <button
        type="button"
        role="switch"
        aria-checked={checked}
        onClick={() => onChange(!checked)}
        className={clsx('relative h-5 w-9 shrink-0 rounded-full transition', checked ? 'bg-mist-100' : 'bg-white/[0.12]')}
      >
        <span className={clsx('absolute top-0.5 h-4 w-4 rounded-full shadow-[0_1px_2px_rgba(0,0,0,0.4)] transition-all', checked ? 'left-[18px] bg-ink-950' : 'left-0.5 bg-mist-300')} />
      </button>
    </label>
  );
}
