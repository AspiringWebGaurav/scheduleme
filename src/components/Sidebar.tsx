import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import {
  Archive,
  Clock,
  Moon,
  Radio,
  RefreshCw,
  SlidersHorizontal,
  SquareCheck,
  Sun,
} from 'lucide-react';
import type { NavTab, SchedulerSnapshot, UpdateStatus } from '../types';
import { BrandLogo } from './BrandLogo';
import { HoverTip } from './HoverTip';

interface SidebarProps {
  activeTab: NavTab;
  onSelectTab: (tab: NavTab) => void;
  snapshot: SchedulerSnapshot;
  version: string;
  updateStatus?: UpdateStatus;
  showResultStage?: boolean;
  darkMode: boolean;
  onToggleDark: () => void;
  onCheckUpdates: () => void;
}

export function Sidebar({
  activeTab,
  onSelectTab,
  snapshot,
  version,
  updateStatus,
  showResultStage = false,
  darkMode,
  onToggleDark,
  onCheckUpdates,
}: SidebarProps) {
  const navItems: { id: NavTab; label: string; tip: string; icon: typeof SquareCheck }[] = [
    {
      id: 'tasks',
      label: 'Tasks',
      tip: 'Schedule tasks like shutdown, reboot, and more.',
      icon: SquareCheck,
    },
    {
      id: 'presets',
      label: 'Quick Times',
      tip: 'Manage your saved 1-click turn-off buttons.',
      icon: Clock,
    },
    {
      id: 'history',
      label: 'History',
      tip: 'See past timers with how many minutes, time, and day.',
      icon: Archive,
    },
    {
      id: 'remote',
      label: 'Remote Task',
      tip: 'View incoming remote commands triggered from GPOPS.',
      icon: Radio,
    },
    {
      id: 'settings',
      label: 'Settings',
      tip: 'Startup, warnings, data, and uninstall.',
      icon: SlidersHorizontal,
    },
  ];

  const badgeLabel = snapshot.armed
    ? snapshot.in_warning
      ? 'SOON'
      : snapshot.action === 'focus'
        ? 'FOCUS'
        : 'RUNNING'
    : 'READY';

  const isReboot = snapshot.action === 'reboot';
  const isFocus = snapshot.action === 'focus';
  const badgeTip = snapshot.armed
    ? snapshot.in_warning
      ? isFocus
        ? 'Focus session is ending soon.'
        : isReboot
          ? 'Your PC is rebooting in a few seconds.'
          : 'Your PC is turning off in a few seconds.'
      : isFocus
        ? 'Focus mode is running quietly in the background.'
        : isReboot
          ? 'A reboot timer is running in the background.'
          : 'A shutdown timer is running in the background.'
    : 'No timer is running right now.';

  const dotColor = snapshot.armed
    ? snapshot.in_warning
      ? 'bg-red-600'
      : isFocus
        ? 'bg-emerald-500'
        : 'bg-amber-500'
    : darkMode
      ? 'bg-zinc-500'
      : 'bg-zinc-400';

  const isChecking = updateStatus?.state === 'checking';
  const isUpdateInFlight =
    updateStatus?.state === 'downloading' ||
    updateStatus?.state === 'verifying' ||
    updateStatus?.state === 'patching' ||
    updateStatus?.state === 'ready' ||
    updateStatus?.state === 'installing' ||
    updateStatus?.state === 'restarting' ||
    updateStatus?.state === 'waiting_timer' ||
    updateStatus?.state === 'queued';

  const pct =
    typeof updateStatus?.progress_pct === 'number'
      ? Math.min(100, Math.max(1, Math.round(updateStatus.progress_pct)))
      : 1;

  const otaStageText = (() => {
    switch (updateStatus?.state) {
      case 'checking':
        return 'CHECKING';
      case 'available':
        return 'UPDATE AVAILABLE';
      case 'up_to_date':
      case 'up-to-date':
        return showResultStage ? 'UP TO DATE' : '';
      case 'error':
        return showResultStage ? 'FAILED' : '';
      case 'downloading':
        return `${pct}%`;
      case 'verifying':
        return 'VERIFYING';
      case 'patching':
        return 'PATCHING';
      case 'installing':
      case 'ready':
        return 'WORKING';
      case 'restarting':
        return 'RESTARTING';
      case 'waiting_timer':
      case 'queued':
        return 'QUEUED';
      default:
        return '';
    }
  })();

  const otaStageTone = (() => {
    switch (updateStatus?.state) {
      case 'checking':
        return darkMode
          ? 'text-zinc-300 font-semibold animate-pulse'
          : 'text-zinc-600 font-semibold animate-pulse';
      case 'error':
        return darkMode ? 'text-rose-400 font-semibold' : 'text-rose-600 font-semibold';
      case 'available':
        return darkMode
          ? 'text-emerald-400 font-semibold animate-pulse'
          : 'text-emerald-600 font-semibold animate-pulse';
      case 'waiting_timer':
      case 'queued':
        return darkMode ? 'text-amber-400 font-semibold' : 'text-amber-600 font-semibold';
      case 'verifying':
        return darkMode
          ? 'text-indigo-400 font-semibold animate-pulse'
          : 'text-indigo-600 font-semibold animate-pulse';
      case 'patching':
        return darkMode
          ? 'text-violet-400 font-semibold animate-pulse'
          : 'text-violet-600 font-semibold animate-pulse';
      case 'installing':
      case 'ready':
        return darkMode
          ? 'text-sky-400 font-semibold animate-pulse'
          : 'text-sky-600 font-semibold animate-pulse';
      case 'restarting':
        return darkMode
          ? 'text-purple-400 font-semibold animate-pulse'
          : 'text-purple-600 font-semibold animate-pulse';
      default:
        return darkMode ? 'text-emerald-400 font-semibold' : 'text-emerald-600 font-semibold';
    }
  })();

  const activeDlPct =
    updateStatus?.state === 'downloading'
      ? pct
      : updateStatus?.state === 'verifying' ||
          updateStatus?.state === 'patching' ||
          updateStatus?.state === 'installing' ||
          updateStatus?.state === 'ready' ||
          updateStatus?.state === 'restarting'
        ? 100
        : 0;

  const [displayedStage, setDisplayedStage] = useState(otaStageText);
  const [displayedTone, setDisplayedTone] = useState(otaStageTone);
  const [stageVisible, setStageVisible] = useState(Boolean(otaStageText));
  const [dlBarWidth, setDlBarWidth] = useState(activeDlPct);
  const hideTimerRef = useRef<number | null>(null);
  const versionRowRef = useRef<HTMLDivElement>(null);
  const versionBadgeRef = useRef<HTMLSpanElement>(null);
  const [versionSlidePx, setVersionSlidePx] = useState<number>(112);

  useLayoutEffect(() => {
    const measure = () => {
      const rowEl = versionRowRef.current;
      const badgeEl = versionBadgeRef.current;
      if (!rowEl || !badgeEl) return;
      // 16px left padding + 16px right padding = 32px horizontal inset (px-4)
      const rowInnerWidth = Math.max(0, rowEl.clientWidth - 32);
      const badgeWidth = badgeEl.offsetWidth;
      if (rowInnerWidth > 0 && badgeWidth > 0) {
        setVersionSlidePx(Math.max(0, Math.round(rowInnerWidth - badgeWidth)));
      }
    };

    measure();
    if (typeof ResizeObserver === 'undefined' || !versionRowRef.current) return;
    const ro = new ResizeObserver(measure);
    ro.observe(versionRowRef.current);
    if (versionBadgeRef.current) ro.observe(versionBadgeRef.current);
    return () => ro.disconnect();
  }, [version]);

  useEffect(() => {
    setDlBarWidth(activeDlPct);
  }, [activeDlPct]);

  useEffect(() => {
    if (hideTimerRef.current !== null) {
      window.clearTimeout(hideTimerRef.current);
      hideTimerRef.current = null;
    }

    if (otaStageText) {
      setDisplayedStage(otaStageText);
      setDisplayedTone(otaStageTone);
      setStageVisible(true);
      return;
    }

    setStageVisible(false);
    hideTimerRef.current = window.setTimeout(() => {
      setDisplayedStage('');
      hideTimerRef.current = null;
    }, 120);

    return () => {
      if (hideTimerRef.current !== null) {
        window.clearTimeout(hideTimerRef.current);
        hideTimerRef.current = null;
      }
    };
  }, [otaStageText, otaStageTone]);

  const rowWashClass = !otaStageText
    ? 'opacity-0'
    : updateStatus?.state === 'error'
      ? `opacity-100 ${darkMode ? 'bg-rose-500/[0.07]' : 'bg-rose-500/[0.06]'}`
      : updateStatus?.state === 'waiting_timer' || updateStatus?.state === 'queued'
        ? `opacity-100 ${darkMode ? 'bg-amber-500/[0.07]' : 'bg-amber-500/[0.06]'}`
        : updateStatus?.state === 'verifying'
          ? `opacity-100 ${darkMode ? 'bg-indigo-500/[0.08]' : 'bg-indigo-500/[0.06]'}`
          : updateStatus?.state === 'patching'
            ? `opacity-100 ${darkMode ? 'bg-violet-500/[0.08]' : 'bg-violet-500/[0.06]'}`
            : updateStatus?.state === 'installing' || updateStatus?.state === 'ready'
              ? `opacity-100 ${darkMode ? 'bg-sky-500/[0.08]' : 'bg-sky-500/[0.06]'}`
              : updateStatus?.state === 'restarting'
                ? `opacity-100 ${darkMode ? 'bg-purple-500/[0.08]' : 'bg-purple-500/[0.06]'}`
                : updateStatus?.state === 'checking'
                  ? `opacity-100 ${darkMode ? 'bg-zinc-800/35' : 'bg-zinc-200/40'}`
                  : `opacity-100 ${darkMode ? 'bg-emerald-500/[0.08]' : 'bg-emerald-500/[0.06]'}`;

  const showShimmer = isChecking && stageVisible;
  const showDlBar =
    updateStatus?.state === 'downloading' ||
    updateStatus?.state === 'verifying' ||
    updateStatus?.state === 'patching' ||
    updateStatus?.state === 'ready' ||
    updateStatus?.state === 'installing' ||
    updateStatus?.state === 'restarting';
  const isStageActive = Boolean(stageVisible && displayedStage);

  return (
    <aside
      className={`w-[228px] shrink-0 h-full flex flex-col justify-between border-r ${
        darkMode
          ? 'bg-zinc-900 border-zinc-800 text-zinc-100'
          : 'bg-[#FAFAFA] border-zinc-200 text-zinc-900'
      }`}
    >
      <div>
        <div className="px-4 pt-4 pb-2.5 flex items-center justify-between gap-3 select-none">
          <div className="flex items-center gap-2 min-w-0">
            <BrandLogo size={20} inverted={darkMode} />
            <span
              data-testid="sidebar-brand"
              className="text-[15px] font-bold tracking-tight lowercase leading-none"
            >
              scheduleme
            </span>
          </div>
          <HoverTip
            tip={badgeTip}
            darkMode={darkMode}
            side="bottom"
            align="left"
            className="shrink-0"
          >
            <span
              data-testid="sidebar-status"
              className={`font-mono-tabular inline-flex items-center gap-1 px-1.5 py-0.5 text-[10px] uppercase tracking-wider border whitespace-nowrap ${
                darkMode
                  ? 'border-zinc-700 text-zinc-300 bg-zinc-950'
                  : 'border-zinc-300 text-zinc-600 bg-white'
              }`}
            >
              <span className={`w-1.5 h-1.5 inline-block ${dotColor}`} />
              {badgeLabel}
            </span>
          </HoverTip>
        </div>

        <div
          className={`mx-4 mb-2.5 border-b border-dashed ${
            darkMode ? 'border-zinc-800' : 'border-zinc-200'
          }`}
        />

        <nav className="px-3 space-y-0.5">
          {navItems.map((item) => {
            const Icon = item.icon;
            const active = activeTab === item.id;
            return (
              <HoverTip
                key={item.id}
                tip={item.tip}
                darkMode={darkMode}
                side="bottom"
                align="left"
                block
              >
                <button
                  type="button"
                  onClick={() => onSelectTab(item.id)}
                  className={`w-full flex items-center gap-2.5 px-3 py-2 text-[13px] font-medium transition-colors text-left cursor-pointer ${
                    active
                      ? darkMode
                        ? 'bg-white text-zinc-950'
                        : 'bg-black text-white'
                      : darkMode
                        ? 'text-zinc-300 hover:bg-zinc-800'
                        : 'text-zinc-700 hover:bg-zinc-200/60'
                  }`}
                >
                  <span className="w-4 h-4 inline-flex items-center justify-center shrink-0">
                    <Icon size={15} strokeWidth={1.75} />
                  </span>
                  <span>{item.label}</span>
                </button>
              </HoverTip>
            );
          })}
        </nav>
      </div>

      <div>
        {/* Downex/GPN/CP 1:1 Parity APP VERSION Row (Passive Status Display Above Check Updates Line) */}
        <div
          ref={versionRowRef}
          data-testid="sidebar-version"
          aria-label={`App version ${version}`}
          title={isChecking ? 'Checking for updates...' : `scm v${version}`}
          className={`group relative h-[28px] overflow-hidden px-4 py-1.5 flex items-center justify-between gap-1.5 font-mono-tabular text-[10px] uppercase tracking-wider select-none cursor-default ${
            darkMode ? 'text-zinc-500' : 'text-zinc-500'
          }`}
        >
          {/* Dynamic Stage Background Wash */}
          <div
            aria-hidden="true"
            className={`absolute inset-0 pointer-events-none transition-opacity duration-300 ease-out will-change-opacity ${rowWashClass}`}
          />

          {/* Ambient Shimmer Sweep during CHECKING */}
          {showShimmer && (
            <div
              aria-hidden="true"
              className="absolute inset-0 pointer-events-none overflow-hidden"
            >
              <div
                className={`h-full w-2/3 animate-shimmer-sweep ${
                  darkMode
                    ? 'bg-gradient-to-r from-transparent via-zinc-300/12 to-transparent'
                    : 'bg-gradient-to-r from-transparent via-zinc-900/[0.08] to-transparent'
                }`}
              />
            </div>
          )}

          {/* Hairline Bottom Progress Bar with GPU Composited Transform (1:1 Downex/GPN/CP) */}
          <div
            aria-hidden="true"
            className={`ota-progress-track ${
              showDlBar ? 'opacity-100' : 'opacity-0'
            } ${darkMode ? 'bg-zinc-800/80' : 'bg-zinc-200/80'}`}
          >
            <div
              className={`ota-progress-fill ${
                updateStatus?.state === 'downloading' ? 'ota-progress-active' : ''
              } bg-gradient-to-r ${
                darkMode
                  ? 'from-emerald-500 via-emerald-400 to-teal-300'
                  : 'from-emerald-600 via-emerald-500 to-teal-400'
              }`}
              style={{ transform: `scaleX(${Math.min(100, Math.max(0, dlBarWidth)) / 100})` }}
            />
          </div>

          {/* Left Slot: APP VERSION label glides left and fades when stage activates */}
          <span
            data-testid="sidebar-version-label"
            className={`absolute left-4 inset-y-0 z-10 flex items-center whitespace-nowrap leading-none pointer-events-none transition-[opacity,transform] ${
              isStageActive
                ? 'opacity-0 -translate-x-2 duration-[120ms] ease-in delay-0'
                : 'opacity-100 translate-x-0 duration-[180ms] ease-out delay-[140ms]'
            }`}
          >
            APP VERSION
          </span>

          {/* Single vX.Y.Z badge: glides left on active stage, returns after stage fadeout */}
          <span
            ref={versionBadgeRef}
            data-testid="sidebar-version-badge"
            style={{
              transform: isStageActive
                ? `translate3d(${-versionSlidePx}px, 0, 0)`
                : 'translate3d(0, 0, 0)',
              transition: isStageActive
                ? 'transform 220ms cubic-bezier(0.22, 1, 0.36, 1) 0ms, color 180ms ease'
                : 'transform 220ms cubic-bezier(0.22, 1, 0.36, 1) 110ms, color 180ms ease',
            }}
            className={`absolute right-4 inset-y-0 z-10 flex items-center text-[10px] uppercase tracking-wider leading-none font-mono-tabular whitespace-nowrap will-change-transform ${
              isStageActive
                ? darkMode
                  ? 'font-medium text-zinc-400'
                  : 'font-medium text-zinc-600'
                : 'text-zinc-500'
            }`}
          >
            v{version}
          </span>

          {/* Right Stage Slot: fades in AFTER vX.Y.Z slides left */}
          {displayedStage ? (
            <span
              data-testid="sidebar-version-stage"
              className={`absolute right-4 inset-y-0 z-10 inline-flex items-center max-w-[132px] truncate text-[9.5px] uppercase font-mono-tabular tracking-wider leading-none whitespace-nowrap transition-[opacity,transform] ${displayedTone} ${
                isStageActive
                  ? 'opacity-100 translate-x-0 duration-[140ms] ease-out delay-[120ms]'
                  : 'opacity-0 translate-x-1.5 duration-[100ms] ease-in delay-0 pointer-events-none'
              }`}
            >
              <span className="inline-block font-semibold leading-none truncate">
                {displayedStage}
              </span>
            </span>
          ) : null}
        </div>

        <div
          data-testid="sidebar-footer"
          className={`px-3 py-3 border-t space-y-0.5 ${
            darkMode ? 'border-zinc-800' : 'border-zinc-200'
          }`}
        >
        <HoverTip
          tip="Check for a newer version right now."
          darkMode={darkMode}
          side="top"
          align="left"
          block
        >
          <button
            type="button"
            data-no-activity-hold="true"
            disabled={isUpdateInFlight}
            aria-busy={isChecking}
            onClick={() => {
              if (isChecking || isUpdateInFlight) return;
              onCheckUpdates();
            }}
            className={`w-full flex items-center gap-2.5 px-3 py-1.5 text-[12px] text-left transition-colors ${
              isChecking
                ? darkMode
                  ? 'bg-emerald-500/12 text-emerald-300 font-medium cursor-pointer'
                  : 'bg-emerald-500/10 text-emerald-700 font-medium cursor-pointer'
                : isUpdateInFlight
                  ? 'text-zinc-400 opacity-50 cursor-not-allowed'
                  : darkMode
                    ? 'text-zinc-400 hover:text-zinc-100 hover:bg-zinc-800/60 cursor-pointer'
                    : 'text-zinc-500 hover:text-zinc-900 hover:bg-zinc-200/50 cursor-pointer'
            }`}
          >
            <span className="w-4 h-4 inline-flex items-center justify-center shrink-0">
              <RefreshCw
                size={15}
                strokeWidth={1.75}
                className={
                  isChecking
                    ? `animate-spin ${darkMode ? 'text-emerald-400' : 'text-emerald-600'}`
                    : ''
                }
              />
            </span>
            <span>{isChecking ? 'Checking...' : 'Check updates'}</span>
          </button>
        </HoverTip>

        <HoverTip
          tip="Switch between light and dark theme."
          darkMode={darkMode}
          side="top"
          align="left"
          block
        >
          <button
            type="button"
            onClick={onToggleDark}
            className={`w-full flex items-center gap-2.5 px-3 py-1.5 text-[12px] text-left cursor-pointer ${
              darkMode ? 'text-zinc-400 hover:text-zinc-100' : 'text-zinc-500 hover:text-zinc-900'
            }`}
          >
            <span className="w-4 h-4 inline-flex items-center justify-center shrink-0">
              {darkMode ? (
                <Sun size={15} strokeWidth={1.75} />
              ) : (
                <Moon size={15} strokeWidth={1.75} />
              )}
            </span>
            <span>{darkMode ? 'Light mode' : 'Dark mode'}</span>
          </button>
        </HoverTip>
        </div>
      </div>
    </aside>
  );
}
