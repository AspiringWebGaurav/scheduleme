use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const MAGIC: &[u8; 8] = b"SCHM_DAT";
const HEADER_LEN: usize = 8 + 16 + 32; // magic + nonce + mac
static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);
static LAST_SWEPT_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

pub fn state_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(".sys")
}

pub fn base_state_dir(data_dir: &Path) -> PathBuf {
    state_dir(data_dir).join("base")
}

#[cfg(target_os = "windows")]
pub fn hide_system_path(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
    };

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    unsafe {
        let _ = SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn hide_system_path(_path: &Path) {}

pub fn ensure_state_dir(data_dir: &Path) -> PathBuf {
    let dir = state_dir(data_dir);
    let _ = std::fs::create_dir_all(&dir);
    hide_system_path(&dir);
    dir
}

pub fn ensure_base_state_dir(data_dir: &Path) -> PathBuf {
    ensure_state_dir(data_dir);
    let dir = base_state_dir(data_dir);
    let _ = std::fs::create_dir_all(&dir);
    hide_system_path(&dir);
    dir
}

pub fn state_file(data_dir: &Path, name: &str) -> PathBuf {
    state_dir(data_dir).join(name)
}

pub fn base_binary_path(data_dir: &Path) -> PathBuf {
    base_state_dir(data_dir).join("scheduleme-base.bin")
}

pub fn base_version_path(data_dir: &Path) -> PathBuf {
    state_dir(data_dir).join("base_ver.dat")
}

pub fn lkg_binary_path(data_dir: &Path) -> PathBuf {
    state_dir(data_dir).join("lkg_backup.bin")
}

fn derive_slot_key(slot: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"ScheduleMe::SecureStore::v1::GauravPatil::");
    h.update(slot.as_bytes());
    h.finalize().into()
}

fn fresh_nonce() -> [u8; 16] {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();

    let mut h = Sha256::new();
    h.update(b"SCHM_NONCE");
    h.update(nanos.to_le_bytes());
    h.update(seq.to_le_bytes());
    h.update(pid.to_le_bytes());
    let digest = h.finalize();
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&digest[..16]);
    nonce
}

fn apply_keystream(key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    for chunk in data.chunks(32) {
        let mut h = Sha256::new();
        h.update(key);
        h.update(nonce);
        h.update(counter.to_be_bytes());
        let block = h.finalize();
        for (i, b) in chunk.iter().enumerate() {
            out.push(*b ^ block[i]);
        }
        counter = counter.wrapping_add(1);
    }
    out
}

fn compute_mac(key: &[u8; 32], nonce: &[u8; 16], slot: &str, ciphertext: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"SCHM_MAC_V1");
    h.update(key);
    h.update(nonce);
    h.update(slot.as_bytes());
    h.update((ciphertext.len() as u64).to_be_bytes());
    h.update(ciphertext);
    h.finalize().into()
}

pub fn encrypt_blob(slot: &str, plaintext: &[u8]) -> Vec<u8> {
    let key = derive_slot_key(slot);
    let nonce = fresh_nonce();
    let ciphertext = apply_keystream(&key, &nonce, plaintext);
    let mac = compute_mac(&key, &nonce, slot, &ciphertext);

    let mut out = Vec::with_capacity(HEADER_LEN + ciphertext.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&mac);
    out.extend_from_slice(&ciphertext);
    out
}

pub fn decrypt_blob(slot: &str, encoded: &[u8]) -> Result<Vec<u8>, String> {
    if encoded.len() < HEADER_LEN || &encoded[..8] != MAGIC {
        return Err("Invalid encrypted state header".to_string());
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&encoded[8..24]);
    let expected_mac = &encoded[24..56];
    let ciphertext = &encoded[56..];

    let key = derive_slot_key(slot);
    let actual_mac = compute_mac(&key, &nonce, slot, ciphertext);
    let mut diff: u8 = 0;
    for (a, b) in expected_mac.iter().zip(actual_mac.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err("Encrypted state integrity check failed".to_string());
    }
    Ok(apply_keystream(&key, &nonce, ciphertext))
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        hide_system_path(parent);
    }
    let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), seq));
    std::fs::write(&tmp, bytes).map_err(|e| format!("Write failed ({}): {}", path.display(), e))?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("Rename failed ({}): {} / {}", path.display(), err, e)
        })?;
    }
    Ok(())
}

pub fn write_encrypted_bytes(data_dir: &Path, file_name: &str, plaintext: &[u8]) -> Result<(), String> {
    let dir = ensure_state_dir(data_dir);
    let enc = encrypt_blob(file_name, plaintext);
    atomic_write_bytes(&dir.join(file_name), &enc)
}

pub fn write_encrypted_text(data_dir: &Path, file_name: &str, text: &str) -> Result<(), String> {
    write_encrypted_bytes(data_dir, file_name, text.as_bytes())
}

pub fn write_encrypted_json<T: Serialize>(
    data_dir: &Path,
    file_name: &str,
    value: &T,
) -> Result<(), String> {
    let json = serde_json::to_vec(value).map_err(|e| format!("Serialize error: {}", e))?;
    write_encrypted_bytes(data_dir, file_name, &json)
}

pub fn read_encrypted_bytes(
    data_dir: &Path,
    file_name: &str,
    legacy_root_name: Option<&str>,
) -> Option<Vec<u8>> {
    let enc_path = state_dir(data_dir).join(file_name);
    if let Ok(raw) = std::fs::read(&enc_path) {
        if let Ok(plain) = decrypt_blob(file_name, &raw) {
            return Some(plain);
        }
    }
    if let Some(legacy_name) = legacy_root_name {
        let legacy_path = data_dir.join(legacy_name);
        if let Ok(legacy_bytes) = std::fs::read(&legacy_path) {
            let _ = write_encrypted_bytes(data_dir, file_name, &legacy_bytes);
            let _ = std::fs::remove_file(&legacy_path);
            return Some(legacy_bytes);
        }
    }
    None
}

pub fn read_encrypted_text(
    data_dir: &Path,
    file_name: &str,
    legacy_root_name: Option<&str>,
) -> Option<String> {
    let bytes = read_encrypted_bytes(data_dir, file_name, legacy_root_name)?;
    String::from_utf8(bytes).ok()
}

pub fn read_encrypted_json<T: DeserializeOwned>(
    data_dir: &Path,
    file_name: &str,
    legacy_root_name: Option<&str>,
) -> Option<T> {
    let bytes = read_encrypted_bytes(data_dir, file_name, legacy_root_name)?;
    serde_json::from_slice::<T>(&bytes).ok()
}

pub fn remove_encrypted_file(data_dir: &Path, file_name: &str, legacy_root_name: Option<&str>) {
    let _ = std::fs::remove_file(state_dir(data_dir).join(file_name));
    if let Some(legacy_name) = legacy_root_name {
        let _ = std::fs::remove_file(data_dir.join(legacy_name));
    }
}

pub fn append_encrypted_log_line(
    data_dir: &Path,
    file_name: &str,
    legacy_root_name: Option<&str>,
    line: &str,
    max_lines: usize,
) {
    let mut existing = read_encrypted_text(data_dir, file_name, legacy_root_name).unwrap_or_default();
    if !existing.is_empty() && !existing.ends_with('\n') {
        existing.push('\n');
    }
    existing.push_str(line.trim_end_matches(['\r', '\n']));
    existing.push('\n');

    let mut lines: Vec<&str> = existing.lines().collect();
    if lines.len() > max_lines {
        let drop_n = lines.len() - max_lines;
        lines.drain(0..drop_n);
    }
    let updated = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    let _ = write_encrypted_text(data_dir, file_name, &updated);
}

/// Ensures golden base binary lives under hidden `.sys\base\scheduleme-base.bin`
/// and migrates any legacy root `base\` / `lkg_backup.exe` / plaintext `.json`/`.txt`/`.log` files.
pub fn sweep_legacy_root_files(data_dir: &Path) {
    let slot = LAST_SWEPT_DIR.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = slot.lock() {
        if guard.as_deref() == Some(data_dir) {
            return;
        }
    }
    ensure_state_dir(data_dir);

    let legacy_base_dir = data_dir.join("base");
    let legacy_base_exe = legacy_base_dir.join("scheduleme-base.exe");
    let target_base_exe = base_binary_path(data_dir);
    if legacy_base_exe.is_file() {
        if !target_base_exe.is_file() {
            ensure_base_state_dir(data_dir);
            let _ = std::fs::copy(&legacy_base_exe, &target_base_exe);
        }
        let _ = std::fs::remove_file(&legacy_base_exe);
    }
    let legacy_base_ver = legacy_base_dir.join("base_version.txt");
    if legacy_base_ver.is_file() {
        if let Ok(ver) = std::fs::read_to_string(&legacy_base_ver) {
            let trimmed = ver.trim();
            if !trimmed.is_empty() {
                let target_ver = base_version_path(data_dir);
                if !target_ver.is_file() {
                    ensure_base_state_dir(data_dir);
                    let enc = encrypt_blob("base_ver.dat", trimmed.as_bytes());
                    let _ = atomic_write_bytes(&target_ver, &enc);
                }
            }
        }
        let _ = std::fs::remove_file(&legacy_base_ver);
    }
    if legacy_base_dir.is_dir() {
        let _ = std::fs::remove_dir_all(&legacy_base_dir);
    }

    let legacy_lkg = data_dir.join("lkg_backup.exe");
    let target_lkg = lkg_binary_path(data_dir);
    if legacy_lkg.is_file() {
        if !target_lkg.is_file() {
            let _ = std::fs::rename(&legacy_lkg, &target_lkg)
                .or_else(|_| std::fs::copy(&legacy_lkg, &target_lkg).map(|_| ()));
        }
        let _ = std::fs::remove_file(&legacy_lkg);
    }

    for (enc_name, legacy_name) in [
        ("applied_state.dat", "applied_state.json"),
        ("boot_health.dat", "boot_health.json"),
        ("lifecycle.dat", "update_lifecycle.json"),
        ("quarantine.dat", "quarantine.json"),
        ("runtime_health.dat", "runtime_health.json"),
        ("remote_task.dat", "remote_task_status.json"),
        ("directives.dat", "executed_directives.json"),
        ("diagnostics.dat", "diagnostics.json"),
        ("installed_ver.dat", "installed_version.txt"),
        ("lkg_ver.dat", "lkg_version.txt"),
        ("events.dat", "remote_task.log"),
        ("recovery.dat", "crash_recovery.log"),
        ("boot_check.dat", "check_update_on_boot.flag"),
        ("restart_flag.dat", "update_restart.flag"),
    ] {
        let legacy_path = data_dir.join(legacy_name);
        if legacy_path.is_file() {
            if !state_file(data_dir, enc_name).is_file() {
                if let Ok(bytes) = std::fs::read(&legacy_path) {
                    let _ = write_encrypted_bytes(data_dir, enc_name, &bytes);
                }
            }
            let _ = std::fs::remove_file(&legacy_path);
        }
    }

    if let Ok(mut guard) = slot.lock() {
        *guard = Some(data_dir.to_path_buf());
    }
}
