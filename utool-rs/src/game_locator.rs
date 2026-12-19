use crate::win32;
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const GMOD_APP_ID: &str = "4000";

pub fn is_gmod_exe_path(exe_path: &str) -> bool {
    Path::new(exe_path)
        .parent()
        .and_then(find_parent_install)
        .is_some()
}

pub fn find_gmod_install(running_pids: &[u32]) -> Option<String> {
    for &pid in running_pids {
        if let Some(exe) = win32::get_process_exe_path(pid) {
            if let Some(dir) = Path::new(&exe).parent() {
                if let Some(valid) = find_parent_install(dir) {
                    return Some(valid);
                }
            }
        }
    }

    for library in get_steam_libraries() {
        if let Some(from_manifest) = find_from_manifest(&library) {
            return Some(from_manifest);
        }
        let conventional = Path::new(&library).join("steamapps").join("common").join("GarrysMod");
        if let Some(valid) = validate_gmod_path(&conventional) {
            return Some(valid);
        }
    }
    None
}

pub fn find_steam_executable() -> Option<String> {
    for pid in win32::list_processes_by_name("steam") {
        if let Some(path) = win32::get_process_exe_path(pid) {
            if Path::new(&path).is_file() {
                return Some(path);
            }
        }
    }

    for root in get_steam_roots() {
        let candidate = Path::new(&root).join("steam.exe");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

pub fn get_steam_libraries() -> Vec<String> {
    let mut libraries: Vec<String> = get_steam_roots();
    let mut seen: HashSet<String> = libraries.iter().map(|s| s.to_lowercase()).collect();
    let path_re = Regex::new(r#"(?i)"path"\s+"([^"]+)""#).unwrap();

    for root in libraries.clone() {
        let vdf = Path::new(&root).join("steamapps").join("libraryfolders.vdf");
        if !vdf.is_file() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&vdf) else { continue };
        for cap in path_re.captures_iter(&text) {
            let raw = cap[1].replace("\\\\", "\\");
            add_existing_directory(&mut libraries, &mut seen, &raw);
        }
    }
    libraries
}

fn get_steam_roots() -> Vec<String> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();

    for pid in win32::list_processes_by_name("steam") {
        if let Some(exe) = win32::get_process_exe_path(pid) {
            if let Some(dir) = Path::new(&exe).parent() {
                add_existing_directory(&mut roots, &mut seen, &dir.to_string_lossy());
            }
        }
    }

    for current_user in [true, false] {
        for subkey in [r"SOFTWARE\Valve\Steam", r"SOFTWARE\WOW6432Node\Valve\Steam"] {
            for val in ["SteamPath", "InstallPath"] {
                if let Some(p) = win32::read_reg_string(current_user, subkey, val) {
                    add_existing_directory(&mut roots, &mut seen, &p);
                }
            }
        }
    }

    if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
        let p = PathBuf::from(pf86).join("Steam");
        add_existing_directory(&mut roots, &mut seen, &p.to_string_lossy());
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let p = PathBuf::from(pf).join("Steam");
        add_existing_directory(&mut roots, &mut seen, &p.to_string_lossy());
    }

    for drive in win32::get_fixed_drives() {
        for rel in [
            "Steam",
            "SteamLibrary",
            r"Games\Steam",
            r"Games\SteamLibrary",
            r"Program Files (x86)\Steam",
            r"Program Files\Steam",
        ] {
            let p = Path::new(&drive).join(rel);
            add_existing_directory(&mut roots, &mut seen, &p.to_string_lossy());
        }
    }
    roots
}

fn find_from_manifest(library: &str) -> Option<String> {
    let manifest = Path::new(library)
        .join("steamapps")
        .join(format!("appmanifest_{GMOD_APP_ID}.acf"));
    if !manifest.is_file() {
        return None;
    }
    let text = fs::read_to_string(&manifest).ok()?;
    let re = Regex::new(r#"(?i)"installdir"\s+"([^"]+)""#).unwrap();
    let install_dir = re
        .captures(&text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .unwrap_or("GarrysMod");
    let full = Path::new(library).join("steamapps").join("common").join(install_dir);
    validate_gmod_path(&full)
}

fn find_parent_install(start: &Path) -> Option<String> {
    let mut current = Some(start);
    while let Some(dir) = current {
        if let Some(valid) = validate_gmod_path(dir) {
            return Some(valid);
        }
        current = dir.parent();
    }
    None
}

fn validate_gmod_path(path: &Path) -> Option<String> {
    let gm = path.join("garrysmod");
    if !gm.is_dir() {
        return None;
    }
    let has_marker = gm.join("gameinfo.txt").is_file() || gm.join("lua").is_dir();
    let has_exe = [
        "gmod.exe",
        "hl2.exe",
        "gmod_x64.exe",
        "gmod64.exe",
        "gmod_x86.exe",
        "garrysmod.exe",
    ]
    .iter()
    .any(|name| path.join(name).is_file())
        || path.join("bin").join("win64").join("gmod.exe").is_file()
        || path.join("bin").join("win64").join("gmod_x64.exe").is_file();
    if has_exe || has_marker {
        fs::canonicalize(path)
            .ok()
            .map(|p| p.to_string_lossy().trim_start_matches(r"\\?\").to_string())
            .or_else(|| Some(path.to_string_lossy().into_owned()))
    } else {
        None
    }
}

fn add_existing_directory(list: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let clean = raw.trim().replace('/', "\\");
    if clean.is_empty() {
        return;
    }
    let p = Path::new(&clean);
    if !p.is_dir() {
        return;
    }
    let key = clean.to_lowercase();
    if seen.insert(key) {
        list.push(clean);
    }
}
