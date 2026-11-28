import { useEffect, useState } from 'react';
import { api } from '../api';
import { clsx, gradientFor, monogram } from '../utils';

interface ArtworkProps {
  path: string | null;
  title: string;
  seed: string;
  className?: string;
  compact?: boolean;
  wide?: boolean;
}

export function Artwork({ path, title, seed, className, compact = false, wide = false }: ArtworkProps) {
  const [image, setImage] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setImage(null);
    if (path) api.readImage(path).then((data) => { if (!cancelled) setImage(data); }).catch(() => undefined);
    return () => { cancelled = true; };
  }, [path]);

  return (
    <div className={clsx('relative overflow-hidden bg-ink-800', className)}>
      {image ? (
        <img src={image} alt="" className="h-full w-full object-cover" draggable={false} />
      ) : (
        <div className="flex h-full w-full flex-col items-center justify-center" style={{ background: gradientFor(seed) }}>
          <span className={clsx('font-semibold tracking-[-0.04em]', compact ? 'text-[9px] text-white/40' : wide ? 'text-[180px] text-white/[0.04]' : 'text-4xl text-white/40')}>{monogram(title)}</span>
          {!compact && !wide && <span className="mt-3 max-w-[80%] truncate text-center text-[11px] font-medium text-white/30">{title}</span>}
        </div>
      )}
    </div>
  );
}
