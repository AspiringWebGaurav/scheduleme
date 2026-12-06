use crate::db::default_data_dir;
use crate::os_runtime;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const CRASH_WINDOW_MS: u64 = 90_000;
const HEALTHY_RESET_MS: u64 = 120_000;
const HANG_PROBE_FAILURE_THRESHOLD: u32 = 3;

static CLEAN_EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static SAFE_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);
static HEALTH_TICK_SEQ: AtomicU64 = AtomicU64::new(0);
static STARTUP_EPOCH_MS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RuntimeHealthState {
    pub recent_crashes_epoch_ms: Vec<u64>,
    pub total_recoveries: u64,
    pub total_hang_recoveries: u64,
    pub scheduler_restarts: u64,
    pub webview_restarts: u64,
    pub safe_mode_active: bool,
    pub last_recovery_reason: Option<String>,
    pub last_recovery_epoch_ms: Option<u64>,
    pub last_suspend_epoch_ms: Option<u64>,
    pub clean_exits: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthProbePayload {
    pub ok: bool,
    pub pid: u32,
    pub armed: bool,
    pub scheduler_ok: bool,
    pub db_ok: bool,
    pub os_events_ok: bool,
    pub tokio_ok: bool,
    pub tick_seq: u64,
    pub safe_mode: bool,
    #[serde(default)]
    pub app_version: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn mark_process_boot_started() {
    STARTUP_EPOCH_MS.store(now_ms(), Ordering::SeqCst);
}

pub fn bump_heartbeat_seq() {
    HEALTH_TICK_SEQ.fetch_add(1, Ordering::Relaxed);
}

pub fn set_safe_mode_active(enabled: bool) {
    SAFE_MODE_ACTIVE.store(enabled, Ordering::SeqCst);
}

pub fn is_safe_mode_active() -> bool {
    SAFE_MODE_ACTIVE.load(Ordering::Relaxed)
}

pub fn is_clean_exit_requested() -> bool {
    CLEAN_EXIT_REQUESTED.load(Ordering::SeqCst)
}

pub fn supervisor_scope() -> String {
    if let Ok(custom) = std::env::var("SCHEDULEME_SUPERVISOR_SCOPE") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let flavor = if cfg!(debug_assertions) { "dev" } else { "prod" };
    format!("s{}_{}", os_runtime::current_session_id(), flavor)
}

pub fn health_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SCHEDULEME_HEALTH_DIR") {
        let pb = PathBuf::from(dir);
        if !pb.as_os_str().is_empty() {
            return pb;
        }
    }
    default_data_dir()
}

fn health_file_path() -> PathBuf {
    crate::secure_store::state_file(&health_dir(), "runtime_health.dat")
}

pub fn load_health_state() -> RuntimeHealthState {
    let dir = health_dir();
    crate::secure_store::read_encrypted_json::<RuntimeHealthState>(
        &dir,
        "runtime_health.dat",
        Some("runtime_health.json"),
    )
    .unwrap_or_default()
}

pub fn save_health_state(state: &RuntimeHealthState) {
    let dir = health_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = crate::secure_store::write_encrypted_json(&dir, "runtime_health.dat", state);
    let _ = std::fs::remove_file(dir.join("runtime_health.json"));
    let _ = health_file_path();
}

pub fn record_component_restart(component: &str) {
    let mut state = load_health_state();
    let now = now_ms();
    match component {
        "scheduler" => state.scheduler_restarts = state.scheduler_restarts.saturating_add(1),
        "webview" => state.webview_restarts = state.webview_restarts.saturating_add(1),
        _ => {}
    }
    state.last_recovery_reason = Some(format!("{}_recovery", component));
    state.last_recovery_epoch_ms = Some(now);
    save_health_state(&state);
}

pub fn record_suspend_timestamp(epoch_ms: Option<u64>) {
    let mut state = load_health_state();
    state.last_suspend_epoch_ms = epoch_ms;
    save_health_state(&state);
}

/// Computes progressive adaptive restart backoff & safe-mode escalation from sliding crash history.
pub fn compute_adaptive_recovery(state: &mut RuntimeHealthState, now: u64, reason: &str) -> (u64, bool) {
    state
        .recent_crashes_epoch_ms
        .retain(|&ts| now.saturating_sub(ts) <= CRASH_WINDOW_MS);
    state.recent_crashes_epoch_ms.push(now);
    if state.recent_crashes_epoch_ms.len() > 20 {
        let excess = state.recent_crashes_epoch_ms.len() - 20;
        state.recent_crashes_epoch_ms.drain(0..excess);
    }

    let crash_count = state.recent_crashes_epoch_ms.len();
    state.total_recoveries = state.total_recoveries.saturating_add(1);
    if reason == "hang_recovery" {
        state.total_hang_recoveries = state.total_hang_recoveries.saturating_add(1);
    }
    state.last_recovery_reason = Some(reason.to_string());
    state.last_recovery_epoch_ms = Some(now);

    let backoff_ms = match crash_count {
        1 => 150,
        2 => 450,
        3 => 1_500,
        4 => 4_000,
        5 => 15_000,
        _ => 60_000,
    };

    if crash_count >= 4 {
        state.safe_mode_active = true;
    }

    (backoff_ms, state.safe_mode_active)
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, FALSE, HANDLE, INVALID_HANDLE_VALUE,
        TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
        PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, CreateMutexW, OpenMutexW, OpenProcess, ResetEvent, SetEvent,
        TerminateProcess, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    pub struct HandleGuard(pub HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    pub fn clean_exit_event_name_for(scope: &str) -> Vec<u16> {
        to_wide(&format!("Local\\ScheduleMe_CleanExit_{}", scope))
    }

    pub fn clean_exit_event_name() -> Vec<u16> {
        clean_exit_event_name_for(&supervisor_scope())
    }

    pub fn guardian_mutex_name() -> Vec<u16> {
        to_wide(&format!("Local\\ScheduleMe_GuardLock_{}", supervisor_scope()))
    }

    pub fn health_pipe_name_for(scope: &str) -> Vec<u16> {
        to_wide(&format!("\\\\.\\pipe\\ScheduleMe_Health_{}", scope))
    }

    pub fn health_pipe_name() -> Vec<u16> {
        health_pipe_name_for(&supervisor_scope())
    }

    pub fn open_or_create_clean_exit_event(reset_if_needed: bool) -> Option<HandleGuard> {
        let name = clean_exit_event_name();
        let h = unsafe { CreateEventW(std::ptr::null(), TRUE, FALSE, name.as_ptr()) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        if reset_if_needed {
            unsafe {
                let _ = ResetEvent(h);
            }
        }
        Some(HandleGuard(h))
    }

    pub fn signal_clean_exit_event_for(scope: &str) {
        let name = clean_exit_event_name_for(scope);
        let h = unsafe { CreateEventW(std::ptr::null(), TRUE, FALSE, name.as_ptr()) };
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = SetEvent(h);
                let _ = CloseHandle(h);
            }
        }
    }

    pub fn signal_clean_exit_event() {
        signal_clean_exit_event_for(&supervisor_scope());
    }

    /// Wakes a blocked ConnectNamedPipe caller cleanly during shutdown so the thread exits immediately.
    pub fn poke_health_pipe_for_scope(scope: &str) {
        let pipe = health_pipe_name_for(scope);
        let h = unsafe {
            CreateFileW(
                pipe.as_ptr(),
                FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                FILE_SHARE_NONE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }

    pub fn poke_health_pipe_for_shutdown() {
        poke_health_pipe_for_scope(&supervisor_scope());
    }

    pub fn serve_health_pipe_loop<F>(probe: Arc<F>)
    where
        F: Fn() -> HealthProbePayload + Send + Sync + 'static,
    {
        std::thread::Builder::new()
            .name("scheduleme-health-pipe".to_string())
            .spawn(move || {
                let pipe_name = health_pipe_name();
                while !is_clean_exit_requested() {
                    let h = unsafe {
                        CreateNamedPipeW(
                            pipe_name.as_ptr(),
                            PIPE_ACCESS_DUPLEX,
                            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                            4,
                            1024,
                            256,
                            1500,
                            std::ptr::null(),
                        )
                    };
                    if h.is_null() || h == INVALID_HANDLE_VALUE {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        continue;
                    }
                    let guard = HandleGuard(h);
                    let connected = unsafe { ConnectNamedPipe(guard.0, std::ptr::null_mut()) };
                    if connected == 0 && unsafe { GetLastError() } != 535 {
                        // 535 = ERROR_PIPE_CONNECTED (client connected between Create & Connect)
                        continue;
                    }
                    if is_clean_exit_requested() {
                        break;
                    }

                    let payload = probe();
                    if let Ok(mut bytes) = serde_json::to_vec(&payload) {
                        bytes.push(b'\n');
                        let mut written = 0u32;
                        unsafe {
                            let _ = WriteFile(
                                guard.0,
                                bytes.as_ptr(),
                                bytes.len() as u32,
                                &mut written,
                                std::ptr::null_mut(),
                            );
                            let _ = FlushFileBuffers(guard.0);
                            let _ = DisconnectNamedPipe(guard.0);
                        }
                    }
                }
            })
            .ok();
    }

    pub fn query_health_pipe_for(scope: &str, timeout_ms: u32) -> Option<HealthProbePayload> {
        let pipe = health_pipe_name_for(scope);
        let waited = unsafe { WaitNamedPipeW(pipe.as_ptr(), timeout_ms) };
        if waited == 0 {
            return None;
        }
        let h = unsafe {
            CreateFileW(
                pipe.as_ptr(),
                FILE_GENERIC_READ,
                FILE_SHARE_NONE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let guard = HandleGuard(h);
        let mut buf = [0u8; 1024];
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                guard.0,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            return None;
        }
        let slice = &buf[..read as usize];
        let trimmed = String::from_utf8_lossy(slice).trim().to_string();
        serde_json::from_str::<HealthProbePayload>(&trimmed).ok()
    }

    pub fn query_health_pipe(timeout_ms: u32) -> Option<HealthProbePayload> {
        query_health_pipe_for(&supervisor_scope(), timeout_ms)
    }

    fn spawn_child_detached(exe: &std::path::Path, args: &[String]) -> Option<HandleGuard> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;

        let mut cmd = std::process::Command::new(exe);
        cmd.args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);

        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }

        let child = cmd.spawn().ok()?;
        let pid = child.id();
        std::mem::drop(child);

        let h = unsafe {
            OpenProcess(
                SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                FALSE,
                pid,
            )
        };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        Some(HandleGuard(h))
    }

    pub fn guardian_already_running() -> bool {
        let name = guardian_mutex_name();
        let h = unsafe { OpenMutexW(SYNCHRONIZE, FALSE, name.as_ptr()) };
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(h);
            }
            return true;
        }
        false
    }

    pub fn spawn_and_watch_guardian(extra_relaunch_args: Vec<String>) {
        if is_clean_exit_requested() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let self_pid = std::process::id();
        let scope = supervisor_scope();
        let dir = health_dir().to_string_lossy().to_string();
        let passed_guard_pid = std::env::args()
            .find_map(|a| a.strip_prefix("--guardian-pid=").and_then(|s| s.parse::<u32>().ok()));

        std::thread::Builder::new()
            .name("scheduleme-guardian-watch".to_string())
            .stack_size(128 * 1024)
            .spawn(move || {
                let Some(clean_ev) = open_or_create_clean_exit_event(false) else {
                    return;
                };
                let mut consecutive_failures = 0u32;
                let mut pending_guard_pid = passed_guard_pid;

                while !is_clean_exit_requested() {
                    let guard_proc = if let Some(gpid) = pending_guard_pid.take() {
                        let h = unsafe { OpenProcess(SYNCHRONIZE, FALSE, gpid) };
                        if !h.is_null() && h != INVALID_HANDLE_VALUE {
                            Some(HandleGuard(h))
                        } else {
                            None
                        }
                    } else if guardian_already_running() {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                        continue;
                    } else {
                        let mut args = vec![
                            "--guardian".to_string(),
                            format!("--parent-pid={}", self_pid),
                            format!("--scope={}", scope),
                            format!("--health-dir={}", dir),
                        ];
                        for ra in &extra_relaunch_args {
                            args.push(format!("--relaunch-arg={}", ra));
                        }
                        spawn_child_detached(&exe, &args)
                    };

                    let Some(guard_proc) = guard_proc else {
                        let _ = unsafe { WaitForSingleObject(clean_ev.0, 2_000) };
                        continue;
                    };

                    let handles = [guard_proc.0, clean_ev.0];
                    let wait_res =
                        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, INFINITE) };
                    if wait_res == WAIT_OBJECT_0 + 1 || is_clean_exit_requested() {
                        break;
                    }

                    consecutive_failures = consecutive_failures.saturating_add(1);
                    let delay_ms = (500u64 * (1u64 << consecutive_failures.min(5))).min(30_000);
                    let _ = unsafe { WaitForSingleObject(clean_ev.0, delay_ms as u32) };
                }
            })
            .ok();
    }

    fn build_primary_relaunch_args(
        extra_relaunch_args: &[String],
        safe_mode: bool,
        guardian_pid: u32,
    ) -> Vec<String> {
        let mut args = if extra_relaunch_args.is_empty() {
            vec!["--autostart".to_string(), "--recovered".to_string()]
        } else {
            let mut v: Vec<String> = extra_relaunch_args
                .iter()
                .filter(|a| *a != "--recovered" && *a != "--safemode" && !a.starts_with("--guardian-pid="))
                .cloned()
                .collect();
            v.push("--recovered".to_string());
            v
        };
        args.push(format!("--guardian-pid={}", guardian_pid));
        if safe_mode {
            args.push("--safemode".to_string());
        }
        args
    }

    pub fn run_guardian_entry(args: &[String]) {
        // Apply optional test overrides passed cleanly via CLI args
        for a in args {
            if let Some(sc) = a.strip_prefix("--scope=") {
                std::env::set_var("SCHEDULEME_SUPERVISOR_SCOPE", sc);
            } else if let Some(hd) = a.strip_prefix("--health-dir=") {
                std::env::set_var("SCHEDULEME_HEALTH_DIR", hd);
            }
        }

        let mutex_name = guardian_mutex_name();
        let mutex_h = unsafe { CreateMutexW(std::ptr::null(), TRUE, mutex_name.as_ptr()) };
        if mutex_h.is_null() || mutex_h == INVALID_HANDLE_VALUE {
            return;
        }
        let _mutex_guard = HandleGuard(mutex_h);
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return;
        }

        let Some(clean_ev) = open_or_create_clean_exit_event(false) else {
            return;
        };

        let parent_pid = args
            .iter()
            .find_map(|a| a.strip_prefix("--parent-pid="))
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        if parent_pid == 0 {
            return;
        }

        let Some(exe) = args
            .iter()
            .find_map(|a| a.strip_prefix("--primary-exe="))
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
        else {
            return;
        };

        let extra_relaunch_args: Vec<String> = args
            .iter()
            .filter_map(|a| a.strip_prefix("--relaunch-arg=").map(|s| s.to_string()))
            .collect();

        let probe_override_ms = std::env::var("SCHEDULEME_TEST_PROBE_INTERVAL_MS")
            .ok()
            .and_then(|v| v.parse::<u32>().ok());
        let grace_ms = std::env::var("SCHEDULEME_TEST_GRACE_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(6_000);

        let mut primary_opt = unsafe {
            let h = OpenProcess(
                SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                FALSE,
                parent_pid,
            );
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(HandleGuard(h))
            }
        };

        let mut missed_probes = 0u32;
        let mut last_launch_ms = now_ms();
        let mut last_armed = false;

        loop {
            if unsafe { WaitForSingleObject(clean_ev.0, 0) } == WAIT_OBJECT_0 {
                break;
            }

            let Some(ref primary) = primary_opt else {
                break;
            };

            let timeout_ms = probe_override_ms.unwrap_or(if last_armed { 5_000 } else { 30_000 });
            let handles = [primary.0, clean_ev.0];
            let res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), FALSE, timeout_ms) };

            if res == WAIT_OBJECT_0 + 1 {
                // Clean exit requested (OTA swap / uninstall / Windows logoff)
                break;
            }

            if res == WAIT_OBJECT_0 {
                if unsafe { WaitForSingleObject(clean_ev.0, 0) } == WAIT_OBJECT_0 {
                    break;
                }

                let mut state = load_health_state();
                let (backoff_ms, safe_mode) =
                    compute_adaptive_recovery(&mut state, now_ms(), "crash_exit");
                save_health_state(&state);

                let backoff_wait = unsafe { WaitForSingleObject(clean_ev.0, backoff_ms as u32) };
                if backoff_wait == WAIT_OBJECT_0 {
                    break;
                }

                let relaunch_args = build_primary_relaunch_args(
                    &extra_relaunch_args,
                    safe_mode,
                    std::process::id(),
                );
                primary_opt = spawn_child_detached(&exe, &relaunch_args);
                last_launch_ms = now_ms();
                missed_probes = 0;
                continue;
            }

            if res == WAIT_TIMEOUT {
                let uptime_ms = now_ms().saturating_sub(last_launch_ms);
                if uptime_ms < grace_ms {
                    continue;
                }

                if let Some(probe) = query_health_pipe(1_500) {
                    if probe.ok {
                        missed_probes = 0;
                        last_armed = probe.armed;

                        if uptime_ms >= HEALTHY_RESET_MS {
                            let mut state = load_health_state();
                            if state.safe_mode_active || !state.recent_crashes_epoch_ms.is_empty() {
                                state.safe_mode_active = false;
                                state.recent_crashes_epoch_ms.clear();
                                save_health_state(&state);
                            }
                        }
                        continue;
                    }
                }

                missed_probes = missed_probes.saturating_add(1);
                if missed_probes >= HANG_PROBE_FAILURE_THRESHOLD {
                    unsafe {
                        let _ = TerminateProcess(primary.0, 0xDEAD_0001);
                        let _ = WaitForSingleObject(primary.0, 2_000);
                    }

                    let mut state = load_health_state();
                    let (backoff_ms, safe_mode) =
                        compute_adaptive_recovery(&mut state, now_ms(), "hang_recovery");
                    save_health_state(&state);

                    let backoff_wait = unsafe { WaitForSingleObject(clean_ev.0, backoff_ms as u32) };
                    if backoff_wait == WAIT_OBJECT_0 {
                        break;
                    }

                    let relaunch_args = build_primary_relaunch_args(
                        &extra_relaunch_args,
                        safe_mode,
                        std::process::id(),
                    );
                    primary_opt = spawn_child_detached(&exe, &relaunch_args);
                    last_launch_ms = now_ms();
                    missed_probes = 0;
                }
            }
        }
    }

    pub fn spawn_clean_exit_watcher<F>(on_clean_exit: F)
    where
        F: FnOnce() + Send + 'static,
    {
        std::thread::Builder::new()
            .name("scheduleme-clean-exit-watch".to_string())
            .stack_size(128 * 1024)
            .spawn(move || {
                let Some(clean_ev) = open_or_create_clean_exit_event(false) else {
                    return;
                };
                let res = unsafe { WaitForSingleObject(clean_ev.0, INFINITE) };
                if res == WAIT_OBJECT_0 && !is_clean_exit_requested() {
                    on_clean_exit();
                }
            })
            .ok();
    }
}

pub fn init_primary_supervision() {
    mark_process_boot_started();
    let args: Vec<String> = std::env::args().collect();
    let mut state = load_health_state();
    if args.iter().any(|a| a == "--safemode") {
        state.safe_mode_active = true;
    } else if state.safe_mode_active {
        // Clear stale safe mode after clean fresh user restart unless recovered from loop
        if !args.iter().any(|a| a == "--recovered") {
            state.safe_mode_active = false;
            save_health_state(&state);
        }
    }
    set_safe_mode_active(state.safe_mode_active);

    #[cfg(target_os = "windows")]
    {
        std::mem::forget(win::open_or_create_clean_exit_event(true));
    }
}

pub fn should_enable_out_of_process_guardian() -> bool {
    !cfg!(debug_assertions) || std::env::var("SCHEDULEME_ENABLE_GUARDIAN").is_ok()
}

pub fn start_primary_supervision<F>(probe: F, extra_relaunch_args: Vec<String>)
where
    F: Fn() -> HealthProbePayload + Send + Sync + 'static,
{
    #[cfg(target_os = "windows")]
    {
        win::serve_health_pipe_loop(Arc::new(probe));
        if should_enable_out_of_process_guardian() {
            win::spawn_and_watch_guardian(extra_relaunch_args);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (probe, extra_relaunch_args);
    }
}

pub fn spawn_clean_exit_watcher<F>(on_clean_exit: F)
where
    F: FnOnce() + Send + 'static,
{
    #[cfg(target_os = "windows")]
    win::spawn_clean_exit_watcher(on_clean_exit);
    #[cfg(not(target_os = "windows"))]
    let _ = on_clean_exit;
}

pub fn signal_clean_exit() {
    let was = CLEAN_EXIT_REQUESTED.swap(true, Ordering::SeqCst);
    #[cfg(target_os = "windows")]
    {
        win::signal_clean_exit_event();
        win::poke_health_pipe_for_shutdown();
    }
    if !was {
        let mut state = load_health_state();
        state.clean_exits = state.clean_exits.saturating_add(1);
        save_health_state(&state);
    }
}

pub fn run_guardian_mode(args: &[String]) {
    #[cfg(target_os = "windows")]
    win::run_guardian_entry(args);
    #[cfg(not(target_os = "windows"))]
    let _ = args;
}

pub fn query_health_pipe_for_scope(scope: &str, timeout_ms: u32) -> Option<HealthProbePayload> {
    #[cfg(target_os = "windows")]
    {
        win::query_health_pipe_for(scope, timeout_ms)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (scope, timeout_ms);
        None
    }
}

pub fn query_health_pipe_status(timeout_ms: u32) -> Option<HealthProbePayload> {
    #[cfg(target_os = "windows")]
    {
        win::query_health_pipe(timeout_ms)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = timeout_ms;
        None
    }
}

pub fn signal_clean_exit_for_scope(scope: &str) {
    #[cfg(target_os = "windows")]
    {
        win::signal_clean_exit_event_for(scope);
        win::poke_health_pipe_for_scope(scope);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = scope;
}

/// Runs headless supervised worker mode strictly in debug/test builds for real-Windows multi-process verification.
#[cfg(debug_assertions)]
pub fn run_debug_test_worker(args: &[String]) {
    for a in args {
        if let Some(sc) = a.strip_prefix("--scope=") {
            std::env::set_var("SCHEDULEME_SUPERVISOR_SCOPE", sc);
        } else if let Some(hd) = a.strip_prefix("--health-dir=") {
            std::env::set_var("SCHEDULEME_HEALTH_DIR", hd);
        }
    }

    init_primary_supervision();
    let recovered = args.iter().any(|a| a == "--recovered");
    let safemode = args.iter().any(|a| a == "--safemode");
    let mode = std::env::var("SCHEDULEME_TEST_WORKER_MODE").unwrap_or_default();
    let simulate_hang = Arc::new(AtomicBool::new(mode == "hang_then_recover" && !recovered));
    let pid = std::process::id();

    let _ = std::fs::create_dir_all(health_dir());
    crate::secure_store::append_encrypted_log_line(
        &health_dir(),
        "test_worker_pids.dat",
        Some("test_worker_pids.log"),
        &format!("pid={} recovered={} safemode={}", pid, recovered, safemode),
        200,
    );

    let hang_flag = simulate_hang.clone();
    let probe_fn = move || -> HealthProbePayload {
        bump_heartbeat_seq();
        let deadlocked = hang_flag.load(Ordering::Relaxed);
        HealthProbePayload {
            ok: !deadlocked,
            pid,
            armed: true,
            scheduler_ok: !deadlocked,
            db_ok: true,
            os_events_ok: !deadlocked,
            tokio_ok: !deadlocked,
            tick_seq: HEALTH_TICK_SEQ.load(Ordering::Relaxed),
            safe_mode: is_safe_mode_active(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    };

    let mut relaunch = vec!["--test-worker".to_string()];
    if let Some(sc) = args.iter().find(|a| a.starts_with("--scope=")) {
        relaunch.push((*sc).clone());
    }
    if let Some(hd) = args.iter().find(|a| a.starts_with("--health-dir=")) {
        relaunch.push((*hd).clone());
    }

    start_primary_supervision(probe_fn, relaunch);

    #[cfg(target_os = "windows")]
    if let Some(ev) = win::open_or_create_clean_exit_event(false) {
        use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
        unsafe {
            let _ = WaitForSingleObject(ev.0, INFINITE);
        }
    }
    signal_clean_exit();
}
