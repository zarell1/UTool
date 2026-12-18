use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=../GeneralApp.Wpf/Assets/utool.ico");
    println!("cargo:rerun-if-changed=../GeneralApp.Wpf/Assets/Updater/updater.exe");
    println!("cargo:rustc-check-cfg=cfg(has_embedded_updater)");

    if Path::new("../GeneralApp.Wpf/Assets/Updater/updater.exe").exists() {
        println!("cargo:rustc-cfg=has_embedded_updater");
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("../GeneralApp.Wpf/Assets/utool.ico");
    res.set("ProductName", "UTool");
    res.set("FileDescription", "UTool");
    res.compile().expect("Failed to compile Windows resources");
}
