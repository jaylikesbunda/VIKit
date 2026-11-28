import { Icon } from '../components/Icon';
import { PageHeader } from '../components/ui';

export function Mods() {
  return (
    <div className="h-full overflow-y-auto px-8 py-7">
      <PageHeader title="Mods" subtitle="Install, enable and organise mods per game." />
      <div className="relative overflow-hidden rounded-lg border border-white/[0.06] bg-ink-900">
        <div className="grid grid-cols-4 gap-4 p-6 opacity-[0.35] [mask-image:linear-gradient(to_bottom,black,transparent)]">
          {Array.from({ length: 8 }).map((_, i) => (
            <div key={i} className="rounded-md bg-white/[0.04] p-3">
              <div className="aspect-video rounded bg-white/[0.05]" />
              <div className="mt-3 h-2.5 w-3/4 rounded bg-white/[0.07]" />
              <div className="mt-2 h-2 w-1/2 rounded bg-white/[0.05]" />
            </div>
          ))}
        </div>
        <div className="absolute inset-0 flex flex-col items-center justify-center text-center">
          <div className="mb-4 flex h-12 w-12 items-center justify-center rounded-lg bg-white/[0.06] text-mist-200"><Icon name="mods" width={22} height={22} /></div>
          <span className="rounded bg-white/[0.08] px-2 py-0.5 text-[11px] font-semibold uppercase tracking-[0.1em] text-mist-200">Coming soon</span>
          <p className="mt-3 max-w-sm text-sm text-mist-400">Mod management will arrive in a future release.</p>
        </div>
      </div>
    </div>
  );
}
