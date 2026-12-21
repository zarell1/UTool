use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, FILETIME, FreeLibrary, GetLastError, HANDLE, HLOCAL, HWND,
    INVALID_HANDLE_VALUE, LPARAM, LocalFree, RECT, WAIT_OBJECT_0,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Security::Cryptography::{
    CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LoadLibraryW,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
    PAGE_READWRITE, VirtualAllocEx, VirtualFreeEx,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetCurrentProcess, GetProcessTimes, IsWow64Process, OpenProcess,
    OpenProcessToken, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_OPERATION, PROCESS_VM_READ,
    PROCESS_VM_WRITE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible, PostThreadMessageW, SMTO_ABORTIFHUNG, SPI_GETWORKAREA, SW_SHOWNORMAL,
    SendMessageTimeoutW, SetWindowsHookExW, SystemParametersInfoW, UnhookWindowsHookEx,
    WH_GETMESSAGE, WM_NULL,
};

const CF_UNICODETEXT: u32 = 13;
const DRIVE_FIXED: u32 = 3;
const WAIT_TIMEOUT_U32: u32 = 0x00000102;

pub fn to_wide_null<S: AsRef<OsStr>>(s: S) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide_slice(slice: &[u16]) -> String {
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

pub fn last_os_error_message() -> String {
    let code = unsafe { GetLastError() };
    let msg = std::io::Error::from_raw_os_error(code as i32).to_string();
    format!("({code}): {msg}")
}

pub fn protect_dpapi(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            &entropy_blob,
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(format!("CryptProtectData failed {}", last_os_error_message()));
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let result = slice.to_vec();
    unsafe {
        LocalFree(out_blob.pbData as HLOCAL);
    }
    Ok(result)
}

pub fn unprotect_dpapi(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            &entropy_blob,
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return Err(format!("CryptUnprotectData failed {}", last_os_error_message()));
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    let result = slice.to_vec();
    unsafe {
        LocalFree(out_blob.pbData as HLOCAL);
    }
    Ok(result)
}

pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    let wide = to_wide_null(text);
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        let mut opened = false;
        for attempt in 0..5 {
            if OpenClipboard(ptr::null_mut()) != 0 {
                opened = true;
                break;
            }
            if attempt < 4 {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        if !opened {
            return Err(format!("Не удалось открыть буфер обмена {}", last_os_error_message()));
        }
        let result = (|| {
            if EmptyClipboard() == 0 {
                return Err(format!("Не удалось очистить буфер обмена {}", last_os_error_message()));
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                return Err("GlobalAlloc вернул null.".to_string());
            }
            let locked = GlobalLock(hmem) as *mut u16;
            if locked.is_null() {
                return Err("GlobalLock вернул null.".to_string());
            }
            ptr::copy_nonoverlapping(wide.as_ptr(), locked, wide.len());
            GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem as HANDLE).is_null() {
                return Err(format!("SetClipboardData не удался {}", last_os_error_message()));
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}

pub fn get_work_area() -> Option<(i32, i32)> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rect as *mut RECT as *mut _,
            0,
        )
    };
    if ok != 0 {
        let w = (rect.right - rect.left).max(0);
        let h = (rect.bottom - rect.top).max(0);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    None
}

pub fn apply_native_window_styling(hwnd: isize) {
    let hwnd_ptr = hwnd as HWND;
    if hwnd_ptr.is_null() {
        return;
    }
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd_ptr,
            20,
            &dark as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let border_color: i32 = 0x001F1F1F;
        let _ = DwmSetWindowAttribute(
            hwnd_ptr,
            34,
            &border_color as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        let caption_color: i32 = 0x00030303;
        let _ = DwmSetWindowAttribute(
            hwnd_ptr,
            35,
            &caption_color as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn shell_open(target: &str, args: Option<&str>, dir: Option<&Path>) -> Result<(), String> {
    let op = to_wide_null("open");
    let file_w = to_wide_null(target);
    let args_w = args.map(to_wide_null);
    let dir_w = dir.map(|d| to_wide_null(d.as_os_str()));
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            op.as_ptr(),
            file_w.as_ptr(),
            args_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            dir_w.as_ref().map_or(ptr::null(), |v| v.as_ptr()),
            SW_SHOWNORMAL,
        )
    } as isize;
    if rc <= 32 {
        return Err(format!("Не удалось открыть «{target}» (ShellExecute код {rc})."));
    }
    Ok(())
}

pub fn list_all_processes() -> Vec<(u32, String)> {
    let mut list = Vec::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return list;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let name = from_wide_slice(&entry.szExeFile);
            list.push((entry.th32ProcessID, name));
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    list
}

pub fn list_processes_by_name(exe_name: &str) -> Vec<u32> {
    list_all_processes()
        .into_iter()
        .filter_map(|(pid, name)| {
            let stem = name.strip_suffix(".exe").unwrap_or(&name);
            if name.eq_ignore_ascii_case(exe_name) || stem.eq_ignore_ascii_case(exe_name) {
                Some(pid)
            } else {
                None
            }
        })
        .collect()
}

pub fn get_process_exe_path(pid: u32) -> Option<String> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(h) };
    if ok == 0 || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

pub fn get_process_start_filetime(pid: u32) -> Option<u64> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let mut creation = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut exit = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = unsafe { GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        return None;
    }
    Some(((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64))
}

pub fn try_is_32bit_process(pid: u32) -> Result<bool, String> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return Err(format!("Не удалось проверить разрядность GMod {}", last_os_error_message()));
    }
    let mut wow64: i32 = 0;
    let ok = unsafe { IsWow64Process(h, &mut wow64) };
    let err = if ok == 0 { Some(last_os_error_message()) } else { None };
    unsafe { CloseHandle(h) };
    if let Some(msg) = err {
        return Err(format!("IsWow64Process не удался {msg}"));
    }
    Ok(wow64 != 0)
}

pub fn is_elevation_mismatch(pid: u32) -> Option<String> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        let code = unsafe { GetLastError() };
        if code == ERROR_ACCESS_DENIED {
            return Some("Отказано в доступе к процессу GMod (UIPI). Запустите UTool от имени администратора или перезапустите игру без повышенных прав.".to_string());
        }
        return None;
    }
    let target_elev = try_is_process_elevated(h);
    unsafe { CloseHandle(h) };
    let self_elev = try_is_process_elevated(unsafe { GetCurrentProcess() });
    if matches!((target_elev, self_elev), (Some(true), Some(false))) {
        return Some("Garry's Mod запущен от имени администратора. Запустите UTool от администратора или перезапустите игру в обычном режиме.".to_string());
    }
    None
}

fn try_is_process_elevated(process_handle: HANDLE) -> Option<bool> {
    let mut token: HANDLE = ptr::null_mut();
    if unsafe { OpenProcessToken(process_handle, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut out_len: u32 = 0;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            &mut info as *mut TOKEN_ELEVATION as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut out_len,
        )
    };
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return None;
    }
    Some(info.TokenIsElevated != 0)
}

pub fn has_module_loaded(pid: u32, module_name: &str) -> bool {
    has_module_matching(pid, |name| name.eq_ignore_ascii_case(module_name))
}

pub fn has_module_prefix_loaded(pid: u32, prefix: &str) -> bool {
    let prefix_lower = prefix.to_ascii_lowercase();
    has_module_matching(pid, |name| name.to_ascii_lowercase().starts_with(&prefix_lower))
}

fn has_module_matching<F>(pid: u32, mut predicate: F) -> bool
where
    F: FnMut(&str) -> bool,
{
    const ERROR_BAD_LENGTH: u32 = 24;
    let mut snapshot = INVALID_HANDLE_VALUE;
    for attempt in 0..3 {
        snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        if snapshot != INVALID_HANDLE_VALUE {
            break;
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_BAD_LENGTH || attempt == 2 {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if snapshot == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut entry: MODULEENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
    let mut found = false;
    if unsafe { Module32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            let name = from_wide_slice(&entry.szModule);
            if predicate(&name) {
                found = true;
                break;
            }
            if unsafe { Module32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(snapshot) };
    found
}

fn get_window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn get_window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

struct SourceWindowSearch {
    pids: Vec<u32>,
}

unsafe extern "system" fn enum_source_windows_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let state = &mut *(lparam as *mut SourceWindowSearch);
    let cls = get_window_class_name(hwnd);
    let is_valve = cls.eq_ignore_ascii_case("Valve001");
    let is_gmod_title = if is_valve {
        false
    } else {
        get_window_title(hwnd).to_ascii_lowercase().contains("garry's mod")
    };
    if is_valve || is_gmod_title {
        let mut win_pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut win_pid) };
        if win_pid != 0 && !state.pids.contains(&win_pid) {
            state.pids.push(win_pid);
        }
    }
    1
}

pub fn find_source_engine_window_pids() -> Vec<u32> {
    let mut state = SourceWindowSearch { pids: Vec::new() };
    unsafe {
        EnumWindows(
            Some(enum_source_windows_cb),
            &mut state as *mut SourceWindowSearch as LPARAM,
        );
    }
    state.pids
}

struct FindWindowState {
    pid: u32,
    valve_hwnd: HWND,
    valve_tid: u32,
    visible_hwnd: HWND,
    visible_tid: u32,
    fallback_hwnd: HWND,
    fallback_tid: u32,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let state = &mut *(lparam as *mut FindWindowState);
    let mut win_pid: u32 = 0;
    let tid = GetWindowThreadProcessId(hwnd, &mut win_pid);
    if win_pid != state.pid || tid == 0 {
        return 1;
    }
    if IsWindowVisible(hwnd) != 0 {
        if get_window_class_name(hwnd).eq_ignore_ascii_case("Valve001") {
            state.valve_hwnd = hwnd;
            state.valve_tid = tid;
            return 0;
        }
        if state.visible_hwnd.is_null() && GetWindow(hwnd, GW_OWNER).is_null() {
            state.visible_hwnd = hwnd;
            state.visible_tid = tid;
        }
    }
    if state.fallback_hwnd.is_null() {
        state.fallback_hwnd = hwnd;
        state.fallback_tid = tid;
    }
    1
}

pub fn find_main_window(pid: u32) -> Option<(isize, u32)> {
    let mut state = FindWindowState {
        pid,
        valve_hwnd: ptr::null_mut(),
        valve_tid: 0,
        visible_hwnd: ptr::null_mut(),
        visible_tid: 0,
        fallback_hwnd: ptr::null_mut(),
        fallback_tid: 0,
    };
    unsafe {
        EnumWindows(Some(enum_windows_cb), &mut state as *mut FindWindowState as LPARAM);
    }
    if !state.valve_hwnd.is_null() && state.valve_tid != 0 {
        return Some((state.valve_hwnd as isize, state.valve_tid));
    }
    if !state.visible_hwnd.is_null() && state.visible_tid != 0 {
        return Some((state.visible_hwnd as isize, state.visible_tid));
    }
    if !state.fallback_hwnd.is_null() && state.fallback_tid != 0 {
        return Some((state.fallback_hwnd as isize, state.fallback_tid));
    }
    None
}

pub fn terminate_process(pid: u32) {
    let h = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if !h.is_null() {
        unsafe {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

pub fn inject_via_hook(
    hwnd: isize,
    thread_id: u32,
    dll_path: &Path,
    session_file: &Path,
) -> Result<(), (bool, String)> {
    let dll_w = to_wide_null(dll_path.as_os_str());
    let local_mod = unsafe { LoadLibraryW(dll_w.as_ptr()) };
    if local_mod.is_null() {
        return Err((false, format!("LoadLibraryW локальной DLL не удалась {}", last_os_error_message())));
    }
    let proc_name = b"UToolHookBootstrap\0";
    let proc = unsafe { GetProcAddress(local_mod, proc_name.as_ptr()) };
    let Some(proc_fn) = proc else {
        let msg = format!("В bridge_injector.dll не найден экспорт UToolHookBootstrap {}", last_os_error_message());
        unsafe { FreeLibrary(local_mod) };
        return Err((false, msg));
    };

    let hook_proc = unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(i32, usize, isize) -> isize>(proc_fn)
    };
    let hook = unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(hook_proc), local_mod, thread_id) };
    if hook.is_null() {
        let err = unsafe { GetLastError() };
        let msg = if err == ERROR_ACCESS_DENIED {
            "Отказано в доступе к процессу GMod (UIPI). Запустите UTool и игру с одинаковыми правами.".to_string()
        } else {
            format!("SetWindowsHookExW не удался {}", last_os_error_message())
        };
        unsafe { FreeLibrary(local_mod) };
        return Err((err == ERROR_ACCESS_DENIED, msg));
    }

    unsafe {
        PostThreadMessageW(thread_id, WM_NULL, 0, 0);
        SendMessageTimeoutW(
            hwnd as HWND,
            WM_NULL,
            0,
            0,
            SMTO_ABORTIFHUNG,
            500,
            ptr::null_mut(),
        );
    }

    let ok = wait_for_file(session_file, Duration::from_secs(10));
    unsafe {
        UnhookWindowsHookEx(hook);
        FreeLibrary(local_mod);
    }
    if ok {
        Ok(())
    } else {
        Err((false, "Хук установлен, но файл сеанса моста не появился за 10 секунд.".to_string()))
    }
}

pub fn inject_via_load_library(
    pid: u32,
    dll_path: &Path,
    expected_module_name: &str,
    session_file: &Path,
) -> Result<(), (bool, String)> {
    let h_process = unsafe {
        OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE
                | PROCESS_VM_READ,
            0,
            pid,
        )
    };
    if h_process.is_null() {
        let err = unsafe { GetLastError() };
        let denied = err == ERROR_ACCESS_DENIED;
        let msg = if denied {
            "Отказано в доступе к процессу GMod (UIPI). Запустите UTool и игру с одинаковыми правами.".to_string()
        } else {
            format!("OpenProcess не удался {}", last_os_error_message())
        };
        return Err((denied, msg));
    }

    let dll_w = to_wide_null(dll_path.as_os_str());
    let byte_len = dll_w.len() * std::mem::size_of::<u16>();
    let remote_mem = unsafe {
        VirtualAllocEx(h_process, ptr::null(), byte_len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
    };
    if remote_mem.is_null() {
        let msg = format!("VirtualAllocEx не удался {}", last_os_error_message());
        unsafe { CloseHandle(h_process) };
        return Err((false, msg));
    }

    let mut written: usize = 0;
    let wrote = unsafe {
        WriteProcessMemory(
            h_process,
            remote_mem,
            dll_w.as_ptr() as *const _,
            byte_len,
            &mut written,
        )
    };
    if wrote == 0 || written != byte_len {
        let msg = format!("WriteProcessMemory не удался {}", last_os_error_message());
        unsafe {
            VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(h_process);
        }
        return Err((false, msg));
    }

    let k32_w = to_wide_null("kernel32.dll");
    let kernel = unsafe { GetModuleHandleW(k32_w.as_ptr()) };
    let load_lib = if !kernel.is_null() {
        unsafe { GetProcAddress(kernel, b"LoadLibraryW\0".as_ptr()) }
    } else {
        None
    };
    let Some(load_lib_fn) = load_lib else {
        unsafe {
            VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(h_process);
        }
        return Err((false, "Не найден LoadLibraryW в kernel32.dll.".to_string()));
    };

    let start_routine = unsafe {
        std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>(load_lib_fn)
    };
    let h_thread = unsafe {
        CreateRemoteThread(h_process, ptr::null(), 0, Some(start_routine), remote_mem, 0, ptr::null_mut())
    };
    if h_thread.is_null() {
        let err = unsafe { GetLastError() };
        let denied = err == ERROR_ACCESS_DENIED;
        let msg = format!("CreateRemoteThread не удался {}", last_os_error_message());
        unsafe {
            VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE);
            CloseHandle(h_process);
        }
        return Err((denied, msg));
    }

    let wait_res = unsafe { WaitForSingleObject(h_thread, 10_000) };
    unsafe { CloseHandle(h_thread) };
    let safe_to_free = wait_res == WAIT_OBJECT_0;
    if safe_to_free {
        unsafe { VirtualFreeEx(h_process, remote_mem, 0, MEM_RELEASE) };
    }
    unsafe { CloseHandle(h_process) };

    if !safe_to_free {
        let msg = if wait_res == WAIT_TIMEOUT_U32 {
            "Удаленный поток LoadLibraryW не ответил за 10 секунд.".to_string()
        } else {
            format!("WaitForSingleObject завершился с кодом 0x{wait_res:X}.")
        };
        return Err((false, msg));
    }

    if wait_for_file(session_file, Duration::from_secs(5)) && has_module_loaded(pid, expected_module_name) {
        return Ok(());
    }

    let msg = if has_module_loaded(pid, expected_module_name) {
        "DLL загружена, но сеанс моста не появился."
    } else {
        "GMod отклонил загрузку DLL моста."
    };
    Err((false, msg.to_string()))
}

fn wait_for_file(path: &Path, timeout: Duration) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    path.exists()
}

pub fn read_reg_string(current_user: bool, subkey: &str, value_name: &str) -> Option<String> {
    let root: HKEY = if current_user { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    let subkey_w = to_wide_null(subkey);
    let mut hkey: HKEY = ptr::null_mut();
    let open_res = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if open_res != 0 || hkey.is_null() {
        return None;
    }
    let val_w = to_wide_null(value_name);
    let mut ty: u32 = 0;
    let mut size: u32 = 0;
    let q1 = unsafe { RegQueryValueExW(hkey, val_w.as_ptr(), ptr::null(), &mut ty, ptr::null_mut(), &mut size) };
    if q1 != 0 || size == 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        unsafe { RegCloseKey(hkey) };
        return None;
    }
    let mut buf = vec![0u16; (size as usize / 2) + 2];
    let q2 = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            ptr::null(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut size,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if q2 != 0 {
        return None;
    }
    Some(from_wide_slice(&buf))
}

pub fn get_fixed_drives() -> Vec<String> {
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for i in 0..26 {
        if (mask & (1 << i)) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let w = to_wide_null(&root);
        if unsafe { GetDriveTypeW(w.as_ptr()) } == DRIVE_FIXED {
            drives.push(root);
        }
    }
    drives
}
