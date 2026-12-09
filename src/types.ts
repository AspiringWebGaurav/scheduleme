export type PowerAction = 'shutdown' | 'reboot' | 'focus';

export type FocusProfile = 'watch' | 'battery';

export type FocusEndAction = 'restore_only' | 'sleep' | 'shutdown' | 'reboot';

export interface FocusConfig {
  profile: FocusProfile;
  allowed_apps: string[];
  end_action: FocusEndAction;
  silence_notifications: boolean;
  mute_other_audio: boolean;
  throttle_other_apps: boolean;
}

export interface FocusLiveStats {
  active: boolean;
  profile: FocusProfile;
  allowed_apps: string[];
  muted_audio_count: number;
  throttled_process_count: number;
  boosted_process_count: number;
  notifications_silenced: boolean;
}

export interface RunningAppInfo {
  exe_name: string;
  display_name: string;
  pid_count: number;
  is_running?: boolean;
}

export type ActionDrafts = Record<PowerAction, ShutdownDraft>;

export interface AppSettings {
  autostart_enabled: boolean;
  dark_mode: boolean;
  warning_seconds: number;
  show_hover_tips?: boolean;
  default_action?: PowerAction;
  saved_focus_apps?: string[];
  focus_profile?: FocusProfile;
  focus_end_action?: FocusEndAction;
  action_drafts?: Partial<ActionDrafts>;
}

export interface PresetItem {
  id: string;
  label: string;
  minutes: number;
  use_count: number;
  last_used_ms: number;
}

export interface SchedulerSnapshot {
  armed: boolean;
  target_epoch_ms: number | null;
  created_epoch_ms: number | null;
  total_ms: number | null;
  remaining_ms: number;
  in_warning: boolean;
  warning_seconds: number;
  label: string | null;
  source: string | null;
  action?: PowerAction | null;
  focus?: FocusConfig | null;
  focus_stats?: FocusLiveStats | null;
  dry_run_mode: boolean;
}

export interface UpdateStatus {
  state: string;
  current_version: string;
  latest_version: string | null;
  progress_pct?: number | null;
  speed?: string | null;
  notes: string | null;
  message: string | null;
  checked_epoch_ms: number | null;
}

export interface HistoryItem {
  id: string;
  started_epoch_ms: number;
  ended_epoch_ms: number;
  duration_seconds: number;
  planned_minutes: number;
  label: string;
  source: string;
  status: 'completed' | 'cancelled' | string;
  action?: PowerAction;
}

export interface RemoteCommandRecord {
  id: string;
  action: string;
  delay_minutes: number;
  status: 'armed' | 'completed' | 'cancelled' | 'expired' | string;
  received_epoch_ms: number;
  executed_epoch_ms: number | null;
  message: string;
}

export interface AppBootstrap {
  version: string;
  device_name: string;
  autostart_registered: boolean;
  settings: AppSettings;
  presets: PresetItem[];
  history: HistoryItem[];
  remote_history: RemoteCommandRecord[];
  snapshot: SchedulerSnapshot;
  update_status: UpdateStatus;
}

export type NavTab = 'tasks' | 'presets' | 'history' | 'remote' | 'settings';

export type ShutdownInputMode = 'countdown' | 'clock' | 'datetime';

export interface ShutdownDraft {
  mode: ShutdownInputMode;
  hours: string;
  minutes: string;
  seconds: string;
  clockTime: string;
  dateTime: string;
}

export interface PresetsDraft {
  minutes: string;
  label: string;
}

