use crate::db::{PowerAction, ScheduleDb};
use crate::ota;
use crate::scheduler::{now_epoch_ms, SchedulerEngine, SchedulerSnapshot};
use crate::windows_ui;
use std::sync::{Mutex, OnceLock};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

pub const TRAY_MENU_ID_STATUS: &str = "status_header";
pub const TRAY_MENU_ID_STOP: &str = "cancel_shutdown";
pub const TRAY_MENU_ID_SHUTDOWN_NOW: &str = "shutdown_now_warn";
pub const TRAY_MENU_ID_RESTART_NOW: &str = "restart_now_warn";
pub const TRAY_MENU_ID_OPEN: &str = "open_main";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayPresetDef {
    pub id: &'static str,
    pub minutes: u32,
    pub label: &'static str,
}

/// Fixed 9 tray durations in exact order: 10m, 15m, 30m, 1h, 1h 15m, 1h 30m, 2h, 2h 15m, 2h 30m.
pub const FIXED_TRAY_PRESETS: [TrayPresetDef; 9] = [
    TrayPresetDef {
        id: "p10",
        minutes: 10,
        label: "10 min",
    },
    TrayPresetDef {
        id: "p15",
        minutes: 15,
        label: "15 min",
    },
    TrayPresetDef {
        id: "p30",
        minutes: 30,
        label: "30 min",
    },
    TrayPresetDef {
        id: "p60",
        minutes: 60,
        label: "1 hour",
    },
    TrayPresetDef {
        id: "p75",
        minutes: 75,
        label: "1h 15m",
    },
    TrayPresetDef {
        id: "p90",
        minutes: 90,
        label: "1h 30m",
    },
    TrayPresetDef {
        id: "p120",
        minutes: 120,
        label: "2 hours",
    },
    TrayPresetDef {
        id: "p135",
        minutes: 135,
        label: "2h 15m",
    },
    TrayPresetDef {
        id: "p150",
        minutes: 150,
        label: "2h 30m",
    },
];

const IDLE_ICON_BYTES: &[u8] = include_bytes!("../icons/32x32.png");
const ARMED_ICON_BYTES: &[u8] = include_bytes!("../icons/32x32-armed.png");
const WARNING_ICON_BYTES: &[u8] = include_bytes!("../icons/32x32-warning.png");

pub const ICON_IDLE: u8 = 0;
pub const ICON_ARMED: u8 = 1;
pub const ICON_WARNING: u8 = 2;

static IDLE_ICON: OnceLock<Option<Image<'static>>> = OnceLock::new();
static ARMED_ICON: OnceLock<Option<Image<'static>>> = OnceLock::new();
static WARNING_ICON: OnceLock<Option<Image<'static>>> = OnceLock::new();

fn cached_icon(kind: u8) -> Option<Image<'static>> {
    match kind {
        ICON_WARNING => WARNING_ICON
            .get_or_init(|| Image::from_bytes(WARNING_ICON_BYTES).ok())
            .clone(),
        ICON_ARMED => ARMED_ICON
            .get_or_init(|| Image::from_bytes(ARMED_ICON_BYTES).ok())
            .clone(),
        _ => IDLE_ICON
            .get_or_init(|| Image::from_bytes(IDLE_ICON_BYTES).ok())
            .clone(),
    }
}

pub type TrayState = Mutex<Option<TrayController>>;

pub struct TrayController {
    menu: Menu<Wry>,
    status_item: MenuItem<Wry>,
    stop_item: MenuItem<Wry>,
    last_armed: bool,
    last_presets: Vec<(String, String)>,
    last_status_text: String,
    last_tooltip: String,
    last_icon_kind: u8,
}

fn format_remaining_short(ms: u64) -> String {
    let total_secs = ms.div_ceil(1000);
    if total_secs <= 60 {
        return format!("{}s", total_secs);
    }
    let mins = total_secs.div_ceil(60);
    if mins < 60 {
        return format!("{}m", mins);
    }
    let h = mins / 60;
    let m = mins % 60;
    if m == 0 {
        format!("{}h", h)
    } else {
        format!("{}h {}m", h, m)
    }
}

#[cfg(target_os = "windows")]
fn format_local_clock_hhmm(epoch_ms: u64) -> Option<String> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime,
    };

    const EPOCH_DIFF_TICKS: u64 = 116_444_736_000_000_000;
    let ticks = epoch_ms.saturating_mul(10_000).saturating_add(EPOCH_DIFF_TICKS);
    let ft = FILETIME {
        dwLowDateTime: (ticks & 0xFFFF_FFFF) as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };

    unsafe {
        let mut utc_st: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc_st) == 0 {
            return None;
        }
        let mut local_st: SYSTEMTIME = std::mem::zeroed();
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc_st, &mut local_st) == 0 {
            return None;
        }
        let hour24 = local_st.wHour;
        let am_pm = if hour24 >= 12 { "PM" } else { "AM" };
        let hour12 = match hour24 % 12 {
            0 => 12,
            h => h,
        };
        Some(format!("{}:{:02} {}", hour12, local_st.wMinute, am_pm))
    }
}

#[cfg(not(target_os = "windows"))]
fn format_local_clock_hhmm(_epoch_ms: u64) -> Option<String> {
    None
}

pub fn preset_signature(action: PowerAction) -> Vec<(String, String)> {
    let prefix = if action.is_reboot() { "Reboot in" } else { "Off in" };
    FIXED_TRAY_PRESETS
        .iter()
        .map(|p| (p.id.to_string(), format!("{} {}", prefix, p.label)))
        .collect()
}

pub fn execute_tray_menu_id(
    id: &str,
    db: &ScheduleDb,
    scheduler: &SchedulerEngine,
    app: Option<&AppHandle>,
) -> bool {
    if id == TRAY_MENU_ID_STOP {
        return scheduler.cancel(app).is_ok();
    }
    if id == TRAY_MENU_ID_SHUTDOWN_NOW {
        return scheduler.arm_warning_now(app, PowerAction::Shutdown).is_ok();
    }
    if id == TRAY_MENU_ID_RESTART_NOW {
        return scheduler.arm_warning_now(app, PowerAction::Reboot).is_ok();
    }
    if let Some(preset_id) = id.strip_prefix("preset::") {
        if let Some(p) = FIXED_TRAY_PRESETS.iter().find(|item| item.id == preset_id) {
            let default_action = db.get_settings().map(|s| s.default_action).unwrap_or_default();
            let tray_action = if default_action.is_reboot() {
                PowerAction::Reboot
            } else {
                PowerAction::Shutdown
            };
            let _ = db.record_preset_use(p.id, now_epoch_ms());
            return scheduler
                .arm_seconds(
                    app,
                    (p.minutes as u64) * 60,
                    p.label.to_string(),
                    "tray".to_string(),
                    tray_action,
                )
                .is_ok();
        }
    }
    false
}

pub fn compute_display(snap: &SchedulerSnapshot) -> (u8, String, String) {
    let raw_ver = ota::resolve_current_version();
    let trimmed_ver = raw_ver.trim().trim_start_matches('v');
    let ver = if trimmed_ver.is_empty() { "0.0.1" } else { trimmed_ver };

    if snap.armed {
        let icon_kind = if snap.in_warning {
            ICON_WARNING
        } else {
            ICON_ARMED
        };
        let short_rem = format_remaining_short(snap.remaining_ms);
        let verb = match snap.action.unwrap_or_default() {
            PowerAction::Reboot => "Reboot in",
            PowerAction::Focus => "Focus ·",
            PowerAction::Shutdown => "Off in",
        };
        let menu_status = if snap.remaining_ms <= 60_000 {
            format!("{} {}", verb, short_rem)
        } else if let Some(clock) = snap.target_epoch_ms.and_then(format_local_clock_hhmm) {
            format!("{} {} · {}", verb, short_rem, clock)
        } else {
            format!("{} {}", verb, short_rem)
        };
        let tooltip = format!("scm v{} · {} {}", ver, verb, short_rem);
        return (icon_kind, menu_status, tooltip);
    }

    let ota_status = ota::get_status();
    if matches!(ota_status.state.as_str(), "downloading" | "verifying" | "installing") {
        let dl_ver = ota_status
            .latest_version
            .filter(|v| !v.is_empty())
            .map(|v| format!(" v{}", v))
            .unwrap_or_default();
        return (
            ICON_IDLE,
            format!("Updating{}...", dl_ver),
            format!("scm v{} · Updating", ver),
        );
    }

    (
        ICON_IDLE,
        "Ready".to_string(),
        format!("scm v{}", ver),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuRow {
    Item {
        id: String,
        label: String,
        enabled: bool,
    },
    Separator,
}

/// Single-source ordered layout for both the live Windows tray HMENU and unit verification.
pub fn menu_outline(
    status_text: &str,
    armed: bool,
    preset_sig: &[(String, String)],
) -> Vec<TrayMenuRow> {
    let mut rows = Vec::with_capacity(preset_sig.len() + 8);
    rows.push(TrayMenuRow::Item {
        id: TRAY_MENU_ID_STATUS.to_string(),
        label: status_text.to_string(),
        enabled: false,
    });
    if armed {
        rows.push(TrayMenuRow::Item {
            id: TRAY_MENU_ID_STOP.to_string(),
            label: "Stop".to_string(),
            enabled: true,
        });
    }
    rows.push(TrayMenuRow::Separator);
    for (pid, title) in preset_sig {
        rows.push(TrayMenuRow::Item {
            id: format!("preset::{}", pid),
            label: title.clone(),
            enabled: true,
        });
    }
    rows.push(TrayMenuRow::Separator);
    rows.push(TrayMenuRow::Item {
        id: TRAY_MENU_ID_SHUTDOWN_NOW.to_string(),
        label: "Shut down now".to_string(),
        enabled: true,
    });
    rows.push(TrayMenuRow::Item {
        id: TRAY_MENU_ID_RESTART_NOW.to_string(),
        label: "Restart now".to_string(),
        enabled: true,
    });
    rows.push(TrayMenuRow::Separator);
    rows.push(TrayMenuRow::Item {
        id: TRAY_MENU_ID_OPEN.to_string(),
        label: "Open".to_string(),
        enabled: true,
    });
    rows
}

type DynamicTrayMenu = (Menu<Wry>, MenuItem<Wry>, MenuItem<Wry>);

fn build_dynamic_menu(
    app: &AppHandle<Wry>,
    status_text: &str,
    armed: bool,
    preset_sig: &[(String, String)],
) -> Result<DynamicTrayMenu, tauri::Error> {
    let outline = menu_outline(status_text, armed, preset_sig);
    let mut status_item: Option<MenuItem<Wry>> = None;
    let mut stop_item: Option<MenuItem<Wry>> = None;
    let mut menu_items: Vec<Box<dyn tauri::menu::IsMenuItem<Wry>>> =
        Vec::with_capacity(outline.len());

    for row in outline {
        match row {
            TrayMenuRow::Separator => {
                menu_items.push(Box::new(PredefinedMenuItem::separator(app)?));
            }
            TrayMenuRow::Item { id, label, enabled } => {
                let item = MenuItem::with_id(app, &id, &label, enabled, None::<&str>)?;
                if id == TRAY_MENU_ID_STATUS {
                    status_item = Some(item.clone());
                } else if id == TRAY_MENU_ID_STOP {
                    stop_item = Some(item.clone());
                }
                menu_items.push(Box::new(item));
            }
        }
    }

    let status_item = match status_item {
        Some(item) => item,
        None => MenuItem::with_id(app, TRAY_MENU_ID_STATUS, status_text, false, None::<&str>)?,
    };
    let stop_item = match stop_item {
        Some(item) => item,
        None => MenuItem::with_id(app, TRAY_MENU_ID_STOP, "Stop", true, None::<&str>)?,
    };

    let refs: Vec<&dyn tauri::menu::IsMenuItem<Wry>> =
        menu_items.iter().map(|b| b.as_ref()).collect();
    let menu = Menu::with_items(app, &refs)?;
    Ok((menu, status_item, stop_item))
}

pub fn init_tray(app: &AppHandle, db: &ScheduleDb, snap: &SchedulerSnapshot) -> Result<(), String> {
    let default_action = db.get_settings().map(|s| s.default_action).unwrap_or_default();
    let preset_sig = preset_signature(default_action);
    let (icon_kind, status_text, tooltip) = compute_display(snap);

    let (menu, status_item, stop_item) =
        build_dynamic_menu(app, &status_text, snap.armed, &preset_sig)
            .map_err(|e| format!("Tray menu error: {}", e))?;

    let icon = cached_icon(icon_kind).ok_or_else(|| "Tray icon decode error".to_string())?;

    let builder = TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip(&tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Down,
                ..
            } => {
                windows_ui::open_main_window(tray.app_handle());
            }
            TrayIconEvent::Enter { .. } => {
                sync_from_app(tray.app_handle());
            }
            TrayIconEvent::Click {
                button: MouseButton::Right,
                button_state: MouseButtonState::Down,
                ..
            } => {
                sync_from_app(tray.app_handle());
            }
            _ => {}
        })
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if id == TRAY_MENU_ID_OPEN {
                windows_ui::open_main_window(app);
                return;
            }
            if let (Some(db), Some(scheduler)) = (
                app.try_state::<ScheduleDb>(),
                app.try_state::<SchedulerEngine>(),
            ) {
                let _ = execute_tray_menu_id(id, &db, &scheduler, Some(app));
            }
        });

    builder
        .build(app)
        .map_err(|e| format!("Failed to build tray: {}", e))?;

    if let Some(state) = app.try_state::<TrayState>() {
        if let Ok(mut guard) = state.lock() {
            *guard = Some(TrayController {
                menu,
                status_item,
                stop_item,
                last_armed: snap.armed,
                last_presets: preset_sig,
                last_status_text: status_text,
                last_tooltip: tooltip,
                last_icon_kind: icon_kind,
            });
        }
    }

    Ok(())
}

pub fn sync_from_app(app: &AppHandle) {
    let Some(scheduler) = app.try_state::<SchedulerEngine>() else {
        return;
    };
    let snap = scheduler.snapshot();
    sync_tray_with_snapshot(app, &snap);
}

pub fn sync_tray_with_snapshot(app: &AppHandle, snap: &SchedulerSnapshot) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return;
    };
    let Some(db) = app.try_state::<ScheduleDb>() else {
        return;
    };
    let Some(tray_state) = app.try_state::<TrayState>() else {
        return;
    };

    let default_action = db.get_settings().map(|s| s.default_action).unwrap_or_default();
    let preset_sig = preset_signature(default_action);
    let (icon_kind, status_text, tooltip) = compute_display(snap);

    let Ok(mut guard) = tray_state.lock() else {
        return;
    };
    let Some(ctrl) = guard.as_mut() else {
        return;
    };

    // Update taskbar icon only when visual state actually changed (no Shell_NotifyIconW churn)
    if ctrl.last_icon_kind != icon_kind {
        if let Some(icon) = cached_icon(icon_kind) {
            let _ = tray.set_icon(Some(icon));
            ctrl.last_icon_kind = icon_kind;
        }
    }

    // Update hover tooltip only when text changed
    if ctrl.last_tooltip != tooltip {
        let _ = tray.set_tooltip(Some(&tooltip));
        ctrl.last_tooltip = tooltip;
    }

    // Rebuild full menu only when action prefix changed; otherwise mutate in-place
    if ctrl.last_presets != preset_sig {
        if let Ok((menu, status_item, stop_item)) =
            build_dynamic_menu(app, &status_text, snap.armed, &preset_sig)
        {
            let _ = tray.set_menu(Some(menu.clone()));
            ctrl.menu = menu;
            ctrl.status_item = status_item;
            ctrl.stop_item = stop_item;
            ctrl.last_armed = snap.armed;
            ctrl.last_presets = preset_sig;
            ctrl.last_status_text = status_text;
        }
        return;
    }

    if ctrl.last_armed != snap.armed {
        if snap.armed {
            let _ = ctrl.menu.insert(&ctrl.stop_item, 1);
        } else {
            let _ = ctrl.menu.remove(&ctrl.stop_item);
        }
        ctrl.last_armed = snap.armed;
    }

    if ctrl.last_status_text != status_text {
        let _ = ctrl.status_item.set_text(&status_text);
        ctrl.last_status_text = status_text;
    }
}
