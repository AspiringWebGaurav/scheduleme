use crate::db::{default_data_dir, FocusConfig, FocusProfile};
use crate::os_runtime;
use crate::secure_store;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

const FOCUS_STATE_FILE: &str = "focus_state.dat";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunningAppInfo {
    pub exe_name: String,
    pub display_name: String,
    pub pid_count: u32,
    #[serde(default)]
    pub is_running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct FocusLiveStats {
    pub active: bool,
    pub profile: FocusProfile,
    pub allowed_apps: Vec<String>,
    pub muted_audio_count: usize,
    pub throttled_process_count: usize,
    pub boosted_process_count: usize,
    pub notifications_silenced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SavedProcessState {
    pid: u32,
    exe_name: String,
    prev_priority_class: u32,
    boosted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct MutedAudioSession {
    pid: u32,
    exe_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SavedDndState {
    modified: bool,
    prev_toasts_enabled: Option<u32>,
    prev_push_enabled: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct FocusRestoreSnapshot {
    active: bool,
    config: FocusConfig,
    saved_processes: Vec<SavedProcessState>,
    muted_audio: Vec<MutedAudioSession>,
    dnd: SavedDndState,
}

static FOCUS_STATS: OnceLock<Mutex<FocusLiveStats>> = OnceLock::new();

fn stats_slot() -> &'static Mutex<FocusLiveStats> {
    FOCUS_STATS.get_or_init(|| Mutex::new(FocusLiveStats::default()))
}

pub fn get_live_stats() -> FocusLiveStats {
    stats_slot().lock().unwrap().clone()
}

pub fn normalize_exe_name(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.ends_with(".exe") {
        trimmed
    } else {
        format!("{}.exe", trimmed)
    }
}

pub fn friendly_app_name(exe_name: &str) -> String {
    let lower = normalize_exe_name(exe_name);
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "brave" => "Brave".to_string(),
        "chrome" => "Google Chrome".to_string(),
        "msedge" => "Microsoft Edge".to_string(),
        "firefox" => "Firefox".to_string(),
        "opera" => "Opera".to_string(),
        "vivaldi" => "Vivaldi".to_string(),
        "code" => "VS Code".to_string(),
        "antigravity" | "antigravity ide" => "Antigravity".to_string(),
        "vlc" => "VLC".to_string(),
        "obs64" | "obs32" => "OBS Studio".to_string(),
        "notepad++" => "Notepad++".to_string(),
        "spotify" => "Spotify".to_string(),
        "discord" => "Discord".to_string(),
        "whatsapp" | "whatsapp.root" => "WhatsApp".to_string(),
        "telegram" => "Telegram".to_string(),
        "slack" => "Slack".to_string(),
        "notion" => "Notion".to_string(),
        "obsidian" => "Obsidian".to_string(),
        "winword" => "Word".to_string(),
        "excel" => "Excel".to_string(),
        "powerpnt" => "PowerPoint".to_string(),
        "ms-teams" | "teams" => "Teams".to_string(),
        "zoom" => "Zoom".to_string(),
        "steam" => "Steam".to_string(),
        "notepad" => "Notepad".to_string(),
        "windowsterminal" | "wt" => "Terminal".to_string(),
        _ => {
            let clean_stem = stem
                .strip_suffix("-gui")
                .or_else(|| stem.strip_suffix("_gui"))
                .unwrap_or(stem)
                .replace(['_', '-'], " ");
            clean_stem
                .split_whitespace()
                .map(|word| {
                    let mut chars = word.chars();
                    match chars.next() {
                        None => String::new(),
                        Some(first) => {
                            let mut out = first.to_uppercase().to_string();
                            out.push_str(chars.as_str());
                            out
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
    }
}

fn is_ignored_installed_helper(exe_name: &str, display_name: &str) -> bool {
    let exe_l = exe_name.to_ascii_lowercase();
    let name_l = display_name.to_ascii_lowercase();
    if is_protected_system_exe(&exe_l) {
        return true;
    }
    let bad_exe_parts = [
        "unins",
        "uninstall",
        "setup",
        "installer",
        "updater",
        "crashpad",
        "crashreport",
        "redist",
        "msiexec",
        "cmd.exe",
        "powershell",
        "pwsh",
        "conhost",
        "helper",
        "elevat",
        "maint",
        "repair",
    ];
    if bad_exe_parts.iter().any(|p| exe_l.contains(p)) {
        return true;
    }
    let bad_name_parts = [
        "redistributable",
        "sdk",
        "runtime",
        "update for",
        "driver package",
    ];
    bad_name_parts.iter().any(|p| name_l.contains(p))
}

#[cfg(target_os = "windows")]
fn collect_registry_installed_apps() -> BTreeMap<String, RunningAppInfo> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    let mut map: BTreeMap<String, RunningAppInfo> = BTreeMap::new();

    let mut insert_app = |raw_exe: &str, raw_name: Option<&str>| {
        let exe = normalize_exe_name(raw_exe);
        if exe.is_empty() || !exe.ends_with(".exe") {
            return;
        }
        let disp = raw_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                // Keep clean short app title (strip version noise like " (x64)" when helpful)
                s.split(" (").next().unwrap_or(s).trim().to_string()
            })
            .unwrap_or_else(|| friendly_app_name(&exe));

        if is_ignored_installed_helper(&exe, &disp) {
            return;
        }

        map.entry(exe.clone()).or_insert_with(|| RunningAppInfo {
            exe_name: exe,
            display_name: disp,
            pid_count: 0,
            is_running: false,
        });
    };

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    // 1. Registered App Paths (HKLM & HKCU)
    for root in [&hklm, &hkcu] {
        if let Ok(app_paths) =
            root.open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\App Paths", KEY_READ)
        {
            for sub_name in app_paths.enum_keys().flatten() {
                if !sub_name.to_ascii_lowercase().ends_with(".exe") {
                    continue;
                }
                let exe_path_ok = app_paths
                    .open_subkey_with_flags(&sub_name, KEY_READ)
                    .ok()
                    .and_then(|sk| sk.get_value::<String, _>("").ok())
                    .map(|p| !p.trim().is_empty())
                    .unwrap_or(false);
                if exe_path_ok {
                    let clean_name = friendly_app_name(&sub_name);
                    insert_app(&sub_name, Some(&clean_name));
                }
            }
        }
    }

    // 2. Installed Desktop Applications via Uninstall DisplayIcon / DisplayName
    let uninstall_paths = [
        (
            &hklm,
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            &hklm,
            r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            &hkcu,
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
    ];

    for (root, path) in uninstall_paths {
        if let Ok(uninst) = root.open_subkey_with_flags(path, KEY_READ) {
            for key_name in uninst.enum_keys().flatten() {
                let Ok(sk) = uninst.open_subkey_with_flags(&key_name, KEY_READ) else {
                    continue;
                };
                let Ok(display_name) = sk.get_value::<String, _>("DisplayName") else {
                    continue;
                };
                let Ok(icon_raw) = sk.get_value::<String, _>("DisplayIcon") else {
                    continue;
                };
                // Strip icon index suffix like ",0" or ",-101" and surrounding quotes
                let clean_path = icon_raw
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"');
                if clean_path.to_ascii_lowercase().ends_with(".exe") {
                    insert_app(clean_path, Some(&display_name));
                }
            }
        }
    }

    map
}

/// Core Windows shell, graphics, audio, input, and antivirus processes that Focus Mode MUST NEVER throttle or mute.
pub fn is_protected_system_exe(exe_name: &str) -> bool {
    let lower = normalize_exe_name(exe_name);
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(
        stem,
        "" | "system"
            | "registry"
            | "idle"
            | "smss"
            | "csrss"
            | "wininit"
            | "services"
            | "lsass"
            | "lsaiso"
            | "winlogon"
            | "svchost"
            | "dwm"
            | "fontdrvhost"
            | "sihost"
            | "explorer"
            | "shellhost"
            | "shellexperiencehost"
            | "startmenuexperiencehost"
            | "searchhost"
            | "searchindexer"
            | "searchapp"
            | "lockapp"
            | "textinputhost"
            | "ctfmon"
            | "credentialuibroker"
            | "consent"
            | "taskmgr"
            | "runtimebroker"
            | "applicationframehost"
            | "systemsettings"
            | "audiodg"
            | "conhost"
            | "openconsole"
            | "spoolsv"
            | "dashost"
            | "dllhost"
            | "wudfhost"
            | "mousocoreworker"
            | "tiworker"
            | "trustedinstaller"
            | "wlms"
            | "WmiPrvSE"
            | "wmiprvse"
            | "msmpeng"
            | "nissrv"
            | "securityhealthservice"
            | "securityhealthsystray"
            | "smartscreen"
            | "nvcontainer"
            | "nvdisplay.container"
            | "nvtelemetrycontainer"
            | "igfxcuiservice"
            | "igfxem"
            | "radeonsoftware"
            | "amdrsserv"
            | "rtkauduservice64"
            | "rtkauduservice"
            | "scheduleme"
            | "msedgewebview2"
    )
}

fn is_focus_sandbox_mode() -> bool {
    cfg!(test)
        || std::env::var_os("SCHEDULEME_ISOLATED_TEST").is_some()
        || std::env::var_os("SCHEDULEME_FOCUS_DRY_RUN").is_some()
}

/// Evaluates whether a PID with executable `exe_name` is an allowed Focus app (`Boost`), protected (`Skip`), or background (`Throttle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusProcessRole {
    ProtectedSkip,
    AllowedBoost,
    BackgroundThrottle,
}

pub fn classify_process_for_focus(exe_name: &str, allowed_set: &HashSet<String>) -> FocusProcessRole {
    let norm = normalize_exe_name(exe_name);
    if norm.is_empty() || is_protected_system_exe(&norm) {
        return FocusProcessRole::ProtectedSkip;
    }
    if allowed_set.contains(&norm) {
        return FocusProcessRole::AllowedBoost;
    }
    FocusProcessRole::BackgroundThrottle
}

#[cfg(target_os = "windows")]
fn query_pid_exe_name(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid <= 4 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }

    let mut buf = [0u16; 520];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok == 0 || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    let norm = normalize_exe_name(&full);
    if norm.is_empty() {
        None
    } else {
        Some(norm)
    }
}

#[cfg(target_os = "windows")]
pub fn list_running_focus_apps() -> Vec<RunningAppInfo> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
    };

    let self_session = os_runtime::current_session_id();
    let self_pid = std::process::id();

    let mut apps = collect_registry_installed_apps();

    struct ScanCtx {
        self_session: u32,
        self_pid: u32,
        visible_exes: HashSet<String>,
        seen_pids: HashSet<u32>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if IsWindowVisible(hwnd) == 0 || GetWindowTextLengthW(hwnd) <= 0 {
            return 1;
        }
        let ctx = &mut *(lparam as *mut ScanCtx);
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, &mut pid);
        if pid <= 4 || pid == ctx.self_pid || !ctx.seen_pids.insert(pid) {
            return 1;
        }
        let mut sid = u32::MAX;
        if ProcessIdToSessionId(pid, &mut sid) == 0 || sid != ctx.self_session {
            return 1;
        }
        if let Some(exe) = query_pid_exe_name(pid) {
            if !is_protected_system_exe(&exe) {
                ctx.visible_exes.insert(exe);
            }
        }
        1
    }

    let mut ctx = ScanCtx {
        self_session,
        self_pid,
        visible_exes: HashSet::new(),
        seen_pids: HashSet::new(),
    };

    unsafe {
        let _ = EnumWindows(Some(enum_cb), &mut ctx as *mut ScanCtx as isize);
    }

    for exe in &ctx.visible_exes {
        apps.entry(exe.clone())
            .and_modify(|entry| entry.is_running = true)
            .or_insert_with(|| RunningAppInfo {
                display_name: friendly_app_name(exe),
                pid_count: 1,
                exe_name: exe.clone(),
                is_running: true,
            });
    }

    // Also detect any non-system app holding an active playback audio session (e.g. minimized player)
    unsafe {
        win_audio::with_audio_sessions(|pid, _vol| {
            if pid == self_pid {
                return;
            }
            if let Some(exe) = query_pid_exe_name(pid) {
                if !is_protected_system_exe(&exe) && !is_ignored_installed_helper(&exe, "") {
                    apps.entry(exe.clone())
                        .and_modify(|entry| entry.is_running = true)
                        .or_insert_with(|| RunningAppInfo {
                            display_name: friendly_app_name(&exe),
                            pid_count: 1,
                            exe_name: exe,
                            is_running: true,
                        });
                }
            }
        });
    }

    // Match running session PIDs against visible + installed apps (catches tray apps + counts workers)
    {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };

        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if !snap.is_null() && snap != INVALID_HANDLE_VALUE {
            let mut pe: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
            pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = unsafe { Process32FirstW(snap, &mut pe) };
            while ok != 0 {
                let cur_pid = pe.th32ProcessID;
                if cur_pid > 4 && cur_pid != self_pid {
                    let len = pe
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(pe.szExeFile.len());
                    let exe = normalize_exe_name(&String::from_utf16_lossy(&pe.szExeFile[..len]));
                    if let Some(entry) = apps.get_mut(&exe) {
                        let mut sid = u32::MAX;
                        if unsafe { ProcessIdToSessionId(cur_pid, &mut sid) != 0 }
                            && sid == self_session
                        {
                            entry.is_running = true;
                            entry.pid_count += 1;
                        }
                    }
                }
                ok = unsafe { Process32NextW(snap, &mut pe) };
            }
            unsafe {
                let _ = CloseHandle(snap);
            }
        }
    }

    let mut list: Vec<RunningAppInfo> = apps.into_values().collect();
    list.sort_by(|a, b| {
        b.is_running
            .cmp(&a.is_running)
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });
    list
}

#[cfg(not(target_os = "windows"))]
pub fn list_running_focus_apps() -> Vec<RunningAppInfo> {
    Vec::new()
}

#[cfg(target_os = "windows")]
mod win_dnd {
    use super::SavedDndState;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};
    use winreg::RegKey;

    const NOTIF_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
    const TOAST_VALUE: &str = "NOC_GLOBAL_SETTING_TOASTS_ENABLED";
    const PUSH_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\PushNotifications";
    const PUSH_VALUE: &str = "ToastEnabled";

    fn read_opt_dword(subkey: &str, name: &str) -> Option<u32> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.open_subkey_with_flags(subkey, KEY_READ)
            .ok()
            .and_then(|k| k.get_value::<u32, _>(name).ok())
    }

    fn write_opt_dword(subkey: &str, name: &str, val: Option<u32>) {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        match val {
            Some(v) => {
                if let Ok((key, _)) = hkcu.create_subkey_with_flags(subkey, KEY_SET_VALUE) {
                    let _ = key.set_value(name, &v);
                }
            }
            None => {
                if let Ok(key) = hkcu.open_subkey_with_flags(subkey, KEY_SET_VALUE) {
                    let _ = key.delete_value(name);
                }
            }
        }
    }

    pub fn enable_silence(prev: &mut SavedDndState) -> bool {
        if !prev.modified {
            prev.prev_toasts_enabled = read_opt_dword(NOTIF_SETTINGS, TOAST_VALUE);
            prev.prev_push_enabled = read_opt_dword(PUSH_SETTINGS, PUSH_VALUE);
            prev.modified = true;
        }
        write_opt_dword(NOTIF_SETTINGS, TOAST_VALUE, Some(0));
        write_opt_dword(PUSH_SETTINGS, PUSH_VALUE, Some(0));
        true
    }

    pub fn restore_silence(saved: &SavedDndState) {
        if !saved.modified {
            return;
        }
        write_opt_dword(NOTIF_SETTINGS, TOAST_VALUE, saved.prev_toasts_enabled);
        write_opt_dword(PUSH_SETTINGS, PUSH_VALUE, saved.prev_push_enabled);
    }
}

#[cfg(target_os = "windows")]
mod win_proc {
    use super::{
        classify_process_for_focus, is_protected_system_exe, normalize_exe_name, FocusProcessRole,
        FocusProfile, SavedProcessState,
    };
    use crate::os_runtime;
    use std::collections::{HashMap, HashSet};
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS,
        BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SET_INFORMATION,
    };

    #[repr(C)]
    struct ProcessPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }

    extern "system" {
        fn SetProcessInformation(
            h_process: HANDLE,
            process_information_class: i32,
            process_information: *const std::ffi::c_void,
            process_information_size: u32,
        ) -> i32;
    }

    fn apply_eco_qos(handle: HANDLE, enable: Option<bool>) {
        // enable = Some(true) -> Force EcoQoS ON; Some(false) -> Force EcoQoS OFF (boost); None -> Restore Windows auto policy
        let state = match enable {
            Some(true) => ProcessPowerThrottlingState {
                version: 1,
                control_mask: 0x1 | 0x4,
                state_mask: 0x1 | 0x4,
            },
            Some(false) => ProcessPowerThrottlingState {
                version: 1,
                control_mask: 0x1,
                state_mask: 0,
            },
            None => ProcessPowerThrottlingState {
                version: 1,
                control_mask: 0,
                state_mask: 0,
            },
        };

        unsafe {
            if SetProcessInformation(
                handle,
                4,
                &state as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<ProcessPowerThrottlingState>() as u32,
            ) == 0
                && enable == Some(true)
            {
                let legacy = ProcessPowerThrottlingState {
                    version: 1,
                    control_mask: 0x1,
                    state_mask: 0x1,
                };
                let _ = SetProcessInformation(
                    handle,
                    4,
                    &legacy as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<ProcessPowerThrottlingState>() as u32,
                );
            }
        }
    }

    pub(crate) fn apply_role_to_pid(
        cur_pid: u32,
        exe: &str,
        role: FocusProcessRole,
        profile: FocusProfile,
        saved: &mut Vec<SavedProcessState>,
        known_pids: &mut HashMap<u32, usize>,
    ) -> (usize, usize) {
        let access = PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION;
        let h = unsafe { OpenProcess(access, FALSE, cur_pid) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return (0, 0);
        }

        let prev_prio = unsafe { GetPriorityClass(h) };
        let entry_idx = known_pids.get(&cur_pid).copied();
        let same_tracked = entry_idx
            .map(|idx| saved[idx].exe_name == exe)
            .unwrap_or(false);

        let is_boost = role == FocusProcessRole::AllowedBoost;
        if let Some(idx) = entry_idx.filter(|_| same_tracked) {
            saved[idx].boosted = is_boost;
        } else if prev_prio != 0 {
            let new_idx = saved.len();
            saved.push(SavedProcessState {
                pid: cur_pid,
                exe_name: exe.to_string(),
                prev_priority_class: prev_prio,
                boosted: is_boost,
            });
            known_pids.insert(cur_pid, new_idx);
        }

        let mut counts = (0usize, 0usize);
        match role {
            FocusProcessRole::AllowedBoost => {
                apply_eco_qos(h, Some(false));
                if profile == FocusProfile::Watch {
                    unsafe {
                        let _ = SetPriorityClass(h, ABOVE_NORMAL_PRIORITY_CLASS);
                    }
                }
                counts.1 = 1;
            }
            FocusProcessRole::BackgroundThrottle => {
                let target_prio = match profile {
                    FocusProfile::Battery => IDLE_PRIORITY_CLASS,
                    FocusProfile::Watch => BELOW_NORMAL_PRIORITY_CLASS,
                };
                apply_eco_qos(h, Some(true));
                unsafe {
                    let _ = SetPriorityClass(h, target_prio);
                    let _ = K32EmptyWorkingSet(h);
                }
                counts.0 = 1;
            }
            FocusProcessRole::ProtectedSkip => {}
        }

        unsafe {
            let _ = CloseHandle(h);
        }
        counts
    }

    pub fn enforce_session_processes(
        allowed_set: &HashSet<String>,
        profile: FocusProfile,
        throttle_others: bool,
        saved: &mut Vec<SavedProcessState>,
    ) -> (usize, usize) {
        let self_session = os_runtime::current_session_id();
        let self_pid = std::process::id();
        let mut known_pids: HashMap<u32, usize> = saved
            .iter()
            .enumerate()
            .map(|(i, s)| (s.pid, i))
            .collect();

        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return (0, 0);
        }

        let mut pe: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = unsafe { Process32FirstW(snap, &mut pe) };
        let mut throttled_count = 0usize;
        let mut boosted_count = 0usize;

        while ok != 0 {
            let cur_pid = pe.th32ProcessID;
            if cur_pid > 4 && cur_pid != self_pid {
                let len = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let exe = normalize_exe_name(&String::from_utf16_lossy(&pe.szExeFile[..len]));
                let role = classify_process_for_focus(&exe, allowed_set);

                let should_touch = match role {
                    FocusProcessRole::ProtectedSkip => false,
                    FocusProcessRole::AllowedBoost => true,
                    FocusProcessRole::BackgroundThrottle => throttle_others,
                };

                if should_touch {
                    let mut sid = u32::MAX;
                    let same_session = unsafe { ProcessIdToSessionId(cur_pid, &mut sid) != 0 }
                        && sid == self_session;
                    if same_session {
                        let (t, b) = apply_role_to_pid(
                            cur_pid,
                            &exe,
                            role,
                            profile,
                            saved,
                            &mut known_pids,
                        );
                        throttled_count += t;
                        boosted_count += b;
                    }
                }
            }
            ok = unsafe { Process32NextW(snap, &mut pe) };
        }

        unsafe {
            let _ = CloseHandle(snap);
        }
        (throttled_count, boosted_count)
    }

    pub fn restore_session_processes(saved: &[SavedProcessState]) {
        for item in saved {
            if is_protected_system_exe(&item.exe_name) {
                continue;
            }
            if let Some(current_exe) = super::query_pid_exe_name(item.pid) {
                if current_exe != item.exe_name {
                    continue; // PID reused by another process -> do not alter
                }
            } else {
                continue; // Process already exited cleanly
            }

            let h = unsafe {
                OpenProcess(
                    PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
                    FALSE,
                    item.pid,
                )
            };
            if !h.is_null() && h != INVALID_HANDLE_VALUE {
                apply_eco_qos(h, None);
                if item.prev_priority_class != 0 {
                    unsafe {
                        let _ = SetPriorityClass(h, item.prev_priority_class);
                    }
                }
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod win_audio {
    use super::{is_protected_system_exe, MutedAudioSession};
    use std::collections::HashSet;
    use std::ffi::c_void;
    use windows_sys::core::GUID;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress, LoadLibraryA};

    const CLSID_MMDEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xbcde_0395,
        data2: 0xe52f,
        data3: 0x467c,
        data4: [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e],
    };
    const IID_IMMDEVICE_ENUMERATOR: GUID = GUID {
        data1: 0xa956_64d2,
        data2: 0x9614,
        data3: 0x4f35,
        data4: [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6],
    };
    const IID_IAUDIO_SESSION_MANAGER2: GUID = GUID {
        data1: 0x77aa_99a0,
        data2: 0x1bd6,
        data3: 0x484f,
        data4: [0x8b, 0xc7, 0x2c, 0x65, 0x4c, 0x9a, 0x9b, 0x6f],
    };
    const IID_IAUDIO_SESSION_CONTROL2: GUID = GUID {
        data1: 0xbfb7_ff88,
        data2: 0x7239,
        data3: 0x4fc9,
        data4: [0x8f, 0xa2, 0x07, 0xc9, 0x50, 0xbe, 0x9c, 0x6d],
    };
    const IID_ISIMPLE_AUDIO_VOLUME: GUID = GUID {
        data1: 0x87ce_5498,
        data2: 0x68d6,
        data3: 0x44e5,
        data4: [0x92, 0x15, 0x6d, 0xa4, 0x7e, 0xf8, 0x83, 0xd8],
    };

    type CoInitializeExFn = unsafe extern "system" fn(*const c_void, u32) -> i32;
    type CoUninitializeFn = unsafe extern "system" fn();
    type CoCreateInstanceFn = unsafe extern "system" fn(
        *const GUID,
        *mut c_void,
        u32,
        *const GUID,
        *mut *mut c_void,
    ) -> i32;

    type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
    type QueryInterfaceFn =
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    type EnumAudioEndpointsFn =
        unsafe extern "system" fn(*mut c_void, i32, u32, *mut *mut c_void) -> i32;
    type DeviceCollectionGetCountFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type DeviceCollectionItemFn =
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
    type GetDefaultAudioEndpointFn =
        unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut c_void) -> i32;
    type ActivateFn =
        unsafe extern "system" fn(*mut c_void, *const GUID, u32, *mut c_void, *mut *mut c_void) -> i32;
    type GetSessionEnumeratorFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    type GetCountFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;
    type GetSessionFn = unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32;
    type GetProcessIdFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type IsSystemSoundsSessionFn = unsafe extern "system" fn(*mut c_void) -> i32;
    type SetMuteFn = unsafe extern "system" fn(*mut c_void, i32, *const GUID) -> i32;
    type GetMuteFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> i32;

    unsafe fn release(ptr: *mut c_void) {
        if !ptr.is_null() {
            let vtbl = *(ptr as *const *const *const c_void);
            let rel: ReleaseFn = std::mem::transmute(*vtbl.add(2));
            let _ = rel(ptr);
        }
    }

    unsafe fn visit_device_sessions<F: FnMut(u32, *mut c_void)>(device: *mut c_void, visit: &mut F) {
        let dev_vtbl = *(device as *const *const *const c_void);
        let activate: ActivateFn = std::mem::transmute(*dev_vtbl.add(3));
        let mut mgr2: *mut c_void = std::ptr::null_mut();
        if activate(
            device,
            &IID_IAUDIO_SESSION_MANAGER2,
            23,
            std::ptr::null_mut(),
            &mut mgr2,
        ) >= 0
            && !mgr2.is_null()
        {
            let mgr_vtbl = *(mgr2 as *const *const *const c_void);
            let get_sess_enum: GetSessionEnumeratorFn = std::mem::transmute(*mgr_vtbl.add(5));
            let mut sess_enum: *mut c_void = std::ptr::null_mut();
            if get_sess_enum(mgr2, &mut sess_enum) >= 0 && !sess_enum.is_null() {
                let se_vtbl = *(sess_enum as *const *const *const c_void);
                let get_count: GetCountFn = std::mem::transmute(*se_vtbl.add(3));
                let get_session: GetSessionFn = std::mem::transmute(*se_vtbl.add(4));

                let mut count = 0i32;
                if get_count(sess_enum, &mut count) >= 0 {
                    for i in 0..count {
                        let mut ctrl: *mut c_void = std::ptr::null_mut();
                        if get_session(sess_enum, i, &mut ctrl) < 0 || ctrl.is_null() {
                            continue;
                        }
                        let ctrl_vtbl = *(ctrl as *const *const *const c_void);
                        let qi: QueryInterfaceFn = std::mem::transmute(*ctrl_vtbl.add(0));

                        let mut ctrl2: *mut c_void = std::ptr::null_mut();
                        if qi(ctrl, &IID_IAUDIO_SESSION_CONTROL2, &mut ctrl2) >= 0
                            && !ctrl2.is_null()
                        {
                            let c2_vtbl = *(ctrl2 as *const *const *const c_void);
                            let get_pid: GetProcessIdFn = std::mem::transmute(*c2_vtbl.add(14));
                            let is_sys: IsSystemSoundsSessionFn =
                                std::mem::transmute(*c2_vtbl.add(15));

                            let mut pid = 0u32;
                            if is_sys(ctrl2) != 0 && get_pid(ctrl2, &mut pid) >= 0 && pid > 4 {
                                let mut vol: *mut c_void = std::ptr::null_mut();
                                if qi(ctrl, &IID_ISIMPLE_AUDIO_VOLUME, &mut vol) >= 0
                                    && !vol.is_null()
                                {
                                    visit(pid, vol);
                                    release(vol);
                                }
                            }
                            release(ctrl2);
                        }
                        release(ctrl);
                    }
                }
                release(sess_enum);
            }
            release(mgr2);
        }
    }

    pub(crate) unsafe fn with_audio_sessions<F: FnMut(u32, *mut c_void)>(mut visit: F) {
        let mut ole32 = GetModuleHandleA(c"ole32.dll".as_ptr() as *const u8);
        if ole32.is_null() {
            ole32 = LoadLibraryA(c"ole32.dll".as_ptr() as *const u8);
        }
        if ole32.is_null() {
            return;
        }
        let (Some(p_init), Some(p_uninit), Some(p_create)) = (
            GetProcAddress(ole32, c"CoInitializeEx".as_ptr() as *const u8),
            GetProcAddress(ole32, c"CoUninitialize".as_ptr() as *const u8),
            GetProcAddress(ole32, c"CoCreateInstance".as_ptr() as *const u8),
        ) else {
            return;
        };

        let co_init: CoInitializeExFn = std::mem::transmute(p_init);
        let co_uninit: CoUninitializeFn = std::mem::transmute(p_uninit);
        let co_create: CoCreateInstanceFn = std::mem::transmute(p_create);

        let hr_init = co_init(std::ptr::null(), 0 /* COINIT_MULTITHREADED */);
        let should_uninit = hr_init >= 0;

        let mut enumerator: *mut c_void = std::ptr::null_mut();
        if co_create(
            &CLSID_MMDEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            23, // CLSCTX_ALL
            &IID_IMMDEVICE_ENUMERATOR,
            &mut enumerator,
        ) >= 0
            && !enumerator.is_null()
        {
            let enum_vtbl = *(enumerator as *const *const *const c_void);
            let enum_endpoints: EnumAudioEndpointsFn = std::mem::transmute(*enum_vtbl.add(3));
            let mut collection: *mut c_void = std::ptr::null_mut();
            let mut walked_collection = false;

            // Enumerate all active render endpoints (speakers, Bluetooth, HDMI)
            if enum_endpoints(enumerator, 0 /* eRender */, 1 /* DEVICE_STATE_ACTIVE */, &mut collection)
                >= 0
                && !collection.is_null()
            {
                let col_vtbl = *(collection as *const *const *const c_void);
                let col_count: DeviceCollectionGetCountFn = std::mem::transmute(*col_vtbl.add(3));
                let col_item: DeviceCollectionItemFn = std::mem::transmute(*col_vtbl.add(4));
                let mut dev_count = 0u32;
                if col_count(collection, &mut dev_count) >= 0 && dev_count > 0 {
                    walked_collection = true;
                    for d_idx in 0..dev_count {
                        let mut device: *mut c_void = std::ptr::null_mut();
                        if col_item(collection, d_idx, &mut device) >= 0 && !device.is_null() {
                            visit_device_sessions(device, &mut visit);
                            release(device);
                        }
                    }
                }
                release(collection);
            }

            if !walked_collection {
                let get_default: GetDefaultAudioEndpointFn = std::mem::transmute(*enum_vtbl.add(4));
                let mut device: *mut c_void = std::ptr::null_mut();
                if get_default(enumerator, 0, 1, &mut device) >= 0 && !device.is_null() {
                    visit_device_sessions(device, &mut visit);
                    release(device);
                }
            }
            release(enumerator);
        }

        if should_uninit {
            co_uninit();
        }
    }

    pub fn enforce_per_app_mute(
        allowed_set: &HashSet<String>,
        mute_others: bool,
        muted_log: &mut Vec<MutedAudioSession>,
    ) {
        if !mute_others {
            if !muted_log.is_empty() {
                restore_muted_sessions(muted_log);
                muted_log.clear();
            }
            return;
        }
        let self_pid = std::process::id();
        unsafe {
            with_audio_sessions(|pid, vol| {
                if pid == self_pid {
                    return;
                }
                let Some(exe) = super::query_pid_exe_name(pid) else {
                    return;
                };
                if is_protected_system_exe(&exe) {
                    return;
                }
                let v_vtbl = *(vol as *const *const *const c_void);
                let set_mute: SetMuteFn = std::mem::transmute(*v_vtbl.add(5));
                let get_mute: GetMuteFn = std::mem::transmute(*v_vtbl.add(6));

                let mut prev_mute = 0i32;
                let _ = get_mute(vol, &mut prev_mute);

                if allowed_set.contains(&exe) {
                    if prev_mute != 0 {
                        let _ = set_mute(vol, 0, std::ptr::null());
                    }
                    muted_log.retain(|m| m.exe_name != exe);
                } else if prev_mute == 0
                    && set_mute(vol, 1, std::ptr::null()) >= 0
                    && !muted_log.iter().any(|m| m.pid == pid && m.exe_name == exe)
                {
                    muted_log.push(MutedAudioSession { pid, exe_name: exe });
                }
            });
        }
    }

    pub fn restore_muted_sessions(muted_log: &[MutedAudioSession]) {
        if muted_log.is_empty() {
            return;
        }
        unsafe {
            with_audio_sessions(|pid, vol| {
                let Some(exe) = super::query_pid_exe_name(pid) else {
                    return;
                };
                let matched = muted_log.iter().any(|m| m.exe_name == exe);
                if matched {
                    let v_vtbl = *(vol as *const *const *const c_void);
                    let set_mute: SetMuteFn = std::mem::transmute(*v_vtbl.add(5));
                    let _ = set_mute(vol, 0, std::ptr::null());
                }
            });
        }
    }
}

fn normalized_allowed_set(config: &FocusConfig) -> HashSet<String> {
    config
        .allowed_apps
        .iter()
        .map(|s| normalize_exe_name(s))
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn apply_or_refresh_focus_in(data_dir: &Path, config: &FocusConfig) -> FocusLiveStats {
    let mut snapshot =
        secure_store::read_encrypted_json::<FocusRestoreSnapshot>(data_dir, FOCUS_STATE_FILE, None)
            .unwrap_or_default();

    snapshot.active = true;
    snapshot.config = config.clone();

    let allowed_set = normalized_allowed_set(config);
    let mut throttled_count = 0usize;
    let mut boosted_count = 0usize;
    let mut silenced = false;

    if !is_focus_sandbox_mode() {
        #[cfg(target_os = "windows")]
        {
            if config.silence_notifications {
                silenced = win_dnd::enable_silence(&mut snapshot.dnd);
            } else if snapshot.dnd.modified {
                win_dnd::restore_silence(&snapshot.dnd);
                snapshot.dnd = SavedDndState::default();
            }
            let (t, b) = win_proc::enforce_session_processes(
                &allowed_set,
                config.profile,
                config.throttle_other_apps,
                &mut snapshot.saved_processes,
            );
            throttled_count = t;
            boosted_count = b;
            win_audio::enforce_per_app_mute(
                &allowed_set,
                config.mute_other_audio,
                &mut snapshot.muted_audio,
            );
        }
    } else {
        silenced = config.silence_notifications;
    }

    let _ = secure_store::write_encrypted_json(data_dir, FOCUS_STATE_FILE, &snapshot);

    let mut allowed_vec: Vec<String> = allowed_set.into_iter().collect();
    allowed_vec.sort();
    let live = FocusLiveStats {
        active: true,
        profile: config.profile,
        allowed_apps: allowed_vec,
        muted_audio_count: snapshot.muted_audio.len(),
        throttled_process_count: throttled_count.max(
            snapshot
                .saved_processes
                .iter()
                .filter(|p| !p.boosted)
                .count(),
        ),
        boosted_process_count: boosted_count.max(
            snapshot
                .saved_processes
                .iter()
                .filter(|p| p.boosted)
                .count(),
        ),
        notifications_silenced: silenced,
    };
    *stats_slot().lock().unwrap() = live.clone();
    live
}

pub fn apply_or_refresh_focus(config: &FocusConfig) -> FocusLiveStats {
    apply_or_refresh_focus_in(&default_data_dir(), config)
}

pub fn restore_focus_in(data_dir: &Path) {
    let snapshot_opt =
        secure_store::read_encrypted_json::<FocusRestoreSnapshot>(data_dir, FOCUS_STATE_FILE, None);
    if let Some(ref snapshot) = snapshot_opt {
        if !is_focus_sandbox_mode() {
            #[cfg(target_os = "windows")]
            {
                win_audio::restore_muted_sessions(&snapshot.muted_audio);
                win_proc::restore_session_processes(&snapshot.saved_processes);
                win_dnd::restore_silence(&snapshot.dnd);
            }
        }
    }
    secure_store::remove_encrypted_file(data_dir, FOCUS_STATE_FILE, None);
    *stats_slot().lock().unwrap() = FocusLiveStats::default();
}

pub fn restore_focus() {
    restore_focus_in(&default_data_dir());
}

/// Probes live Win32 process throttling, priority boost/restore, & COM WASAPI audio session enumeration on isolated child PIDs (no host interference).
#[cfg(target_os = "windows")]
pub fn probe_real_win32_focus_primitives(
    bg_pid: u32,
    allowed_pid: u32,
    profile: FocusProfile,
) -> (usize, u32, u32, u32, u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let read_prio = |pid: u32| -> u32 {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return 0;
        }
        let p = unsafe { GetPriorityClass(h) };
        unsafe {
            let _ = CloseHandle(h);
        }
        p
    };

    let mut session_count = 0usize;
    unsafe {
        win_audio::with_audio_sessions(|_pid, _vol| {
            session_count += 1;
        });
    }

    let bg_exe = query_pid_exe_name(bg_pid).unwrap_or_else(|| "focus_bg_probe.exe".to_string());
    let allowed_exe =
        query_pid_exe_name(allowed_pid).unwrap_or_else(|| "focus_allowed_probe.exe".to_string());

    let mut saved = Vec::new();
    let mut known = std::collections::HashMap::new();
    win_proc::apply_role_to_pid(
        bg_pid,
        &bg_exe,
        FocusProcessRole::BackgroundThrottle,
        profile,
        &mut saved,
        &mut known,
    );
    win_proc::apply_role_to_pid(
        allowed_pid,
        &allowed_exe,
        FocusProcessRole::AllowedBoost,
        FocusProfile::Watch,
        &mut saved,
        &mut known,
    );

    let bg_throttled_prio = read_prio(bg_pid);
    let allowed_boosted_prio = read_prio(allowed_pid);

    win_proc::restore_session_processes(&saved);
    let bg_restored_prio = read_prio(bg_pid);
    let allowed_restored_prio = read_prio(allowed_pid);

    (
        session_count,
        bg_throttled_prio,
        allowed_boosted_prio,
        bg_restored_prio,
        allowed_restored_prio,
    )
}

/// Restores any interrupted Focus session cleanly if the app exited or PC rebooted mid-Focus.
pub fn restore_on_boot_if_needed_in(data_dir: &Path, focus_still_active: bool) {
    if !focus_still_active
        && secure_store::state_file(data_dir, FOCUS_STATE_FILE).is_file()
    {
        restore_focus_in(data_dir);
    }
}

