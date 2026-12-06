import { Trash2 } from 'lucide-react';
import type { HistoryItem } from '../types';
import { HoverTip } from './HoverTip';

interface HistoryViewProps {
  history: HistoryItem[];
  darkMode: boolean;
  onDeleteEntry: (id: string) => Promise<void>;
  onClearAll: () => Promise<void>;
}

function formatBadgeDuration(item: HistoryItem): string {
  if (item.duration_seconds === 0) return 'NOW';
  if (item.duration_seconds < 60) return `${item.duration_seconds}s`;
  const mins = item.planned_minutes;
  if (mins >= 60 && mins % 60 === 0) return `${mins / 60}h`;
  return `${mins}m`;
}

function formatDurationTitle(item: HistoryItem): string {
  if (item.duration_seconds === 0) {
    return item.action === 'reboot' ? 'Restarted immediately' : 'Turned off immediately';
  }
  if (item.duration_seconds < 60) {
    return item.duration_seconds === 1 ? '1 second' : `${item.duration_seconds} seconds`;
  }
  const mins = item.planned_minutes;
  if (mins === 1) return '1 minute';
  return `${mins} minutes`;
}

function formatTotalMinutes(items: HistoryItem[]): string {
  const totalMins = items.reduce((sum, item) => sum + item.planned_minutes, 0);
  if (totalMins === 0) return '0 min';
  if (totalMins < 60) return `${totalMins} min`;
  const hrs = Math.floor(totalMins / 60);
  const rem = totalMins % 60;
  return rem === 0 ? `${hrs}h` : `${hrs}h ${rem}m`;
}

function formatDayAndTime(epochMs: number): string {
  const d = new Date(epochMs);
  const dayAndDate = d.toLocaleDateString([], {
    weekday: 'short',
    month: 'short',
    day: 'numeric',
  });
  const time = d.toLocaleTimeString([], {
    hour: '2-digit',
    minute: '2-digit',
  });
  return `${dayAndDate} · ${time}`;
}

export function HistoryView({
  history,
  darkMode,
  onDeleteEntry,
  onClearAll,
}: HistoryViewProps) {
  const cardBorder = darkMode ? 'border-zinc-800 bg-zinc-900/50' : 'border-zinc-200 bg-white';
  const mutedText = darkMode ? 'text-zinc-400' : 'text-zinc-500';
  const completedCount = history.filter((h) => h.status === 'completed').length;

  return (
    <div className="space-y-4">
      <div className="flex items-end justify-between">
        <div>
          <div className={`font-mono-tabular text-[11px] uppercase tracking-[0.08em] ${mutedText}`}>
            PAST TIMERS
          </div>
          <h1 className="text-[26px] font-bold tracking-tight leading-tight mt-0.5">History.</h1>
        </div>

        <HoverTip
          tip="Delete saved shutdown history items from this PC."
          darkMode={darkMode}
          side="bottom"
          align="right"
        >
          <button
            type="button"
            disabled={history.length === 0}
            onClick={() => void onClearAll()}
            className={`font-mono-tabular text-[11px] uppercase tracking-wider px-3 py-1.5 border cursor-pointer disabled:opacity-40 disabled:cursor-default ${
              darkMode
                ? 'border-zinc-700 text-zinc-200 hover:border-red-500 hover:text-red-400'
                : 'border-zinc-300 text-zinc-800 hover:border-red-600 hover:text-red-600'
            }`}
          >
            CLEAR ALL
          </button>
        </HoverTip>
      </div>

      <div className="grid grid-cols-3 gap-3">
        <div className={`border p-3.5 ${cardBorder}`}>
          <div className={`font-mono-tabular text-[10px] uppercase tracking-[0.08em] ${mutedText}`}>
            TIMERS LOGGED
          </div>
          <div className="text-[20px] font-bold mt-2 leading-none">{history.length}</div>
        </div>

        <div className={`border p-3.5 ${cardBorder}`}>
          <div className={`font-mono-tabular text-[10px] uppercase tracking-[0.08em] ${mutedText}`}>
            COMPLETED
          </div>
          <div className="text-[20px] font-bold mt-2 leading-none font-mono-tabular">
            {completedCount}
            <span className={`text-[12px] font-normal ml-1.5 ${mutedText}`}>
              ({formatTotalMinutes(history)})
            </span>
          </div>
        </div>

        <HoverTip
          tip="Stays saved locally after normal uninstall. Choose Delete app data during uninstall to wipe everything."
          darkMode={darkMode}
          side="bottom"
          align="right"
          block
        >
          <div className={`border p-3.5 h-full ${cardBorder}`}>
            <div className="flex items-center justify-between">
              <span
                className={`font-mono-tabular text-[10px] uppercase tracking-[0.08em] ${mutedText}`}
              >
                LOCAL SAVE
              </span>
              <span
                className={`font-mono-tabular text-[10px] uppercase px-1.5 py-0.5 border ${
                  darkMode ? 'border-zinc-700 text-zinc-300' : 'border-zinc-200 text-zinc-600'
                }`}
              >
                KEPT
              </span>
            </div>
            <div className="text-[14px] font-semibold mt-2 leading-tight">Saved on PC</div>
          </div>
        </HoverTip>
      </div>

      <div
        className={`border divide-y ${cardBorder} ${
          darkMode ? 'divide-zinc-800' : 'divide-zinc-200'
        }`}
      >
        <div
          className={`px-3.5 py-2 flex items-center justify-between font-mono-tabular text-[10px] uppercase tracking-wider ${mutedText}`}
        >
          <span>MINUTES · TIME · DAY</span>
          <span>LATEST FIRST</span>
        </div>

        {history.length === 0 ? (
          <div className="p-6 text-center">
            <div className="text-[13px] font-semibold">No shutdown history yet</div>
            <div className={`text-[12px] mt-1 ${mutedText}`}>
              Finished or stopped shutdown timers will show here with minutes, time, and day.
            </div>
          </div>
        ) : (
          history.map((item) => {
            const done = item.status === 'completed';
            const isReboot = item.action === 'reboot';
            const isFocus = item.action === 'focus';
            const badgeTestId = isReboot ? 'reboot' : isFocus ? 'focus' : 'shutdown';
            const badgeLabel = isReboot ? 'REBOOT' : isFocus ? 'FOCUS' : 'SHUTDOWN';
            const statusText = done
              ? isFocus
                ? 'Focused'
                : isReboot
                  ? 'Rebooted'
                  : 'Shut down'
              : 'Stopped';
            return (
              <div key={item.id} className="px-3.5 py-2.5 flex items-center justify-between gap-3">
                <div className="flex items-center gap-3 min-w-0">
                  <div
                    className={`w-9 h-7 shrink-0 flex items-center justify-center font-mono-tabular text-[11px] font-bold ${
                      darkMode ? 'bg-white text-zinc-950' : 'bg-black text-white'
                    }`}
                  >
                    {formatBadgeDuration(item)}
                  </div>
                  <div className="min-w-0">
                    <div className="text-[13px] font-medium truncate flex items-center gap-1.5">
                      <span>{formatDurationTitle(item)}</span>
                      {item.label && item.label !== formatDurationTitle(item) && (
                        <span className={`font-normal ${mutedText}`}>· {item.label}</span>
                      )}
                      <span
                        data-testid={`history-action-${badgeTestId}`}
                        className={`font-mono-tabular text-[9px] uppercase px-1.5 py-0.5 border shrink-0 ${
                          isReboot
                            ? darkMode
                              ? 'border-sky-800 text-sky-300 bg-sky-950/40'
                              : 'border-sky-300 text-sky-700 bg-sky-50'
                            : isFocus
                              ? darkMode
                                ? 'border-emerald-800 text-emerald-300 bg-emerald-950/40'
                                : 'border-emerald-300 text-emerald-700 bg-emerald-50'
                              : darkMode
                                ? 'border-zinc-700 text-zinc-300'
                                : 'border-zinc-300 text-zinc-600'
                        }`}
                      >
                        {badgeLabel}
                      </span>
                    </div>
                    <div className={`font-mono-tabular text-[11px] ${mutedText}`}>
                      {formatDayAndTime(item.ended_epoch_ms)}
                    </div>
                  </div>
                </div>

                <div className="flex items-center gap-2.5 shrink-0">
                  <span
                    className={`font-mono-tabular text-[11px] ${
                      done ? 'text-emerald-600' : mutedText
                    }`}
                  >
                    {statusText}
                  </span>
                  <HoverTip
                    tip="Delete this entry from saved history."
                    darkMode={darkMode}
                    side="top"
                    align="right"
                  >
                    <button
                      type="button"
                      onClick={() => void onDeleteEntry(item.id)}
                      aria-label="Delete history entry"
                      className={`p-1 cursor-pointer ${mutedText} hover:text-red-600`}
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  </HoverTip>
                </div>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

