import { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  BatteryCharging,
  Check,
  ChevronUp,
  Clock,
  Plus,
  Power,
  RefreshCw,
  RotateCcw,
  RotateCw,
  Tv,
  Zap,
} from 'lucide-react';
import { formatClockTarget, formatCountdown } from '../api';
import type {
  FocusConfig,
  FocusEndAction,
  FocusProfile,
  PowerAction,
  PresetItem,
  RunningAppInfo,
  SchedulerSnapshot,
  ShutdownDraft,
  ShutdownInputMode,
} from '../types';
import { HoverTip } from './HoverTip';
import { NumericUnitInput } from './NumericUnitInput';
import { Spinner } from './Spinner';

interface ShutdownViewProps {
  snapshot: SchedulerSnapshot;
  remainingMs: number;
  presets: PresetItem[];
  darkMode: boolean;
  selectedAction: PowerAction;
  onSelectAction: (action: PowerAction) => void;
  focusConfig: FocusConfig;
  runningApps: RunningAppInfo[];
  appsRefreshing?: boolean;
  focusTabLoading?: boolean;
  onRefreshRunningApps: () => void;
  onUpdateFocusConfig: (next: FocusConfig) => void;
  draft: ShutdownDraft;
  onDraftChange: (updater: (prev: ShutdownDraft) => ShutdownDraft) => void;
  onArmDuration: (seconds: number, label?: string, presetId?: string) => Promise<void>;
  onArmClock: (hour: number, minute: number) => Promise<void>;
  onArmExact: (epochMs: number, label?: string) => Promise<void>;
  onCancel: () => Promise<void>;
  onShutdownNow: () => Promise<void>;
}

function normalizeExeInput(raw: string): string {
  const clean = raw
    .trim()
    .replace(/^"+|"+$/g, '')
    .split(/[\\/]/)
    .pop()
    ?.trim()
    .toLowerCase();
  if (!clean) return '';
  return clean.endsWith('.exe') ? clean : `${clean}.exe`;
}

function friendlyExeLabel(exe: string): string {
  const stem = exe.replace(/\.exe$/i, '');
  const map: Record<string, string> = {
    brave: 'Brave',
    chrome: 'Chrome',
    msedge: 'Edge',
    firefox: 'Firefox',
    code: 'VS Code',
    vlc: 'VLC',
    spotify: 'Spotify',
    discord: 'Discord',
    whatsapp: 'WhatsApp',
    telegram: 'Telegram',
    slack: 'Slack',
    notion: 'Notion',
    obsidian: 'Obsidian',
    zoom: 'Zoom',
  };
  return map[stem.toLowerCase()] || (stem ? stem.charAt(0).toUpperCase() + stem.slice(1) : exe);
}

export function defaultClockValue(): string {
  const d = new Date(Date.now() + 15 * 60 * 1000);
  const hh = String(d.getHours()).padStart(2, '0');
  const mm = String(d.getMinutes()).padStart(2, '0');
  return `${hh}:${mm}`;
}

export function defaultDateTimeValue(): string {
  const d = new Date(Date.now() + 30 * 60 * 1000);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function ShutdownView({
  snapshot,
  remainingMs,
  presets,
  darkMode,
  selectedAction,
  onSelectAction,
  focusConfig,
  runningApps,
  appsRefreshing = false,
  focusTabLoading = false,
  onRefreshRunningApps,
  onUpdateFocusConfig,
  draft,
  onDraftChange,
  onArmDuration,
  onArmClock,
  onArmExact,
  onCancel,
  onShutdownNow,
}: ShutdownViewProps) {
  const { mode, hours, minutes, seconds, clockTime, dateTime } = draft;
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [customAppInput, setCustomAppInput] = useState('');
  const [pickerOpen, setPickerOpen] = useState(false);
  const [justScanned, setJustScanned] = useState(false);
  const wasRefreshingRef = useRef(false);
  const pickerRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (wasRefreshingRef.current && !appsRefreshing) {
      setJustScanned(true);
      const id = window.setTimeout(() => setJustScanned(false), 1600);
      wasRefreshingRef.current = false;
      return () => window.clearTimeout(id);
    }
    wasRefreshingRef.current = appsRefreshing;
    return undefined;
  }, [appsRefreshing]);

  useEffect(() => {
    if (!pickerOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (pickerRef.current && !pickerRef.current.contains(e.target as Node)) {
        setPickerOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setPickerOpen(false);
    };
    document.addEventListener('mousedown', onDocDown);
    window.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDocDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [pickerOpen]);

  const armedAction: PowerAction =
    snapshot.action === 'reboot'
      ? 'reboot'
      : snapshot.action === 'focus'
        ? 'focus'
        : 'shutdown';
  const effectiveCardAction: PowerAction = snapshot.armed ? armedAction : selectedAction;
  const isSelectedReboot = selectedAction === 'reboot';
  const isSelectedFocus = selectedAction === 'focus';
  const isCardReboot = effectiveCardAction === 'reboot';
  const isCardFocus = effectiveCardAction === 'focus';
  const isArmedReboot = armedAction === 'reboot';
  const isArmedFocus = armedAction === 'focus';

  function toggleAllowedApp(exeRaw: string) {
    const exe = normalizeExeInput(exeRaw);
    if (!exe) return;
    const exists = focusConfig.allowed_apps.includes(exe);
    const nextApps = exists
      ? focusConfig.allowed_apps.filter((a) => a !== exe)
      : [...focusConfig.allowed_apps, exe];
    onUpdateFocusConfig({ ...focusConfig, allowed_apps: nextApps });
  }

  function handleAddCustomApp() {
    const exe = normalizeExeInput(customAppInput);
    if (!exe) return;
    if (!focusConfig.allowed_apps.includes(exe)) {
      onUpdateFocusConfig({
        ...focusConfig,
        allowed_apps: [...focusConfig.allowed_apps, exe],
      });
    }
    setCustomAppInput('');
    setPickerOpen(false);
  }

  function handleManualRefreshApps() {
    onRefreshRunningApps();
  }

  const allSystemApps: RunningAppInfo[] = (() => {
    const map = new Map<string, RunningAppInfo>();
    for (const app of runningApps) {
      const exe = normalizeExeInput(app.exe_name);
      if (exe && !map.has(exe)) {
        map.set(exe, {
          ...app,
          exe_name: exe,
          is_running: app.is_running ?? app.pid_count > 0,
        });
      }
    }
    for (const exeRaw of focusConfig.allowed_apps) {
      const exe = normalizeExeInput(exeRaw);
      if (exe && !map.has(exe)) {
        map.set(exe, {
          exe_name: exe,
          display_name: friendlyExeLabel(exe),
          pid_count: 0,
          is_running: false,
        });
      }
    }
    return Array.from(map.values()).sort((a, b) => {
      const aSel = focusConfig.allowed_apps.includes(a.exe_name) ? 1 : 0;
      const bSel = focusConfig.allowed_apps.includes(b.exe_name) ? 1 : 0;
      if (aSel !== bSel) return bSel - aSel;
      const aRun = a.is_running ? 1 : 0;
      const bRun = b.is_running ? 1 : 0;
      if (aRun !== bRun) return bRun - aRun;
      return a.display_name.localeCompare(b.display_name);
    });
  })();

  const runningCount = allSystemApps.filter((a) => a.is_running).length;
  const quickChipApps = allSystemApps.slice(0, 4);
  const queryNorm = customAppInput.trim().toLowerCase();
  const filteredPickerApps = allSystemApps.filter(
    (a) =>
      !queryNorm ||
      a.display_name.toLowerCase().includes(queryNorm) ||
      a.exe_name.toLowerCase().includes(queryNorm)
  );

  const cardBorder = darkMode ? 'border-zinc-800 bg-zinc-900/50' : 'border-zinc-200 bg-white';
  const mutedText = darkMode ? 'text-zinc-400' : 'text-zinc-500';
  const inputBg = darkMode
    ? 'bg-zinc-950 border-zinc-700 text-zinc-100'
    : 'bg-white border-zinc-300 text-zinc-900';

  const progressPct =
    snapshot.armed && snapshot.total_ms && snapshot.total_ms > 0
      ? Math.min(100, Math.max(0, ((snapshot.total_ms - remainingMs) / snapshot.total_ms) * 100))
      : 0;

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault();
    setErrorMsg(null);
    setBusy(true);
    try {
      if (mode === 'countdown') {
        const h = Math.max(0, Number.parseInt(hours || '0', 10) || 0);
        const m = Math.max(0, Number.parseInt(minutes || '0', 10) || 0);
        const s = Math.max(0, Number.parseInt(seconds || '0', 10) || 0);
        const totalSecs = h * 3600 + m * 60 + s;
        if (totalSecs <= 0) {
          setErrorMsg('Pick a future time');
          return;
        }
        const parts: string[] = [];
        if (h > 0) parts.push(`${h}h`);
        if (m > 0) parts.push(`${m}m`);
        if (s > 0) parts.push(`${s}s`);
        await onArmDuration(totalSecs, parts.join(' ') || `${totalSecs}s`);
      } else if (mode === 'clock') {
        if (!clockTime || !clockTime.includes(':')) {
          setErrorMsg('Pick a future time');
          return;
        }
        const [hhStr, mmStr] = clockTime.split(':');
        const hh = Number.parseInt(hhStr, 10);
        const mm = Number.parseInt(mmStr, 10);
        if (Number.isNaN(hh) || Number.isNaN(mm)) {
          setErrorMsg('Pick a future time');
          return;
        }
        await onArmClock(hh, mm);
      } else {
        const parsedMs = new Date(dateTime).getTime();
        if (Number.isNaN(parsedMs) || parsedMs <= Date.now()) {
          setErrorMsg('Pick a future time');
          return;
        }
        await onArmExact(parsedMs, `At ${new Date(parsedMs).toLocaleString()}`);
      }
    } catch (err) {
      setErrorMsg(typeof err === 'string' ? err : 'Pick a future time');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div
      className={
        isSelectedFocus
          ? snapshot.armed
            ? 'min-h-full flex flex-col gap-1.5'
            : 'min-h-full flex flex-col gap-2.5'
          : 'space-y-2.5'
      }
    >
      <div className="flex items-end justify-between gap-3">
        <div>
          <div className={`font-mono-tabular text-[11px] uppercase tracking-[0.08em] ${mutedText}`}>
            {isSelectedFocus ? 'FOCUS MODE' : isSelectedReboot ? 'REBOOT TASK' : 'SHUTDOWN TASK'}
          </div>
          <h1 className="text-[24px] font-bold tracking-tight leading-tight mt-0.5">
            {isSelectedFocus ? 'Focus.' : isSelectedReboot ? 'Reboot.' : 'Shutdown.'}
          </h1>
        </div>

        <div
          role="group"
          aria-label="Power action"
          data-testid="power-action-toggle"
          className={`inline-flex border shrink-0 ${darkMode ? 'border-zinc-700' : 'border-zinc-300'}`}
        >
          {(['shutdown', 'reboot', 'focus'] as PowerAction[]).map((act) => {
            const active = selectedAction === act;
            const label = act === 'focus' ? 'FOCUS' : act === 'reboot' ? 'REBOOT' : 'SHUTDOWN';
            const tip =
              act === 'focus'
                ? 'Run only the apps you pick, mute other apps, silence notifications, and save battery.'
                : act === 'reboot'
                  ? 'Schedule a Windows restart instead of turning off.'
                  : 'Schedule a full Windows shutdown.';
            return (
              <HoverTip key={act} tip={tip} darkMode={darkMode} side="bottom" align="right">
                <button
                  type="button"
                  data-testid={`power-action-${act}`}
                  aria-pressed={active}
                  onClick={() => {
                    setErrorMsg(null);
                    onSelectAction(act);
                  }}
                  className={`font-mono-tabular text-[10px] tracking-wider uppercase px-2.5 py-1.5 inline-flex items-center gap-1.5 cursor-pointer transition-colors ${
                    active
                      ? darkMode
                        ? 'bg-white text-zinc-950 font-semibold'
                        : 'bg-black text-white font-semibold'
                      : darkMode
                        ? 'text-zinc-400 hover:text-zinc-100'
                        : 'text-zinc-600 hover:text-zinc-950'
                  }`}
                >
                  {act === 'focus' ? (
                    <Zap className="w-3 h-3" strokeWidth={2.2} />
                  ) : act === 'reboot' ? (
                    <RotateCw className="w-3 h-3" strokeWidth={2.2} />
                  ) : (
                    <Power className="w-3 h-3" strokeWidth={2.2} />
                  )}
                  <span>{label}</span>
                </button>
              </HoverTip>
            );
          })}
        </div>
      </div>

      {isSelectedFocus && focusTabLoading ? (
        <div
          data-testid="focus-tab-loader"
          className={`flex-1 border px-6 flex flex-col items-center justify-center gap-2.5 ${cardBorder}`}
        >
          <Spinner size={22} />
          <div className="font-mono-tabular text-[12px] font-semibold tracking-tight">
            Loading Focus mode...
          </div>
          <div className={`font-mono-tabular text-[10px] ${mutedText}`}>
            Scanning open &amp; installed Windows apps
          </div>
        </div>
      ) : (
        <>
          {/* 3-Card KPI Grid */}
      <div data-testid="kpi-grid" className="grid grid-cols-3 gap-2.5 items-stretch">
        <HoverTip
          tip="Shows if a shutdown, reboot, or focus session is waiting or ready."
          darkMode={darkMode}
          side="bottom"
          align="left"
          block
          className="h-full"
        >
          <div
            data-testid="kpi-card-status"
            className={`w-full h-full border px-3 py-2.5 flex flex-col justify-between ${cardBorder}`}
          >
            <div className="h-[18px] flex items-center justify-between gap-1.5">
              <span className={`font-mono-tabular text-[10px] leading-none uppercase tracking-wider ${mutedText}`}>
                STATUS
              </span>
              <span
                className={`font-mono-tabular text-[9px] leading-none px-1.5 py-0.5 border uppercase shrink-0 ${
                  snapshot.armed
                    ? snapshot.in_warning
                      ? 'border-red-300 text-red-600 bg-red-50'
                      : isCardFocus
                        ? 'border-emerald-300 text-emerald-700 bg-emerald-50'
                        : 'border-amber-300 text-amber-700 bg-amber-50'
                    : darkMode
                      ? 'border-zinc-700 text-zinc-400'
                      : 'border-zinc-200 text-zinc-500'
                }`}
              >
                {snapshot.armed
                  ? snapshot.in_warning
                    ? 'SOON'
                    : isCardFocus
                      ? 'FOCUSING'
                      : 'ACTIVE'
                  : 'NO TIMER'}
              </span>
            </div>
            <div className="mt-1.5 text-[17px] leading-none font-bold font-mono-tabular whitespace-nowrap">
              {snapshot.armed ? (isCardFocus ? 'Focused' : 'Waiting') : 'Ready'}
            </div>
          </div>
        </HoverTip>

        <HoverTip
          tip={
            isCardFocus
              ? 'Time remaining until Focus ends and Windows restores normal mode.'
              : isCardReboot
                ? 'Time remaining until Windows reboots.'
                : 'Time remaining until Windows shuts down.'
          }
          darkMode={darkMode}
          side="bottom"
          align="center"
          block
          className="h-full"
        >
          <div
            data-testid="kpi-card-left"
            className={`w-full h-full border px-3 py-2.5 flex flex-col justify-between ${cardBorder}`}
          >
            <div className="h-[18px] flex items-center justify-between">
              <span className={`font-mono-tabular text-[10px] leading-none uppercase tracking-wider ${mutedText}`}>
                TIME LEFT
              </span>
            </div>
            <div className="mt-1.5 text-[17px] leading-none font-bold font-mono-tabular whitespace-nowrap">
              {snapshot.armed ? formatCountdown(remainingMs) : '—'}
            </div>
          </div>
        </HoverTip>

        <HoverTip
          tip={
            isCardFocus
              ? 'Exact clock time when Focus ends.'
              : isCardReboot
                ? 'Exact clock time when your PC will reboot.'
                : 'Exact clock time when your PC will turn off.'
          }
          darkMode={darkMode}
          side="bottom"
          align="right"
          block
          className="h-full"
        >
          <div
            data-testid="kpi-card-at"
            className={`w-full h-full border px-3 py-2.5 flex flex-col justify-between ${cardBorder}`}
          >
            <div className="h-[18px] flex items-center justify-between">
              <span
                data-testid="kpi-label-at"
                className={`font-mono-tabular text-[10px] leading-none uppercase tracking-wider ${mutedText}`}
              >
                {isCardFocus ? 'ENDS AT' : isCardReboot ? 'REBOOTS AT' : 'TURNS OFF AT'}
              </span>
            </div>
            <div
              data-testid="kpi-value-at"
              className="mt-1.5 text-[17px] leading-none font-bold font-mono-tabular text-violet-600 whitespace-nowrap"
            >
              {snapshot.armed && snapshot.target_epoch_ms
                ? formatClockTarget(snapshot.target_epoch_ms)
                : '—'}
            </div>
          </div>
        </HoverTip>
      </div>

      {/* Active Shutdown / Reboot / Focus Banner */}
      {snapshot.armed && (
        <div
          data-testid="active-timer-banner"
          className={`border px-3 ${
            isSelectedFocus ? 'py-1.5 space-y-1' : 'py-2 space-y-1.5'
          } ${
            snapshot.in_warning
              ? darkMode
                ? 'border-red-900/70 bg-red-950/30'
                : 'border-red-200 bg-red-50'
              : isArmedFocus
                ? darkMode
                  ? 'border-emerald-800/60 bg-emerald-950/20'
                  : 'border-emerald-200 bg-emerald-50'
                : darkMode
                  ? 'border-amber-800/60 bg-amber-950/20'
                  : 'border-amber-200 bg-amber-50'
          }`}
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2 text-[12px] min-w-0">
              {snapshot.in_warning ? (
                <AlertTriangle className="w-4 h-4 text-red-600 shrink-0" />
              ) : isArmedFocus ? (
                <Zap className="w-4 h-4 text-emerald-600 shrink-0" />
              ) : (
                <Clock className="w-4 h-4 text-amber-600 shrink-0" />
              )}
              <div className="min-w-0">
                <div className="font-semibold truncate">
                  {snapshot.in_warning
                    ? `${isArmedFocus ? 'Focus ends' : isArmedReboot ? 'Rebooting' : 'Turning off'} in ${Math.max(0, Math.ceil(remainingMs / 1000))} seconds`
                    : isArmedFocus
                      ? `Focus active (${snapshot.focus?.profile === 'battery' ? 'Max Battery' : 'Watch'} · ${(snapshot.focus?.allowed_apps ?? []).map(friendlyExeLabel).join(', ') || 'All muted'})`
                      : `${isArmedReboot ? 'Reboot' : 'Shutdown'} set (${snapshot.label || 'Scheduled'})`}
                </div>
                <div className={`text-[11px] font-mono-tabular truncate ${mutedText}`}>
                  {isArmedFocus && snapshot.focus_stats
                    ? `${snapshot.focus_stats.notifications_silenced ? 'Popups off · ' : ''}${snapshot.focus_stats.muted_audio_count} muted · ${snapshot.focus_stats.throttled_process_count} saved`
                    : 'PC stays awake until timer finishes. Stop anytime.'}
                </div>
              </div>
            </div>

            <div className="flex items-center gap-2 shrink-0">
              <HoverTip
                tip={
                  isArmedFocus
                    ? 'End Focus now and restore all apps, audio, and notifications.'
                    : 'Cancel the active timer and clear it immediately.'
                }
                darkMode={darkMode}
                side="bottom"
                align="right"
              >
                <button
                  type="button"
                  data-testid="stop-timer-btn"
                  onClick={() => void onCancel()}
                  className={`font-mono-tabular text-[11px] uppercase px-3 py-1.5 font-semibold cursor-pointer ${
                    darkMode
                      ? 'bg-white text-zinc-950 hover:bg-zinc-200'
                      : 'bg-black text-white hover:bg-zinc-800'
                  }`}
                >
                  {isArmedFocus ? 'STOP FOCUS' : 'STOP TIMER'}
                </button>
              </HoverTip>

              {snapshot.in_warning && (!isArmedFocus || snapshot.focus?.end_action !== 'restore_only') && (
                <HoverTip
                  tip={
                    isArmedReboot
                      ? 'Reboot immediately without waiting.'
                      : 'Shut down immediately without waiting.'
                  }
                  darkMode={darkMode}
                  side="bottom"
                  align="right"
                >
                  <button
                    type="button"
                    onClick={() => void onShutdownNow()}
                    className="font-mono-tabular text-[11px] uppercase px-2.5 py-1.5 border border-red-600 text-red-600 hover:bg-red-600 hover:text-white cursor-pointer"
                  >
                    NOW
                  </button>
                </HoverTip>
              )}
            </div>
          </div>

          <div className={`w-full h-1.5 ${darkMode ? 'bg-zinc-800' : 'bg-zinc-200'}`}>
            <div
              className={`h-full transition-all duration-300 ${
                snapshot.in_warning
                  ? 'bg-red-600'
                  : isArmedFocus
                    ? 'bg-emerald-500'
                    : 'bg-amber-500'
              }`}
              style={{ width: `${progressPct}%` }}
            />
          </div>
        </div>
      )}

      {/* Manual Time Entry Box */}
      <form
        onSubmit={handleSubmit}
        className={`border px-3 ${
          isSelectedFocus && snapshot.armed ? 'py-1.5 space-y-1.5' : 'py-2.5 space-y-2.5'
        } ${cardBorder}`}
      >
        <div className="flex items-center justify-between gap-2">
          <div className={`inline-flex border ${darkMode ? 'border-zinc-700' : 'border-zinc-300'}`}>
            {(
              [
                ['countdown', 'TIMER', 'Set hours, minutes, and seconds from now.'],
                ['clock', 'AT A TIME', 'Pick a clock time later today.'],
                ['datetime', 'DATE & TIME', 'Pick a future date and clock time.'],
              ] as [ShutdownInputMode, string, string][]
            ).map(([id, label, tip]) => {
              const active = mode === id;
              return (
                <HoverTip key={id} tip={tip} darkMode={darkMode} side="top" align="left">
                  <button
                    type="button"
                    onClick={() => {
                      onDraftChange((prev) => ({ ...prev, mode: id }));
                      setErrorMsg(null);
                    }}
                    className={`font-mono-tabular text-[10px] tracking-wider uppercase px-2.5 py-1 cursor-pointer ${
                      active
                        ? darkMode
                          ? 'bg-white text-zinc-950 font-semibold'
                          : 'bg-black text-white font-semibold'
                        : darkMode
                          ? 'text-zinc-400 hover:text-zinc-100'
                          : 'text-zinc-600 hover:text-zinc-950'
                    }`}
                  >
                    {label}
                  </button>
                </HoverTip>
              );
            })}
          </div>

          <div className="flex items-center gap-2.5">
            {mode === 'countdown' && (
              <HoverTip
                tip="Reset timer inputs to 0."
                darkMode={darkMode}
                side="top"
                align="right"
              >
                <button
                  type="button"
                  onClick={() => {
                    onDraftChange((prev) => ({
                      ...prev,
                      hours: '0',
                      minutes: '0',
                      seconds: '0',
                    }));
                    setErrorMsg(null);
                  }}
                  className={`inline-flex items-center gap-1 border px-2 py-0.5 font-mono-tabular text-[10px] tracking-wider uppercase cursor-pointer ${
                    darkMode
                      ? 'border-zinc-700 text-zinc-300 hover:bg-zinc-900 hover:text-white'
                      : 'border-zinc-300 text-zinc-700 hover:bg-zinc-100 hover:text-black'
                  }`}
                >
                  <RotateCcw className="w-2.5 h-2.5" strokeWidth={2} />
                  <span>RESET</span>
                </button>
              </HoverTip>
            )}
            <HoverTip
              tip="Past times are blocked. Only future times are allowed."
              darkMode={darkMode}
              side="top"
              align="right"
            >
              <span className={`font-mono-tabular text-[10px] uppercase ${mutedText}`}>
                FUTURE ONLY
              </span>
            </HoverTip>
          </div>
        </div>

        <div className="flex items-center gap-2">
          {mode === 'countdown' && (
            <div className="flex items-center gap-2 flex-1">
              <NumericUnitInput
                value={hours}
                onChange={(v) => {
                  onDraftChange((prev) => ({ ...prev, hours: v }));
                  setErrorMsg(null);
                }}
                unit="HR"
                ariaLabel="Hours"
                min={0}
                max={168}
                fallback={0}
                darkMode={darkMode}
                className="flex-1"
              />
              <NumericUnitInput
                value={minutes}
                onChange={(v) => {
                  onDraftChange((prev) => ({ ...prev, minutes: v }));
                  setErrorMsg(null);
                }}
                unit="MIN"
                ariaLabel="Minutes"
                min={0}
                max={59}
                fallback={0}
                darkMode={darkMode}
                className="flex-1"
              />
              <NumericUnitInput
                value={seconds}
                onChange={(v) => {
                  onDraftChange((prev) => ({ ...prev, seconds: v }));
                  setErrorMsg(null);
                }}
                unit="SEC"
                ariaLabel="Seconds"
                min={0}
                max={59}
                fallback={0}
                darkMode={darkMode}
                className="flex-1"
              />
            </div>
          )}

          {mode === 'clock' && (
            <input
              type="time"
              value={clockTime}
              onChange={(e) => {
                const v = e.target.value;
                onDraftChange((prev) => ({ ...prev, clockTime: v }));
              }}
              style={{ colorScheme: darkMode ? 'dark' : 'light' }}
              className={`flex-1 border px-3 py-1.5 text-[13px] font-mono-tabular outline-none ${inputBg}`}
            />
          )}

          {mode === 'datetime' && (
            <input
              type="datetime-local"
              value={dateTime}
              onChange={(e) => {
                const v = e.target.value;
                onDraftChange((prev) => ({ ...prev, dateTime: v }));
              }}
              style={{ colorScheme: darkMode ? 'dark' : 'light' }}
              className={`flex-1 border px-3 py-1.5 text-[13px] font-mono-tabular outline-none ${inputBg}`}
            />
          )}

          <HoverTip
            tip={
              snapshot.armed
                ? snapshot.action !== selectedAction
                  ? `Replace the active timer with this new ${selectedAction} time.`
                  : `Replace the current timer with this new ${selectedAction} time.`
                : isSelectedFocus
                  ? 'Start Focus mode with your picked apps.'
                  : isSelectedReboot
                    ? 'Start counting down to reboot your PC.'
                    : 'Start counting down to shut down your PC.'
            }
            darkMode={darkMode}
            side="top"
            align="right"
          >
            <button
              type="submit"
              disabled={busy}
              className={`font-mono-tabular text-[11px] uppercase tracking-wider px-4 py-2 font-semibold inline-flex items-center gap-1.5 shrink-0 cursor-pointer ${
                darkMode
                  ? 'bg-white text-zinc-950 hover:bg-zinc-200'
                  : 'bg-black text-white hover:bg-zinc-800'
              }`}
            >
              {isSelectedFocus ? (
                <Zap className="w-3.5 h-3.5" />
              ) : isSelectedReboot ? (
                <RotateCw className="w-3.5 h-3.5" />
              ) : (
                <Power className="w-3.5 h-3.5" />
              )}
              <span>
                {snapshot.armed
                  ? snapshot.action && snapshot.action !== selectedAction
                    ? isSelectedFocus
                      ? 'SET FOCUS'
                      : isSelectedReboot
                        ? 'SET REBOOT'
                        : 'SET SHUTDOWN'
                    : 'CHANGE TIME'
                  : isSelectedFocus
                    ? 'START FOCUS'
                    : 'START TIMER'}
              </span>
            </button>
          </HoverTip>
        </div>

        {errorMsg && (
          <div
            className={`border px-2.5 py-1.5 text-[12px] font-medium ${
              darkMode
                ? 'border-red-900/70 bg-red-950/40 text-red-300'
                : 'border-red-300 bg-red-50 text-red-700'
            }`}
          >
            {errorMsg}
          </div>
        )}
      </form>

      {/* Focus Rules Box vs Quick Presets */}
      {isSelectedFocus ? (
        <div
          data-testid="focus-panel"
          className={`flex-1 border px-3 py-1.5 flex flex-col justify-between gap-1.5 ${cardBorder}`}
        >
          {/* Row 1: Header + System App Search / Picker */}
          <div ref={pickerRef} className="relative flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 min-w-0">
              <span className={`font-mono-tabular text-[10px] uppercase tracking-wider shrink-0 ${mutedText}`}>
                {focusConfig.allowed_apps.length === 0 ? 'KEEP APPS (0)' : 'KEEP APPS'}
              </span>
              {focusConfig.allowed_apps.length > 0 && (
                <HoverTip
                  tip="Unselect all apps so Focus silences and saves power across every background app."
                  darkMode={darkMode}
                  side="top"
                  align="left"
                >
                  <button
                    type="button"
                    data-testid="focus-clear-apps"
                    onClick={() => onUpdateFocusConfig({ ...focusConfig, allowed_apps: [] })}
                    className={`px-1.5 py-0.5 border font-mono-tabular text-[9px] uppercase cursor-pointer transition-colors ${
                      darkMode
                        ? 'border-zinc-700 text-zinc-400 hover:border-white hover:text-white'
                        : 'border-zinc-300 text-zinc-500 hover:border-black hover:text-black'
                    }`}
                  >
                    NONE
                  </button>
                </HoverTip>
              )}
              <HoverTip
                tip="Scan your Windows PC right now for open and installed apps."
                darkMode={darkMode}
                side="top"
                align="left"
              >
                <button
                  type="button"
                  data-testid="focus-refresh-apps"
                  aria-label="Refresh system apps"
                  onClick={handleManualRefreshApps}
                  className={`inline-flex items-center gap-1 px-1.5 py-0.5 border font-mono-tabular text-[9px] uppercase cursor-pointer transition-colors ${
                    darkMode
                      ? 'border-zinc-700 text-zinc-300 hover:border-white hover:text-white'
                      : 'border-zinc-300 text-zinc-600 hover:border-black hover:text-black'
                  }`}
                >
                  <RefreshCw className={`w-2.5 h-2.5 ${appsRefreshing ? 'animate-spin' : ''}`} />
                  <span>
                    {appsRefreshing
                      ? 'SCANNING'
                      : justScanned
                        ? `UPDATED (${allSystemApps.length})`
                        : `${runningCount} OPEN · ${allSystemApps.length}`}
                  </span>
                </button>
              </HoverTip>
            </div>

            <div className="inline-flex items-center shrink-0">
              <input
                type="text"
                value={customAppInput}
                onFocus={() => setPickerOpen(true)}
                onChange={(e) => {
                  setCustomAppInput(e.target.value);
                  setPickerOpen(true);
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault();
                    handleAddCustomApp();
                  }
                }}
                placeholder="Search / app.exe"
                aria-label="Search or add app executable"
                data-testid="focus-custom-app-input"
                className={`w-28 border px-2 py-0.5 text-[10px] font-mono-tabular outline-none ${inputBg}`}
              />
              <HoverTip
                tip="Add the typed app.exe to your kept list."
                darkMode={darkMode}
                side="top"
                align="right"
              >
                <button
                  type="button"
                  aria-label="Add app"
                  data-testid="focus-custom-app-add"
                  onClick={handleAddCustomApp}
                  className={`border border-l-0 px-1.5 py-0.5 text-[10px] font-mono-tabular cursor-pointer inline-flex items-center ${
                    darkMode
                      ? 'border-zinc-700 text-zinc-300 hover:bg-zinc-800'
                      : 'border-zinc-300 text-zinc-700 hover:bg-zinc-100'
                  }`}
                >
                  <Plus className="w-3 h-3" />
                </button>
              </HoverTip>
              <HoverTip
                tip="Browse every open and installed app found on this PC."
                darkMode={darkMode}
                side="top"
                align="right"
              >
                <button
                  type="button"
                  data-testid="focus-browse-apps"
                  aria-expanded={pickerOpen}
                  aria-label="Browse all system apps"
                  onClick={() => setPickerOpen((o) => !o)}
                  className={`border border-l-0 px-1.5 py-0.5 text-[10px] font-mono-tabular uppercase cursor-pointer inline-flex items-center gap-0.5 ${
                    pickerOpen
                      ? darkMode
                        ? 'bg-white text-zinc-950 border-white font-semibold'
                        : 'bg-black text-white border-black font-semibold'
                      : darkMode
                        ? 'border-zinc-700 text-zinc-300 hover:bg-zinc-800'
                        : 'border-zinc-300 text-zinc-700 hover:bg-zinc-100'
                  }`}
                >
                  <span>ALL</span>
                  <ChevronUp
                    className={`w-2.5 h-2.5 transition-transform ${pickerOpen ? 'rotate-180' : ''}`}
                  />
                </button>
              </HoverTip>
            </div>

            {pickerOpen && (
              <div
                data-testid="focus-apps-popover"
                className={`absolute right-0 bottom-full mb-1 w-64 border shadow-lg z-30 ${
                  darkMode ? 'bg-zinc-950 border-zinc-700' : 'bg-white border-zinc-300'
                }`}
              >
                <div
                  className={`px-2.5 py-1 border-b flex items-center justify-between font-mono-tabular text-[9px] uppercase ${mutedText} ${
                    darkMode ? 'border-zinc-800' : 'border-zinc-200'
                  }`}
                >
                  <span>SYSTEM APPS ({filteredPickerApps.length})</span>
                  <span>CLICK TO TOGGLE</span>
                </div>
                <div className="max-h-40 overflow-y-auto divide-y divide-zinc-200/60 dark:divide-zinc-800/60">
                  {filteredPickerApps.length === 0 ? (
                    <div className={`px-2.5 py-2 text-[10px] font-mono-tabular ${mutedText}`}>
                      Press + or Enter to add &quot;{normalizeExeInput(customAppInput) || 'app.exe'}&quot;
                    </div>
                  ) : (
                    filteredPickerApps.map((app) => {
                      const selected = focusConfig.allowed_apps.includes(app.exe_name);
                      return (
                        <button
                          key={app.exe_name}
                          type="button"
                          data-testid={`focus-picker-item-${app.exe_name}`}
                          onClick={() => toggleAllowedApp(app.exe_name)}
                          className={`w-full px-2.5 py-1.5 text-left flex items-center justify-between gap-2 text-[11px] cursor-pointer ${
                            darkMode ? 'hover:bg-zinc-900' : 'hover:bg-zinc-50'
                          }`}
                        >
                          <div className="flex items-center gap-1.5 min-w-0">
                            <span
                              className={`w-1.5 h-1.5 shrink-0 ${
                                app.is_running
                                  ? 'bg-emerald-500'
                                  : darkMode
                                    ? 'bg-zinc-700'
                                    : 'bg-zinc-300'
                              }`}
                            />
                            <span className="truncate font-medium">{app.display_name}</span>
                            <span className={`font-mono-tabular text-[9px] truncate ${mutedText}`}>
                              {app.exe_name}
                            </span>
                          </div>
                          {selected && <Check className="w-3 h-3 shrink-0 text-emerald-600" />}
                        </button>
                      );
                    })
                  )}
                </div>
              </div>
            )}
          </div>

          {/* Row 2: 4 Spacious Symmetric App Cards */}
          <div className="grid grid-cols-4 gap-2">
            {quickChipApps.map((app) => {
              const selected = focusConfig.allowed_apps.includes(app.exe_name);
              return (
                <HoverTip
                  key={app.exe_name}
                  tip={`${app.display_name} (${app.exe_name}) — ${app.is_running ? 'Running now' : 'Installed on PC'}. Click to ${selected ? 'remove' : 'keep unmuted & boosted'}.`}
                  darkMode={darkMode}
                  side="top"
                  align="center"
                  block
                >
                  <button
                    type="button"
                    data-testid={`focus-app-${app.exe_name}`}
                    aria-pressed={selected}
                    onClick={() => toggleAllowedApp(app.exe_name)}
                    className={`w-full border px-2 py-1 text-left transition-colors cursor-pointer ${
                      selected
                        ? darkMode
                          ? 'bg-white text-zinc-950 border-white'
                          : 'bg-black text-white border-black'
                        : darkMode
                          ? 'border-zinc-700 text-zinc-200 hover:border-white hover:bg-zinc-800/80'
                          : 'border-zinc-200 text-zinc-900 hover:border-black hover:bg-zinc-50'
                    }`}
                  >
                    <div className="flex items-center gap-1.5 min-w-0">
                      <span
                        className={`w-1.5 h-1.5 shrink-0 ${
                          app.is_running
                            ? 'bg-emerald-500'
                            : selected
                              ? darkMode
                                ? 'bg-zinc-400'
                                : 'bg-zinc-500'
                              : darkMode
                                ? 'bg-zinc-700'
                                : 'bg-zinc-300'
                        }`}
                      />
                      <span className="font-mono-tabular text-[11px] font-semibold truncate">
                        {app.display_name}
                      </span>
                    </div>
                    <div
                      className={`font-mono-tabular text-[9px] leading-tight truncate ${
                        selected
                          ? darkMode
                            ? 'text-zinc-600'
                            : 'text-zinc-300'
                          : mutedText
                      }`}
                    >
                      {selected ? 'Kept on' : app.is_running ? 'Open now' : 'On PC'}
                    </div>
                  </button>
                </HoverTip>
              );
            })}
          </div>

          {/* Row 3: 2 Clean Self-Explanatory Mode Cards */}
          <div className="grid grid-cols-2 gap-2">
            {(
              [
                [
                  'watch',
                  'WATCH MODE',
                  'Screen stays awake · mutes other apps & popups',
                  Tv,
                  'Best for watching movies or videos: keeps screen bright, boosts picked apps, and silences everything else.',
                ],
                [
                  'battery',
                  'MAX BATTERY',
                  'Screen can dim · puts background apps to sleep',
                  BatteryCharging,
                  'Maximum battery saving: lets screen turn off normally, parks other apps to save power & RAM, and mutes popups.',
                ],
              ] as [FocusProfile, string, string, typeof Tv, string][]
            ).map(([id, title, sub, Icon, tip]) => {
              const active = focusConfig.profile === id;
              return (
                <HoverTip key={id} tip={tip} darkMode={darkMode} side="top" align="center" block>
                  <button
                    type="button"
                    data-testid={`focus-profile-${id}`}
                    aria-pressed={active}
                    onClick={() => onUpdateFocusConfig({ ...focusConfig, profile: id })}
                    className={`w-full border px-2.5 py-1 text-left transition-colors cursor-pointer ${
                      active
                        ? darkMode
                          ? 'bg-white text-zinc-950 border-white'
                          : 'bg-black text-white border-black'
                        : darkMode
                          ? 'border-zinc-700 text-zinc-300 hover:border-white hover:bg-zinc-800/80'
                          : 'border-zinc-200 text-zinc-800 hover:border-black hover:bg-zinc-50'
                    }`}
                  >
                    <div className="flex items-center gap-1.5 font-mono-tabular text-[11px] font-semibold">
                      <Icon className="w-3 h-3 shrink-0" />
                      <span>{title}</span>
                    </div>
                    <div
                      data-testid={`focus-profile-sub-${id}`}
                      className={`font-mono-tabular text-[9px] leading-tight truncate ${
                        active ? (darkMode ? 'text-zinc-600' : 'text-zinc-300') : mutedText
                      }`}
                    >
                      {sub}
                    </div>
                  </button>
                </HoverTip>
              );
            })}
          </div>

          {/* Row 4: Clean Bottom Action Bar (Quick Focus + When Done) */}
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <span className={`font-mono-tabular text-[9px] uppercase tracking-wider shrink-0 ${mutedText}`}>
                QUICK
              </span>
              <div
                className={`inline-flex border divide-x ${
                  darkMode ? 'border-zinc-700 divide-zinc-700' : 'border-zinc-300 divide-zinc-300'
                }`}
              >
                {[
                  [30 * 60, '30m', 'Start 30 min Focus right away.'],
                  [60 * 60, '1h', 'Start 1 hour Focus right away.'],
                  [120 * 60, '2h', 'Start 2 hours Focus right away.'],
                ].map(([secs, lbl, tip]) => (
                  <HoverTip
                    key={lbl as string}
                    tip={tip as string}
                    darkMode={darkMode}
                    side="top"
                    align="left"
                  >
                    <button
                      type="button"
                      data-testid={`focus-quick-${lbl}`}
                      onClick={() => {
                        setErrorMsg(null);
                        void onArmDuration(secs as number, `${lbl} Focus`);
                      }}
                      className={`h-[24px] px-2.5 font-mono-tabular text-[10px] uppercase flex items-center justify-center cursor-pointer transition-colors ${
                        darkMode
                          ? 'text-zinc-300 hover:bg-zinc-800 hover:text-white'
                          : 'text-zinc-700 hover:bg-zinc-100 hover:text-black'
                      }`}
                    >
                      {lbl}
                    </button>
                  </HoverTip>
                ))}
              </div>
            </div>

            <div className="flex items-center gap-1.5">
              <HoverTip
                tip="Choose what happens automatically right when Focus finishes."
                darkMode={darkMode}
                side="top"
                align="right"
              >
                <span className={`font-mono-tabular text-[9px] uppercase tracking-wider shrink-0 cursor-help ${mutedText}`}>
                  WHEN DONE
                </span>
              </HoverTip>
              <div
                className={`inline-flex border divide-x ${
                  darkMode ? 'border-zinc-700 divide-zinc-700' : 'border-zinc-300 divide-zinc-300'
                }`}
              >
                {(
                  [
                    ['restore_only', 'RESTORE', 'Unmutes apps, turns notifications back on, and restores normal speed.'],
                    ['sleep', 'SLEEP', 'Restores your apps first, then puts your PC to sleep.'],
                    ['shutdown', 'OFF', 'Restores your apps first, then turns off your PC.'],
                  ] as [FocusEndAction, string, string][]
                ).map(([id, lbl, tip]) => {
                  const active = focusConfig.end_action === id;
                  return (
                    <HoverTip key={id} tip={tip} darkMode={darkMode} side="top" align="right">
                      <button
                        type="button"
                        data-testid={`focus-end-${id}`}
                        aria-pressed={active}
                        onClick={() => onUpdateFocusConfig({ ...focusConfig, end_action: id })}
                        className={`h-[24px] px-2.5 font-mono-tabular text-[10px] uppercase flex items-center justify-center cursor-pointer ${
                          active
                            ? darkMode
                              ? 'bg-white text-zinc-950 font-semibold'
                              : 'bg-black text-white font-semibold'
                            : darkMode
                              ? 'text-zinc-400 hover:text-zinc-100'
                              : 'text-zinc-600 hover:text-zinc-950'
                        }`}
                      >
                        {lbl}
                      </button>
                    </HoverTip>
                  );
                })}
              </div>
            </div>
          </div>
        </div>
      ) : (
        <div className={`border px-3 py-2.5 space-y-2 ${cardBorder}`}>
          <div className="flex items-center justify-between">
            <span className={`font-mono-tabular text-[10px] uppercase tracking-wider ${mutedText}`}>
              {isSelectedReboot ? 'QUICK BUTTONS · REBOOT' : 'QUICK BUTTONS'}
            </span>
            <span className={`font-mono-tabular text-[10px] ${mutedText}`}>
              1 timer runs at once
            </span>
          </div>

          <div className="grid grid-cols-4 gap-2">
            {presets.slice(0, 8).map((p) => (
              <HoverTip
                key={p.id}
                tip={`Start a ${p.label} ${selectedAction} countdown right away.`}
                darkMode={darkMode}
                side="top"
                align="center"
                block
              >
                <button
                  type="button"
                  onClick={() => {
                    setErrorMsg(null);
                    void onArmDuration(p.minutes * 60, p.label, p.id);
                  }}
                  className={`w-full border px-2.5 py-1.5 text-left transition-colors cursor-pointer ${
                    darkMode
                      ? 'border-zinc-700 hover:border-white hover:bg-zinc-800'
                      : 'border-zinc-200 hover:border-black hover:bg-zinc-50'
                  }`}
                >
                  <div className="font-mono-tabular text-[13px] font-semibold">{p.label}</div>
                  <div className={`font-mono-tabular text-[10px] ${mutedText}`}>
                    {p.use_count > 0 ? `Used ${p.use_count}x` : '1-click start'}
                  </div>
                </button>
              </HoverTip>
            ))}
          </div>
        </div>
      )}

      {snapshot.dry_run_mode && (
        <HoverTip
          tip="In dev mode, shutdown and reboot are simulated safely so your PC stays on while testing."
          darkMode={darkMode}
          side="top"
          align="left"
          block
        >
          <div
            className={`w-full border px-3 py-1.5 text-[11px] font-mono-tabular ${
              darkMode
                ? 'border-violet-900/60 bg-violet-950/30 text-violet-300'
                : 'border-purple-200 bg-[#FAF5FF] text-purple-800'
            }`}
          >
            TEST MODE ON: your PC will NOT actually turn off during local testing.
          </div>
        </HoverTip>
      )}
        </>
      )}
    </div>
  );
}
