import { useEffect, useState, type ReactNode } from 'react';
import { api } from '../api';

/** Renders a launcher-stored image file, or `fallback` while missing/unreadable. */
export function LocalImage({ path, alt, className, fallback = null }: { path: string; alt: string; className?: string; fallback?: ReactNode }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    setSrc(null);
    api.readImage(path).then((data) => { if (!cancelled) setSrc(data); }).catch(() => undefined);
    return () => { cancelled = true; };
  }, [path]);
  return src ? <img src={src} alt={alt} className={className} draggable={false} /> : <>{fallback}</>;
}
