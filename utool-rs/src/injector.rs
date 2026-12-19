use crate::assets;
use crate::paths::AppPaths;
use crate::win32;
use sha2::{Digest, Sha256};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

const NATIVE_DLL_FILE_NAME: &str = "bridge_injector_20261219_02.dll";
const NATIVE_DLL_X86_FILE_NAME: &str = "bridge_injector_x86_20261219_02.dll";
const NATIVE_HELPER_X86_FILE_NAME: &str = "injector_helper_x86_20261219_02.exe";
const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Default)]
pub struct InjectResult {
    pub ok: bool,
    pub method: Option<String>,
    pub error: Option<String>,
    pub is_permanent_error: bool,
}

pub struct InjectorService {
    paths: AppPaths,
    native_cache_dir: PathBuf,
    native_dll_path: PathBuf,
    native_dll_x86_path: PathBuf,
    native_helper_x86_path: PathBuf,
    extract_state: Mutex<bool>,
}

impl InjectorService {
    pub fn new(paths: AppPaths) -> Self {
        paths.initialize();
        let native_cache_dir = paths.native.clone();
        let _ = fs::create_dir_all(&native_cache_dir);
        let native_dll_path = native_cache_dir.join(NATIVE_DLL_FILE_NAME);
        let native_dll_x86_path = native_cache_dir.join(NATIVE_DLL_X86_FILE_NAME);
        let native_helper_x86_path = native_cache_dir.join(NATIVE_HELPER_X86_FILE_NAME);
        let svc = Self {
            paths,
            native_cache_dir,
            native_dll_path,
            native_dll_x86_path,
            native_helper_x86_path,
            extract_state: Mutex::new(false),
        };
        svc.cleanup_old_native_modules();
        svc
    }

    pub fn native_dll_path(&self) -> String {
        self.native_dll_path.to_string_lossy().into_owned()
    }

    pub fn ensure_native_dll(&self) -> Result<(), String> {
        let mut extracted = self.extract_state.lock().map_err(|_| "Mutex poisoned".to_string())?;
        if *extracted
            && asset_matches(assets::NATIVE_DLL_X64, &self.native_dll_path)
            && asset_matches(assets::NATIVE_DLL_X86, &self.native_dll_x86_path)
            && asset_matches(assets::NATIVE_HELPER_X86, &self.native_helper_x86_path)
        {
            return Ok(());
        }

        match (|| -> Result<(), String> {
            extract_asset(assets::NATIVE_DLL_X64, &self.native_dll_path)?;
            extract_asset(assets::NATIVE_DLL_X86, &self.native_dll_x86_path)?;
            extract_asset(assets::NATIVE_HELPER_X86, &self.native_helper_x86_path)?;
            Ok(())
        })() {
            Ok(()) => {
                *extracted = true;
                Ok(())
            }
            Err(err) => {
                *extracted = false;
                Err(format!(
                    "{err} Возможно, файл заблокирован защитой Windows. Откройте «Безопасность Windows -> Журнал защиты», чтобы увидеть имя обнаружения."
                ))
            }
        }
    }

    fn cleanup_old_native_modules(&self) {
        let Ok(entries) = fs::read_dir(&self.native_cache_dir) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
            let keep = name.eq_ignore_ascii_case(NATIVE_DLL_FILE_NAME)
                || name.eq_ignore_ascii_case(NATIVE_DLL_X86_FILE_NAME)
                || name.eq_ignore_ascii_case(NATIVE_HELPER_X86_FILE_NAME);
            if keep {
                continue;
            }
            if name.to_ascii_lowercase().starts_with("bridge_injector")
                || name.to_ascii_lowercase().starts_with("injector_helper_")
            {
                let _ = fs::remove_file(&p);
            }
        }
    }

    pub fn find_gmod_processes(&self) -> Vec<u32> {
        find_all_gmod_pids()
            .into_iter()
            .filter(|&pid| win32::find_main_window(pid).is_some())
            .collect()
    }

    pub fn is_process_ready(&self, pid: u32) -> bool {
        if win32::find_main_window(pid).is_none() {
            return false;
        }
        if !win32::has_module_loaded(pid, "engine.dll")
            || !win32::has_module_loaded(pid, "vstdlib.dll")
        {
            return false;
        }
        if win32::has_module_loaded(pid, "lua_shared.dll")
            || win32::has_module_loaded(pid, "menusystem.dll")
        {
            return true;
        }
        win32::get_process_exe_path(pid)
            .map(|p| has_garrysmod_root_for_exe(Path::new(&p)))
            .unwrap_or(false)
    }

    pub fn find_ready_gmod_process(&self) -> Option<u32> {
        self.find_gmod_processes()
            .into_iter()
            .find(|&pid| self.is_process_ready(pid))
    }

    pub fn build_session_file_path(&self, pid: u32) -> Result<PathBuf, String> {
        let started = win32::get_process_start_filetime(pid)
            .ok_or_else(|| "Не удалось определить время старта процесса GMod.".to_string())?;
        Ok(self.paths.bridge.join(format!("session_{pid}_{started}.txt")))
    }

    pub fn inject(&self, pid: u32) -> InjectResult {
        let mut result = InjectResult::default();
        if let Err(err) = self.ensure_native_dll() {
            result.error = Some(format!("Не удалось подготовить файлы моста: {err}"));
            return result;
        }
        let session_file = match self.build_session_file_path(pid) {
            Ok(p) => {
                if let Some(dir) = p.parent() {
                    let _ = fs::create_dir_all(dir);
                }
                p
            }
            Err(err) => {
                result.error = Some(format!("Не удалось определить сеанс GMod: {err}"));
                return result;
            }
        };

        if let Some(uipi_err) = win32::is_elevation_mismatch(pid) {
            result.error = Some(uipi_err);
            result.is_permanent_error = true;
            return result;
        }

        let is_x86 = match win32::try_is_32bit_process(pid) {
            Ok(v) => v,
            Err(err) => {
                result.error = Some(err);
                return result;
            }
        };

        let expected_module = if is_x86 { NATIVE_DLL_X86_FILE_NAME } else { NATIVE_DLL_FILE_NAME };
        if (win32::has_module_loaded(pid, expected_module)
            || win32::has_module_prefix_loaded(pid, "bridge_injector"))
            && session_file.is_file()
        {
            result.ok = true;
            result.method = Some("already_loaded".to_string());
            return result;
        }

        if is_x86 {
            return self.inject_x86(pid, &session_file);
        }

        if let Some((hwnd, thread_id)) = win32::find_main_window(pid) {
            match win32::inject_via_hook(hwnd, thread_id, &self.native_dll_path, &session_file) {
                Ok(()) => {
                    result.ok = true;
                    result.method = Some("hook".to_string());
                    return result;
                }
                Err((denied, msg)) => {
                    result.error = Some(msg);
                    if denied {
                        result.is_permanent_error = true;
                        return result;
                    }
                }
            }
        } else {
            result.error = Some("Главное окно Garry's Mod не найдено.".to_string());
        }

        match win32::inject_via_load_library(pid, &self.native_dll_path, NATIVE_DLL_FILE_NAME, &session_file) {
            Ok(()) => {
                result.ok = true;
                result.error = None;
                result.method = Some("loadlibrary_fallback".to_string());
                result
            }
            Err((denied, msg)) => {
                if denied {
                    result.is_permanent_error = true;
                }
                result.error = Some(match result.error.take() {
                    Some(prev) if !prev.trim().is_empty() => format!("{prev} | Резервный метод: {msg}"),
                    _ => msg,
                });
                result
            }
        }
    }

    fn inject_x86(&self, pid: u32, session_file: &Path) -> InjectResult {
        let mut result = InjectResult {
            method: Some("x86_helper".to_string()),
            ..Default::default()
        };

        let mut cmd = Command::new(&self.native_helper_x86_path);
        cmd.arg(pid.to_string())
            .arg(&self.native_dll_x86_path)
            .arg(session_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => {
                result.error = Some("Не удалось запустить 32-битный загрузчик моста.".to_string());
                return result;
            }
        };

        let output = match child.wait_with_output() {
            Ok(o) => o,
            Err(err) => {
                result.error = Some(format!("Ошибка ожидания 32-битного загрузчика: {err}"));
                return result;
            }
        };

        let code = output.status.code().unwrap_or(-1);
        let stdout_s = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr_s = String::from_utf8_lossy(&output.stderr).trim().to_string();

        if code == 0 {
            result.ok = true;
            if !stdout_s.is_empty() {
                result.method = Some(format!("x86_{stdout_s}"));
            }
            return result;
        }

        if code == 3 {
            result.is_permanent_error = true;
            result.error = Some("Отказано в доступе к процессу GMod x86 (UIPI). Запустите UTool и игру с одинаковыми правами.".to_string());
            return result;
        }

        result.error = Some(if stderr_s.is_empty() {
            format!("32-битный загрузчик завершился с кодом {code}.")
        } else {
            stderr_s
        });
        result
    }
}

fn asset_matches(embedded: &[u8], destination: &Path) -> bool {
    let Ok(disk) = fs::read(destination) else { return false };
    Sha256::digest(embedded) == Sha256::digest(&disk)
}

fn extract_asset(embedded: &[u8], destination: &Path) -> Result<(), String> {
    if asset_matches(embedded, destination) {
        return Ok(());
    }
    crate::paths::write_atomic_bytes(destination, embedded)
}

fn is_excluded_helper_name(lower: &str) -> bool {
    lower.contains("cef")
        || lower.contains("awesomium")
        || lower.contains("crash")
        || lower.contains("gmad")
        || lower.contains("gmpublish")
        || lower.contains("srcds")
        || lower.contains("utool")
        || lower.contains("injector")
        || lower.contains("steam")
        || lower.contains("vconsole")
}

pub fn is_garrysmod_root(dir: &Path) -> bool {
    let gm = dir.join("garrysmod");
    gm.join("gameinfo.txt").is_file() || gm.join("lua").is_dir()
}

pub fn has_garrysmod_root_for_exe(exe_path: &Path) -> bool {
    let mut current = exe_path.parent();
    for _ in 0..=3 {
        let Some(dir) = current else { break };
        if is_garrysmod_root(dir) {
            return true;
        }
        current = dir.parent();
    }
    false
}

pub fn is_gmod_process_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if !lower.ends_with(".exe") || is_excluded_helper_name(&lower) {
        return false;
    }
    matches!(
        lower.as_str(),
        "gmod.exe" | "gmod_x64.exe" | "gmod64.exe" | "gmod_x86.exe" | "garrysmod.exe"
    ) || lower.starts_with("gmod_")
        || lower.starts_with("gmod64")
}

pub fn find_all_gmod_pids() -> Vec<u32> {
    use std::collections::{BTreeSet, HashMap};

    let all_procs = win32::list_all_processes();
    let names_by_pid: HashMap<u32, String> = all_procs
        .iter()
        .map(|(pid, name)| (*pid, name.trim().to_ascii_lowercase()))
        .collect();

    let mut accepted = BTreeSet::new();

    // Signal 1: top-level Valve001 / "Garry's Mod" windows (matches any renamed .exe).
    for pid in win32::find_source_engine_window_pids() {
        let exe_path = win32::get_process_exe_path(pid);
        let lower = names_by_pid
            .get(&pid)
            .cloned()
            .or_else(|| {
                exe_path.as_deref().and_then(|p| {
                    Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_ascii_lowercase())
                })
            })
            .unwrap_or_default();
        if is_excluded_helper_name(&lower) {
            continue;
        }
        if exe_path
            .as_deref()
            .map_or(false, |p| has_garrysmod_root_for_exe(Path::new(p)))
            || win32::has_module_loaded(pid, "lua_shared.dll")
            || win32::has_module_loaded(pid, "menusystem.dll")
            || is_gmod_process_name(&lower)
        {
            accepted.insert(pid);
        }
    }

    // Signal 2 & 3: scan all running processes by garrysmod root folder or known GMod exe names.
    for (pid, name) in all_procs {
        if accepted.contains(&pid) {
            continue;
        }
        let lower = name.trim().to_ascii_lowercase();
        if is_excluded_helper_name(&lower) {
            continue;
        }
        if is_gmod_process_name(&lower) {
            accepted.insert(pid);
            continue;
        }
        if let Some(exe) = win32::get_process_exe_path(pid) {
            if has_garrysmod_root_for_exe(Path::new(&exe))
                || (lower == "hl2.exe" && crate::game_locator::is_gmod_exe_path(&exe))
            {
                accepted.insert(pid);
            }
        }
    }

    accepted.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_gmod_process_variants_and_rejects_helpers() {
        for ok in [
            "gmod.exe",
            "GMOD.EXE",
            "gmod_x64.exe",
            "gmod64.exe",
            "gmod_x86.exe",
            "garrysmod.exe",
            "gmod_win64.exe",
        ] {
            assert!(is_gmod_process_name(ok), "expected match for {ok}");
        }
        for bad in [
            "gmod_cef.exe",
            "awesomium_process.exe",
            "crashhandler.exe",
            "gmod_crashpad.exe",
            "gmad.exe",
            "gmpublish.exe",
            "srcds.exe",
            "hl2.exe",
            "chrome.exe",
            "utool.exe",
            "steam.exe",
            "vconsole2.exe",
        ] {
            assert!(!is_gmod_process_name(bad), "expected reject for {bad}");
        }
    }

    #[test]
    fn detects_renamed_exe_inside_garrysmod_install() {
        let base = std::env::temp_dir().join(format!("utool-gmroot-{}", uuid::Uuid::new_v4().simple()));
        let gm = base.join("garrysmod");
        std::fs::create_dir_all(gm.join("lua")).unwrap();
        let renamed_root = base.join("custom_runner.exe");
        let renamed_bin = base.join("bin").join("win64").join("anything.exe");
        assert!(has_garrysmod_root_for_exe(&renamed_root));
        assert!(has_garrysmod_root_for_exe(&renamed_bin));
        assert!(!has_garrysmod_root_for_exe(Path::new(r"C:\Windows\System32\notepad.exe")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
