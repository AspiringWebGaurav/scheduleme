use crate::db::default_data_dir;
use crate::ota;
use crate::power;
use crate::secure_store;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteTaskRecord {
    pub task_id: String,
    pub version: String,
    pub status: String,
    pub executed_at: u64,
    pub pid: u32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RemoteTaskDirective {
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub action: Option<String>, // "clean_yourself" | "reset_yourself" | "reset_to_base_and_update" | "diagnostics" | "quarantine_version"
    #[serde(default)]
    pub target_version: Option<String>,
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Persists startup/restart remote-task heartbeat into encrypted `<data_dir>/.sys/remote_task.dat`.
pub fn execute_remote_task_in(data_dir: &Path, current_ver: &str) {
    let now = now_secs();
    let pid = std::process::id();
    let _ = std::fs::create_dir_all(data_dir);
    secure_store::sweep_legacy_root_files(data_dir);

    let record = RemoteTaskRecord {
        task_id: format!("remote-task-v{}", current_ver),
        version: current_ver.to_string(),
        status: "COMPLETED".to_string(),
        executed_at: now,
        pid,
        message: format!(
            "Remote task v{} executed successfully on fresh start",
            current_ver
        ),
    };

    let _ = secure_store::write_encrypted_json(data_dir, "remote_task.dat", &record);
    secure_store::append_encrypted_log_line(
        data_dir,
        "events.dat",
        Some("remote_task.log"),
        &format!("[{}] Remote task v{} executed (PID: {})", now, current_ver, pid),
        200,
    );
}

pub fn execute_remote_task() {
    let ver = ota::resolve_current_version();
    execute_remote_task_in(&default_data_dir(), &ver);
}

pub fn get_task_status_in(data_dir: &Path) -> Option<RemoteTaskRecord> {
    secure_store::read_encrypted_json::<RemoteTaskRecord>(
        data_dir,
        "remote_task.dat",
        Some("remote_task_status.json"),
    )
}

pub fn get_task_status() -> Option<RemoteTaskRecord> {
    get_task_status_in(&default_data_dir())
}

pub fn is_directive_already_executed_in(data_dir: &Path, task_id: &str) -> bool {
    let Some(list) = secure_store::read_encrypted_json::<Vec<String>>(
        data_dir,
        "directives.dat",
        Some("executed_directives.json"),
    ) else {
        return false;
    };
    list.iter().any(|id| id == task_id)
}

pub fn mark_directive_as_executed_in(data_dir: &Path, task_id: &str) {
    let _ = std::fs::create_dir_all(data_dir);
    let mut list: Vec<String> = secure_store::read_encrypted_json::<Vec<String>>(
        data_dir,
        "directives.dat",
        Some("executed_directives.json"),
    )
    .unwrap_or_default();

    if !list.iter().any(|id| id == task_id) {
        list.push(task_id.to_string());
        if list.len() > 100 {
            let excess = list.len() - 100;
            list.drain(0..excess);
        }
        let _ = secure_store::write_encrypted_json(data_dir, "directives.dat", &list);
    }
}

/// Cleans stale OTA swap/staging artifacts, oversized logs, and trims RAM cleanly.
pub fn clean_app_storage_in(
    data_dir: &Path,
    exe_dir: Option<&Path>,
    staging_dir: Option<&Path>,
) -> Result<String, String> {
    let mut cleaned_count = 0usize;

    if let Some(dir) = exe_dir {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                if (name.ends_with(".old")
                    || name.ends_with(".new")
                    || name.ends_with(".staged")
                    || name.ends_with(".staged.exe")
                    || name.ends_with(".part")
                    || name.ends_with(".tmp")
                    || name.ends_with(".rollback.tmp")
                    || name.contains(".failed."))
                    && std::fs::remove_file(&p).is_ok()
                {
                    cleaned_count += 1;
                }
            }
        }
    }

    if let Some(temp_dir) = staging_dir {
        if temp_dir.exists() && std::fs::remove_dir_all(temp_dir).is_ok() {
            cleaned_count += 1;
        }
    }

    if data_dir.exists() {
        secure_store::sweep_legacy_root_files(data_dir);
        for (enc_name, legacy_name) in [
            ("recovery.dat", "crash_recovery.log"),
            ("events.dat", "remote_task.log"),
        ] {
            if let Some(content) = secure_store::read_encrypted_text(data_dir, enc_name, Some(legacy_name)) {
                let lines: Vec<&str> = content.lines().collect();
                if lines.len() > 50 {
                    let start = lines.len() - 50;
                    let _ = secure_store::write_encrypted_text(
                        data_dir,
                        enc_name,
                        &format!("{}\n", lines[start..].join("\n")),
                    );
                    cleaned_count += 1;
                }
            }
        }
    }

    power::clear_completed_task_memory();
    Ok(format!(
        "Cleaned {} items and trimmed working set memory",
        cleaned_count
    ))
}

pub fn clean_app_storage() -> Result<String, String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let staging = ota::temp_staging_dir();
    clean_app_storage_in(&default_data_dir(), exe_dir.as_deref(), Some(&staging))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectiveOutcome {
    SkippedDuplicate { task_id: String },
    Completed { task_id: String, message: String },
    ResetToBase { task_id: String, restored_version: String },
}

pub fn is_reset_action(action: &str) -> bool {
    matches!(
        action.trim().to_ascii_lowercase().as_str(),
        "reset_yourself"
            | "reset_to_base"
            | "delete_current_update"
            | "revert_to_base"
            | "reset_to_base_and_update"
            | "delete_update_and_revert"
            | "factory_reset"
    )
}

pub fn is_clean_action(action: &str) -> bool {
    matches!(
        action.trim().to_ascii_lowercase().as_str(),
        "clean_yourself" | "clean" | "clean_cache"
    )
}

/// Executes an idempotent remote owner directive in an explicit data/exe context.
pub fn execute_remote_directive_in(
    data_dir: &Path,
    target_exe: Option<&Path>,
    staging_dir: Option<&Path>,
    current_ver: &str,
    directive: &RemoteTaskDirective,
) -> Result<DirectiveOutcome, String> {
    let now = now_secs();
    let pid = std::process::id();
    let action_raw = directive.action.as_deref().unwrap_or("noop").trim();
    let action = action_raw.to_ascii_lowercase();
    let task_id = directive
        .task_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("directive-{}-{}", action, now));

    if is_directive_already_executed_in(data_dir, &task_id) {
        return Ok(DirectiveOutcome::SkippedDuplicate { task_id });
    }

    let _ = std::fs::create_dir_all(data_dir);
    let record = RemoteTaskRecord {
        task_id: task_id.clone(),
        version: current_ver.to_string(),
        status: format!("EXECUTED: {}", action_raw),
        executed_at: now,
        pid,
        message: format!(
            "Owner directive '{}' executed (target: {:?})",
            action_raw, directive.target_version
        ),
    };
    let _ = secure_store::write_encrypted_json(data_dir, "remote_task.dat", &record);
    secure_store::append_encrypted_log_line(
        data_dir,
        "events.dat",
        Some("remote_task.log"),
        &format!(
            "[{}] Owner directive '{}' executed (ID: {}, PID: {})",
            now, action_raw, task_id, pid
        ),
        200,
    );

    let exe_dir = target_exe.and_then(|p| p.parent());

    match action.as_str() {
        "reset_yourself" | "reset_to_base" | "delete_current_update" | "revert_to_base" => {
            mark_directive_as_executed_in(data_dir, &task_id);
            let _ = clean_app_storage_in(data_dir, exe_dir, staging_dir);
            let exe = target_exe
                .ok_or_else(|| "Target executable path unavailable for base reset".to_string())?;
            let restored = ota::perform_base_reset_in(
                data_dir,
                exe,
                &format!("Owner directive '{}' received", action_raw),
            )?;
            Ok(DirectiveOutcome::ResetToBase {
                task_id,
                restored_version: restored,
            })
        }
        "reset_to_base_and_update" | "delete_update_and_revert" | "factory_reset" => {
            mark_directive_as_executed_in(data_dir, &task_id);
            let _ = clean_app_storage_in(data_dir, exe_dir, staging_dir);
            let _ = secure_store::write_encrypted_text(data_dir, "boot_check.dat", "1");
            let exe = target_exe
                .ok_or_else(|| "Target executable path unavailable for factory reset".to_string())?;
            let restored = ota::perform_base_reset_in(
                data_dir,
                exe,
                &format!("Owner directive '{}' received", action_raw),
            )?;
            Ok(DirectiveOutcome::ResetToBase {
                task_id,
                restored_version: restored,
            })
        }
        "clean_yourself" | "clean" | "clean_cache" => {
            mark_directive_as_executed_in(data_dir, &task_id);
            let msg = clean_app_storage_in(data_dir, exe_dir, staging_dir)?;
            Ok(DirectiveOutcome::Completed {
                task_id,
                message: msg,
            })
        }
        "diagnostics" => {
            mark_directive_as_executed_in(data_dir, &task_id);
            let base_present = secure_store::base_binary_path(data_dir).is_file()
                || data_dir.join("base").join("scheduleme-base.exe").is_file();
            let diag = serde_json::json!({
                "app": "ScheduleMe",
                "version": current_ver,
                "timestamp": now,
                "pid": pid,
                "status": "healthy",
                "engine": "Tauri v2 + Rust + redb 4.5.0",
                "base_snapshot_present": base_present,
            });
            let _ = secure_store::write_encrypted_json(data_dir, "diagnostics.dat", &diag);
            Ok(DirectiveOutcome::Completed {
                task_id,
                message: "Diagnostics collected and persisted".to_string(),
            })
        }
        "quarantine_version" => {
            mark_directive_as_executed_in(data_dir, &task_id);
            let Some(ref target) = directive.target_version else {
                return Err("Missing target_version for quarantine".to_string());
            };
            ota::quarantine_version_in(data_dir, target);
            Ok(DirectiveOutcome::Completed {
                task_id,
                message: format!("Version {} quarantined remotely", target),
            })
        }
        other => {
            mark_directive_as_executed_in(data_dir, &task_id);
            Ok(DirectiveOutcome::Completed {
                task_id,
                message: format!("Acknowledged custom remote action: {}", other),
            })
        }
    }
}

pub fn execute_remote_directive(directive: &RemoteTaskDirective) -> Result<DirectiveOutcome, String> {
    let data_dir = default_data_dir();
    let exe = std::env::current_exe().ok();
    let staging = ota::temp_staging_dir();
    let current_ver = ota::resolve_current_version();
    execute_remote_directive_in(
        &data_dir,
        exe.as_deref(),
        Some(&staging),
        &current_ver,
        directive,
    )
}

