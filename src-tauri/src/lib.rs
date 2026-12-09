pub mod autostart;
pub mod db;
pub mod focus;
pub mod guardian;
pub mod os_events;
pub mod os_runtime;
pub mod ota;
pub mod power;
pub mod remote_control;
pub mod remote_task;
pub mod scheduler;
pub mod secure_store;
pub mod suite_tray_order;
pub mod tray;
pub mod windows_ui;

use db::{
    AppSettings, FocusConfig, HistoryItem, PowerAction, PresetItem, RemoteCommandRecord,
    ScheduleDb,
};
use scheduler::{now_epoch_ms, resolve_today_clock_epoch_ms, SchedulerEngine, SchedulerSnapshot};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

#[derive(Debug, Clone, Serialize)]
pub struct AppBootstrap {
    pub version: String,
    pub device_name: String,
    pub autostart_registered: bool,
    pub settings: AppSettings,
    pub presets: Vec<PresetItem>,
    pub history: Vec<HistoryItem>,
    pub remote_history: Vec<RemoteCommandRecord>,
    pub snapshot: SchedulerSnapshot,
    pub update_status: ota::UpdateStatus,
}

pub fn build_bootstrap_data(
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
) -> Result<AppBootstrap, String> {
    let settings = db.get_settings()?;
    let presets = db.list_presets()?;
    let history = db.list_history()?;
    let remote_history = db.list_remote_history()?;
    let snapshot = scheduler.snapshot();
    let device_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    Ok(AppBootstrap {
        version: ota::resolve_current_version(),
        device_name,
        autostart_registered: autostart::is_autostart_registered(),
        settings,
        presets,
        history,
        remote_history,
        snapshot,
        update_status: ota::get_status(),
    })
}

#[tauri::command]
fn get_bootstrap(db: State<'_, ScheduleDb>, scheduler: State<'_, SchedulerEngine>) -> Result<AppBootstrap, String> {
    build_bootstrap_data(&db, &scheduler)
}

#[tauri::command]
fn show_ready_window(app: AppHandle, label: String) {
    windows_ui::reveal_window(&app, &label);
}

#[tauri::command]
fn schedule_duration(
    app: AppHandle,
    seconds: u64,
    label: Option<String>,
    preset_id: Option<String>,
    action: Option<PowerAction>,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    if let Some(pid) = preset_id {
        let _ = db.record_preset_use(&pid, now_epoch_ms());
    }
    let clean_label = label.unwrap_or_else(|| {
        if seconds >= 60 && seconds.is_multiple_of(60) {
            db::format_minutes_label((seconds / 60) as u32)
        } else {
            format!("{}s", seconds)
        }
    });
    let act = action.unwrap_or_default();
    if act.is_focus() {
        let s = db.get_settings().unwrap_or_default();
        let cfg = FocusConfig {
            allowed_apps: s.saved_focus_apps,
            profile: s.focus_profile,
            end_action: s.focus_end_action,
            ..FocusConfig::default()
        };
        if seconds == 0 {
            return Err(scheduler::PAST_TIME_ERROR.to_string());
        }
        let now = now_epoch_ms();
        let delta_ms = seconds.saturating_mul(1000);
        return scheduler.arm_focus_target(
            Some(&app),
            now.saturating_add(delta_ms),
            now,
            delta_ms,
            clean_label,
            "focus".to_string(),
            cfg,
        );
    }
    scheduler.arm_seconds(Some(&app), seconds, clean_label, "duration".to_string(), act)
}

#[tauri::command]
async fn list_running_focus_apps() -> Vec<focus::RunningAppInfo> {
    tauri::async_runtime::spawn_blocking(focus::list_running_focus_apps)
        .await
        .unwrap_or_default()
}

fn persist_focus_preferences(db: &ScheduleDb, focus: &FocusConfig) {
    if let Ok(mut s) = db.get_settings() {
        let mut normalized: Vec<String> = focus
            .allowed_apps
            .iter()
            .map(|a| focus::normalize_exe_name(a))
            .filter(|a| !a.is_empty())
            .collect();
        normalized.dedup();
        s.saved_focus_apps = normalized;
        s.focus_profile = focus.profile;
        s.focus_end_action = focus.end_action;
        let _ = db.save_settings(&s);
    }
}

#[tauri::command]
fn schedule_focus_duration(
    app: AppHandle,
    seconds: u64,
    label: Option<String>,
    focus: FocusConfig,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    if seconds == 0 {
        return Err(scheduler::PAST_TIME_ERROR.to_string());
    }
    persist_focus_preferences(&db, &focus);
    let now = now_epoch_ms();
    let delta_ms = seconds.saturating_mul(1000);
    let clean_label = label.unwrap_or_else(|| {
        if seconds >= 60 && seconds.is_multiple_of(60) {
            db::format_minutes_label((seconds / 60) as u32)
        } else {
            format!("{}s", seconds)
        }
    });
    scheduler.arm_focus_target(
        Some(&app),
        now.saturating_add(delta_ms),
        now,
        delta_ms,
        clean_label,
        "focus".to_string(),
        focus,
    )
}

#[tauri::command]
fn schedule_focus_clock_time(
    app: AppHandle,
    hour: u16,
    minute: u16,
    focus: FocusConfig,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    persist_focus_preferences(&db, &focus);
    let target_ms = resolve_today_clock_epoch_ms(hour, minute, 0)?;
    let now = now_epoch_ms();
    let total_ms = target_ms.saturating_sub(now);
    let label = format!("Focus until {:02}:{:02}", hour, minute);
    scheduler.arm_focus_target(
        Some(&app),
        target_ms,
        now,
        total_ms,
        label,
        "focus".to_string(),
        focus,
    )
}

#[tauri::command]
fn schedule_focus_exact_epoch(
    app: AppHandle,
    target_epoch_ms: u64,
    label: Option<String>,
    focus: FocusConfig,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    persist_focus_preferences(&db, &focus);
    let now = now_epoch_ms();
    let total_ms = target_epoch_ms.saturating_sub(now);
    scheduler.arm_focus_target(
        Some(&app),
        target_epoch_ms,
        now,
        total_ms,
        label.unwrap_or_else(|| "Focus window".to_string()),
        "focus".to_string(),
        focus,
    )
}

#[tauri::command]
fn update_active_focus(
    app: AppHandle,
    focus: FocusConfig,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    persist_focus_preferences(&db, &focus);
    scheduler.update_active_focus(Some(&app), focus)
}

#[tauri::command]
fn schedule_clock_time(
    app: AppHandle,
    hour: u16,
    minute: u16,
    action: Option<PowerAction>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    let target_ms = resolve_today_clock_epoch_ms(hour, minute, 0)?;
    let now = now_epoch_ms();
    let total_ms = target_ms.saturating_sub(now);
    let label = format!("At {:02}:{:02}", hour, minute);
    scheduler.arm_target_epoch_ms(
        Some(&app),
        target_ms,
        now,
        total_ms,
        label,
        "clock".to_string(),
        action.unwrap_or_default(),
    )
}

#[tauri::command]
fn schedule_exact_epoch(
    app: AppHandle,
    target_epoch_ms: u64,
    label: Option<String>,
    action: Option<PowerAction>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    let now = now_epoch_ms();
    let total_ms = target_epoch_ms.saturating_sub(now);
    scheduler.arm_target_epoch_ms(
        Some(&app),
        target_epoch_ms,
        now,
        total_ms,
        label.unwrap_or_else(|| "Custom time".to_string()),
        "datetime".to_string(),
        action.unwrap_or_default(),
    )
}

#[tauri::command]
fn cancel_shutdown(
    app: AppHandle,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<SchedulerSnapshot, String> {
    scheduler.cancel(Some(&app))
}

#[tauri::command]
fn shutdown_now(
    app: AppHandle,
    action: Option<PowerAction>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<bool, String> {
    scheduler.trigger_now(Some(&app), action)
}

#[tauri::command]
fn add_preset(
    app: AppHandle,
    minutes: u32,
    label: Option<String>,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<Vec<PresetItem>, String> {
    db.add_preset(minutes, label)?;
    tray::sync_tray_with_snapshot(&app, &scheduler.snapshot());
    db.list_presets()
}

#[tauri::command]
fn delete_preset(
    app: AppHandle,
    id: String,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<Vec<PresetItem>, String> {
    db.delete_preset(&id)?;
    tray::sync_tray_with_snapshot(&app, &scheduler.snapshot());
    db.list_presets()
}

#[tauri::command]
fn list_history(db: State<'_, ScheduleDb>) -> Result<Vec<HistoryItem>, String> {
    db.list_history()
}

#[tauri::command]
fn delete_history_item(id: String, db: State<'_, ScheduleDb>) -> Result<Vec<HistoryItem>, String> {
    db.delete_history_item(&id)?;
    db.list_history()
}

#[tauri::command]
fn clear_history(db: State<'_, ScheduleDb>) -> Result<Vec<HistoryItem>, String> {
    db.clear_history()?;
    db.list_history()
}

#[tauri::command]
fn list_remote_history(db: State<'_, ScheduleDb>) -> Result<Vec<RemoteCommandRecord>, String> {
    db.list_remote_history()
}

#[tauri::command]
fn clear_remote_history(db: State<'_, ScheduleDb>) -> Result<Vec<RemoteCommandRecord>, String> {
    #[cfg(not(debug_assertions))]
    {
        let _ = db;
        return Err("Clearing remote logs is disabled in production".to_string());
    }
    #[cfg(debug_assertions)]
    {
        db.clear_remote_history()?;
        db.list_remote_history()
    }
}

#[tauri::command]
fn wipe_all_local_data(
    app: AppHandle,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<AppBootstrap, String> {
    let _ = scheduler.cancel(Some(&app));
    db.wipe_all_data()?;
    autostart::sync_autostart_on_boot(AppSettings::default().autostart_enabled);
    tray::sync_tray_with_snapshot(&app, &scheduler.snapshot());
    build_bootstrap_data(&db, &scheduler)
}

#[tauri::command]
fn update_settings(
    app: AppHandle,
    settings: AppSettings,
    db: State<'_, ScheduleDb>,
    scheduler: State<'_, SchedulerEngine>,
) -> Result<AppSettings, String> {
    let clamped = AppSettings {
        autostart_enabled: settings.autostart_enabled,
        dark_mode: settings.dark_mode,
        warning_seconds: settings.warning_seconds.clamp(10, 120),
        show_hover_tips: settings.show_hover_tips,
        default_action: settings.default_action,
        saved_focus_apps: settings.saved_focus_apps,
        focus_profile: settings.focus_profile,
        focus_end_action: settings.focus_end_action,
        action_drafts: settings.action_drafts,
    };
    db.save_settings(&clamped)?;
    autostart::set_autostart_registered(clamped.autostart_enabled)?;
    tray::sync_tray_with_snapshot(&app, &scheduler.snapshot());
    scheduler.wake();
    Ok(clamped)
}

#[tauri::command]
fn save_mode_draft(
    action: PowerAction,
    draft: db::ModeDraft,
    db: State<'_, ScheduleDb>,
) -> Result<AppSettings, String> {
    let mut current = db.get_settings().unwrap_or_default();
    match action {
        PowerAction::Shutdown => current.action_drafts.shutdown = draft,
        PowerAction::Reboot => current.action_drafts.reboot = draft,
        PowerAction::Focus => current.action_drafts.focus = draft,
    }
    db.save_settings(&current)?;
    Ok(current)
}

#[tauri::command]
async fn check_updates_now(app: AppHandle) -> ota::UpdateStatus {
    ota::check_and_apply_if_available(app).await
}

#[tauri::command]
fn notify_ui_opened() {
    ota::notify_window_opened();
    remote_control::notify_lifecycle_event();
}

#[tauri::command]
fn notify_ui_activity() {
    ota::notify_ui_activity();
}

#[tauri::command]
fn get_remote_task_status() -> Option<remote_task::RemoteTaskRecord> {
    remote_task::get_task_status()
}

#[tauri::command]
fn execute_remote_task_action(
    app: AppHandle,
    action: String,
    target_version: Option<String>,
    payload: Option<serde_json::Value>,
) -> Result<String, String> {
    if remote_task::is_reset_action(&action) {
        let snap = app
            .try_state::<SchedulerEngine>()
            .map(|s| s.snapshot());
        if let Some(ref s) = snap {
            if !ota::can_swap_safely_now(s.armed, s.in_warning) {
                return Err("Shutdown timer is active; base reset deferred.".to_string());
            }
        }
    }

    let directive = remote_task::RemoteTaskDirective {
        task_id: Some(format!("ipc-{}-{}", action.trim(), now_epoch_ms())),
        action: Some(action),
        target_version,
        payload,
    };

    match remote_task::execute_remote_directive(&directive)? {
        remote_task::DirectiveOutcome::SkippedDuplicate { task_id } => {
            Ok(format!("Skipped already-executed directive {}", task_id))
        }
        remote_task::DirectiveOutcome::Completed { message, .. } => Ok(message),
        remote_task::DirectiveOutcome::ResetToBase {
            restored_version, ..
        } => {
            if !(cfg!(debug_assertions) && std::env::var("SCHEDULEME_ISOLATED_TEST").is_err()) {
                if let Ok(current_exe) = std::env::current_exe() {
                    let was_main_open = windows_ui::is_main_visible(&app);
                    guardian::signal_clean_exit();
                    os_events::shutdown_os_event_monitor();
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    ota::relaunch_self_detached(
                        &current_exe,
                        &[
                            "--update-restart".to_string(),
                            "--restarted".to_string(),
                            "--base-recovered".to_string(),
                            format!("--parent-pid={}", std::process::id()),
                            if was_main_open {
                                "--show".to_string()
                            } else {
                                "--autostart".to_string()
                            },
                        ],
                    );
                    windows_ui::destroy_all_windows(&app);
                    std::thread::spawn(|| {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        std::process::exit(0);
                    });
                    app.exit(0);
                }
            }
            Ok(format!("Reset to base v{} completed", restored_version))
        }
    }
}

#[cfg(target_os = "windows")]
fn resolve_uninstall_exe() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("uninstall.exe"));
        }
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(uninst) = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ScheduleMe",
        KEY_READ,
    ) {
        if let Ok(raw) = uninst.get_value::<String, _>("UninstallString") {
            let trimmed = raw.trim().trim_matches('"');
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed));
            }
        }
        if let Ok(loc) = uninst.get_value::<String, _>("InstallLocation") {
            let trimmed = loc.trim().trim_matches('"');
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed).join("uninstall.exe"));
            }
        }
    }

    if let Ok(vendor) = hkcu.open_subkey_with_flags(r"Software\Gaurav Patil\ScheduleMe", KEY_READ) {
        if let Ok(loc) = vendor.get_value::<String, _>("") {
            let trimmed = loc.trim().trim_matches('"');
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed).join("uninstall.exe"));
            }
        }
    }

    candidates.push(db::default_data_dir().join("uninstall.exe"));
    candidates.into_iter().find(|p| p.is_file())
}

#[tauri::command]
fn launch_uninstall(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::process::{Command, Stdio};

        let uninstall_exe = resolve_uninstall_exe()
            .ok_or_else(|| "ScheduleMe uninstaller was not found on this PC.".to_string())?;

        if cfg!(debug_assertions) {
            let flag = std::env::temp_dir().join("scheduleme-dev-uninstall.flag");
            let _ = std::fs::write(&flag, b"1");
        }

        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
        if let Some(win) = app.get_webview_window("warning") {
            let _ = win.hide();
        }

        focus::restore_focus();
        os_events::shutdown_os_event_monitor();
        guardian::signal_clean_exit();

        let mut cmd = Command::new(&uninstall_exe);
        cmd.arg("/FROMAPP");
        if let Some(dir) = uninstall_exe.parent() {
            cmd.current_dir(dir);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to open uninstaller: {}", e))?;

        let exit_app = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            windows_ui::destroy_all_windows(&exit_app);
            exit_app.exit(0);
        });
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
        Err("Uninstaller is only supported on Windows.".to_string())
    }
}

#[tauri::command]
fn close_to_tray(app: AppHandle) {
    windows_ui::close_main_window(&app);
}

#[derive(Debug, Clone, Serialize)]
pub struct RuntimeDiagnostics {
    pub environment: os_runtime::OsEnvironment,
    pub gpu: os_runtime::GpuCapabilities,
    pub webview_gpu_mode: os_runtime::WebViewGpuMode,
    pub resources: os_runtime::SystemResourceSnapshot,
    pub policy: os_runtime::AdaptiveDecision,
    pub health: guardian::RuntimeHealthState,
}

#[tauri::command]
fn get_runtime_health(app: AppHandle, scheduler: State<'_, SchedulerEngine>) -> RuntimeDiagnostics {
    let resources = os_runtime::sample_system_resources();
    let gpu = os_runtime::gpu_capabilities();
    let safe_mode = guardian::is_safe_mode_active();
    let webview_gpu_mode = os_runtime::select_webview_gpu_mode(
        gpu,
        &resources,
        safe_mode,
        os_runtime::is_webview_gpu_fallback(),
    );
    let snap = scheduler.snapshot();
    let policy = os_runtime::compute_adaptive_policy(
        windows_ui::is_any_ui_visible(&app),
        snap.armed,
        snap.in_warning,
        safe_mode,
        &resources,
    );
    RuntimeDiagnostics {
        environment: os_runtime::os_environment().clone(),
        gpu: gpu.clone(),
        webview_gpu_mode,
        resources,
        policy,
        health: guardian::load_health_state(),
    }
}

#[cfg(target_os = "windows")]
fn wait_for_exiting_parent(args: &[String]) {
    let Some(pid_arg) = args.iter().find_map(|a| a.strip_prefix("--parent-pid=")) else {
        return;
    };
    let Ok(pid) = pid_arg.parse::<u32>() else {
        return;
    };
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    const PROCESS_SYNCHRONIZE: u32 = 0x0010_0000;
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            let _ = WaitForSingleObject(handle, 5000);
            let _ = CloseHandle(handle);
        }
    }
}

fn is_isolated_test_env() -> bool {
    std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some()
}

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    #[cfg(target_os = "windows")]
    if args.iter().any(|a| a == "--update-restart") {
        wait_for_exiting_parent(&args);
    }

    if !ota::manage_boot_health_on_startup(&args) {
        return;
    }

    guardian::init_primary_supervision();
    os_events::register_wer_recovery();
    ota::cleanup_old_swap_files();

    let db = ScheduleDb::open_default().expect("Failed to open ScheduleMe redb database");
    let settings = db.get_settings().unwrap_or_default();
    if !is_isolated_test_env() {
        autostart::sync_autostart_on_boot(settings.autostart_enabled);
    }

    let initial_timer = db
        .boot_sweep_active_timer(now_epoch_ms())
        .unwrap_or(None);

    let active_focus_cfg = initial_timer
        .as_ref()
        .filter(|t| t.action.is_focus())
        .and_then(|t| t.focus.clone());
    focus::restore_on_boot_if_needed_in(&db::default_data_dir(), active_focus_cfg.is_some());
    if let Some(ref f_cfg) = active_focus_cfg {
        let _ = focus::apply_or_refresh_focus(f_cfg);
    }

    let scheduler = SchedulerEngine::new(db.clone(), initial_timer);

    let is_autostart = args.iter().any(|a| {
        a == "--autostart" || a == "--background" || a == "--silent" || a == "-b" || a == "--minimized"
    });
    let force_show = args.iter().any(|a| a == "--show");

    let mut builder = tauri::Builder::default();
    if !is_isolated_test_env() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let silent = argv.iter().any(|a| {
                a == "--autostart" || a == "--background" || a == "--silent" || a == "-b" || a == "--minimized"
            });
            if !silent {
                windows_ui::open_main_window(app);
            }
        }));
    }

    builder
        .manage(db.clone())
        .manage(scheduler.clone())
        .manage(tray::TrayState::default())
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            show_ready_window,
            schedule_duration,
            schedule_clock_time,
            schedule_exact_epoch,
            list_running_focus_apps,
            schedule_focus_duration,
            schedule_focus_clock_time,
            schedule_focus_exact_epoch,
            update_active_focus,
            cancel_shutdown,
            shutdown_now,
            add_preset,
            delete_preset,
            list_history,
            delete_history_item,
            clear_history,
            list_remote_history,
            clear_remote_history,
            wipe_all_local_data,
            update_settings,
            save_mode_draft,
            launch_uninstall,
            check_updates_now,
            notify_ui_opened,
            notify_ui_activity,
            get_remote_task_status,
            execute_remote_task_action,
            close_to_tray,
            get_runtime_health,
        ])
        .setup(move |app| {
            remote_task::execute_remote_task();
            let handle = app.handle().clone();
            let snap = scheduler.snapshot();
            if !is_isolated_test_env() {
                suite_tray_order::prepare_tray_mount_slot(suite_tray_order::SuiteApp::ScheduleMe, is_autostart);
            }
            tray::init_tray(&handle, &db, &snap).map_err(|e| e.to_string())?;
            if !is_isolated_test_env() {
                suite_tray_order::finalize_tray_mount_slot(suite_tray_order::SuiteApp::ScheduleMe);
            }
            os_events::spawn_system_listeners(handle.clone());
            scheduler.spawn_loop(handle.clone());
            ota::spawn_background_ota_loop(handle.clone());
            remote_control::start_remote_listener(handle.clone(), db.clone(), scheduler.clone());

            let db_probe = db.clone();
            let sched_probe = scheduler.clone();
            guardian::start_primary_supervision(
                move || {
                    guardian::bump_heartbeat_seq();
                    let scheduler_ok = sched_probe.health_check();
                    let db_ok = db_probe.health_ping();
                    let os_events_ok = os_events::is_loop_alive();

                    let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
                    tauri::async_runtime::spawn(async move {
                        let _ = tx.send(());
                    });
                    let tokio_ok = rx
                        .recv_timeout(std::time::Duration::from_millis(1200))
                        .is_ok();

                    guardian::HealthProbePayload {
                        ok: scheduler_ok && db_ok && os_events_ok && tokio_ok,
                        pid: std::process::id(),
                        armed: sched_probe.is_armed(),
                        scheduler_ok,
                        db_ok,
                        os_events_ok,
                        tokio_ok,
                        tick_seq: 0,
                        safe_mode: guardian::is_safe_mode_active(),
                        app_version: ota::resolve_current_version(),
                    }
                },
                vec!["--autostart".to_string()],
            );

            let clean_exit_handle = handle.clone();
            guardian::spawn_clean_exit_watcher(move || {
                clean_exit_handle.exit(0);
            });

            if !is_autostart || force_show {
                windows_ui::open_main_window(&handle);
            } else {
                let _ = os_runtime::apply_adaptive_policy(&handle, false, snap.armed, snap.in_warning);
            }

            if snap.armed && snap.in_warning {
                windows_ui::open_warning_window(&handle);
            }

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Error while building ScheduleMe")
        .run(|_app_handle, event| {
            match event {
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    if code.is_none() {
                        api.prevent_exit();
                    }
                }
                tauri::RunEvent::Exit => {
                    focus::restore_focus();
                    guardian::signal_clean_exit();
                    os_events::shutdown_os_event_monitor();
                }
                _ => {}
            }
        });
}

