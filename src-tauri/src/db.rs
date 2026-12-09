use redb::{Database, ReadableDatabase, ReadableTable, ReadableTableMetadata, TableDefinition};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

const ACTIVE_TIMER_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("active_timer");
const PRESETS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("presets");
const SETTINGS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("settings");
const HISTORY_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("history");
const REMOTE_HISTORY_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("remote_history");

const CURRENT_TIMER_KEY: &str = "current";
const APP_SETTINGS_KEY: &str = "app";
const DEVICE_HWID_KEY: &str = "device_hwid";
const MAX_HISTORY_ITEMS: usize = 200;

static HISTORY_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum PowerAction {
    #[default]
    Shutdown,
    Reboot,
    Focus,
}

impl PowerAction {
    pub fn is_reboot(self) -> bool {
        matches!(self, Self::Reboot)
    }

    pub fn is_focus(self) -> bool {
        matches!(self, Self::Focus)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shutdown => "shutdown",
            Self::Reboot => "reboot",
            Self::Focus => "focus",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FocusProfile {
    #[default]
    Watch,
    Battery,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FocusEndAction {
    #[default]
    RestoreOnly,
    Sleep,
    Shutdown,
    Reboot,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FocusConfig {
    #[serde(default)]
    pub allowed_apps: Vec<String>,
    #[serde(default)]
    pub profile: FocusProfile,
    #[serde(default)]
    pub end_action: FocusEndAction,
    #[serde(default = "default_true")]
    pub mute_other_audio: bool,
    #[serde(default = "default_true")]
    pub silence_notifications: bool,
    #[serde(default = "default_true")]
    pub throttle_other_apps: bool,
}

fn default_true() -> bool {
    true
}

impl Default for FocusConfig {
    fn default() -> Self {
        Self {
            allowed_apps: vec!["brave.exe".to_string()],
            profile: FocusProfile::Watch,
            end_action: FocusEndAction::RestoreOnly,
            mute_other_audio: true,
            silence_notifications: true,
            throttle_other_apps: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryItem {
    pub id: String,
    pub started_epoch_ms: u64,
    pub ended_epoch_ms: u64,
    pub duration_seconds: u64,
    pub planned_minutes: u32,
    pub label: String,
    pub source: String,
    pub status: String,
    #[serde(default)]
    pub action: PowerAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteCommandRecord {
    pub id: String,
    pub action: String,
    pub delay_minutes: u32,
    pub status: String,
    pub received_epoch_ms: u64,
    pub executed_epoch_ms: Option<u64>,
    pub message: String,
}

pub fn next_history_id(epoch_ms: u64) -> String {
    let seq = HISTORY_SEQ.fetch_add(1, Ordering::Relaxed) % 10_000;
    format!("{:016}_{:04}", epoch_ms, seq)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActiveTimer {
    pub target_epoch_ms: u64,
    pub created_epoch_ms: u64,
    pub total_ms: u64,
    pub label: String,
    pub source: String,
    #[serde(default)]
    pub action: PowerAction,
    #[serde(default)]
    pub focus: Option<FocusConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PresetItem {
    pub id: String,
    pub label: String,
    pub minutes: u32,
    pub use_count: u64,
    pub last_used_ms: u64,
}

fn default_saved_focus_apps() -> Vec<String> {
    vec!["brave.exe".to_string()]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModeDraft {
    pub mode: String,
    pub hours: String,
    pub minutes: String,
    pub seconds: String,
    #[serde(default, rename = "clockTime", alias = "clock_time")]
    pub clock_time: String,
    #[serde(default, rename = "dateTime", alias = "date_time")]
    pub date_time: String,
}

impl Default for ModeDraft {
    fn default() -> Self {
        Self {
            mode: "countdown".to_string(),
            hours: "0".to_string(),
            minutes: "15".to_string(),
            seconds: "0".to_string(),
            clock_time: String::new(),
            date_time: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ActionDrafts {
    #[serde(default)]
    pub shutdown: ModeDraft,
    #[serde(default)]
    pub reboot: ModeDraft,
    #[serde(default)]
    pub focus: ModeDraft,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppSettings {
    pub autostart_enabled: bool,
    pub dark_mode: bool,
    pub warning_seconds: u32,
    #[serde(default)]
    pub show_hover_tips: bool,
    #[serde(default)]
    pub default_action: PowerAction,
    #[serde(default = "default_saved_focus_apps")]
    pub saved_focus_apps: Vec<String>,
    #[serde(default)]
    pub focus_profile: FocusProfile,
    #[serde(default)]
    pub focus_end_action: FocusEndAction,
    #[serde(default)]
    pub action_drafts: ActionDrafts,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            autostart_enabled: true,
            dark_mode: false,
            warning_seconds: 30,
            show_hover_tips: false,
            default_action: PowerAction::Shutdown,
            saved_focus_apps: vec!["brave.exe".to_string()],
            focus_profile: FocusProfile::Watch,
            focus_end_action: FocusEndAction::RestoreOnly,
            action_drafts: ActionDrafts::default(),
        }
    }
}

#[derive(Debug, Clone)]
struct DbHotCache {
    settings: AppSettings,
    presets: Vec<PresetItem>,
}

#[derive(Clone)]
pub struct ScheduleDb {
    db: Arc<Database>,
    cache: Arc<RwLock<DbHotCache>>,
}

pub fn default_data_dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("SCHEDULEME_DATA_DIR") {
        let p = PathBuf::from(custom);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(local).join("ScheduleMe");
    }
    std::env::temp_dir().join("ScheduleMe")
}

impl ScheduleDb {
    pub fn open_default() -> Result<Self, String> {
        let dir = default_data_dir();
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to create ScheduleMe data dir: {}", e))?;
        Self::open_at(&dir.join("scheduleme.db"))
    }

    pub fn open_at(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create DB parent dir: {}", e))?;
        }
        let db = Database::create(path)
            .map_err(|e| format!("Failed to open redb database: {}", e))?;

        let (initial_settings, initial_presets) = {
            let write_txn = db.begin_write().map_err(|e| format!("DB init write error: {}", e))?;
            let (loaded_settings, loaded_presets) = {
                let _ = write_txn.open_table(ACTIVE_TIMER_TABLE);
                let _ = write_txn.open_table(HISTORY_TABLE);
                let _ = write_txn.open_table(REMOTE_HISTORY_TABLE);
                let mut presets = write_txn
                    .open_table(PRESETS_TABLE)
                    .map_err(|e| format!("DB presets table error: {}", e))?;
                if presets.is_empty().unwrap_or(true) {
                    Self::insert_default_presets(&mut presets);
                }
                let mut preset_items = Vec::new();
                if let Ok(iter) = presets.iter() {
                    for entry in iter.flatten() {
                        if let Ok(item) = serde_json::from_slice::<PresetItem>(entry.1.value()) {
                            preset_items.push(item);
                        }
                    }
                }
                Self::sort_presets(&mut preset_items);

                let mut settings_tbl = write_txn
                    .open_table(SETTINGS_TABLE)
                    .map_err(|e| format!("DB settings table error: {}", e))?;
                let existing_settings = settings_tbl
                    .get(APP_SETTINGS_KEY)
                    .ok()
                    .flatten()
                    .map(|g| serde_json::from_slice::<AppSettings>(g.value()).unwrap_or_default());
                let loaded_settings = match existing_settings {
                    Some(parsed) => parsed,
                    None => {
                        let def = AppSettings::default();
                        if let Ok(bytes) = serde_json::to_vec(&def) {
                            let _ = settings_tbl.insert(APP_SETTINGS_KEY, bytes.as_slice());
                        }
                        def
                    }
                };
                (loaded_settings, preset_items)
            };
            write_txn
                .commit()
                .map_err(|e| format!("DB init commit error: {}", e))?;
            (loaded_settings, loaded_presets)
        };

        Ok(Self {
            db: Arc::new(db),
            cache: Arc::new(RwLock::new(DbHotCache {
                settings: initial_settings,
                presets: initial_presets,
            })),
        })
    }

    fn sort_presets(items: &mut [PresetItem]) {
        items.sort_by(|a, b| {
            b.use_count
                .cmp(&a.use_count)
                .then_with(|| b.last_used_ms.cmp(&a.last_used_ms))
                .then_with(|| a.minutes.cmp(&b.minutes))
        });
    }

    /// Boot sweep: keeps a valid future timer (`target_epoch_ms > now_ms`),
    /// deletes any expired or stale timer (`target_epoch_ms <= now_ms`) immediately.
    pub fn boot_sweep_active_timer(&self, now_ms: u64) -> Result<Option<ActiveTimer>, String> {
        let existing = self.get_active_timer()?;
        if let Some(timer) = existing {
            if timer.target_epoch_ms > now_ms {
                return Ok(Some(timer));
            }
            self.clear_active_timer()?;
        }
        Ok(None)
    }

    pub fn get_active_timer(&self) -> Result<Option<ActiveTimer>, String> {
        let read_txn = self.db.begin_read().map_err(|e| format!("DB read error: {}", e))?;
        let table = read_txn
            .open_table(ACTIVE_TIMER_TABLE)
            .map_err(|e| format!("DB active_timer open error: {}", e))?;
        let Some(guard) = table
            .get(CURRENT_TIMER_KEY)
            .map_err(|e| format!("DB get active_timer error: {}", e))?
        else {
            return Ok(None);
        };
        let timer = serde_json::from_slice::<ActiveTimer>(guard.value())
            .map_err(|e| format!("Corrupt active_timer record: {}", e))?;
        Ok(Some(timer))
    }

    pub fn set_active_timer(&self, timer: &ActiveTimer) -> Result<(), String> {
        let bytes = serde_json::to_vec(timer).map_err(|e| format!("Serialize error: {}", e))?;
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(ACTIVE_TIMER_TABLE)
                .map_err(|e| format!("DB active_timer open error: {}", e))?;
            table
                .insert(CURRENT_TIMER_KEY, bytes.as_slice())
                .map_err(|e| format!("DB insert active_timer error: {}", e))?;
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }

    /// Task done / cancelled = info gone immediately.
    pub fn clear_active_timer(&self) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(ACTIVE_TIMER_TABLE)
                .map_err(|e| format!("DB active_timer open error: {}", e))?;
            let _ = table.remove(CURRENT_TIMER_KEY);
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }

    pub fn get_settings(&self) -> Result<AppSettings, String> {
        Ok(self.cache.read().unwrap().settings.clone())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), String> {
        let bytes = serde_json::to_vec(settings).map_err(|e| format!("Serialize error: {}", e))?;
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(SETTINGS_TABLE)
                .map_err(|e| format!("DB settings open error: {}", e))?;
            table
                .insert(APP_SETTINGS_KEY, bytes.as_slice())
                .map_err(|e| format!("DB save settings error: {}", e))?;
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        self.cache.write().unwrap().settings = settings.clone();
        Ok(())
    }

    /// Returns presets sorted by frequency + recency score, then shortest duration (served from hot write-through cache).
    pub fn list_presets(&self) -> Result<Vec<PresetItem>, String> {
        Ok(self.cache.read().unwrap().presets.clone())
    }

    pub fn add_preset(&self, minutes: u32, label: Option<String>) -> Result<PresetItem, String> {
        if minutes == 0 || minutes > 10080 {
            return Err("Pick between 1 minute and 7 days".to_string());
        }
        let id = format!("p{}", minutes);
        let clean_label = label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format_minutes_label(minutes));

        let (prev_count, prev_used) = {
            let guard = self.cache.read().unwrap();
            guard
                .presets
                .iter()
                .find(|p| p.id == id)
                .map(|p| (p.use_count, p.last_used_ms))
                .unwrap_or((0, 0))
        };
        let item = PresetItem {
            id: id.clone(),
            label: clean_label,
            minutes,
            use_count: prev_count,
            last_used_ms: prev_used,
        };

        let bytes = serde_json::to_vec(&item).map_err(|e| format!("Serialize error: {}", e))?;
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(PRESETS_TABLE)
                .map_err(|e| format!("DB presets open error: {}", e))?;
            table
                .insert(id.as_str(), bytes.as_slice())
                .map_err(|e| format!("DB insert preset error: {}", e))?;
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;

        {
            let mut guard = self.cache.write().unwrap();
            if let Some(existing) = guard.presets.iter_mut().find(|p| p.id == id) {
                *existing = item.clone();
            } else {
                guard.presets.push(item.clone());
            }
            Self::sort_presets(&mut guard.presets);
        }
        Ok(item)
    }

    pub fn record_preset_use(&self, id: &str, now_ms: u64) -> Result<(), String> {
        let mut target = {
            let guard = self.cache.read().unwrap();
            let Some(found) = guard.presets.iter().find(|p| p.id == id) else {
                return Ok(());
            };
            found.clone()
        };
        target.use_count = target.use_count.saturating_add(1);
        target.last_used_ms = now_ms;
        let bytes = serde_json::to_vec(&target).map_err(|e| format!("Serialize error: {}", e))?;
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(PRESETS_TABLE)
                .map_err(|e| format!("DB presets open error: {}", e))?;
            table
                .insert(id, bytes.as_slice())
                .map_err(|e| format!("DB update preset error: {}", e))?;
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;

        {
            let mut guard = self.cache.write().unwrap();
            if let Some(existing) = guard.presets.iter_mut().find(|p| p.id == id) {
                *existing = target;
            }
            Self::sort_presets(&mut guard.presets);
        }
        Ok(())
    }

    fn insert_default_presets(presets: &mut redb::Table<&str, &[u8]>) {
        for (id, label, mins) in [
            ("p10", "10 min", 10u32),
            ("p15", "15 min", 15u32),
            ("p30", "30 min", 30u32),
            ("p60", "1 hour", 60u32),
        ] {
            let item = PresetItem {
                id: id.to_string(),
                label: label.to_string(),
                minutes: mins,
                use_count: 0,
                last_used_ms: 0,
            };
            if let Ok(bytes) = serde_json::to_vec(&item) {
                let _ = presets.insert(id, bytes.as_slice());
            }
        }
    }

    pub fn delete_preset(&self, id: &str) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(PRESETS_TABLE)
                .map_err(|e| format!("DB presets open error: {}", e))?;
            let _ = table.remove(id);
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        self.cache.write().unwrap().presets.retain(|p| p.id != id);
        Ok(())
    }

    pub fn record_history(&self, item: &HistoryItem) -> Result<(), String> {
        let bytes = serde_json::to_vec(item).map_err(|e| format!("Serialize error: {}", e))?;
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(HISTORY_TABLE)
                .map_err(|e| format!("DB history open error: {}", e))?;
            table
                .insert(item.id.as_str(), bytes.as_slice())
                .map_err(|e| format!("DB insert history error: {}", e))?;

            let count = table.len().unwrap_or(0) as usize;
            if count > MAX_HISTORY_ITEMS {
                let overflow = count - MAX_HISTORY_ITEMS;
                let mut old_keys = Vec::with_capacity(overflow);
                if let Ok(iter) = table.iter() {
                    for entry in iter.take(overflow).flatten() {
                        old_keys.push(entry.0.value().to_string());
                    }
                }
                for k in old_keys {
                    let _ = table.remove(k.as_str());
                }
            }
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }

    pub fn list_history(&self) -> Result<Vec<HistoryItem>, String> {
        let read_txn = self.db.begin_read().map_err(|e| format!("DB read error: {}", e))?;
        let table = read_txn
            .open_table(HISTORY_TABLE)
            .map_err(|e| format!("DB history open error: {}", e))?;

        let mut items = Vec::new();
        for entry in table.iter().map_err(|e| format!("DB iterate error: {}", e))?.rev() {
            let (_, val) = entry.map_err(|e| format!("DB entry error: {}", e))?;
            if let Ok(item) = serde_json::from_slice::<HistoryItem>(val.value()) {
                items.push(item);
            }
        }
        Ok(items)
    }

    pub fn delete_history_item(&self, id: &str) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(HISTORY_TABLE)
                .map_err(|e| format!("DB history open error: {}", e))?;
            let _ = table.remove(id);
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }

    pub fn clear_history(&self) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(HISTORY_TABLE)
                .map_err(|e| format!("DB history open error: {}", e))?;
            let keys: Vec<String> = table
                .iter()
                .map_err(|e| format!("DB iterate error: {}", e))?
                .flatten()
                .map(|(k, _)| k.value().to_string())
                .collect();
            for k in keys {
                let _ = table.remove(k.as_str());
            }
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }

    /// Lightweight zero-write read probe verifying redb database accessibility without blocking SSD.
    pub fn health_ping(&self) -> bool {
        self.db
            .begin_read()
            .ok()
            .and_then(|tx| tx.open_table(SETTINGS_TABLE).ok())
            .is_some()
    }

    /// Completely resets active timer, saved history, custom presets, and settings back to fresh defaults.
    pub fn wipe_all_data(&self) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        let mut reset_presets = Vec::new();
        {
            let mut active = write_txn
                .open_table(ACTIVE_TIMER_TABLE)
                .map_err(|e| format!("DB active_timer open error: {}", e))?;
            let _ = active.remove(CURRENT_TIMER_KEY);

            let mut history = write_txn
                .open_table(HISTORY_TABLE)
                .map_err(|e| format!("DB history open error: {}", e))?;
            let h_keys: Vec<String> = history
                .iter()
                .map_err(|e| format!("DB history iterate error: {}", e))?
                .flatten()
                .map(|(k, _)| k.value().to_string())
                .collect();
            for k in h_keys {
                let _ = history.remove(k.as_str());
            }

            #[cfg(debug_assertions)]
            {
                let mut remote_history = write_txn
                    .open_table(REMOTE_HISTORY_TABLE)
                    .map_err(|e| format!("DB remote_history open error: {}", e))?;
                let r_keys: Vec<String> = remote_history
                    .iter()
                    .map_err(|e| format!("DB remote_history iterate error: {}", e))?
                    .flatten()
                    .map(|(k, _)| k.value().to_string())
                    .collect();
                for k in r_keys {
                    let _ = remote_history.remove(k.as_str());
                }
            }

            let mut presets = write_txn
                .open_table(PRESETS_TABLE)
                .map_err(|e| format!("DB presets open error: {}", e))?;
            let p_keys: Vec<String> = presets
                .iter()
                .map_err(|e| format!("DB presets iterate error: {}", e))?
                .flatten()
                .map(|(k, _)| k.value().to_string())
                .collect();
            for k in p_keys {
                let _ = presets.remove(k.as_str());
            }
            Self::insert_default_presets(&mut presets);
            if let Ok(iter) = presets.iter() {
                for entry in iter.flatten() {
                    if let Ok(item) = serde_json::from_slice::<PresetItem>(entry.1.value()) {
                        reset_presets.push(item);
                    }
                }
            }
            Self::sort_presets(&mut reset_presets);

            let mut settings = write_txn
                .open_table(SETTINGS_TABLE)
                .map_err(|e| format!("DB settings open error: {}", e))?;
            if let Ok(bytes) = serde_json::to_vec(&AppSettings::default()) {
                let _ = settings.insert(APP_SETTINGS_KEY, bytes.as_slice());
            }
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        {
            let mut guard = self.cache.write().unwrap();
            guard.settings = AppSettings::default();
            guard.presets = reset_presets;
        }
        Ok(())
    }

    pub fn get_or_create_device_hwid(&self) -> Result<String, String> {
        if let Ok(read_txn) = self.db.begin_read() {
            if let Ok(tbl) = read_txn.open_table(SETTINGS_TABLE) {
                if let Ok(Some(val)) = tbl.get(DEVICE_HWID_KEY) {
                    let existing = String::from_utf8_lossy(val.value()).trim().to_string();
                    if existing.starts_with("SCHD-") && existing.len() == 24 {
                        return Ok(existing);
                    }
                }
            }
        }

        let seed = format!(
            "{}-{}-{}",
            std::env::var("COMPUTERNAME").unwrap_or_else(|_| "WINPC".to_string()),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let digest = <sha2::Sha256 as sha2::Digest>::digest(seed.as_bytes());
        let hex: String = digest.iter().take(8).map(|b| format!("{:02X}", b)).collect();
        let hwid = format!(
            "SCHD-{}-{}-{}-{}",
            &hex[0..4],
            &hex[4..8],
            &hex[8..12],
            &hex[12..16]
        );

        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut tbl = write_txn
                .open_table(SETTINGS_TABLE)
                .map_err(|e| format!("DB settings open error: {}", e))?;
            let _ = tbl.insert(DEVICE_HWID_KEY, hwid.as_bytes());
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(hwid)
    }

    pub fn has_remote_command(&self, id: &str) -> bool {
        let Ok(read_txn) = self.db.begin_read() else {
            return false;
        };
        let Ok(table) = read_txn.open_table(REMOTE_HISTORY_TABLE) else {
            return false;
        };
        let Ok(iter) = table.iter() else {
            return false;
        };
        for entry in iter.flatten() {
            if let Ok(rec) = serde_json::from_slice::<RemoteCommandRecord>(entry.1.value()) {
                if rec.id == id {
                    return true;
                }
            }
        }
        false
    }

    pub fn upsert_remote_history(&self, item: &RemoteCommandRecord) -> Result<(), String> {
        let key = format!("{:016}_{}", item.received_epoch_ms, item.id);
        let bytes = serde_json::to_vec(item).map_err(|e| format!("Serialize error: {}", e))?;
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(REMOTE_HISTORY_TABLE)
                .map_err(|e| format!("DB remote_history open error: {}", e))?;

            let mut existing_key: Option<String> = None;
            if let Ok(iter) = table.iter() {
                for entry in iter.flatten() {
                    if let Ok(rec) = serde_json::from_slice::<RemoteCommandRecord>(entry.1.value()) {
                        if rec.id == item.id {
                            existing_key = Some(entry.0.value().to_string());
                            break;
                        }
                    }
                }
            }
            let target_key = existing_key.unwrap_or(key);
            table
                .insert(target_key.as_str(), bytes.as_slice())
                .map_err(|e| format!("DB insert remote_history error: {}", e))?;

            let count = table.len().unwrap_or(0) as usize;
            if count > MAX_HISTORY_ITEMS {
                let overflow = count - MAX_HISTORY_ITEMS;
                let mut old_keys = Vec::with_capacity(overflow);
                if let Ok(iter) = table.iter() {
                    for entry in iter.take(overflow).flatten() {
                        old_keys.push(entry.0.value().to_string());
                    }
                }
                for k in old_keys {
                    let _ = table.remove(k.as_str());
                }
            }
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }

    pub fn list_remote_history(&self) -> Result<Vec<RemoteCommandRecord>, String> {
        let read_txn = self.db.begin_read().map_err(|e| format!("DB read error: {}", e))?;
        let table = read_txn
            .open_table(REMOTE_HISTORY_TABLE)
            .map_err(|e| format!("DB remote_history open error: {}", e))?;

        let mut items = Vec::new();
        for entry in table.iter().map_err(|e| format!("DB iterate error: {}", e))?.rev() {
            let (_, val) = entry.map_err(|e| format!("DB entry error: {}", e))?;
            if let Ok(item) = serde_json::from_slice::<RemoteCommandRecord>(val.value()) {
                items.push(item);
            }
        }
        Ok(items)
    }

    pub fn clear_remote_history(&self) -> Result<(), String> {
        let write_txn = self.db.begin_write().map_err(|e| format!("DB write error: {}", e))?;
        {
            let mut table = write_txn
                .open_table(REMOTE_HISTORY_TABLE)
                .map_err(|e| format!("DB remote_history open error: {}", e))?;
            let keys: Vec<String> = table
                .iter()
                .map_err(|e| format!("DB iterate error: {}", e))?
                .flatten()
                .map(|(k, _)| k.value().to_string())
                .collect();
            for k in keys {
                let _ = table.remove(k.as_str());
            }
        }
        write_txn.commit().map_err(|e| format!("DB commit error: {}", e))?;
        Ok(())
    }
}

pub fn format_minutes_label(minutes: u32) -> String {
    if minutes.is_multiple_of(60) && minutes >= 60 {
        let h = minutes / 60;
        if h == 1 {
            "1 hour".to_string()
        } else {
            format!("{} hours", h)
        }
    } else {
        format!("{} min", minutes)
    }
}

