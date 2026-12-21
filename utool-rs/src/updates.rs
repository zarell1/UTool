use crate::assets;
use crate::google_sheets::GoogleSheetsService;
use crate::paths::{self, AppPaths};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64_STD};
use chrono::{DateTime, Utc};
use ed25519_dalek::{Signature, VerifyingKey};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const BUILTIN_MANIFEST_URL: &str =
    "https://github.com/zarell1/UTool-Releases/releases/latest/download/manifest.json";
const UPDATE_PUBLIC_KEY_B64: &str = "wy2vSctbqocYtWVJvm5GIORnu8GztMXVkf5LWgqwQRI=";

const PRIMARY_REMOTE_CONFIG_URL: &str =
    "https://raw.githubusercontent.com/zarell1/UTool-Releases/main/table-config.json";
const FALLBACK_REMOTE_CONFIG_URL: &str =
    "https://github.com/zarell1/UTool-Releases/releases/latest/download/table-config.json";
const MAX_REMOTE_CONFIG_BYTES: usize = 512 * 1024;
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn verify_signed_json(root: &Value) -> bool {
    let Some(obj) = root.as_object() else { return false };
    let Some(sig_b64) = obj.get("signature").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let Ok(sig_bytes) = B64_STD.decode(sig_b64.trim()) else { return false };
    let Ok(sig) = Signature::from_slice(&sig_bytes) else { return false };
    let Ok(pk_bytes) = B64_STD.decode(UPDATE_PUBLIC_KEY_B64) else { return false };
    let Ok(pk_arr): Result<[u8; 32], _> = pk_bytes.try_into() else { return false };
    let Ok(verifying_key) = VerifyingKey::from_bytes(&pk_arr) else { return false };

    let canonical = build_canonical_for_signing(root);
    verifying_key.verify_strict(&canonical, &sig).is_ok()
}

fn build_canonical_for_signing(root: &Value) -> Vec<u8> {
    let canonical_val = canonicalize_value(root, Some("signature"));
    serde_json::to_vec(&canonical_val).unwrap_or_default()
}

fn canonicalize_value(val: &Value, skip_field: Option<&str>) -> Value {
    match val {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map
                .keys()
                .filter(|k| skip_field.map_or(true, |skip| k.as_str() != skip))
                .collect();
            keys.sort_unstable();
            let mut ordered = Map::new();
            for k in keys {
                ordered.insert(k.clone(), canonicalize_value(&map[k], None));
            }
            Value::Object(ordered)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|v| canonicalize_value(v, None)).collect()),
        other => other.clone(),
    }
}

// ---- AppUpdater ----

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub available: bool,
    pub required: bool,
    pub package_size: u64,
    pub package_sha256: Option<String>,
    pub package_url: Option<String>,
    pub published_at: Option<String>,
    pub last_checked_at_utc: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub state: String,
    pub progress: i32,
    pub staging_path: Option<String>,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self {
            current_version: AppUpdater::current_version().to_string(),
            latest_version: None,
            available: false,
            required: false,
            package_size: 0,
            package_sha256: None,
            package_url: None,
            published_at: None,
            last_checked_at_utc: None,
            last_error: None,
            state: "idle".to_string(),
            progress: 0,
            staging_path: None,
        }
    }
}

#[derive(Deserialize)]
struct ManifestPayload {
    version: String,
    published_at: Option<String>,
    minimum_required_version: Option<String>,
    package: Option<ManifestPackage>,
}

#[derive(Deserialize)]
struct ManifestPackage {
    url: String,
    size: u64,
    sha256: String,
}

pub struct AppUpdater {
    paths: AppPaths,
    updater_exe_path: PathBuf,
    http: Client,
    status: Mutex<UpdateStatus>,
}

impl AppUpdater {
    pub fn new(paths: AppPaths) -> Self {
        paths.initialize();
        let updater_exe_path = paths.root.join("updater.exe");
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let next_to_app = dir.join("updater.exe");
                if next_to_app.is_file() {
                    let _ = fs::copy(&next_to_app, &updater_exe_path);
                }
            }
        }
        if !updater_exe_path.is_file() {
            if let Some(embedded) = assets::UPDATER_EXE {
                let _ = fs::write(&updater_exe_path, embedded);
            }
        }

        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(300))
            .build()
            .unwrap_or_else(|_| Client::new());

        Self {
            paths,
            updater_exe_path,
            http,
            status: Mutex::new(UpdateStatus::default()),
        }
    }

    pub fn current_version() -> &'static str {
        env!("UTOOL_VERSION")
    }

    pub fn get_status(&self) -> UpdateStatus {
        self.status.lock().unwrap().clone()
    }

    fn manifest_url() -> Option<String> {
        if let Ok(env_url) = std::env::var("UTOOL_UPDATE_MANIFEST_URL") {
            let trimmed = env_url.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        Some(BUILTIN_MANIFEST_URL.to_string())
    }

    pub async fn check_for_update(&self) -> UpdateStatus {
        let Some(base_url) = Self::manifest_url() else {
            let mut st = self.status.lock().unwrap();
            st.current_version = Self::current_version().to_string();
            st.available = false;
            st.required = false;
            st.last_error = None;
            st.state = "upToDate".to_string();
            return st.clone();
        };

        {
            let mut st = self.status.lock().unwrap();
            st.last_error = None;
        }

        let res = async {
            let sep = if base_url.contains('?') { '&' } else { '?' };
            let url = format!("{base_url}{sep}cache_bust={}", Utc::now().timestamp_millis());
            let resp = self
                .http
                .get(&url)
                .header("Cache-Control", "no-cache, no-store")
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            let body = resp.text().await.map_err(|e| e.to_string())?;
            parse_and_verify_manifest(&body)
        }
        .await;

        let mut st = self.status.lock().unwrap();
        match res {
            Ok(manifest) => {
                let pkg = manifest.package.unwrap();
                let current_str = Self::current_version().to_string();
                let current_ver = AppVersion::parse_compat(&current_str).unwrap_or(AppVersion(0, 0, 0, 0));
                let remote_ver = match AppVersion::parse_compat(&manifest.version) {
                    Ok(v) => v,
                    Err(err) => {
                        st.last_error = Some(err.clone());
                        st.state = "failed".to_string();
                        paths::append_log_line(&self.paths.update_log(), &format!("Check failed: {err}"));
                        return st.clone();
                    }
                };
                let min_required_ver = manifest
                    .minimum_required_version
                    .as_deref()
                    .and_then(|s| AppVersion::parse_compat(s).ok())
                    .unwrap_or(AppVersion(0, 0, 0, 0));
                let available = remote_ver > current_ver;
                let required = current_ver < min_required_ver;
                let latest_str = remote_ver.to_string();
                st.current_version = current_str.clone();
                st.latest_version = Some(latest_str.clone());
                st.available = available;
                st.required = required;
                st.package_size = pkg.size;
                st.package_sha256 = Some(pkg.sha256);
                st.package_url = Some(pkg.url);
                st.published_at = manifest.published_at;
                st.last_checked_at_utc = Some(Utc::now());
                st.last_error = None;
                st.state = if available { "available" } else { "upToDate" }.to_string();
                paths::append_log_line(
                    &self.paths.update_log(),
                    &format!("Check: current={current_str}, latest={latest_str}, available={available}"),
                );
            }
            Err(err) => {
                st.last_error = Some(err.clone());
                st.state = "failed".to_string();
                paths::append_log_line(&self.paths.update_log(), &format!("Check failed: {err}"));
            }
        }
        st.clone()
    }

    pub async fn prepare_update(&self) -> UpdateStatus {
        let (pkg_url, pkg_sha, pkg_size, latest_ver) = {
            let st = self.status.lock().unwrap();
            (
                st.package_url.clone(),
                st.package_sha256.clone(),
                st.package_size,
                st.latest_version.clone(),
            )
        };

        let (pkg_url, pkg_sha, pkg_size, latest_ver) = if pkg_url.is_none() || pkg_sha.is_none() {
            let check = self.check_for_update().await;
            if !check.available {
                return check;
            }
            (
                check.package_url.unwrap(),
                check.package_sha256.unwrap(),
                check.package_size,
                check.latest_version.unwrap_or_else(|| Self::current_version().to_string()),
            )
        } else {
            (
                pkg_url.unwrap(),
                pkg_sha.unwrap(),
                pkg_size,
                latest_ver.unwrap_or_else(|| Self::current_version().to_string()),
            )
        };

        {
            let mut st = self.status.lock().unwrap();
            st.state = "downloading".to_string();
            st.progress = 0;
            st.last_error = None;
        }

        let res = async {
            let current_ver = AppVersion::parse_compat(Self::current_version())?;
            let remote_ver = AppVersion::parse_compat(&latest_ver)?;
            if !(remote_ver > current_ver) {
                return Err("Попытка установки устаревшей или текущей версии отклонена.".to_string());
            }

            let ver_dir = self.paths.updates.join(safe_version_dir(&latest_ver));
            if ver_dir.exists() {
                let _ = fs::remove_dir_all(&ver_dir);
            }
            fs::create_dir_all(&ver_dir).map_err(|e| e.to_string())?;

            let prep = async {
                let zip_part = ver_dir.join("utool-update.zip.part");
                let zip_path = ver_dir.join("utool-update.zip");
                let staging_dir = ver_dir.join("staging");

                let sep = if pkg_url.contains('?') { '&' } else { '?' };
                let dl_url = format!("{pkg_url}{sep}cache_bust={}", Utc::now().timestamp_millis());
                let mut resp = self
                    .http
                    .get(&dl_url)
                    .header("Cache-Control", "no-cache, no-store")
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status().as_u16()));
                }
                let total = resp.content_length().unwrap_or(pkg_size);
                let mut file = fs::File::create(&zip_part).map_err(|e| e.to_string())?;
                let mut done: u64 = 0;
                let mut hasher = Sha256::new();
                while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
                    file.write_all(&chunk).map_err(|e| e.to_string())?;
                    hasher.update(&chunk);
                    done += chunk.len() as u64;
                    if total > 0 {
                        let pct = ((done * 100) / total).min(100) as i32;
                        let mut st = self.status.lock().unwrap();
                        st.progress = pct;
                    }
                }
                drop(file);

                if pkg_size > 0 && done != pkg_size {
                    return Err(format!(
                        "Неполная загрузка пакета: ожидалось {pkg_size} байт, получено {done}."
                    ));
                }

                let actual_hash = hex::encode(hasher.finalize());
                if !actual_hash.eq_ignore_ascii_case(&pkg_sha) {
                    return Err(format!(
                        "Нарушена целостность пакета: ожидался SHA256 {pkg_sha}, получен {actual_hash}."
                    ));
                }

                fs::rename(&zip_part, &zip_path).map_err(|e| e.to_string())?;

                {
                    let mut st = self.status.lock().unwrap();
                    st.state = "extracting".to_string();
                }

                let zip_clone = zip_path.clone();
                let staging_clone = staging_dir.clone();
                tokio::task::spawn_blocking(move || extract_zip(&zip_clone, &staging_clone))
                    .await
                    .map_err(|e| e.to_string())??;

                let staged_exe = staging_dir.join("UTool.exe");
                verify_staged_pe(&staged_exe)?;
                Ok::<String, String>(staging_dir.to_string_lossy().into_owned())
            }
            .await;

            if prep.is_err() {
                let _ = fs::remove_dir_all(&ver_dir);
            }
            prep
        }
        .await;

        let mut st = self.status.lock().unwrap();
        match res {
            Ok(staging) => {
                st.state = "readyToApply".to_string();
                st.staging_path = Some(staging.clone());
                st.progress = 100;
                paths::append_log_line(
                    &self.paths.update_log(),
                    &format!("Prepared version {latest_ver} in {staging}"),
                );
            }
            Err(err) => {
                st.state = "failed".to_string();
                st.last_error = Some(err.clone());
                paths::append_log_line(&self.paths.update_log(), &format!("Prepare failed: {err}"));
            }
        }
        st.clone()
    }

    pub fn apply_update(&self) -> bool {
        let staging_path = {
            let mut st = self.status.lock().unwrap();
            if st.state != "readyToApply" {
                return false;
            }
            let Some(p) = st.staging_path.clone() else { return false };
            if !self.updater_exe_path.is_file() {
                st.state = "failed".to_string();
                st.last_error = Some("Программа применения обновления не найдена (updater.exe).".to_string());
                return false;
            }
            p
        };

        let target_exe = std::env::current_exe()
            .unwrap_or_else(|_| PathBuf::from("UTool.exe"))
            .to_string_lossy()
            .into_owned();
        let target_dir = Path::new(&target_exe)
            .parent()
            .unwrap_or_else(|| Path::new("."));
        let probe = target_dir.join(format!(".utool-write-{}.tmp", Uuid::new_v4().simple()));
        if let Err(err) = fs::write(&probe, [0u8]) {
            let mut st = self.status.lock().unwrap();
            st.state = "failed".to_string();
            st.last_error = Some(format!(
                "Не удалось записать файл обновления в «{}»: {err}",
                target_dir.display()
            ));
            return false;
        }
        let _ = fs::remove_file(&probe);

        let runner_dir = std::env::temp_dir().join("UTool-updater");
        let runner_path = runner_dir.join("updater.exe");
        let _ = fs::create_dir_all(&runner_dir);
        if let Err(err) = fs::copy(&self.updater_exe_path, &runner_path) {
            let mut st = self.status.lock().unwrap();
            st.state = "failed".to_string();
            st.last_error = Some(err.to_string());
            return false;
        }

        let pid = std::process::id();
        let mut cmd = Command::new(&runner_path);
        cmd.args(["--pid", &pid.to_string(), "--staging", &staging_path, "--target-exe", &target_exe])
            .creation_flags(CREATE_NO_WINDOW);
        match cmd.spawn() {
            Ok(_) => {
                let mut st = self.status.lock().unwrap();
                st.state = "applying".to_string();
                paths::append_log_line(
                    &self.paths.update_log(),
                    &format!("Updater started: target={target_exe}, version={:?}", st.latest_version),
                );
                true
            }
            Err(err) => {
                let mut st = self.status.lock().unwrap();
                st.state = "failed".to_string();
                st.last_error = Some(format!("Не удалось запустить updater.exe: {err}"));
                false
            }
        }
    }
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut item = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = item.enclosed_name().map(|p| p.to_path_buf()) else { continue };
        let out_path = dest.join(rel);
        if item.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = fs::File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut item, &mut out).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn verify_staged_pe(path: &Path) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|_| "В архиве обновления отсутствует UTool.exe.".to_string())?;
    if bytes.len() < 64 || &bytes[0..2] != b"MZ" {
        return Err("Извлечённый UTool.exe повреждён.".to_string());
    }
    Ok(())
}

fn is_valid_sha256_hex(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.len() == 64 && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_and_verify_manifest(raw: &str) -> Result<ManifestPayload, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let Some(sig_v) = root.get("signature") else {
        return Err("Манифест не содержит подписи.".to_string());
    };
    if !sig_v.is_string() {
        return Err("Манифест не содержит подписи.".to_string());
    }
    if !verify_signed_json(&root) {
        return Err("Подпись манифеста недействительна: возможно, пакет подменён.".to_string());
    }
    let manifest: ManifestPayload = serde_json::from_value(root).map_err(|e| e.to_string())?;
    let Some(pkg) = &manifest.package else {
        return Err("Манифест не содержит данных о пакете.".to_string());
    };
    let url = pkg.url.trim();
    if url.is_empty() || !is_valid_sha256_hex(&pkg.sha256) {
        return Err("Манифест содержит некорректные данные пакета.".to_string());
    }
    let has_env_override = std::env::var("UTOOL_UPDATE_MANIFEST_URL")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if !has_env_override && !url.starts_with("https://") {
        return Err("URL пакета обновления должен использовать HTTPS.".to_string());
    }
    AppVersion::parse_compat(&manifest.version)?;
    if let Some(min_v) = manifest.minimum_required_version.as_deref() {
        if !min_v.trim().is_empty() {
            AppVersion::parse_compat(min_v)?;
        }
    }
    Ok(manifest)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AppVersion(pub u64, pub u64, pub u64, pub u64);

impl std::fmt::Display for AppVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}.{}", self.0, self.1, self.2, self.3)
    }
}

impl AppVersion {
    #[cfg(test)]
    pub fn parse_strict(raw: &str) -> Result<Self, String> {
        let clean = raw
            .trim()
            .strip_prefix('v')
            .or_else(|| raw.trim().strip_prefix('V'))
            .unwrap_or(raw.trim());
        let parts: Vec<&str> = clean.split('.').collect();
        if parts.len() != 4 {
            return Err(format!("Некорректный формат версии '{raw}' (ожидается MAJOR.MINOR.BUILD.PATCH)."));
        }
        let mut nums = [0u64; 4];
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty()
                || !part.bytes().all(|b| b.is_ascii_digit())
                || (*part != "0" && part.starts_with('0'))
            {
                return Err(format!("Некорректный компонент версии '{part}' в '{raw}'."));
            }
            nums[i] = part
                .parse::<u64>()
                .map_err(|_| format!("Слишком большое число в версии '{raw}'."))?;
        }
        Ok(Self(nums[0], nums[1], nums[2], nums[3]))
    }

    pub fn parse_compat(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let clean = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        if clean.is_empty() {
            return Err("Версия не задана.".to_string());
        }
        let parts: Vec<&str> = clean.split('.').collect();
        if parts.is_empty() || parts.len() > 4 {
            return Err(format!("Некорректный формат версии '{raw}'."));
        }
        let mut nums = [0u64; 4];
        for (i, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("Некорректный формат версии '{raw}'."));
            }
            nums[i] = part
                .parse::<u64>()
                .map_err(|_| format!("Некорректный формат версии '{raw}'."))?;
        }
        Ok(Self(nums[0], nums[1], nums[2], nums[3]))
    }
}

fn safe_version_dir(v: &str) -> String {
    v.chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect()
}

// ---- ConfigUpdateService ----

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigUpdateStatus {
    pub available: bool,
    pub should_notify: bool,
    pub dismissed: bool,
    pub local_hash: String,
    pub remote_hash: Option<String>,
    pub remote_version: Option<String>,
    pub remote_note: Option<String>,
    pub remote_updated_at: Option<String>,
    pub changed_sheets: Vec<String>,
    pub state: String,
}

impl Default for ConfigUpdateStatus {
    fn default() -> Self {
        Self {
            available: false,
            should_notify: false,
            dismissed: false,
            local_hash: String::new(),
            remote_hash: None,
            remote_version: None,
            remote_note: None,
            remote_updated_at: None,
            changed_sheets: Vec::new(),
            state: "idle".to_string(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ConfigUpdateState {
    dismissed_hash: Option<String>,
    dismissed_at_utc: Option<DateTime<Utc>>,
    last_applied_hash: Option<String>,
    last_applied_at_utc: Option<DateTime<Utc>>,
}

struct ConfigInner {
    pending_remote_json: Option<String>,
    pending_remote_hash: Option<String>,
    status: ConfigUpdateStatus,
}

pub struct ConfigUpdateService {
    google: Arc<GoogleSheetsService>,
    state_file_path: PathBuf,
    config_file_path: PathBuf,
    use_custom_config_path: bool,
    http: Client,
    inner: Mutex<ConfigInner>,
}

impl ConfigUpdateService {
    pub fn new(
        google: Arc<GoogleSheetsService>,
        state_file_path: Option<PathBuf>,
        config_file_path: Option<PathBuf>,
        paths: &AppPaths,
    ) -> Self {
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            google,
            state_file_path: state_file_path.unwrap_or_else(|| paths.config_update_state_file()),
            use_custom_config_path: config_file_path.is_some(),
            config_file_path: config_file_path.unwrap_or_else(|| paths.visual_config_file()),
            http,
            inner: Mutex::new(ConfigInner {
                pending_remote_json: None,
                pending_remote_hash: None,
                status: ConfigUpdateStatus::default(),
            }),
        }
    }

    pub async fn check_for_config_update(&self, ignore_dismissed: bool) -> ConfigUpdateStatus {
        match self.fetch_remote_config_text().await {
            Some(raw) if !raw.trim().is_empty() => {
                self.evaluate_remote_config(&raw, ignore_dismissed, true)
                    .unwrap_or_else(|_| self.update_up_to_date_status())
            }
            _ => self.update_up_to_date_status(),
        }
    }

    pub fn get_status(&self) -> ConfigUpdateStatus {
        let local_hash = self.read_local_fingerprint();
        let mut guard = self.inner.lock().unwrap();
        if guard.pending_remote_hash.as_deref() == Some(&local_hash) {
            guard.pending_remote_json = None;
            guard.pending_remote_hash = None;
            guard.status.local_hash = local_hash.clone();
            guard.status.remote_hash = Some(local_hash);
            guard.status.available = false;
            guard.status.should_notify = false;
            guard.status.dismissed = false;
            guard.status.changed_sheets.clear();
            guard.status.state = "up_to_date".to_string();
        } else {
            guard.status.local_hash = local_hash;
        }
        guard.status.clone()
    }

    pub fn apply_config_update(&self) -> Result<Value, String> {
        let (remote_json, remote_hash) = {
            let guard = self.inner.lock().unwrap();
            let Some(rj) = guard.pending_remote_json.clone() else {
                return Err("Нет загруженного обновления конфигурации.".to_string());
            };
            let Some(rh) = guard.pending_remote_hash.clone() else {
                return Err("Нет загруженного обновления конфигурации.".to_string());
            };
            (rj, rh)
        };

        let saved_config = if self.use_custom_config_path {
            paths::write_atomic_str(&self.config_file_path, &remote_json)?;
            serde_json::from_str::<Value>(&remote_json).map_err(|e| e.to_string())?
        } else {
            self.google.save_table_visual_config(&remote_json)?;
            self.google.get_table_visual_config()
        };

        let mut disk_state = self.load_state();
        disk_state.last_applied_hash = Some(remote_hash.clone());
        disk_state.last_applied_at_utc = Some(Utc::now());
        if disk_state.dismissed_hash.as_deref() == Some(&remote_hash) {
            disk_state.dismissed_hash = None;
            disk_state.dismissed_at_utc = None;
        }
        self.save_state(&disk_state);

        let next_status = {
            let mut guard = self.inner.lock().unwrap();
            guard.pending_remote_json = None;
            guard.pending_remote_hash = None;
            guard.status.local_hash = remote_hash.clone();
            guard.status.remote_hash = Some(remote_hash);
            guard.status.available = false;
            guard.status.should_notify = false;
            guard.status.dismissed = false;
            guard.status.changed_sheets.clear();
            guard.status.state = "up_to_date".to_string();
            guard.status.clone()
        };

        Ok(json!({
            "ok": true,
            "config": saved_config,
            "status": next_status
        }))
    }

    pub fn dismiss_config_update(&self) -> ConfigUpdateStatus {
        let mut guard = self.inner.lock().unwrap();
        let Some(remote_hash) = guard.status.remote_hash.clone() else {
            return guard.status.clone();
        };
        let mut disk_state = self.load_state();
        disk_state.dismissed_hash = Some(remote_hash);
        disk_state.dismissed_at_utc = Some(Utc::now());
        self.save_state(&disk_state);

        guard.status.dismissed = true;
        guard.status.should_notify = false;
        guard.status.clone()
    }

    pub fn build_exportable_config_json(&self) -> String {
        let local_doc = self.read_local_doc();
        let now_utc = Utc::now();
        let mut out = Map::new();
        out.insert("configVersion".into(), Value::String(now_utc.format("%Y.%m.%d-%H%M").to_string()));
        out.insert("updatedAt".into(), Value::String(now_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string()));

        // Always leave spreadsheetId empty in exportable public configs.
        out.insert("spreadsheetId".into(), Value::String(String::new()));

        let sheets = local_doc
            .as_ref()
            .and_then(|v| v.get("sheets"))
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new()));
        out.insert("sheets".into(), sheets);

        if let Some(obj) = local_doc.as_ref().and_then(|v| v.as_object()) {
            for (k, v) in obj {
                if matches!(
                    k.as_str(),
                    "signature" | "configVersion" | "updatedAt" | "publishedAt" | "spreadsheetId" | "sheets"
                ) {
                    continue;
                }
                out.insert(k.clone(), v.clone());
            }
        }

        let mut text = serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_else(|_| "{}".to_string());
        text.push('\n');
        text
    }

    fn evaluate_remote_config(
        &self,
        remote_raw: &str,
        ignore_dismissed: bool,
        require_signature: bool,
    ) -> Result<ConfigUpdateStatus, String> {
        let (clean_json, remote_version, remote_note, remote_updated_at) =
            validate_and_normalize_remote_config(remote_raw, require_signature)?;
        let remote_val: Value = serde_json::from_str(&clean_json).map_err(|e| e.to_string())?;
        let local_val = self.read_local_doc();

        let remote_hash = compute_sections_fingerprint(&remote_val);
        let local_hash = local_val
            .as_ref()
            .map(compute_sections_fingerprint)
            .unwrap_or_else(empty_config_fingerprint);

        if local_hash == remote_hash {
            let mut guard = self.inner.lock().unwrap();
            guard.pending_remote_json = None;
            guard.pending_remote_hash = None;
            guard.status = ConfigUpdateStatus {
                available: false,
                should_notify: false,
                dismissed: false,
                local_hash,
                remote_hash: Some(remote_hash),
                remote_version,
                remote_note,
                remote_updated_at,
                changed_sheets: Vec::new(),
                state: "up_to_date".to_string(),
            };
            return Ok(guard.status.clone());
        }

        // First launch / empty local config: auto-apply remote config without extra prompt.
        if local_hash == empty_config_fingerprint() && !self.use_custom_config_path {
            if self.google.save_table_visual_config(&clean_json).is_ok() {
                let mut disk_state = self.load_state();
                disk_state.last_applied_hash = Some(remote_hash.clone());
                disk_state.last_applied_at_utc = Some(Utc::now());
                self.save_state(&disk_state);

                let mut guard = self.inner.lock().unwrap();
                guard.pending_remote_json = None;
                guard.pending_remote_hash = None;
                guard.status = ConfigUpdateStatus {
                    available: false,
                    should_notify: false,
                    dismissed: false,
                    local_hash: remote_hash.clone(),
                    remote_hash: Some(remote_hash),
                    remote_version,
                    remote_note,
                    remote_updated_at,
                    changed_sheets: Vec::new(),
                    state: "up_to_date".to_string(),
                };
                return Ok(guard.status.clone());
            }
        }

        let changed_sheets = build_changed_sheets(local_val.as_ref(), &remote_val);
        let disk_state = self.load_state();
        let dismissed = disk_state.dismissed_hash.as_deref() == Some(&remote_hash);

        let mut guard = self.inner.lock().unwrap();
        guard.pending_remote_json = Some(clean_json);
        guard.pending_remote_hash = Some(remote_hash.clone());
        guard.status = ConfigUpdateStatus {
            available: true,
            dismissed,
            should_notify: ignore_dismissed || !dismissed,
            local_hash,
            remote_hash: Some(remote_hash),
            remote_version,
            remote_note,
            remote_updated_at,
            changed_sheets,
            state: "available".to_string(),
        };
        Ok(guard.status.clone())
    }

    fn update_up_to_date_status(&self) -> ConfigUpdateStatus {
        let local_hash = self.read_local_fingerprint();
        let mut guard = self.inner.lock().unwrap();
        guard.pending_remote_json = None;
        guard.pending_remote_hash = None;
        guard.status = ConfigUpdateStatus {
            available: false,
            should_notify: false,
            dismissed: false,
            local_hash,
            remote_hash: None,
            remote_version: None,
            remote_note: None,
            remote_updated_at: None,
            changed_sheets: Vec::new(),
            state: "up_to_date".to_string(),
        };
        guard.status.clone()
    }

    async fn fetch_remote_config_text(&self) -> Option<String> {
        if let Ok(env_url) = std::env::var("UTOOL_CONFIG_UPDATE_URL") {
            let trimmed = env_url.trim();
            if !trimmed.is_empty() {
                let allowed = trimmed.starts_with("https://")
                    || trimmed.starts_with("http://127.0.0.1")
                    || trimmed.starts_with("http://localhost");
                if !allowed {
                    return None;
                }
                return self.try_download_text(trimmed).await.0;
            }
        }
        let (primary_text, status) = self.try_download_text(PRIMARY_REMOTE_CONFIG_URL).await;
        if primary_text.is_some() {
            return primary_text;
        }
        if status == Some(StatusCode::NOT_FOUND) {
            return self.try_download_text(FALLBACK_REMOTE_CONFIG_URL).await.0;
        }
        None
    }

    async fn try_download_text(&self, base_url: &str) -> (Option<String>, Option<StatusCode>) {
        let sep = if base_url.contains('?') { '&' } else { '?' };
        let url = format!("{base_url}{sep}cache_bust={}", Utc::now().timestamp_millis());
        let Ok(resp) = self
            .http
            .get(&url)
            .header("Cache-Control", "no-cache, no-store")
            .send()
            .await
        else {
            return (None, None);
        };
        let status = resp.status();
        if !status.is_success() {
            return (None, Some(status));
        }
        if resp.content_length().map_or(false, |l| l > MAX_REMOTE_CONFIG_BYTES as u64) {
            return (None, Some(status));
        }
        let Ok(bytes) = resp.bytes().await else { return (None, Some(status)) };
        if bytes.len() > MAX_REMOTE_CONFIG_BYTES {
            return (None, Some(status));
        }
        (String::from_utf8(bytes.to_vec()).ok(), Some(status))
    }

    fn read_local_fingerprint(&self) -> String {
        self.read_local_doc()
            .as_ref()
            .map(compute_sections_fingerprint)
            .unwrap_or_else(empty_config_fingerprint)
    }

    fn read_local_doc(&self) -> Option<Value> {
        if self.use_custom_config_path {
            let raw = fs::read_to_string(&self.config_file_path).ok()?;
            serde_json::from_str(&raw).ok()
        } else {
            Some(self.google.get_table_visual_config())
        }
    }

    fn load_state(&self) -> ConfigUpdateState {
        fs::read_to_string(&self.state_file_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save_state(&self, state: &ConfigUpdateState) {
        if let Ok(json) = serde_json::to_string_pretty(state) {
            let _ = paths::write_atomic_str(&self.state_file_path, &json);
        }
    }
}

fn validate_and_normalize_remote_config(
    raw: &str,
    require_signature: bool,
) -> Result<(String, Option<String>, Option<String>, Option<String>), String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("Некорректный JSON конфигурации: {e}"))?;
    let Some(obj) = root.as_object() else {
        return Err("Конфигурация должна быть JSON-объектом.".to_string());
    };
    let has_sheets = obj.get("sheets").map_or(false, |v| v.is_object());
    let has_sections = obj.get("sections").map_or(false, |v| v.is_array());
    let has_blocks = obj.get("manualBlocks").map_or(false, |v| v.is_array());
    if !has_sheets && !has_sections && !has_blocks {
        return Err("Конфигурация не содержит описания листов или секций.".to_string());
    }
    let has_sig = obj
        .get("signature")
        .and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if require_signature {
        if !has_sig || !verify_signed_json(&root) {
            return Err("Подпись конфигурации отсутствует или недействительна.".to_string());
        }
    } else if has_sig && !verify_signed_json(&root) {
        return Err("Подпись конфигурации недействительна.".to_string());
    }

    let version = obj.get("configVersion").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    let note = obj.get("note").and_then(|v| v.as_str()).map(|s| s.trim().to_string());
    let updated_at = obj.get("updatedAt").and_then(|v| v.as_str()).map(|s| s.trim().to_string());

    let mut cleaned = obj.clone();
    cleaned.remove("signature");
    let clean_json = serde_json::to_string_pretty(&Value::Object(cleaned)).map_err(|e| e.to_string())?;
    Ok((clean_json, version, note, updated_at))
}

pub fn compute_sections_fingerprint(root: &Value) -> String {
    let Some(obj) = root.as_object() else {
        return empty_config_fingerprint();
    };
    let mut out = Map::new();
    // Intentionally exclude spreadsheetId so public table-config.json matches local configs.
    let mut sheets_out = Map::new();
    if let Some(sheets_obj) = obj.get("sheets").and_then(|v| v.as_object()) {
        let mut names: Vec<&String> = sheets_obj
            .iter()
            .filter(|(_, val)| is_sheet_non_empty(val))
            .map(|(k, _)| k)
            .collect();
        names.sort_unstable();
        for name in names {
            sheets_out.insert(name.clone(), canonical_sheet(&sheets_obj[name]));
        }
    }
    out.insert("sheets".into(), Value::Object(sheets_out));

    for top_key in ["sections", "manualBlocks", "rosterDiscovery", "dayReport", "workPlan"] {
        if let Some(v) = obj.get(top_key) {
            if v.is_object() || v.is_array() {
                out.insert(top_key.into(), canonicalize_value(v, None));
            }
        }
    }

    let bytes = serde_json::to_vec(&Value::Object(out)).unwrap_or_default();
    hex::encode(Sha256::digest(bytes))
}

fn empty_config_fingerprint() -> String {
    let bytes = serde_json::to_vec(&json!({ "sheets": {} })).unwrap_or_default();
    hex::encode(Sha256::digest(bytes))
}

fn is_sheet_non_empty(sheet: &Value) -> bool {
    let Some(obj) = sheet.as_object() else { return false };
    for key in ["sources", "targets", "sections", "blocks"] {
        if obj.get(key).and_then(|v| v.as_array()).map_or(false, |a| !a.is_empty()) {
            return true;
        }
    }
    false
}

fn compute_sheet_fingerprint(sheet: &Value) -> String {
    let val = if is_sheet_non_empty(sheet) {
        canonical_sheet(sheet)
    } else {
        Value::Null
    };
    let bytes = serde_json::to_vec(&val).unwrap_or_default();
    hex::encode(Sha256::digest(bytes))
}

fn canonical_sheet(sheet: &Value) -> Value {
    let sources = normalize_cell_entries(sheet, "sources");
    let targets = normalize_cell_entries(sheet, "targets");

    let inferred_hours = sources.iter().any(|(_, k)| k == "hours") || targets.iter().any(|(_, k)| k == "hours");
    let inferred_points = sources.iter().any(|(_, k)| k == "points") || targets.iter().any(|(_, k)| k == "points");

    let collect_hours = sheet
        .get("collectHours")
        .and_then(|v| v.as_bool())
        .unwrap_or(inferred_hours);
    let collect_points = sheet
        .get("collectPoints")
        .and_then(|v| v.as_bool())
        .unwrap_or(inferred_points);

    let mut out = Map::new();
    out.insert("collectHours".into(), Value::Bool(collect_hours));
    out.insert("collectPoints".into(), Value::Bool(collect_points));
    out.insert("sources".into(), canonical_cell_list(&sources));
    out.insert("targets".into(), canonical_cell_list(&targets));

    for key in ["sections", "blocks"] {
        if let Some(v) = sheet.get(key) {
            if v.is_object() || v.as_array().map_or(false, |a| !a.is_empty()) {
                out.insert(key.into(), canonicalize_value(v, None));
            }
        }
    }
    Value::Object(out)
}

fn normalize_cell_entries(sheet: &Value, prop: &str) -> Vec<(String, String)> {
    let mut unique = HashMap::<String, String>::new();
    if let Some(arr) = sheet.get(prop).and_then(|v| v.as_array()) {
        for item in arr {
            let (raw_cell, raw_kind) = if let Some(s) = item.as_str() {
                (s.to_string(), String::new())
            } else if let Some(obj) = item.as_object() {
                let c = obj.get("cell").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let k = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string();
                (c, k)
            } else {
                continue;
            };
            let cell = raw_cell.trim().to_ascii_uppercase();
            if cell.is_empty() {
                continue;
            }
            let kind = raw_kind.trim().to_ascii_lowercase();
            unique.insert(cell, kind);
        }
    }
    let mut items: Vec<(String, String)> = unique.into_iter().collect();
    items.sort();
    items
}

fn canonical_cell_list(items: &[(String, String)]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|(cell, kind)| json!({ "cell": cell, "kind": kind }))
            .collect(),
    )
}

fn build_changed_sheets(local_root: Option<&Value>, remote_root: &Value) -> Vec<String> {
    let mut names = BTreeSet::<String>::new();
    let local_sheets = local_root.and_then(|r| r.get("sheets")).and_then(|v| v.as_object());
    let remote_sheets = remote_root.get("sheets").and_then(|v| v.as_object());
    if let Some(ls) = local_sheets {
        for k in ls.keys() {
            names.insert(k.clone());
        }
    }
    if let Some(rs) = remote_sheets {
        for k in rs.keys() {
            names.insert(k.clone());
        }
    }

    let mut changed = Vec::new();
    for name in names {
        let l_el = local_sheets.and_then(|m| m.get(&name));
        let r_el = remote_sheets.and_then(|m| m.get(&name));
        let l_non_empty = l_el.map_or(false, is_sheet_non_empty);
        let r_non_empty = r_el.map_or(false, is_sheet_non_empty);
        if !l_non_empty && !r_non_empty {
            continue;
        }
        let l_fp = if l_non_empty { compute_sheet_fingerprint(l_el.unwrap()) } else { String::new() };
        let r_fp = if r_non_empty { compute_sheet_fingerprint(r_el.unwrap()) } else { String::new() };
        if l_fp != r_fp {
            changed.push(name);
        }
    }
    let l_report = local_root
        .and_then(|r| r.get("dayReport"))
        .filter(|v| v.is_object())
        .map(|v| canonicalize_value(v, None));
    let r_report = remote_root
        .get("dayReport")
        .filter(|v| v.is_object())
        .map(|v| canonicalize_value(v, None));
    if l_report != r_report && (l_report.is_some() || r_report.is_some()) {
        changed.push("Итоги дня".to_string());
    }
    let l_plan = local_root
        .and_then(|r| r.get("workPlan"))
        .filter(|v| v.is_object())
        .map(|v| canonicalize_value(v, None));
    let r_plan = remote_root
        .get("workPlan")
        .filter(|v| v.is_object())
        .map(|v| canonicalize_value(v, None));
    if l_plan != r_plan && (l_plan.is_some() || r_plan.is_some()) {
        changed.push("План работы".to_string());
    }
    changed
}

pub fn run_config_update_self_test() -> Result<(), String> {
    let temp_root = std::env::temp_dir().join(format!("utool-rs-cfgtest-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&temp_root).map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        let paths = AppPaths {
            root: temp_root.clone(),
            runtime: temp_root.join("runtime"),
            logs: temp_root.join("logs"),
            temp: temp_root.join("temp"),
            webview: temp_root.join("webview"),
            bridge: temp_root.join("bridge"),
            native: temp_root.join("native"),
            updates: temp_root.join("updates"),
        };
        let state_file = temp_root.join("state.json");
        let config_file = temp_root.join("config.json");

        let local_initial = r#"{
          "spreadsheetId": "sheet-1",
          "sheets": {
            "Рейтинг": {
              "collectHours": true,
              "collectPoints": true,
              "targets": [{"cell": "O8", "kind": "hours"}],
              "sources": [{"cell": "N7", "kind": "points"}, {"cell": "N8", "kind": "hours"}]
            },
            "ПустойЛист": { "sources": [], "targets": [] }
          }
        }"#;
        fs::write(&config_file, local_initial).map_err(|e| e.to_string())?;

        let google = Arc::new(GoogleSheetsService::new(paths.clone()));
        let svc = ConfigUpdateService::new(google, Some(state_file), Some(config_file), &paths);

        let same_remote = r#"{
          "configVersion": "2026.12.18-2000",
          "updatedAt": "2026-12-18T17:00:00Z",
          "spreadsheetId": "",
          "sheets": {
            "Рейтинг": {
              "sources": [{"cell": "n8", "kind": "hours"}, {"cell": "n7", "kind": "points"}],
              "targets": [{"cell": "o8", "kind": "hours"}]
            }
          }
        }"#;
        let same_res = svc.evaluate_remote_config(same_remote, false, false)?;
        if same_res.available || same_res.should_notify {
            return Err("ConfigSelfTest failed: equivalent sections triggered update.".to_string());
        }

        let embedded: Value = serde_json::from_str(assets::DEFAULT_TABLE_CONFIG)
            .map_err(|e| format!("Embedded table-config.json invalid: {e}"))?;
        if embedded.get("spreadsheetId").and_then(|v| v.as_str()).unwrap_or("") != "" {
            return Err("ConfigSelfTest failed: embedded table-config.json must keep spreadsheetId empty.".to_string());
        }
        let rating_sources = embedded
            .pointer("/sheets/Рейтинг/sources")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let rating_targets = embedded
            .pointer("/sheets/Рейтинг/targets")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        if rating_sources != 83 || rating_targets != 83 {
            return Err(format!(
                "ConfigSelfTest failed: embedded Рейтинг expected 83/83, got {rating_sources}/{rating_targets}."
            ));
        }

        let changed_remote = r#"{
          "configVersion": "2026.12.18-2010",
          "note": "Добавлена секция N9",
          "spreadsheetId": "sheet-1",
          "sheets": {
            "Рейтинг": {
              "sources": [
                {"cell": "N7", "kind": "points"},
                {"cell": "N8", "kind": "hours"},
                {"cell": "N9", "kind": "hours"}
              ],
              "targets": [{"cell": "O8", "kind": "hours"}]
            }
          }
        }"#;
        let changed_res = svc.evaluate_remote_config(changed_remote, false, false)?;
        if !changed_res.available
            || !changed_res.should_notify
            || !changed_res.changed_sheets.contains(&"Рейтинг".to_string())
        {
            return Err("ConfigSelfTest failed: changed config not detected.".to_string());
        }

        let dismissed = svc.dismiss_config_update();
        if !dismissed.available || dismissed.should_notify || !dismissed.dismissed {
            return Err("ConfigSelfTest failed: dismiss did not suppress notification.".to_string());
        }

        let recheck = svc.evaluate_remote_config(changed_remote, false, false)?;
        if recheck.should_notify || !recheck.available {
            return Err("ConfigSelfTest failed: dismissed hash re-notified.".to_string());
        }

        let newer_remote = r#"{
          "configVersion": "2026.12.18-2015",
          "spreadsheetId": "sheet-1",
          "sheets": {
            "Рейтинг": {
              "sources": [{"cell": "N10", "kind": "hours"}],
              "targets": [{"cell": "O10", "kind": "hours"}]
            }
          }
        }"#;
        let newer_res = svc.evaluate_remote_config(newer_remote, false, false)?;
        if !newer_res.available || !newer_res.should_notify || newer_res.dismissed {
            return Err("ConfigSelfTest failed: newer hash did not notify.".to_string());
        }

        let bad_sig = r#"{"spreadsheetId":"sheet-1","sheets":{},"signature":"AAAA"}"#;
        if validate_and_normalize_remote_config(bad_sig, true).is_ok() {
            return Err("ConfigSelfTest failed: invalid signature accepted.".to_string());
        }
        let no_sig = r#"{"spreadsheetId":"sheet-1","sheets":{}}"#;
        if validate_and_normalize_remote_config(no_sig, true).is_ok() {
            return Err("ConfigSelfTest failed: missing signature accepted.".to_string());
        }

        svc.apply_config_update()?;
        let after = svc.get_status();
        if after.available || after.should_notify || after.state != "up_to_date" {
            return Err("ConfigSelfTest failed: status did not reset after apply.".to_string());
        }
        Ok(())
    })();
    let _ = fs::remove_dir_all(&temp_root);
    res
}

#[cfg(test)]
mod config_sync_tests {
    use super::*;

    #[test]
    fn fingerprint_ignores_spreadsheet_id() {
        let a = json!({
            "spreadsheetId": "",
            "sheets": {
                "Рейтинг": {
                    "sources": [{"cell": "N7", "kind": "points"}],
                    "targets": [{"cell": "O7", "kind": "points"}]
                }
            }
        });
        let b = json!({
            "spreadsheetId": "1AbCdEfGhIjKlMnOpQrStUvWxYz",
            "sheets": {
                "Рейтинг": {
                    "sources": [{"cell": "n7", "kind": "points"}],
                    "targets": [{"cell": "o7", "kind": "points"}]
                }
            }
        });
        assert_eq!(compute_sections_fingerprint(&a), compute_sections_fingerprint(&b));
    }

    #[test]
    fn embedded_default_config_is_sanitized_and_complete() {
        let doc: Value = serde_json::from_str(assets::DEFAULT_TABLE_CONFIG).unwrap();
        assert_eq!(doc.get("spreadsheetId").and_then(|v| v.as_str()), Some(""));
        assert!(doc.get("signature").is_none());
        let src_len = doc.pointer("/sheets/Рейтинг/sources").and_then(|v| v.as_array()).unwrap().len();
        let dst_len = doc.pointer("/sheets/Рейтинг/targets").and_then(|v| v.as_array()).unwrap().len();
        assert_eq!(src_len, 83);
        assert_eq!(dst_len, 83);
    }

    #[test]
    fn four_component_version_ordering_and_validation() {
        let p = |s: &str| AppVersion::parse_compat(s).unwrap();
        assert!(p("1.0.100.0") < p("1.0.100.1"));
        assert!(p("1.0.100.9") < p("1.0.100.10"));
        assert!(p("1.0.100.15") < p("1.0.101.0"));
        assert!(p("1.0.101.5") < p("1.1.102.0"));

        // Migration compatibility with legacy 3-part versions.
        assert!(p("1.0.0") < p("1.0.100.0"));
        assert!(p("1.0.43") < p("1.0.100.0"));
        assert_eq!(p("1.0.100.0"), p("v1.0.100.0"));
        assert_eq!(p("1.0.100.2").to_string(), "1.0.100.2");

        // Strict rejections.
        assert!(AppVersion::parse_strict("1.0.100.2").is_ok());
        assert!(AppVersion::parse_strict("1.0.100").is_err());
        assert!(AppVersion::parse_strict("1.0.01.0").is_err());
        assert!(AppVersion::parse_strict("1.0.100.0-fix1").is_err());
        assert!(AppVersion::parse_compat("").is_err());
        assert!(AppVersion::parse_compat("v1.0.bad.0").is_err());
    }

    #[test]
    fn manifest_rejects_invalid_signature_and_bad_hash() {
        assert!(!is_valid_sha256_hex("short"));
        assert!(!is_valid_sha256_hex(&"z".repeat(64)));
        assert!(is_valid_sha256_hex(&"a".repeat(64)));

        let unsigned = r#"{"version":"1.0.100.0","package":{"url":"https://example.com/a.zip","size":10,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#;
        assert!(parse_and_verify_manifest(unsigned).is_err());

        let bad_sig = r#"{"version":"1.0.100.0","signature":"AAAA","package":{"url":"https://example.com/a.zip","size":10,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#;
        assert!(parse_and_verify_manifest(bad_sig).is_err());
    }

    #[test]
    fn remote_config_requires_signature_and_tracks_day_report() {
        let unsigned = r#"{"spreadsheetId":"","sheets":{"Рейтинг":{"sources":[],"targets":[]}}}"#;
        assert!(validate_and_normalize_remote_config(unsigned, true).is_err());
        let null_sig = r#"{"spreadsheetId":"","sheets":{"Рейтинг":{"sources":[],"targets":[]}},"signature":null}"#;
        assert!(validate_and_normalize_remote_config(null_sig, true).is_err());
        let bad_sig = r#"{"spreadsheetId":"","sheets":{"Рейтинг":{"sources":[],"targets":[]}},"signature":"AAAA"}"#;
        assert!(validate_and_normalize_remote_config(bad_sig, true).is_err());

        let local = json!({
            "sheets": { "Рейтинг": { "sources": [], "targets": [] } },
            "dayReport": { "curatorRoleId": "111111111111111111", "rewardMinPoints": 100 }
        });
        let remote = json!({
            "sheets": { "Рейтинг": { "sources": [], "targets": [] } },
            "dayReport": { "curatorRoleId": "1273038671997698122", "rewardMinPoints": 100 }
        });
        assert_ne!(compute_sections_fingerprint(&local), compute_sections_fingerprint(&remote));
        assert_eq!(build_changed_sheets(Some(&local), &remote), vec!["Итоги дня".to_string()]);
    }
}
