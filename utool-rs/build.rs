use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=../GeneralApp.Wpf/Assets/utool.ico");
    println!("cargo:rerun-if-changed=../GeneralApp.Wpf/Assets/Updater/updater.exe");
    println!("cargo:rerun-if-changed=.env.local");
    println!("cargo:rerun-if-env-changed=UTOOL_HOTFIX_REV");
    println!("cargo:rerun-if-env-changed=UTOOL_DISPLAY_VERSION");
    println!("cargo:rustc-check-cfg=cfg(has_embedded_updater)");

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
    res.compile().expect("Failed to compile Windows resources");
}
