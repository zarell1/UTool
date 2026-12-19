pub const APP_HTML: &str = include_str!("../../GeneralApp.Wpf/Assets/app.html");
pub const CLIENT_BRIDGE_LUA: &str = include_str!("../../GeneralApp.Wpf/Assets/utool_console_bridge.lua");
pub const MENU_BRIDGE_LUA: &str = include_str!("../../GeneralApp.Wpf/Assets/utool_console_bridge_menu.lua");

pub const NATIVE_DLL_X64: &[u8] = include_bytes!("../../GeneralApp.Wpf/Assets/Native/bridge_injector.dll");
pub const NATIVE_DLL_X86: &[u8] = include_bytes!("../../GeneralApp.Wpf/Assets/Native/bridge_injector_x86.dll");
pub const NATIVE_HELPER_X86: &[u8] = include_bytes!("../../GeneralApp.Wpf/Assets/Native/injector_helper_x86.exe");
pub const DEFAULT_TABLE_CONFIG: &str = include_str!("../../config/table-config.json");

#[cfg(has_embedded_updater)]
pub const UPDATER_EXE: Option<&[u8]> = Some(include_bytes!("../../GeneralApp.Wpf/Assets/Updater/updater.exe"));
#[cfg(not(has_embedded_updater))]
pub const UPDATER_EXE: Option<&[u8]> = None;

pub fn validate_required() -> Result<(), String> {
    if APP_HTML.trim().is_empty() {
        return Err("Встроенный ресурс app.html пуст.".to_string());
    }
    if CLIENT_BRIDGE_LUA.trim().is_empty() || MENU_BRIDGE_LUA.trim().is_empty() {
        return Err("Встроенные Lua-скрипты моста отсутствуют.".to_string());
    }
    if NATIVE_DLL_X64.is_empty() || NATIVE_DLL_X86.is_empty() || NATIVE_HELPER_X86.is_empty() {
        return Err("Встроенные нативные модули моста отсутствуют.".to_string());
    }
    Ok(())
}
