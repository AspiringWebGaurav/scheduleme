import { useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { X } from 'lucide-react';
import { api, readInjectedBootstrap } from './api';
import { HoverTip, HoverTipProvider } from './components/HoverTip';
import { HistoryView } from './components/HistoryView';
import { PresetsView } from './components/PresetsView';
import { RemoteTaskView } from './components/RemoteTaskView';
import { SettingsView } from './components/SettingsView';
import {
  defaultClockValue,
  defaultDateTimeValue,
  ShutdownView,
} from './components/ShutdownView';
import { Sidebar } from './components/Sidebar';
import { GlobalLoader } from './components/Spinner';
import { WarningPopup } from './components/WarningPopup';
import type {
  AppBootstrap,
  AppSettings,
  FocusConfig,
  NavTab,
  PowerAction,
  PresetItem,
  PresetsDraft,
  RunningAppInfo,
  SchedulerSnapshot,
  ShutdownDraft,
  UpdateStatus,
} from './types';

const VALID_TABS: readonly NavTab[] = ['tasks', 'presets', 'history', 'remote', 'settings'];
const DEV_TAB_STORAGE_KEY = 'scheduleme.dev.activeTab';
const ACTION_DRAFTS_KEY = 'scheduleme.draft.actions';
const PRESETS_DRAFT_KEY = 'scheduleme.draft.presets';

function createDefaultModeDraft(): ShutdownDraft {
  return {
    mode: 'countdown',
    hours: '0',
    minutes: '15',
    seconds: '0',
    clockTime: defaultClockValue(),
    dateTime: defaultDateTimeValue(),
  };
}

function sanitizeModeDraft(parsed?: Partial<ShutdownDraft> | null): ShutdownDraft {
  const defaults = createDefaultModeDraft();
  if (!parsed || typeof parsed !== 'object') return defaults;
  const mode =
    parsed.mode === 'countdown' || parsed.mode === 'clock' || parsed.mode === 'datetime'
      ? parsed.mode
      : defaults.mode;
  return {
    mode,
    hours: typeof parsed.hours === 'string' && parsed.hours !== '' ? parsed.hours : defaults.hours,
    minutes:
      typeof parsed.minutes === 'string' && parsed.minutes !== '' ? parsed.minutes : defaults.minutes,
    seconds:
      typeof parsed.seconds === 'string' && parsed.seconds !== '' ? parsed.seconds : defaults.seconds,
    clockTime:
      typeof parsed.clockTime === 'string' && parsed.clockTime.trim() !== ''
        ? parsed.clockTime
        : defaults.clockTime,
    dateTime:
      typeof parsed.dateTime === 'string' && parsed.dateTime.trim() !== ''
        ? parsed.dateTime
        : defaults.dateTime,
  };
}

function createDefaultActionDrafts(): Record<PowerAction, ShutdownDraft> {
  return {
    shutdown: createDefaultModeDraft(),
    reboot: createDefaultModeDraft(),
    focus: createDefaultModeDraft(),
  };
}

function mergeActionDraftsFromBoot(
  saved?: Partial<Record<PowerAction, ShutdownDraft>> | null
): Record<PowerAction, ShutdownDraft> {
  return {
    shutdown: sanitizeModeDraft(saved?.shutdown),
    reboot: sanitizeModeDraft(saved?.reboot),
    focus: sanitizeModeDraft(saved?.focus),
  };
}

function createDefaultPresetsDraft(): PresetsDraft {
  return {
    minutes: '20',
    label: '',
  };
}

function readInitialActionDrafts(): Record<PowerAction, ShutdownDraft> {
  const injected = readInjectedBootstrap()?.settings.action_drafts;
  if (injected) {
    return mergeActionDraftsFromBoot(injected);
  }
  try {
    const raw = window.sessionStorage.getItem(ACTION_DRAFTS_KEY);
    if (!raw) return createDefaultActionDrafts();
    const parsed = JSON.parse(raw) as Partial<Record<PowerAction, ShutdownDraft>>;
    return mergeActionDraftsFromBoot(parsed);
  } catch {
    return createDefaultActionDrafts();
  }
}

function readInitialPresetsDraft(): PresetsDraft {
  const defaults = createDefaultPresetsDraft();
  try {
    const raw = window.sessionStorage.getItem(PRESETS_DRAFT_KEY);
    if (!raw) return defaults;
    const parsed = JSON.parse(raw) as Partial<PresetsDraft>;
    return {
      minutes: typeof parsed.minutes === 'string' ? parsed.minutes : defaults.minutes,
      label: typeof parsed.label === 'string' ? parsed.label : defaults.label,
    };
  } catch {
    return defaults;
  }
}

function readInitialTab(): NavTab {
  if (import.meta.env.DEV) {
    try {
      const saved = window.sessionStorage.getItem(DEV_TAB_STORAGE_KEY);
      if (saved === 'rules') return 'settings';
      if (saved === 'shutdown') return 'tasks';
      if (saved && VALID_TABS.includes(saved as NavTab)) {
        return saved as NavTab;
      }
    } catch {
      // ignore storage unavailability
    }
  }
  return 'tasks';
}

function MainApp() {
  const [boot, setBoot] = useState<AppBootstrap | null>(() => readInjectedBootstrap());
  const [tab, setTab] = useState<NavTab>(readInitialTab);
  const [selectedAction, setSelectedAction] = useState<PowerAction>('shutdown');
  const [actionDrafts, setActionDrafts] = useState<Record<PowerAction, ShutdownDraft>>(
    readInitialActionDrafts
  );
  const [presetsDraft, setPresetsDraft] = useState<PresetsDraft>(readInitialPresetsDraft);
  const [sidebarResultVisible, setSidebarResultVisible] = useState(false);
  const [checkingHold, setCheckingHold] = useState(false);
  const [runningApps, setRunningApps] = useState<RunningAppInfo[]>([]);
  const [appsRefreshing, setAppsRefreshing] = useState(false);
  const [focusTabLoading, setFocusTabLoading] = useState(false);
  const [loadingTasks, setLoadingTasks] = useState<{ id: number; label: string }[]>([]);
  const nextLoadIdRef = useRef(1);
  const refreshInFlightRef = useRef(false);
  const updateBusyRef = useRef(false);
  const sidebarHideTimerRef = useRef<number | null>(null);
  const draftSaveTimersRef = useRef<Record<PowerAction, number | null>>({
    shutdown: null,
    reboot: null,
    focus: null,
  });

  async function withGlobalLoading<T>(label: string, fn: () => Promise<T>): Promise<T> {
    const id = nextLoadIdRef.current++;
    setLoadingTasks((prev) => [...prev, { id, label }]);
    try {
      return await fn();
    } finally {
      setLoadingTasks((prev) => prev.filter((item) => item.id !== id));
    }
  }

  function updateActiveActionDraft(updater: (prev: ShutdownDraft) => ShutdownDraft) {
    const actionKey = selectedAction;
    setActionDrafts((prevAll) => {
      const nextDraft = updater(prevAll[actionKey]);
      const nextAll = { ...prevAll, [actionKey]: nextDraft };
      try {
        window.sessionStorage.setItem(ACTION_DRAFTS_KEY, JSON.stringify(nextAll));
      } catch {
        // ignore storage unavailability
      }

      const prevTimer = draftSaveTimersRef.current[actionKey];
      if (prevTimer !== null) {
        window.clearTimeout(prevTimer);
      }
      const isResetZeros =
        nextDraft.hours === '0' && nextDraft.minutes === '0' && nextDraft.seconds === '0';
      const persist = () => {
        draftSaveTimersRef.current[actionKey] = null;
        setBoot((prevBoot) =>
          prevBoot
            ? {
                ...prevBoot,
                settings: {
                  ...prevBoot.settings,
                  action_drafts: {
                    ...prevBoot.settings.action_drafts,
                    [actionKey]: nextDraft,
                  },
                },
              }
            : prevBoot
        );
        void api.saveModeDraft(actionKey, nextDraft).catch(() => {});
      };
      if (isResetZeros) {
        persist();
      } else {
        draftSaveTimersRef.current[actionKey] = window.setTimeout(persist, 220);
      }
      return nextAll;
    });
  }

  function updatePresetsDraft(updater: (prev: PresetsDraft) => PresetsDraft) {
    setPresetsDraft((prev) => {
      const next = updater(prev);
      try {
        window.sessionStorage.setItem(PRESETS_DRAFT_KEY, JSON.stringify(next));
      } catch {
        // ignore storage unavailability
      }
      return next;
    });
  }

  function handleSelectTab(nextTab: NavTab) {
    setTab(nextTab);
    if (import.meta.env.DEV) {
      try {
        window.sessionStorage.setItem(DEV_TAB_STORAGE_KEY, nextTab);
      } catch {
        // ignore storage unavailability
      }
    }
  }
  const [remainingMs, setRemainingMs] = useState(() => {
    const init = readInjectedBootstrap();
    if (init?.snapshot.armed && init.snapshot.target_epoch_ms) {
      return Math.max(0, init.snapshot.target_epoch_ms - Date.now());
    }
    return init?.snapshot.remaining_ms ?? 0;
  });
  const revealedRef = useRef(false);
  const wasDocHiddenRef = useRef(
    typeof document !== 'undefined' ? document.visibilityState === 'hidden' : false
  );
  const lastActivityPingRef = useRef(0);

  async function refreshAll() {
    const data = await api.getBootstrap();
    setBoot(data);
    setRemainingMs(data.snapshot.remaining_ms);
    if (data.settings.action_drafts) {
      const fromDb = mergeActionDraftsFromBoot(data.settings.action_drafts);
      setActionDrafts(fromDb);
      try {
        window.sessionStorage.setItem(ACTION_DRAFTS_KEY, JSON.stringify(fromDb));
      } catch {
        // ignore
      }
    }
  }

  useEffect(() => {
    const injected = readInjectedBootstrap();
    if (!injected || import.meta.env.DEV) {
      void refreshAll();
    }

    const onVisibilityChange = () => {
      if (document.visibilityState === 'hidden') {
        wasDocHiddenRef.current = true;
      } else if (document.visibilityState === 'visible' && wasDocHiddenRef.current) {
        wasDocHiddenRef.current = false;
        void api.notifyUiOpened().catch(() => {});
      }
    };
    document.addEventListener('visibilitychange', onVisibilityChange);

    const onUserActivity = (ev: Event) => {
      const target = ev.target as HTMLElement | null;
      if (target?.closest('[data-no-activity-hold="true"]')) return;
      const now = Date.now();
      if (now - lastActivityPingRef.current >= 1200) {
        lastActivityPingRef.current = now;
        void api.notifyUiActivity().catch(() => {});
      }
    };
    window.addEventListener('keydown', onUserActivity, { passive: true });
    window.addEventListener('pointerdown', onUserActivity, { passive: true });

    const unlistenState = listen<SchedulerSnapshot>('scheduleme://state-changed', (ev) => {
      setBoot((prev) => (prev ? { ...prev, snapshot: ev.payload } : prev));
      setRemainingMs(ev.payload.remaining_ms);
      if (!ev.payload.armed) {
        void api.listHistory().then((history) => {
          setBoot((prev) => (prev ? { ...prev, history } : prev));
        });
      }
    });

    const unlistenFocusDone = listen('scheduleme://focus-completed', () => {
      void api.listHistory().then((history) => {
        setBoot((prev) => (prev ? { ...prev, history } : prev));
      });
    });

    const unlistenOta = listen<UpdateStatus>('scheduleme://ota-status', (ev) => {
      if (
        [
          'available',
          'downloading',
          'verifying',
          'patching',
          'ready',
          'installing',
          'restarting',
          'waiting_timer',
          'queued',
        ].includes(ev.payload.state)
      ) {
        setCheckingHold(false);
        if (sidebarHideTimerRef.current !== null) {
          window.clearTimeout(sidebarHideTimerRef.current);
          sidebarHideTimerRef.current = null;
        }
      }
      setBoot((prev) => {
        if (!prev) return prev;
        const incoming = ev.payload;
        const cur = prev.update_status;
        if (
          incoming.state === 'downloading' &&
          cur.state === 'downloading' &&
          cur.latest_version === incoming.latest_version
        ) {
          const prevPct = typeof cur.progress_pct === 'number' ? cur.progress_pct : 0;
          const nextPct = typeof incoming.progress_pct === 'number' ? incoming.progress_pct : 0;
          if (nextPct < prevPct) {
            return {
              ...prev,
              version: incoming.current_version || prev.version,
              update_status: { ...incoming, progress_pct: prevPct },
            };
          }
        }
        return {
          ...prev,
          version: incoming.current_version || prev.version,
          update_status: incoming,
        };
      });
    });

    const unlistenOtaProgress = listen<{
      downloaded_bytes: number;
      total_bytes: number;
      percentage: number;
      speed: string;
      stage: string;
    }>('scheduleme://ota-progress', (ev) => {
      setBoot((prev) => {
        if (!prev) return prev;
        const cur = prev.update_status;
        if (ev.payload.stage !== 'downloading') return prev;
        const prevPct = cur.state === 'downloading' && typeof cur.progress_pct === 'number' ? cur.progress_pct : 0;
        const nextPct = Math.max(prevPct, ev.payload.percentage);
        if (cur.state === 'downloading' && nextPct === prevPct) {
          return prev;
        }
        return {
          ...prev,
          update_status: {
            ...cur,
            state: 'downloading',
            progress_pct: nextPct,
            speed: ev.payload.speed,
          },
        };
      });
    });

    const unlistenRemote = listen<boolean>('remote-history-updated', () => {
      void api.listRemoteHistory().then((remote_history) => {
        setBoot((prev) => (prev ? { ...prev, remote_history } : prev));
      });
    });

    return () => {
      if (sidebarHideTimerRef.current !== null) {
        window.clearTimeout(sidebarHideTimerRef.current);
      }
      document.removeEventListener('visibilitychange', onVisibilityChange);
      window.removeEventListener('keydown', onUserActivity);
      window.removeEventListener('pointerdown', onUserActivity);
      void unlistenState.then((u) => u());
      void unlistenFocusDone.then((u) => u());
      void unlistenOta.then((u) => u());
      void unlistenOtaProgress.then((u) => u());
      void unlistenRemote.then((u) => u());
    };
  }, []);

  // Reveal native window on the very first painted frame & drop initial boot copy from RAM
  useEffect(() => {
    if (!boot || revealedRef.current) return;
    let cancelled = false;
    requestAnimationFrame(() => {
      if (!cancelled && !revealedRef.current) {
        revealedRef.current = true;
        delete window.__SCHEDULEME_BOOT__;
        void api.showReadyWindow('main');
      }
    });
    return () => {
      cancelled = true;
    };
  }, [boot]);

  // Only tick display countdown while the UI window is open and armed
  useEffect(() => {
    if (!boot?.snapshot.armed || !boot.snapshot.target_epoch_ms) {
      setRemainingMs(0);
      return;
    }
    const targetMs = boot.snapshot.target_epoch_ms;
    setRemainingMs(Math.max(0, targetMs - Date.now()));
    const id = window.setInterval(() => {
      setRemainingMs(Math.max(0, targetMs - Date.now()));
    }, 250);
    return () => window.clearInterval(id);
  }, [boot?.snapshot.armed, boot?.snapshot.target_epoch_ms]);

  const darkMode = Boolean(boot?.settings.dark_mode);
  const focusTabVisible = selectedAction === 'focus' || boot?.snapshot.action === 'focus';

  async function refreshRunningApps(source: 'tab' | 'manual' = 'tab') {
    if (refreshInFlightRef.current) return;
    refreshInFlightRef.current = true;
    const isFullTabLoad = source === 'tab';
    if (isFullTabLoad) {
      setFocusTabLoading(true);
    }
    setAppsRefreshing(true);
    try {
      await withGlobalLoading(isFullTabLoad ? 'Loading Focus' : 'Scanning apps', async () => {
        const [list] = await Promise.all([
          api.listRunningFocusApps(),
          new Promise((r) => window.setTimeout(r, 2000)),
        ]);
        setRunningApps(list);
      });
    } catch {
      // ignore on unsupported environments
    } finally {
      refreshInFlightRef.current = false;
      setAppsRefreshing(false);
      setFocusTabLoading(false);
    }
  }

  useEffect(() => {
    if (focusTabVisible && tab === 'tasks') {
      void refreshRunningApps('tab');
    }
  }, [focusTabVisible, tab]);

  useEffect(() => {
    document.documentElement.classList.toggle('dark', darkMode);
    document.documentElement.style.colorScheme = darkMode ? 'dark' : 'light';
  }, [darkMode]);

  if (!boot) {
    return <div className="w-screen h-screen bg-transparent" />;
  }

  const focusConfig: FocusConfig =
    boot.snapshot.armed && boot.snapshot.action === 'focus' && boot.snapshot.focus
      ? boot.snapshot.focus
      : {
          profile: boot.settings.focus_profile ?? 'watch',
          allowed_apps: boot.settings.saved_focus_apps ?? ['brave.exe'],
          end_action: boot.settings.focus_end_action ?? 'restore_only',
          silence_notifications: true,
          mute_other_audio: true,
          throttle_other_apps: true,
        };

  function handleSelectAction(nextAction: PowerAction) {
    if (!boot || selectedAction === nextAction) return;
    if (nextAction === 'focus') {
      setFocusTabLoading(true);
      setAppsRefreshing(true);
    } else {
      setFocusTabLoading(false);
    }
    setSelectedAction(nextAction);
    if (boot.settings.default_action && boot.settings.default_action !== 'shutdown') {
      const resetDefault: AppSettings = { ...boot.settings, default_action: 'shutdown' };
      setBoot((prev) => (prev ? { ...prev, settings: resetDefault } : prev));
      void api.updateSettings(resetDefault).catch(() => {});
    }
  }

  async function handleUpdateFocusConfig(nextFocus: FocusConfig) {
    if (!boot) return;
    const nextSettings: AppSettings = {
      ...boot.settings,
      saved_focus_apps: nextFocus.allowed_apps,
      focus_profile: nextFocus.profile,
      focus_end_action: nextFocus.end_action,
    };
    setBoot((prev) =>
      prev
        ? {
            ...prev,
            settings: nextSettings,
            snapshot:
              prev.snapshot.armed && prev.snapshot.action === 'focus'
                ? { ...prev.snapshot, focus: nextFocus }
                : prev.snapshot,
          }
        : prev
    );
    if (boot.snapshot.armed && boot.snapshot.action === 'focus') {
      await withGlobalLoading('Updating Focus', async () => {
        const snap = await api.updateActiveFocus(nextFocus);
        setBoot((prev) => (prev ? { ...prev, snapshot: snap } : prev));
      });
    } else {
      void api.updateSettings(nextSettings).catch(() => {});
    }
  }

  async function handleArmDuration(seconds: number, label?: string, presetId?: string) {
    const loadLabel = selectedAction === 'focus' ? 'Starting Focus' : 'Starting timer';
    await withGlobalLoading(loadLabel, async () => {
      const snap =
        selectedAction === 'focus'
          ? await api.scheduleFocusDuration(seconds, focusConfig, label)
          : await api.scheduleDuration(seconds, label, presetId, selectedAction);
      if (presetId && selectedAction !== 'focus') {
        const refreshed = await api.getBootstrap();
        setBoot({
          ...refreshed,
          snapshot: snap,
        });
      } else {
        setBoot((prev) =>
          prev
            ? {
                ...prev,
                snapshot: snap,
              }
            : prev
        );
      }
    });
  }

  async function handleArmClock(hour: number, minute: number) {
    await withGlobalLoading(selectedAction === 'focus' ? 'Starting Focus' : 'Starting timer', async () => {
      const snap =
        selectedAction === 'focus'
          ? await api.scheduleFocusClockTime(hour, minute, focusConfig)
          : await api.scheduleClockTime(hour, minute, selectedAction);
      setBoot((prev) => (prev ? { ...prev, snapshot: snap } : prev));
    });
  }

  async function handleArmExact(epochMs: number, label?: string) {
    await withGlobalLoading(selectedAction === 'focus' ? 'Starting Focus' : 'Starting timer', async () => {
      const snap =
        selectedAction === 'focus'
          ? await api.scheduleFocusExactEpoch(epochMs, focusConfig, label)
          : await api.scheduleExactEpoch(epochMs, label, selectedAction);
      setBoot((prev) => (prev ? { ...prev, snapshot: snap } : prev));
    });
  }

  async function handleCancel() {
    await withGlobalLoading('Stopping', async () => {
      const snap = await api.cancelShutdown();
      setBoot((prev) => (prev ? { ...prev, snapshot: snap } : prev));
    });
  }

  async function handleShutdownNow() {
    const actionToRun: PowerAction = boot?.snapshot.armed
      ? boot.snapshot.action === 'reboot'
        ? 'reboot'
        : boot.snapshot.action === 'focus'
          ? 'focus'
          : 'shutdown'
      : selectedAction;
    await withGlobalLoading('Running', async () => {
      await api.shutdownNow(actionToRun);
      await refreshAll();
    });
  }

  async function handleAddPreset(minutes: number, label?: string) {
    await withGlobalLoading('Saving quick time', async () => {
      const list = await api.addPreset(minutes, label);
      setBoot((prev) => (prev ? { ...prev, presets: list } : prev));
    });
  }

  async function handleDeletePreset(id: string) {
    await withGlobalLoading('Removing quick time', async () => {
      const list = await api.deletePreset(id);
      setBoot((prev) => (prev ? { ...prev, presets: list } : prev));
    });
  }

  async function handleArmPreset(p: PresetItem) {
    await handleArmDuration(p.minutes * 60, p.label, p.id);
    setTab('tasks');
  }

  async function handleUpdateSettings(next: AppSettings) {
    await withGlobalLoading('Saving settings', async () => {
      const saved = await api.updateSettings(next);
      setBoot((prev) =>
        prev
          ? {
              ...prev,
              autostart_registered: saved.autostart_enabled,
              settings: saved,
            }
          : prev
      );
    });
  }

  async function handleCheckUpdates() {
    if (updateBusyRef.current) return;
    updateBusyRef.current = true;
    if (sidebarHideTimerRef.current !== null) {
      window.clearTimeout(sidebarHideTimerRef.current);
      sidebarHideTimerRef.current = null;
    }
    setSidebarResultVisible(true);
    setCheckingHold(true);
    const startedAt = Date.now();
    setBoot((prev) =>
      prev
        ? {
            ...prev,
            update_status: {
              ...prev.update_status,
              state: 'checking',
            },
          }
        : prev
    );
    try {
      const st = await withGlobalLoading('Checking updates', () => api.checkUpdatesNow());
      if (st.state === 'up_to_date' || st.state === 'up-to-date' || st.state === 'error') {
        const remainingCheckBeatMs = Math.max(0, 850 - (Date.now() - startedAt));
        if (remainingCheckBeatMs > 0) {
          await new Promise((resolve) => window.setTimeout(resolve, remainingCheckBeatMs));
        }
      }
      setCheckingHold(false);
      setBoot((prev) =>
        prev
          ? {
              ...prev,
              version: st.current_version || prev.version,
              update_status: st,
            }
          : prev
      );
      if (st.state === 'up_to_date' || st.state === 'up-to-date' || st.state === 'error') {
        sidebarHideTimerRef.current = window.setTimeout(() => {
          setSidebarResultVisible(false);
          sidebarHideTimerRef.current = null;
        }, st.state === 'error' ? 4200 : 3500);
      }
    } catch (err) {
      const remainingCheckBeatMs = Math.max(0, 850 - (Date.now() - startedAt));
      if (remainingCheckBeatMs > 0) {
        await new Promise((resolve) => window.setTimeout(resolve, remainingCheckBeatMs));
      }
      setCheckingHold(false);
      const msg = err instanceof Error ? err.message : String(err || 'Could not check updates.');
      setBoot((prev) =>
        prev
          ? {
              ...prev,
              update_status: {
                ...prev.update_status,
                state: 'error',
                message: msg,
                checked_epoch_ms: Date.now(),
              },
            }
          : prev
      );
      sidebarHideTimerRef.current = window.setTimeout(() => {
        setSidebarResultVisible(false);
        sidebarHideTimerRef.current = null;
      }, 4200);
    } finally {
      updateBusyRef.current = false;
    }
  }

  async function handleDeleteHistoryItem(id: string) {
    await withGlobalLoading('Updating history', async () => {
      const history = await api.deleteHistoryItem(id);
      setBoot((prev) => (prev ? { ...prev, history } : prev));
    });
  }

  async function handleClearHistory() {
    await withGlobalLoading('Clearing history', async () => {
      const history = await api.clearHistory();
      setBoot((prev) => (prev ? { ...prev, history } : prev));
    });
  }

  async function handleClearRemoteHistory() {
    await withGlobalLoading('Clearing remote history', async () => {
      const remote_history = await api.clearRemoteHistory();
      setBoot((prev) => (prev ? { ...prev, remote_history } : prev));
    });
  }

  async function handleWipeAllData() {
    for (const act of ['shutdown', 'reboot', 'focus'] as PowerAction[]) {
      const t = draftSaveTimersRef.current[act];
      if (t !== null) {
        window.clearTimeout(t);
        draftSaveTimersRef.current[act] = null;
      }
    }
    await withGlobalLoading('Wiping data', async () => {
      const fresh = await api.wipeAllLocalData();
      setBoot(fresh);
      setRemainingMs(fresh.snapshot.remaining_ms);
      const resetDrafts = createDefaultActionDrafts();
      const resetPresets = createDefaultPresetsDraft();
      setSelectedAction('shutdown');
      setActionDrafts(resetDrafts);
      setPresetsDraft(resetPresets);
      try {
        window.sessionStorage.removeItem(ACTION_DRAFTS_KEY);
        window.sessionStorage.removeItem(PRESETS_DRAFT_KEY);
      } catch {
        // ignore storage unavailability
      }
    });
  }

  async function handleUninstall() {
    await api.launchUninstall();
  }

  const effectiveUpdateStatus: UpdateStatus =
    checkingHold && ['idle', 'checking', 'up_to_date', 'error'].includes(boot.update_status.state)
      ? { ...boot.update_status, state: 'checking' }
      : boot.update_status;

  return (
    <HoverTipProvider enabled={Boolean(boot.settings.show_hover_tips)}>
      <div
        className={`w-full h-full box-border flex border overflow-hidden ${
          darkMode
            ? 'bg-zinc-950 border-zinc-800 text-zinc-100'
            : 'bg-white border-zinc-200 text-zinc-950'
        }`}
      >
      <Sidebar
        activeTab={tab}
        onSelectTab={handleSelectTab}
        snapshot={boot.snapshot}
        version={boot.version}
        updateStatus={effectiveUpdateStatus}
        showResultStage={sidebarResultVisible}
        darkMode={darkMode}
        onToggleDark={() =>
          void handleUpdateSettings({
            ...boot.settings,
            dark_mode: !boot.settings.dark_mode,
          })
        }
        onCheckUpdates={() => void handleCheckUpdates()}
      />

      <main className="flex-1 h-full flex flex-col min-w-0">
        <div
          {...(import.meta.env.DEV ? { 'data-tauri-drag-region': '' } : {})}
          className={`h-8 px-4 flex items-center justify-between shrink-0 select-none ${
            import.meta.env.DEV ? 'cursor-grab active:cursor-grabbing' : ''
          }`}
        >
          <GlobalLoader
            visible={loadingTasks.length > 0}
            label={loadingTasks[loadingTasks.length - 1]?.label ?? 'Loading'}
            darkMode={darkMode}
          />
          <HoverTip
            tip="Close to system tray (timers keep running quietly)."
            darkMode={darkMode}
            side="bottom"
            align="right"
          >
            <button
              type="button"
              aria-label="Close to tray"
              onClick={() => void api.closeToTray()}
              className={`p-1 cursor-pointer ${
                darkMode ? 'text-zinc-400 hover:text-white' : 'text-zinc-400 hover:text-black'
              }`}
            >
              <X className="w-4 h-4 stroke-[1.8]" />
            </button>
          </HoverTip>
        </div>

        <div data-testid="main-scroll" className="flex-1 overflow-y-auto px-7 pb-4">
          {tab === 'tasks' && (
            <ShutdownView
              snapshot={boot.snapshot}
              remainingMs={remainingMs}
              presets={boot.presets}
              darkMode={darkMode}
              selectedAction={selectedAction}
              onSelectAction={handleSelectAction}
              focusConfig={focusConfig}
              runningApps={runningApps}
              appsRefreshing={appsRefreshing}
              focusTabLoading={focusTabLoading}
              onRefreshRunningApps={() => void refreshRunningApps('manual')}
              onUpdateFocusConfig={(next) => void handleUpdateFocusConfig(next)}
              draft={actionDrafts[selectedAction]}
              onDraftChange={updateActiveActionDraft}
              onArmDuration={handleArmDuration}
              onArmClock={handleArmClock}
              onArmExact={handleArmExact}
              onCancel={handleCancel}
              onShutdownNow={handleShutdownNow}
            />
          )}

          {tab === 'presets' && (
            <PresetsView
              presets={boot.presets}
              darkMode={darkMode}
              draft={presetsDraft}
              onDraftChange={updatePresetsDraft}
              onAddPreset={handleAddPreset}
              onDeletePreset={handleDeletePreset}
              onArmPreset={handleArmPreset}
            />
          )}

          {tab === 'history' && (
            <HistoryView
              history={boot.history ?? []}
              darkMode={darkMode}
              onDeleteEntry={handleDeleteHistoryItem}
              onClearAll={handleClearHistory}
            />
          )}

          {tab === 'remote' && (
            <RemoteTaskView
              remoteHistory={boot.remote_history ?? []}
              deviceName={boot.device_name}
              darkMode={darkMode}
              onClearAll={handleClearRemoteHistory}
            />
          )}

          {tab === 'settings' && (
            <SettingsView
              settings={boot.settings}
              autostartRegistered={boot.autostart_registered}
              darkMode={darkMode}
              onUpdateSettings={handleUpdateSettings}
              onWipeAllData={handleWipeAllData}
              onUninstall={handleUninstall}
            />
          )}
        </div>
      </main>
      </div>
    </HoverTipProvider>
  );
}

export default function App() {
  const params = new URLSearchParams(window.location.search);
  const view = params.get('view');
  if (view === 'warning') {
    return <WarningPopup />;
  }
  return <MainApp />;
}

