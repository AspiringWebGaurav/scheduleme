use crate::db::{
    next_history_id, ActiveTimer, FocusConfig, FocusEndAction, FocusProfile, HistoryItem,
    PowerAction, ScheduleDb,
};
use crate::focus::{self, FocusLiveStats};
use crate::guardian;
use crate::os_runtime;
use crate::power;
use crate::tray;
use crate::windows_ui;
use serde::Serialize;
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;

pub const PAST_TIME_ERROR: &str = "Pick a future time";

#[derive(Debug, Clone, Serialize)]
pub struct SchedulerSnapshot {
    pub armed: bool,
    pub target_epoch_ms: Option<u64>,
    pub created_epoch_ms: Option<u64>,
    pub total_ms: Option<u64>,
    pub remaining_ms: u64,
    pub in_warning: bool,
    pub warning_seconds: u32,
    pub label: Option<String>,
    pub source: Option<String>,
    pub action: Option<PowerAction>,
    pub focus: Option<FocusConfig>,
    pub focus_stats: Option<FocusLiveStats>,
    pub dry_run_mode: bool,
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn validate_future_target(target_epoch_ms: u64, now_ms: u64) -> Result<(), String> {
    if target_epoch_ms <= now_ms {
        return Err(PAST_TIME_ERROR.to_string());
    }
    Ok(())
}

/// Converts today's local `hour:minute:second` to UTC Unix epoch milliseconds using Win32 TZ APIs.
#[cfg(target_os = "windows")]
pub fn resolve_today_clock_epoch_ms(hour: u16, minute: u16, second: u16) -> Result<u64, String> {
    if hour > 23 || minute > 59 || second > 59 {
        return Err("Pick a valid clock time".to_string());
    }

    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    use windows_sys::Win32::System::Time::{
        SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime,
    };

    unsafe {
        let mut local_st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut local_st);
        local_st.wHour = hour;
        local_st.wMinute = minute;
        local_st.wSecond = second;
        local_st.wMilliseconds = 0;

        let mut utc_st: SYSTEMTIME = std::mem::zeroed();
        if TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local_st, &mut utc_st) == 0 {
            return Err("Could not resolve local clock time".to_string());
        }

        let mut ft: FILETIME = std::mem::zeroed();
        if SystemTimeToFileTime(&utc_st, &mut ft) == 0 {
            return Err("Could not convert clock time".to_string());
        }

        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        // Windows FILETIME epoch (1601-01-01) -> Unix epoch (1970-01-01) delta in 100ns ticks
        const EPOCH_DIFF_TICKS: u64 = 116_444_736_000_000_000;
        let unix_ticks = ticks.saturating_sub(EPOCH_DIFF_TICKS);
        Ok(unix_ticks / 10_000)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn resolve_today_clock_epoch_ms(_hour: u16, _minute: u16, _second: u16) -> Result<u64, String> {
    Err("Windows clock resolution unavailable".to_string())
}

#[derive(Clone)]
pub struct SchedulerEngine {
    db: ScheduleDb,
    state: Arc<Mutex<Option<ActiveTimer>>>,
    warning_active: Arc<Mutex<bool>>,
    notify: Arc<Notify>,
}

impl SchedulerEngine {
    pub fn new(db: ScheduleDb, initial_timer: Option<ActiveTimer>) -> Self {
        if let Some(ref t) = initial_timer {
            let keep_display = t.action.is_focus()
                && t.focus
                    .as_ref()
                    .map(|f| f.profile == FocusProfile::Watch)
                    .unwrap_or(true);
            power::set_system_awake_with_display(true, keep_display);
        }
        Self {
            db,
            state: Arc::new(Mutex::new(initial_timer)),
            warning_active: Arc::new(Mutex::new(false)),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn snapshot(&self) -> SchedulerSnapshot {
        let now = now_epoch_ms();
        let settings = self.db.get_settings().unwrap_or_default();
        let timer_opt = self.state.lock().unwrap().clone();
        let in_warn = *self.warning_active.lock().unwrap();

        match timer_opt {
            Some(t) if t.target_epoch_ms > now => {
                let rem = t.target_epoch_ms - now;
                let warn_ms = (settings.warning_seconds as u64) * 1000;
                let has_power_end = t
                    .focus
                    .as_ref()
                    .map(|f| f.end_action != FocusEndAction::RestoreOnly)
                    .unwrap_or(true);
                let focus_stats = if t.action.is_focus() {
                    Some(focus::get_live_stats())
                } else {
                    None
                };
                SchedulerSnapshot {
                    armed: true,
                    target_epoch_ms: Some(t.target_epoch_ms),
                    created_epoch_ms: Some(t.created_epoch_ms),
                    total_ms: Some(t.total_ms),
                    remaining_ms: rem,
                    in_warning: has_power_end && (in_warn || rem <= warn_ms),
                    warning_seconds: settings.warning_seconds,
                    label: Some(t.label),
                    source: Some(t.source),
                    action: Some(t.action),
                    focus: t.focus,
                    focus_stats,
                    dry_run_mode: power::is_dry_run_mode(),
                }
            }
            _ => SchedulerSnapshot {
                armed: false,
                target_epoch_ms: None,
                created_epoch_ms: None,
                total_ms: None,
                remaining_ms: 0,
                in_warning: false,
                warning_seconds: settings.warning_seconds,
                label: None,
                source: None,
                action: None,
                focus: None,
                focus_stats: None,
                dry_run_mode: power::is_dry_run_mode(),
            },
        }
    }

    pub fn arm_seconds(
        &self,
        app: Option<&AppHandle>,
        seconds: u64,
        label: String,
        source: String,
        action: PowerAction,
    ) -> Result<SchedulerSnapshot, String> {
        if seconds == 0 {
            return Err(PAST_TIME_ERROR.to_string());
        }
        let now = now_epoch_ms();
        let delta_ms = seconds.saturating_mul(1000);
        let target = now.saturating_add(delta_ms);
        self.arm_target_epoch_ms(app, target, now, delta_ms, label, source, action)
    }

    /// Arms an immediate Shutdown or Reboot using the configured safety warning popup duration
    /// so accidental tray clicks can be cancelled cleanly before power-off/restart runs.
    pub fn arm_warning_now(
        &self,
        app: Option<&AppHandle>,
        action: PowerAction,
    ) -> Result<SchedulerSnapshot, String> {
        let settings = self.db.get_settings().unwrap_or_default();
        let warn_secs = (settings.warning_seconds as u64).max(5);
        let target_action = if action.is_reboot() {
            PowerAction::Reboot
        } else {
            PowerAction::Shutdown
        };
        let label = match target_action {
            PowerAction::Reboot => "Restart now".to_string(),
            _ => "Shut down now".to_string(),
        };
        self.arm_seconds(app, warn_secs, label, "tray".to_string(), target_action)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn arm_target_epoch_ms(
        &self,
        app: Option<&AppHandle>,
        target_epoch_ms: u64,
        now_ms: u64,
        total_ms: u64,
        label: String,
        source: String,
        action: PowerAction,
    ) -> Result<SchedulerSnapshot, String> {
        let focus_opt = if action.is_focus() {
            Some(FocusConfig::default())
        } else {
            None
        };
        self.arm_timer_inner(
            app,
            target_epoch_ms,
            now_ms,
            total_ms,
            label,
            source,
            action,
            focus_opt,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn arm_focus_target(
        &self,
        app: Option<&AppHandle>,
        target_epoch_ms: u64,
        now_ms: u64,
        total_ms: u64,
        label: String,
        source: String,
        focus: FocusConfig,
    ) -> Result<SchedulerSnapshot, String> {
        self.arm_timer_inner(
            app,
            target_epoch_ms,
            now_ms,
            total_ms,
            label,
            source,
            PowerAction::Focus,
            Some(focus),
        )
    }

    pub fn update_active_focus(
        &self,
        app: Option<&AppHandle>,
        focus: FocusConfig,
    ) -> Result<SchedulerSnapshot, String> {
        {
            let mut guard = self.state.lock().unwrap();
            let Some(ref mut cur) = *guard else {
                return Err("No active Focus session to update".to_string());
            };
            if !cur.action.is_focus() {
                return Err("Current timer is not a Focus session".to_string());
            }
            cur.focus = Some(focus.clone());
            self.db.set_active_timer(cur)?;
        }
        let keep_display = focus.profile == FocusProfile::Watch;
        power::set_system_awake_with_display(true, keep_display);
        let _ = focus::apply_or_refresh_focus(&focus);
        let snap = self.snapshot();
        if let Some(handle) = app {
            tray::sync_tray_with_snapshot(handle, &snap);
            let _ = handle.emit("scheduleme://state-changed", &snap);
        }
        self.notify.notify_one();
        Ok(snap)
    }

    #[allow(clippy::too_many_arguments)]
    fn arm_timer_inner(
        &self,
        app: Option<&AppHandle>,
        target_epoch_ms: u64,
        now_ms: u64,
        total_ms: u64,
        label: String,
        source: String,
        action: PowerAction,
        focus: Option<FocusConfig>,
    ) -> Result<SchedulerSnapshot, String> {
        validate_future_target(target_epoch_ms, now_ms)?;

        // Restore any previous Focus session cleanly before switching/replacing task
        let had_focus = {
            let guard = self.state.lock().unwrap();
            guard.as_ref().is_some_and(|t| t.action.is_focus())
        };
        if had_focus && !action.is_focus() {
            focus::restore_focus();
        }

        let timer = ActiveTimer {
            target_epoch_ms,
            created_epoch_ms: now_ms,
            total_ms: total_ms.max(target_epoch_ms.saturating_sub(now_ms)),
            label,
            source,
            action,
            focus: focus.clone(),
        };

        // Single active timer at a time: replaces any previous armed timer cleanly
        self.db.set_active_timer(&timer)?;
        {
            let mut guard = self.state.lock().unwrap();
            *guard = Some(timer);
        }
        {
            let mut w = self.warning_active.lock().unwrap();
            *w = false;
        }

        if let Some(ref f_cfg) = focus {
            let keep_display = f_cfg.profile == FocusProfile::Watch;
            power::set_system_awake_with_display(true, keep_display);
            let _ = focus::apply_or_refresh_focus(f_cfg);
        } else {
            power::set_system_awake_guard(true);
        }
        self.notify.notify_one();

        let snap = self.snapshot();
        {
            let mut w = self.warning_active.lock().unwrap();
            *w = snap.in_warning;
        }
        if let Some(handle) = app {
            if snap.in_warning {
                windows_ui::open_warning_window(handle);
            } else {
                windows_ui::close_warning_window(handle);
            }
            tray::sync_tray_with_snapshot(handle, &snap);
            let _ = handle.emit("scheduleme://state-changed", &snap);
            crate::remote_control::notify_lifecycle_event();
            let _ = os_runtime::apply_adaptive_policy(
                handle,
                windows_ui::is_any_ui_visible(handle),
                snap.armed,
                snap.in_warning,
            );
        }
        Ok(snap)
    }

    pub fn is_armed(&self) -> bool {
        self.state.lock().unwrap().is_some()
    }

    /// Clears active timer state from RAM & DB, restores any active Focus state, logs history, and reclaims RAM.
    fn clear_task_state_and_ram(
        &self,
        app: Option<&AppHandle>,
        outcome_status: &str,
        fallback_action: Option<PowerAction>,
    ) -> Result<(SchedulerSnapshot, PowerAction, Option<FocusConfig>, Option<String>), String> {
        let prev_timer = {
            let mut guard = self.state.lock().unwrap();
            guard.take()
        };
        {
            let mut w = self.warning_active.lock().unwrap();
            *w = false;
        }

        if prev_timer.as_ref().is_some_and(|t| t.action.is_focus()) {
            focus::restore_focus();
        }

        self.db.clear_active_timer()?;

        let executed_action = prev_timer
            .as_ref()
            .map(|t| t.action)
            .or(fallback_action)
            .unwrap_or(PowerAction::Shutdown);
        let prev_focus = prev_timer.as_ref().and_then(|t| t.focus.clone());

        let now = now_epoch_ms();
        let mut remote_cmd_id = None;
        if let Some(t) = prev_timer {
            let secs = t.total_ms.div_ceil(1000).max(1);
            let mins = secs.div_ceil(60) as u32;
            remote_cmd_id = t.source.strip_prefix("remote_gpops:").map(|s| s.to_string());
            let _ = self.db.record_history(&HistoryItem {
                id: next_history_id(now),
                started_epoch_ms: t.created_epoch_ms,
                ended_epoch_ms: now,
                duration_seconds: secs,
                planned_minutes: mins,
                label: t.label,
                source: t.source,
                status: outcome_status.to_string(),
                action: t.action,
            });
        } else if outcome_status == "completed" {
            let _ = self.db.record_history(&HistoryItem {
                id: next_history_id(now),
                started_epoch_ms: now,
                ended_epoch_ms: now,
                duration_seconds: 0,
                planned_minutes: 0,
                label: "Immediate".to_string(),
                source: "now".to_string(),
                status: "completed".to_string(),
                action: executed_action,
            });
        }

        power::set_system_awake_guard(false);
        self.notify.notify_one();

        let snap = self.snapshot();
        if let Some(handle) = app {
            windows_ui::close_warning_window(handle);
            tray::sync_tray_with_snapshot(handle, &snap);
            let _ = handle.emit("scheduleme://state-changed", &snap);
            crate::ota::notify_scheduler_idle(handle);
            let ui_vis = windows_ui::is_any_ui_visible(handle);
            if !ui_vis {
                windows_ui::trim_hidden_main_memory(handle);
            }
            let _ = os_runtime::apply_adaptive_policy(handle, ui_vis, false, false);
        } else {
            power::clear_completed_task_memory();
        }
        Ok((snap, executed_action, prev_focus, remote_cmd_id))
    }

    pub fn cancel(&self, app: Option<&AppHandle>) -> Result<SchedulerSnapshot, String> {
        let (snap, _, _, remote_cmd_id) = self.clear_task_state_and_ram(app, "cancelled", None)?;
        if let Some(cmd_id) = remote_cmd_id {
            crate::remote_control::notify_remote_timer_finished(
                app,
                &self.db,
                self,
                &cmd_id,
                "cancelled",
                false,
                None,
            );
        }
        if app.is_some() {
            crate::remote_control::notify_lifecycle_event();
        }
        Ok(snap)
    }

    pub fn trigger_now(
        &self,
        app: Option<&AppHandle>,
        requested_action: Option<PowerAction>,
    ) -> Result<bool, String> {
        let (_snap, actual_action, prev_focus, remote_cmd_id) =
            self.clear_task_state_and_ram(app, "completed", requested_action)?;

        let will_power_off = !power::is_dry_run_mode()
            && match actual_action {
                PowerAction::Focus => matches!(
                    prev_focus.as_ref().map(|f| f.end_action).unwrap_or_default(),
                    FocusEndAction::Shutdown | FocusEndAction::Reboot
                ),
                PowerAction::Shutdown | PowerAction::Reboot => true,
            };

        if will_power_off {
            if let Some(ref cmd_id) = remote_cmd_id {
                crate::remote_control::notify_remote_timer_finished(
                    app,
                    &self.db,
                    self,
                    cmd_id,
                    "completed",
                    true,
                    None,
                );
            }
        }

        let exec_res = match actual_action {
            PowerAction::Focus => match prev_focus.map(|f| f.end_action).unwrap_or_default() {
                FocusEndAction::RestoreOnly => Ok(false),
                FocusEndAction::Sleep => power::execute_windows_sleep(),
                FocusEndAction::Shutdown => power::execute_windows_power_action(PowerAction::Shutdown),
                FocusEndAction::Reboot => power::execute_windows_power_action(PowerAction::Reboot),
            },
            other => power::execute_windows_power_action(other),
        };

        let ran_real = match exec_res {
            Ok(ran) => ran,
            Err(e) => {
                if let Some(ref cmd_id) = remote_cmd_id {
                    crate::remote_control::notify_remote_timer_finished(
                        app,
                        &self.db,
                        self,
                        cmd_id,
                        "cancelled",
                        false,
                        Some(&format!("Power action failed: {}", e)),
                    );
                }
                if app.is_some() {
                    crate::remote_control::notify_lifecycle_event();
                }
                return Err(e);
            }
        };

        if !will_power_off {
            if let Some(ref cmd_id) = remote_cmd_id {
                crate::remote_control::notify_remote_timer_finished(
                    app,
                    &self.db,
                    self,
                    cmd_id,
                    "completed",
                    false,
                    None,
                );
            }
            if app.is_some() {
                crate::remote_control::notify_lifecycle_event();
            }
        }

        if let Some(handle) = app {
            if actual_action.is_focus() {
                let _ = handle.emit("scheduleme://focus-completed", ran_real);
            } else {
                let _ = handle.emit("scheduleme://shutdown-executed", ran_real);
            }
        }
        Ok(ran_real)
    }

    pub fn wake(&self) {
        self.notify.notify_one();
    }

    /// Lock-free / bounded mutex check used by the out-of-process health probe to verify zero deadlock.
    pub fn health_check(&self) -> bool {
        self.state.try_lock().is_ok() && self.warning_active.try_lock().is_ok()
    }

    /// Reconciles active timer against UTC wall-clock after Windows Sleep/Hibernate resume or clock change.
    pub fn reconcile_after_resume(&self, app: &AppHandle) {
        self.reconcile_after_resume_with_now(Some(app), now_epoch_ms());
    }

    pub fn reconcile_after_resume_with_now(&self, app: Option<&AppHandle>, now: u64) {
        let timer_opt = self.state.lock().unwrap().clone();
        let Some(timer) = timer_opt else {
            return;
        };

        if timer.target_epoch_ms <= now {
            let overdue_ms = now.saturating_sub(timer.target_epoch_ms);
            if overdue_ms > 60_000 {
                // Deadline passed long ago while system was suspended -> clear safely rather than surprising user on wake
                if let Ok((_, _, _, Some(cmd_id))) =
                    self.clear_task_state_and_ram(app, "missed_sleep", None)
                {
                    crate::remote_control::notify_remote_timer_finished(
                        app,
                        &self.db,
                        self,
                        &cmd_id,
                        "cancelled",
                        false,
                        Some("Missed deadline while PC was asleep"),
                    );
                }
                if app.is_some() {
                    crate::remote_control::notify_lifecycle_event();
                }
                return;
            }
        }

        if let Some(handle) = app {
            let snap = self.snapshot();
            tray::sync_tray_with_snapshot(handle, &snap);
            let _ = handle.emit("scheduleme://state-changed", &snap);
        }
        self.wake();
    }

    /// Kernel WaitableTimer helper aligned with Windows UTC clock (wakes instantly on deadline or rearm/cancel).
    #[cfg(target_os = "windows")]
    fn spawn_kernel_deadline_bridge(
        notify: Arc<Notify>,
        next_deadline_ms: Arc<AtomicU64>,
        rearm_event_handle: Arc<AtomicIsize>,
    ) {
        use windows_sys::Win32::Foundation::{
            CloseHandle, FALSE, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        };
        use windows_sys::Win32::System::Threading::{
            CancelWaitableTimer, CreateEventW, CreateWaitableTimerExW, SetWaitableTimer,
            WaitForMultipleObjects, WaitForSingleObject, INFINITE,
        };

        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
        const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
        const EPOCH_DIFF_TICKS: u64 = 116_444_736_000_000_000;

        let ev = unsafe { CreateEventW(std::ptr::null(), FALSE, FALSE, std::ptr::null()) };
        if ev.is_null() || ev == INVALID_HANDLE_VALUE {
            return;
        }
        let ev_raw = ev as usize;
        rearm_event_handle.store(ev as isize, Ordering::SeqCst);

        std::thread::Builder::new()
            .name("scheduleme-kernel-timer".to_string())
            .stack_size(128 * 1024)
            .spawn(move || unsafe {
                let ev = ev_raw as HANDLE;
                let mut h_timer = CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                );
                if h_timer.is_null() || h_timer == INVALID_HANDLE_VALUE {
                    h_timer = CreateWaitableTimerExW(
                        std::ptr::null(),
                        std::ptr::null(),
                        0,
                        TIMER_ALL_ACCESS,
                    );
                }
                if h_timer.is_null() || h_timer == INVALID_HANDLE_VALUE {
                    let _ = CloseHandle(ev);
                    return;
                }

                loop {
                    if guardian::is_clean_exit_requested() {
                        break;
                    }
                    let target_ms = next_deadline_ms.load(Ordering::SeqCst);
                    if target_ms == u64::MAX {
                        let _ = CancelWaitableTimer(h_timer);
                        let _ = WaitForSingleObject(ev, INFINITE);
                        continue;
                    }

                    let utc_ticks = target_ms
                        .saturating_mul(10_000)
                        .saturating_add(EPOCH_DIFF_TICKS) as i64;
                    let ft = FILETIME {
                        dwLowDateTime: (utc_ticks as u64 & 0xFFFF_FFFF) as u32,
                        dwHighDateTime: ((utc_ticks as u64) >> 32) as u32,
                    };
                    let due_i64: i64 =
                        ((ft.dwHighDateTime as i64) << 32) | (ft.dwLowDateTime as i64 & 0xFFFF_FFFF);
                    if SetWaitableTimer(h_timer, &due_i64, 0, None, std::ptr::null(), FALSE) != 0 {
                        let handles: [HANDLE; 2] = [h_timer, ev];
                        let w = WaitForMultipleObjects(2, handles.as_ptr(), FALSE, 60_000);
                        if w == WAIT_OBJECT_0 {
                            notify.notify_one();
                        }
                    } else {
                        let _ = WaitForSingleObject(ev, 250);
                    }
                }

                let _ = CancelWaitableTimer(h_timer);
                let _ = CloseHandle(h_timer);
                rearm_event_handle.store(0, Ordering::SeqCst);
                let _ = CloseHandle(ev);
            })
            .ok();
    }

    fn signal_kernel_timer_rearm(rearm_event_handle: &Arc<AtomicIsize>) {
        #[cfg(target_os = "windows")]
        {
            let raw = rearm_event_handle.load(Ordering::SeqCst);
            if raw != 0 {
                use windows_sys::Win32::Foundation::HANDLE;
                use windows_sys::Win32::System::Threading::SetEvent;
                unsafe {
                    let _ = SetEvent(raw as HANDLE);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = rearm_event_handle;
    }

    async fn run_supervised_step(
        engine: &SchedulerEngine,
        app: &AppHandle,
        kernel_deadline_ms: &Arc<AtomicU64>,
        kernel_rearm_handle: &Arc<AtomicIsize>,
    ) {
        guardian::bump_heartbeat_seq();

        let timer_opt = engine.state.lock().unwrap().clone();
        let Some(timer) = timer_opt else {
            kernel_deadline_ms.store(u64::MAX, Ordering::SeqCst);
            Self::signal_kernel_timer_rearm(kernel_rearm_handle);
            engine.notify.notified().await;
            return;
        };

        let now = now_epoch_ms();
        if timer.target_epoch_ms <= now {
            let _ = engine.trigger_now(Some(app), Some(timer.action));
            return;
        }

        let remaining_ms = timer.target_epoch_ms - now;
        let settings = engine.db.get_settings().unwrap_or_default();
        let warn_ms = (settings.warning_seconds as u64).max(5) * 1000;
        let is_focus = timer.action.is_focus();
        let show_warning = !is_focus
            || timer
                .focus
                .as_ref()
                .is_some_and(|f| f.end_action != FocusEndAction::RestoreOnly);

        let sleep_ms = if show_warning && remaining_ms <= warn_ms {
            let was_warning = {
                let mut w = engine.warning_active.lock().unwrap();
                let prev = *w;
                *w = true;
                prev
            };
            if !was_warning {
                let snap = engine.snapshot();
                tray::sync_tray_with_snapshot(app, &snap);
                let _ = app.emit("scheduleme://state-changed", &snap);
                windows_ui::open_warning_window(app);
            } else if !windows_ui::is_warning_visible(app) && !windows_ui::is_warning_reveal_pending() {
                // Self-heal if warning failed initial reveal or was hidden/minimized while still in danger window
                windows_ui::open_warning_window(app);
            }
            remaining_ms.clamp(50, 1000)
        } else {
            let was_warning = {
                let mut w = engine.warning_active.lock().unwrap();
                let prev = *w;
                *w = false;
                prev
            };
            if was_warning {
                windows_ui::close_warning_window(app);
            }
            if show_warning && remaining_ms <= 60_000 {
                let wait = (remaining_ms - warn_ms).clamp(50, 1000);
                if is_focus { wait.min(5_000) } else { wait }
            } else if is_focus {
                remaining_ms.clamp(100, 5_000)
            } else {
                let until_last_min_ms = remaining_ms - 60_000;
                let minute_step_ms = 60_000u64;
                let mod_rem = remaining_ms % minute_step_ms;
                let until_next_min_ms = if mod_rem == 0 { minute_step_ms } else { mod_rem };
                until_last_min_ms.min(until_next_min_ms).max(100)
            }
        };

        // Program Windows Kernel WaitableTimer to exact UTC deadline so standby/clock shifts wake promptly
        kernel_deadline_ms.store(now.saturating_add(sleep_ms), Ordering::SeqCst);
        Self::signal_kernel_timer_rearm(kernel_rearm_handle);

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {
                let latest = engine.state.lock().unwrap().clone();
                if let Some(cur) = latest {
                    if cur.target_epoch_ms <= now_epoch_ms() {
                        let _ = engine.trigger_now(Some(app), Some(cur.action));
                    } else {
                        if let Some(ref f_cfg) = cur.focus {
                            if cur.action.is_focus() {
                                let prev_stats = focus::get_live_stats();
                                let new_stats = focus::apply_or_refresh_focus(f_cfg);
                                if new_stats != prev_stats {
                                    let snap = engine.snapshot();
                                    let _ = app.emit("scheduleme://state-changed", &snap);
                                }
                            }
                        }
                        let snap = engine.snapshot();
                        tray::sync_tray_with_snapshot(app, &snap);
                    }
                }
            }
            _ = engine.notify.notified() => {}
        }
    }

    /// Event-driven sleeping loop: 0% CPU when idle, kernel waitable-timer backed & panic-self-healing.
    pub fn spawn_loop(&self, app: AppHandle) {
        let engine = self.clone();
        let kernel_deadline_ms = Arc::new(AtomicU64::new(u64::MAX));
        let kernel_rearm_handle = Arc::new(AtomicIsize::new(0));

        #[cfg(target_os = "windows")]
        Self::spawn_kernel_deadline_bridge(
            engine.notify.clone(),
            kernel_deadline_ms.clone(),
            kernel_rearm_handle.clone(),
        );

        tauri::async_runtime::spawn(async move {
            loop {
                if guardian::is_clean_exit_requested() {
                    break;
                }
                let step_fut = Box::pin(Self::run_supervised_step(
                    &engine,
                    &app,
                    &kernel_deadline_ms,
                    &kernel_rearm_handle,
                ));
                let res = futures_catch_unwind(std::panic::AssertUnwindSafe(step_fut)).await;
                if res.is_err() {
                    guardian::record_component_restart("scheduler");
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        });
    }
}

/// Minimal Future panic boundary so an unexpected panic restarts only the scheduler step cleanly.
async fn futures_catch_unwind<F: std::future::Future + Unpin>(
    mut fut: std::panic::AssertUnwindSafe<F>,
) -> Result<F::Output, ()> {
    use std::task::{Context, Poll};
    struct UnwindFut<'a, F>(&'a mut std::panic::AssertUnwindSafe<F>);
    impl<'a, F: std::future::Future + Unpin> std::future::Future for UnwindFut<'a, F> {
        type Output = Result<F::Output, ()>;
        fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                std::pin::Pin::new(&mut self.0 .0).poll(cx)
            })) {
                Ok(Poll::Ready(out)) => Poll::Ready(Ok(out)),
                Ok(Poll::Pending) => Poll::Pending,
                Err(_) => Poll::Ready(Err(())),
            }
        }
    }
    UnwindFut(&mut fut).await
}

