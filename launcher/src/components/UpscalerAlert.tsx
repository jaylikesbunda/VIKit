import { useCallback, useEffect, useState } from 'react';
import { api, errorText } from '../api';
import type { FrameGenMode, UpscalerBackend, UpscalerStatus } from '../types';
import { clsx } from '../utils';
import { Icon } from './Icon';
import { Button } from './ui';

interface Props {
  upscaler: UpscalerBackend;
  frameGenMode: FrameGenMode;
  /** `larp` uses the driver's NGX core for DLSS, so Streamline is never needed. */
  isLarp?: boolean;
  onInstalled?: (kind: 'fsr' | 'dlss', path: string) => void;
  className?: string;
}

export function UpscalerAlert({ upscaler, frameGenMode, isLarp = false, onInstalled, className }: Props) {
  const [status, setStatus] = useState<UpscalerStatus | null>(null);
  const [busy, setBusy] = useState<'fsr' | 'dlss' | null>(null);
  const [notice, setNotice] = useState<{ error: boolean; message: string } | null>(null);

  const refresh = useCallback(async () => {
    try {
      setStatus(await api.getUpscalerStatus());
    } catch {
      /* ignore */
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh, upscaler, frameGenMode]);

  const installFsr = async () => {
    setBusy('fsr');
    setNotice(null);
    try {
      const dir = await api.installAmdFidelityFx();
      onInstalled?.('fsr', dir);
      await refresh();
      setNotice({ error: false, message: 'AMD FidelityFX SDK (FSR 3.1 / FSR 4 + FG) installed and ready.' });
    } catch (e) {
      setNotice({ error: true, message: errorText(e) });
    } finally {
      setBusy(null);
    }
  };

  const installDlss = async () => {
    setBusy('dlss');
    setNotice(null);
    try {
      const dir = await api.installNvidiaStreamline();
      onInstalled?.('dlss', dir);
      await refresh();
      setNotice({ error: false, message: 'NVIDIA Streamline (DLSS + FG) installed and ready.' });
    } catch (e) {
      setNotice({ error: true, message: errorText(e) });
    } finally {
      setBusy(null);
    }
  };

  if (!status) return null;

  // `larp` loads the driver's `_nvngx.dll` itself: an RTX card needs no
  // Streamline install for DLSS. Only its FSR path needs the FidelityFX SDK.
  const needsDlss =
    !isLarp &&
    !status.dlssReady &&
    (upscaler === 'dlss' || frameGenMode === 'dlss' || (upscaler === 'auto' && status.isNvidia));
  const needsFsr =
    !status.fsrReady &&
    (upscaler === 'fsr' ||
      frameGenMode === 'fsr' ||
      (upscaler === 'auto' &&
        (isLarp ? !status.isNvidia : !status.dlssReady)));
  const dlssNeedsNvidia = isLarp && upscaler === 'dlss' && !status.isNvidia;

  if (!needsDlss && !needsFsr && !notice && !dlssNeedsNvidia) return null;

  const headline =
    needsDlss && needsFsr
      ? 'Upscaler DLLs needed (NVIDIA DLSS / AMD FSR 3.1)'
      : needsDlss
        ? upscaler === 'auto'
          ? 'NVIDIA DLSS DLLs not installed (Auto falls back to FSR until downloaded)'
          : 'NVIDIA DLSS / Streamline DLLs are required for this setting'
        : needsFsr
          ? 'AMD FSR 3.1 / FSR 4 DLLs are not downloaded yet'
          : dlssNeedsNvidia
            ? 'NVIDIA DLSS needs an NVIDIA RTX card'
            : 'Upscaler DLLs ready';

  return (
    <div
      className={clsx(
        'rounded-lg border px-4 py-3 text-[13px]',
        needsDlss || needsFsr || dlssNeedsNvidia
          ? 'border-amber-400/25 bg-amber-500/[0.08] text-amber-100'
          : 'border-emerald-400/25 bg-emerald-500/[0.08] text-emerald-100',
        className,
      )}
    >
      <div className="flex flex-wrap items-center gap-3">
        <Icon
          name={needsDlss || needsFsr || dlssNeedsNvidia ? 'info' : 'check'}
          width={16}
          height={16}
          className={clsx('shrink-0', needsDlss || needsFsr || dlssNeedsNvidia ? 'text-amber-300' : 'text-emerald-300')}
        />
        <div className="min-w-0 flex-1">
          <div className="font-medium">{headline}</div>
          <div className="mt-0.5 text-xs text-mist-300">
            {dlssNeedsNvidia && !needsFsr
              ? 'This card is not an NVIDIA RTX model, so the launch uses AMD FSR instead. Pick FSR explicitly to hide this note.'
              : needsDlss && needsFsr
                ? 'Download verified NVIDIA Streamline (RTX) or AMD FidelityFX SDK (all DX12 GPUs) in one click.'
                : needsDlss
                  ? 'Downloads and SHA-256 verifies official NVIDIA Streamline v2.14.16 (263 MiB) directly into the launcher.'
                  : needsFsr
                    ? 'Downloads and SHA-256 verifies official AMD FidelityFX SDK v2.3.0 (121.5 MiB) directly into the launcher.'
                    : notice?.message}
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {needsDlss && (
            <Button size="sm" icon="downloads" disabled={busy !== null} onClick={installDlss}>
              {busy === 'dlss' ? 'Downloading DLSS…' : 'Download DLSS'}
            </Button>
          )}
          {needsFsr && (
            <Button size="sm" icon="downloads" disabled={busy !== null} onClick={installFsr}>
              {busy === 'fsr' ? 'Downloading FSR…' : 'Download FSR 3.1/4'}
            </Button>
          )}
        </div>
      </div>
      {notice && (needsDlss || needsFsr || dlssNeedsNvidia) && (
        <p role={notice.error ? 'alert' : 'status'} className={clsx('mt-2 text-xs', notice.error ? 'text-red-300' : 'text-emerald-300')}>
          {notice.message}
        </p>
      )}
    </div>
  );
}
