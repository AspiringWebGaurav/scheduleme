use crate::db::PowerAction;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};

static IS_AWAKE_GUARDED: AtomicU8 = AtomicU8::new(0); // 0=off, 1=system, 2=system+display
static LAST_EXECUTION_PROFILE: AtomicU64 = AtomicU64::new(0);

pub fn is_dry_run_mode() -> bool {
    cfg!(debug_assertions)
        || std::env::var("SCHEDULEME_DRY_RUN_SHUTDOWN").is_ok()
        || std::env::var("CI").is_ok()
}

/// Prevents Windows from sleeping (and optionally keeps display awake/bright for Focus Watch mode); releases immediately on idle/cancel.
#[cfg(target_os = "windows")]
pub fn set_system_awake_with_display(armed: bool, keep_display: bool) {
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };

    let mode: u8 = if !armed {
        0
    } else if keep_display {
        2
    } else {
        1
    };
    let prev = IS_AWAKE_GUARDED.swap(mode, Ordering::SeqCst);
    if prev == mode {
        return;
    }

    unsafe {
        match mode {
            2 => {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
            }
            1 => {
                SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
            }
            _ => {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_system_awake_with_display(armed: bool, keep_display: bool) {
    let mode: u8 = if !armed { 0 } else if keep_display { 2 } else { 1 };
    IS_AWAKE_GUARDED.store(mode, Ordering::SeqCst);
}

pub fn set_system_awake_guard(armed: bool) {
    set_system_awake_with_display(armed, false);
}

/// Applies Windows kernel process scheduling priority and EcoQoS power-throttling profile (deduplicated).
#[cfg(target_os = "windows")]
fn apply_process_profile(priority_class: u32, eco_qos: bool) {
    let profile_key = 0x8000_0000_0000_0000u64 | (u64::from(eco_qos) << 32) | (priority_class as u64);
    if LAST_EXECUTION_PROFILE.swap(profile_key, Ordering::AcqRel) == profile_key {
        return;
    }

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass};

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

    let throttling = ProcessPowerThrottlingState {
        version: 1,
        control_mask: 0x1 | 0x4,
        state_mask: if eco_qos { 0x1 | 0x4 } else { 0 },
    };

    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetPriorityClass(proc, priority_class);
        if SetProcessInformation(
            proc,
            4,
            &throttling as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<ProcessPowerThrottlingState>() as u32,
        ) == 0
        {
            // Fallback for Win10 builds that support EXECUTION_SPEED (0x1) without IGNORE_TIMER_RESOLUTION (0x4)
            let legacy = ProcessPowerThrottlingState {
                version: 1,
                control_mask: 0x1,
                state_mask: if eco_qos { 0x1 } else { 0 },
            };
            let _ = SetProcessInformation(
                proc,
                4,
                &legacy as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<ProcessPowerThrottlingState>() as u32,
            );
        }
    }
}

/// Exposes adaptive priority & EcoQoS tuning cleanly to the runtime policy engine.
#[cfg(target_os = "windows")]
pub fn set_adaptive_execution_profile(high_priority: bool, below_normal: bool, eco_qos: bool) {
    use windows_sys::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    };
    let cls = if high_priority {
        ABOVE_NORMAL_PRIORITY_CLASS
    } else if below_normal {
        BELOW_NORMAL_PRIORITY_CLASS
    } else {
        NORMAL_PRIORITY_CLASS
    };
    apply_process_profile(cls, eco_qos);
}

#[cfg(not(target_os = "windows"))]
pub fn set_adaptive_execution_profile(_high_priority: bool, _below_normal: bool, _eco_qos: bool) {}

/// Promotes process to performance cores + Above Normal priority and allows immediate Win32 foreground activation.
#[cfg(target_os = "windows")]
pub fn enter_active_ui_mode() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, ABOVE_NORMAL_PRIORITY_CLASS};
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    apply_process_profile(ABOVE_NORMAL_PRIORITY_CLASS, false);
    unsafe {
        let _ = AllowSetForegroundWindow(GetCurrentProcessId());
    }
}

#[cfg(not(target_os = "windows"))]
pub fn enter_active_ui_mode() {}

/// Compacts process heap pages without discarding active warm working-set code pages.
#[cfg(target_os = "windows")]
pub fn trim_heap_only() {
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};

    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            let _ = HeapCompact(heap, 0);
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn trim_heap_only() {}

/// Releases completed task memory (compacts heap and trims OS working set) when no UI/task is active.
#[cfg(target_os = "windows")]
pub fn clear_completed_task_memory() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

    trim_heap_only();
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn clear_completed_task_memory() {}

/// Enters tray standby: keeps normal kernel responsiveness while a timer is armed, trims RAM when idle.
#[cfg(target_os = "windows")]
pub fn enter_tray_standby_mode(has_active_timer: bool) {
    use windows_sys::Win32::System::Threading::NORMAL_PRIORITY_CLASS;

    if has_active_timer {
        apply_process_profile(NORMAL_PRIORITY_CLASS, false);
        trim_heap_only();
    } else {
        apply_process_profile(NORMAL_PRIORITY_CLASS, true);
        clear_completed_task_memory();
    }
}

#[cfg(not(target_os = "windows"))]
pub fn enter_tray_standby_mode(_has_active_timer: bool) {}

/// Builds strictly isolated `shutdown.exe` arguments for Shutdown (`/s`) vs Reboot (`/r`).
pub fn windows_power_args(action: PowerAction) -> [&'static str; 5] {
    match action {
        PowerAction::Reboot => ["/r", "/t", "0", "/c", "ScheduleMe: Scheduled reboot"],
        PowerAction::Shutdown => ["/s", "/t", "0", "/c", "ScheduleMe: Scheduled shutdown"],
        PowerAction::Focus => ["/s", "/t", "0", "/c", "ScheduleMe: Scheduled shutdown"],
    }
}

/// Executes clean Windows sleep (`SetSuspendState`) without console flash; respects dry-run safety.
pub fn execute_windows_sleep() -> Result<bool, String> {
    set_system_awake_guard(false);

    if is_dry_run_mode() {
        eprintln!("[ScheduleMe Dry-Run] Sleep triggered safely (skipped physical sleep in debug/CI).");
        return Ok(false);
    }

    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

        type SetSuspendStateFn = unsafe extern "system" fn(i32, i32, i32) -> i32;
        unsafe {
            let module = LoadLibraryA(c"powrprof.dll".as_ptr() as *const u8);
            if module.is_null() {
                return Err("Could not load Windows power management library".to_string());
            }
            let ok = if let Some(addr) =
                GetProcAddress(module, c"SetSuspendState".as_ptr() as *const u8)
            {
                let suspend: SetSuspendStateFn = std::mem::transmute(addr);
                suspend(0, 0, 0) != 0
            } else {
                false
            };
            let _ = FreeLibrary(module);
            if !ok {
                return Err("Windows sleep request was declined by system policy".to_string());
            }
            Ok(true)
        }
    }

    #[cfg(not(target_os = "windows"))]
    Ok(false)
}

/// Executes clean Windows shutdown or reboot (or safe dry-run in dev/CI). Returns `Ok(true)` if real power command ran.
pub fn execute_windows_power_action(action: PowerAction) -> Result<bool, String> {
    set_system_awake_guard(false);

    if action == PowerAction::Focus {
        return Ok(false);
    }

    if is_dry_run_mode() {
        match action {
            PowerAction::Shutdown => eprintln!(
                "[ScheduleMe Dry-Run] Shutdown triggered safely (skipped physical power off in debug/CI)."
            ),
            PowerAction::Reboot => eprintln!(
                "[ScheduleMe Dry-Run] Reboot triggered safely (skipped physical restart in debug/CI)."
            ),
            PowerAction::Focus => {}
        }
        return Ok(false);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        let args = windows_power_args(action);
        let status = std::process::Command::new("shutdown")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("Failed to run Windows {}: {}", action.as_str(), e))?;

        if !status.success() {
            return Err(format!(
                "Windows {} exited with status: {}",
                action.as_str(),
                status
            ));
        }
        Ok(true)
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = action;
        Ok(false)
    }
}

/// Executes clean Windows shutdown (or safe dry-run in dev/CI). Returns `Ok(true)` if real shutdown ran.
pub fn execute_windows_shutdown() -> Result<bool, String> {
    execute_windows_power_action(PowerAction::Shutdown)
}

