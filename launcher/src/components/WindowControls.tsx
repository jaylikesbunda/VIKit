import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';

const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export function WindowControls() {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isTauri) return;
    const win = getCurrentWindow();
    let unlisten: (() => void) | undefined;
    win.isMaximized().then(setMaximized).catch(() => undefined);
    win
      .onResized(() => {
        win.isMaximized().then(setMaximized).catch(() => undefined);
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => undefined);
    return () => unlisten?.();
  }, []);

  if (!isTauri) return null;

  const run = (action: (win: ReturnType<typeof getCurrentWindow>) => Promise<void>) => {
    action(getCurrentWindow()).catch(() => undefined);
  };

  return (
    <div className="flex h-full items-stretch" data-no-drag>
      <button
        type="button"
        aria-label="Minimise"
        title="Minimise"
        data-no-drag
        onClick={() => run((win) => win.minimize())}
        className="flex w-[46px] items-center justify-center text-mist-400 transition hover:bg-white/[0.08] hover:text-white"
      >
        <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
          <path d="M1 5h8" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" />
        </svg>
      </button>
      <button
        type="button"
        aria-label={maximized ? 'Restore' : 'Maximise'}
        title={maximized ? 'Restore' : 'Maximise'}
        data-no-drag
        onClick={() => run((win) => win.toggleMaximize())}
        className="flex w-[46px] items-center justify-center text-mist-400 transition hover:bg-white/[0.08] hover:text-white"
      >
        {maximized ? (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
            <rect x="1" y="3" width="6" height="6" rx="0.6" stroke="currentColor" strokeWidth="1" />
            <path d="M3 3V1.6c0-.3.2-.6.6-.6H9c.3 0 .6.2.6.6V7c0 .3-.2.6-.6.6H8.6" stroke="currentColor" strokeWidth="1" />
          </svg>
        ) : (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
            <rect x="1" y="1" width="8" height="8" rx="0.7" stroke="currentColor" strokeWidth="1" />
          </svg>
        )}
      </button>
      <button
        type="button"
        aria-label="Close"
        title="Close"
        data-no-drag
        onClick={() => run((win) => win.close())}
        className="flex w-[46px] items-center justify-center text-mist-400 transition hover:bg-[#e81123] hover:text-white"
      >
        <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
          <path d="M1.2 1.2l7.6 7.6M8.8 1.2L1.2 8.8" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" />
        </svg>
      </button>
    </div>
  );
}
