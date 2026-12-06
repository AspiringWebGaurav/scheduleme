use crate::db::default_data_dir;
use crate::guardian;
use crate::os_events;
use crate::os_runtime;
use crate::windows_ui;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter, Manager};

pub const SCHEDULEME_PUBLIC_KEY: &str =
    "RWR4PLhJiBTrnw3HkUj3ECD0Q9rhd/zMqBfMqtJ2q4FvbYRwEFckk7aD";
pub const GPHOST_API_BASE: &str = "https://gphost.eu.cc";
pub const GPHOST_APP_SLUG: &str = "scheduleme";
const OTA_SEED_MATERIAL: &str = "scheduleme-internal-ota-key-com.scheduleme.app.ota.payload.v1";

const MAX_OTA_BYTES: usize = 256 * 1024 * 1024;
const OPEN_COALESCE_MS: u64 = 1_500;
const NET_SETTLE_DELAY_MS: u64 = 800;
const USER_ACTIVITY_HOLD_MS: u64 = 4_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformInfo {
    pub signature: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReleaseManifest {
    pub version: String,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub url: Option<String>,
    pub size: Option<u64>,
    pub signature: Option<String>,
    pub platforms: Option<std::collections::HashMap<String, PlatformInfo>>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub force: Option<bool>,
    #[serde(default)]
    pub remote_task: Option<crate::remote_task::RemoteTaskDirective>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpdateProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percentage: f64,
    pub speed: String,
    pub stage: String, // "downloading" | "verifying" | "staging" | "installing" | "restarting"
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct UpdateStatus {
    pub state: String, // "idle" | "checking" | "up_to_date" | "downloading" | "verifying" | "installing" | "waiting_timer" | "error"
    pub current_version: String,
    pub latest_version: Option<String>,
    pub progress_pct: Option<f64>,
    pub speed: Option<String>,
    pub notes: Option<String>,
    pub message: Option<String>,
    pub checked_epoch_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct UpdateLifecycleState {
    pub state: String, // "IDLE" | "CHECKING" | "DOWNLOADING" | "VERIFYING" | "STAGING" | "DEFERRED_TIMER" | "INSTALLING" | "RESTARTING" | "CONSUMED" | "ROLLED_BACK" | "FAILED"
    pub target_version: String,
    pub previous_version: String,
    #[serde(default)]
    pub attempt_count: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootHealthState {
    pub boot_attempts: u32,
    pub last_boot_epoch_ms: u64,
    pub is_healthy: bool,
    pub active_version: String,
    #[serde(default)]
    pub rollback_count: u32,
    #[serde(default)]
    pub last_rollback_from: Option<String>,
}

impl Default for BootHealthState {
    fn default() -> Self {
        Self {
            boot_attempts: 0,
            last_boot_epoch_ms: 0,
            is_healthy: true,
            active_version: "0.0.1".to_string(),
            rollback_count: 0,
            last_rollback_from: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuarantineStore {
    pub quarantined_versions: Vec<String>,
    #[serde(default)]
    pub failure_counts: std::collections::HashMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct AppliedVersionState {
    pub version: String,
    pub exe_sha256: String,
    pub applied_epoch_ms: u64,
}

type StagedPending = Option<(PathBuf, String, Option<String>)>;

static OTA_STATUS: OnceLock<Mutex<UpdateStatus>> = OnceLock::new();
static OTA_API_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static OTA_DL_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static OTA_CHECK_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static OTA_WAKE_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();
static CURRENT_EXE_SHA256: OnceLock<std::sync::RwLock<Option<String>>> = OnceLock::new();
static RESOLVED_CURRENT_VERSION: OnceLock<std::sync::RwLock<Option<String>>> = OnceLock::new();
static LAST_OPEN_EVENT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_USER_ACTIVITY_MS: AtomicU64 = AtomicU64::new(0);
static CHECK_PENDING: AtomicBool = AtomicBool::new(false);
static PENDING_ONLINE_RETRY: AtomicBool = AtomicBool::new(false);
static NET_PENDING: AtomicBool = AtomicBool::new(false);
static NET_SETTLE_DUE_MS: AtomicU64 = AtomicU64::new(0);
static MAIN_UI_ACTIVE: AtomicBool = AtomicBool::new(false);
static PENDING_STAGE_VER: OnceLock<Mutex<StagedPending>> = OnceLock::new();
static LAST_MANIFEST_CACHE: OnceLock<Mutex<Option<ManifestHttpCache>>> = OnceLock::new();

#[derive(Debug, Clone)]
struct ManifestHttpCache {
    url: String,
    etag: Option<String>,
    last_modified: Option<String>,
    body: String,
}

fn status_lock() -> &'static Mutex<UpdateStatus> {
    OTA_STATUS.get_or_init(|| {
        Mutex::new(UpdateStatus {
            state: "idle".to_string(),
            current_version: resolve_current_version(),
            ..Default::default()
        })
    })
}

fn check_mutex() -> &'static tokio::sync::Mutex<()> {
    OTA_CHECK_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn wake_notify() -> &'static tokio::sync::Notify {
    OTA_WAKE_NOTIFY.get_or_init(tokio::sync::Notify::new)
}

fn pending_stage_slot() -> &'static Mutex<StagedPending> {
    PENDING_STAGE_VER.get_or_init(|| Mutex::new(None))
}

fn exe_sha_cache_slot() -> &'static std::sync::RwLock<Option<String>> {
    CURRENT_EXE_SHA256.get_or_init(|| std::sync::RwLock::new(None))
}

fn version_cache_slot() -> &'static std::sync::RwLock<Option<String>> {
    RESOLVED_CURRENT_VERSION.get_or_init(|| std::sync::RwLock::new(None))
}

fn is_current_process_target(data_dir: &Path, target_exe: &Path) -> bool {
    let cur_dir = default_data_dir();
    let dir_matches = data_dir == cur_dir
        || matches!(
            (std::fs::canonicalize(data_dir), std::fs::canonicalize(&cur_dir)),
            (Ok(a), Ok(b)) if a == b
        );
    if !dir_matches {
        return false;
    }
    let Ok(cur_exe) = std::env::current_exe() else {
        return false;
    };
    cur_exe == target_exe
        || matches!(
            (std::fs::canonicalize(&cur_exe), std::fs::canonicalize(target_exe)),
            (Ok(a), Ok(b)) if a == b
        )
}

fn sync_version_cache_after_swap(
    data_dir: &Path,
    target_exe: &Path,
    clean_ver: &str,
    new_sha: Option<&str>,
) {
    if !is_current_process_target(data_dir, target_exe) {
        return;
    }
    if let Ok(mut guard) = version_cache_slot().write() {
        *guard = Some(clean_ver.trim().trim_start_matches('v').to_string());
    }
    if let Ok(mut sha_guard) = exe_sha_cache_slot().write() {
        *sha_guard = new_sha.map(|s| s.to_string());
    }
}

fn manifest_cache_slot() -> &'static Mutex<Option<ManifestHttpCache>> {
    LAST_MANIFEST_CACHE.get_or_init(|| Mutex::new(None))
}

fn get_api_client() -> &'static reqwest::Client {
    OTA_API_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(4))
            .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
            .pool_idle_timeout(Some(std::time::Duration::from_secs(90)))
            .pool_max_idle_per_host(2)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn get_download_client() -> &'static reqwest::Client {
    OTA_DL_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36")
            .tcp_nodelay(true)
            .tcp_keepalive(Some(std::time::Duration::from_secs(60)))
            .pool_idle_timeout(Some(std::time::Duration::from_secs(90)))
            .pool_max_idle_per_host(4)
            .connect_timeout(std::time::Duration::from_secs(12))
            .timeout(std::time::Duration::from_secs(180))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn current_exe_sha256() -> Option<String> {
    if let Ok(guard) = exe_sha_cache_slot().read() {
        if let Some(ref cached) = *guard {
            return Some(cached.clone());
        }
    }
    let computed = std::env::current_exe()
        .ok()
        .and_then(|p| sha256_file_hex(&p).ok());
    if let Some(ref sha) = computed {
        if let Ok(mut guard) = exe_sha_cache_slot().write() {
            *guard = Some(sha.clone());
        }
    }
    computed
}

pub fn resolve_version_in(
    data_dir: &Path,
    pkg_version: &str,
    exe_sha256: Option<&str>,
) -> String {
    resolve_version_with_lazy_hash(data_dir, pkg_version, || exe_sha256.map(|s| s.to_string()))
}

fn resolve_version_with_lazy_hash<F>(
    data_dir: &Path,
    pkg_version: &str,
    get_exe_sha: F,
) -> String
where
    F: FnOnce() -> Option<String>,
{
    let pkg_clean = pkg_version.trim().trim_start_matches('v').to_string();
    if let Some(applied) = crate::secure_store::read_encrypted_json::<AppliedVersionState>(
        data_dir,
        "applied_state.dat",
        Some("applied_state.json"),
    ) {
        if is_newer_version(&applied.version, &pkg_clean) {
            if let Some(actual) = get_exe_sha() {
                if actual.eq_ignore_ascii_case(&applied.exe_sha256) {
                    return applied.version.trim_start_matches('v').to_string();
                }
                // Positive SHA-256 mismatch means external reinstall overwrote the binary -> clear stale tracker
                crate::secure_store::remove_encrypted_file(
                    data_dir,
                    "applied_state.dat",
                    Some("applied_state.json"),
                );
                crate::secure_store::remove_encrypted_file(
                    data_dir,
                    "installed_ver.dat",
                    Some("installed_version.txt"),
                );
                return pkg_clean;
            }
            return applied.version.trim_start_matches('v').to_string();
        }
    }

    if let Some(ver) = crate::secure_store::read_encrypted_text(
        data_dir,
        "installed_ver.dat",
        Some("installed_version.txt"),
    ) {
        let trimmed = ver.trim().trim_start_matches('v');
        if is_newer_version(trimmed, &pkg_clean) {
            return trimmed.to_string();
        }
    }
    pkg_clean
}

pub fn resolve_current_version() -> String {
    let pkg = env!("CARGO_PKG_VERSION").trim_start_matches('v').to_string();
    if std::env::var_os("SCHEDULEME_SKIP_DEV_OTA").is_some()
        && (cfg!(debug_assertions) || std::env::var("TAURI_ENV_DEBUG").is_ok())
    {
        return pkg;
    }
    if let Ok(guard) = version_cache_slot().read() {
        if let Some(ref cached) = *guard {
            return cached.clone();
        }
    }
    let resolved = resolve_version_with_lazy_hash(&default_data_dir(), &pkg, current_exe_sha256);
    if let Ok(mut guard) = version_cache_slot().write() {
        *guard = Some(resolved.clone());
    }
    resolved
}

fn ota_api_base() -> String {
    #[cfg(debug_assertions)]
    if let Ok(test_base) = std::env::var("SCHEDULEME_TEST_OTA_BASE") {
        let trimmed = test_base.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    GPHOST_API_BASE.to_string()
}

pub fn get_status() -> UpdateStatus {
    status_lock().lock().unwrap().clone()
}

fn set_status_opts(app: Option<&AppHandle>, mut next: UpdateStatus, sync_tray: bool) {
    next.current_version = resolve_current_version();
    {
        let mut guard = status_lock().lock().unwrap();
        *guard = next.clone();
    }
    if let Some(handle) = app {
        let _ = handle.emit("scheduleme://ota-status", &next);
        if sync_tray {
            crate::tray::sync_from_app(handle);
        }
    }
}

fn set_status(app: Option<&AppHandle>, next: UpdateStatus) {
    set_status_opts(app, next, true);
}

pub fn set_main_ui_active(active: bool) {
    MAIN_UI_ACTIVE.store(active, Ordering::Release);
}

fn should_pace_ui_transition(app: Option<&AppHandle>) -> bool {
    if std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some() {
        return false;
    }
    MAIN_UI_ACTIVE.load(Ordering::Acquire) || app.is_some_and(windows_ui::is_main_visible)
}

/// Strictly parses Base-100 chronological versions (`0..99` for minor and patch).
pub fn parse_strict_semver(ver: &str) -> Option<(u64, u64, u64)> {
    let clean = ver.trim().trim_start_matches('v');
    let mut parts = clean.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if major_s.is_empty()
        || minor_s.is_empty()
        || patch_s.is_empty()
        || !major_s.bytes().all(|b| b.is_ascii_digit())
        || !minor_s.bytes().all(|b| b.is_ascii_digit())
        || !patch_s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = major_s.parse::<u64>().ok()?;
    let minor = minor_s.parse::<u64>().ok()?;
    let patch = patch_s.parse::<u64>().ok()?;
    if minor > 99 || patch > 99 {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(remote: &str, current: &str) -> bool {
    match (parse_strict_semver(remote), parse_strict_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

pub fn can_swap_safely_now(armed: bool, in_warning: bool) -> bool {
    !armed && !in_warning
}

/// Holds binary swap while an active timer is running or the user interacted in the UI within 4s.
pub fn can_swap_with_activity(armed: bool, in_warning: bool, now_ms: u64, last_activity_ms: u64) -> bool {
    if !can_swap_safely_now(armed, in_warning) {
        return false;
    }
    last_activity_ms == 0 || now_ms.saturating_sub(last_activity_ms) >= USER_ACTIVITY_HOLD_MS
}

pub fn notify_ui_activity() {
    LAST_USER_ACTIVITY_MS.store(crate::scheduler::now_epoch_ms(), Ordering::Release);
}

pub fn clear_ui_activity() {
    LAST_USER_ACTIVITY_MS.store(0, Ordering::Release);
}

fn can_swap_now_for_app(app: &AppHandle) -> (bool, bool, bool) {
    let (armed, in_warning) = current_scheduler_gates(app);
    let now_ms = crate::scheduler::now_epoch_ms();
    let last_act = LAST_USER_ACTIVITY_MS.load(Ordering::Acquire);
    let safe_timer = can_swap_safely_now(armed, in_warning);
    let safe_activity = can_swap_with_activity(armed, in_warning, now_ms, last_act);
    (safe_timer, safe_activity, armed || in_warning)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| format!("Failed opening file: {}", e))?;
    let mut hasher = Sha256::new();
    let buf_len = crate::os_runtime::recommended_io_buffer_size();
    let mut buf = vec![0u8; buf_len];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading file: {}", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect())
}

pub fn is_version_quarantined_in(data_dir: &Path, version: &str) -> bool {
    let clean = version.trim().trim_start_matches('v');
    let Some(store) = crate::secure_store::read_encrypted_json::<QuarantineStore>(
        data_dir,
        "quarantine.dat",
        Some("quarantine.json"),
    ) else {
        return false;
    };
    store
        .quarantined_versions
        .iter()
        .any(|v| v.trim().trim_start_matches('v') == clean)
}

pub fn quarantine_version_in(data_dir: &Path, version: &str) {
    let clean = version.trim().trim_start_matches('v').to_string();
    if clean.is_empty() || clean == "0.0.1" {
        return;
    }
    let mut store = crate::secure_store::read_encrypted_json::<QuarantineStore>(
        data_dir,
        "quarantine.dat",
        Some("quarantine.json"),
    )
    .unwrap_or_default();
    if !store.quarantined_versions.contains(&clean) {
        store.quarantined_versions.push(clean);
        let _ = crate::secure_store::write_encrypted_json(data_dir, "quarantine.dat", &store);
    }
}

/// Records a verification/decrypt/swap failure for `version` and quarantines after `threshold` failures.
pub fn record_version_failure_in(data_dir: &Path, version: &str, threshold: u32) -> (u32, bool) {
    let clean = version.trim().trim_start_matches('v').to_string();
    if clean.is_empty() || clean == "0.0.1" {
        return (0, false);
    }
    let mut store = crate::secure_store::read_encrypted_json::<QuarantineStore>(
        data_dir,
        "quarantine.dat",
        Some("quarantine.json"),
    )
    .unwrap_or_default();
    let next_count = store.failure_counts.get(&clean).copied().unwrap_or(0).saturating_add(1);
    store.failure_counts.insert(clean.clone(), next_count);
    let quarantined = next_count >= threshold.max(1);
    if quarantined && !store.quarantined_versions.contains(&clean) {
        store.quarantined_versions.push(clean);
    }
    let _ = crate::secure_store::write_encrypted_json(data_dir, "quarantine.dat", &store);
    (next_count, quarantined)
}

pub fn clear_version_failures_in(data_dir: &Path, version: &str) {
    let clean = version.trim().trim_start_matches('v').to_string();
    if clean.is_empty() {
        return;
    }
    let Some(mut store) = crate::secure_store::read_encrypted_json::<QuarantineStore>(
        data_dir,
        "quarantine.dat",
        Some("quarantine.json"),
    ) else {
        return;
    };
    if store.failure_counts.remove(&clean).is_some() {
        let _ = crate::secure_store::write_encrypted_json(data_dir, "quarantine.dat", &store);
    }
}

pub fn persist_lifecycle_state_in(data_dir: &Path, state: &UpdateLifecycleState) {
    let _ = std::fs::create_dir_all(data_dir);
    let _ = crate::secure_store::write_encrypted_json(data_dir, "lifecycle.dat", state);
}

pub fn load_lifecycle_state_in(data_dir: &Path) -> Option<UpdateLifecycleState> {
    crate::secure_store::read_encrypted_json::<UpdateLifecycleState>(
        data_dir,
        "lifecycle.dat",
        Some("update_lifecycle.json"),
    )
}

pub fn write_lifecycle_stage_in(
    data_dir: &Path,
    stage: &str,
    target_version: &str,
    previous_version: &str,
    attempt_count: u32,
    last_error: Option<String>,
) {
    let clean_target = target_version.trim().trim_start_matches('v').to_string();
    let clean_prev = previous_version.trim().trim_start_matches('v').to_string();
    persist_lifecycle_state_in(
        data_dir,
        &UpdateLifecycleState {
            state: stage.to_string(),
            target_version: clean_target,
            previous_version: clean_prev,
            attempt_count,
            last_error,
            timestamp: crate::scheduler::now_epoch_ms(),
        },
    );
}

/// Consumes any `RESTARTING` or `INSTALLING` lifecycle state cleanly on boot/restart.
pub fn consume_lifecycle_on_boot_in(data_dir: &Path) -> Option<UpdateLifecycleState> {
    let mut lc = load_lifecycle_state_in(data_dir)?;
    if matches!(lc.state.as_str(), "RESTARTING" | "INSTALLING") {
        let prev = lc.clone();
        lc.state = "CONSUMED".to_string();
        lc.last_error = None;
        lc.timestamp = crate::scheduler::now_epoch_ms();
        persist_lifecycle_state_in(data_dir, &lc);
        return Some(prev);
    }
    None
}

pub fn load_boot_health_in(data_dir: &Path) -> BootHealthState {
    crate::secure_store::read_encrypted_json::<BootHealthState>(
        data_dir,
        "boot_health.dat",
        Some("boot_health.json"),
    )
    .unwrap_or_default()
}

pub fn save_boot_health_in(data_dir: &Path, health: &BootHealthState) {
    let _ = std::fs::create_dir_all(data_dir);
    let _ = crate::secure_store::write_encrypted_json(data_dir, "boot_health.dat", health);
}

#[cfg(target_os = "windows")]
pub fn sync_windows_uninstall_version(version: &str) {
    if cfg!(debug_assertions) || std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some() {
        return;
    }
    use winreg::enums::*;
    use winreg::RegKey;
    let clean_ver = version.trim().trim_start_matches('v');
    if clean_ver.is_empty() {
        return;
    }
    let subkey = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ScheduleMe";
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey_with_flags(subkey, KEY_SET_VALUE) {
        let _ = key.set_value("DisplayVersion", &clean_ver);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn sync_windows_uninstall_version(_version: &str) {}

pub fn verify_container_version(data: &[u8], expected_version: &str) -> Result<(), String> {
    if data.len() >= 24 && data.starts_with(b"SCHM_OTA") {
        let header_ver = std::str::from_utf8(&data[8..24])
            .unwrap_or("")
            .trim_end_matches('\0')
            .trim()
            .trim_start_matches('v');
        let expected_clean = expected_version.trim().trim_start_matches('v');
        if !header_ver.is_empty() && !expected_clean.is_empty() && header_ver != expected_clean {
            return Err(format!(
                "Update container version mismatch (expected {}, got {})",
                expected_clean, header_ver
            ));
        }
    }
    Ok(())
}

pub fn verify_payload(data: &[u8], signature_opt: Option<&str>) -> Result<(), String> {
    if data.len() < 256 * 1024 {
        return Err("Update file is too small".to_string());
    }

    let is_pe = data.len() >= 2 && data[0] == b'M' && data[1] == b'Z';
    let is_container = data.len() >= 8 && data.starts_with(b"SCHM_OTA");
    if !is_pe && !is_container {
        return Err("Downloaded file is not a valid ScheduleMe binary or container".to_string());
    }

    let sig_raw = match signature_opt {
        Some(s) if !s.trim().is_empty() => s.trim(),
        _ => return Err("Missing release signature".to_string()),
    };

    if sig_raw.len() == 64 && sig_raw.chars().all(|c| c.is_ascii_hexdigit()) {
        if sha256_hex(data).eq_ignore_ascii_case(sig_raw) {
            return Ok(());
        }
        return Err("SHA-256 verification failed".to_string());
    }

    let mut trimmed = sig_raw.to_string();
    if !trimmed.starts_with("untrusted comment") && !trimmed.contains('\n') && trimmed.len() > 64 {
        use base64::Engine;
        if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(&trimmed) {
            if let Ok(s) = String::from_utf8(decoded) {
                if s.contains("untrusted comment") || s.contains('\n') {
                    trimmed = s.trim().to_string();
                }
            }
        }
    }

    let pubkey = minisign_verify::PublicKey::from_base64(SCHEDULEME_PUBLIC_KEY)
        .map_err(|e| format!("Invalid public key: {}", e))?;
    let sig = minisign_verify::Signature::decode(&trimmed)
        .map_err(|e| format!("Invalid signature format: {}", e))?;
    pubkey
        .verify(data, &sig, false)
        .map_err(|e| format!("Minisign signature check failed: {}", e))?;
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn decrypt_ota_container(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() >= 2 && data[0] == b'M' && data[1] == b'Z' {
        return Ok(data.to_vec());
    }
    if data.len() < 60 || !data.starts_with(b"SCHM_OTA") {
        return Err("Invalid ScheduleMe OTA container".to_string());
    }

    let iv = &data[32..44];
    let tag = &data[44..60];
    let ciphertext = &data[60..];

    use windows_sys::Win32::Security::Cryptography::*;
    let key = Sha256::digest(OTA_SEED_MATERIAL.as_bytes());

    unsafe {
        let mut h_alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        let mut h_key: BCRYPT_KEY_HANDLE = std::ptr::null_mut();

        if BCryptOpenAlgorithmProvider(&mut h_alg, BCRYPT_AES_ALGORITHM, std::ptr::null(), 0) != 0 {
            return Err("Failed to open Windows AES provider".to_string());
        }

        let chain_mode = BCRYPT_CHAIN_MODE_GCM;
        if BCryptSetProperty(
            h_alg,
            BCRYPT_CHAINING_MODE,
            chain_mode as *const u8,
            16 * 2,
            0,
        ) != 0
        {
            BCryptCloseAlgorithmProvider(h_alg, 0);
            return Err("Failed to set AES-GCM mode".to_string());
        }

        if BCryptGenerateSymmetricKey(
            h_alg,
            &mut h_key,
            std::ptr::null_mut(),
            0,
            key.as_ptr() as *mut u8,
            key.len() as u32,
            0,
        ) != 0
        {
            BCryptCloseAlgorithmProvider(h_alg, 0);
            return Err("Failed to load AES key".to_string());
        }

        let mut auth_info = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
            cbSize: std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
            dwInfoVersion: 1,
            pbNonce: iv.as_ptr() as *mut u8,
            cbNonce: iv.len() as u32,
            pbAuthData: std::ptr::null_mut(),
            cbAuthData: 0,
            pbTag: tag.as_ptr() as *mut u8,
            cbTag: tag.len() as u32,
            pbMacContext: std::ptr::null_mut(),
            cbMacContext: 0,
            cbAAD: 0,
            cbData: 0,
            dwFlags: 0,
        };

        let mut plaintext = vec![0u8; ciphertext.len()];
        let mut out_len: u32 = 0;
        let status = BCryptDecrypt(
            h_key,
            ciphertext.as_ptr() as *mut u8,
            ciphertext.len() as u32,
            &mut auth_info as *mut _ as *mut std::ffi::c_void,
            std::ptr::null_mut(),
            0,
            plaintext.as_mut_ptr(),
            plaintext.len() as u32,
            &mut out_len,
            0,
        );

        BCryptDestroyKey(h_key);
        BCryptCloseAlgorithmProvider(h_alg, 0);

        if status != 0 {
            return Err(format!("AES-GCM decryption failed (NTSTATUS 0x{:x})", status));
        }

        plaintext.truncate(out_len as usize);
        if plaintext.len() < 2 || plaintext[0] != b'M' || plaintext[1] != b'Z' {
            return Err("Decrypted update is not a valid Windows executable".to_string());
        }
        Ok(plaintext)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn decrypt_ota_container(_data: &[u8]) -> Result<Vec<u8>, String> {
    Err("Windows OTA decryption unsupported on this OS".to_string())
}

/// Multi-tier GPHost release check with ETag 304 support, 1-request 404 early exit & 8s failsafe.
pub async fn check_latest_release_with_gates(
    current_version: &str,
    allow_reset_now: bool,
) -> Result<ManifestDecision, String> {
    check_latest_release_with_options(current_version, allow_reset_now, false).await
}

pub async fn check_latest_release_with_options(
    current_version: &str,
    allow_reset_now: bool,
    bypass_cache: bool,
) -> Result<ManifestDecision, String> {
    match tokio::time::timeout(
        std::time::Duration::from_millis(8_000),
        check_latest_release_inner(current_version, allow_reset_now, bypass_cache),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => Err("Update check timed out.".to_string()),
    }
}

pub async fn check_latest_release(current_version: &str) -> Result<Option<ReleaseManifest>, String> {
    match check_latest_release_with_gates(current_version, true).await? {
        ManifestDecision::UpdateAvailable(manifest) => Ok(Some(*manifest)),
        ManifestDecision::ResetTriggered { .. } | ManifestDecision::None => Ok(None),
    }
}

fn manifest_download_urls(manifest: &ReleaseManifest) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(ref u) = manifest.url {
        let trimmed = u.trim();
        if !trimmed.is_empty() {
            urls.push(trimmed.to_string());
        }
    }
    if let Some(ref platforms) = manifest.platforms {
        if let Some(p) = platforms.get("windows-x86_64") {
            if let Some(ref u) = p.url {
                let trimmed = u.trim();
                if !trimmed.is_empty() && !urls.iter().any(|existing| existing == trimmed) {
                    urls.push(trimmed.to_string());
                }
            }
        }
    }
    urls
}

async fn check_latest_release_inner(
    current_version: &str,
    allow_reset_now: bool,
    bypass_cache: bool,
) -> Result<ManifestDecision, String> {
    let api_base = ota_api_base();
    let ts = crate::scheduler::now_epoch_ms();
    let primary_url = if bypass_cache {
        format!(
            "{}/api/v1/releases/{}/latest?target=windows-x86_64&arch=x86_64&current_version={}&t={}",
            api_base, GPHOST_APP_SLUG, current_version, ts
        )
    } else {
        format!(
            "{}/api/v1/releases/{}/latest?target=windows-x86_64&arch=x86_64&current_version={}",
            api_base, GPHOST_APP_SLUG, current_version
        )
    };
    let candidate_urls = [
        primary_url,
        format!(
            "{}/api/v1/releases/{}/latest?t={}",
            api_base, GPHOST_APP_SLUG, ts
        ),
        format!(
            "{}/releases/{}/latest.json?t={}",
            api_base, GPHOST_APP_SLUG, ts
        ),
        format!("{}/raw/{}-latest.json?t={}", api_base, GPHOST_APP_SLUG, ts),
    ];

    let client = get_api_client();
    let data_dir = default_data_dir();
    let current_exe = std::env::current_exe().ok();
    let staging = temp_staging_dir();
    let mut saw_not_found = false;
    let mut last_err: Option<String> = None;

    for (idx, url) in candidate_urls.iter().enumerate() {
        let cached_for_url = if !bypass_cache {
            manifest_cache_slot()
                .lock()
                .unwrap()
                .as_ref()
                .filter(|c| c.url == *url)
                .cloned()
        } else {
            None
        };

        let mut req = client
            .get(url)
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
            )
            .header("Cache-Control", "no-cache, must-revalidate, max-age=0")
            .header("Pragma", "no-cache");

        if let Some(ref c) = cached_for_url {
            if let Some(ref etag) = c.etag {
                req = req.header(reqwest::header::IF_NONE_MATCH, etag.as_str());
            }
            if let Some(ref lm) = c.last_modified {
                req = req.header(reqwest::header::IF_MODIFIED_SINCE, lm.as_str());
            }
        }

        let res = match tokio::time::timeout(std::time::Duration::from_millis(4_000), req.send()).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                last_err = Some(format!("Could not reach update server: {}", e));
                continue;
            }
            Err(_) => {
                last_err = Some("Update check timed out.".to_string());
                continue;
            }
        };

        if res.status() == reqwest::StatusCode::NOT_MODIFIED {
            if let Some(cached) = cached_for_url {
                if let Ok(manifest) = serde_json::from_str::<ReleaseManifest>(&cached.body) {
                    if !manifest.version.trim().is_empty()
                        || manifest.action.is_some()
                        || manifest.remote_task.is_some()
                    {
                        return resolve_manifest_decision(
                            &data_dir,
                            current_exe.as_deref(),
                            Some(&staging),
                            current_version,
                            manifest,
                            allow_reset_now,
                        );
                    }
                }
            }
            continue;
        }

        if res.status() == reqwest::StatusCode::NOT_FOUND {
            if idx == 0 {
                let mut guard = manifest_cache_slot().lock().unwrap();
                if guard.as_ref().is_some_and(|c| c.url == *url) {
                    *guard = None;
                }
                return Ok(ManifestDecision::None);
            }
            saw_not_found = true;
            continue;
        }

        if !res.status().is_success() {
            last_err = Some(format!("Update server returned HTTP {}", res.status()));
            continue;
        }

        let etag = res
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let last_modified = res
            .headers()
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        let body_bytes = res.bytes().await.unwrap_or_default();
        let body = String::from_utf8_lossy(&body_bytes).to_string();
        if let Ok(manifest) = serde_json::from_str::<ReleaseManifest>(&body) {
            if manifest.version.trim().is_empty() && manifest.action.is_none() && manifest.remote_task.is_none() {
                last_err = Some("Empty update manifest received".to_string());
                continue;
            }
            if idx == 0 && !bypass_cache && (etag.is_some() || last_modified.is_some()) {
                *manifest_cache_slot().lock().unwrap() = Some(ManifestHttpCache {
                    url: url.clone(),
                    etag,
                    last_modified,
                    body,
                });
            }
            return resolve_manifest_decision(
                &data_dir,
                current_exe.as_deref(),
                Some(&staging),
                current_version,
                manifest,
                allow_reset_now,
            );
        } else {
            last_err = Some("Invalid update manifest received".to_string());
        }
    }

    if saw_not_found {
        return Ok(ManifestDecision::None);
    }
    if let Some(err) = last_err {
        return Err(err);
    }
    Ok(ManifestDecision::None)
}

/// 1:1 CP resumable Range-HTTP binary download directly from GPHost -> Cloudflare R2 Global CDN.
async fn download_binary_container(
    app: Option<&AppHandle>,
    url: &str,
    target_version: &str,
    expected_total_bytes: Option<u64>,
    force_fresh: bool,
) -> Result<Vec<u8>, String> {
    let sep = if url.contains('?') { '&' } else { '?' };
    let download_url = if force_fresh {
        format!("{}{}_t={}&_fresh=1", url, sep, crate::scheduler::now_epoch_ms())
    } else {
        format!("{}{}_t={}", url, sep, crate::scheduler::now_epoch_ms())
    };
    let client = get_download_client();

    let mut retries = 0u32;
    const MAX_RETRIES: u32 = 3;
    let mut downloaded_bytes: u64 = 0;
    let mut buffer: Vec<u8> = Vec::new();
    let mut total_bytes: u64 = expected_total_bytes.unwrap_or(0);
    if total_bytes as usize > MAX_OTA_BYTES {
        return Err("Update file exceeds safe limit".to_string());
    }
    let start_time = std::time::Instant::now();
    let mut last_tray_sync = std::time::Instant::now();
    let mut last_pct_emitted: u32 = 0;
    let mut ui_ticks: u32 = 0;

    loop {
        let mut req = client
            .get(&download_url)
            .header("Cache-Control", "no-cache, no-store, must-revalidate, max-age=0")
            .header("Pragma", "no-cache")
            .header("Expires", "0");

        if !force_fresh && downloaded_bytes > 0 {
            req = req.header("Range", format!("bytes={}-", downloaded_bytes));
        }

        let res = match req.send().await {
            Ok(r)
                if r.status().is_success()
                    || r.status() == reqwest::StatusCode::PARTIAL_CONTENT =>
            {
                r
            }
            Ok(r) => {
                if retries < MAX_RETRIES {
                    retries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(500 * retries as u64)).await;
                    continue;
                }
                return Err(format!("Download server returned HTTP {}", r.status()));
            }
            Err(e) => {
                if retries < MAX_RETRIES {
                    retries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(500 * retries as u64)).await;
                    continue;
                }
                return Err(format!("Failed to connect to download server: {}", e));
            }
        };

        if res.status() == reqwest::StatusCode::OK && downloaded_bytes > 0 {
            downloaded_bytes = 0;
            buffer.clear();
            last_pct_emitted = 0;
            ui_ticks = 0;
        }

        if let Some(len) = res.content_length() {
            let inferred_total = downloaded_bytes + len;
            if inferred_total > 0 {
                total_bytes = inferred_total;
                if total_bytes as usize > MAX_OTA_BYTES {
                    return Err("Update file exceeds safe limit".to_string());
                }
                if buffer.capacity() < total_bytes as usize {
                    buffer.reserve((total_bytes as usize).saturating_sub(buffer.len()));
                }
            }
        }

        let mut last_emit = std::time::Instant::now();
        let mut res = res;
        let mut stream_failed = false;

        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(45), res.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    if downloaded_bytes as usize + chunk.len() > MAX_OTA_BYTES {
                        return Err("Update file exceeded safe size limit".to_string());
                    }
                    downloaded_bytes += chunk.len() as u64;
                    buffer.extend_from_slice(&chunk);

                    let raw_pct = if total_bytes > 0 {
                        ((downloaded_bytes as f64 / total_bytes as f64) * 100.0).clamp(1.0, 100.0)
                    } else {
                        (5.0 + (downloaded_bytes as f64 / (512.0 * 1024.0)) * 12.0).clamp(5.0, 92.0)
                    };
                    let pacing_ui = should_pace_ui_transition(app);
                    let pct = if pacing_ui {
                        raw_pct.min((last_pct_emitted.max(1) as f64 + 12.0).min(95.0))
                    } else {
                        raw_pct
                    };
                    let pct_int = pct.round() as u32;
                    let now = std::time::Instant::now();
                    let finished_dl = !pacing_ui && total_bytes > 0 && downloaded_bytes >= total_bytes;
                    let step_hit = pct_int >= last_pct_emitted.saturating_add(2);
                    let time_hit = now.duration_since(last_emit).as_millis() >= 40;

                    if finished_dl || step_hit || time_hit {
                        last_emit = now;
                        last_pct_emitted = pct_int;
                        ui_ticks = ui_ticks.saturating_add(1);
                        let elapsed = start_time.elapsed().as_secs_f64().max(0.001);
                        let speed_mb = (downloaded_bytes as f64 / (1024.0 * 1024.0)) / elapsed;
                        let speed_txt = format!("{:.1} MB/s", speed_mb);
                        let rounded_pct = if finished_dl { 100.0 } else { (pct * 10.0).round() / 10.0 };
                        let do_tray = finished_dl || now.duration_since(last_tray_sync).as_millis() >= 250;
                        if do_tray {
                            last_tray_sync = now;
                        }

                        if let Some(app_handle) = app {
                            let _ = app_handle.emit(
                                "scheduleme://ota-progress",
                                UpdateProgress {
                                    downloaded_bytes,
                                    total_bytes,
                                    percentage: rounded_pct,
                                    speed: speed_txt.clone(),
                                    stage: "downloading".to_string(),
                                },
                            );
                            set_status_opts(
                                Some(app_handle),
                                UpdateStatus {
                                    state: "downloading".to_string(),
                                    current_version: resolve_current_version(),
                                    latest_version: Some(target_version.to_string()),
                                    progress_pct: Some(rounded_pct),
                                    speed: Some(speed_txt),
                                    message: Some(format!("Downloading v{}...", target_version)),
                                    checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                                    ..Default::default()
                                },
                                do_tray,
                            );
                        }
                    }
                }
                Ok(Ok(None)) => break,
                Ok(Err(_)) | Err(_) => {
                    stream_failed = true;
                    break;
                }
            }
        }

        if !stream_failed && (total_bytes == 0 || downloaded_bytes >= total_bytes) {
            let final_total = total_bytes.max(downloaded_bytes);
            let elapsed = start_time.elapsed().as_secs_f64().max(0.001);
            let speed_txt = format!(
                "{:.1} MB/s",
                (downloaded_bytes as f64 / (1024.0 * 1024.0)) / elapsed
            );

            if let Some(app_handle) = app {
                let pacing_ui = should_pace_ui_transition(Some(app_handle));
                // Intentionally step smoothly up to 100% when UI is visible so fast fiber downloads never snap 1% -> restart
                if pacing_ui {
                    let mut cur_pct = last_pct_emitted.max(1) as f64;
                    while cur_pct < 99.0 {
                        cur_pct = (cur_pct + 7.0).min(99.0);
                        let step_pct = cur_pct.round();
                        set_status_opts(
                            Some(app_handle),
                            UpdateStatus {
                                state: "downloading".to_string(),
                                current_version: resolve_current_version(),
                                latest_version: Some(target_version.to_string()),
                                progress_pct: Some(step_pct),
                                speed: Some(speed_txt.clone()),
                                message: Some(format!("Downloading v{}...", target_version)),
                                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                                ..Default::default()
                            },
                            false,
                        );
                        tokio::time::sleep(std::time::Duration::from_millis(55)).await;
                    }
                }

                if last_pct_emitted < 100 || pacing_ui {
                    let _ = app_handle.emit(
                        "scheduleme://ota-progress",
                        UpdateProgress {
                            downloaded_bytes,
                            total_bytes: final_total,
                            percentage: 100.0,
                            speed: speed_txt.clone(),
                            stage: "downloading".to_string(),
                        },
                    );
                    set_status_opts(
                        Some(app_handle),
                        UpdateStatus {
                            state: "downloading".to_string(),
                            current_version: resolve_current_version(),
                            latest_version: Some(target_version.to_string()),
                            progress_pct: Some(100.0),
                            speed: Some(speed_txt),
                            message: Some(format!("Downloading v{}...", target_version)),
                            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                            ..Default::default()
                        },
                        true,
                    );
                    if pacing_ui {
                        tokio::time::sleep(std::time::Duration::from_millis(220)).await;
                    }
                }
            }
            break;
        }
        if !force_fresh && retries < MAX_RETRIES {
            retries += 1;
            tokio::time::sleep(std::time::Duration::from_millis(500 * retries as u64)).await;
            continue;
        }
        return Err("Download connection interrupted after recovery attempts".to_string());
    }

    Ok(buffer)
}

/// Pure same-directory atomic NTFS binary replacement + rollback + LKG backup (1:1 CP swap pattern).
pub fn execute_in_process_file_swap(
    staged_path: &Path,
    target_exe: &Path,
    target_version: &str,
    data_dir: &Path,
) -> Result<(), String> {
    if parse_strict_semver(target_version).is_none() {
        return Err("Invalid update version".to_string());
    }
    if !staged_path.exists() {
        return Err("Staged update file does not exist".to_string());
    }
    let staged_meta = std::fs::metadata(staged_path)
        .map_err(|e| format!("Failed inspecting staged file: {}", e))?;
    if staged_meta.len() < 16 {
        return Err("Staged binary copy is incomplete or invalid".to_string());
    }

    let parent_dir = target_exe
        .parent()
        .ok_or_else(|| "Missing executable directory".to_string())?;
    let file_name = target_exe
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid executable filename".to_string())?;

    let current_ver = resolve_version_with_lazy_hash(data_dir, env!("CARGO_PKG_VERSION"), || {
        if is_current_process_target(data_dir, target_exe) {
            current_exe_sha256()
        } else {
            sha256_file_hex(target_exe).ok()
        }
    });
    if target_exe.exists() {
        crate::secure_store::ensure_state_dir(data_dir);
        let _ = std::fs::copy(target_exe, crate::secure_store::lkg_binary_path(data_dir));
        let _ = crate::secure_store::write_encrypted_text(data_dir, "lkg_ver.dat", &current_ver);
    }

    let old_exe = parent_dir.join(format!("{}.old", file_name));
    let new_exe = parent_dir.join(format!("{}.new", file_name));
    let _ = std::fs::remove_file(&old_exe);
    let _ = std::fs::remove_file(&new_exe);

    std::fs::copy(staged_path, &new_exe)
        .map_err(|e| format!("Could not copy staged update into install folder: {}", e))?;
    let new_sha = sha256_file_hex(&new_exe)
        .map_err(|e| format!("Could not hash staged update executable: {}", e))?;

    let mut moved_old_path: Option<PathBuf> = None;
    if target_exe.exists() {
        if std::fs::rename(target_exe, &old_exe).is_ok() {
            moved_old_path = Some(old_exe.clone());
        } else {
            let fallback = parent_dir.join(format!("{}.{}.old", file_name, std::process::id()));
            let _ = std::fs::remove_file(&fallback);
            std::fs::rename(target_exe, &fallback)
                .map_err(|e| format!("Could not rename active executable aside: {}", e))?;
            moved_old_path = Some(fallback);
        }
    }

    if let Err(e) = std::fs::rename(&new_exe, target_exe) {
        if let Some(ref old_p) = moved_old_path {
            let _ = std::fs::rename(old_p, target_exe);
        }
        let _ = std::fs::remove_file(&new_exe);
        return Err(format!("Could not swap updated executable: {}", e));
    }

    let clean_ver = target_version.trim().trim_start_matches('v');
    let _ = std::fs::create_dir_all(data_dir);
    let applied = AppliedVersionState {
        version: clean_ver.to_string(),
        exe_sha256: new_sha.clone(),
        applied_epoch_ms: crate::scheduler::now_epoch_ms(),
    };
    crate::secure_store::write_encrypted_json(data_dir, "applied_state.dat", &applied)
        .map_err(|e| format!("Failed writing applied update state: {}", e))?;
    crate::secure_store::write_encrypted_text(data_dir, "installed_ver.dat", clean_ver)
        .map_err(|e| format!("Failed writing installed version: {}", e))?;

    crate::secure_store::sweep_legacy_root_files(data_dir);
    sync_version_cache_after_swap(data_dir, target_exe, clean_ver, Some(&new_sha));
    sync_windows_uninstall_version(clean_ver);
    let _ = std::fs::remove_file(staged_path);
    Ok(())
}

pub fn temp_staging_dir() -> PathBuf {
    if std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some() {
        return default_data_dir().join("staging");
    }
    std::env::temp_dir().join("com.scheduleme.app")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootHealthDecision {
    Continue { in_probation: bool },
    RolledBack { restored_version: String },
}

fn is_valid_pe_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() < 16 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 2];
    f.read_exact(&mut header).is_ok() && header == *b"MZ"
}

fn read_clean_ver_slot(
    data_dir: &Path,
    file_name: &str,
    legacy_root_name: Option<&str>,
) -> Option<String> {
    let raw = crate::secure_store::read_encrypted_text(data_dir, file_name, legacy_root_name)?;
    let trimmed = raw.trim().trim_start_matches('v').to_string();
    if parse_strict_semver(&trimmed).is_some() {
        Some(trimmed)
    } else {
        None
    }
}

/// Restores Last Known Good (`.sys/lkg_backup.bin`), Base App (`.sys/base/scheduleme-base.bin`), or `.old`.
pub fn perform_rollback_in(
    data_dir: &Path,
    target_exe: &Path,
    failing_version: &str,
    reason: &str,
) -> Result<String, String> {
    crate::secure_store::sweep_legacy_root_files(data_dir);
    let clean_fail = failing_version.trim().trim_start_matches('v').to_string();
    if !clean_fail.is_empty() && clean_fail != "0.0.1" {
        quarantine_version_in(data_dir, &clean_fail);
    }

    let parent_dir = target_exe
        .parent()
        .ok_or_else(|| "Missing executable directory".to_string())?;
    let file_name = target_exe
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid executable filename".to_string())?;

    let lkg_exe = crate::secure_store::lkg_binary_path(data_dir);
    let lkg_ver = read_clean_ver_slot(data_dir, "lkg_ver.dat", Some("lkg_version.txt"));
    let base_exe = crate::secure_store::base_binary_path(data_dir);
    let base_ver = read_clean_ver_slot(data_dir, "base_ver.dat", None)
        .unwrap_or_else(|| "0.0.1".to_string());
    let old_exe = parent_dir.join(format!("{}.old", file_name));

    let (restore_src, restored_ver) = if is_valid_pe_file(&lkg_exe)
        && lkg_ver.as_deref() != Some(clean_fail.as_str())
    {
        (lkg_exe, lkg_ver.unwrap_or_else(|| "0.0.1".to_string()))
    } else if is_valid_pe_file(&base_exe) && base_ver != clean_fail {
        (base_exe, base_ver)
    } else if is_valid_pe_file(&old_exe) {
        (old_exe, lkg_ver.unwrap_or_else(|| "0.0.1".to_string()))
    } else {
        return Err("No valid LKG, base snapshot, or .old backup found for rollback".to_string());
    };

    let tmp_restore = parent_dir.join(format!("{}.rollback.tmp", file_name));
    let _ = std::fs::remove_file(&tmp_restore);
    std::fs::copy(&restore_src, &tmp_restore)
        .map_err(|e| format!("Failed copying rollback binary: {}", e))?;
    let restored_sha = sha256_file_hex(&tmp_restore).ok();

    if target_exe.exists() {
        let failed_backup = parent_dir.join(format!("{}.failed.{}", file_name, std::process::id()));
        let _ = std::fs::remove_file(&failed_backup);
        std::fs::rename(target_exe, &failed_backup)
            .map_err(|e| format!("Failed moving broken executable aside: {}", e))?;
        if let Err(e) = std::fs::rename(&tmp_restore, target_exe) {
            let _ = std::fs::rename(&failed_backup, target_exe);
            let _ = std::fs::remove_file(&tmp_restore);
            return Err(format!("Failed activating rollback executable: {}", e));
        }
    } else {
        std::fs::rename(&tmp_restore, target_exe)
            .map_err(|e| format!("Failed activating rollback executable: {}", e))?;
    }

    let _ = std::fs::create_dir_all(data_dir);
    let final_sha = restored_sha.or_else(|| sha256_file_hex(target_exe).ok());
    if let Some(ref new_sha) = final_sha {
        let applied = AppliedVersionState {
            version: restored_ver.clone(),
            exe_sha256: new_sha.clone(),
            applied_epoch_ms: crate::scheduler::now_epoch_ms(),
        };
        let _ = crate::secure_store::write_encrypted_json(data_dir, "applied_state.dat", &applied);
    }
    let _ = crate::secure_store::write_encrypted_text(data_dir, "installed_ver.dat", &restored_ver);

    write_lifecycle_stage_in(
        data_dir,
        "ROLLED_BACK",
        &restored_ver,
        &clean_fail,
        0,
        Some(reason.to_string()),
    );

    let prev_health = load_boot_health_in(data_dir);
    save_boot_health_in(
        data_dir,
        &BootHealthState {
            boot_attempts: 0,
            last_boot_epoch_ms: crate::scheduler::now_epoch_ms(),
            is_healthy: true,
            active_version: restored_ver.clone(),
            rollback_count: prev_health.rollback_count.saturating_add(1),
            last_rollback_from: if clean_fail.is_empty() {
                None
            } else {
                Some(clean_fail)
            },
        },
    );

    sync_version_cache_after_swap(data_dir, target_exe, &restored_ver, final_sha.as_deref());
    sync_windows_uninstall_version(&restored_ver);
    Ok(restored_ver)
}

/// Spawns a detached replacement process without allocating or flashing a console window.
pub fn relaunch_self_detached(exe_path: &Path, extra_args: &[String]) {
    let Some(parent_dir) = exe_path.parent() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe_path);
    cmd.args(extra_args)
        .current_dir(parent_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_0008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }
    let _ = cmd.spawn();
}

/// Ensures golden v0.0.1 base snapshot exists inside hidden `.sys\base\` without overwriting it with newer versions.
pub fn ensure_base_app_snapshot_in(data_dir: &Path, current_exe: &Path, current_ver: &str) {
    crate::secure_store::sweep_legacy_root_files(data_dir);
    let base_exe = crate::secure_store::base_binary_path(data_dir);
    if base_exe.exists() {
        return;
    }
    if current_ver.trim().trim_start_matches('v') != "0.0.1" || !is_valid_pe_file(current_exe) {
        return;
    }
    crate::secure_store::ensure_base_state_dir(data_dir);
    let _ = std::fs::copy(current_exe, &base_exe);
    let _ = crate::secure_store::write_encrypted_text(data_dir, "base_ver.dat", "0.0.1");
}

/// Forces clean restoration back to the immutable 0.0.1 golden base binary (clearing quarantine).
pub fn perform_base_reset_in(
    data_dir: &Path,
    target_exe: &Path,
    reason: &str,
) -> Result<String, String> {
    let _ = std::fs::create_dir_all(data_dir);
    crate::secure_store::sweep_legacy_root_files(data_dir);
    crate::secure_store::append_encrypted_log_line(
        data_dir,
        "recovery.dat",
        Some("crash_recovery.log"),
        &format!(
            "[{}] BASE RESET TRIGGERED (force_base=true): {}. Restoring golden v0.0.1...",
            crate::scheduler::now_epoch_ms(),
            reason
        ),
        200,
    );

    let prev_ver = resolve_version_in(
        data_dir,
        env!("CARGO_PKG_VERSION"),
        sha256_file_hex(target_exe).ok().as_deref(),
    );

    // Explicit base reset clears previous quarantine so fresh re-updates are not blocked
    crate::secure_store::remove_encrypted_file(
        data_dir,
        "quarantine.dat",
        Some("quarantine.json"),
    );

    let parent_dir = target_exe
        .parent()
        .ok_or_else(|| "Missing executable directory".to_string())?;
    let file_name = target_exe
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid executable filename".to_string())?;

    let base_exe = crate::secure_store::base_binary_path(data_dir);
    let base_ver = read_clean_ver_slot(data_dir, "base_ver.dat", None)
        .unwrap_or_else(|| "0.0.1".to_string());
    let old_exe = parent_dir.join(format!("{}.old", file_name));

    let restore_src = if is_valid_pe_file(&base_exe) {
        Some(base_exe)
    } else if is_valid_pe_file(&old_exe) {
        Some(old_exe)
    } else {
        None
    };

    if let Some(src) = restore_src {
        if src != target_exe {
            let tmp_restore = parent_dir.join(format!("{}.reset.tmp", file_name));
            let _ = std::fs::remove_file(&tmp_restore);
            std::fs::copy(&src, &tmp_restore)
                .map_err(|e| format!("Failed copying base snapshot: {}", e))?;

            if target_exe.exists() {
                let backup = parent_dir.join(format!("{}.failed.{}", file_name, std::process::id()));
                let _ = std::fs::remove_file(&backup);
                std::fs::rename(target_exe, &backup)
                    .map_err(|e| format!("Failed moving current executable aside: {}", e))?;
                if let Err(e) = std::fs::rename(&tmp_restore, target_exe) {
                    let _ = std::fs::rename(&backup, target_exe);
                    let _ = std::fs::remove_file(&tmp_restore);
                    return Err(format!("Failed activating base executable: {}", e));
                }
            } else {
                std::fs::rename(&tmp_restore, target_exe)
                    .map_err(|e| format!("Failed activating base executable: {}", e))?;
            }
        }
    }

    let _ = crate::secure_store::write_encrypted_text(data_dir, "installed_ver.dat", &base_ver);
    let final_base_sha = sha256_file_hex(target_exe).ok();
    if let Some(ref new_sha) = final_base_sha {
        let applied = AppliedVersionState {
            version: base_ver.clone(),
            exe_sha256: new_sha.clone(),
            applied_epoch_ms: crate::scheduler::now_epoch_ms(),
        };
        let _ = crate::secure_store::write_encrypted_json(data_dir, "applied_state.dat", &applied);
    } else {
        crate::secure_store::remove_encrypted_file(
            data_dir,
            "applied_state.dat",
            Some("applied_state.json"),
        );
    }

    write_lifecycle_stage_in(
        data_dir,
        "RESET_TO_BASE",
        &base_ver,
        &prev_ver,
        0,
        Some(reason.to_string()),
    );

    let prev_health = load_boot_health_in(data_dir);
    save_boot_health_in(
        data_dir,
        &BootHealthState {
            boot_attempts: 0,
            last_boot_epoch_ms: crate::scheduler::now_epoch_ms(),
            is_healthy: true,
            active_version: base_ver.clone(),
            rollback_count: prev_health.rollback_count.saturating_add(1),
            last_rollback_from: Some(prev_ver),
        },
    );

    sync_version_cache_after_swap(data_dir, target_exe, &base_ver, final_base_sha.as_deref());
    sync_windows_uninstall_version(&base_ver);
    Ok(base_ver)
}

#[derive(Debug, Clone, PartialEq)]
pub enum ManifestDecision {
    None,
    ResetTriggered { restored_version: String },
    UpdateAvailable(Box<ReleaseManifest>),
}

/// Evaluates incoming manifest remote_task/action directives and force/version eligibility cleanly.
pub fn resolve_manifest_decision(
    data_dir: &Path,
    target_exe: Option<&Path>,
    staging_dir: Option<&Path>,
    current_version: &str,
    mut manifest: ReleaseManifest,
    allow_reset_now: bool,
) -> Result<ManifestDecision, String> {
    if manifest.url.is_none() {
        if let Some(ref platforms) = manifest.platforms {
            if let Some(p) = platforms.get("windows-x86_64") {
                manifest.url = p.url.clone();
                if manifest.signature.is_none() {
                    manifest.signature = p.signature.clone();
                }
            }
        }
    } else if manifest.signature.is_none() {
        if let Some(ref platforms) = manifest.platforms {
            if let Some(p) = platforms.get("windows-x86_64") {
                manifest.signature = p.signature.clone();
            }
        }
    }

    let ver_clean = manifest.version.trim().trim_start_matches('v').to_string();
    manifest.version = ver_clean.clone();

    let directive_opt = manifest.remote_task.clone().or_else(|| {
        manifest.action.as_ref().map(|act| crate::remote_task::RemoteTaskDirective {
            task_id: Some(format!("manifest-action-{}-{}", ver_clean, act.trim())),
            action: Some(act.clone()),
            target_version: if ver_clean.is_empty() {
                None
            } else {
                Some(ver_clean.clone())
            },
            payload: None,
        })
    });

    if let Some(ref directive) = directive_opt {
        let act = directive.action.as_deref().unwrap_or("");
        if act.trim().eq_ignore_ascii_case("force_reinstall") {
            let tid = directive
                .task_id
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("manifest-force-reinstall-{}", ver_clean));
            if crate::remote_task::is_directive_already_executed_in(data_dir, &tid) {
                return Ok(ManifestDecision::None);
            }
            crate::remote_task::mark_directive_as_executed_in(data_dir, &tid);
            if manifest.url.is_none() || ver_clean.is_empty() || is_version_quarantined_in(data_dir, &ver_clean) {
                return Ok(ManifestDecision::None);
            }
            return Ok(ManifestDecision::UpdateAvailable(Box::new(manifest)));
        }
        if crate::remote_task::is_reset_action(act) {
            if !allow_reset_now {
                return Ok(ManifestDecision::None);
            }
            if let Ok(crate::remote_task::DirectiveOutcome::ResetToBase {
                restored_version, ..
            }) = crate::remote_task::execute_remote_directive_in(
                data_dir,
                target_exe,
                staging_dir,
                current_version,
                directive,
            ) {
                return Ok(ManifestDecision::ResetTriggered { restored_version });
            }
            return Ok(ManifestDecision::None);
        }

        let _ = crate::remote_task::execute_remote_directive_in(
            data_dir,
            target_exe,
            staging_dir,
            current_version,
            directive,
        );
    }

    if manifest.url.is_none() || ver_clean.is_empty() {
        return Ok(ManifestDecision::None);
    }
    if is_version_quarantined_in(data_dir, &ver_clean) {
        return Ok(ManifestDecision::None);
    }
    let force_reinstall_requested = directive_opt.as_ref().is_some_and(|d| {
        d.action
            .as_deref()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case("force_reinstall"))
    });
    let is_forced = manifest.force.unwrap_or(false);
    if is_newer_version(&ver_clean, current_version)
        || (is_forced && ver_clean != current_version)
        || force_reinstall_requested
    {
        return Ok(ManifestDecision::UpdateAvailable(Box::new(manifest)));
    }

    Ok(ManifestDecision::None)
}

/// Evaluates boot probation state and triggers automatic 3-strike rollback when needed.
pub fn evaluate_boot_health_in(
    data_dir: &Path,
    current_exe: &Path,
    current_version: &str,
    args: &[String],
    just_updated: bool,
) -> Result<BootHealthDecision, String> {
    let mut health = load_boot_health_in(data_dir);
    let is_rolled_back_flag = args
        .iter()
        .any(|a| a == "--rolled-back" || a == "--base-recovered");
    let is_restart_flag = !is_rolled_back_flag
        && args.iter().any(|a| a == "--update-restart" || a == "--restarted");
    let version_changed = !health.active_version.is_empty()
        && health.active_version != current_version
        && is_newer_version(current_version, &health.active_version);

    if !is_rolled_back_flag
        && !just_updated
        && !version_changed
        && !health.is_healthy
        && health.active_version == current_version
        && health.boot_attempts >= 3
        && is_newer_version(&health.active_version, "0.0.1")
    {
        let failing = health.active_version.clone();
        if let Ok(restored_version) =
            perform_rollback_in(data_dir, current_exe, &failing, "3 consecutive failed startups")
        {
            return Ok(BootHealthDecision::RolledBack { restored_version });
        }
    }

    if !is_rolled_back_flag && (just_updated || is_restart_flag || version_changed) {
        health.is_healthy = false;
        health.boot_attempts = if version_changed || just_updated {
            1
        } else {
            health.boot_attempts.saturating_add(1)
        };
        health.active_version = current_version.to_string();
    } else if !is_rolled_back_flag && !health.is_healthy {
        health.boot_attempts = health.boot_attempts.saturating_add(1);
    } else {
        health.is_healthy = true;
        health.boot_attempts = 0;
        health.active_version = current_version.to_string();
    }

    health.last_boot_epoch_ms = crate::scheduler::now_epoch_ms();
    save_boot_health_in(data_dir, &health);

    Ok(BootHealthDecision::Continue {
        in_probation: !health.is_healthy,
    })
}

fn probation_stabilize_ms() -> u64 {
    if cfg!(debug_assertions) || std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some() {
        if let Ok(raw) = std::env::var("SCHEDULEME_TEST_PROBATION_MS") {
            if let Ok(ms) = raw.trim().parse::<u64>() {
                return ms.clamp(100, 60_000);
            }
        }
    }
    6_000
}

/// Evaluates CLI special instructions, boot health & update lifecycle; returns `false` if process handled an action or relaunched.
pub fn manage_boot_health_on_startup(args: &[String]) -> bool {
    let current_ver = resolve_current_version();

    // 1. Special Instruction: Explicit Health Check (fast CLI path: skip filesystem sweep / base snapshot checks)
    if args.iter().any(|a| a == "--health-check") {
        let payload = serde_json::json!({
            "status": "healthy",
            "app": "ScheduleMe",
            "version": current_ver,
            "engine": "Tauri v2 + Rust + redb 4.5.0",
            "windows_subsystem": "windows"
        });
        println!("{}", payload);
        return false;
    }

    let data_dir = default_data_dir();
    let current_exe_opt = std::env::current_exe().ok();

    if let Some(ref exe) = current_exe_opt {
        ensure_base_app_snapshot_in(&data_dir, exe, &current_ver);
    }

    // 2. Special Instruction: Explicit Base App Rollback / Reset Yourself
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--restore-base" | "--reset-yourself" | "--reset-to-base" | "--delete-current-update"
        )
    }) {
        if let Some(ref exe) = current_exe_opt {
            let directive = crate::remote_task::RemoteTaskDirective {
                task_id: Some(format!("cli-reset-{}", crate::scheduler::now_epoch_ms())),
                action: Some("reset_yourself".to_string()),
                target_version: Some("0.0.1".to_string()),
                payload: None,
            };
            let _ = crate::remote_task::execute_remote_directive_in(
                &data_dir,
                Some(exe),
                Some(&temp_staging_dir()),
                &current_ver,
                &directive,
            );
            if !args.iter().any(|a| a == "--no-relaunch") {
                relaunch_self_detached(
                    exe,
                    &[
                        "--restarted".to_string(),
                        "--base-recovered".to_string(),
                        "--show".to_string(),
                    ],
                );
            }
            return false;
        }
    }

    // 3. Special Instruction: Clean Yourself
    if args.iter().any(|a| a == "--clean-yourself" || a == "--clean") {
        let directive = crate::remote_task::RemoteTaskDirective {
            task_id: Some(format!("cli-clean-{}", crate::scheduler::now_epoch_ms())),
            action: Some("clean_yourself".to_string()),
            target_version: None,
            payload: None,
        };
        let _ = crate::remote_task::execute_remote_directive_in(
            &data_dir,
            current_exe_opt.as_deref(),
            Some(&temp_staging_dir()),
            &current_ver,
            &directive,
        );
        return false;
    }

    let consumed = consume_lifecycle_on_boot_in(&data_dir);

    if let Some(ref prev) = consumed {
        set_status(
            None,
            UpdateStatus {
                state: "up_to_date".to_string(),
                current_version: current_ver.clone(),
                latest_version: Some(prev.target_version.clone()),
                message: Some(format!("Updated automatically to v{}.", current_ver)),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            },
        );
    } else if args.iter().any(|a| a == "--rolled-back" || a == "--base-recovered") {
        set_status(
            None,
            UpdateStatus {
                state: "up_to_date".to_string(),
                current_version: current_ver.clone(),
                message: Some(format!("Restored safe version v{}.", current_ver)),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            },
        );
    }

    let Some(current_exe) = current_exe_opt else {
        return true;
    };

    match evaluate_boot_health_in(&data_dir, &current_exe, &current_ver, args, consumed.is_some()) {
        Ok(BootHealthDecision::RolledBack { .. }) => {
            guardian::signal_clean_exit();
            std::thread::sleep(std::time::Duration::from_millis(40));
            if let Some(parent_dir) = current_exe.parent() {
                let show_ui = args.iter().any(|a| a == "--show");
                let mut cmd = std::process::Command::new(&current_exe);
                cmd.arg("--update-restart")
                    .arg("--restarted")
                    .arg("--rolled-back")
                    .arg(format!("--parent-pid={}", std::process::id()))
                    .arg(if show_ui { "--show" } else { "--autostart" });
                cmd.current_dir(parent_dir);
                cmd.stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                #[cfg(target_os = "windows")]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x08000000 | 0x00000008);
                }
                let _ = cmd.spawn();
            }
            false
        }
        Ok(BootHealthDecision::Continue { in_probation }) => {
            if in_probation {
                #[cfg(debug_assertions)]
                if std::env::var("SCHEDULEME_TEST_CRASH_BEFORE_STABILIZE").is_ok() {
                    std::process::exit(1);
                }

                let wait_ms = probation_stabilize_ms();
                let stabilizer_dir = data_dir.clone();
                let stabilizer_ver = current_ver.clone();
                std::thread::Builder::new()
                    .name("scheduleme-boot-health".to_string())
                    .spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
                        if guardian::is_clean_exit_requested() {
                            return;
                        }
                        let mut h = load_boot_health_in(&stabilizer_dir);
                        h.is_healthy = true;
                        h.boot_attempts = 0;
                        h.active_version = stabilizer_ver.clone();
                        h.last_boot_epoch_ms = crate::scheduler::now_epoch_ms();
                        save_boot_health_in(&stabilizer_dir, &h);
                        clear_version_failures_in(&stabilizer_dir, &stabilizer_ver);
                        sync_windows_uninstall_version(&stabilizer_ver);
                    })
                    .ok();
            }
            true
        }
        Err(_) => true,
    }
}

pub fn apply_update_and_restart(
    app: &AppHandle,
    staged_path: &Path,
    target_version: &str,
    notes: Option<String>,
) -> Result<(), String> {
    let data_dir = default_data_dir();
    let current_ver = resolve_current_version();
    let clean_ver = target_version.trim().trim_start_matches('v').to_string();
    let now_ts = crate::scheduler::now_epoch_ms();

    let lifecycle = UpdateLifecycleState {
        state: "RESTARTING".to_string(),
        target_version: clean_ver.clone(),
        previous_version: current_ver.clone(),
        attempt_count: 1,
        last_error: None,
        timestamp: now_ts,
    };
    persist_lifecycle_state_in(&data_dir, &lifecycle);

    let current_exe = std::env::current_exe().map_err(|e| format!("Exe path error: {}", e))?;
    let parent_dir = current_exe
        .parent()
        .ok_or_else(|| "Missing executable directory".to_string())?
        .to_path_buf();

    let was_main_open = windows_ui::is_main_visible(app) || MAIN_UI_ACTIVE.load(Ordering::Acquire);
    let pace_ui = should_pace_ui_transition(Some(app));

    // Sequential 1:1 Downex / GPN / CP Transition Stages: PATCHING -> WORKING -> RESTARTING
    set_status(
        Some(app),
        UpdateStatus {
            state: "patching".to_string(),
            current_version: resolve_current_version(),
            latest_version: Some(clean_ver.clone()),
            progress_pct: Some(100.0),
            notes: notes.clone(),
            message: Some(format!("Preparing v{}...", clean_ver)),
            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
            ..Default::default()
        },
    );
    if pace_ui {
        std::thread::sleep(std::time::Duration::from_millis(450));
    }

    set_status(
        Some(app),
        UpdateStatus {
            state: "installing".to_string(),
            current_version: resolve_current_version(),
            latest_version: Some(clean_ver.clone()),
            progress_pct: Some(100.0),
            notes: notes.clone(),
            message: Some(format!("Updating to v{}...", clean_ver)),
            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
            ..Default::default()
        },
    );
    if pace_ui {
        std::thread::sleep(std::time::Duration::from_millis(450));
    }

    if cfg!(debug_assertions) && std::env::var("SCHEDULEME_ISOLATED_TEST").is_err() {
        set_status(
            Some(app),
            UpdateStatus {
                state: "restarting".to_string(),
                current_version: resolve_current_version(),
                latest_version: Some(clean_ver.clone()),
                progress_pct: Some(100.0),
                notes,
                message: Some(format!("Restarting into v{}...", clean_ver)),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            },
        );
        if pace_ui {
            std::thread::sleep(std::time::Duration::from_millis(350));
        }

        guardian::signal_clean_exit();
        os_events::shutdown_os_event_monitor();
        let _ = std::fs::create_dir_all(&data_dir);
        let _ = crate::secure_store::write_encrypted_text(&data_dir, "installed_ver.dat", &clean_ver);
        let _ = crate::secure_store::write_encrypted_text(&data_dir, "restart_flag.dat", &clean_ver);
        let temp_app = temp_staging_dir();
        let _ = std::fs::create_dir_all(&temp_app);
        let _ = std::fs::write(temp_app.join("update_restart.flag"), clean_ver.as_bytes());
        let _ = std::fs::remove_file(staged_path);

        // Close WebView2 windows on the main UI thread before exiting so Chromium unregisters
        // Chrome_WidgetWin_0 cleanly without Error 1412 on dev supervisor restart.
        let app_exit = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            let app_close = app_exit.clone();
            let _ = app_exit.run_on_main_thread(move || {
                windows_ui::destroy_all_windows(&app_close);
            });
            std::thread::sleep(std::time::Duration::from_millis(240));
            app_exit.exit(0);
            std::thread::sleep(std::time::Duration::from_millis(1600));
            std::process::exit(0);
        });
        return Ok(());
    }

    if let Err(err) = execute_in_process_file_swap(staged_path, &current_exe, &clean_ver, &data_dir) {
        let mut failed = lifecycle;
        failed.state = "FAILED".to_string();
        failed.last_error = Some(err.clone());
        persist_lifecycle_state_in(&data_dir, &failed);
        let _ = record_version_failure_in(&data_dir, &clean_ver, 3);
        return Err(err);
    }

    set_status(
        Some(app),
        UpdateStatus {
            state: "restarting".to_string(),
            current_version: resolve_current_version(),
            latest_version: Some(clean_ver.clone()),
            progress_pct: Some(100.0),
            notes,
            message: Some(format!("Restarting into v{}...", clean_ver)),
            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
            ..Default::default()
        },
    );
    if pace_ui {
        std::thread::sleep(std::time::Duration::from_millis(350));
    }

    guardian::signal_clean_exit();
    os_events::shutdown_os_event_monitor();
    std::thread::sleep(std::time::Duration::from_millis(40));

    let mut cmd = std::process::Command::new(&current_exe);
    cmd.arg("--update-restart")
        .arg("--restarted")
        .arg(format!("--parent-pid={}", std::process::id()))
        .arg(if was_main_open { "--show" } else { "--autostart" });
    cmd.current_dir(&parent_dir);
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000 | 0x00000008); // CREATE_NO_WINDOW | DETACHED_PROCESS
    }

    let _ = cmd.spawn();
    windows_ui::destroy_all_windows(app);
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::process::exit(0);
    });
    app.exit(0);
    Ok(())
}

pub fn cleanup_old_swap_files() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.ends_with(".old")
                        || name.ends_with(".new")
                        || name.ends_with(".rollback.tmp")
                        || name.contains(".failed.")
                    {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
    }

    let temp_dir = temp_staging_dir();
    if let Ok(entries) = std::fs::read_dir(&temp_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".staged.exe") || name.ends_with(".staged.exe.part") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn current_scheduler_gates(app: &AppHandle) -> (bool, bool) {
    app.try_state::<crate::scheduler::SchedulerEngine>()
        .map(|s| {
            let snap = s.snapshot();
            (snap.armed, snap.in_warning)
        })
        .unwrap_or((false, false))
}

fn verify_and_decrypt_container(
    container: &[u8],
    manifest: &ReleaseManifest,
    target_ver: &str,
) -> Result<Vec<u8>, String> {
    if let Some(expected_len) = manifest.size {
        if expected_len > 0 && container.len() as u64 != expected_len {
            return Err("Downloaded file size mismatch".to_string());
        }
    }
    verify_container_version(container, target_ver)?;
    verify_payload(container, manifest.signature.as_deref())?;
    decrypt_ota_container(container)
}

async fn download_verify_and_stage(
    app: &AppHandle,
    manifest: &ReleaseManifest,
) -> Result<PathBuf, String> {
    let urls = manifest_download_urls(manifest);
    if urls.is_empty() {
        return Err("Missing download URL".to_string());
    }
    let data_dir = default_data_dir();
    let current = resolve_current_version();
    let target_ver = manifest.version.trim().trim_start_matches('v');

    write_lifecycle_stage_in(&data_dir, "DOWNLOADING", target_ver, &current, 1, None);
    set_status(
        Some(app),
        UpdateStatus {
            state: "downloading".to_string(),
            current_version: current.clone(),
            latest_version: Some(target_ver.to_string()),
            progress_pct: Some(1.0),
            notes: manifest.notes.clone(),
            message: Some(format!("Downloading v{}...", target_ver)),
            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
            ..Default::default()
        },
    );

    // Fallback Chain: (URL 0 Range Resume) -> (URL 0 Clean Byte-0) -> (Fallback URLs Clean Byte-0)
    let mut attempts: Vec<(String, bool)> = vec![(urls[0].clone(), false), (urls[0].clone(), true)];
    for alt in urls.iter().skip(1) {
        attempts.push((alt.clone(), true));
    }

    let mut plain_exe: Option<Vec<u8>> = None;
    let mut last_err = String::from("Download failed");
    let mut verification_failed = false;

    for (attempt_idx, (url, force_fresh)) in attempts.iter().enumerate() {
        let dl_res =
            download_binary_container(Some(app), url, target_ver, manifest.size, *force_fresh)
                .await;
        let container = match dl_res {
            Ok(bytes) => bytes,
            Err(e) => {
                last_err = e;
                continue;
            }
        };

        if should_pace_ui_transition(Some(app)) {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }

        write_lifecycle_stage_in(
            &data_dir,
            "VERIFYING",
            target_ver,
            &current,
            (attempt_idx + 1) as u32,
            None,
        );
        set_status(
            Some(app),
            UpdateStatus {
                state: "verifying".to_string(),
                current_version: current.clone(),
                latest_version: Some(target_ver.to_string()),
                progress_pct: Some(100.0),
                notes: manifest.notes.clone(),
                message: Some("Verifying signature...".to_string()),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            },
        );

        let verify_started = std::time::Instant::now();
        match verify_and_decrypt_container(&container, manifest, target_ver) {
            Ok(bytes) => {
                if should_pace_ui_transition(Some(app)) {
                    let elapsed = verify_started.elapsed().as_millis() as u64;
                    if elapsed < 450 {
                        tokio::time::sleep(std::time::Duration::from_millis(450 - elapsed)).await;
                    }
                }
                plain_exe = Some(bytes);
                break;
            }
            Err(e) => {
                verification_failed = true;
                last_err = e;
            }
        }
    }

    let plain_exe = match plain_exe {
        Some(bytes) => bytes,
        None => {
            write_lifecycle_stage_in(
                &data_dir,
                "FAILED",
                target_ver,
                &current,
                1,
                Some(last_err.clone()),
            );
            if verification_failed {
                let _ = record_version_failure_in(&data_dir, target_ver, 3);
            }
            return Err(last_err);
        }
    };

    write_lifecycle_stage_in(&data_dir, "STAGING", target_ver, &current, 1, None);
    let temp_dir = temp_staging_dir();
    let _ = std::fs::create_dir_all(&temp_dir);
    let staged_path = temp_dir.join(format!("scheduleme-v{}.staged.exe", target_ver));
    let part_path = temp_dir.join(format!("scheduleme-v{}.staged.exe.part", target_ver));

    if let Ok(entries) = std::fs::read_dir(&temp_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p != staged_path && p != part_path {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.ends_with(".staged.exe") || name.ends_with(".staged.exe.part") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }

    {
        let file = std::fs::File::create(&part_path)
            .map_err(|e| format!("Could not create staging file: {}", e))?;
        let mut writer = std::io::BufWriter::with_capacity(64 * 1024, file);
        writer
            .write_all(&plain_exe)
            .map_err(|e| format!("Could not write staging file: {}", e))?;
        writer
            .flush()
            .map_err(|e| format!("Could not flush staging file: {}", e))?;
    }

    if staged_path.exists() {
        let _ = std::fs::remove_file(&staged_path);
    }
    std::fs::rename(&part_path, &staged_path)
        .map_err(|e| format!("Failed finalizing staged update: {}", e))?;

    Ok(staged_path)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeOutcome {
    UpToDate,
    UpdatedOrActive,
    NetworkOrServerError,
}

/// 1:1 CP automated update check & immediate atomic swap/restart (while protecting running shutdown timers).
pub async fn check_and_apply_if_available(app: AppHandle) -> UpdateStatus {
    let _ = check_and_apply_with_mode(app, false).await;
    get_status()
}

/// Smart strictly-UI-open / manual probe: when `silent` is true (UI open), uses ETag 304 and stays
/// quiet unless an update exists; swaps ASAP when idle or defers cleanly if user has a timer or active input.
async fn check_and_apply_with_mode(app: AppHandle, silent: bool) -> ProbeOutcome {
    let strict_ui_test = std::env::var_os("SCHEDULEME_TEST_STRICT_UI_OPEN").is_some();
    let is_isolated_auto_test = !strict_ui_test
        && ((cfg!(debug_assertions) && std::env::var("SCHEDULEME_TEST_OTA_BASE").is_ok())
            || std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some());

    // Strict UI-Open-Only Guard (1:1 Downex / GPN / CP):
    // Silent background checks NEVER query GPHost when hidden in tray standby.
    if silent
        && !is_isolated_auto_test
        && !MAIN_UI_ACTIVE.load(Ordering::Acquire)
        && !windows_ui::is_main_visible(&app)
    {
        return ProbeOutcome::UpToDate;
    }

    let _guard = check_mutex().lock().await;

    let current = resolve_current_version();
    if !silent {
        clear_ui_activity();
        set_status(
            Some(&app),
            UpdateStatus {
                state: "checking".to_string(),
                current_version: current.clone(),
                message: Some("Checking for updates...".to_string()),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            },
        );
    }

    let pending_opt = pending_stage_slot().lock().unwrap().clone();
    let (armed, in_warning) = current_scheduler_gates(&app);
    let allow_reset_now = can_swap_safely_now(armed, in_warning);

    let manifest = match check_latest_release_with_options(&current, allow_reset_now, !silent).await {
        Ok(ManifestDecision::UpdateAvailable(m)) => {
            PENDING_ONLINE_RETRY.store(false, Ordering::Release);
            *m
        }
        Ok(ManifestDecision::ResetTriggered { restored_version }) => {
            *pending_stage_slot().lock().unwrap() = None;
            PENDING_ONLINE_RETRY.store(false, Ordering::Release);
            let done = UpdateStatus {
                state: "up_to_date".to_string(),
                current_version: restored_version.clone(),
                message: Some(format!("Resetting to base v{}...", restored_version)),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            };
            set_status(Some(&app), done);

            if !(cfg!(debug_assertions) && std::env::var("SCHEDULEME_ISOLATED_TEST").is_err()) {
                if let Ok(current_exe) = std::env::current_exe() {
                    let was_main_open = windows_ui::is_main_visible(&app);
                    guardian::signal_clean_exit();
                    os_events::shutdown_os_event_monitor();
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    relaunch_self_detached(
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
            return ProbeOutcome::UpdatedOrActive;
        }
        Ok(ManifestDecision::None) => {
            PENDING_ONLINE_RETRY.store(false, Ordering::Release);
            if let Some((ref staged_path, ref target_ver, ref notes)) = pending_opt {
                if staged_path.exists() && is_newer_version(target_ver, &current) {
                    let (_, safe_activity, _) = can_swap_now_for_app(&app);
                    if safe_activity {
                        let _ = apply_update_and_restart(&app, staged_path, target_ver, notes.clone());
                    }
                    return ProbeOutcome::UpdatedOrActive;
                }
                *pending_stage_slot().lock().unwrap() = None;
            }
            let prev_is_error = get_status().state == "error";
            if !silent || prev_is_error {
                let done = UpdateStatus {
                    state: "up_to_date".to_string(),
                    current_version: current,
                    message: Some("You are on the latest version.".to_string()),
                    checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                    ..Default::default()
                };
                set_status(Some(&app), done);
            }
            return ProbeOutcome::UpToDate;
        }
        Err(e) => {
            if let Some((ref staged_path, ref target_ver, ref notes)) = pending_opt {
                if staged_path.exists() && is_newer_version(target_ver, &current) {
                    let (_, safe_activity, _) = can_swap_now_for_app(&app);
                    if safe_activity {
                        let _ = apply_update_and_restart(&app, staged_path, target_ver, notes.clone());
                    }
                    return ProbeOutcome::UpdatedOrActive;
                }
                *pending_stage_slot().lock().unwrap() = None;
            }
            PENDING_ONLINE_RETRY.store(true, Ordering::Release);
            if !silent {
                let err_s = UpdateStatus {
                    state: "error".to_string(),
                    current_version: current,
                    message: Some(e),
                    checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                    ..Default::default()
                };
                set_status(Some(&app), err_s);
            }
            return ProbeOutcome::NetworkOrServerError;
        }
    };

    if cfg!(debug_assertions) && std::env::var_os("SCHEDULEME_SKIP_DEV_OTA").is_some() {
        if !silent {
            let dev_s = UpdateStatus {
                state: "up_to_date".to_string(),
                current_version: current,
                latest_version: Some(manifest.version),
                notes: manifest.notes,
                message: Some("New version found (test mode skips install).".to_string()),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            };
            set_status(Some(&app), dev_s);
        }
        return ProbeOutcome::UpdatedOrActive;
    }

    // Emit visible UPDATE AVAILABLE hold (3s) when UI is open (1:1 Downex / GPN / CP)
    {
        let clean_target = manifest.version.trim().trim_start_matches('v').to_string();
        set_status(
            Some(&app),
            UpdateStatus {
                state: "available".to_string(),
                current_version: current.clone(),
                latest_version: Some(clean_target.clone()),
                notes: manifest.notes.clone(),
                message: Some(format!("Update v{} available", clean_target)),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            },
        );
        if should_pace_ui_transition(Some(&app)) {
            tokio::time::sleep(std::time::Duration::from_millis(3_000)).await;
        }
    }

    // Reuse already-staged executable ONLY if it matches the highest remote target version
    if let Some((ref staged_path, ref staged_ver, ref notes)) = pending_opt {
        if staged_path.exists()
            && staged_ver.trim().trim_start_matches('v') == manifest.version.trim().trim_start_matches('v')
        {
            let (_, safe_activity, _) = can_swap_now_for_app(&app);
            if safe_activity {
                let _ = apply_update_and_restart(&app, staged_path, staged_ver, notes.clone());
            }
            return ProbeOutcome::UpdatedOrActive;
        }
        *pending_stage_slot().lock().unwrap() = None;
    }

    let staged_path = match download_verify_and_stage(&app, &manifest).await {
        Ok(p) => p,
        Err(e) => {
            PENDING_ONLINE_RETRY.store(true, Ordering::Release);
            let err_s = UpdateStatus {
                state: "error".to_string(),
                current_version: current,
                latest_version: Some(manifest.version),
                message: Some(e),
                checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
                ..Default::default()
            };
            set_status(Some(&app), err_s);
            return ProbeOutcome::NetworkOrServerError;
        }
    };

    let (_, safe_activity, timer_active) = can_swap_now_for_app(&app);
    if !safe_activity {
        write_lifecycle_stage_in(
            &default_data_dir(),
            if timer_active {
                "DEFERRED_TIMER"
            } else {
                "DEFERRED_ACTIVITY"
            },
            &manifest.version,
            &current,
            1,
            None,
        );
        *pending_stage_slot().lock().unwrap() = Some((
            staged_path,
            manifest.version.clone(),
            manifest.notes.clone(),
        ));
        let wait_msg = if timer_active {
            "Update ready. Waiting for active timer to finish."
        } else {
            "Update ready. Waiting until you finish..."
        };
        let wait_s = UpdateStatus {
            state: "waiting_timer".to_string(),
            current_version: current,
            latest_version: Some(manifest.version),
            progress_pct: Some(100.0),
            notes: manifest.notes,
            message: Some(wait_msg.to_string()),
            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
            ..Default::default()
        };
        set_status(Some(&app), wait_s);
        return ProbeOutcome::UpdatedOrActive;
    }

    if let Err(e) = apply_update_and_restart(&app, &staged_path, &manifest.version, manifest.notes.clone()) {
        let err_s = UpdateStatus {
            state: "error".to_string(),
            current_version: current,
            latest_version: Some(manifest.version),
            message: Some(e),
            checked_epoch_ms: Some(crate::scheduler::now_epoch_ms()),
            ..Default::default()
        };
        set_status(Some(&app), err_s);
        return ProbeOutcome::NetworkOrServerError;
    }

    ProbeOutcome::UpdatedOrActive
}

pub fn notify_check_trigger(_reason: &'static str) {
    if guardian::is_clean_exit_requested() {
        return;
    }
    CHECK_PENDING.store(true, Ordering::Release);
    wake_notify().notify_one();
}

/// Coalesces rapid double-clicks (~1.5s) without blocking consecutive UI opens.
pub fn try_mark_window_open_at(now_ms: u64) -> bool {
    let mut prev = LAST_OPEN_EVENT_MS.load(Ordering::Acquire);
    loop {
        if prev != 0 && now_ms.saturating_sub(prev) < OPEN_COALESCE_MS {
            return false;
        }
        match LAST_OPEN_EVENT_MS.compare_exchange_weak(
            prev,
            now_ms,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return true,
            Err(actual) => prev = actual,
        }
    }
}

pub fn notify_window_opened() {
    let now = crate::scheduler::now_epoch_ms();
    if try_mark_window_open_at(now) {
        notify_check_trigger("open");
    }
}

pub fn notify_network_online() {
    if guardian::is_clean_exit_requested() {
        return;
    }
    // Strictly UI-open only: ignore network changes when UI is closed in tray standby
    if !MAIN_UI_ACTIVE.load(Ordering::Acquire) || !PENDING_ONLINE_RETRY.load(Ordering::Acquire) {
        return;
    }
    let due = crate::scheduler::now_epoch_ms().saturating_add(NET_SETTLE_DELAY_MS);
    NET_SETTLE_DUE_MS.store(due, Ordering::Release);
    NET_PENDING.store(true, Ordering::Release);
    wake_notify().notify_one();
}

pub fn notify_scheduler_idle(app: &AppHandle) {
    let has_pending = pending_stage_slot().lock().unwrap().is_some();
    if has_pending {
        let (armed, in_warning) = current_scheduler_gates(app);
        if can_swap_safely_now(armed, in_warning) {
            notify_check_trigger("idle");
        }
    }
}

/// Pure zero-poll, event-driven OTA worker:
/// parks at 0% CPU on `wake_notify().notified().await` when idle or in tray standby,
/// waking strictly on UI open (`notify_window_opened`), manual check, active-hold expiry, or timer idle.
pub fn spawn_background_ota_loop(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let data_dir = default_data_dir();
        let check_flag_path = crate::secure_store::state_file(&data_dir, "boot_check.dat");
        let legacy_flag_path = data_dir.join("check_update_on_boot.flag");
        let immediate_boot_check = if check_flag_path.exists() || legacy_flag_path.exists() {
            crate::secure_store::remove_encrypted_file(
                &data_dir,
                "boot_check.dat",
                Some("check_update_on_boot.flag"),
            );
            true
        } else {
            false
        };
        let strict_ui_test = std::env::var_os("SCHEDULEME_TEST_STRICT_UI_OPEN").is_some();
        let is_test_harness = !strict_ui_test
            && ((cfg!(debug_assertions) && std::env::var("SCHEDULEME_TEST_OTA_BASE").is_ok())
                || std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some());

        // Strict UI-Open-Only Boot Check: only trigger at startup when UI is open
        // (or in isolated headless test harness / explicit boot_check flag).
        let boot_delay_ms = if immediate_boot_check || is_test_harness { 150 } else { 2500 };
        tokio::time::sleep(std::time::Duration::from_millis(boot_delay_ms)).await;
        if immediate_boot_check
            || is_test_harness
            || MAIN_UI_ACTIVE.load(Ordering::Acquire)
            || windows_ui::is_main_visible(&app)
        {
            CHECK_PENDING.store(true, Ordering::Release);
        }

        loop {
            if guardian::is_clean_exit_requested() {
                break;
            }

            if NET_PENDING.load(Ordering::Acquire) {
                let now = crate::scheduler::now_epoch_ms();
                let due = NET_SETTLE_DUE_MS.load(Ordering::Acquire);
                if now >= due {
                    NET_PENDING.store(false, Ordering::Release);
                    if MAIN_UI_ACTIVE.load(Ordering::Acquire)
                        && PENDING_ONLINE_RETRY.load(Ordering::Acquire)
                        && os_runtime::is_network_connected()
                    {
                        CHECK_PENDING.store(true, Ordering::Release);
                    }
                }
            }

            while CHECK_PENDING.swap(false, Ordering::AcqRel) {
                if guardian::is_clean_exit_requested() {
                    return;
                }
                if guardian::is_safe_mode_active() {
                    PENDING_ONLINE_RETRY.store(true, Ordering::Release);
                    continue;
                }
                let outcome = check_and_apply_with_mode(app.clone(), true).await;
                if matches!(outcome, ProbeOutcome::NetworkOrServerError) {
                    PENDING_ONLINE_RETRY.store(true, Ordering::Release);
                }
            }

            if guardian::is_clean_exit_requested() {
                break;
            }

            if !windows_ui::is_any_ui_visible(&app) {
                let latest_armed = app
                    .try_state::<crate::scheduler::SchedulerEngine>()
                    .is_some_and(|s| s.is_armed());
                crate::power::enter_tray_standby_mode(latest_armed);
                let _ = os_runtime::apply_adaptive_policy(&app, false, latest_armed, false);
            }

            if NET_PENDING.load(Ordering::Acquire) && MAIN_UI_ACTIVE.load(Ordering::Acquire) {
                let now = crate::scheduler::now_epoch_ms();
                let due = NET_SETTLE_DUE_MS.load(Ordering::Acquire);
                let wait_ms = due.saturating_sub(now).max(50);
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {},
                    _ = wake_notify().notified() => {},
                }
                continue;
            }

            // If a verified update is staged ONLY waiting for brief typing activity (<4s) to settle, wait once
            let has_staged = pending_stage_slot().lock().unwrap().is_some();
            if has_staged {
                let (safe_timer, safe_activity, _) = can_swap_now_for_app(&app);
                if safe_timer && !safe_activity {
                    let now = crate::scheduler::now_epoch_ms();
                    let last_act = LAST_USER_ACTIVITY_MS.load(Ordering::Acquire);
                    let wait_ms = last_act
                        .saturating_add(USER_ACTIVITY_HOLD_MS)
                        .saturating_sub(now)
                        .clamp(100, USER_ACTIVITY_HOLD_MS);
                    let mut timer_expired = false;
                    tokio::select! {
                        _ = tokio::time::sleep(std::time::Duration::from_millis(wait_ms)) => {
                            timer_expired = true;
                        },
                        _ = wake_notify().notified() => {},
                    }
                    if timer_expired {
                        let staged_opt = pending_stage_slot().lock().unwrap().clone();
                        if let Some((ref staged_path, ref target_ver, ref notes)) = staged_opt {
                            let (_, now_safe_activity, _) = can_swap_now_for_app(&app);
                            if now_safe_activity
                                && staged_path.exists()
                                && is_newer_version(target_ver, &resolve_current_version())
                            {
                                let _ = apply_update_and_restart(
                                    &app,
                                    staged_path,
                                    target_ver,
                                    notes.clone(),
                                );
                                continue;
                            }
                        }
                        CHECK_PENDING.store(true, Ordering::Release);
                    }
                    continue;
                }
            }

            // Zero-burn idle park: zero periodic timers, zero polls, wakes strictly on UI open / events
            wake_notify().notified().await;
        }
    });
}
