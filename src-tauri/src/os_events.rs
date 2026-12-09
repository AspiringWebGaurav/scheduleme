use crate::db::ScheduleDb;
use crate::guardian;
use crate::os_runtime;
use crate::scheduler::{now_epoch_ms, SchedulerEngine};
use crate::tray;
use crate::windows_ui;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use tauri::{AppHandle, Manager};

static OS_EVENT_HWND: AtomicIsize = AtomicIsize::new(0);
static IP_NOTIFY_HANDLE: AtomicIsize = AtomicIsize::new(0);
static OS_EVENTS_READY: AtomicBool = AtomicBool::new(false);

fn current_workload_flags(app: &AppHandle) -> (bool, bool, bool) {
    let ui_visible = windows_ui::is_any_ui_visible(app);
    let (armed, in_warning) = app
        .try_state::<SchedulerEngine>()
        .map(|s| {
            let snap = s.snapshot();
            (snap.armed, snap.in_warning)
        })
        .unwrap_or((false, false));
    (ui_visible, armed, in_warning)
}

fn sync_adaptive_from_app(app: &AppHandle) {
    let (ui_visible, armed, in_warning) = current_workload_flags(app);
    let _ = os_runtime::apply_adaptive_policy(app, ui_visible, armed, in_warning);
}

#[cfg(all(target_os = "windows", not(debug_assertions)))]
unsafe extern "system" fn wer_recovery_callback(_param: *mut std::ffi::c_void) -> u32 {
    use windows_sys::Win32::System::Recovery::{
        ApplicationRecoveryFinished, ApplicationRecoveryInProgress,
    };

    let mut cancelled = 0;
    let _ = ApplicationRecoveryInProgress(&mut cancelled);
    guardian::record_component_restart("wer");
    let _ = ApplicationRecoveryFinished(1);
    0
}

pub fn register_wer_recovery() {
    #[cfg(all(target_os = "windows", not(debug_assertions)))]
    {
        use windows_sys::Win32::System::Recovery::{
            RegisterApplicationRecoveryCallback, RegisterApplicationRestart,
        };
        let cmd: Vec<u16> = "--autostart --recovered\0".encode_utf16().collect();
        unsafe {
            let _ = RegisterApplicationRestart(cmd.as_ptr(), 0);
            let _ = RegisterApplicationRecoveryCallback(
                Some(wer_recovery_callback),
                std::ptr::null(),
                5_000,
                0,
            );
        }
    }
}

/// Checks real Win32 OS-event window pump responsiveness via SendMessageTimeoutW (SMTO_ABORTIFHUNG).
pub fn is_loop_alive() -> bool {
    #[cfg(target_os = "windows")]
    {
        if !OS_EVENTS_READY.load(Ordering::Acquire) {
            return true;
        }
        let raw = OS_EVENT_HWND.load(Ordering::Acquire);
        if raw == 0 {
            return false;
        }
        use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_NULL,
        };
        let mut res: usize = 0;
        let ok = unsafe {
            SendMessageTimeoutW(
                raw as HWND,
                WM_NULL,
                0 as WPARAM,
                0 as LPARAM,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                500,
                &mut res,
            )
        };
        ok != 0
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

pub fn shutdown_os_event_monitor() {
    #[cfg(target_os = "windows")]
    {
        let ip_handle = IP_NOTIFY_HANDLE.swap(0, Ordering::SeqCst);
        if ip_handle != 0 {
            use windows_sys::Win32::Foundation::HANDLE;
            use windows_sys::Win32::NetworkManagement::IpHelper::CancelMibChangeNotify2;
            unsafe {
                let _ = CancelMibChangeNotify2(ip_handle as HANDLE);
            }
        }
        let raw = OS_EVENT_HWND.swap(0, Ordering::SeqCst);
        if raw != 0 {
            use windows_sys::Win32::Foundation::HWND;
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
            unsafe {
                let _ = PostMessageW(raw as HWND, WM_CLOSE, 0, 0);
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, NO_ERROR, WPARAM};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        MibDeleteInstance, NotifyIpInterfaceChange, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        CreateMemoryResourceNotification, QueryMemoryResourceNotification,
        LowMemoryResourceNotification,
    };
    use windows_sys::Win32::System::Power::RegisterPowerSettingNotification;
    use windows_sys::Win32::System::RemoteDesktop::{
        WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows_sys::Win32::System::SystemServices::GUID_POWER_SAVING_STATUS;
    use windows_sys::Win32::System::Threading::{
        CreateEventW, WaitForMultipleObjects, INFINITE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW,
        TranslateMessage, GWLP_USERDATA, HWND_MESSAGE, MSG, WM_CLOSE, WM_DESTROY,
        WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_TIMECHANGE, WNDCLASSEXW,
    };

    const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
    const PBT_APMSUSPEND: usize = 0x0004;
    const PBT_APMRESUMESUSPENDED: usize = 0x0007;
    const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
    const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
    const PBT_POWERSETTINGCHANGE: usize = 0x8013;

    const WTS_CONSOLE_CONNECT: usize = 0x1;
    const WTS_CONSOLE_DISCONNECT: usize = 0x2;
    const WTS_SESSION_LOCK: usize = 0x7;
    const WTS_SESSION_UNLOCK: usize = 0x8;

    #[repr(C)]
    struct PowerBroadcastSetting {
        power_setting: GUID,
        data_length: u32,
        data: [u8; 1],
    }

    struct OsEventContext {
        app: AppHandle,
    }

    unsafe extern "system" fn os_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const OsEventContext;
        if let Some(ctx) = ptr.as_ref() {
            match msg {
                WM_POWERBROADCAST => {
                    match wparam {
                        PBT_APMSUSPEND => {
                            guardian::record_suspend_timestamp(Some(now_epoch_ms()));
                        }
                        PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPENDED => {
                            guardian::record_suspend_timestamp(None);
                            if let Some(sched) = ctx.app.try_state::<SchedulerEngine>() {
                                sched.reconcile_after_resume(&ctx.app);
                            }
                            sync_adaptive_from_app(&ctx.app);
                            tray::sync_from_app(&ctx.app);
                        }
                        PBT_APMPOWERSTATUSCHANGE => {
                            sync_adaptive_from_app(&ctx.app);
                        }
                        PBT_POWERSETTINGCHANGE if lparam != 0 => {
                            let setting = &*(lparam as *const PowerBroadcastSetting);
                            let matches_power_saving = setting.power_setting.data1
                                == GUID_POWER_SAVING_STATUS.data1
                                && setting.power_setting.data2 == GUID_POWER_SAVING_STATUS.data2
                                && setting.power_setting.data3 == GUID_POWER_SAVING_STATUS.data3
                                && setting.power_setting.data4 == GUID_POWER_SAVING_STATUS.data4;
                            if matches_power_saving && setting.data_length >= 1 {
                                os_runtime::set_power_saver_active(setting.data[0] != 0);
                                sync_adaptive_from_app(&ctx.app);
                            }
                        }
                        _ => {}
                    }
                    return 1;
                }
                WM_TIMECHANGE => {
                    if let Some(sched) = ctx.app.try_state::<SchedulerEngine>() {
                        sched.wake();
                    }
                    return 0;
                }
                WM_WTSSESSION_CHANGE => {
                    match wparam {
                        WTS_SESSION_LOCK | WTS_CONSOLE_DISCONNECT => {
                            os_runtime::set_session_locked(true);
                            sync_adaptive_from_app(&ctx.app);
                        }
                        WTS_SESSION_UNLOCK | WTS_CONSOLE_CONNECT => {
                            os_runtime::set_session_locked(false);
                            sync_adaptive_from_app(&ctx.app);
                            tray::sync_from_app(&ctx.app);
                        }
                        _ => {}
                    }
                    return 0;
                }
                WM_QUERYENDSESSION => {
                    return 1;
                }
                WM_ENDSESSION => {
                    if wparam != 0 {
                        guardian::signal_clean_exit();
                        if let Some(db) = ctx.app.try_state::<ScheduleDb>() {
                            let _ = db; // Keep redb reference explicit across shutdown boundary
                        }
                    }
                    return 0;
                }
                WM_CLOSE => {
                    let _ = WTSUnRegisterSessionNotification(hwnd);
                    let _ = DestroyWindow(hwnd);
                    return 0;
                }
                WM_DESTROY => {
                    OS_EVENT_HWND.store(0, Ordering::SeqCst);
                    OS_EVENTS_READY.store(false, Ordering::SeqCst);
                    let boxed_ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut OsEventContext;
                    if !boxed_ptr.is_null() {
                        drop(Box::from_raw(boxed_ptr));
                    }
                    PostQuitMessage(0);
                    return 0;
                }
                _ => {}
            }
        } else if msg == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    unsafe extern "system" fn ip_interface_change_callback(
        _caller_context: *const std::ffi::c_void,
        _row: *const MIB_IPINTERFACE_ROW,
        notification_type: MIB_NOTIFICATION_TYPE,
    ) {
        if guardian::is_clean_exit_requested() || notification_type == MibDeleteInstance {
            return;
        }
        crate::ota::notify_network_online();
        crate::remote_control::notify_network_online();
    }

    pub fn spawn_listeners(app: AppHandle) {
        let app_msg = app.clone();
        std::thread::Builder::new()
            .name("scheduleme-os-events".to_string())
            .stack_size(128 * 1024)
            .spawn(move || unsafe {
                let h_instance = GetModuleHandleW(std::ptr::null());
                let class_name: Vec<u16> = "ScheduleMe_OsEventsWnd\0".encode_utf16().collect();
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(os_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: h_instance,
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: std::ptr::null_mut(),
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                    hIconSm: std::ptr::null_mut(),
                };
                let _ = RegisterClassExW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    h_instance,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return;
                }

                let ctx = Box::into_raw(Box::new(OsEventContext { app: app_msg }));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx as isize);
                OS_EVENT_HWND.store(hwnd as isize, Ordering::SeqCst);
                OS_EVENTS_READY.store(true, Ordering::Release);

                let _ = WTSRegisterSessionNotification(hwnd, 0);
                let _pwr = RegisterPowerSettingNotification(
                    hwnd,
                    &GUID_POWER_SAVING_STATUS,
                    0,
                );

                let mut ip_notify: HANDLE = std::ptr::null_mut();
                if NotifyIpInterfaceChange(
                    AF_UNSPEC,
                    Some(ip_interface_change_callback),
                    std::ptr::null(),
                    false,
                    &mut ip_notify,
                ) == NO_ERROR
                    && !ip_notify.is_null()
                {
                    IP_NOTIFY_HANDLE.store(ip_notify as isize, Ordering::SeqCst);
                }

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .ok();

        // Kernel Low-Memory resource watcher (0% CPU until Windows flags memory pressure)
        std::thread::Builder::new()
            .name("scheduleme-lowmem-watch".to_string())
            .stack_size(128 * 1024)
            .spawn(move || unsafe {
                let h_low_mem = CreateMemoryResourceNotification(LowMemoryResourceNotification);
                if h_low_mem.is_null() {
                    return;
                }
                let ev_name: Vec<u16> =
                    format!("Local\\ScheduleMe_CleanExit_{}\0", guardian::supervisor_scope())
                        .encode_utf16()
                        .collect();
                let h_exit = CreateEventW(std::ptr::null(), 1, 0, ev_name.as_ptr());

                while !guardian::is_clean_exit_requested() {
                    let handles = [h_low_mem, h_exit];
                    let count = if h_exit.is_null() { 1 } else { 2 };
                    let wait = WaitForMultipleObjects(count, handles.as_ptr(), 0, INFINITE);
                    if wait != 0 || guardian::is_clean_exit_requested() {
                        break;
                    }

                    os_runtime::set_kernel_low_memory(true);
                    sync_adaptive_from_app(&app);

                    // Back off while kernel low-memory stays asserted, waking immediately on clean exit
                    loop {
                        if guardian::is_clean_exit_requested() {
                            break;
                        }
                        if !h_exit.is_null() {
                            let w_exit = windows_sys::Win32::System::Threading::WaitForSingleObject(
                                h_exit,
                                15_000,
                            );
                            if w_exit == 0 {
                                break;
                            }
                        } else {
                            std::thread::sleep(std::time::Duration::from_secs(15));
                        }
                        let mut active: i32 = 0;
                        let ok = QueryMemoryResourceNotification(h_low_mem, &mut active);
                        if ok == 0 || active == 0 {
                            os_runtime::set_kernel_low_memory(false);
                            sync_adaptive_from_app(&app);
                            break;
                        }
                    }
                }

                let _ = CloseHandle(h_low_mem);
                if !h_exit.is_null() {
                    let _ = CloseHandle(h_exit);
                }
            })
            .ok();
    }
}

pub fn spawn_system_listeners(app: AppHandle) {
    #[cfg(target_os = "windows")]
    win::spawn_listeners(app);
    #[cfg(not(target_os = "windows"))]
    let _ = app;
}
