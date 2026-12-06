use scheduleme_lib::db::{ActiveTimer, FocusProfile, PowerAction, ScheduleDb};
use scheduleme_lib::focus::{
    is_protected_system_exe, list_running_focus_apps, probe_real_win32_focus_primitives,
};
use scheduleme_lib::guardian::{
    compute_adaptive_recovery, query_health_pipe_for_scope, signal_clean_exit_for_scope,
    RuntimeHealthState,
};
use scheduleme_lib::os_runtime::{
    compute_adaptive_policy, gpu_capabilities, os_environment, sample_system_resources,
    select_webview_gpu_mode, SystemResourceSnapshot, WebViewGpuMode, WorkloadTier,
};
use scheduleme_lib::scheduler::{now_epoch_ms, SchedulerEngine};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// Serializes tests that measure process-wide Win32 handle counts or spawn test child trees
static PROCESS_METRICS_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "scheduleme_resil_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn scheduleme_bin() -> PathBuf {
    if let Some(p) = option_env!("CARGO_BIN_EXE_scheduleme") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return pb;
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("debug")
        .join("scheduleme.exe")
}

#[cfg(target_os = "windows")]
fn is_pid_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

    let h = unsafe { OpenProcess(0x0010_0000 /* SYNCHRONIZE */, FALSE, pid) };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return false;
    }
    let alive = unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT;
    unsafe {
        let _ = CloseHandle(h);
    }
    alive
}

#[test]
fn test_os_environment_and_adaptive_policy_matrix() {
    let _serial = PROCESS_METRICS_LOCK.lock().unwrap();
    let env = os_environment();
    let gpu = gpu_capabilities();
    assert!(env.os_major >= 10, "Expected Windows 10/11 major >= 10");
    assert!(env.logical_cpus >= 1);
    assert!(env.physical_cores >= 1 && env.physical_cores <= env.logical_cpus);
    assert!(!gpu.gpu_name.is_empty());
    assert!(!env.storage_bus.is_empty());

    let live = sample_system_resources();
    assert!(live.total_phys_mb > 0);
    assert!(live.handle_count > 0);
    assert!(live.process_working_set_kb > 0);
    assert!(live.process_private_kb > 0);
    println!(
        "[Telemetry] OS={}.{}.{} CPU={}C/{}T AVX2={} GPU=\"{}\" ({}MB, discrete={}) Disk={} (SSD={}) MemLoad={}% WorkingSet={}KB Handles={}",
        env.os_major,
        env.os_minor,
        env.os_build,
        env.physical_cores,
        env.logical_cpus,
        env.avx2_supported,
        gpu.gpu_name,
        gpu.gpu_vram_mb,
        gpu.is_discrete_gpu,
        env.storage_bus,
        env.is_ssd,
        live.memory_load_pct,
        live.process_working_set_kb,
        live.handle_count
    );

    let healthy_sys = SystemResourceSnapshot {
        memory_load_pct: 45,
        avail_phys_mb: 4096,
        total_phys_mb: 16384,
        process_working_set_kb: 18 * 1024,
        process_private_kb: 12 * 1024,
        process_working_set_mb: 18,
        process_private_mb: 12,
        handle_count: 140,
        on_ac_power: true,
        battery_saver: false,
        network_connected: true,
        session_locked: false,
        low_memory_pressure: false,
    };

    let fg = compute_adaptive_policy(true, false, false, false, &healthy_sys);
    assert_eq!(fg.tier, WorkloadTier::ForegroundCritical);
    assert!(fg.high_priority);
    assert!(!fg.eco_qos);
    assert!(!fg.evict_hidden_ui);

    // Hardware-aware WebView2 GPU orchestration + safe fallback verification
    if gpu.has_hardware_gpu && gpu.gpu_vram_mb >= 512 {
        assert_eq!(
            select_webview_gpu_mode(gpu, &healthy_sys, false, false),
            WebViewGpuMode::FullHardwareAcceleration
        );
    }
    let battery_sys = SystemResourceSnapshot {
        on_ac_power: false,
        battery_saver: true,
        ..healthy_sys
    };
    if gpu.has_hardware_gpu {
        assert_eq!(
            select_webview_gpu_mode(gpu, &battery_sys, false, false),
            WebViewGpuMode::BalancedLowPowerGpu
        );
    }
    assert_eq!(
        select_webview_gpu_mode(gpu, &healthy_sys, true, false),
        WebViewGpuMode::SoftwareFallback
    );
    assert_eq!(
        select_webview_gpu_mode(gpu, &healthy_sys, false, true),
        WebViewGpuMode::SoftwareFallback
    );

    let armed = compute_adaptive_policy(false, true, false, false, &healthy_sys);
    assert_eq!(armed.tier, WorkloadTier::ArmedStandby);
    assert!(!armed.eco_qos);
    assert!(!armed.evict_hidden_ui);

    let idle = compute_adaptive_policy(false, false, false, false, &healthy_sys);
    assert_eq!(idle.tier, WorkloadTier::IdleStandby);
    assert_eq!(idle.eco_qos, env.supports_eco_qos);
    assert!(!idle.evict_hidden_ui);

    let low_mem_sys = SystemResourceSnapshot {
        memory_load_pct: 91,
        avail_phys_mb: 320,
        low_memory_pressure: true,
        battery_saver: true,
        network_connected: false,
        ..healthy_sys
    };
    let constrained = compute_adaptive_policy(false, false, false, false, &low_mem_sys);
    assert_eq!(constrained.tier, WorkloadTier::ConstrainedStandby);
    assert!(constrained.below_normal_priority);
    assert!(constrained.evict_hidden_ui);
    assert!(constrained.defer_background_ota);
}

#[test]
fn test_crash_loop_adaptive_backoff_and_safemode_escalation() {
    let mut state = RuntimeHealthState::default();
    let t0 = 1_000_000u64;

    let (b1, s1) = compute_adaptive_recovery(&mut state, t0, "crash_exit");
    assert_eq!(b1, 150);
    assert!(!s1);

    let (b2, s2) = compute_adaptive_recovery(&mut state, t0 + 1_000, "crash_exit");
    assert_eq!(b2, 450);
    assert!(!s2);

    let (b3, s3) = compute_adaptive_recovery(&mut state, t0 + 2_000, "crash_exit");
    assert_eq!(b3, 1_500);
    assert!(!s3);

    // 4th crash inside sliding 90s window escalates into Safe Mode + longer backoff
    let (b4, s4) = compute_adaptive_recovery(&mut state, t0 + 3_000, "hang_recovery");
    assert_eq!(b4, 4_000);
    assert!(s4);
    assert_eq!(state.total_recoveries, 4);
    assert_eq!(state.total_hang_recoveries, 1);

    let (b5, _) = compute_adaptive_recovery(&mut state, t0 + 4_000, "crash_exit");
    assert_eq!(b5, 15_000);

    let (b6, _) = compute_adaptive_recovery(&mut state, t0 + 5_000, "crash_exit");
    assert_eq!(b6, 60_000);
}

#[test]
fn test_sleep_resume_reconciliation_and_resource_stability() {
    let _serial = PROCESS_METRICS_LOCK.lock().unwrap();
    let dir = temp_dir("sleep_reconcile");
    let db_path = dir.join("test.db");
    let db = ScheduleDb::open_at(&db_path).expect("open db");
    assert!(db.health_ping());

    let engine = SchedulerEngine::new(db.clone(), None);
    assert!(engine.health_check());

    // 1. Timer overdue by 5 minutes across long PC sleep -> safely cleared as missed_sleep (no surprise poweroff!)
    let stale_timer = ActiveTimer {
        target_epoch_ms: 100_000,
        created_epoch_ms: 40_000,
        total_ms: 60_000,
        label: "1 min".to_string(),
        source: "preset".to_string(),
        action: PowerAction::Shutdown,
        focus: None,
    };
    engine
        .arm_target_epoch_ms(
            None,
            stale_timer.target_epoch_ms,
            90_000,
            60_000,
            "1 min".to_string(),
            "preset".to_string(),
            PowerAction::Shutdown,
        )
        .unwrap();
    engine.reconcile_after_resume_with_now(None, 400_000);
    assert!(!engine.is_armed());
    assert!(db.get_active_timer().unwrap().is_none());
    let hist = db.list_history().unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].status, "missed_sleep");

    // 2. Brief resume overdue by only 10s (<60s grace) stays armed cleanly for execution
    engine
        .arm_target_epoch_ms(
            None,
            500_000,
            440_000,
            60_000,
            "1 min".to_string(),
            "preset".to_string(),
            PowerAction::Shutdown,
        )
        .unwrap();
    engine.reconcile_after_resume_with_now(None, 510_000);
    assert!(engine.is_armed());
    engine.cancel(None).unwrap();

    // 3. Repeated 80x arm/cancel stress cycle checks handle & RAM stability (zero leak accumulation)
    let before = sample_system_resources();
    for i in 0..80 {
        let act = if i % 2 == 0 {
            PowerAction::Shutdown
        } else {
            PowerAction::Reboot
        };
        engine
            .arm_seconds(None, 600, "10 min".to_string(), "preset".to_string(), act)
            .unwrap();
        assert!(engine.health_check());
        engine.cancel(None).unwrap();
    }
    let after = sample_system_resources();
    let handle_growth = after.handle_count.saturating_sub(before.handle_count);
    println!(
        "[Telemetry] 80x stress handles: before={}, after={} (delta=+{}), ws_after_trim={}KB",
        before.handle_count, after.handle_count, handle_growth, after.process_working_set_kb
    );
    assert!(
        handle_growth <= 4,
        "Handle count grew unexpectedly across 80 cycles: before={}, after={}",
        before.handle_count,
        after.handle_count
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "windows")]
#[test]
fn test_real_multiprocess_guardian_crash_recovery() {
    let _serial = PROCESS_METRICS_LOCK.lock().unwrap();
    let dir = temp_dir("mp_crash");
    let scope = format!("test_crash_{}_{}", std::process::id(), now_epoch_ms());
    let exe = scheduleme_bin();
    assert!(exe.exists(), "Missing debug binary at {:?}", exe);

    signal_clean_exit_for_scope(&scope);

    let mut worker = Command::new(&exe)
        .arg("--test-worker")
        .arg(format!("--scope={}", scope))
        .arg(format!("--health-dir={}", dir.to_string_lossy()))
        .env("SCHEDULEME_ENABLE_GUARDIAN", "1")
        .env("SCHEDULEME_TEST_PROBE_INTERVAL_MS", "250")
        .env("SCHEDULEME_TEST_GRACE_MS", "200")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn test worker");

    let initial_pid = worker.id();

    // Wait for initial worker Named Pipe readiness
    let mut initial_probe = None;
    let t_start = Instant::now();
    while t_start.elapsed() < Duration::from_secs(6) {
        if let Some(p) = query_health_pipe_for_scope(&scope, 400) {
            if p.ok && p.pid == initial_pid {
                initial_probe = Some(p);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    assert!(initial_probe.is_some(), "Initial worker failed to expose health pipe");

    // Allow guardian process to attach
    std::thread::sleep(Duration::from_millis(350));

    // Verify duplicate Guardian launch with identical scope exits cleanly (singleton mutex protection)
    let mut dup_guard = Command::new(&exe)
        .arg("--guardian")
        .arg(format!("--parent-pid={}", initial_pid))
        .arg(format!("--scope={}", scope))
        .arg(format!("--health-dir={}", dir.to_string_lossy()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn duplicate guardian check");
    std::thread::sleep(Duration::from_millis(250));
    assert!(
        dup_guard.try_wait().unwrap().is_some(),
        "Duplicate guardian for identical scope should exit immediately"
    );

    // Forcibly terminate primary worker -> simulates sudden crash / Task Manager kill
    let kill_time = Instant::now();
    let _ = worker.kill();
    let _ = worker.wait();

    // Wait for Guardian to detect dead handle & respawn recovered worker
    let mut recovered_probe = None;
    while kill_time.elapsed() < Duration::from_secs(6) {
        if let Some(p) = query_health_pipe_for_scope(&scope, 400) {
            if p.ok && p.pid != initial_pid {
                recovered_probe = Some(p);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let rec = recovered_probe.expect("Guardian failed to recover terminated worker process");
    let recovery_ms = kill_time.elapsed().as_millis();
    println!(
        "[Telemetry] Crash recovery: initial_pid={}, recovered_pid={}, recovery_latency={}ms",
        initial_pid, rec.pid, recovery_ms
    );
    assert_ne!(rec.pid, initial_pid);
    assert!(is_pid_alive(rec.pid));

    // Verify recovery telemetry persisted cleanly in encrypted .sys/runtime_health.dat
    assert!(!dir.join("runtime_health.json").exists());
    let health: RuntimeHealthState = scheduleme_lib::secure_store::read_encrypted_json(
        &dir,
        "runtime_health.dat",
        None,
    )
    .expect("valid encrypted runtime_health.dat");
    assert!(health.total_recoveries >= 1);
    assert_eq!(health.last_recovery_reason.as_deref(), Some("crash_exit"));

    // Clean exit signal must tear down both Guardian and recovered Worker without respawns
    signal_clean_exit_for_scope(&scope);
    let wait_exit = Instant::now();
    while wait_exit.elapsed() < Duration::from_secs(5) {
        if !is_pid_alive(rec.pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    assert!(
        !is_pid_alive(rec.pid),
        "Recovered worker failed to terminate cleanly on CleanExit signal"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "windows")]
#[test]
fn test_real_multiprocess_guardian_hang_detection_and_recovery() {
    let _serial = PROCESS_METRICS_LOCK.lock().unwrap();
    let dir = temp_dir("mp_hang");
    let scope = format!("test_hang_{}_{}", std::process::id(), now_epoch_ms());
    let exe = scheduleme_bin();
    assert!(exe.exists(), "Missing debug binary at {:?}", exe);

    signal_clean_exit_for_scope(&scope);

    let mut worker = Command::new(&exe)
        .arg("--test-worker")
        .arg(format!("--scope={}", scope))
        .arg(format!("--health-dir={}", dir.to_string_lossy()))
        .env("SCHEDULEME_ENABLE_GUARDIAN", "1")
        .env("SCHEDULEME_TEST_WORKER_MODE", "hang_then_recover")
        .env("SCHEDULEME_TEST_PROBE_INTERVAL_MS", "200")
        .env("SCHEDULEME_TEST_GRACE_MS", "200")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hung test worker");

    let wedged_pid = worker.id();
    let start = Instant::now();
    let mut recovered_probe = None;

    while start.elapsed() < Duration::from_secs(10) {
        if let Some(p) = query_health_pipe_for_scope(&scope, 350) {
            if p.ok && p.pid != wedged_pid {
                recovered_probe = Some(p);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }

    let _ = worker.wait();
    let rec = recovered_probe.expect("Guardian failed to detect & recover wedged worker");
    println!(
        "[Telemetry] Hang detection & recovery: wedged_pid={}, recovered_pid={}, total_elapsed={}ms",
        wedged_pid,
        rec.pid,
        start.elapsed().as_millis()
    );
    assert_ne!(rec.pid, wedged_pid);
    assert!(!is_pid_alive(wedged_pid), "Wedged PID should be terminated");
    assert!(is_pid_alive(rec.pid), "Recovered healthy PID should be running");

    assert!(!dir.join("runtime_health.json").exists());
    let health: RuntimeHealthState = scheduleme_lib::secure_store::read_encrypted_json(
        &dir,
        "runtime_health.dat",
        None,
    )
    .expect("valid encrypted runtime_health.dat");
    assert!(health.total_hang_recoveries >= 1);
    assert_eq!(health.last_recovery_reason.as_deref(), Some("hang_recovery"));

    signal_clean_exit_for_scope(&scope);
    let wait_exit = Instant::now();
    while wait_exit.elapsed() < Duration::from_secs(5) {
        if !is_pid_alive(rec.pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    assert!(!is_pid_alive(rec.pid));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_real_win32_focus_throttling_boost_and_restore() {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;

    // 1. Live running-apps scan returns clean sorted user apps & excludes critical OS processes
    let apps = list_running_focus_apps();
    for app in &apps {
        assert!(
            !is_protected_system_exe(&app.exe_name),
            "Protected OS process leaked into running apps UI: {}",
            app.exe_name
        );
    }

    // 2. Spawn 2 real isolated sleeping Windows processes with 0 console flash (`sort.exe` holding piped stdin)
    let mut bg_child = Command::new("C:\\Windows\\System32\\sort.exe")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .expect("spawn isolated bg child");

    let mut allowed_child = Command::new("C:\\Windows\\System32\\sort.exe")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .expect("spawn isolated allowed child");

    let bg_pid = bg_child.id();
    let allowed_pid = allowed_child.id();

    // Verify Battery profile throttles background PID -> IDLE_PRIORITY_CLASS, boosts allowed -> ABOVE_NORMAL, and restores BOTH -> NORMAL,
    // while simultaneously walking real COM WASAPI endpoints/sessions cleanly with zero crash or leak.
    let (audio_sessions, bg_bat_prio, allowed_prio, bg_restored, allowed_restored) =
        probe_real_win32_focus_primitives(bg_pid, allowed_pid, FocusProfile::Battery);
    println!(
        "[Focus Probe Battery] audio_sessions={}, bg_throttled=0x{:x}, allowed_boost=0x{:x}, restored=(0x{:x},0x{:x})",
        audio_sessions, bg_bat_prio, allowed_prio, bg_restored, allowed_restored
    );
    assert_eq!(bg_bat_prio, IDLE_PRIORITY_CLASS);
    assert_eq!(allowed_prio, ABOVE_NORMAL_PRIORITY_CLASS);
    assert_eq!(bg_restored, NORMAL_PRIORITY_CLASS);
    assert_eq!(allowed_restored, NORMAL_PRIORITY_CLASS);

    // Verify Watch profile throttles background PID -> BELOW_NORMAL_PRIORITY_CLASS and restores -> NORMAL cleanly.
    let (_, bg_watch_prio, _, bg_watch_restored, _) =
        probe_real_win32_focus_primitives(bg_pid, allowed_pid, FocusProfile::Watch);
    println!(
        "[Focus Probe Watch] bg_throttled=0x{:x}, restored=0x{:x}",
        bg_watch_prio, bg_watch_restored
    );
    assert_eq!(bg_watch_prio, BELOW_NORMAL_PRIORITY_CLASS);
    assert_eq!(bg_watch_restored, NORMAL_PRIORITY_CLASS);

    let _ = bg_child.kill();
    let _ = bg_child.wait();
    let _ = allowed_child.kill();
    let _ = allowed_child.wait();
}

