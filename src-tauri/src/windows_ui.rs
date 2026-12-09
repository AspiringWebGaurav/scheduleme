use crate::db::ScheduleDb;
use crate::guardian;
use crate::os_runtime;
use crate::ota;
use crate::power;
use crate::scheduler::SchedulerEngine;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

static WARNING_PENDING_REVEAL_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

fn epoch_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn is_warning_reveal_pending() -> bool {
    let until = WARNING_PENDING_REVEAL_UNTIL_MS.load(Ordering::Acquire);
    until > 0 && epoch_ms_now() < until
}

pub fn is_main_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false))
}

pub fn is_warning_visible(app: &AppHandle) -> bool {
    app.get_webview_window("warning")
        .is_some_and(|w| w.is_visible().unwrap_or(false))
}

pub fn is_any_ui_visible(app: &AppHandle) -> bool {
    is_main_visible(app) || is_warning_visible(app)
}

/// Prepares synchronous initial bootstrap script + matching theme background so the first painted frame is already complete.
fn prepare_initial_window_payload(app: &AppHandle) -> (String, Color) {
    let boot_opt = match (app.try_state::<ScheduleDb>(), app.try_state::<SchedulerEngine>()) {
        (Some(db), Some(scheduler)) => crate::build_bootstrap_data(&db, &scheduler).ok(),
        _ => None,
    };

    let dark_mode = boot_opt
        .as_ref()
        .map(|b| b.settings.dark_mode)
        .unwrap_or(false);
    let bg_color = if dark_mode {
        Color(9, 9, 11, 255)
    } else {
        Color(255, 255, 255, 255)
    };
    let bg_hex = if dark_mode { "#09090b" } else { "#ffffff" };
    let color_scheme = if dark_mode { "dark" } else { "light" };

    let script = if let Some(boot) = boot_opt {
        if let Ok(json) = serde_json::to_string(&boot) {
            let safe_json = json.replace("</", "<\\/");
            format!(
                "window.__SCHEDULEME_BOOT__ = {};document.documentElement.style.backgroundColor='{}';document.documentElement.style.colorScheme='{}';document.documentElement.classList.toggle('dark',{});",
                safe_json, bg_hex, color_scheme, dark_mode
            )
        } else {
            format!(
                "document.documentElement.style.backgroundColor='{}';document.documentElement.style.colorScheme='{}';document.documentElement.classList.toggle('dark',{});",
                bg_hex, color_scheme, dark_mode
            )
        }
    } else {
        format!(
            "document.documentElement.style.backgroundColor='{}';document.documentElement.style.colorScheme='{}';document.documentElement.classList.toggle('dark',{});",
            bg_hex, color_scheme, dark_mode
        )
    };

    (script, bg_color)
}

#[cfg(target_os = "windows")]
fn force_foreground_window(win: &WebviewWindow, keep_topmost: bool) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId,
        IsIconic, SetForegroundWindow, SetWindowPos, ShowWindow, HWND_NOTOPMOST, HWND_TOPMOST,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW,
    };

    if let Ok(hwnd) = win.hwnd() {
        let raw_hwnd = hwnd.0 as HWND;
        unsafe {
            let _ = AllowSetForegroundWindow(u32::MAX);
            if IsIconic(raw_hwnd) != 0 {
                let _ = ShowWindow(raw_hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(raw_hwnd, SW_SHOW);
            }

            if keep_topmost {
                // Destructive warning modal stays strictly HWND_TOPMOST (zero Z-order drop or flicker)
                let _ = SetWindowPos(
                    raw_hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            } else {
                // Standard main window: pulse topmost -> notopmost to raise cleanly without sticking above other apps
                let _ = SetWindowPos(
                    raw_hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = SetWindowPos(
                    raw_hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
            }

            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let win_tid = GetWindowThreadProcessId(raw_hwnd, std::ptr::null_mut());
            let fg_tid = if !fg.is_null() {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            } else {
                0
            };

            let attached_fg = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
            let attached_win = win_tid != 0 && win_tid != cur_tid && AttachThreadInput(win_tid, cur_tid, 1) != 0;

            let _ = BringWindowToTop(raw_hwnd);
            let _ = SetForegroundWindow(raw_hwnd);
            let _ = SetActiveWindow(raw_hwnd);
            let _ = SetFocus(raw_hwnd);

            if attached_win {
                let _ = AttachThreadInput(win_tid, cur_tid, 0);
            }
            if attached_fg {
                let _ = AttachThreadInput(fg_tid, cur_tid, 0);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn force_foreground_window(_win: &WebviewWindow, _keep_topmost: bool) {}

/// Forces sharp 0px square DWM window corners persistently on Windows 11 using a cached dwmapi function pointer.
#[cfg(target_os = "windows")]
fn enforce_square_dwm_frame(raw_hwnd: windows_sys::Win32::Foundation::HWND, is_warning: bool) {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    type DwmSetWindowAttributeFn = unsafe extern "system" fn(
        hwnd: windows_sys::Win32::Foundation::HWND,
        dw_attribute: u32,
        pv_attribute: *const std::ffi::c_void,
        cb_attribute: u32,
    ) -> i32;

    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_DONOTROUND: u32 = 1;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;
    // COLORREF is 0x00BBGGRR: Crimson Red #DC2626 -> 0x002626DC
    const WARNING_BORDER_BGR: u32 = 0x0026_26DC;

    static DWM_SET_ATTR: OnceLock<Option<DwmSetWindowAttributeFn>> = OnceLock::new();
    let Some(dwm_set_attr) = *DWM_SET_ATTR.get_or_init(|| unsafe {
        let module = LoadLibraryA(c"dwmapi.dll".as_ptr() as *const u8);
        if module.is_null() {
            return None;
        }
        GetProcAddress(module, c"DwmSetWindowAttribute".as_ptr() as *const u8)
            .map(|p| std::mem::transmute::<_, DwmSetWindowAttributeFn>(p))
    }) else {
        return;
    };

    unsafe {
        let corner_pref = DWMWCP_DONOTROUND;
        let _ = dwm_set_attr(
            raw_hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );

        let border_color = if is_warning {
            WARNING_BORDER_BGR
        } else {
            DWMWA_COLOR_NONE
        };
        let _ = dwm_set_attr(
            raw_hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const u32 as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Applies sharp 0px DWM window corners, crimson danger border for warning, and removes Move/Size menu items without moving the window.
fn apply_window_frame_style(win: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::HWND;
        #[cfg(not(debug_assertions))]
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMenu, RemoveMenu, MF_BYCOMMAND, SC_MOVE, SC_SIZE,
        };
        #[cfg(debug_assertions)]
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMenu, RemoveMenu, MF_BYCOMMAND, SC_SIZE,
        };

        if let Ok(hwnd) = win.hwnd() {
            let raw_hwnd = hwnd.0 as HWND;
            enforce_square_dwm_frame(raw_hwnd, win.label() == "warning");
            unsafe {
                let hmenu = GetSystemMenu(raw_hwnd, 0);
                if !hmenu.is_null() {
                    #[cfg(not(debug_assertions))]
                    let _ = RemoveMenu(hmenu, SC_MOVE, MF_BYCOMMAND);
                    let _ = RemoveMenu(hmenu, SC_SIZE, MF_BYCOMMAND);
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = win;
}

/// Locks fixed centered placement by stripping Win32 Move/Size system menu commands and centering cleanly.
fn lock_window_fixed_center(win: &WebviewWindow) {
    apply_window_frame_style(win);
    let _ = win.center();
}

fn is_scheduler_in_warning(app: &AppHandle) -> bool {
    app.try_state::<SchedulerEngine>()
        .is_some_and(|s| {
            let snap = s.snapshot();
            snap.armed && snap.in_warning
        })
}

fn reveal_window_on_main(app: &AppHandle, label: &str, refocus_if_visible: bool) {
    if label != "main" && label != "warning" {
        return;
    }
    if label == "main" && (app.get_webview_window("warning").is_some() || is_scheduler_in_warning(app)) {
        return;
    }
    if label == "warning" {
        WARNING_PENDING_REVEAL_UNTIL_MS.store(0, Ordering::Release);
        if !is_scheduler_in_warning(app) {
            return;
        }
        if is_main_visible(app) {
            close_main_window_on_main(app);
        }
    }
    if let Some(win) = app.get_webview_window(label) {
        let is_warning = label == "warning";
        let was_visible = win.is_visible().unwrap_or(false);
        if !was_visible {
            power::enter_active_ui_mode();
            if is_warning {
                let _ = win.set_always_on_top(true);
            }
            lock_window_fixed_center(&win);
            let _ = win.show();
            force_foreground_window(&win, is_warning);
            let _ = win.set_focus();
            focus_webview_content(&win);
            if label == "main" {
                ota::set_main_ui_active(true);
                let _ = app.emit("scheduleme://ota-status", &ota::get_status());
            }
        } else if refocus_if_visible && is_warning {
            let _ = win.set_always_on_top(true);
            apply_window_frame_style(&win);
            force_foreground_window(&win, true);
            let _ = win.set_focus();
            focus_webview_content(&win);
        }
    }
}

/// Reveals and focuses a pre-painted UI window; safe, shake-free, and dispatched on the Win32 UI thread.
pub fn reveal_window(app: &AppHandle, label: &str) {
    let app_handle = app.clone();
    let label_owned = label.to_string();
    let _ = app.run_on_main_thread(move || {
        reveal_window_on_main(&app_handle, &label_owned, label_owned == "warning");
    });
}

fn spawn_reveal_fallback(app: AppHandle, label: &'static str) {
    let delay_ms = if label == "warning" { 750 } else { 650 };
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            reveal_window_on_main(&app_handle, label, false);
        });
    });
}

/// Moves keyboard focus into WebView2 content so dev hotkeys (Ctrl+R/F5/F12) and inputs work immediately.
fn focus_webview_content(win: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        let _ = win.with_webview(|wv| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC;
            let _ = wv
                .controller()
                .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = win;
}

/// Locks browser devtools/hotkeys/context menus in production and attaches WebView2 ProcessFailed self-healing.
fn apply_webview_mode(win: &WebviewWindow, app: &AppHandle, label: &str) {
    lock_window_fixed_center(win);
    if let Ok(icon) = tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png")) {
        let _ = win.set_icon(icon);
    }
    #[cfg(target_os = "windows")]
    {
        let app_clone = app.clone();
        let label_owned = label.to_string();
        let _ = win.with_webview(move |wv| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2Settings3, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
            };
            use webview2_com::ProcessFailedEventHandler;
            use windows_core::Interface;

            let controller = wv.controller();
            let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);

            if let Ok(core) = controller.CoreWebView2() {
                if let Ok(settings) = core.Settings() {
                    let dev_mode = cfg!(debug_assertions);
                    let _ = settings.SetAreDefaultContextMenusEnabled(dev_mode);
                    let _ = settings.SetAreDevToolsEnabled(dev_mode);
                    let _ = settings.SetIsZoomControlEnabled(dev_mode);
                    if let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() {
                        let _ = settings3.SetAreBrowserAcceleratorKeysEnabled(dev_mode);
                    }
                }

                // Isolate WebView2 crashes/unresponsive hangs: record GPU fallback & rebuild broken UI without disturbing timer/tray
                let mut pf_token: i64 = 0;
                let pf_handler = ProcessFailedEventHandler::create(Box::new(move |_, _| {
                    os_runtime::record_webview_gpu_failure();
                    let app_rec = app_clone.clone();
                    let lbl = label_owned.clone();
                    tauri::async_runtime::spawn(async move {
                        guardian::record_component_restart("webview");
                        let was_visible = app_rec
                            .get_webview_window(&lbl)
                            .is_some_and(|w| w.is_visible().unwrap_or(false));
                        if let Some(broken) = app_rec.get_webview_window(&lbl) {
                            let _ = broken.destroy();
                        }
                        if was_visible {
                            tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                            if lbl == "warning" {
                                open_warning_window(&app_rec);
                            } else {
                                open_main_window(&app_rec);
                            }
                        }
                    });
                    Ok(())
                }));
                let _ = core.add_ProcessFailed(&pf_handler, &mut pf_token);
            }

            // Native WebView2 dev-only hard refresh handler (Ctrl+R / Ctrl+Shift+R / F5); completely absent in release builds
            #[cfg(debug_assertions)]
            {
                use webview2_com::AcceleratorKeyPressedEventHandler;
                use webview2_com::Microsoft::Web::WebView2::Win32::{
                    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
                    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
                };
                use windows_core::w;
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_F5};

                let handler = AcceleratorKeyPressedEventHandler::create(Box::new(
                    |ctrl_opt, args_opt| {
                        let (Some(ctrl), Some(args)) = (ctrl_opt, args_opt) else {
                            return Ok(());
                        };
                        let mut kind = Default::default();
                        let mut vk = 0u32;
                        let _ = args.KeyEventKind(&mut kind);
                        let _ = args.VirtualKey(&mut vk);

                        let is_keydown = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                            || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
                        if !is_keydown {
                            return Ok(());
                        }

                        let ctrl_pressed = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                        let is_reload_key = (ctrl_pressed && vk == 0x52) || vk == VK_F5 as u32;
                        if is_reload_key {
                            let _ = args.SetHandled(true);
                            if let Ok(core) = ctrl.CoreWebView2() {
                                let _ = core.CallDevToolsProtocolMethod(
                                    w!("Network.clearBrowserCache"),
                                    w!("{}"),
                                    None,
                                );
                                let script_res = core.ExecuteScript(
                                    w!("(function(){if(window.__schedulemeHardRefresh){window.__schedulemeHardRefresh();}else{window.location.reload();}})()"),
                                    None,
                                );
                                if script_res.is_err() {
                                    let _ = core.Reload();
                                }
                            }
                        }
                        Ok(())
                    },
                ));
                let mut token: i64 = 0;
                let _ = controller.add_AcceleratorKeyPressed(&handler, &mut token);
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (win, app, label);
}

/// Evicts a hidden `main` WebView2 host when OS low-memory/constrained standby hits (~100MB RAM reclaimed).
pub fn evict_hidden_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        if !win.is_visible().unwrap_or(false) {
            let _ = win.destroy();
        }
    }
}

/// Suspends hidden WebView2 scripts/compositor and drops Chromium RAM/VRAM caches while preserving instant resume.
fn suspend_webview_memory(win: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        let _ = win.with_webview(|wv| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            };
            use webview2_com::TrySuspendCompletedHandler;
            use windows_core::Interface;

            if let Ok(core) = wv.controller().CoreWebView2() {
                if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                    let _ = core19
                        .SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
                }
                if let Ok(core3) = core.cast::<ICoreWebView2_3>() {
                    let handler = TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(())));
                    let _ = core3.TrySuspend(&handler);
                }
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = win;
}

/// Immediately resumes a suspended WebView2 host for <10ms hardware-accelerated tray reopen.
fn resume_webview_instant(win: &WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        let _ = win.with_webview(|wv| unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::{
                ICoreWebView2_19, ICoreWebView2_3, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
            };
            use windows_core::Interface;

            if let Ok(core) = wv.controller().CoreWebView2() {
                if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                    let _ = core19
                        .SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
                }
                if let Ok(core3) = core.cast::<ICoreWebView2_3>() {
                    let _ = core3.Resume();
                }
            }
        });
    }
    #[cfg(not(target_os = "windows"))]
    let _ = win;
}

pub fn trim_hidden_main_memory(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        if !win.is_visible().unwrap_or(false) {
            suspend_webview_memory(&win);
        }
    }
}

fn open_main_window_on_main(app: &AppHandle) {
    if is_scheduler_in_warning(app)
        || app
            .get_webview_window("warning")
            .is_some_and(|w| w.is_visible().unwrap_or(false))
    {
        open_warning_window_on_main(app);
        return;
    }

    power::enter_active_ui_mode();

    if let Some(win) = app.get_webview_window("main") {
        let was_visible = win.is_visible().unwrap_or(false);
        let was_minimized = win.is_minimized().unwrap_or(false);
        ota::set_main_ui_active(true);
        resume_webview_instant(&win);
        if was_minimized {
            let _ = win.unminimize();
        }
        if !was_visible || was_minimized {
            lock_window_fixed_center(&win);
        } else {
            apply_window_frame_style(&win);
        }
        let _ = win.show();
        force_foreground_window(&win, false);
        let _ = win.set_focus();
        if !was_visible || was_minimized {
            focus_webview_content(&win);
        }

        if let Some(scheduler) = app.try_state::<SchedulerEngine>() {
            let _ = app.emit("scheduleme://state-changed", &scheduler.snapshot());
        }
        let _ = app.emit("scheduleme://ota-status", &ota::get_status());
        ota::notify_window_opened();
        return;
    }

    let (init_script, bg_color) = prepare_initial_window_payload(app);

    let builder = WebviewWindowBuilder::new(
        app,
        "main",
        WebviewUrl::App("index.html?view=main".into()),
    )
    .title("ScheduleMe")
    .inner_size(780.0, 540.0)
    .resizable(false)
    .maximizable(false)
    .minimizable(true)
    .decorations(false)
    .shadow(true)
    .background_color(bg_color)
    .center()
    .visible(false)
    .focused(true)
    .devtools(cfg!(debug_assertions))
    .zoom_hotkeys_enabled(cfg!(debug_assertions))
    .disable_drag_drop_handler()
    .initialization_script(&init_script);

    #[cfg(target_os = "windows")]
    let builder = if let Some(gpu_args) = os_runtime::webview_gpu_args_for_current_system() {
        builder.additional_browser_args(gpu_args)
    } else {
        builder
    };

    if let Ok(win) = builder.build() {
        apply_webview_mode(&win, app, "main");
        let app_handle = app.clone();
        let win_handle = win.clone();
        win.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                close_main_window(&app_handle);
            }
            tauri::WindowEvent::ScaleFactorChanged { .. } => {
                lock_window_fixed_center(&win_handle);
            }
            _ => {}
        });
        spawn_reveal_fallback(app.clone(), "main");
        ota::set_main_ui_active(true);
        ota::notify_window_opened();
    }
}

pub fn open_main_window(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        open_main_window_on_main(&app_handle);
    });
}

/// Hides window to tray, suspends WebView2 GPU/JS memory & trims standby RAM while preserving instant reopen.
fn close_main_window_on_main(app: &AppHandle) {
    ota::set_main_ui_active(false);
    ota::clear_ui_activity();
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
        suspend_webview_memory(&win);
    }
    ota::notify_scheduler_idle(app);
    let (armed, in_warning) = app
        .try_state::<SchedulerEngine>()
        .map(|s| {
            let snap = s.snapshot();
            (snap.armed, snap.in_warning)
        })
        .unwrap_or((false, false));
    power::enter_tray_standby_mode(armed);
    let _ = os_runtime::apply_adaptive_policy(app, false, armed, in_warning);
}

pub fn close_main_window(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        close_main_window_on_main(&app_handle);
    });
}

fn open_warning_window_on_main(app: &AppHandle) {
    if !is_scheduler_in_warning(app) {
        return;
    }

    // Always close main UI cleanly to system tray so only the destructive warning modal shows
    if is_main_visible(app) {
        close_main_window_on_main(app);
    }
    power::enter_active_ui_mode();
    let _ = os_runtime::apply_adaptive_policy(app, true, true, true);

    if let Some(win) = app.get_webview_window("warning") {
        WARNING_PENDING_REVEAL_UNTIL_MS.store(0, Ordering::Release);
        let was_visible = win.is_visible().unwrap_or(false);
        let was_minimized = win.is_minimized().unwrap_or(false);
        resume_webview_instant(&win);
        if was_minimized {
            let _ = win.unminimize();
        }
        let _ = win.set_always_on_top(true);
        if !was_visible || was_minimized {
            lock_window_fixed_center(&win);
            let _ = win.show();
        } else {
            apply_window_frame_style(&win);
        }
        force_foreground_window(&win, true);
        let _ = win.set_focus();
        focus_webview_content(&win);
        if let Some(scheduler) = app.try_state::<SchedulerEngine>() {
            let _ = app.emit("scheduleme://state-changed", &scheduler.snapshot());
        }
        let _ = win.eval("window.__schedulemeRefreshWarning && window.__schedulemeRefreshWarning();");
        return;
    }

    let (init_script, bg_color) = prepare_initial_window_payload(app);

    let build_warning_window = || {
        let builder = WebviewWindowBuilder::new(
            app,
            "warning",
            WebviewUrl::App("index.html?view=warning".into()),
        )
        .title("ScheduleMe — Shutdown Soon")
        .inner_size(430.0, 232.0)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .always_on_top(true)
        .shadow(true)
        .background_color(bg_color)
        .center()
        .visible(false)
        .focused(true)
        .devtools(cfg!(debug_assertions))
        .zoom_hotkeys_enabled(cfg!(debug_assertions))
        .disable_drag_drop_handler()
        .initialization_script(&init_script);

        #[cfg(target_os = "windows")]
        let builder = if let Some(gpu_args) = os_runtime::webview_gpu_args_for_current_system() {
            builder.additional_browser_args(gpu_args)
        } else {
            builder
        };

        builder.build()
    };

    let win_res = match build_warning_window() {
        Ok(w) => Ok(w),
        Err(first_err) => {
            eprintln!("[ScheduleMe] Warning window build failed, retrying once: {}", first_err);
            if let Some(stale) = app.get_webview_window("warning") {
                let _ = stale.destroy();
            }
            build_warning_window()
        }
    };

    if let Ok(win) = win_res {
        WARNING_PENDING_REVEAL_UNTIL_MS.store(epoch_ms_now().saturating_add(1200), Ordering::Release);
        apply_webview_mode(&win, app, "warning");
        let app_handle = app.clone();
        let win_handle = win.clone();
        win.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                if !is_scheduler_in_warning(&app_handle) {
                    close_warning_window(&app_handle);
                } else {
                    force_foreground_window(&win_handle, true);
                }
            }
            tauri::WindowEvent::ScaleFactorChanged { .. } => {
                lock_window_fixed_center(&win_handle);
            }
            _ => {}
        });
        spawn_reveal_fallback(app.clone(), "warning");
    }
}

pub fn open_warning_window(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        open_warning_window_on_main(&app_handle);
    });
}

fn close_warning_window_on_main(app: &AppHandle) {
    WARNING_PENDING_REVEAL_UNTIL_MS.store(0, Ordering::Release);
    if let Some(win) = app.get_webview_window("warning") {
        let _ = win.set_always_on_top(false);
        let _ = win.hide();
        suspend_webview_memory(&win);
    }
    if !is_main_visible(app) {
        let armed = app
            .try_state::<SchedulerEngine>()
            .is_some_and(|s| s.is_armed());
        power::enter_tray_standby_mode(armed);
        let _ = os_runtime::apply_adaptive_policy(app, false, armed, false);
    }
}

pub fn close_warning_window(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        close_warning_window_on_main(&app_handle);
    });
}

pub fn destroy_all_windows(app: &AppHandle) {
    ota::set_main_ui_active(false);
    if let Some(win) = app.get_webview_window("warning") {
        let _ = win.destroy();
    }
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.destroy();
    }
}
