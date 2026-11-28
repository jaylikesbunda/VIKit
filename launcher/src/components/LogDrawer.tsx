import { useEffect, useRef, useState } from 'react';
import type { JobSnapshot } from '../types';
import { clsx } from '../utils';
import { Icon } from './Icon';
import { StatusDot } from './ui';

export function LogDrawer({ job, lines, defaultOpen = false }: { job?: JobSnapshot; lines: string[]; defaultOpen?: boolean }) {
  const [open, setOpen] = useState(defaultOpen);
  const endRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) endRef.current?.scrollIntoView({ block: 'end' });
  }, [lines.length, open]);

  if (!job) return null;
  const allLines = lines.length > 0 ? lines : job.logTail;
  return (
    <div className="overflow-hidden rounded-md border border-white/[0.06] bg-ink-950/50">
      <button type="button" onClick={() => setOpen(!open)} className="flex h-9 w-full items-center gap-2.5 px-3 text-left text-xs text-mist-300 transition hover:bg-white/[0.03]">
        <StatusDot tone={job.status === 'running' ? 'busy' : job.status === 'failed' ? 'error' : job.status === 'completed' ? 'ready' : 'idle'} />
        <Icon name="terminal" width={14} height={14} className="text-mist-500" />
        Output
        <span className="text-mist-500">{allLines.length ? `${allLines.length} lines` : 'waiting'}</span>
        <Icon name="chevronDown" width={14} height={14} className={clsx('ml-auto text-mist-500 transition-transform', open && 'rotate-180')} />
      </button>
      {open && (
        <div className="max-h-64 overflow-y-auto border-t border-white/[0.05] px-3 py-2.5 font-mono text-[11px] leading-[18px] text-mist-400">
          {allLines.length === 0 ? <div className="text-mist-500">No output yet.</div> : allLines.map((line, index) => <div key={`${index}-${line.slice(0, 24)}`} className="whitespace-pre-wrap break-words">{line}</div>)}
          <div ref={endRef} />
        </div>
      )}
    </div>
  );
}
