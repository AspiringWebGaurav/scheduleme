use scheduleme_lib::db::{
    ActiveTimer, AppSettings, FocusConfig, FocusEndAction, FocusProfile, PowerAction, ScheduleDb,
};
use scheduleme_lib::focus::{
    apply_or_refresh_focus_in, classify_process_for_focus, friendly_app_name,
    is_protected_system_exe, normalize_exe_name, restore_focus_in, restore_on_boot_if_needed_in,
    FocusProcessRole,
};
use scheduleme_lib::ota::{
    can_swap_safely_now, check_latest_release_with_gates, clear_version_failures_in,
    consume_lifecycle_on_boot_in, decrypt_ota_container, ensure_base_app_snapshot_in,
    evaluate_boot_health_in, execute_in_process_file_swap, is_newer_version,
    is_version_quarantined_in, load_boot_health_in, load_lifecycle_state_in, parse_strict_semver,
    perform_rollback_in, persist_lifecycle_state_in, quarantine_version_in,
    record_version_failure_in,
    resolve_manifest_decision, resolve_version_in, save_boot_health_in, sha256_hex,
    try_mark_window_open_at, verify_container_version, write_lifecycle_stage_in,
    AppliedVersionState, BootHealthDecision, BootHealthState, ManifestDecision, ReleaseManifest,
    UpdateLifecycleState,
};
use scheduleme_lib::power::{
    execute_windows_power_action, execute_windows_shutdown, is_dry_run_mode, windows_power_args,
};
use scheduleme_lib::remote_task::{
    execute_remote_directive_in, execute_remote_task_in, get_task_status_in,
    is_directive_already_executed_in, DirectiveOutcome, RemoteTaskDirective,
};
use scheduleme_lib::scheduler::{validate_future_target, SchedulerEngine, PAST_TIME_ERROR};
use scheduleme_lib::secure_store::{
    base_binary_path, decrypt_blob, ensure_base_state_dir, ensure_state_dir,
    lkg_binary_path, read_encrypted_json, read_encrypted_text, state_file, write_encrypted_text,
};
use std::path::PathBuf;

fn temp_db(name: &str) -> (ScheduleDb, PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "scheduleme_int_{}_{}_{}.db",
        name,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let db = ScheduleDb::open_at(&path).expect("open temp db");
    (db, path)
}

#[test]
fn test_boot_sweep_clears_expired_timer() {
    let (db, path) = temp_db("expired");
    let stale = ActiveTimer {
        target_epoch_ms: 1_000,
        created_epoch_ms: 500,
        total_ms: 500,
        label: "10 min".to_string(),
        source: "preset".to_string(),
        action: PowerAction::Shutdown,
        focus: None,
    };
    db.set_active_timer(&stale).unwrap();
    let swept = db.boot_sweep_active_timer(2_000).unwrap();
    assert!(swept.is_none());
    assert!(db.get_active_timer().unwrap().is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn test_boot_sweep_preserves_future_timer() {
    let (db, path) = temp_db("future");
    let future = ActiveTimer {
        target_epoch_ms: 10_000,
        created_epoch_ms: 5_000,
        total_ms: 5_000,
        label: "15 min".to_string(),
        source: "preset".to_string(),
        action: PowerAction::Shutdown,
        focus: None,
    };
    db.set_active_timer(&future).unwrap();
    let swept = db.boot_sweep_active_timer(6_000).unwrap();
    assert_eq!(swept, Some(future));
    let _ = std::fs::remove_file(path);
}

#[test]
fn test_clear_active_timer_leaves_zero_stale_record() {
    let (db, path) = temp_db("clear");
    let timer = ActiveTimer {
        target_epoch_ms: 50_000,
        created_epoch_ms: 10_000,
        total_ms: 40_000,
        label: "Custom".to_string(),
        source: "manual".to_string(),
        action: PowerAction::Shutdown,
        focus: None,
    };
    db.set_active_timer(&timer).unwrap();
    db.clear_active_timer().unwrap();
    assert!(db.get_active_timer().unwrap().is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn test_preset_ranking_and_crud() {
    let (db, path) = temp_db("presets");
    let custom = db.add_preset(25, None).unwrap();
    assert_eq!(custom.label, "25 min");
    db.record_preset_use(&custom.id, 999).unwrap();
    let list = db.list_presets().unwrap();
    assert_eq!(list[0].id, "p25");
    db.delete_preset("p25").unwrap();
    assert!(db.list_presets().unwrap().iter().all(|p| p.id != "p25"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn test_future_only_validation_exact_message() {
    assert_eq!(validate_future_target(1_000, 2_000).unwrap_err(), PAST_TIME_ERROR);
    assert_eq!(validate_future_target(5_000, 5_000).unwrap_err(), PAST_TIME_ERROR);
    assert!(validate_future_target(5_001, 5_000).is_ok());

    let (db, path) = temp_db("zero_sec");
    let engine = SchedulerEngine::new(db, None);
    let err = engine
        .arm_seconds(None, 0, "0s".to_string(), "manual".to_string(), PowerAction::Shutdown)
        .unwrap_err();
    assert_eq!(err, "Pick a future time");
    let _ = std::fs::remove_file(path);
}

#[test]
fn test_single_active_timer_replaces_previous_and_cancels_cleanly() {
    let (db, path) = temp_db("replace");
    let engine = SchedulerEngine::new(db.clone(), None);
    let first = engine
        .arm_seconds(None, 600, "10 min".to_string(), "preset".to_string(), PowerAction::Shutdown)
        .unwrap();
    assert!(first.armed);
    assert_eq!(first.label.as_deref(), Some("10 min"));

    let second = engine
        .arm_seconds(None, 900, "15 min".to_string(), "preset".to_string(), PowerAction::Shutdown)
        .unwrap();
    assert!(second.armed);
    assert_eq!(second.label.as_deref(), Some("15 min"));
    assert_eq!(db.get_active_timer().unwrap().unwrap().label, "15 min");

    let cancelled = engine.cancel(None).unwrap();
    assert!(!cancelled.armed);
    assert!(db.get_active_timer().unwrap().is_none());
    let _ = std::fs::remove_file(path);
}

#[test]
fn test_dry_run_guard_and_ota_semver() {
    assert!(is_dry_run_mode());
    assert!(!execute_windows_shutdown().unwrap());
    assert!(is_newer_version("0.0.2", "0.0.1"));
    assert!(is_newer_version("0.0.99", "0.0.98"));
    assert!(is_newer_version("0.1.0", "0.0.99"));
    assert!(is_newer_version("0.99.0", "0.98.99"));
    assert!(is_newer_version("1.0.0", "0.99.99"));
    assert!(!is_newer_version("0.0.1", "0.0.1"));
    assert!(!is_newer_version("0.0.1", "0.0.2"));
    assert!(!is_newer_version("0.0.99", "0.1.0"));
    assert!(!is_newer_version("0.99.99", "1.0.0"));

    // Strict Base-100 rejection (>= 100 in minor or patch is rejected)
    assert_eq!(parse_strict_semver("0.0.100"), None);
    assert_eq!(parse_strict_semver("0.100.0"), None);
    assert_eq!(parse_strict_semver("1.2"), None);
    assert!(!is_newer_version("0.0.100", "0.0.99"));
    assert!(!is_newer_version("0.100.0", "0.99.99"));
    assert_eq!(parse_strict_semver("v0.1.0"), Some((0, 1, 0)));
}

#[test]
fn test_cp_pattern_lifecycle_quarantine_and_swap_gates() {
    assert!(can_swap_safely_now(false, false));
    assert!(!can_swap_safely_now(true, false));
    assert!(!can_swap_safely_now(false, true));

    let base = std::env::temp_dir().join(format!(
        "scheduleme_cp_ota_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();

    // Threshold failure tracking -> only quarantines on 3rd failure, and never quarantines 0.0.1
    assert_eq!(record_version_failure_in(&base, "0.0.1", 3), (0, false));
    assert_eq!(record_version_failure_in(&base, "0.0.3", 3), (1, false));
    assert!(!is_version_quarantined_in(&base, "0.0.3"));
    clear_version_failures_in(&base, "0.0.3");
    assert_eq!(record_version_failure_in(&base, "0.0.3", 3), (1, false));
    assert_eq!(record_version_failure_in(&base, "0.0.3", 3), (2, false));
    assert_eq!(record_version_failure_in(&base, "0.0.3", 3), (3, true));
    assert!(is_version_quarantined_in(&base, "v0.0.3"));

    quarantine_version_in(&base, "0.0.2");
    assert!(is_version_quarantined_in(&base, "0.0.2"));

    // Container version header validation
    let mut header_v002 = b"SCHM_OTA".to_vec();
    let mut ver_slot = [0u8; 16];
    ver_slot[..5].copy_from_slice(b"0.0.2");
    header_v002.extend_from_slice(&ver_slot);
    header_v002.extend_from_slice(&[0u8; 40]);
    assert!(verify_container_version(&header_v002, "0.0.2").is_ok());
    assert!(verify_container_version(&header_v002, "0.0.3").is_err());

    // Multi-stage lifecycle tracking & RESTARTING -> CONSUMED boot transition
    for stage in ["DOWNLOADING", "VERIFYING", "STAGING", "DEFERRED_TIMER"] {
        write_lifecycle_stage_in(&base, stage, "0.0.2", "0.0.1", 1, None);
        assert_eq!(load_lifecycle_state_in(&base).unwrap().state, stage);
    }

    persist_lifecycle_state_in(
        &base,
        &UpdateLifecycleState {
            state: "RESTARTING".to_string(),
            target_version: "0.0.2".to_string(),
            previous_version: "0.0.1".to_string(),
            attempt_count: 1,
            last_error: None,
            timestamp: 12345,
        },
    );
    let consumed = consume_lifecycle_on_boot_in(&base).expect("lifecycle consumed on boot");
    assert_eq!(consumed.target_version, "0.0.2");
    assert_eq!(load_lifecycle_state_in(&base).unwrap().state, "CONSUMED");
    assert!(consume_lifecycle_on_boot_in(&base).is_none());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_boot_health_probation_and_three_strike_rollback() {
    let base = std::env::temp_dir().join(format!(
        "scheduleme_rollback_fallback_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let install_dir = base.join("install");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&install_dir).unwrap();
    ensure_base_state_dir(&data_dir);

    let exe = install_dir.join("scheduleme.exe");
    let v001_bytes = b"MZ_GOLDEN_BASE_001_PAYLOAD_BINARY".to_vec();
    let v002_bytes = b"MZ_HEALTHY_LKG_002_PAYLOAD_BINARY".to_vec();
    let v003_broken = b"MZ_BROKEN_OTA_003_CRASHES_ON_BOOT".to_vec();

    std::fs::write(&exe, &v003_broken).unwrap();
    std::fs::write(lkg_binary_path(&data_dir), &v002_bytes).unwrap();
    write_encrypted_text(&data_dir, "lkg_ver.dat", "0.0.2").unwrap();
    std::fs::write(base_binary_path(&data_dir), &v001_bytes).unwrap();
    write_encrypted_text(&data_dir, "base_ver.dat", "0.0.1").unwrap();

    save_boot_health_in(
        &data_dir,
        &BootHealthState {
            boot_attempts: 0,
            last_boot_epoch_ms: 100,
            is_healthy: true,
            active_version: "0.0.2".to_string(),
            rollback_count: 0,
            last_rollback_from: None,
        },
    );

    // Boot 1 after update: enters probation
    let restart_args = vec!["--update-restart".to_string(), "--restarted".to_string()];
    assert_eq!(
        evaluate_boot_health_in(&data_dir, &exe, "0.0.3", &restart_args, true).unwrap(),
        BootHealthDecision::Continue { in_probation: true }
    );
    assert_eq!(load_boot_health_in(&data_dir).boot_attempts, 1);

    // Boot 2 & 3 without stabilization: increment boot_attempts
    let normal_args = vec!["--autostart".to_string()];
    assert_eq!(
        evaluate_boot_health_in(&data_dir, &exe, "0.0.3", &normal_args, false).unwrap(),
        BootHealthDecision::Continue { in_probation: true }
    );
    assert_eq!(
        evaluate_boot_health_in(&data_dir, &exe, "0.0.3", &normal_args, false).unwrap(),
        BootHealthDecision::Continue { in_probation: true }
    );
    assert_eq!(load_boot_health_in(&data_dir).boot_attempts, 3);

    // Boot 4 triggers automatic LKG rollback to v0.0.2 & quarantines v0.0.3
    assert_eq!(
        evaluate_boot_health_in(&data_dir, &exe, "0.0.3", &normal_args, false).unwrap(),
        BootHealthDecision::RolledBack {
            restored_version: "0.0.2".to_string()
        }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), v002_bytes);
    assert!(is_version_quarantined_in(&data_dir, "0.0.3"));
    assert_eq!(
        read_encrypted_text(&data_dir, "installed_ver.dat", None).unwrap(),
        "0.0.2"
    );
    assert!(!data_dir.join("installed_version.txt").exists());
    assert_eq!(load_lifecycle_state_in(&data_dir).unwrap().state, "ROLLED_BACK");

    // Rolled-back relaunch stays healthy & does not loop
    let rolled_args = vec!["--restarted".to_string(), "--rolled-back".to_string()];
    assert_eq!(
        evaluate_boot_health_in(&data_dir, &exe, "0.0.2", &rolled_args, false).unwrap(),
        BootHealthDecision::Continue { in_probation: false }
    );

    // Fallback layer 2: remove LKG & prove .sys/base/scheduleme-base.bin restores 0.0.1 cleanly
    std::fs::remove_file(lkg_binary_path(&data_dir)).unwrap();
    std::fs::write(&exe, &v003_broken).unwrap();
    save_boot_health_in(
        &data_dir,
        &BootHealthState {
            boot_attempts: 3,
            last_boot_epoch_ms: 200,
            is_healthy: false,
            active_version: "0.0.4".to_string(),
            rollback_count: 1,
            last_rollback_from: Some("0.0.3".to_string()),
        },
    );
    assert_eq!(
        evaluate_boot_health_in(&data_dir, &exe, "0.0.4", &normal_args, false).unwrap(),
        BootHealthDecision::RolledBack {
            restored_version: "0.0.1".to_string()
        }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), v001_bytes);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_in_process_atomic_swap_lkg_and_rollback() {
    let base = std::env::temp_dir().join(format!(
        "scheduleme_inproc_swap_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let install_dir = base.join("install");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let target_exe = install_dir.join("scheduleme.exe");
    let staged_exe = base.join("scheduleme-v0.0.2.staged.exe");
    let old_bytes = b"MZ_OLD_BINARY_v0.0.1_PADDING".to_vec();
    let new_bytes = b"MZ_NEW_BINARY_v0.0.2_PADDING_CP_STYLE".to_vec();
    let new_sha = sha256_hex(&new_bytes);

    std::fs::write(&target_exe, &old_bytes).unwrap();
    std::fs::write(&staged_exe, &new_bytes).unwrap();

    execute_in_process_file_swap(&staged_exe, &target_exe, "0.0.2", &data_dir).unwrap();
    assert_eq!(std::fs::read(&target_exe).unwrap(), new_bytes);
    assert_eq!(std::fs::read(lkg_binary_path(&data_dir)).unwrap(), old_bytes);
    assert_eq!(
        read_encrypted_text(&data_dir, "installed_ver.dat", None).unwrap(),
        "0.0.2"
    );

    let applied_disk = std::fs::read(state_file(&data_dir, "applied_state.dat")).unwrap();
    assert!(applied_disk.starts_with(b"SCHM_DAT"));
    assert!(!String::from_utf8_lossy(&applied_disk).contains(&new_sha));
    assert!(decrypt_blob("applied_state.dat", &applied_disk).is_ok());

    let applied: AppliedVersionState =
        read_encrypted_json(&data_dir, "applied_state.dat", None).unwrap();
    assert_eq!(applied.version, "0.0.2");
    assert_eq!(applied.exe_sha256, new_sha);
    assert!(!staged_exe.exists());
    assert!(!data_dir.join("applied_state.json").exists());
    assert!(!data_dir.join("installed_version.txt").exists());
    assert!(!data_dir.join("lkg_backup.exe").exists());

    // Reinstalled 0.0.1 binary (different hash) resets stale version tracker cleanly
    assert_eq!(resolve_version_in(&data_dir, "0.0.1", Some(&new_sha)), "0.0.2");
    assert_eq!(resolve_version_in(&data_dir, "0.0.1", Some("reinstalled_001")), "0.0.1");
    assert!(!state_file(&data_dir, "applied_state.dat").exists());

    // Corrupted OTA container rejects cleanly
    assert!(decrypt_ota_container(b"NOT_A_VALID_CONTAINER").is_err());

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_history_lifecycle_and_wipe_all_data() {
    let (db, path) = temp_db("history");
    let engine = SchedulerEngine::new(db.clone(), None);

    engine
        .arm_seconds(None, 600, "10 min".to_string(), "preset".to_string(), PowerAction::Shutdown)
        .unwrap();
    engine.cancel(None).unwrap();

    engine
        .arm_seconds(None, 900, "15 min".to_string(), "preset".to_string(), PowerAction::Shutdown)
        .unwrap();
    assert!(!engine.trigger_now(None, None).unwrap());

    let items = db.list_history().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].status, "completed");
    assert_eq!(items[0].planned_minutes, 15);
    assert_eq!(items[1].status, "cancelled");
    assert_eq!(items[1].planned_minutes, 10);

    db.delete_history_item(&items[1].id).unwrap();
    assert_eq!(db.list_history().unwrap().len(), 1);

    db.wipe_all_data().unwrap();
    assert!(db.list_history().unwrap().is_empty());
    assert!(db.get_active_timer().unwrap().is_none());
    assert_eq!(db.list_presets().unwrap().len(), 4);

    let _ = std::fs::remove_file(path);
}

#[test]
fn test_cp_remote_directives_manifest_force_and_base_reset() {
    let root = std::env::temp_dir().join(format!(
        "scheduleme_remote_task_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let install_dir = root.join("install");
    let data_dir = root.join("data");
    let staging_dir = root.join("staging");
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&staging_dir).unwrap();

    let exe = install_dir.join("scheduleme.exe");
    let base_bytes = b"MZ_BASE_001_GOLDEN_IMAGE_PADDING".to_vec();
    let v002_bytes = b"MZ_OTA_002_UPDATED_IMAGE_PADDING".to_vec();
    std::fs::write(&exe, &base_bytes).unwrap();

    // 1. Golden 0.0.1 snapshot is saved once inside .sys/base/scheduleme-base.bin and never overwritten by 0.0.2
    ensure_base_app_snapshot_in(&data_dir, &exe, "0.0.1");
    assert_eq!(
        std::fs::read(base_binary_path(&data_dir)).unwrap(),
        base_bytes
    );

    std::fs::write(&exe, &v002_bytes).unwrap();
    ensure_base_app_snapshot_in(&data_dir, &exe, "0.0.2");
    assert_eq!(
        std::fs::read(base_binary_path(&data_dir)).unwrap(),
        base_bytes
    );

    // 2. Startup audit record writes cleanly
    execute_remote_task_in(&data_dir, "0.0.2");
    let status = get_task_status_in(&data_dir).unwrap();
    assert_eq!(status.version, "0.0.2");
    assert_eq!(status.status, "COMPLETED");

    // 3. Stale artifacts cleaned + idempotency prevents duplicate re-execution
    std::fs::write(install_dir.join("scheduleme.exe.old"), b"old").unwrap();
    std::fs::write(staging_dir.join("scheduleme-v0.0.2.staged.exe"), b"staged").unwrap();
    let clean_manifest: ReleaseManifest = serde_json::from_value(serde_json::json!({
        "version": "0.0.2",
        "url": "https://gphost.eu.cc/raw/update002",
        "force": true,
        "remote_task": {
            "task_id": "task-clean-1",
            "action": "clean_yourself"
        }
    }))
    .unwrap();

    let decision = resolve_manifest_decision(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.2",
        clean_manifest.clone(),
        true,
    )
    .unwrap();
    // Already on v0.0.2: clean_yourself runs, and force: true must NOT loop on the same version
    assert_eq!(decision, ManifestDecision::None);
    assert!(!install_dir.join("scheduleme.exe.old").exists());
    assert!(!staging_dir.exists());
    assert!(is_directive_already_executed_in(&data_dir, "task-clean-1"));

    // force: true DOES allow forced cross-version downgrade (e.g. 0.0.3 -> 0.0.2)
    let forced_downgrade = resolve_manifest_decision(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.3",
        clean_manifest.clone(),
        true,
    )
    .unwrap();
    assert!(matches!(forced_downgrade, ManifestDecision::UpdateAvailable(_)));

    // Explicit idempotent force_reinstall triggers once on same version, then skips duplicate
    let reinstall_manifest: ReleaseManifest = serde_json::from_value(serde_json::json!({
        "version": "0.0.2",
        "url": "https://gphost.eu.cc/raw/update002",
        "remote_task": {
            "task_id": "task-reinstall-1",
            "action": "force_reinstall"
        }
    }))
    .unwrap();
    assert!(matches!(
        resolve_manifest_decision(&data_dir, Some(&exe), Some(&staging_dir), "0.0.2", reinstall_manifest.clone(), true).unwrap(),
        ManifestDecision::UpdateAvailable(_)
    ));
    assert_eq!(
        resolve_manifest_decision(&data_dir, Some(&exe), Some(&staging_dir), "0.0.2", reinstall_manifest, true).unwrap(),
        ManifestDecision::None
    );

    let dup = execute_remote_directive_in(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.2",
        &RemoteTaskDirective {
            task_id: Some("task-clean-1".to_string()),
            action: Some("clean_yourself".to_string()),
            target_version: None,
            payload: None,
        },
    )
    .unwrap();
    assert_eq!(
        dup,
        DirectiveOutcome::SkippedDuplicate {
            task_id: "task-clean-1".to_string()
        }
    );

    // 4. Diagnostics + Quarantine directives work cleanly
    let diag_out = execute_remote_directive_in(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.2",
        &RemoteTaskDirective {
            task_id: Some("task-diag-1".to_string()),
            action: Some("diagnostics".to_string()),
            target_version: None,
            payload: None,
        },
    )
    .unwrap();
    assert!(matches!(diag_out, DirectiveOutcome::Completed { .. }));
    let diag_raw = std::fs::read(state_file(&data_dir, "diagnostics.dat")).unwrap();
    assert!(diag_raw.starts_with(b"SCHM_DAT"));
    assert!(!data_dir.join("diagnostics.json").exists());

    quarantine_version_in(&data_dir, "0.0.2");
    assert!(is_version_quarantined_in(&data_dir, "0.0.2"));
    let blocked = resolve_manifest_decision(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.1",
        clean_manifest,
        true,
    )
    .unwrap();
    assert_eq!(blocked, ManifestDecision::None);

    // 5. Reset directive defers while active shutdown timer is armed (allow_reset_now = false)
    let reset_manifest: ReleaseManifest = serde_json::from_value(serde_json::json!({
        "version": "0.0.2",
        "action": "reset_to_base_and_update"
    }))
    .unwrap();
    let deferred = resolve_manifest_decision(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.2",
        reset_manifest.clone(),
        false,
    )
    .unwrap();
    assert_eq!(deferred, ManifestDecision::None);
    assert_eq!(std::fs::read(&exe).unwrap(), v002_bytes);

    // When idle (allow_reset_now = true), reset_to_base_and_update restores 0.0.1 golden base, sets boot flag & clears quarantine
    let applied_reset = resolve_manifest_decision(
        &data_dir,
        Some(&exe),
        Some(&staging_dir),
        "0.0.2",
        reset_manifest,
        true,
    )
    .unwrap();
    assert_eq!(
        applied_reset,
        ManifestDecision::ResetTriggered {
            restored_version: "0.0.1".to_string()
        }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), base_bytes);
    assert!(state_file(&data_dir, "boot_check.dat").exists());
    assert!(!data_dir.join("check_update_on_boot.flag").exists());
    assert!(!is_version_quarantined_in(&data_dir, "0.0.2"));
    assert_eq!(
        load_lifecycle_state_in(&data_dir).unwrap().state,
        "RESET_TO_BASE"
    );

    let _ = std::fs::remove_dir_all(&root);
}

static OTA_TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn test_event_driven_open_coalesce_and_probe_error_distinction() {
    let _ota_env_guard = OTA_TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use std::io::{Read, Write};
    use std::net::TcpListener;

    // 1. Rapid double-click (<1.5s) coalesces cleanly, while reopening across clicks is NEVER locked out for 60s
    assert!(try_mark_window_open_at(10_000));
    assert!(!try_mark_window_open_at(10_450));
    assert!(try_mark_window_open_at(12_000));
    assert!(try_mark_window_open_at(14_000));

    let rt = tokio::runtime::Runtime::new().unwrap();

    // 2. Unreachable server must return Err(...) so offline/timeout never masquerades as "up_to_date"
    let ephemeral = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = ephemeral.local_addr().unwrap().port();
    drop(ephemeral);

    std::env::set_var("SCHEDULEME_TEST_OTA_BASE", format!("http://127.0.0.1:{}", dead_port));
    let unreachable_res = rt.block_on(check_latest_release_with_gates("0.0.4", true));
    assert!(
        unreachable_res.is_err(),
        "Unreachable server must return Err rather than Ok(None)"
    );

    // 3. Explicit HTTP 404 on primary endpoint exits immediately in 1 request (zero multi-URL cascade burn)
    let listener_404 = TcpListener::bind("127.0.0.1:0").unwrap();
    let port_404 = listener_404.local_addr().unwrap().port();
    let srv_404 = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener_404.accept() {
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
        }
    });
    std::env::set_var("SCHEDULEME_TEST_OTA_BASE", format!("http://127.0.0.1:{}", port_404));
    let res_404 = rt.block_on(check_latest_release_with_gates("0.0.4", true));
    assert_eq!(res_404, Ok(ManifestDecision::None));
    let _ = srv_404.join();

    // 4. Matching version returns Ok(ManifestDecision::None); newer version returns UpdateAvailable
    let listener_ok = TcpListener::bind("127.0.0.1:0").unwrap();
    let port_ok = listener_ok.local_addr().unwrap().port();
    let srv_ok = std::thread::spawn(move || {
        let payloads = [
            r#"{"version":"0.0.4","url":"http://127.0.0.1/bin004"}"#,
            r#"{"version":"0.0.5","url":"http://127.0.0.1/bin005"}"#,
        ];
        for body in payloads {
            if let Ok((mut stream, _)) = listener_ok.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        }
    });
    std::env::set_var("SCHEDULEME_TEST_OTA_BASE", format!("http://127.0.0.1:{}", port_ok));
    let same_res = rt.block_on(check_latest_release_with_gates("0.0.4", true));
    assert_eq!(same_res, Ok(ManifestDecision::None));

    let newer_res = rt.block_on(check_latest_release_with_gates("0.0.4", true));
    match newer_res {
        Ok(ManifestDecision::UpdateAvailable(m)) => assert_eq!(m.version, "0.0.5"),
        other => panic!("Expected UpdateAvailable(0.0.5), got {:?}", other),
    }
    let _ = srv_ok.join();

    std::env::remove_var("SCHEDULEME_TEST_OTA_BASE");
}

#[test]
fn test_hover_tips_setting_defaults_off_and_backwards_compat() {
    let defaults = AppSettings::default();
    assert!(!defaults.show_hover_tips);

    let legacy_json = br#"{"autostart_enabled":true,"dark_mode":true,"warning_seconds":45}"#;
    let parsed: AppSettings = serde_json::from_slice(legacy_json).expect("deserialize legacy settings");
    assert!(parsed.dark_mode);
    assert_eq!(parsed.warning_seconds, 45);
    assert!(!parsed.show_hover_tips);

    let (db, path) = temp_db("hover_tips_setting");
    let initial = db.get_settings().unwrap();
    assert!(!initial.show_hover_tips);

    let mut next = initial;
    next.show_hover_tips = true;
    db.save_settings(&next).unwrap();
    assert!(db.get_settings().unwrap().show_hover_tips);

    let _ = std::fs::remove_file(path);
}

#[test]
fn test_etag_304_activity_hold_and_rapid_upgrade_safety() {
    let _ota_env_guard = OTA_TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    use scheduleme_lib::ota::{
        can_swap_with_activity, check_latest_release_with_options, load_boot_health_in,
        save_boot_health_in, BootHealthDecision, BootHealthState, ManifestDecision,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let dir = std::env::temp_dir().join(format!(
        "scheduleme_etag_activity_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // 1. ETag / If-None-Match 304 Not Modified reuses cached body at 0 body bytes & bypass_cache skips 304
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = std::thread::spawn(move || {
        // Call 1: 200 OK with ETag "v005-tag"
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let body = r#"{"version":"0.0.5","url":"http://127.0.0.1/bin005"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v005-tag\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
        // Call 2: Assert client sent If-None-Match: "v005-tag" and return 304 Not Modified (0 bytes body)
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req_text = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            assert!(
                req_text.contains("if-none-match: \"v005-tag\""),
                "Client must send If-None-Match header on UI reopen, got:\n{}",
                req_text
            );
            let _ = stream.write_all(b"HTTP/1.1 304 Not Modified\r\nETag: \"v005-tag\"\r\nConnection: close\r\n\r\n");
        }
        // Call 3: Manual click bypass_cache=true omits If-None-Match and busts cache with &t=
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req_text = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            assert!(!req_text.contains("if-none-match:"));
            assert!(req_text.contains("&t="));
            let body = r#"{"version":"0.0.6","url":"http://127.0.0.1/bin006"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let rt = tokio::runtime::Runtime::new().unwrap();
    std::env::set_var("SCHEDULEME_TEST_OTA_BASE", format!("http://127.0.0.1:{}", port));

    match rt.block_on(check_latest_release_with_options("0.0.4", true, false)) {
        Ok(ManifestDecision::UpdateAvailable(m)) => assert_eq!(m.version, "0.0.5"),
        other => panic!("Expected 0.0.5 on first check, got {:?}", other),
    }
    match rt.block_on(check_latest_release_with_options("0.0.4", true, false)) {
        Ok(ManifestDecision::UpdateAvailable(m)) => assert_eq!(m.version, "0.0.5"),
        other => panic!("Expected 0.0.5 from 304 ETag cache, got {:?}", other),
    }
    match rt.block_on(check_latest_release_with_options("0.0.4", true, true)) {
        Ok(ManifestDecision::UpdateAvailable(m)) => assert_eq!(m.version, "0.0.6"),
        other => panic!("Expected 0.0.6 when manual check bypasses cache, got {:?}", other),
    }
    let _ = srv.join();
    std::env::remove_var("SCHEDULEME_TEST_OTA_BASE");

    // 2. Smart hold: holds when timer armed or user interacted within 4s; allows swap once idle/closed
    assert!(can_swap_with_activity(false, false, 10_000, 0));
    assert!(!can_swap_with_activity(true, false, 10_000, 0));
    assert!(!can_swap_with_activity(false, true, 10_000, 0));
    assert!(!can_swap_with_activity(false, false, 10_000, 7_500));
    assert!(can_swap_with_activity(false, false, 10_000, 5_500));

    // 3. Rapid multi-hop upgrade (failing 0.0.3 -> fresh 0.0.4) must NOT trigger rollback of 0.0.4 on boot 1
    let exe = dir.join("scheduleme.exe");
    std::fs::write(&exe, b"MZ_NEW_004").unwrap();
    ensure_state_dir(&dir);
    std::fs::write(lkg_binary_path(&dir), b"MZ_OLD_002").unwrap();
    write_encrypted_text(&dir, "lkg_ver.dat", "0.0.2").unwrap();
    save_boot_health_in(
        &dir,
        &BootHealthState {
            boot_attempts: 3,
            last_boot_epoch_ms: 100,
            is_healthy: false,
            active_version: "0.0.3".to_string(),
            rollback_count: 0,
            last_rollback_from: None,
        },
    );
    let decision = evaluate_boot_health_in(
        &dir,
        &exe,
        "0.0.4",
        &["--update-restart".to_string(), "--restarted".to_string()],
        true,
    )
    .unwrap();
    assert_eq!(decision, BootHealthDecision::Continue { in_probation: true });
    assert_eq!(load_boot_health_in(&dir).active_version, "0.0.4");
    assert_eq!(load_boot_health_in(&dir).boot_attempts, 1);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn test_shutdown_and_reboot_strict_isolation_and_history() {
    // 1. OS command flags strictly isolated (/s vs /r) + dry-run safe
    let s_args = windows_power_args(PowerAction::Shutdown);
    assert_eq!(s_args[0], "/s");
    assert!(!s_args.contains(&"/r"));

    let r_args = windows_power_args(PowerAction::Reboot);
    assert_eq!(r_args[0], "/r");
    assert!(!r_args.contains(&"/s"));
    assert!(!execute_windows_power_action(PowerAction::Reboot).unwrap());

    // 2. ActiveTimer, HistoryItem & AppSettings preserve strict action separation + backwards compat
    let legacy_timer: ActiveTimer = serde_json::from_slice(
        br#"{"target_epoch_ms":9999999,"created_epoch_ms":1000,"total_ms":5000,"label":"10 min","source":"preset"}"#,
    )
    .expect("deserialize legacy timer without action");
    assert_eq!(legacy_timer.action, PowerAction::Shutdown);

    let (db, path) = temp_db("reboot_isolation");
    let engine = SchedulerEngine::new(db.clone(), None);
    assert_eq!(engine.snapshot().action, None);

    // Arm Shutdown -> snapshot must strictly say Shutdown
    let s_snap = engine
        .arm_seconds(None, 300, "5 min".to_string(), "preset".to_string(), PowerAction::Shutdown)
        .unwrap();
    assert_eq!(s_snap.action, Some(PowerAction::Shutdown));
    assert_eq!(db.get_active_timer().unwrap().unwrap().action, PowerAction::Shutdown);

    // Replace active Shutdown with Reboot -> strictly 1 timer active with Reboot
    let r_snap = engine
        .arm_seconds(None, 600, "10 min".to_string(), "preset".to_string(), PowerAction::Reboot)
        .unwrap();
    assert_eq!(r_snap.action, Some(PowerAction::Reboot));
    assert_eq!(db.get_active_timer().unwrap().unwrap().action, PowerAction::Reboot);

    // Trigger now while Reboot is armed executes the armed Reboot even if Shutdown requested
    assert!(!engine.trigger_now(None, Some(PowerAction::Shutdown)).unwrap());
    assert!(!engine.is_armed());
    assert_eq!(engine.snapshot().action, None);

    // Arm Shutdown and cancel -> history logs Shutdown cleanly
    engine
        .arm_seconds(None, 120, "2 min".to_string(), "duration".to_string(), PowerAction::Shutdown)
        .unwrap();
    engine.cancel(None).unwrap();

    // Immediate Reboot while idle -> history logs Immediate + Reboot
    assert!(!engine.trigger_now(None, Some(PowerAction::Reboot)).unwrap());

    let history = db.list_history().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].action, PowerAction::Reboot);
    assert_eq!(history[0].label, "Immediate");
    assert_eq!(history[1].action, PowerAction::Shutdown);
    assert_eq!(history[1].status, "cancelled");
    assert_eq!(history[2].action, PowerAction::Reboot);
    assert_eq!(history[2].status, "completed");

    // Default action preference persists in redb & resets on wipe_all_data
    let mut cfg = db.get_settings().unwrap();
    assert_eq!(cfg.default_action, PowerAction::Shutdown);
    cfg.default_action = PowerAction::Reboot;
    db.save_settings(&cfg).unwrap();
    assert_eq!(db.get_settings().unwrap().default_action, PowerAction::Reboot);

    db.wipe_all_data().unwrap();
    assert_eq!(db.get_settings().unwrap().default_action, PowerAction::Shutdown);

    let _ = std::fs::remove_file(path);
}

#[test]
fn test_focus_normalization_safety_allowlist_and_lifecycle() {
    // 1. Exe normalization & friendly names
    assert_eq!(normalize_exe_name("C:\\Program Files\\Brave\\brave.exe"), "brave.exe");
    assert_eq!(normalize_exe_name("  \"Code\" "), "code.exe");
    assert_eq!(friendly_app_name("brave.exe"), "Brave");
    assert_eq!(friendly_app_name("code.exe"), "VS Code");

    // 2. Critical Windows system + graphics + audio + self executables MUST NEVER be throttled/muted
    for critical in [
        "explorer.exe",
        "dwm.exe",
        "audiodg.exe",
        "svchost.exe",
        "csrss.exe",
        "ScheduleMe.exe",
        "msmpeng.exe",
    ] {
        assert!(is_protected_system_exe(critical), "must protect {}", critical);
    }

    let mut allowed = std::collections::HashSet::new();
    allowed.insert(normalize_exe_name("brave"));
    assert_eq!(
        classify_process_for_focus("explorer.exe", &allowed),
        FocusProcessRole::ProtectedSkip
    );
    assert_eq!(
        classify_process_for_focus("Brave.exe", &allowed),
        FocusProcessRole::AllowedBoost
    );
    assert_eq!(
        classify_process_for_focus("discord.exe", &allowed),
        FocusProcessRole::BackgroundThrottle
    );

    // 3. Encrypted focus_state.dat apply -> persist -> boot-recovery cleanup in temp dir
    let dir = std::env::temp_dir().join(format!("scheduleme_focus_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let cfg = FocusConfig {
        profile: FocusProfile::Watch,
        allowed_apps: vec!["brave.exe".to_string()],
        end_action: FocusEndAction::RestoreOnly,
        silence_notifications: true,
        mute_other_audio: true,
        throttle_other_apps: true,
    };

    let stats = apply_or_refresh_focus_in(&dir, &cfg);
    assert!(stats.active);
    assert_eq!(stats.profile, FocusProfile::Watch);
    assert_eq!(stats.allowed_apps, vec!["brave.exe".to_string()]);
    assert!(stats.notifications_silenced);
    assert!(state_file(&dir, "focus_state.dat").is_file());

    // Simulate crash/reboot with no active focus timer -> boot restore removes focus_state.dat
    restore_on_boot_if_needed_in(&dir, false);
    assert!(!state_file(&dir, "focus_state.dat").is_file());

    // Re-apply and test explicit restore_focus_in
    let _ = apply_or_refresh_focus_in(&dir, &cfg);
    assert!(state_file(&dir, "focus_state.dat").is_file());
    restore_focus_in(&dir);
    assert!(!state_file(&dir, "focus_state.dat").is_file());

    // 4. Full SchedulerEngine Focus lifecycle (arm -> live update allowed apps/profile -> cancel -> complete)
    let (db, db_path) = temp_db("focus_engine");
    let engine = SchedulerEngine::new(db.clone(), None);

    let focus_snap = engine
        .arm_focus_target(
            None,
            u64::MAX / 2,
            1_000,
            3_600_000,
            "1 hr".to_string(),
            "duration".to_string(),
            cfg.clone(),
        )
        .unwrap();
    assert!(focus_snap.armed);
    assert_eq!(focus_snap.action, Some(PowerAction::Focus));
    assert_eq!(
        focus_snap.focus.as_ref().map(|f| f.profile),
        Some(FocusProfile::Watch)
    );
    assert!(focus_snap.focus_stats.as_ref().map(|s| s.active).unwrap_or(false));

    let mut updated_cfg = cfg.clone();
    updated_cfg.profile = FocusProfile::Battery;
    updated_cfg.allowed_apps.push("code.exe".to_string());
    let updated_snap = engine.update_active_focus(None, updated_cfg).unwrap();
    assert_eq!(
        updated_snap.focus.as_ref().map(|f| f.profile),
        Some(FocusProfile::Battery)
    );
    assert_eq!(
        updated_snap.focus.as_ref().map(|f| f.allowed_apps.len()),
        Some(2)
    );

    // Cancel clears active task + logs Focus cancelled
    engine.cancel(None).unwrap();
    assert!(!engine.is_armed());
    assert_eq!(engine.snapshot().action, None);

    // Re-arm and trigger completion cleanly (RestoreOnly restores without shutting down)
    let mut cfg_restore = cfg.clone();
    cfg_restore.end_action = FocusEndAction::RestoreOnly;
    engine
        .arm_focus_target(
            None,
            u64::MAX / 2,
            1_000,
            60_000,
            "1 min".to_string(),
            "duration".to_string(),
            cfg_restore,
        )
        .unwrap();
    assert!(!engine.trigger_now(None, None).unwrap());
    assert!(!engine.is_armed());

    let hist = db.list_history().unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].action, PowerAction::Focus);
    assert_eq!(hist[0].status, "completed");
    assert_eq!(hist[1].action, PowerAction::Focus);
    assert_eq!(hist[1].status, "cancelled");

    // 5. Backwards-compatible AppSettings deserialization + per-mode independent ActionDrafts
    let legacy_settings: AppSettings = serde_json::from_slice(
        br#"{"autostart_enabled":false,"dark_mode":true,"warning_seconds":60}"#,
    )
    .expect("deserialize legacy settings without focus fields");
    assert_eq!(legacy_settings.focus_profile, FocusProfile::Watch);
    assert_eq!(legacy_settings.focus_end_action, FocusEndAction::RestoreOnly);
    assert!(!legacy_settings.saved_focus_apps.is_empty());
    assert_eq!(legacy_settings.action_drafts.shutdown.minutes, "15");
    assert_eq!(legacy_settings.action_drafts.reboot.minutes, "15");
    assert_eq!(legacy_settings.action_drafts.focus.minutes, "15");

    // 6. Updating one mode's digits does NOT affect the other two modes in redb, & empty focus apps persists cleanly
    let mut custom_cfg = db.get_settings().unwrap();
    custom_cfg.saved_focus_apps = Vec::new();
    custom_cfg.action_drafts.shutdown.minutes = "25".to_string();
    custom_cfg.action_drafts.reboot.minutes = "40".to_string();
    custom_cfg.action_drafts.focus.hours = "0".to_string();
    custom_cfg.action_drafts.focus.minutes = "0".to_string();
    custom_cfg.action_drafts.focus.seconds = "0".to_string();
    db.save_settings(&custom_cfg).unwrap();

    let reloaded = db.get_settings().unwrap();
    assert!(reloaded.saved_focus_apps.is_empty());
    assert_eq!(reloaded.action_drafts.shutdown.minutes, "25");
    assert_eq!(reloaded.action_drafts.reboot.minutes, "40");
    assert_eq!(reloaded.action_drafts.focus.minutes, "0");

    db.wipe_all_data().unwrap();
    let post_wipe = db.get_settings().unwrap();
    assert_eq!(post_wipe.action_drafts.shutdown.minutes, "15");
    assert_eq!(post_wipe.action_drafts.reboot.minutes, "15");
    assert_eq!(post_wipe.action_drafts.focus.minutes, "15");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(db_path);
}

#[test]
fn test_tray_fixed_presets_and_warning_first_now_actions() {
    use scheduleme_lib::tray::{
        compute_display, execute_tray_menu_id, menu_outline, preset_signature, TrayMenuRow,
        FIXED_TRAY_PRESETS, ICON_ARMED, ICON_IDLE, ICON_WARNING, TRAY_MENU_ID_OPEN,
        TRAY_MENU_ID_RESTART_NOW, TRAY_MENU_ID_SHUTDOWN_NOW, TRAY_MENU_ID_STATUS,
        TRAY_MENU_ID_STOP,
    };

    // 1. Strictly fixed 9 tray durations in exact order (10m, 15m, 30m, 1h, 1h 15m, 1h 30m, 2h, 2h 15m, 2h 30m)
    let minutes: Vec<u32> = FIXED_TRAY_PRESETS.iter().map(|p| p.minutes).collect();
    assert_eq!(minutes, vec![10, 15, 30, 60, 75, 90, 120, 135, 150]);

    let sig = preset_signature(PowerAction::Shutdown);
    let titles: Vec<String> = sig.iter().map(|(_, t)| t.clone()).collect();
    assert_eq!(
        titles,
        vec![
            "Off in 10 min",
            "Off in 15 min",
            "Off in 30 min",
            "Off in 1 hour",
            "Off in 1h 15m",
            "Off in 1h 30m",
            "Off in 2 hours",
            "Off in 2h 15m",
            "Off in 2h 30m",
        ]
    );

    // Verify exact idle tray menu layout (Status, ---, 9 fixed times, ---, Shut down now, Restart now, ---, Open)
    let idle_rows = menu_outline("Ready", false, &sig);
    let idle_labels: Vec<&str> = idle_rows
        .iter()
        .map(|row| match row {
            TrayMenuRow::Separator => "---",
            TrayMenuRow::Item { label, .. } => label.as_str(),
        })
        .collect();
    assert_eq!(
        idle_labels,
        vec![
            "Ready",
            "---",
            "Off in 10 min",
            "Off in 15 min",
            "Off in 30 min",
            "Off in 1 hour",
            "Off in 1h 15m",
            "Off in 1h 30m",
            "Off in 2 hours",
            "Off in 2h 15m",
            "Off in 2h 30m",
            "---",
            "Shut down now",
            "Restart now",
            "---",
            "Open",
        ]
    );
    assert_eq!(
        idle_rows[0],
        TrayMenuRow::Item {
            id: TRAY_MENU_ID_STATUS.to_string(),
            label: "Ready".to_string(),
            enabled: false,
        }
    );
    assert_eq!(
        idle_rows[12],
        TrayMenuRow::Item {
            id: TRAY_MENU_ID_SHUTDOWN_NOW.to_string(),
            label: "Shut down now".to_string(),
            enabled: true,
        }
    );
    assert_eq!(
        idle_rows[13],
        TrayMenuRow::Item {
            id: TRAY_MENU_ID_RESTART_NOW.to_string(),
            label: "Restart now".to_string(),
            enabled: true,
        }
    );
    assert_eq!(
        idle_rows[15],
        TrayMenuRow::Item {
            id: TRAY_MENU_ID_OPEN.to_string(),
            label: "Open".to_string(),
            enabled: true,
        }
    );

    // 2. Main app Quick Times edits do NOT change the fixed 9 tray entries
    let (db, path) = temp_db("tray_menu_fixed");
    db.add_preset(22, Some("Quick Tea".to_string())).unwrap();
    db.record_preset_use("p60", 999).unwrap();
    assert_eq!(db.list_presets().unwrap().len(), 5);
    assert_eq!(preset_signature(PowerAction::Shutdown).len(), 9);
    assert_eq!(preset_signature(PowerAction::Shutdown)[0].1, "Off in 10 min");

    let engine = SchedulerEngine::new(db.clone(), None);
    let (idle_icon, idle_status, idle_tip) = compute_display(&engine.snapshot());
    assert_eq!(idle_icon, ICON_IDLE);
    assert_eq!(idle_status, "Ready");
    assert!(idle_tip.starts_with("scm v"), "Unexpected idle tooltip: {}", idle_tip);

    // 3. Selecting tray 1h 15m arms 75 minutes cleanly without entering warning immediately
    assert!(execute_tray_menu_id("preset::p75", &db, &engine, None));
    let snap75 = engine.snapshot();
    assert!(snap75.armed);
    assert!(!snap75.in_warning);
    assert_eq!(snap75.action, Some(PowerAction::Shutdown));
    assert_eq!(snap75.label.as_deref(), Some("1h 15m"));
    assert_eq!(snap75.source.as_deref(), Some("tray"));
    assert!(snap75.remaining_ms > 74 * 60 * 1000 && snap75.remaining_ms <= 75 * 60 * 1000);
    let (armed_icon, armed_status, armed_tip) = compute_display(&snap75);
    assert_eq!(armed_icon, ICON_ARMED);
    assert!(armed_status.starts_with("Off in 1h 15m"), "Unexpected armed status: {}", armed_status);
    assert!(armed_tip.contains("· Off in 1h 15m"), "Unexpected armed hover tooltip: {}", armed_tip);

    let armed_rows = menu_outline(&armed_status, true, &sig);
    assert_eq!(
        armed_rows[1],
        TrayMenuRow::Item {
            id: TRAY_MENU_ID_STOP.to_string(),
            label: "Stop".to_string(),
            enabled: true,
        }
    );

    // 4. Selecting tray 2h 30m replaces previous timer cleanly
    assert!(execute_tray_menu_id("preset::p150", &db, &engine, None));
    let snap150 = engine.snapshot();
    assert!(snap150.armed);
    assert!(!snap150.in_warning);
    assert_eq!(snap150.label.as_deref(), Some("2h 30m"));
    assert!(snap150.remaining_ms > 149 * 60 * 1000 && snap150.remaining_ms <= 150 * 60 * 1000);

    // 5. Clicking "Shut down now" opens safety warning popup first (armed + in_warning, cancellable)
    assert!(execute_tray_menu_id(TRAY_MENU_ID_SHUTDOWN_NOW, &db, &engine, None));
    let snap_sd_now = engine.snapshot();
    assert!(snap_sd_now.armed);
    assert!(snap_sd_now.in_warning);
    assert_eq!(snap_sd_now.action, Some(PowerAction::Shutdown));
    assert_eq!(snap_sd_now.label.as_deref(), Some("Shut down now"));
    assert_eq!(snap_sd_now.source.as_deref(), Some("tray"));
    assert!(snap_sd_now.remaining_ms <= 30_000 && snap_sd_now.remaining_ms > 20_000);
    let (warn_sd_icon, warn_sd_status, warn_sd_tip) = compute_display(&snap_sd_now);
    assert_eq!(warn_sd_icon, ICON_WARNING);
    assert!(warn_sd_status.starts_with("Off in "), "Unexpected warn shutdown status: {}", warn_sd_status);
    assert!(warn_sd_tip.contains("· Off in "), "Unexpected warn shutdown tooltip: {}", warn_sd_tip);

    assert!(execute_tray_menu_id(TRAY_MENU_ID_STOP, &db, &engine, None));
    assert!(!engine.is_armed());

    // 6. Clicking "Restart now" opens safety warning popup first for Reboot (armed + in_warning, cancellable)
    assert!(execute_tray_menu_id(TRAY_MENU_ID_RESTART_NOW, &db, &engine, None));
    let snap_rb_now = engine.snapshot();
    assert!(snap_rb_now.armed);
    assert!(snap_rb_now.in_warning);
    assert_eq!(snap_rb_now.action, Some(PowerAction::Reboot));
    assert_eq!(snap_rb_now.label.as_deref(), Some("Restart now"));
    assert_eq!(snap_rb_now.source.as_deref(), Some("tray"));
    let (warn_rb_icon, warn_rb_status, warn_rb_tip) = compute_display(&snap_rb_now);
    assert_eq!(warn_rb_icon, ICON_WARNING);
    assert!(warn_rb_status.starts_with("Reboot in "), "Unexpected warn reboot status: {}", warn_rb_status);
    assert!(warn_rb_tip.contains("· Reboot in "), "Unexpected warn reboot tooltip: {}", warn_rb_tip);

    assert!(execute_tray_menu_id(TRAY_MENU_ID_STOP, &db, &engine, None));
    assert!(!engine.is_armed());

    let hist = db.list_history().unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].action, PowerAction::Reboot);
    assert_eq!(hist[0].status, "cancelled");
    assert_eq!(hist[0].label, "Restart now");
    assert_eq!(hist[1].action, PowerAction::Shutdown);
    assert_eq!(hist[1].status, "cancelled");
    assert_eq!(hist[1].label, "Shut down now");

    let _ = std::fs::remove_file(path);
}

#[test]
fn test_multi_hop_ota_swap_preserves_applied_state_and_lkg_chain() {
    let base = std::env::temp_dir().join(format!(
        "scheduleme_multihop_ota_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let install_dir = base.join("install");
    let data_dir = base.join("data");
    std::fs::create_dir_all(&install_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let exe = install_dir.join("scheduleme.exe");
    let bin_001 = b"MZ_SCHEDULEME_BASE_0.0.1_PAYLOAD".to_vec();
    let bin_002 = b"MZ_SCHEDULEME_OTA_0.0.2_PAYLOAD".to_vec();
    let bin_003 = b"MZ_SCHEDULEME_OTA_0.0.3_PAYLOAD".to_vec();
    let bin_004 = b"MZ_SCHEDULEME_OTA_0.0.4_PAYLOAD".to_vec();

    std::fs::write(&exe, &bin_001).unwrap();
    ensure_base_app_snapshot_in(&data_dir, &exe, "0.0.1");

    for (ver, bytes) in [("0.0.2", &bin_002), ("0.0.3", &bin_003), ("0.0.4", &bin_004)] {
        let staged = base.join(format!("staged-{}.exe", ver));
        std::fs::write(&staged, bytes).unwrap();
        execute_in_process_file_swap(&staged, &exe, ver, &data_dir).unwrap();
        let expected_sha = sha256_hex(bytes);
        assert_eq!(resolve_version_in(&data_dir, "0.0.1", Some(&expected_sha)), ver);
        assert_eq!(resolve_version_in(&data_dir, "0.0.1", None), ver);
        assert_eq!(
            read_encrypted_text(&data_dir, "installed_ver.dat", None).as_deref(),
            Some(ver)
        );
    }

    assert_eq!(
        read_encrypted_text(&data_dir, "lkg_ver.dat", None).as_deref(),
        Some("0.0.3")
    );
    assert_eq!(std::fs::read(lkg_binary_path(&data_dir)).unwrap(), bin_003);

    let restored = perform_rollback_in(&data_dir, &exe, "0.0.4", "test 3-strike rollback").unwrap();
    assert_eq!(restored, "0.0.3");
    assert_eq!(std::fs::read(&exe).unwrap(), bin_003);
    let sha_003 = sha256_hex(&bin_003);
    assert_eq!(resolve_version_in(&data_dir, "0.0.1", Some(&sha_003)), "0.0.3");
    assert!(is_version_quarantined_in(&data_dir, "0.0.4"));

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_remote_command_dry_run_lifecycle_stays_online_and_handles_expiry_and_cancel() {
    use scheduleme_lib::remote_control::{
        notify_remote_timer_finished, process_incoming_command, IncomingRemoteCommand,
    };
    use scheduleme_lib::scheduler::now_epoch_ms;

    let (db, path) = temp_db("remote_lifecycle");
    let sched = SchedulerEngine::new(db.clone(), None);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let hwid = db.get_or_create_device_hwid().unwrap();
    let now = now_epoch_ms();

    // 1. Expired delayed command (>120s past delay window) must be rejected as expired
    rt.block_on(process_incoming_command(
        None,
        &db,
        &sched,
        &hwid,
        IncomingRemoteCommand {
            id: "cmd-expired-delay".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 5,
            status: "pending".to_string(),
            created_at: now.saturating_sub(600_000),
            expires_at: now.saturating_sub(1_000),
        },
    ));
    assert!(!sched.is_armed(), "Expired command must not arm scheduler");
    let hist = db.list_remote_history().unwrap();
    assert_eq!(
        hist.iter().find(|r| r.id == "cmd-expired-delay").unwrap().status,
        "expired"
    );

    // 2. Fresh immediate shutdown command arms timer, then trigger_now in dry-run completes without locking offline
    rt.block_on(process_incoming_command(
        None,
        &db,
        &sched,
        &hwid,
        IncomingRemoteCommand {
            id: "cmd-dry-now".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 0,
            status: "pending".to_string(),
            created_at: now,
            expires_at: now + 120_000,
        },
    ));
    assert!(sched.is_armed());

    let ran_real = sched.trigger_now(None, Some(PowerAction::Shutdown)).unwrap();
    assert!(!ran_real, "Debug/test mode must run in dry-run mode");
    assert!(!sched.is_armed());
    let hist_after = db.list_remote_history().unwrap();
    let rec = hist_after.iter().find(|r| r.id == "cmd-dry-now").unwrap();
    assert_eq!(rec.status, "completed");
    assert!(
        rec.message.contains("remains online"),
        "Dry-run completion must report PC remains online, got: {}",
        rec.message
    );

    // 3. Armed remote timer cancelled via remote cancel command
    rt.block_on(process_incoming_command(
        None,
        &db,
        &sched,
        &hwid,
        IncomingRemoteCommand {
            id: "cmd-delay-10".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 10,
            status: "pending".to_string(),
            created_at: now_epoch_ms(),
            expires_at: now_epoch_ms() + 720_000,
        },
    ));
    assert!(sched.is_armed());
    rt.block_on(process_incoming_command(
        None,
        &db,
        &sched,
        &hwid,
        IncomingRemoteCommand {
            id: "cmd-cancel-10".to_string(),
            action: "cancel".to_string(),
            delay_minutes: 0,
            status: "pending".to_string(),
            created_at: now_epoch_ms(),
            expires_at: now_epoch_ms() + 120_000,
        },
    ));
    assert!(!sched.is_armed());

    // 4. Overdue resume clears remote timer with missed-sleep cancellation
    rt.block_on(process_incoming_command(
        None,
        &db,
        &sched,
        &hwid,
        IncomingRemoteCommand {
            id: "cmd-missed-sleep".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 1,
            status: "pending".to_string(),
            created_at: now_epoch_ms(),
            expires_at: now_epoch_ms() + 180_000,
        },
    ));
    assert!(sched.is_armed());
    let snap = sched.snapshot();
    let far_future = snap.target_epoch_ms.unwrap() + 120_000;
    sched.reconcile_after_resume_with_now(None, far_future);
    assert!(!sched.is_armed());
    let hist_sleep = db.list_remote_history().unwrap();
    let sleep_rec = hist_sleep.iter().find(|r| r.id == "cmd-missed-sleep").unwrap();
    assert_eq!(sleep_rec.status, "cancelled");
    assert!(sleep_rec.message.contains("asleep"));

    // 5. Direct notify_remote_timer_finished with will_power_off=true still respects dry_run_mode
    notify_remote_timer_finished(None, &db, &sched, "cmd-dry-now", "completed", true, None);
    let hist_final = db.list_remote_history().unwrap();
    let final_rec = hist_final.iter().find(|r| r.id == "cmd-dry-now").unwrap();
    assert!(final_rec.message.contains("remains online"));

    let _ = std::fs::remove_file(path);
}

#[test]
fn test_sse_session_timeout_and_live_command_and_attest_over_tcp() {
    use scheduleme_lib::remote_control::{
        process_incoming_command, run_sse_session, send_attest_to_base, CircuitBreaker,
        CircuitState,
    };
    use scheduleme_lib::scheduler::now_epoch_ms;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        // 1. Hanging server on SSE connect -> connect_timeout trips CircuitBreaker
        let hang_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hang_addr = hang_listener.local_addr().unwrap();
        let hang_task = tokio::spawn(async move {
            let mut held = Vec::new();
            for _ in 0..2 {
                if let Ok((sock, _)) = hang_listener.accept().await {
                    held.push(sock);
                }
            }
            tokio::time::sleep(Duration::from_millis(600)).await;
        });

        let tmp_db_path = std::env::temp_dir().join(format!(
            "scheduleme-rc-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp_db_path);
        let db = ScheduleDb::open_at(&tmp_db_path).unwrap();
        let sched = SchedulerEngine::new(db.clone(), None);
        let hwid = db.get_or_create_device_hwid().unwrap();

        let mut breaker = CircuitBreaker::new(2, 10_000);
        let hang_base = format!("http://{}", hang_addr);
        assert!(
            !run_sse_session(
                &hang_base,
                None,
                &db,
                &sched,
                &hwid,
                Duration::from_millis(120),
                Duration::from_millis(200),
                &mut breaker,
            )
            .await
        );
        assert_eq!(breaker.consecutive_failures, 1);
        assert_eq!(breaker.state, CircuitState::Closed);

        assert!(
            !run_sse_session(
                &hang_base,
                None,
                &db,
                &sched,
                &hwid,
                Duration::from_millis(120),
                Duration::from_millis(200),
                &mut breaker,
            )
            .await
        );
        assert!(matches!(breaker.state, CircuitState::Open { .. }));
        hang_task.abort();

        // 2. Live SSE server: keepalive + command event -> arms scheduler, then read_timeout closes cleanly
        let sse_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sse_addr = sse_listener.local_addr().unwrap();
        let now = now_epoch_ms();
        let cmd_json = serde_json::json!({
            "id": "cmd-sse-live-1",
            "action": "shutdown",
            "delay_minutes": 0,
            "status": "pending",
            "created_at": now,
            "expires_at": now + 120_000
        })
        .to_string();

        let sse_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = sse_listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = sock.read(&mut req_buf).await;
                let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(headers.as_bytes()).await;
                let _ = sock.write_all(b": keepalive\n\n").await;
                let ev = format!("event: command\ndata: {}\n\n", cmd_json);
                let _ = sock.write_all(ev.as_bytes()).await;
                let _ = sock.flush().await;
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        });

        breaker.force_half_open();
        let sse_base = format!("http://{}", sse_addr);
        let ok = run_sse_session(
            &sse_base,
            None,
            &db,
            &sched,
            &hwid,
            Duration::from_secs(2),
            Duration::from_millis(200),
            &mut breaker,
        )
        .await;
        assert!(ok, "SSE session should succeed before read timeout");
        assert_eq!(breaker.state, CircuitState::Closed);
        assert!(sched.is_armed(), "SSE command should arm scheduler");
        let hist = db.list_remote_history().unwrap();
        assert_eq!(
            hist.iter().find(|r| r.id == "cmd-sse-live-1").unwrap().status,
            "armed"
        );
        sse_task.abort();

        // 3. Attest against local HTTP server: 500 -> Err(()), 200 -> Ok(Some(cmd))
        let attest_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let attest_addr = attest_listener.local_addr().unwrap();
        let attest_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = attest_listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
            if let Ok((mut sock, _)) = attest_listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let body = serde_json::json!({
                    "success": true,
                    "pending_command": {
                        "id": "cmd-attest-1",
                        "action": "cancel",
                        "delay_minutes": 0,
                        "status": "pending",
                        "created_at": now,
                        "expires_at": now + 120_000
                    }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let attest_base = format!("http://{}", attest_addr);
        assert!(send_attest_to_base(&attest_base, &db, &sched, &hwid)
            .await
            .is_err());
        let pending = send_attest_to_base(&attest_base, &db, &sched, &hwid)
            .await
            .unwrap()
            .expect("Should receive pending_command from 200 attest");
        assert_eq!(pending.id, "cmd-attest-1");
        process_incoming_command(None, &db, &sched, &hwid, pending).await;
        assert!(
            !sched.is_armed(),
            "Cancel command from attest should disarm scheduler"
        );
        attest_task.abort();

        let _ = std::fs::remove_file(tmp_db_path);
    });
}
