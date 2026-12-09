use crate::db::{format_minutes_label, PowerAction, RemoteCommandRecord, ScheduleDb};
use crate::ota;
use crate::power;
use crate::scheduler::{now_epoch_ms, SchedulerEngine};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;

const DEFAULT_GPOPS_API_BASE: &str = "https://gpops.eu.cc";
const IMMEDIATE_COMMAND_TTL_MS: u64 = 120_000;

fn gpops_api_base() -> String {
    std::env::var("SCHEDULEME_GPOPS_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GPOPS_API_BASE.to_string())
}

static REMOTE_NET_WAKE: OnceLock<Notify> = OnceLock::new();
static REMOTE_ATTEST_WAKE: OnceLock<Notify> = OnceLock::new();
static REMOTE_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn net_wake() -> &'static Notify {
    REMOTE_NET_WAKE.get_or_init(Notify::new)
}

fn attest_wake() -> &'static Notify {
    REMOTE_ATTEST_WAKE.get_or_init(Notify::new)
}

fn http_client() -> &'static reqwest::Client {
    REMOTE_HTTP_CLIENT.get_or_init(|| {
        let ua = format!(
            "ScheduleMe/{} (Windows; +https://gauravpatil.site)",
            ota::resolve_current_version()
        );
        reqwest::Client::builder()
            .user_agent(ua)
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct IncomingRemoteCommand {
    pub id: String,
    pub action: String,
    #[serde(default)]
    pub delay_minutes: u32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub expires_at: u64,
}

#[derive(Debug, Serialize)]
struct AttestPayload {
    hwid: String,
    computer_name: String,
    version: String,
    os: String,
    active_timer: Option<ActiveTimerSummary>,
}

#[derive(Debug, Serialize)]
struct ActiveTimerSummary {
    armed: bool,
    action: String,
    target_epoch_ms: Option<u64>,
    label: Option<String>,
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AttestResponse {
    #[serde(default)]
    pending_command: Option<IncomingRemoteCommand>,
}

#[derive(Debug, Serialize)]
struct AckPayload {
    hwid: String,
    command_id: String,
    status: String,
    message: String,
    power_state: Option<String>,
    dry_run: bool,
    active_timer: Option<ActiveTimerSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open { opened_at_ms: u64 },
    HalfOpen,
}

#[derive(Debug, Clone)]
pub struct CircuitBreaker {
    pub state: CircuitState,
    pub consecutive_failures: u32,
    pub failure_threshold: u32,
    pub open_cooldown_ms: u64,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, open_cooldown_ms: u64) -> Self {
        Self {
            state: CircuitState::Closed,
            consecutive_failures: 0,
            failure_threshold: failure_threshold.max(1),
            open_cooldown_ms: open_cooldown_ms.max(1000),
        }
    }

    pub fn can_attempt(&mut self, now_ms: u64) -> bool {
        match self.state {
            CircuitState::Closed | CircuitState::HalfOpen => true,
            CircuitState::Open { opened_at_ms } => {
                if now_ms.saturating_sub(opened_at_ms) >= self.open_cooldown_ms {
                    self.state = CircuitState::HalfOpen;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn remaining_cooldown_ms(&self, now_ms: u64) -> u64 {
        match self.state {
            CircuitState::Open { opened_at_ms } => {
                let elapsed = now_ms.saturating_sub(opened_at_ms);
                self.open_cooldown_ms.saturating_sub(elapsed)
            }
            _ => 0,
        }
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.state = CircuitState::Closed;
    }

    pub fn record_failure(&mut self, now_ms: u64) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.state == CircuitState::HalfOpen || self.consecutive_failures >= self.failure_threshold {
            self.state = CircuitState::Open {
                opened_at_ms: now_ms,
            };
        }
    }

    pub fn force_half_open(&mut self) {
        if matches!(self.state, CircuitState::Open { .. }) {
            self.state = CircuitState::HalfOpen;
        }
    }
}

pub fn notify_network_online() {
    net_wake().notify_one();
    attest_wake().notify_one();
}

pub fn notify_lifecycle_event() {
    attest_wake().notify_one();
}

pub fn notify_remote_timer_finished(
    app: Option<&AppHandle>,
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
    command_id: &str,
    outcome_status: &str,
    will_power_off: bool,
    custom_message: Option<&str>,
) {
    let is_dry_run = power::is_dry_run_mode();
    let effective_power_off = will_power_off && !is_dry_run;
    let status = if outcome_status == "completed" {
        "completed"
    } else {
        "cancelled"
    };
    let msg = if let Some(m) = custom_message {
        m.to_string()
    } else if status == "completed" {
        if effective_power_off {
            "Shutdown executed — PC powering off".to_string()
        } else if is_dry_run {
            "Dry-run completed — PC remains online (dev mode)".to_string()
        } else {
            "Timer completed — PC remains online".to_string()
        }
    } else {
        "Remote timer cancelled".to_string()
    };
    let power_state = if status == "completed" && effective_power_off {
        Some("offline".to_string())
    } else {
        Some("online".to_string())
    };

    if let Ok(list) = db.list_remote_history() {
        if let Some(mut rec) = list.into_iter().find(|r| r.id == command_id) {
            rec.status = status.to_string();
            rec.executed_epoch_ms = Some(now_epoch_ms());
            rec.message = msg.clone();
            let _ = db.upsert_remote_history(&rec);
            if let Some(a) = app {
                let _ = a.emit("remote-history-updated", true);
            }
        }
    }

    if !cfg!(test) && std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_none() {
        if let Ok(hwid) = db.get_or_create_device_hwid() {
            let sched_clone = scheduler.clone();
            let cmd_id = command_id.to_string();
            let status_owned = status.to_string();
            let msg_owned = msg;
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            tauri::async_runtime::spawn(async move {
                send_ack(
                    &sched_clone,
                    &hwid,
                    &cmd_id,
                    &status_owned,
                    &msg_owned,
                    power_state,
                    is_dry_run,
                )
                .await;
                let _ = tx.send(());
            });
            if effective_power_off {
                let _ = rx.recv_timeout(Duration::from_millis(2000));
            }
        }
    }
}

pub fn is_command_expired(cmd: &IncomingRemoteCommand, now_ms: u64) -> bool {
    if cmd.expires_at > 0 {
        return now_ms > cmd.expires_at;
    }
    if cmd.created_at == 0 {
        return false;
    }
    let ttl_ms = if cmd.action == "cancel" || cmd.delay_minutes == 0 {
        IMMEDIATE_COMMAND_TTL_MS
    } else {
        (cmd.delay_minutes as u64)
            .saturating_mul(60_000)
            .saturating_add(IMMEDIATE_COMMAND_TTL_MS)
    };
    now_ms.saturating_sub(cmd.created_at) > ttl_ms
}

pub fn is_immediate_command_expired(cmd: &IncomingRemoteCommand, now_ms: u64) -> bool {
    cmd.delay_minutes == 0 && cmd.action != "cancel" && is_command_expired(cmd, now_ms)
}

fn build_active_timer_summary(scheduler: &SchedulerEngine) -> Option<ActiveTimerSummary> {
    let snap = scheduler.snapshot();
    if !snap.armed {
        return None;
    }
    Some(ActiveTimerSummary {
        armed: true,
        action: snap
            .action
            .map(|a| a.as_str().to_string())
            .unwrap_or_else(|| "shutdown".to_string()),
        target_epoch_ms: snap.target_epoch_ms,
        label: snap.label,
        source: snap.source,
    })
}

async fn send_attest(
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
    hwid: &str,
) -> Result<Option<IncomingRemoteCommand>, ()> {
    send_attest_to_base(&gpops_api_base(), db, scheduler, hwid).await
}

pub async fn send_attest_to_base(
    api_base: &str,
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
    hwid: &str,
) -> Result<Option<IncomingRemoteCommand>, ()> {
    let computer_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    let payload = AttestPayload {
        hwid: hwid.to_string(),
        computer_name,
        version: ota::resolve_current_version(),
        os: "Windows 11 x64".to_string(),
        active_timer: build_active_timer_summary(scheduler),
    };

    let body_bytes = serde_json::to_vec(&payload).map_err(|_| ())?;
    let url = format!("{}/api/scheduleme/attest", api_base);
    let resp = http_client()
        .post(url)
        .timeout(Duration::from_secs(10))
        .header("Content-Type", "application/json")
        .body(body_bytes)
        .send()
        .await
        .map_err(|_| ())?;
    if !resp.status().is_success() {
        return Err(());
    }
    let bytes = resp.bytes().await.map_err(|_| ())?;
    let parsed: AttestResponse = serde_json::from_slice(&bytes).map_err(|_| ())?;
    let _ = db;
    Ok(parsed.pending_command)
}

async fn send_ack(
    scheduler: &SchedulerEngine,
    hwid: &str,
    command_id: &str,
    status: &str,
    message: &str,
    power_state: Option<String>,
    dry_run: bool,
) {
    if cfg!(test) || std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some() {
        return;
    }
    let payload = AckPayload {
        hwid: hwid.to_string(),
        command_id: command_id.to_string(),
        status: status.to_string(),
        message: message.to_string(),
        power_state,
        dry_run,
        active_timer: build_active_timer_summary(scheduler),
    };
    let Ok(body_bytes) = serde_json::to_vec(&payload) else {
        return;
    };
    let url = format!("{}/api/scheduleme/ack", gpops_api_base());
    let _ = http_client()
        .post(url)
        .timeout(Duration::from_secs(5))
        .header("Content-Type", "application/json")
        .body(body_bytes)
        .send()
        .await;
}

pub async fn process_incoming_command(
    app: Option<&AppHandle>,
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
    hwid: &str,
    cmd: IncomingRemoteCommand,
) {
    if cmd.id.is_empty() || (!cmd.status.is_empty() && cmd.status != "pending") {
        return;
    }
    if db.has_remote_command(&cmd.id) {
        return;
    }

    let now_ms = now_epoch_ms();
    let action_norm = cmd.action.trim().to_ascii_lowercase();

    if is_command_expired(&cmd, now_ms) {
        let msg = "Expired before laptop came online".to_string();
        let _ = db.upsert_remote_history(&RemoteCommandRecord {
            id: cmd.id.clone(),
            action: action_norm,
            delay_minutes: cmd.delay_minutes,
            status: "expired".to_string(),
            received_epoch_ms: now_ms,
            executed_epoch_ms: None,
            message: msg.clone(),
        });
        if let Some(a) = app {
            let _ = a.emit("remote-history-updated", true);
        }
        send_ack(
            scheduler,
            hwid,
            &cmd.id,
            "expired",
            &msg,
            None,
            power::is_dry_run_mode(),
        )
        .await;
        return;
    }

    let (status, message) = match action_norm.as_str() {
        "cancel" => match scheduler.cancel(app) {
            Ok(_) => ("completed".to_string(), "Active timer cancelled from GPOPS".to_string()),
            Err(e) => ("cancelled".to_string(), format!("Cancel failed: {}", e)),
        },
        "shutdown" | "reboot" => {
            let power_action = if action_norm == "reboot" {
                PowerAction::Reboot
            } else {
                PowerAction::Shutdown
            };
            let source = format!("remote_gpops:{}", cmd.id);
            if cmd.delay_minutes == 0 {
                let warn_secs = (db.get_settings().unwrap_or_default().warning_seconds as u64).max(5);
                let label = if power_action.is_reboot() {
                    "Remote Restart · Now".to_string()
                } else {
                    "Remote Shutdown · Now".to_string()
                };
                match scheduler.arm_seconds(app, warn_secs, label, source, power_action) {
                    Ok(_) => (
                        "armed".to_string(),
                        format!(
                            "{} armed ({}s warning countdown) from GPOPS",
                            if power_action.is_reboot() { "Reboot" } else { "Shutdown" },
                            warn_secs
                        ),
                    ),
                    Err(e) => ("cancelled".to_string(), format!("Arm failed: {}", e)),
                }
            } else {
                let secs = (cmd.delay_minutes as u64).saturating_mul(60);
                let label = format!("Remote {}", format_minutes_label(cmd.delay_minutes));
                match scheduler.arm_seconds(app, secs, label, source, power_action) {
                    Ok(_) => (
                        "armed".to_string(),
                        format!(
                            "{} armed for {} min from GPOPS",
                            if power_action.is_reboot() { "Reboot" } else { "Shutdown" },
                            cmd.delay_minutes
                        ),
                    ),
                    Err(e) => ("cancelled".to_string(), format!("Arm failed: {}", e)),
                }
            }
        }
        other => (
            "cancelled".to_string(),
            format!("Unsupported remote action: {}", other),
        ),
    };

    let _ = db.upsert_remote_history(&RemoteCommandRecord {
        id: cmd.id.clone(),
        action: action_norm,
        delay_minutes: cmd.delay_minutes,
        status: status.clone(),
        received_epoch_ms: now_ms,
        executed_epoch_ms: Some(now_ms),
        message: message.clone(),
    });
    if let Some(a) = app {
        let _ = a.emit("remote-history-updated", true);
    }
    send_ack(
        scheduler,
        hwid,
        &cmd.id,
        &status,
        &message,
        None,
        power::is_dry_run_mode(),
    )
    .await;
}

fn extract_command_from_sse_json(raw_json: &str) -> Option<IncomingRemoteCommand> {
    let v: serde_json::Value = serde_json::from_str(raw_json).ok()?;
    let data = v.get("data").unwrap_or(&v);
    if data.is_null() {
        return None;
    }
    serde_json::from_value::<IncomingRemoteCommand>(data.clone()).ok()
}

#[cfg(all(debug_assertions, target_os = "windows"))]
fn spawn_dev_parent_watchdog(app: AppHandle) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
    };

    let Ok(pid_str) = std::env::var("SCHEDULEME_DEV_PARENT_PID") else {
        return;
    };
    let Ok(parent_pid) = pid_str.trim().parse::<u32>() else {
        return;
    };
    let restore_exe = std::env::var("SCHEDULEME_RESTORE_EXE_PATH").ok();

    let _ = std::thread::Builder::new()
        .name("scheduleme-dev-watchdog".to_string())
        .spawn(move || unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid);
            if handle.is_null() {
                return;
            }
            let wait_res = WaitForSingleObject(handle, INFINITE);
            let _ = CloseHandle(handle);
            if wait_res == WAIT_OBJECT_0 {
                if let Some(exe) = restore_exe.filter(|s| !s.trim().is_empty()) {
                    let exe_path = std::path::Path::new(&exe);
                    if exe_path.exists() {
                        const CREATE_NO_WINDOW: u32 = 0x08000000;
                        const DETACHED_PROCESS: u32 = 0x00000008;
                        let mut cmd = std::process::Command::new(exe_path);
                        cmd.arg("--autostart")
                            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
                        if let Some(dir) = exe_path.parent() {
                            cmd.current_dir(dir);
                        }
                        let _ = cmd.spawn();
                    }
                }
                app.exit(0);
            }
        });
}

#[allow(clippy::too_many_arguments)]
pub async fn run_sse_session(
    api_base: &str,
    app: Option<&AppHandle>,
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
    hwid: &str,
    connect_timeout: Duration,
    read_timeout: Duration,
    breaker: &mut CircuitBreaker,
) -> bool {
    let stream_url = format!("{}/api/scheduleme/stream?hwid={}", api_base, hwid);
    let req = tokio::time::timeout(
        connect_timeout,
        http_client()
            .get(&stream_url)
            .header("Accept", "text/event-stream")
            .send(),
    )
    .await;

    let mut stream_ok = false;
    if let Ok(Ok(mut resp)) = req {
        if resp.status().is_success() {
            stream_ok = true;
            breaker.record_success();
            // Re-attest immediately on SSE connect/reconnect so server state heals to online
            attest_wake().notify_one();

            let mut buf = String::new();
            let mut current_event = String::new();

            loop {
                let chunk_res = tokio::time::timeout(read_timeout, resp.chunk()).await;
                let Ok(Ok(Some(chunk))) = chunk_res else {
                    break;
                };
                buf.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(pos) = buf.find('\n') {
                    let line = buf[..pos].trim_end_matches('\r').to_string();
                    buf.drain(..=pos);

                    if line.is_empty() {
                        current_event.clear();
                        continue;
                    }
                    if line.starts_with(':') {
                        // SSE keepalive comment
                        continue;
                    }
                    if let Some(ev) = line.strip_prefix("event:") {
                        current_event = ev.trim().to_string();
                    } else if let Some(data) = line.strip_prefix("data:") {
                        if current_event == "command"
                            || current_event == "put"
                            || current_event == "patch"
                        {
                            if let Some(cmd) = extract_command_from_sse_json(data.trim()) {
                                process_incoming_command(app, db, scheduler, hwid, cmd).await;
                            }
                        }
                    }
                }
            }
        }
    }

    if !stream_ok {
        breaker.record_failure(now_epoch_ms());
    }
    stream_ok
}

pub fn start_remote_listener(app: AppHandle, db: ScheduleDb, scheduler: SchedulerEngine) {
    #[cfg(all(debug_assertions, target_os = "windows"))]
    spawn_dev_parent_watchdog(app.clone());

    if std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some() {
        return;
    }

    let Ok(hwid) = db.get_or_create_device_hwid() else {
        return;
    };

    // Event-driven attest loop (boot, network online, UI open, timer state change — zero polling)
    let attest_db = db.clone();
    let attest_sched = scheduler.clone();
    let attest_app = app.clone();
    let attest_hwid = hwid.clone();
    tauri::async_runtime::spawn(async move {
        let mut trigger_now = true;
        let mut retry_attempt = 0u32;
        loop {
            if !trigger_now {
                attest_wake().notified().await;
            }
            trigger_now = false;

            match send_attest(&attest_db, &attest_sched, &attest_hwid).await {
                Ok(pending) => {
                    retry_attempt = 0;
                    if let Some(cmd) = pending {
                        process_incoming_command(
                            Some(&attest_app),
                            &attest_db,
                            &attest_sched,
                            &attest_hwid,
                            cmd,
                        )
                        .await;
                    }
                }
                Err(()) => {
                    if retry_attempt < 3 {
                        let delay_secs = 2u64 << retry_attempt;
                        retry_attempt += 1;
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {
                                trigger_now = true;
                            }
                            _ = attest_wake().notified() => {
                                trigger_now = true;
                            }
                        }
                    } else {
                        retry_attempt = 0;
                    }
                }
            }
        }
    });

    // GPOPS Admin-backed SSE stream (instant <1s push delivery, zero polling, circuit-breaker + heartbeat timeout)
    tauri::async_runtime::spawn(async move {
        let mut backoff_secs = 2u64;
        let mut breaker = CircuitBreaker::new(5, 45_000);

        loop {
            let now_ms = now_epoch_ms();
            if !breaker.can_attempt(now_ms) {
                let wait_ms = breaker.remaining_cooldown_ms(now_ms).max(1000);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                    _ = net_wake().notified() => {
                        breaker.force_half_open();
                        backoff_secs = 2;
                    }
                }
                continue;
            }

            let stream_ok = run_sse_session(
                &gpops_api_base(),
                Some(&app),
                &db,
                &scheduler,
                &hwid,
                Duration::from_secs(15),
                Duration::from_secs(45),
                &mut breaker,
            )
            .await;

            if stream_ok {
                backoff_secs = 2;
            }

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                _ = net_wake().notified() => {
                    breaker.force_half_open();
                    backoff_secs = 2;
                }
            }
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_stale_immediate_and_delayed_commands() {
        let now = 1_700_000_500_000;
        let stale = IncomingRemoteCommand {
            id: "cmd-1".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 0,
            status: "pending".to_string(),
            created_at: now - 125_000,
            expires_at: 0,
        };
        assert!(is_immediate_command_expired(&stale, now));
        assert!(is_command_expired(&stale, now));

        let fresh = IncomingRemoteCommand {
            id: "cmd-2".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 0,
            status: "pending".to_string(),
            created_at: now - 30_000,
            expires_at: 0,
        };
        assert!(!is_immediate_command_expired(&fresh, now));
        assert!(!is_command_expired(&fresh, now));

        let delayed_fresh = IncomingRemoteCommand {
            id: "cmd-3".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 5,
            status: "pending".to_string(),
            created_at: now - 300_000,
            expires_at: now + 120_000,
        };
        assert!(!is_immediate_command_expired(&delayed_fresh, now));
        assert!(!is_command_expired(&delayed_fresh, now));

        let delayed_expired = IncomingRemoteCommand {
            id: "cmd-4".to_string(),
            action: "shutdown".to_string(),
            delay_minutes: 5,
            status: "pending".to_string(),
            created_at: now - 500_000,
            expires_at: now - 1_000,
        };
        assert!(is_command_expired(&delayed_expired, now));
    }

    #[test]
    fn circuit_breaker_opens_after_threshold_and_recovers_after_cooldown() {
        let mut cb = CircuitBreaker::new(3, 10_000);
        assert_eq!(cb.state, CircuitState::Closed);
        assert!(cb.can_attempt(1_000));

        cb.record_failure(1_000);
        cb.record_failure(2_000);
        assert_eq!(cb.state, CircuitState::Closed);

        cb.record_failure(3_000);
        assert_eq!(cb.state, CircuitState::Open { opened_at_ms: 3_000 });
        assert!(!cb.can_attempt(5_000));
        assert_eq!(cb.remaining_cooldown_ms(5_000), 8_000);

        // Cooldown elapsed -> HalfOpen
        assert!(cb.can_attempt(13_000));
        assert_eq!(cb.state, CircuitState::HalfOpen);

        // Failure in HalfOpen -> immediately re-opens
        cb.record_failure(13_500);
        assert_eq!(cb.state, CircuitState::Open { opened_at_ms: 13_500 });

        // Network wake forces HalfOpen -> success closes circuit
        cb.force_half_open();
        assert_eq!(cb.state, CircuitState::HalfOpen);
        cb.record_success();
        assert_eq!(cb.state, CircuitState::Closed);
        assert_eq!(cb.consecutive_failures, 0);
    }
}
