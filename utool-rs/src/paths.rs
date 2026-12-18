use chrono::Local;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub root: PathBuf,
    pub runtime: PathBuf,
    pub logs: PathBuf,
    pub temp: PathBuf,
    pub webview: PathBuf,
    pub bridge: PathBuf,
    pub native: PathBuf,
    pub updates: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("UToolLocal"));
        let root = local_app_data.join("UTool");
        Self {
            runtime: root.join("runtime"),
            logs: root.join("logs"),
            temp: root.join("temp"),
            webview: root.join("webview"),
            bridge: root.join("bridge"),
            native: root.join("native"),
            updates: root.join("updates"),
            root,
        }
    }

    pub fn initialize(&self) {
        for dir in [
            &self.root,
            &self.runtime,
            &self.logs,
            &self.temp,
            &self.webview,
            &self.bridge,
            &self.native,
            &self.updates,
        ] {
            let _ = fs::create_dir_all(dir);
        }
        cleanup_old_temp_files(&self.temp);
    }

    pub fn token_file(&self) -> PathBuf {
        self.root.join("google-session.bin")
    }

    pub fn undo_file(&self) -> PathBuf {
        self.root.join("rating-last-fill.json")
    }

    pub fn visual_config_file(&self) -> PathBuf {
        self.root.join("table-visual-config.json")
    }

    pub fn config_update_state_file(&self) -> PathBuf {
        self.root.join("config-update-state.json")
    }

    pub fn startup_log(&self) -> PathBuf {
        self.logs.join("startup.log")
    }

    pub fn error_log(&self) -> PathBuf {
        self.logs.join("error.log")
    }

    pub fn bridge_log(&self) -> PathBuf {
        self.logs.join("bridge.log")
    }

    pub fn update_log(&self) -> PathBuf {
        self.logs.join("update.log")
    }
}

fn cleanup_old_temp_files(temp_dir: &Path) {
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(2 * 24 * 3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else { continue };
        if modified >= cutoff {
            continue;
        }
        if meta.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
    }
    let ext = format!("{}.tmp", Uuid::new_v4().simple());
    let temp = path.with_extension(ext);
    let write_res = fs::write(&temp, bytes);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(format!("Не удалось записать файл {}: {err}", path.display()));
    }
    if let Err(err) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("Не удалось заменить файл {}: {err}", path.display()));
    }
    Ok(())
}

pub fn write_atomic_str(path: &Path, content: &str) -> Result<(), String> {
    write_atomic_bytes(path, content.as_bytes())
}

pub fn append_log_line(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let ts = Local::now().to_rfc3339();
        let _ = writeln!(file, "[{ts}] {line}");
    }
}
