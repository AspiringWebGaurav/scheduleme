import { useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { AlertTriangle } from 'lucide-react';
import { api, readInjectedBootstrap } from '../api';
import type { SchedulerSnapshot } from '../types';
import { BrandLogo } from './BrandLogo';
import { HoverTip, HoverTipProvider } from './HoverTip';

export function WarningPopup() {
  const [snapshot, setSnapshot] = useState<SchedulerSnapshot | null>(
    () => readInjectedBootstrap()?.snapshot ?? null
  );
  const [remainingSec, setRemainingSec] = useState(() => {
    const snap = readInjectedBootstrap()?.snapshot;
    if (snap?.target_epoch_ms) {
      return Math.max(0, Math.ceil((snap.target_epoch_ms - Date.now()) / 1000));
    }
    return snap?.warning_seconds ?? 30;
  });
  const [darkMode, setDarkMode] = useState(
    () => readInjectedBootstrap()?.settings.dark_mode ?? false
  );
  const [showHoverTips, setShowHoverTips] = useState(
    () => readInjectedBootstrap()?.settings.show_hover_tips ?? false
  );
  const revealedRef = useRef(false);
  const dialogRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const applyBootstrap = (boot: Awaited<ReturnType<typeof api.getBootstrap>>) => {
      setSnapshot(boot.snapshot);
      setDarkMode(boot.settings.dark_mode);
      setShowHoverTips(Boolean(boot.settings.show_hover_tips));
      if (boot.snapshot.target_epoch_ms) {
        setRemainingSec(
          Math.max(0, Math.ceil((boot.snapshot.target_epoch_ms - Date.now()) / 1000))
        );
      }
    };

    const refreshBootstrap = () => {
      void api.getBootstrap().then(applyBootstrap).catch(() => {});
    };

    (
      window as unknown as { __schedulemeRefreshWarning?: () => void }
    ).__schedulemeRefreshWarning = refreshBootstrap;

    const injected = readInjectedBootstrap();
    if (!injected) {
      refreshBootstrap();
    }

    const handleVisibility = () => {
      if (document.visibilityState === 'visible') {
        refreshBootstrap();
      }
    };
    const handleFocus = () => {
      refreshBootstrap();
    };
    document.addEventListener('visibilitychange', handleVisibility);
    window.addEventListener('focus', handleFocus);

    const unlistenPromise = listen<SchedulerSnapshot>('scheduleme://state-changed', (ev) => {
      setSnapshot(ev.payload);
      if (ev.payload.target_epoch_ms) {
        setRemainingSec(
          Math.max(0, Math.ceil((ev.payload.target_epoch_ms - Date.now()) / 1000))
        );
      }
    });

    return () => {
      delete (window as unknown as { __schedulemeRefreshWarning?: () => void })
        .__schedulemeRefreshWarning;
      document.removeEventListener('visibilitychange', handleVisibility);
      window.removeEventListener('focus', handleFocus);
      void unlistenPromise.then((u) => u());
    };
  }, []);

  useEffect(() => {
    const targetMs = snapshot?.target_epoch_ms;
    if (!targetMs) return;
    setRemainingSec(Math.max(0, Math.ceil((targetMs - Date.now()) / 1000)));
    const id = window.setInterval(() => {
      setRemainingSec(Math.max(0, Math.ceil((targetMs - Date.now()) / 1000)));
    }, 250);
    return () => window.clearInterval(id);
  }, [snapshot?.target_epoch_ms]);

  useEffect(() => {
    if (!snapshot || revealedRef.current) return;
    let cancelled = false;
    const revealOnce = () => {
      if (cancelled || revealedRef.current) return;
      revealedRef.current = true;
      delete window.__SCHEDULEME_BOOT__;
      dialogRef.current?.focus({ preventScroll: true });
      void api.showReadyWindow('warning');
    };
    const rafId = requestAnimationFrame(revealOnce);
    // Do not stall reveal if WebView2 throttles requestAnimationFrame while window is initially hidden
    const fallbackId = window.setTimeout(revealOnce, 40);
    return () => {
      cancelled = true;
      cancelAnimationFrame(rafId);
      window.clearTimeout(fallbackId);
    };
  }, [snapshot]);

  const totalWarn = snapshot?.warning_seconds || 30;
  const pct = Math.min(100, Math.max(0, ((totalWarn - remainingSec) / totalWarn) * 100));
  const focusEnd = snapshot?.action === 'focus' ? snapshot?.focus?.end_action : undefined;
  const effectivePowerKind =
    snapshot?.action === 'focus'
      ? focusEnd === 'reboot'
        ? 'reboot'
        : focusEnd === 'sleep'
          ? 'sleep'
          : 'shutdown'
      : snapshot?.action === 'reboot'
        ? 'reboot'
        : 'shutdown';
  const isReboot = effectivePowerKind === 'reboot';
  const isSleep = effectivePowerKind === 'sleep';
  const activeAction =
    snapshot?.action === 'focus'
      ? 'focus'
      : isReboot
        ? 'reboot'
        : 'shutdown';

  useEffect(() => {
    document.documentElement.classList.toggle('dark', darkMode);
    document.documentElement.style.colorScheme = darkMode ? 'dark' : 'light';
  }, [darkMode]);

  return (
    <HoverTipProvider enabled={showHoverTips}>
      <div
        ref={dialogRef}
        role="alertdialog"
        aria-modal="true"
        tabIndex={-1}
        className={`w-full h-full box-border border-2 p-5 flex flex-col justify-between outline-none ${
          darkMode
            ? 'bg-zinc-950 border-red-600 text-zinc-100'
            : 'bg-white border-red-600 text-zinc-950'
        }`}
      >
      <div className="flex items-start justify-between gap-3">
        <div className="flex-1 select-none">
          <div className="flex items-center gap-2">
            <BrandLogo size={16} inverted={darkMode} />
            <div className="font-mono-tabular text-[10px] uppercase tracking-[0.08em] text-red-600 font-semibold">
              {isSleep ? 'SLEEPING SOON' : isReboot ? 'REBOOTING SOON' : 'TURN OFF SOON'}
            </div>
          </div>
          <h1 className="text-[22px] font-bold tracking-tight mt-0.5">
            {isSleep ? 'Sleeping soon.' : isReboot ? 'Restarting soon.' : 'Turning off soon.'}
          </h1>
          <p className={`text-[12px] mt-1 ${darkMode ? 'text-zinc-400' : 'text-zinc-600'}`}>
            {isSleep
              ? 'Focus ends — sleeping PC in '
              : isReboot
                ? 'Your PC will reboot in '
                : 'Your PC will turn off in '}
            <span className="font-mono-tabular font-bold text-red-600">{remainingSec}s</span>.
            {snapshot?.dry_run_mode ? ' (Test mode)' : ''}
          </p>
        </div>
        <AlertTriangle className="w-5 h-5 text-red-600 shrink-0 mt-1" />
      </div>

      <div className={`w-full h-1.5 ${darkMode ? 'bg-zinc-800' : 'bg-zinc-200'}`}>
        <div
          className="h-full bg-red-600 transition-all duration-200"
          style={{ width: `${pct}%` }}
        />
      </div>

      <div className="flex items-center gap-2.5">
        <HoverTip
          tip={
            isSleep
              ? 'Cancel sleep right now and restore normal PC mode.'
              : isReboot
                ? 'Cancel reboot right now and keep your PC running.'
                : 'Cancel shutdown right now and keep your PC on.'
          }
          darkMode={darkMode}
          side="top"
          align="left"
          block
          className="flex-1"
        >
          <button
            type="button"
            onClick={() => void api.cancelShutdown()}
            className={`w-full font-mono-tabular text-[11px] uppercase tracking-wider py-2.5 font-semibold cursor-pointer ${
              darkMode
                ? 'bg-white text-zinc-950 hover:bg-zinc-200'
                : 'bg-black text-white hover:bg-zinc-800'
            }`}
          >
            {isSleep ? 'STOP SLEEP' : isReboot ? 'STOP REBOOT' : 'STOP SHUTDOWN'}
          </button>
        </HoverTip>

        <HoverTip
          tip={
            isSleep
              ? 'Put your PC to sleep immediately.'
              : isReboot
                ? 'Restart your PC immediately without waiting.'
                : 'Turn off your PC immediately without waiting.'
          }
          darkMode={darkMode}
          side="top"
          align="right"
        >
          <button
            type="button"
            onClick={() => void api.shutdownNow(activeAction)}
            className="font-mono-tabular text-[11px] uppercase tracking-wider px-3.5 py-2.5 border border-red-600 text-red-600 hover:bg-red-600 hover:text-white font-semibold cursor-pointer"
          >
            {isSleep ? 'SLEEP NOW' : isReboot ? 'REBOOT NOW' : 'TURN OFF NOW'}
          </button>
        </HoverTip>
      </div>
      </div>
    </HoverTipProvider>
  );
}
