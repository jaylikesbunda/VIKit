import { clsx } from '../utils';

export function ProgressBar({ percent, indeterminate = false, className }: { percent: number | null; indeterminate?: boolean; className?: string }) {
  return (
    <div className={clsx('h-1 overflow-hidden rounded-full bg-white/[0.08]', className)}>
      {percent == null || indeterminate ? (
        <div className="h-full w-1/3 animate-[indeterminate_1.4s_ease-in-out_infinite] rounded-full bg-mist-200" />
      ) : (
        <div className="h-full rounded-full bg-mist-100 transition-[width] duration-500" style={{ width: `${Math.min(100, Math.max(0, percent))}%` }} />
      )}
    </div>
  );
}
