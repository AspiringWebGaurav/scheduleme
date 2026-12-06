use std::sync::atomic::{AtomicIsize, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SuiteApp {
    Downex,
    Gpn,
    ScheduleMe,
    Send2Me,
    Cp,
}

#[cfg(target_os = "windows")]
struct SuiteEntry {
    app: SuiteApp,
    run_key: &'static str,
    exe_name: &'static str,
    event_name: &'static str,
    task_tooltip_prefix: Option<&'static str>,
}

/// Canonical left-to-right visual order in the Windows 11 tray overflow popup (`^`).
/// Windows 11 inserts newly mounted icons at index 0 (top-left), shifting older ones right,
/// so `--autostart` mounts in reverse (`Cp -> Send2Me -> ScheduleMe -> Gpn -> Downex`).
#[cfg(target_os = "windows")]
const VISUAL_ORDER: [SuiteEntry; 5] = [
    SuiteEntry {
        app: SuiteApp::Downex,
        run_key: "Downex",
        exe_name: "downex.exe",
        event_name: "Local\\GP_Suite_TrayReady_downex",
        task_tooltip_prefix: Some("Downex Task:"),
    },
    SuiteEntry {
        app: SuiteApp::Gpn,
        run_key: "Gaurav Personal Notes",
        exe_name: "gaurav personal notes.exe",
        event_name: "Local\\GP_Suite_TrayReady_gpn",
        task_tooltip_prefix: None,
    },
    SuiteEntry {
        app: SuiteApp::ScheduleMe,
        run_key: "ScheduleMe",
        exe_name: "scheduleme.exe",
        event_name: "Local\\GP_Suite_TrayReady_scheduleme",
        task_tooltip_prefix: None,
    },
    SuiteEntry {
        app: SuiteApp::Send2Me,
        run_key: "Send2Me",
        exe_name: "send2me.exe",
        event_name: "Local\\GP_Suite_TrayReady_send2me",
        task_tooltip_prefix: None,
    },
    SuiteEntry {
        app: SuiteApp::Cp,
        run_key: "CP",
        exe_name: "cp.exe",
        event_name: "Local\\GP_Suite_TrayReady_cp",
        task_tooltip_prefix: Some("CP: "),
    },
];

#[cfg(target_os = "windows")]
const BOOT_SETTLED_EVENT: &str = "Local\\GP_Suite_BootSettled_v1";
#[cfg(target_os = "windows")]
const UI_ORDER_MUTEX: &str = "Local\\GP_Suite_UIOrderMutex_v1";

#[cfg(target_os = "windows")]
static SELF_TRAY_EVENT_HANDLE: AtomicIsize = AtomicIsize::new(0);
#[cfg(target_os = "windows")]
static BOOT_SETTLED_HANDLE: AtomicIsize = AtomicIsize::new(0);

#[cfg(target_os = "windows")]
mod win_ffi {
    use std::ffi::c_void;

    pub const WAIT_OBJECT_0: u32 = 0;
    pub const WAIT_ABANDONED: u32 = 0x0000_0080;
    pub const SYNCHRONIZE: u32 = 0x0010_0000;
    pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    pub const INVALID_HANDLE_VALUE: isize = -1;

    #[repr(C)]
    pub struct ProcessEntry32W {
        pub dw_size: u32,
        pub cnt_usage: u32,
        pub th32_process_id: u32,
        pub th32_default_heap_id: usize,
        pub th32_module_id: u32,
        pub cnt_threads: u32,
        pub th32_parent_process_id: u32,
        pub pc_pri_class_base: i32,
        pub dw_flags: u32,
        pub sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> isize;
        pub fn OpenEventW(dw_desired_access: u32, b_inherit_handle: i32, lp_name: *const u16) -> isize;
        pub fn SetEvent(h_event: isize) -> i32;
        pub fn CreateMutexW(
            lp_mutex_attributes: *const c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> isize;
        pub fn ReleaseMutex(h_mutex: isize) -> i32;
        pub fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
        pub fn CloseHandle(h_object: isize) -> i32;
        pub fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> isize;
        pub fn Process32FirstW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        pub fn Process32NextW(h_snapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
    }
}

#[cfg(target_os = "windows")]
struct HandleGuard(isize);

#[cfg(target_os = "windows")]
impl Drop for HandleGuard {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != win_ffi::INVALID_HANDLE_VALUE {
            unsafe {
                win_ffi::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(target_os = "windows")]
struct MutexLockGuard {
    handle: isize,
    owned: bool,
}

#[cfg(target_os = "windows")]
impl Drop for MutexLockGuard {
    fn drop(&mut self) {
        if self.owned && self.handle != 0 {
            unsafe {
                win_ffi::ReleaseMutex(self.handle);
            }
        }
        if self.handle != 0 {
            unsafe {
                win_ffi::CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn to_wide_null(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn is_dev_or_isolated_runtime() -> bool {
    if cfg!(debug_assertions) {
        return true;
    }
    if let Ok(exe) = std::env::current_exe() {
        let lower = exe.to_string_lossy().to_ascii_lowercase();
        if lower.contains("\\target\\") || lower.contains("/target/") {
            return true;
        }
    }
    if !std::env::var("SEND2ME_APP_DIR_SUFFIX").unwrap_or_default().trim().is_empty() {
        return true;
    }
    if !std::env::var("SCHEDULEME_DB_PATH").unwrap_or_default().trim().is_empty() {
        return true;
    }
    std::env::args().any(|a| a.starts_with("--instance=") || a.starts_with("--profile-suffix="))
}

#[cfg(target_os = "windows")]
fn extract_exe_path(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest
            .split('"')
            .next()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(idx) = lower.find(".exe") {
        return Some(trimmed[..idx + 4].trim().to_string());
    }
    trimmed.split_whitespace().next().map(|s| s.to_string())
}

#[cfg(target_os = "windows")]
fn is_boot_autostart_enabled(entry: &SuiteEntry) -> bool {
    use winreg::enums::*;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(run_key) = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ,
    ) else {
        return false;
    };

    let Ok(raw_cmd) = run_key.get_value::<String, _>(entry.run_key) else {
        return false;
    };
    let Some(exe_path) = extract_exe_path(&raw_cmd) else {
        return false;
    };
    if !std::path::Path::new(&exe_path).exists() {
        return false;
    }

    // Respect Task Manager -> Startup Apps disable state when present.
    if let Ok(approved_key) = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        KEY_READ,
    ) {
        if let Ok(raw) = approved_key.get_raw_value(entry.run_key) {
            if !raw.bytes.is_empty() && (raw.bytes[0] & 0x01) != 0 {
                return false;
            }
        }
    }

    true
}

#[cfg(target_os = "windows")]
fn is_named_event_signaled(name: &str) -> bool {
    let wide = to_wide_null(name);
    let h = unsafe { win_ffi::OpenEventW(win_ffi::SYNCHRONIZE, 0, wide.as_ptr()) };
    if h == 0 {
        return false;
    }
    let _guard = HandleGuard(h);
    unsafe { win_ffi::WaitForSingleObject(h, 0) == win_ffi::WAIT_OBJECT_0 }
}

#[cfg(target_os = "windows")]
fn signal_persistent_event(slot: &AtomicIsize, name: &str) {
    let existing = slot.load(Ordering::Acquire);
    if existing != 0 {
        unsafe {
            win_ffi::SetEvent(existing);
        }
        return;
    }

    let wide = to_wide_null(name);
    let h = unsafe { win_ffi::CreateEventW(std::ptr::null(), 1, 1, wide.as_ptr()) };
    if h == 0 {
        return;
    }
    unsafe {
        win_ffi::SetEvent(h);
    }

    if slot
        .compare_exchange(0, h, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        unsafe {
            win_ffi::CloseHandle(h);
        }
        let winner = slot.load(Ordering::Acquire);
        if winner != 0 {
            unsafe {
                win_ffi::SetEvent(winner);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn is_process_running(exe_name_lower: &str) -> bool {
    let snap = unsafe { win_ffi::CreateToolhelp32Snapshot(win_ffi::TH32CS_SNAPPROCESS, 0) };
    if snap == 0 || snap == win_ffi::INVALID_HANDLE_VALUE {
        return false;
    }
    let _guard = HandleGuard(snap);

    let mut entry: win_ffi::ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<win_ffi::ProcessEntry32W>() as u32;

    if unsafe { win_ffi::Process32FirstW(snap, &mut entry) } == 0 {
        return false;
    }

    loop {
        let len = entry
            .sz_exe_file
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(entry.sz_exe_file.len());
        let name = String::from_utf16_lossy(&entry.sz_exe_file[..len]).to_ascii_lowercase();
        if name == exe_name_lower {
            return true;
        }
        if unsafe { win_ffi::Process32NextW(snap, &mut entry) } == 0 {
            break;
        }
    }
    false
}

#[cfg(target_os = "windows")]
fn entry_for(app: SuiteApp) -> &'static SuiteEntry {
    VISUAL_ORDER
        .iter()
        .find(|e| e.app == app)
        .expect("SuiteApp entry exists")
}

/// Waits briefly for earlier suite apps during `--autostart` so whichever 2..5 suite apps are
/// installed mount smoothly one-by-one into Row 1 of the Windows 11 tray overflow popup.
pub fn prepare_tray_mount_slot(app: SuiteApp, is_autostart: bool) {
    #[cfg(target_os = "windows")]
    {
        if !is_autostart || is_dev_or_isolated_runtime() {
            return;
        }

        let Some(my_visual_idx) = VISUAL_ORDER.iter().position(|e| e.app == app) else {
            return;
        };

        // Predecessors in mount order: VISUAL_ORDER[(my_visual_idx + 1)..] iterated in reverse (CP -> ... -> me).
        let predecessors: Vec<&SuiteEntry> = VISUAL_ORDER[(my_visual_idx + 1)..]
            .iter()
            .rev()
            .filter(|e| is_boot_autostart_enabled(e))
            .collect();

        let has_successor = VISUAL_ORDER[..my_visual_idx]
            .iter()
            .any(is_boot_autostart_enabled);

        if predecessors.is_empty() && !has_successor {
            return;
        }

        let is_fresh_logon = !is_named_event_signaled(BOOT_SETTLED_EVENT);

        if predecessors.is_empty() {
            if is_fresh_logon {
                // Allow Windows Defender / third-party startup apps to finish initial logon burst.
                std::thread::sleep(std::time::Duration::from_millis(3500));
                signal_persistent_event(&BOOT_SETTLED_HANDLE, BOOT_SETTLED_EVENT);
            }
            return;
        }

        let total_budget = if is_fresh_logon { 8500 } else { 2200 };
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(total_budget);
        let mut waited_any = false;

        for pred in predecessors {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            if is_named_event_signaled(pred.event_name) {
                continue;
            }

            if is_fresh_logon {
                let spawn_deadline = std::cmp::min(
                    deadline,
                    std::time::Instant::now() + std::time::Duration::from_millis(1200),
                );
                while std::time::Instant::now() < spawn_deadline {
                    if is_named_event_signaled(pred.event_name) || is_process_running(pred.exe_name) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
            }

            if is_named_event_signaled(pred.event_name) {
                waited_any = true;
                continue;
            }
            if !is_process_running(pred.exe_name) {
                continue;
            }

            let remaining_ms = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_millis() as u32;
            let wait_ms = remaining_ms.min(if is_fresh_logon { 6000 } else { 1800 });
            if wait_ms == 0 {
                break;
            }

            let wide = to_wide_null(pred.event_name);
            let h = unsafe { win_ffi::CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr()) };
            if h != 0 {
                let _guard = HandleGuard(h);
                unsafe {
                    win_ffi::WaitForSingleObject(h, wait_ms);
                }
                waited_any = true;
            }
        }

        if waited_any || is_fresh_logon {
            std::thread::sleep(std::time::Duration::from_millis(280));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, is_autostart);
    }
}

/// Signals waiting suite apps that this app's tray icon has mounted, and aligns
/// `HKCU\Control Panel\NotifyIconSettings\UIOrderList` cleanly across installed apps.
pub fn finalize_tray_mount_slot(app: SuiteApp) {
    #[cfg(target_os = "windows")]
    {
        if is_dev_or_isolated_runtime() {
            return;
        }

        let entry = entry_for(app);
        signal_persistent_event(&BOOT_SETTLED_HANDLE, BOOT_SETTLED_EVENT);
        signal_persistent_event(&SELF_TRAY_EVENT_HANDLE, entry.event_name);

        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(160));
            sync_windows_tray_ui_order_list();
        });
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
    }
}

#[cfg(target_os = "windows")]
fn classify_notify_icon_slot(exe_path: &str, tooltip: &str, is_promoted: u32) -> Option<usize> {
    if is_promoted == 1 {
        return None;
    }
    let lower_path = exe_path.trim().to_ascii_lowercase();
    if lower_path.is_empty()
        || lower_path.contains("\\target\\")
        || lower_path.contains("\\all-base-app\\")
        || lower_path.contains("\\temp\\")
    {
        return None;
    }
    let file_name = std::path::Path::new(&lower_path)
        .file_name()
        .and_then(|s| s.to_str())?;

    for (idx, entry) in VISUAL_ORDER.iter().enumerate() {
        if file_name == entry.exe_name {
            if let Some(prefix) = entry.task_tooltip_prefix {
                if tooltip.starts_with(prefix) {
                    return None;
                }
            }
            if entry.app == SuiteApp::Cp {
                let tip_lower = tooltip.to_ascii_lowercase();
                if !tooltip.trim().is_empty()
                    && !tip_lower.contains("cp")
                    && !tip_lower.contains("copy/paste")
                {
                    return None;
                }
            }
            return Some(idx);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn sync_windows_tray_ui_order_list() {
    use winreg::enums::*;
    use winreg::{RegKey, RegValue};

    let wide_mutex = to_wide_null(UI_ORDER_MUTEX);
    let h_mutex = unsafe { win_ffi::CreateMutexW(std::ptr::null(), 0, wide_mutex.as_ptr()) };
    if h_mutex == 0 {
        return;
    }
    let wait_rc = unsafe { win_ffi::WaitForSingleObject(h_mutex, 2000) };
    let owned = wait_rc == win_ffi::WAIT_OBJECT_0 || wait_rc == win_ffi::WAIT_ABANDONED;
    let _mutex_guard = MutexLockGuard {
        handle: h_mutex,
        owned,
    };
    if !owned {
        return;
    }

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(notify_key) = hkcu.open_subkey_with_flags(
        r"Control Panel\NotifyIconSettings",
        KEY_READ | KEY_SET_VALUE,
    ) else {
        return;
    };

    let mut slot_keys: [Vec<u64>; 5] = Default::default();
    for key_res in notify_key.enum_keys() {
        let Ok(key_name) = key_res else { continue };
        let Ok(key_id) = key_name.parse::<u64>() else { continue };
        let Ok(sub) = notify_key.open_subkey_with_flags(&key_name, KEY_READ) else { continue };
        let exe_path: String = sub.get_value("ExecutablePath").unwrap_or_default();
        let tooltip: String = sub.get_value("InitialTooltip").unwrap_or_default();
        let is_promoted: u32 = sub.get_value("IsPromoted").unwrap_or(0);
        if let Some(slot_idx) = classify_notify_icon_slot(&exe_path, &tooltip, is_promoted) {
            slot_keys[slot_idx].push(key_id);
        }
    }

    let has_any_suite_key = slot_keys.iter().any(|v| !v.is_empty());
    if !has_any_suite_key {
        return;
    }

    let Ok(raw) = notify_key.get_raw_value("UIOrderList") else {
        return;
    };
    let mut existing: Vec<u64> = Vec::with_capacity(raw.bytes.len() / 8);
    for chunk in raw.bytes.chunks_exact(8) {
        if let Ok(arr) = chunk.try_into() {
            existing.push(u64::from_le_bytes(arr));
        }
    }

    // Preserve intra-slot relative position from existing UIOrderList before placing slots 0..5 at front.
    for keys in &mut slot_keys {
        keys.sort_by_key(|id| {
            existing
                .iter()
                .position(|x| x == id)
                .unwrap_or(usize::MAX)
        });
    }

    let mut new_order: Vec<u64> = Vec::with_capacity(existing.len() + 8);
    for keys in &slot_keys {
        for &id in keys {
            if !new_order.contains(&id) {
                new_order.push(id);
            }
        }
    }
    for &id in &existing {
        if !new_order.contains(&id) {
            new_order.push(id);
        }
    }

    if new_order == existing {
        return;
    }

    let mut bytes = Vec::with_capacity(new_order.len() * 8);
    for id in new_order {
        bytes.extend_from_slice(&id.to_le_bytes());
    }
    let val = RegValue {
        vtype: REG_BINARY,
        bytes: bytes.into(),
    };
    let _ = notify_key.set_raw_value("UIOrderList", &val);
}
