use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=../GeneralApp.Wpf/Assets/utool.ico");
    println!("cargo:rerun-if-changed=../GeneralApp.Wpf/Assets/Updater/updater.exe");
    println!("cargo:rerun-if-changed=.env.local");
    println!("cargo:rerun-if-changed=../VERSION");
    println!("cargo:rerun-if-env-changed=UTOOL_VERSION");
    println!("cargo:rustc-check-cfg=cfg(has_embedded_updater)");

    let version_raw = std::env::var("UTOOL_VERSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| fs::read_to_string("../VERSION").ok().map(|s| s.trim().to_string()))
        .expect("Failed to read version from UTOOL_VERSION or ../VERSION");
    let clean_version = version_raw
        .strip_prefix('v')
        .or_else(|| version_raw.strip_prefix('V'))
        .unwrap_or(&version_raw);
    let parts: Vec<u16> = clean_version
        .split('.')
        .map(|p| {
            assert!(
                !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (p == "0" || !p.starts_with('0')),
                "Invalid version component '{p}' in '{version_raw}'"
            );
            p.parse::<u16>()
                .unwrap_or_else(|_| panic!("Version component '{p}' out of u16 range in '{version_raw}'"))
        })
        .collect();
    assert_eq!(
        parts.len(),
        4,
        "Expected 4-component version MAJOR.MINOR.BUILD.PATCH, got '{version_raw}'"
    );
    let version = format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3]);
    println!("cargo:rustc-env=UTOOL_VERSION={version}");

    let required_keys = [
        "UTOOL_GOOGLE_CLIENT_ID",
        "UTOOL_GOOGLE_CLIENT_SECRET",
        "UTOOL_SPREADSHEET_ID",
    ];
    for key in required_keys {
        println!("cargo:rerun-if-env-changed={key}");
    }

    if let Ok(contents) = fs::read_to_string(".env.local") {
        for raw_line in contents.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if required_keys.contains(&key) && !val.is_empty() {
                    let already_set = std::env::var(key)
                        .ok()
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false);
                    if !already_set {
                        println!("cargo:rustc-env={key}={val}");
                    }
                }
            }
        }
    }

    if Path::new("../GeneralApp.Wpf/Assets/Updater/updater.exe").exists() {
        println!("cargo:rustc-cfg=has_embedded_updater");
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("../GeneralApp.Wpf/Assets/utool.ico");
    res.set("ProductName", "UTool");
    res.set("FileDescription", "UTool");
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    let packed: u64 = ((parts[0] as u64) << 48)
        | ((parts[1] as u64) << 32)
        | ((parts[2] as u64) << 16)
        | (parts[3] as u64);
    res.set_version_info(winresource::VersionInfo::FILEVERSION, packed);
    res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, packed);
    res.compile().expect("Failed to compile Windows resources");
}
