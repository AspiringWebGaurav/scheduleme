import { invoke } from '@tauri-apps/api/core';
import type {
  AppBootstrap,
  AppSettings,
  FocusConfig,
  HistoryItem,
  PowerAction,
  PresetItem,
  RemoteCommandRecord,
  RunningAppInfo,
  SchedulerSnapshot,
  ShutdownDraft,
  UpdateStatus,
} from './types';

export function readInjectedBootstrap(): AppBootstrap | null {
  return typeof window !== 'undefined' && window.__SCHEDULEME_BOOT__
    ? window.__SCHEDULEME_BOOT__
    : null;
}

export const api = {
  getBootstrap: () => invoke<AppBootstrap>('get_bootstrap'),
  showReadyWindow: (label: 'main' | 'warning') =>
    invoke<void>('show_ready_window', { label }),
  scheduleDuration: (
    seconds: number,
    label?: string,
    presetId?: string,
    action?: PowerAction
  ) =>
    invoke<SchedulerSnapshot>('schedule_duration', {
      seconds,
      label: label ?? null,
      presetId: presetId ?? null,
      action: action ?? null,
    }),
  scheduleClockTime: (hour: number, minute: number, action?: PowerAction) =>
    invoke<SchedulerSnapshot>('schedule_clock_time', {
      hour,
      minute,
      action: action ?? null,
    }),
  scheduleExactEpoch: (targetEpochMs: number, label?: string, action?: PowerAction) =>
    invoke<SchedulerSnapshot>('schedule_exact_epoch', {
      targetEpochMs,
      label: label ?? null,
      action: action ?? null,
    }),
  listRunningFocusApps: () => invoke<RunningAppInfo[]>('list_running_focus_apps'),
  scheduleFocusDuration: (seconds: number, focus: FocusConfig, label?: string) =>
    invoke<SchedulerSnapshot>('schedule_focus_duration', {
      seconds,
      label: label ?? null,
      focus,
    }),
  scheduleFocusClockTime: (hour: number, minute: number, focus: FocusConfig) =>
    invoke<SchedulerSnapshot>('schedule_focus_clock_time', {
      hour,
      minute,
      focus,
    }),
  scheduleFocusExactEpoch: (targetEpochMs: number, focus: FocusConfig, label?: string) =>
    invoke<SchedulerSnapshot>('schedule_focus_exact_epoch', {
      targetEpochMs,
      label: label ?? null,
      focus,
    }),
  updateActiveFocus: (focus: FocusConfig) =>
    invoke<SchedulerSnapshot>('update_active_focus', { focus }),
  cancelShutdown: () => invoke<SchedulerSnapshot>('cancel_shutdown'),
  shutdownNow: (action?: PowerAction) =>
    invoke<boolean>('shutdown_now', { action: action ?? null }),
  addPreset: (minutes: number, label?: string) =>
    invoke<PresetItem[]>('add_preset', { minutes, label: label ?? null }),
  deletePreset: (id: string) => invoke<PresetItem[]>('delete_preset', { id }),
  listHistory: () => invoke<HistoryItem[]>('list_history'),
  deleteHistoryItem: (id: string) => invoke<HistoryItem[]>('delete_history_item', { id }),
  clearHistory: () => invoke<HistoryItem[]>('clear_history'),
  listRemoteHistory: () => invoke<RemoteCommandRecord[]>('list_remote_history'),
  clearRemoteHistory: () => invoke<RemoteCommandRecord[]>('clear_remote_history'),
  wipeAllLocalData: () => invoke<AppBootstrap>('wipe_all_local_data'),
  updateSettings: (settings: AppSettings) =>
    invoke<AppSettings>('update_settings', { settings }),
  saveModeDraft: (action: PowerAction, draft: ShutdownDraft) =>
    invoke<AppSettings>('save_mode_draft', { action, draft }),
  launchUninstall: () => invoke<void>('launch_uninstall'),
  checkUpdatesNow: () => invoke<UpdateStatus>('check_updates_now'),
  notifyUiOpened: () => invoke<void>('notify_ui_opened'),
  notifyUiActivity: () => invoke<void>('notify_ui_activity'),
  closeToTray: () => invoke<void>('close_to_tray'),
};

export function formatCountdown(ms: number): string {
  const totalSecs = Math.max(0, Math.ceil(ms / 1000));
  const hrs = Math.floor(totalSecs / 3600);
  const mins = Math.floor((totalSecs % 3600) / 60);
  const secs = totalSecs % 60;
  return [hrs, mins, secs].map((n) => String(n).padStart(2, '0')).join(':');
}

export function formatClockTarget(epochMs: number): string {
  const d = new Date(epochMs);
  return d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

