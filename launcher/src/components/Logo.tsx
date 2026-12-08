// The typographic wordmark from docs/assets/wordmark.svg. The app icon lives
// in the taskbar and installer, not in the chrome beside the wordmark.
export function Logo({ size = 22 }: { size?: number }) {
  return (
    <span
      className="inline-flex select-none items-baseline leading-none"
      style={{ fontSize: size, fontFamily: '"Segoe UI", Inter, sans-serif' }}
      aria-label="VIKit"
    >
      <span className="bg-gradient-to-r from-[#FF5F6D] via-[#E84393] to-[#7C4DFF] bg-clip-text pr-[0.08em] font-black italic tracking-[-0.04em] text-transparent">
        VI
      </span>
      <span className="font-light tracking-[0.02em] text-[#7D8590]">KIT</span>
    </span>
  );
}
