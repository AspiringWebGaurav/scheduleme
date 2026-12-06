import { useState } from 'react';
import { Trash2 } from 'lucide-react';
import type { PresetItem, PresetsDraft } from '../types';
import { HoverTip } from './HoverTip';
import { NumericUnitInput } from './NumericUnitInput';

interface PresetsViewProps {
  presets: PresetItem[];
  darkMode: boolean;
  draft: PresetsDraft;
  onDraftChange: (updater: (prev: PresetsDraft) => PresetsDraft) => void;
  onAddPreset: (minutes: number, label?: string) => Promise<void>;
  onDeletePreset: (id: string) => Promise<void>;
  onArmPreset: (preset: PresetItem) => Promise<void>;
}

export function PresetsView({
  presets,
  darkMode,
  draft,
  onDraftChange,
  onAddPreset,
  onDeletePreset,
  onArmPreset,
}: PresetsViewProps) {
  const { minutes, label } = draft;
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const cardBorder = darkMode ? 'border-zinc-800 bg-zinc-900/50' : 'border-zinc-200 bg-white';
  const mutedText = darkMode ? 'text-zinc-400' : 'text-zinc-500';
  const inputBg = darkMode
    ? 'bg-zinc-950 border-zinc-700 text-zinc-100'
    : 'bg-white border-zinc-300 text-zinc-900';

  async function handleAdd(e: React.FormEvent) {
    e.preventDefault();
    setErrorMsg(null);
    const mins = Number.parseInt(minutes, 10);
    if (Number.isNaN(mins) || mins <= 0) {
      setErrorMsg('Enter at least 1 minute');
      return;
    }
    try {
      await onAddPreset(mins, label.trim() || undefined);
      onDraftChange((prev) => ({ ...prev, label: '' }));
    } catch (err) {
      setErrorMsg(typeof err === 'string' ? err : 'Could not save quick time');
    }
  }

  return (
    <div className="space-y-4">
      <div className="flex items-end justify-between">
        <div>
          <div className={`font-mono-tabular text-[11px] uppercase tracking-[0.08em] ${mutedText}`}>
            SAVED TIMERS
          </div>
          <h1 className="text-[26px] font-bold tracking-tight leading-tight mt-0.5">
            Quick Times.
          </h1>
        </div>
        <span
          className={`font-mono-tabular text-[11px] px-2.5 py-1 border ${
            darkMode ? 'border-zinc-700 text-zinc-300' : 'border-zinc-200 text-zinc-600'
          }`}
        >
          {presets.length} saved
        </span>
      </div>

      <form onSubmit={handleAdd} className={`border p-3 space-y-2 ${cardBorder}`}>
        <div className="flex items-center gap-2">
          <NumericUnitInput
            value={minutes}
            onChange={(v) => {
              onDraftChange((prev) => ({ ...prev, minutes: v }));
              setErrorMsg(null);
            }}
            unit="MIN"
            ariaLabel="Preset minutes"
            min={1}
            max={10080}
            fallback={20}
            darkMode={darkMode}
            className="w-32"
          />
          <input
            type="text"
            value={label}
            onChange={(e) => {
              const v = e.target.value;
              onDraftChange((prev) => ({ ...prev, label: v }));
            }}
            placeholder="Short name (e.g. Quick Leave)"
            className={`flex-1 border px-3 py-1.5 text-[13px] outline-none ${inputBg}`}
          />
          <HoverTip
            tip="Save this quick button for Shutdown and the tray menu."
            darkMode={darkMode}
            side="bottom"
            align="right"
          >
            <button
              type="submit"
              className={`font-mono-tabular text-[11px] uppercase tracking-wider px-4 py-2 font-semibold cursor-pointer ${
                darkMode
                  ? 'bg-white text-zinc-950 hover:bg-zinc-200'
                  : 'bg-black text-white hover:bg-zinc-800'
              }`}
            >
              SAVE TIME
            </button>
          </HoverTip>
        </div>
        {errorMsg && <div className="text-[12px] text-red-600">{errorMsg}</div>}
      </form>

      <div
        className={`border divide-y ${cardBorder} ${
          darkMode ? 'divide-zinc-800' : 'divide-zinc-200'
        }`}
      >
        <div
          className={`px-3.5 py-2 flex items-center justify-between font-mono-tabular text-[10px] uppercase tracking-wider ${mutedText}`}
        >
          <span>SAVED · {presets.length}</span>
          <span>MOST USED AT TOP</span>
        </div>

        {presets.map((p) => (
          <div key={p.id} className="px-3.5 py-2.5 flex items-center justify-between gap-3">
            <div className="flex items-center gap-3">
              <div
                className={`w-7 h-7 flex items-center justify-center font-mono-tabular text-[11px] font-bold ${
                  darkMode ? 'bg-white text-zinc-950' : 'bg-black text-white'
                }`}
              >
                {p.minutes >= 60 && p.minutes % 60 === 0 ? `${p.minutes / 60}h` : `${p.minutes}`}
              </div>
              <div>
                <div className="text-[13px] font-medium">{p.label}</div>
                <div className={`font-mono-tabular text-[11px] ${mutedText}`}>
                  {p.minutes} minutes
                </div>
              </div>
            </div>

            <div className="flex items-center gap-2.5">
              <span className="font-mono-tabular text-[12px] text-emerald-600">
                Used {p.use_count}x
              </span>
              <HoverTip
                tip={`Start ${p.label} task right away.`}
                darkMode={darkMode}
                side="top"
                align="right"
              >
                <button
                  type="button"
                  onClick={() => void onArmPreset(p)}
                  className={`font-mono-tabular text-[10px] uppercase px-2.5 py-1 border cursor-pointer ${
                    darkMode
                      ? 'border-zinc-700 hover:border-white'
                      : 'border-zinc-300 hover:border-black'
                  }`}
                >
                  START
                </button>
              </HoverTip>
              <HoverTip
                tip={`Remove "${p.label}" from quick times.`}
                darkMode={darkMode}
                side="top"
                align="right"
              >
                <button
                  type="button"
                  onClick={() => void onDeletePreset(p.id)}
                  aria-label="Delete quick time"
                  className={`p-1 cursor-pointer ${mutedText} hover:text-red-600`}
                >
                  <Trash2 className="w-3.5 h-3.5" />
                </button>
              </HoverTip>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
