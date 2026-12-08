import { Icon } from './Icon';
import { Button, inputClass } from './ui';

interface EnvEditorProps {
  value: Record<string, string>;
  onChange: (value: Record<string, string>) => void;
  isLarp: boolean;
}

export function EnvEditor({ value, onChange, isLarp }: EnvEditorProps) {
  const entries = Object.entries(value);

  const update = (index: number, key: string, val: string) => {
    const next = entries.map(([k, v], i) => (i === index ? [key, val] : [k, v])) as Array<[string, string]>;
    onChange(Object.fromEntries(next.filter(([k]) => k.trim())));
  };
  const remove = (index: number) => onChange(Object.fromEntries(entries.filter((_, i) => i !== index)));
  const add = () => {
    const prefix = isLarp ? 'LARP' : 'VICTORY';
    let key = `${prefix}_NEW`;
    let index = 1;
    while (key in value) { index += 1; key = `${prefix}_NEW_${index}`; }
    onChange({ ...value, [key]: '' });
  };

  return (
    <div className="space-y-2">
      {entries.length === 0 && <div className="rounded-md border border-dashed border-white/[0.08] px-3 py-4 text-center text-xs text-mist-500">No environment overrides</div>}
      {entries.map(([key, val], index) => (
        <div key={`${key}-${index}`} className="grid grid-cols-[minmax(150px,0.9fr)_minmax(180px,1.1fr)_36px] gap-2">
          <input value={key} onChange={(e) => update(index, e.target.value.toUpperCase(), val)} placeholder={`${isLarp ? 'LARP' : 'VICTORY'}_EXAMPLE`} className={`${inputClass} font-mono text-xs`} />
          <input value={val} onChange={(e) => update(index, key, e.target.value)} placeholder="value" className={`${inputClass} font-mono text-xs`} />
          <button type="button" onClick={() => remove(index)} className="flex h-9 items-center justify-center rounded-md text-mist-500 transition hover:bg-red-400/10 hover:text-red-300" title="Remove override">
            <Icon name="x" width={14} height={14} />
          </button>
        </div>
      ))}
      <Button size="sm" variant="ghost" icon="plus" onClick={add}>Add variable</Button>
    </div>
  );
}
