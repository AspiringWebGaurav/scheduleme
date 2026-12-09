import { Globe } from 'lucide-react';
import type { RemoteCommandRecord } from '../types';
import { HoverTip } from './HoverTip';

interface RemoteTaskViewProps {
  remoteHistory: RemoteCommandRecord[];
  deviceName: string;
  darkMode: boolean;
  onClearAll: () => Promise<void>;
}

function formatDelayBadge(item: RemoteCommandRecord): string {
  if (item.action === 'cancel') return 'STOP';
  if (item.delay_minutes === 0) return 'NOW';
  if (item.delay_minutes >= 60 && item.delay_minutes % 60 === 0) {
    return `${item.delay_minutes / 60}h`;
  }
  return `${item.delay_minutes}m`;
}

function formatCommandTitle(item: RemoteCommandRecord): string {
  if (item.action === 'cancel') return 'Cancel Active Timer';
  const verb = item.action === 'reboot' ? 'Remote Reboot' : 'Remote Shutdown';
  if (item.delay_minutes === 0) return `${verb} · Now`;
  if (item.delay_minutes === 1) return `${verb} · 1 minute`;
  return `${verb} · ${item.delay_minutes} minutes`;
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

function statusPillClass(status: string, darkMode: boolean): string {
  switch (status) {
    case 'completed':
      return darkMode
        ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-400'
        : 'border-emerald-600/30 bg-emerald-50 text-emerald-700';
    case 'armed':
      return darkMode
        ? 'border-amber-500/40 bg-amber-500/10 text-amber-400'
        : 'border-amber-600/30 bg-amber-50 text-amber-700';
    case 'expired':
      return darkMode
        ? 'border-zinc-700 bg-zinc-800 text-zinc-400'
        : 'border-zinc-300 bg-zinc-100 text-zinc-500';
    default:
      return darkMode
        ? 'border-red-500/40 bg-red-500/10 text-red-400'
        : 'border-red-600/30 bg-red-50 text-red-700';
  }
}

export function RemoteTaskView({
  remoteHistory,
  deviceName,
  darkMode,
  onClearAll,
}: RemoteTaskViewProps) {
  const cardBorder = darkMode ? 'border-zinc-800 bg-zinc-900/50' : 'border-zinc-200 bg-white';
  const mutedText = darkMode ? 'text-zinc-400' : 'text-zinc-500';
  const executedOrArmedCount = remoteHistory.filter(
    (item) => item.status === 'completed' || item.status === 'armed'
  ).length;

  return (
    <div className="space-y-4">
      <div className="flex items-end justify-between">
        <div>
          <div className={`font-mono-tabular text-[11px] uppercase tracking-[0.08em] ${mutedText}`}>
            INCOMING FROM GPOPS
          </div>
          <h1 className="text-[26px] font-bold tracking-tight leading-tight mt-0.5">
            Remote Task.
          </h1>
        </div>

        {import.meta.env.DEV && (
          <HoverTip
            tip="Clear incoming remote task history from this PC (dev only)."
            darkMode={darkMode}
            side="bottom"
            align="right"
          >
            <button
              type="button"
              disabled={remoteHistory.length === 0}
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
        )}
      </div>

      <div className="grid grid-cols-3 gap-3">
        <div className={`border p-3.5 ${cardBorder}`}>
          <div className={`font-mono-tabular text-[10px] uppercase tracking-[0.08em] ${mutedText}`}>
            RECEIVED
          </div>
          <div className="text-[20px] font-bold mt-2 leading-none">{remoteHistory.length}</div>
        </div>

        <div className={`border p-3.5 ${cardBorder}`}>
          <div className={`font-mono-tabular text-[10px] uppercase tracking-[0.08em] ${mutedText}`}>
            EXECUTED / ARMED
          </div>
          <div className="text-[20px] font-bold mt-2 leading-none font-mono-tabular">
            {executedOrArmedCount}
          </div>
        </div>

        <div className={`border p-3.5 ${cardBorder}`}>
          <div className={`font-mono-tabular text-[10px] uppercase tracking-[0.08em] ${mutedText}`}>
            THIS DEVICE
          </div>
          <div className="text-[14px] font-bold mt-2 leading-tight truncate" title={deviceName}>
            {deviceName}
          </div>
          <div className={`text-[11px] mt-0.5 ${mutedText}`}>Read-only log</div>
        </div>
      </div>

      <div className={`border ${cardBorder}`}>
        {remoteHistory.length === 0 ? (
          <div className="px-4 py-10 text-center space-y-1.5">
            <Globe className={`w-5 h-5 mx-auto ${mutedText}`} />
            <div className="text-[13px] font-semibold">No remote tasks received yet</div>
            <div className={`text-[12px] ${mutedText}`}>
              Commands triggered from gpops/sc appear here automatically.
            </div>
          </div>
        ) : (
          <div className={`divide-y ${darkMode ? 'divide-zinc-800' : 'divide-zinc-200'}`}>
            {remoteHistory.map((item) => (
              <div
                key={item.id}
                className="flex items-center justify-between gap-3 px-4 py-3"
              >
                <div className="flex items-center gap-3 min-w-0">
                  <span
                    className={`font-mono-tabular text-[11px] font-bold px-2 py-0.5 border shrink-0 ${
                      darkMode
                        ? 'border-zinc-700 bg-zinc-800/70 text-zinc-200'
                        : 'border-zinc-300 bg-zinc-50 text-zinc-800'
                    }`}
                  >
                    {formatDelayBadge(item)}
                  </span>

                  <div className="min-w-0">
                    <div className="text-[13px] font-semibold truncate">
                      {formatCommandTitle(item)}
                    </div>
                    <div className={`text-[11px] truncate ${mutedText}`}>
                      {formatDayAndTime(item.received_epoch_ms)} · {item.message}
                    </div>
                  </div>
                </div>

                <span
                  className={`font-mono-tabular text-[10px] font-semibold uppercase tracking-wider px-2 py-0.5 border shrink-0 ${statusPillClass(
                    item.status,
                    darkMode
                  )}`}
                >
                  {item.status}
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
