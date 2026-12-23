use crate::assets;
use crate::game_locator;
use crate::injector::InjectorService;
use crate::paths::{self, AppPaths};
use crate::win32;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const BRIDGE_PROTOCOL: i32 = 1;
const CLIENT_BRIDGE_FILE: &str = "utool_console_bridge.lua";
const MENU_BRIDGE_FILE: &str = "utool_console_bridge_menu.lua";

const MAX_FEED_ENTRIES: usize = 500;

#[derive(Clone, Debug, Serialize)]
struct FeedEntry {
    id: i64,
    role: String,
    text: String,
    kind: String,
}

#[derive(Clone, Debug, Default)]
struct BridgeState {
    message: String,
    data_dir: String,
    bridge_present: bool,
    client_ready: bool,
    menu_ready: bool,
    outdated: bool,
    game_running: bool,
    restart_required: bool,
    console_log_file: Option<String>,
    injection_status: String,
    injection_pid: u32,
    injection_ok: bool,
    injection_error: Option<String>,
}

struct BridgeInner {
    paths: AppPaths,
    injector: Arc<InjectorService>,
    state: BridgeState,
    last_command_id: i64,
    feed: Vec<FeedEntry>,
    next_feed_id: i64,
    console_log_file: Option<String>,
    console_cursor: u64,
    chat_cursor: u64,
    native_chat_cursor: u64,
    native_console_cursor: u64,
    automation_native_cursor: u64,
    automation_native_chat_cursor: u64,
    last_named_chat_body: Option<String>,
    last_named_chat_at: Option<Instant>,
    last_native_chat_line: Option<String>,
    last_native_chat_at: Option<Instant>,
    recent_chat_norm_lines: Vec<(String, Instant)>,
    recent_console_norm_lines: Vec<(String, Instant)>,
    server_names_by_steam_id: HashMap<String, String>,
    steam_ids_by_steam_name: HashMap<String, String>,
    restart_required_after_install: bool,
    last_injected_pid: u32,
    last_injection_error: Option<String>,
    last_injection_ok: bool,
    native_active: bool,
    queue_dir: Option<String>,
    session_started_filetime: u64,
    pending: HashMap<String, Instant>,
    permanent_failed_pids: HashSet<u32>,
    last_auto_inject_pid: u32,
    last_auto_inject_attempt: Option<Instant>,
    last_auto_inject_error: Option<String>,
    auto_inject_in_flight: bool,
    re_bracket_name: Regex,
    re_info_name: Regex,
    re_status_line: Regex,
}

#[derive(Clone)]
pub struct BridgeService {
    paths: AppPaths,
    injector: Arc<InjectorService>,
    inner: Arc<Mutex<BridgeInner>>,
}

impl BridgeService {
    pub fn new(paths: AppPaths, injector: Arc<InjectorService>) -> Self {
        paths.initialize();
        cleanup_stale_sessions(&paths);

        let mut inner = BridgeInner {
            paths: paths.clone(),
            injector: injector.clone(),
            state: BridgeState::default(),
            last_command_id: 0,
            feed: Vec::new(),
            next_feed_id: 0,
            console_log_file: None,
            console_cursor: 0,
            chat_cursor: 0,
            native_chat_cursor: 0,
            native_console_cursor: 0,
            automation_native_cursor: 0,
            automation_native_chat_cursor: 0,
            last_named_chat_body: None,
            last_named_chat_at: None,
            last_native_chat_line: None,
            last_native_chat_at: None,
            recent_chat_norm_lines: Vec::new(),
            recent_console_norm_lines: Vec::new(),
            server_names_by_steam_id: HashMap::new(),
            steam_ids_by_steam_name: HashMap::new(),
            restart_required_after_install: false,
            last_injected_pid: 0,
            last_injection_error: None,
            last_injection_ok: false,
            native_active: false,
            queue_dir: None,
            session_started_filetime: 0,
            pending: HashMap::new(),
            permanent_failed_pids: HashSet::new(),
            last_auto_inject_pid: 0,
            last_auto_inject_attempt: None,
            last_auto_inject_error: None,
            auto_inject_in_flight: false,
            re_bracket_name: Regex::new(r"(?i)(?:^|\]\s+)[| ]*(?P<name>[^()\r\n]{1,96}?)\s*\((?P<steam>STEAM_[0-5]:[01]:\d+)\)").unwrap(),
            re_info_name: Regex::new(r"(?i)(?:Информация\s+(?:о|об)|Information\s+(?:on|about))\s+(?P<name>[^()\r\n]{1,96}?)\s*\((?P<steam>STEAM_[0-5]:[01]:\d+)\)").unwrap(),
            re_status_line: Regex::new(r#"(?i)#\s+\d+\s+"(?P<steamName>[^"]+)"\s+(?P<steam>STEAM_[0-5]:[01]:\d+)\b"#).unwrap(),
        };

        let inspected = inner.inspect_bridge();
        inner.console_log_file = inspected.console_log_file.clone();
        inner.console_cursor = file_len_opt(inspected.console_log_file.as_deref());
        inner.state = inspected;
        inner.chat_cursor = file_len_opt(inner.chat_output_path().as_deref());
        inner.native_chat_cursor = file_len_opt(inner.native_chat_output_path().as_deref());
        inner.native_console_cursor = file_len_opt(inner.native_console_output_path().as_deref());
        let tail = read_file_tail(inner.native_console_output_path().as_deref(), 2 * 1024 * 1024);
        inner.learn_server_names(&tail);
        inner.automation_native_cursor = inner.native_console_cursor;
        inner.automation_native_chat_cursor = inner.native_chat_cursor;
        inner.log_line(&format!("Bridge inspect status: {}", inner.state.message));

        let game_running = inner.state.game_running;
        let svc = Self {
            paths,
            injector: inner.injector.clone(),
            inner: Arc::new(Mutex::new(inner)),
        };
        if game_running {
            svc.try_schedule_auto_inject();
        }
        svc
    }

    pub fn get_bridge_state(&self) -> Value {
        let native_active_snapshot = {
            let inner = self.inner.lock().unwrap();
            inner.native_active
        };
        // Enumerate processes, Steam VDF, and log metadata outside the mutex.
        let (running, inspected) = inspect_bridge_unlocked(
            &self.paths,
            &self.injector,
            native_active_snapshot,
        );

        let mut need_auto_inject = false;
        let state_json = {
            let mut inner = self.inner.lock().unwrap();
            if !inspected.game_running || inspected.client_ready || inspected.menu_ready {
                inner.restart_required_after_install = false;
            }
            inner.refresh_session_with_pids(&inspected, &running);
            if inspected.game_running && !inner.native_active {
                need_auto_inject = true;
            }
            let lua_ready = inspected.client_ready && inner.client_status_is_current();
            let ready = inner.native_active || lua_ready;
            let injection_status = describe_injection(
                inspected.game_running,
                inner.native_active,
                ready,
                inner.last_injection_error.as_deref(),
                inner.last_injection_ok,
            );
            inner.state = BridgeState {
                restart_required: inner.restart_required_after_install,
                injection_status,
                client_ready: ready,
                injection_pid: inner.last_injected_pid,
                injection_error: inner.last_injection_error.clone(),
                injection_ok: inner.native_active,
                ..inspected
            };
            inner.sync_console_target();
            inner.sync_native_chat_output();
            inner.sync_native_console_output();
            inner.sync_console_log();
            inner.sync_executor_results();
            inner.serialize_state()
        };

        if need_auto_inject {
            self.try_schedule_auto_inject();
        }
        state_json
    }

    pub fn poll_feed_delta(&self, since_id: i64) -> Option<Value> {
        let mut inner = self.inner.lock().unwrap();
        inner.sync_native_chat_output();
        inner.sync_native_console_output();
        inner.sync_console_log();
        inner.sync_chat_output();
        inner.sync_executor_results();
        if since_id > 0 && inner.next_feed_id == 0 && inner.feed.is_empty() {
            return Some(json!({
                "incremental": false,
                "items": [],
                "lastId": 0,
                "cleared": true
            }));
        }
        if inner.next_feed_id > since_id {
            if since_id > 0 {
                let delta: Vec<&FeedEntry> = inner.feed.iter().filter(|e| e.id > since_id).collect();
                Some(json!({
                    "incremental": true,
                    "items": delta,
                    "lastId": inner.next_feed_id,
                    "cleared": false
                }))
            } else {
                Some(json!({
                    "incremental": false,
                    "items": inner.feed,
                    "lastId": inner.next_feed_id,
                    "cleared": inner.feed.is_empty()
                }))
            }
        } else {
            None
        }
    }

    pub fn search_feed(
        &self,
        query: &str,
        mode: &str,
        case_sensitive: bool,
        whole_word: bool,
        use_regex: bool,
        limit: usize,
    ) -> Value {
        let inner = self.inner.lock().unwrap();
        search_feed_entries(&inner.feed, query, mode, case_sensitive, whole_word, use_regex, limit)
    }

    pub fn parse_automation_results(
        &self,
        people_json: &str,
        collect_hours: bool,
        collect_points: bool,
    ) -> Value {
        let out = self.get_automation_output();
        let text = out.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let ready = out.get("ready").and_then(|v| v.as_bool()).unwrap_or(false);
        let people: Vec<Value> = serde_json::from_str(people_json).unwrap_or_default();
        let results = parse_game_info_text(text, &people, collect_hours, collect_points);
        json!({
            "ok": true,
            "ready": ready,
            "results": results
        })
    }

    pub fn get_feed(&self, since_id: i64) -> Value {
        let mut inner = self.inner.lock().unwrap();
        inner.sync_native_chat_output();
        inner.sync_native_console_output();
        inner.sync_console_log();
        inner.sync_chat_output();
        inner.sync_executor_results();
        if since_id > 0 && inner.next_feed_id >= since_id {
            let delta: Vec<&FeedEntry> = inner.feed.iter().filter(|e| e.id > since_id).collect();
            json!({
                "incremental": true,
                "items": delta,
                "lastId": inner.next_feed_id,
                "cleared": false
            })
        } else {
            json!({
                "incremental": false,
                "items": inner.feed,
                "lastId": inner.next_feed_id,
                "cleared": inner.feed.is_empty()
            })
        }
    }

    pub fn clear_feed(&self) -> Value {
        let mut inner = self.inner.lock().unwrap();
        inner.feed.clear();
        inner.next_feed_id = 0;
        inner.sync_console_target();
        inner.console_cursor = file_len_opt(inner.state.console_log_file.as_deref());
        inner.chat_cursor = file_len_opt(inner.chat_output_path().as_deref());
        inner.native_console_cursor = file_len_opt(inner.native_console_output_path().as_deref());
        inner.last_named_chat_body = None;
        inner.last_named_chat_at = None;
        json!({ "ok": true })
    }

    pub fn get_automation_output(&self) -> Value {
        let inner = self.inner.lock().unwrap();
        let auto_path = inner.automation_output_path();
        let mut content = auto_path
            .as_deref()
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default();

        let native_path = inner.native_console_output_path();
        let native_content = read_text_from_offset(native_path.as_deref(), inner.automation_native_cursor);
        if !native_content.trim().is_empty() {
            if content.trim().is_empty() {
                content = native_content;
            } else {
                content = format!("{}\n{}", content.trim_end(), native_content);
            }
        }

        let native_chat = read_native_chat_from_offset(
            inner.native_chat_output_path().as_deref(),
            inner.automation_native_chat_cursor,
        );
        if !native_chat.trim().is_empty() {
            if content.trim().is_empty() {
                content = native_chat;
            } else {
                content = format!("{}\n{}", content.trim_end(), native_chat);
            }
        }

        let ready_file = Path::new(&inner.state.data_dir)
            .join("automation_capture_ready.txt")
            .is_file();
        let native_ready = inner.native_active
            && native_path.as_deref().map(|p| Path::new(p).is_file()).unwrap_or(false);

        json!({
            "text": content,
            "ready": native_ready || ready_file
        })
    }

    pub fn clear_automation_output(&self) -> Value {
        let mut inner = self.inner.lock().unwrap();
        if let Some(p) = inner.automation_output_path() {
            let _ = fs::write(p, "");
        }
        inner.automation_native_cursor = file_len_opt(inner.native_console_output_path().as_deref());
        inner.automation_native_chat_cursor = file_len_opt(inner.native_chat_output_path().as_deref());
        json!({ "ok": true })
    }

    pub fn install_bridge(&self) -> Value {
        let (injector, running, gmod_path, paths) = {
            let inner = self.inner.lock().unwrap();
            let running = inner.injector.find_gmod_processes();
            let gmod_path = game_locator::find_gmod_install(&running);
            (inner.injector.clone(), running, gmod_path, inner.paths.clone())
        };
        let state = ensure_bridge_blocking(&self.inner, &injector, &paths, &running, gmod_path);
        let mut inner = self.inner.lock().unwrap();
        inner.restart_required_after_install = state.restart_required;
        inner.state = state.clone();
        inner.sync_console_target();
        inner.console_cursor = file_len_opt(state.console_log_file.as_deref());
        inner.log_line(&format!("Bridge install triggered: {}", state.message));
        inner.serialize_state()
    }

    pub fn inject_bridge(&self) -> Value {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.permanent_failed_pids.clear();
            inner.last_auto_inject_attempt = None;
            inner.last_auto_inject_error = None;
        }
        let (injector, running, gmod_path, paths) = {
            let inner = self.inner.lock().unwrap();
            let running = inner.injector.find_gmod_processes();
            let gmod_path = game_locator::find_gmod_install(&running);
            (inner.injector.clone(), running, gmod_path, inner.paths.clone())
        };
        let installed = ensure_bridge_blocking(&self.inner, &injector, &paths, &running, gmod_path);
        let mut inner = self.inner.lock().unwrap();
        inner.restart_required_after_install = installed.restart_required;
        inner.refresh_session(&installed);
        if inner.native_active {
            json!({ "ok": true, "pid": inner.last_injected_pid })
        } else {
            json!({
                "ok": false,
                "pid": inner.last_injected_pid,
                "error": inner.last_injection_error.clone().unwrap_or(installed.message)
            })
        }
    }

    pub fn restart_game(&self) -> Value {
        let mut inner = self.inner.lock().unwrap();
        inner.restart_required_after_install = false;
        let running = inner.injector.find_gmod_processes();
        let gmod_path = game_locator::find_gmod_install(&running);
        write_runtime_assets(&inner.paths);

        let Some(gmod_dir) = gmod_path else {
            inner.state = BridgeState {
                message: "Garry's Mod не найден.".to_string(),
                ..Default::default()
            };
            return inner.serialize_state();
        };

        let Some(steam_exe) = game_locator::find_steam_executable() else {
            inner.state = BridgeState {
                message: "Не найден Steam.".to_string(),
                ..Default::default()
            };
            return inner.serialize_state();
        };

        for pid in running {
            win32::terminate_process(pid);
        }

        let steam_dir = Path::new(&steam_exe).parent();
        let new_running = inner.injector.find_gmod_processes();
        inner.state = match win32::shell_open(&steam_exe, Some("-applaunch 4000"), steam_dir) {
            Ok(()) => inner.build_native_state(&new_running, Some(&gmod_dir), "Перезапуск GMod...", false),
            Err(err) => inner.build_native_state(&new_running, Some(&gmod_dir), &format!("Не удалось запустить GMod: {err}"), false),
        };
        inner.sync_console_target();
        inner.console_cursor = file_len_opt(inner.state.console_log_file.as_deref());
        inner.log_line(&format!("Garry's Mod restart triggered: {}", inner.state.message));
        inner.serialize_state()
    }

    pub fn send_command(&self, command: &str) -> Value {
        let mut inner = self.inner.lock().unwrap();
        inner.sync_console_log();
        inner.sync_executor_results();

        if inner.state.outdated {
            return json!({ "ok": false, "message": "Сначала обновите мост." });
        }
        if !inner.state.bridge_present {
            return json!({ "ok": false, "message": "Сначала установите мост." });
        }
        let clean = command.replace("\r\n", "\n").replace('\r', "\n");
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            return json!({ "ok": false, "message": "Команда пустая." });
        }

        let state_copy = inner.state.clone();
        inner.refresh_session(&state_copy);
        if !inner.native_active || inner.queue_dir.is_none() {
            return json!({ "ok": false, "message": "Мост еще не активен." });
        }
        if trimmed.contains('\0') || trimmed.len() > 65536 {
            return json!({ "ok": false, "message": "Недопустимый символ или слишком длинная команда." });
        }

        let cmd_id = inner.next_command_id();
        inner.append_feed("user", trimmed, "command");
        inner.console_cursor = file_len_opt(inner.state.console_log_file.as_deref());

        let queue_dir = inner.queue_dir.as_ref().unwrap().clone();
        let uid_part = Uuid::new_v4().simple().to_string();
        let id = format!("{cmd_id:016x}{uid_part}")[..32].to_string();
        let dest = Path::new(&queue_dir).join(format!("{id}.cmd"));
        if let Err(err) = paths::write_atomic_bytes(&dest, trimmed.as_bytes()) {
            return json!({ "ok": false, "message": err });
        }
        inner.pending.insert(id, Instant::now() + Duration::from_secs(15));
        json!({ "ok": true, "message": "Команда отправлена." })
    }

    pub fn try_schedule_auto_inject(&self) {
        let ready_pid = {
            let mut inner = self.inner.lock().unwrap();
            let Some(pid) = inner.injector.find_ready_gmod_process() else { return };
            if inner.auto_inject_in_flight || inner.permanent_failed_pids.contains(&pid) {
                return;
            }
            if inner.last_auto_inject_pid == pid {
                if let Some(last) = inner.last_auto_inject_attempt {
                    if last.elapsed() < Duration::from_secs(3) {
                        return;
                    }
                }
            }
            inner.auto_inject_in_flight = true;
            inner.last_auto_inject_pid = pid;
            inner.last_auto_inject_attempt = Some(Instant::now());
            pid
        };

        let inner_arc = Arc::clone(&self.inner);
        std::thread::spawn(move || {
            let (injector, paths, running, gmod_path) = {
                let inner = inner_arc.lock().unwrap();
                let running = inner.injector.find_gmod_processes();
                let gmod_path = game_locator::find_gmod_install(&running);
                (inner.injector.clone(), inner.paths.clone(), running, gmod_path)
            };
            let _ = ready_pid;
            let _ = ensure_bridge_blocking(&inner_arc, &injector, &paths, &running, gmod_path);
            let mut inner = inner_arc.lock().unwrap();
            inner.auto_inject_in_flight = false;
        });
    }
}

fn ensure_bridge_blocking(
    inner_arc: &Arc<Mutex<BridgeInner>>,
    injector: &Arc<InjectorService>,
    paths: &AppPaths,
    running: &[u32],
    gmod_path: Option<String>,
) -> BridgeState {
    let _ = fs::create_dir_all(&paths.runtime);
    write_runtime_assets(paths);

    if running.is_empty() {
        let inner = inner_arc.lock().unwrap();
        return inner.build_native_state(running, gmod_path.as_deref(), "Garry's Mod не запущен.", false);
    }

    let Some(ready_pid) = injector.find_ready_gmod_process() else {
        let inner = inner_arc.lock().unwrap();
        return inner.build_native_state(
            running,
            gmod_path.as_deref(),
            "Garry's Mod еще загружается, подождите несколько секунд.",
            false,
        );
    };

    let res = injector.inject(ready_pid);
    let mut inner = inner_arc.lock().unwrap();
    inner.last_auto_inject_pid = ready_pid;
    inner.last_auto_inject_attempt = Some(Instant::now());
    if res.ok {
        inner.last_auto_inject_error = None;
        inner.permanent_failed_pids.remove(&ready_pid);
        let method = res.method.as_deref().unwrap_or("unknown");
        inner.log_line(&format!("Native bridge connected (pid={ready_pid}, method={method})."));
        inner.build_native_state(running, gmod_path.as_deref(), "Нативный мост подключен.", true)
    } else {
        let err = res.error.unwrap_or_else(|| "Не удалось подключить нативный мост.".to_string());
        inner.last_auto_inject_error = Some(err.clone());
        if res.is_permanent_error {
            inner.permanent_failed_pids.insert(ready_pid);
        }
        inner.log_line(&format!("Native bridge injection failed (pid={ready_pid}): {err}"));
        inner.build_native_state(running, gmod_path.as_deref(), &err, false)
    }
}

fn build_native_state_unlocked(
    paths: &AppPaths,
    running: &[u32],
    gmod_path: Option<&str>,
    message: &str,
) -> BridgeState {
    let mut console_log = None;
    if let Some(gp) = gmod_path {
        let dir = Path::new(gp).join("garrysmod");
        let candidates = ["console.log", "console.txt"]
            .into_iter()
            .filter_map(|name| {
                let p = dir.join(name);
                let meta = fs::metadata(&p).ok()?;
                let mtime = meta.modified().ok()?;
                Some((mtime, p))
            })
            .collect::<Vec<_>>();
        console_log = candidates
            .into_iter()
            .max_by_key(|(mtime, _)| *mtime)
            .map(|(_, p)| p.to_string_lossy().into_owned())
            .or_else(|| Some(dir.join("console.log").to_string_lossy().into_owned()));
    }

    let data_dir = paths.bridge.to_string_lossy().into_owned();
    BridgeState {
        message: message.to_string(),
        data_dir,
        bridge_present: true,
        client_ready: false,
        menu_ready: false,
        outdated: false,
        game_running: !running.is_empty(),
        restart_required: false,
        console_log_file: console_log,
        injection_status: String::new(),
        injection_pid: 0,
        injection_ok: false,
        injection_error: None,
    }
}

fn inspect_bridge_unlocked(
    paths: &AppPaths,
    injector: &InjectorService,
    native_active: bool,
) -> (Vec<u32>, BridgeState) {
    let running = injector.find_gmod_processes();
    let gmod_path = game_locator::find_gmod_install(&running);
    let msg = if running.is_empty() {
        "Garry's Mod не запущен."
    } else if native_active {
        "Нативный мост подключен."
    } else {
        "Готов к подключению к Garry's Mod."
    };
    let state = build_native_state_unlocked(paths, &running, gmod_path.as_deref(), msg);
    (running, state)
}

fn search_feed_entries(
    feed: &[FeedEntry],
    query: &str,
    mode: &str,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
    limit: usize,
) -> Value {
    let max_matches = limit.clamp(1, 5000);
    if query.is_empty() {
        return json!({
            "ok": true,
            "matchedIds": [],
            "totalMatches": 0,
            "truncated": false
        });
    }
    let mut pattern = if use_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    if whole_word {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    if !case_sensitive {
        pattern = format!(r"(?i){pattern}");
    }
    let re = match Regex::new(&pattern) {
        Ok(r) => r,
        Err(_) => {
            return json!({
                "ok": false,
                "error": "Неверный RegExp",
                "matchedIds": [],
                "totalMatches": 0,
                "truncated": false
            });
        }
    };

    let mut matched_ids = Vec::<i64>::new();
    let mut total_matches = 0usize;
    let mut truncated = false;
    for entry in feed {
        if mode == "chat" && entry.kind != "chat" {
            continue;
        }
        let mut entry_hits = 0usize;
        for m in re.find_iter(&entry.text) {
            if m.as_str().is_empty() {
                continue;
            }
            entry_hits += 1;
            total_matches += 1;
            if total_matches >= max_matches {
                truncated = true;
                break;
            }
        }
        if entry_hits > 0 {
            matched_ids.push(entry.id);
        }
        if truncated {
            break;
        }
    }

    json!({
        "ok": true,
        "matchedIds": matched_ids,
        "totalMatches": total_matches,
        "truncated": truncated
    })
}

fn parse_game_info_text(
    text: &str,
    people: &[Value],
    collect_hours: bool,
    collect_points: bool,
) -> Vec<Value> {
    if text.trim().is_empty() || people.is_empty() {
        return Vec::new();
    }
    let mut people_by_steam: HashMap<String, &Value> = HashMap::new();
    for p in people {
        if let Some(sid) = p.get("steamId").and_then(|v| v.as_str()) {
            let clean = sid.trim().to_ascii_uppercase();
            if !clean.is_empty() {
                people_by_steam.insert(clean, p);
            }
        }
    }
    if people_by_steam.is_empty() {
        return Vec::new();
    }

    let re_header = Regex::new(
        r"(?im)^[^\S\r\n]*(?:\[BAdmin\][^\S\r\n]*|\|[^\S\r\n]*)?Информация о[^\r\n]*\((STEAM_[^)\r\n]+)\)",
    )
    .unwrap();
    let re_rank = Regex::new(r"(?i)Привилегия:\s*([^\s\r\n]+)").unwrap();
    let re_restart = Regex::new(
        r"(?im)^\s*(?:\[BAdmin\]\s*|\|\s*)?Баллов за жалобы\s*\(\s*за рестарт\s*\)\s*:\s*(\d+)",
    )
    .unwrap();
    let re_total = Regex::new(
        r"(?im)^\s*(?:\[BAdmin\]\s*|\|\s*)?Баллов за жалобы\s*\(\s*всего\s*\)\s*:\s*(\d+)",
    )
    .unwrap();
    let re_hours_total = Regex::new(
        r"(?im)^\s*(?:\[BAdmin\]\s*|\|\s*)?Отыграл\s*\(\s*всего\s*\)\s*:\s*([0-9]+:[0-9]+:[0-9]+)",
    )
    .unwrap();
    let re_hours_fallback = Regex::new(
        r"(?im)^\s*(?:\[BAdmin\]\s*|\|\s*)?Отыграл\s*:\s*([0-9]+:[0-9]+:[0-9]+)",
    )
    .unwrap();
    let re_warns = Regex::new(r"(?i)Варнов\s*:\s*(\d+)").unwrap();
    let re_reprimands = Regex::new(r"(?i)Предупреждений\s*:\s*(\d+)").unwrap();

    struct ParsedRow {
        row: i64,
        nickname: String,
        steam_id: String,
        rank: String,
        table_rank: String,
        section: String,
        restart_points: i64,
        total_points: i64,
        hours: String,
        warns: i64,
        reprimands: i64,
    }

    let mut results: HashMap<String, ParsedRow> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    let mut headers = re_header.captures_iter(text).peekable();
    while let Some(header) = headers.next() {
        let block_end = headers.peek().map_or(text.len(), |next| next.get(0).unwrap().start());
        let steam_id = header[1].trim().to_string();
        let key = steam_id.to_ascii_uppercase();
        let Some(person) = people_by_steam.get(&key) else { continue };
        let block = &text[header.get(0).unwrap().end()..block_end];
        let Some(rank_fields) = re_rank.captures(block) else { continue };
        let body = &block[..rank_fields.get(0).unwrap().start()];
        let rank = rank_fields[1].trim().to_string();

        let restart_opt = if collect_points {
            re_restart.captures(body).and_then(|c| c[1].parse::<i64>().ok())
        } else {
            None
        };
        let total_opt = if collect_points {
            re_total.captures(body).and_then(|c| c[1].parse::<i64>().ok())
        } else {
            None
        };
        let hours_opt = if collect_hours {
            re_hours_total
                .captures(body)
                .or_else(|| re_hours_fallback.captures(body))
                .map(|c| c[1].trim().to_string())
        } else {
            None
        };
        let warns_opt = re_warns.captures(body).and_then(|c| c[1].parse::<i64>().ok());
        let reprimands_opt = re_reprimands.captures(body).and_then(|c| c[1].parse::<i64>().ok());

        let row_num = person.get("row").and_then(|v| v.as_i64()).unwrap_or(0);
        let table_rank = person
            .get("rank")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let section = person
            .get("section")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let nickname = person
            .get("nickname")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&steam_id)
            .to_string();

        if let Some(prev) = results.get_mut(&key) {
            if !rank.is_empty() {
                prev.rank = rank;
            }
            if prev.table_rank.is_empty() && !table_rank.is_empty() {
                prev.table_rank = table_rank;
            }
            if prev.section.is_empty() && !section.is_empty() {
                prev.section = section;
            }
            if let Some(v) = restart_opt {
                prev.restart_points = v;
            }
            if let Some(v) = total_opt {
                prev.total_points = v;
            }
            if let Some(h) = hours_opt {
                prev.hours = h;
            }
            if let Some(v) = warns_opt {
                prev.warns = v;
            }
            if let Some(v) = reprimands_opt {
                prev.reprimands = v;
            }
        } else {
            order.push(key.clone());
            results.insert(
                key,
                ParsedRow {
                    row: row_num,
                    nickname,
                    steam_id,
                    rank,
                    table_rank,
                    section,
                    restart_points: restart_opt.unwrap_or(0),
                    total_points: total_opt.unwrap_or(0),
                    hours: hours_opt.unwrap_or_default(),
                    warns: warns_opt.unwrap_or(0),
                    reprimands: reprimands_opt.unwrap_or(0),
                },
            );
        }
    }

    let mut out = Vec::new();
    for key in order {
        if let Some(item) = results.remove(&key) {
            if !item.rank.is_empty() && (!collect_hours || !item.hours.is_empty()) {
                out.push(json!({
                    "row": item.row,
                    "nickname": item.nickname,
                    "steamId": item.steam_id,
                    "rank": item.rank,
                    "tableRank": item.table_rank,
                    "section": item.section,
                    "restartPoints": item.restart_points,
                    "totalPoints": item.total_points,
                    "hours": item.hours,
                    "warns": item.warns,
                    "reprimands": item.reprimands
                }));
            }
        }
    }
    out
}

impl BridgeInner {
    fn inspect_bridge(&self) -> BridgeState {
        let (_, state) = inspect_bridge_unlocked(&self.paths, &self.injector, self.native_active);
        state
    }

    fn build_native_state(&self, running: &[u32], gmod_path: Option<&str>, message: &str, _installed: bool) -> BridgeState {
        build_native_state_unlocked(&self.paths, running, gmod_path, message)
    }

    fn refresh_session(&mut self, state: &BridgeState) {
        let running = self.injector.find_gmod_processes();
        self.refresh_session_with_pids(state, &running);
    }

    fn refresh_session_with_pids(&mut self, state: &BridgeState, running: &[u32]) {
        let mut queue: Option<String> = None;
        self.last_injected_pid = 0;
        self.last_injection_error = None;
        self.last_injection_ok = false;
        self.native_active = false;
        self.session_started_filetime = 0;

        for &pid in running {
            let Some(started) = win32::get_process_start_filetime(pid) else { continue };
            let key = format!("{pid}_{started}");
            let status_path = Path::new(&state.data_dir).join(format!("session_{key}.txt"));
            if !status_path.is_file() {
                continue;
            }
            let Ok(text) = fs::read_to_string(&status_path) else { continue };
            let parts: Vec<&str> = text.split(' ').collect();
            if parts.len() != 3 || parts[0] != BRIDGE_PROTOCOL.to_string() {
                self.last_injection_error = Some("Несовместимая версия протокола моста.".to_string());
                continue;
            }
            let Ok(is_x86) = win32::try_is_32bit_process(pid) else { continue };
            let expected_bits = if is_x86 { "32" } else { "64" };
            if parts[1] != expected_bits {
                self.last_injection_error = Some("Не совпала разрядность моста и игры.".to_string());
                continue;
            }
            self.last_injected_pid = pid;
            self.session_started_filetime = started;
            self.last_injection_ok = true;
            if parts[2].trim() == "ready" {
                queue = Some(Path::new(&state.data_dir).join(format!("queue_{key}")).to_string_lossy().into_owned());
                self.native_active = true;
            }
            break;
        }

        if !state.game_running {
            self.permanent_failed_pids.clear();
            self.last_auto_inject_error = None;
            self.last_auto_inject_pid = 0;
        } else if self.native_active {
            self.last_auto_inject_error = None;
            if self.last_injected_pid > 0 {
                self.permanent_failed_pids.remove(&self.last_injected_pid);
            }
        } else if self.last_injection_error.is_none() {
            if let Some(err) = &self.last_auto_inject_error {
                if !err.is_empty() {
                    self.last_injection_error = Some(err.clone());
                }
            }
        }

        self.sync_acknowledgements();
        if self.queue_dir != queue {
            let expired: Vec<String> = self.pending.keys().cloned().collect();
            for id in expired {
                self.append_feed("assistant", &format!("Результат команды {id} неизвестен: сеанс завершён."), "console");
            }
            self.pending.clear();
        }
        self.queue_dir = queue;
    }

    fn client_status_is_current(&self) -> bool {
        if self.session_started_filetime == 0 {
            return false;
        }
        let path = Path::new(&self.state.data_dir).join("status_client.json");
        fs::metadata(path)
            .map(|m| m.last_write_time() >= self.session_started_filetime)
            .unwrap_or(false)
    }

    fn sync_acknowledgements(&mut self) {
        let Some(queue) = self.queue_dir.clone() else { return };
        let keys: Vec<(String, Instant)> = self.pending.iter().map(|(k, v)| (k.clone(), *v)).collect();
        let now = Instant::now();
        for (id, deadline) in keys {
            let ack = Path::new(&queue).join(format!("{id}.ack"));
            if ack.is_file() {
                if let Ok(outcome) = fs::read_to_string(&ack) {
                    if outcome != "dispatched" {
                        self.append_feed("assistant", &format!("Команда {id} отклонена мостом: {outcome}."), "console");
                    }
                    self.pending.remove(&id);
                    continue;
                }
            }
            if now >= deadline {
                self.append_feed("assistant", &format!("Результат команды {id} неизвестен: нет подтверждения."), "console");
                self.pending.remove(&id);
            }
        }
    }

    fn sync_executor_results(&mut self) {
        self.sync_acknowledgements();
    }

    fn sync_console_target(&mut self) {
        if self.state.console_log_file != self.console_log_file {
            self.console_log_file = self.state.console_log_file.clone();
            self.console_cursor = file_len_opt(self.console_log_file.as_deref());
        }
    }

    fn sync_console_log(&mut self) {
        if let Some(native_console) = self.native_console_output_path() {
            if fs::metadata(&native_console).map(|m| m.len() > 0).unwrap_or(false) {
                return;
            }
        }
        let Some(log_path) = self.state.console_log_file.clone() else { return };
        let Ok(meta) = fs::metadata(&log_path) else { return };
        let len = meta.len();
        if len < self.console_cursor {
            self.console_cursor = len;
            return;
        }
        if len == self.console_cursor {
            return;
        }
        let chunk = read_text_from_offset(Some(&log_path), self.console_cursor);
        self.console_cursor = len;

        let recent_native = self.last_native_chat_line.as_ref().and_then(|line| {
            self.last_native_chat_at
                .filter(|t| t.elapsed() < Duration::from_secs(3))
                .map(|_| line.clone())
        });

        let lines: Vec<String> = chunk
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !is_filtered_console_line(l))
            .filter(|l| {
                recent_native
                    .as_ref()
                    .map_or(true, |r| *l != r.as_str() && !l.ends_with(r.as_str()))
            })
            .map(ToString::to_string)
            .collect();
        if !lines.is_empty() {
            self.append_feed("assistant", &lines.join("\n"), "console");
        }
    }

    fn sync_chat_output(&mut self) {
        let Some(path) = self.chat_output_path() else { return };
        let Ok(meta) = fs::metadata(&path) else { return };
        let len = meta.len();
        if len < self.chat_cursor {
            self.chat_cursor = 0;
        }
        if len == self.chat_cursor {
            return;
        }
        let chunk = read_text_from_offset(Some(&path), self.chat_cursor);
        self.chat_cursor = len;

        for raw in chunk.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(sep) = line.find(':') {
                if sep > 0 {
                    self.last_named_chat_body = Some(line[sep + 1..].trim().to_string());
                    self.last_named_chat_at = Some(Instant::now());
                } else if sep == 0 {
                    let body = line[1..].trim();
                    if self.last_named_chat_body.as_deref() == Some(body)
                        && self.last_named_chat_at.map_or(false, |t| t.elapsed() < Duration::from_secs(2))
                    {
                        continue;
                    }
                }
            }
            let kind = if is_chat_filter_entry("", line) { "chat" } else { "console" };
            self.append_feed("assistant", line, kind);
        }
    }

    fn sync_native_chat_output(&mut self) {
        let Some(path) = self.native_chat_output_path() else { return };
        let Ok(meta) = fs::metadata(&path) else { return };
        let len = meta.len();
        if len < self.native_chat_cursor {
            self.native_chat_cursor = 0;
        }
        if len == self.native_chat_cursor {
            return;
        }
        let chunk = read_text_from_offset(Some(&path), self.native_chat_cursor);
        self.native_chat_cursor = len;

        for line in chunk.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(mut text) = v.get("text").and_then(|x| x.as_str()).map(|s| s.trim().to_string()) else { continue };
            if text.is_empty() {
                continue;
            }
            let raw_name = v.get("name").and_then(|x| x.as_str()).map(|s| s.trim());
            let steam_id = v.get("steamId").and_then(|x| x.as_str()).map(|s| s.trim());
            let resolved_name = self.resolve_server_name(raw_name, steam_id);
            let team_only = v.get("teamOnly").and_then(|x| x.as_bool()).unwrap_or(false);
            let system = v.get("system").and_then(|x| x.as_bool()).unwrap_or(false);
            let format = v.get("format").and_then(|x| x.as_str()).unwrap_or("");
            if system {
                if let Some(params) = v.get("params").and_then(|x| x.as_array()) {
                    let mut parts = vec![text.clone()];
                    for p in params {
                        if let Some(s) = p.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            parts.push(s.to_string());
                        }
                    }
                    text = parts.join(" ");
                }
            }
            let rendered_body = if system || resolved_name.as_deref().map_or(true, |s| s.trim().is_empty()) {
                text
            } else {
                let prefix_team = if team_only { "[КОМАНДА] " } else { "" };
                format!("{prefix_team}{}: {text}", resolved_name.unwrap())
            };
            let raw_is_badmin = format.starts_with("ba.Notify") || has_badmin_prefix(&rendered_body);
            let cleaned_body = strip_badmin_prefix(&rendered_body);
            if cleaned_body.trim().is_empty() {
                continue;
            }
            let prefix = match format {
                "ChatMessage" => "[Сервер] ",
                "chat_OOC" => "[OOC] ",
                "chat_LocalOOC" | "chat_looc" => "[LOOC] ",
                "ba.AdminChat" => "[Админ чат] ",
                "chat_PM_incoming" => "[PM ОТ] ",
                "chat_PM_outgoing" => "[PM К] ",
                f if f.starts_with("ba.Notify") => "",
                _ => "",
            };
            let rendered = format!("{prefix}{cleaned_body}");
            let now = Instant::now();
            self.prune_dedup_buffers(now);
            let norm_lines: Vec<String> = cleaned_body
                .lines()
                .map(normalize_dedup_line)
                .filter(|s| !s.is_empty())
                .collect();
            if raw_is_badmin
                && !norm_lines.is_empty()
                && norm_lines
                    .iter()
                    .all(|nl| self.recent_console_norm_lines.iter().any(|(c, _)| c == nl))
            {
                continue;
            }
            if self.last_native_chat_line.as_deref() == Some(&rendered)
                && self.last_native_chat_at.map_or(false, |t| t.elapsed() < Duration::from_secs(2))
            {
                continue;
            }
            for nl in &norm_lines {
                self.recent_chat_norm_lines.push((nl.clone(), now));
            }
            self.last_native_chat_line = Some(rendered.clone());
            self.last_native_chat_at = Some(now);
            let kind = if !raw_is_badmin && is_chat_filter_entry(format, &rendered) {
                "chat"
            } else {
                "console"
            };
            self.append_feed("assistant", &rendered, kind);
        }
    }

    fn prune_dedup_buffers(&mut self, now: Instant) {
        let ttl = Duration::from_secs(5);
        self.recent_chat_norm_lines.retain(|(_, ts)| now.saturating_duration_since(*ts) < ttl);
        self.recent_console_norm_lines.retain(|(_, ts)| now.saturating_duration_since(*ts) < ttl);
    }

    fn sync_native_console_output(&mut self) {
        let Some(path) = self.native_console_output_path() else { return };
        let Ok(meta) = fs::metadata(&path) else { return };
        let len = meta.len();
        if len < self.native_console_cursor {
            self.native_console_cursor = 0;
        }
        if len == self.native_console_cursor {
            return;
        }
        let chunk = read_text_from_offset(Some(&path), self.native_console_cursor);
        self.native_console_cursor = len;
        self.learn_server_names(&chunk);

        let now = Instant::now();
        self.prune_dedup_buffers(now);
        let recent_native = self.last_native_chat_line.as_ref().and_then(|line| {
            self.last_native_chat_at
                .filter(|t| t.elapsed() < Duration::from_secs(3))
                .map(|_| line.clone())
        });
        let mut filtered: Vec<String> = Vec::new();
        for raw_line in chunk.lines() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || is_filtered_console_line(trimmed) {
                continue;
            }
            let cleaned = strip_badmin_prefix(trimmed);
            let cleaned = cleaned.trim();
            if cleaned.is_empty() {
                continue;
            }
            if recent_native
                .as_ref()
                .map_or(false, |r| cleaned == r.as_str() || cleaned.ends_with(r.as_str()))
            {
                continue;
            }
            let norm = normalize_dedup_line(cleaned);
            if !norm.is_empty() && self.recent_chat_norm_lines.iter().any(|(c, _)| c == &norm) {
                continue;
            }
            if !norm.is_empty() {
                self.recent_console_norm_lines.push((norm, now));
            }
            filtered.push(cleaned.to_string());
        }
        if !filtered.is_empty() {
            self.append_feed("assistant", &filtered.join("\n"), "console");
        }
    }

    fn learn_server_names(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        for line in text.lines() {
            for cap in self.re_bracket_name.captures_iter(line) {
                let name = cap["name"].trim_matches(|c| matches!(c, ' ' | '|' | '\t')).to_string();
                let steam = cap["steam"].to_ascii_uppercase();
                if !name.is_empty() && !steam.is_empty() {
                    self.server_names_by_steam_id.insert(steam, name);
                }
            }
            for cap in self.re_info_name.captures_iter(line) {
                let name = cap["name"].trim_matches(|c| matches!(c, ' ' | '|' | '\t')).to_string();
                let steam = cap["steam"].to_ascii_uppercase();
                if !name.is_empty() && !steam.is_empty() {
                    self.server_names_by_steam_id.insert(steam, name);
                }
            }
            if let Some(cap) = self.re_status_line.captures(line) {
                let sname = cap["steamName"].trim().to_ascii_lowercase();
                let steam = cap["steam"].trim().to_ascii_uppercase();
                if !sname.is_empty() && !steam.is_empty() {
                    self.steam_ids_by_steam_name.insert(sname, steam);
                }
            }
        }
    }

    fn resolve_server_name(&self, steam_name: Option<&str>, steam_id: Option<&str>) -> Option<String> {
        if let Some(sid) = steam_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(name) = self.server_names_by_steam_id.get(&sid.to_ascii_uppercase()) {
                return Some(name.clone());
            }
        }
        if let Some(sn) = steam_name.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(mapped_sid) = self.steam_ids_by_steam_name.get(&sn.to_ascii_lowercase()) {
                if let Some(name) = self.server_names_by_steam_id.get(mapped_sid) {
                    return Some(name.clone());
                }
            }
            let suffix = format!("| {}", sn.to_ascii_lowercase());
            let mut matches = HashSet::new();
            for val in self.server_names_by_steam_id.values() {
                let low = val.to_ascii_lowercase();
                if low == sn.to_ascii_lowercase() || low.ends_with(&suffix) {
                    matches.insert(val.clone());
                    if matches.len() > 1 {
                        break;
                    }
                }
            }
            if matches.len() == 1 {
                return matches.into_iter().next();
            }
            return Some(sn.to_string());
        }
        None
    }

    fn automation_output_path(&self) -> Option<String> {
        if self.state.data_dir.is_empty() {
            None
        } else {
            Some(Path::new(&self.state.data_dir).join("automation_output.txt").to_string_lossy().into_owned())
        }
    }

    fn chat_output_path(&self) -> Option<String> {
        if self.state.data_dir.is_empty() {
            None
        } else {
            Some(Path::new(&self.state.data_dir).join("chat_output.txt").to_string_lossy().into_owned())
        }
    }

    fn native_chat_output_path(&self) -> Option<String> {
        if !self.native_active || self.state.data_dir.is_empty() {
            None
        } else {
            Some(Path::new(&self.state.data_dir).join("chat_native_v5.jsonl").to_string_lossy().into_owned())
        }
    }

    fn native_console_output_path(&self) -> Option<String> {
        if !self.native_active || self.state.data_dir.is_empty() {
            None
        } else {
            let p = Path::new(&self.state.data_dir).join("console_native_v2.log");
            let fresh = fs::metadata(&p)
                .map(|m| m.last_write_time() >= self.session_started_filetime)
                .unwrap_or(false);
            if fresh {
                Some(p.to_string_lossy().into_owned())
            } else {
                None
            }
        }
    }

    fn append_feed(&mut self, role: &str, text: &str, kind: &str) {
        let cleaned = text.trim();
        if cleaned.is_empty() {
            return;
        }
        self.next_feed_id += 1;
        self.feed.push(FeedEntry {
            id: self.next_feed_id,
            role: role.to_string(),
            text: cleaned.to_string(),
            kind: kind.to_string(),
        });
        if self.feed.len() > MAX_FEED_ENTRIES {
            let overflow = self.feed.len() - MAX_FEED_ENTRIES;
            self.feed.drain(0..overflow);
        }
    }

    fn next_command_id(&mut self) -> i64 {
        let candidate = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let next = if candidate <= self.last_command_id {
            self.last_command_id + 1
        } else {
            candidate
        };
        self.last_command_id = next;
        next
    }

    fn log_line(&self, msg: &str) {
        paths::append_log_line(&self.paths.bridge_log(), msg);
    }

    fn serialize_state(&self) -> Value {
        json!({
            "bridge_present": self.state.bridge_present,
            "client_ready": self.state.client_ready,
            "menu_ready": self.state.menu_ready,
            "game_running": self.state.game_running,
            "outdated": self.state.outdated,
            "restart_required": self.state.restart_required,
            "injection_status": self.state.injection_status,
            "injection_pid": self.state.injection_pid,
            "injection_ok": self.state.injection_ok,
            "injection_error": self.state.injection_error,
            "native_dll": self.injector.native_dll_path(),
            "native_loaded": self.native_active,
            "native_active": self.native_active,
            "console_logging": self.is_console_log_live()
        })
    }

    fn is_console_log_live(&self) -> bool {
        if !self.state.game_running {
            return false;
        }
        let Some(log_path) = self.state.console_log_file.as_deref() else { return false };
        let Ok(log_meta) = fs::metadata(log_path) else { return false };
        let min_start = self
            .injector
            .find_gmod_processes()
            .into_iter()
            .filter_map(win32::get_process_start_filetime)
            .min();
        let Some(start_ft) = min_start else { return false };
        // 5 seconds in 100-ns FILETIME ticks = 50_000_000.
        log_meta.last_write_time() >= start_ft.saturating_sub(50_000_000)
    }
}

fn describe_injection(
    game_running: bool,
    native_active: bool,
    client_ready: bool,
    last_error: Option<&str>,
    last_ok: bool,
) -> String {
    if !game_running {
        return "idle".to_string();
    }
    if native_active {
        return if client_ready { "lua_ready" } else { "native_ready" }.to_string();
    }
    if let Some(err) = last_error {
        return format!("failed: {err}");
    }
    if last_ok {
        return "module_loaded".to_string();
    }
    "pending".to_string()
}

fn is_chat_filter_entry(format: &str, text: &str) -> bool {
    matches!(format, "chat_OOC" | "chat_LocalOOC" | "chat_looc")
        || text.starts_with("[OOC] ")
        || text.starts_with("[LOOC] ")
}

fn is_filtered_console_line(line: &str) -> bool {
    line.starts_with("{Console}:")
        || line.starts_with("Attempting to load Chromium...")
        || line.starts_with("Adding Filesystem Addon ")
        || line.starts_with("Mounted 0 of ")
        || line.starts_with("Mounted 103 of ")
        || line.starts_with("Addons have changes - remounting")
        || line.starts_with("CLocalizedStringTable::AddFile() failed to load file ")
        || line.starts_with("x86-64: gmod_mcore_test=")
        || line.starts_with("Unknown command \"#\"")
}

fn write_runtime_assets(paths: &AppPaths) {
    let _ = fs::create_dir_all(&paths.runtime);
    let _ = fs::write(paths.runtime.join(CLIENT_BRIDGE_FILE), assets::CLIENT_BRIDGE_LUA);
    let _ = fs::write(paths.runtime.join(MENU_BRIDGE_FILE), assets::MENU_BRIDGE_LUA);
}

fn cleanup_stale_sessions(paths: &AppPaths) {
    let Ok(entries) = fs::read_dir(&paths.bridge) else { return };
    let active: HashSet<u32> = crate::injector::find_all_gmod_pids().into_iter().collect();
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
        if !stem.starts_with("session_") {
            continue;
        }
        let parts: Vec<&str> = stem.split('_').collect();
        if parts.len() == 3 {
            if let Ok(pid) = parts[1].parse::<u32>() {
                if !active.contains(&pid) {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

fn file_len_opt(path: Option<&str>) -> u64 {
    path.and_then(|p| fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0)
}

fn read_text_from_offset(path: Option<&str>, offset: u64) -> String {
    let Some(p) = path else { return String::new() };
    let Ok(mut f) = File::open(p) else { return String::new() };
    let Ok(meta) = f.metadata() else { return String::new() };
    let start = if offset > meta.len() { 0 } else { offset };
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    let clean = String::from_utf8_lossy(&buf).into_owned();
    clean.strip_prefix('\u{FEFF}').unwrap_or(&clean).to_string()
}

fn strip_leading_badmin_tag(s: &str) -> Option<&str> {
    let trimmed = s.trim_start();
    if trimmed
        .as_bytes()
        .get(..8)
        .map_or(false, |b| b.eq_ignore_ascii_case(b"[badmin]"))
    {
        Some(trimmed[8..].trim_start())
    } else {
        None
    }
}

fn has_badmin_prefix(text: &str) -> bool {
    text.lines().any(|line| strip_leading_badmin_tag(line).is_some())
}

fn strip_badmin_prefix(text: &str) -> String {
    text.lines()
        .map(|line| strip_leading_badmin_tag(line).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_dedup_line(line: &str) -> String {
    let mut s = line.trim();
    loop {
        if let Some(rest) = strip_leading_badmin_tag(s) {
            s = rest;
            continue;
        }
        if let Some(rest) = s.strip_prefix('|') {
            s = rest.trim_start();
            continue;
        }
        break;
    }
    s.to_lowercase()
}

fn read_native_chat_from_offset(path: Option<&str>, offset: u64) -> String {
    let raw = read_text_from_offset(path, offset);
    if raw.trim().is_empty() {
        return String::new();
    }
    let mut msgs = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if let Some(mut t) = v.get("text").and_then(|x| x.as_str()).map(|s| s.trim().to_string()) {
                if v.get("system").and_then(|x| x.as_bool()).unwrap_or(false) {
                    if let Some(params) = v.get("params").and_then(|x| x.as_array()) {
                        let mut parts = vec![t];
                        for p in params {
                            if let Some(s) = p.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                                parts.push(s.to_string());
                            }
                        }
                        t = parts.join(" ");
                    }
                }
                msgs.push(t);
            }
        }
    }
    msgs.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_and_normalize_badmin_blocks() {
        let badmin = "[BAdmin] Информация о PlayerOne (STEAM_0:0:100001)\nБаллов за жалобы ( всего ): 10\nОтыграл ( всего ): 1691:07:14\nПривилегия: 2_lvl";
        let console = "| Информация о PlayerOne (STEAM_0:0:100001)\nБаллов за жалобы ( всего ): 10\nОтыграл ( всего ): 1691:07:14\nПривилегия: 2_lvl";
        let stripped = strip_badmin_prefix(badmin);
        assert!(!stripped.contains("[BAdmin]"));
        let b_lines: Vec<String> = stripped.lines().map(normalize_dedup_line).collect();
        let c_lines: Vec<String> = console.lines().map(normalize_dedup_line).collect();
        assert_eq!(b_lines, c_lines);

        let p2_badmin = "[badmin] Информация о PlayerTwo (STEAM_0:0:100002)";
        let p2_console = "| Информация о PlayerTwo (STEAM_0:0:100002)";
        assert_eq!(normalize_dedup_line(p2_badmin), normalize_dedup_line(p2_console));
    }

    #[test]
    fn cyrillic_lines_do_not_panic() {
        for sample in [
            "Отыграл ( всего ): 412:36:50",
            "Баллов за жалобы ( всего ): 75",
            "Система",
            "Привилегия: 1_lvl",
            "тест",
            "| Система подключена",
            "[BAdmin] Система",
        ] {
            let _ = has_badmin_prefix(sample);
            let _ = strip_badmin_prefix(sample);
            let _ = normalize_dedup_line(sample);
        }
        assert!(has_badmin_prefix("[BAdmin] Система"));
        assert_eq!(strip_badmin_prefix("[BAdmin] Система"), "Система");
        assert!(!has_badmin_prefix("Система"));
        assert_eq!(strip_badmin_prefix("Отыграл ( всего ): 412:36:50"), "Отыграл ( всего ): 412:36:50");
    }

    #[test]
    fn feed_ring_buffer_and_delta_limit() {
        let mut feed: Vec<FeedEntry> = Vec::new();
        let mut next_id = 0i64;
        for i in 0..(MAX_FEED_ENTRIES + 120) {
            next_id += 1;
            feed.push(FeedEntry {
                id: next_id,
                role: "assistant".to_string(),
                text: format!("line {i}"),
                kind: "console".to_string(),
            });
            if feed.len() > MAX_FEED_ENTRIES {
                let overflow = feed.len() - MAX_FEED_ENTRIES;
                feed.drain(0..overflow);
            }
        }
        assert_eq!(feed.len(), MAX_FEED_ENTRIES);
        assert_eq!(feed.first().unwrap().id, 121);
        assert_eq!(feed.last().unwrap().id, (MAX_FEED_ENTRIES + 120) as i64);

        let since_id = (MAX_FEED_ENTRIES + 115) as i64;
        let delta: Vec<&FeedEntry> = feed.iter().filter(|e| e.id > since_id).collect();
        assert_eq!(delta.len(), 5);
        assert_eq!(delta[0].id, since_id + 1);
        let empty_delta: Vec<&FeedEntry> = feed.iter().filter(|e| e.id > next_id).collect();
        assert!(empty_delta.is_empty());
    }

    #[test]
    fn search_feed_supports_case_word_regex_and_cyrillic() {
        let feed = vec![
            FeedEntry {
                id: 1,
                role: "assistant".to_string(),
                text: "AdminOne телепортировал игрока".to_string(),
                kind: "console".to_string(),
            },
            FeedEntry {
                id: 2,
                role: "assistant".to_string(),
                text: "[OOC] PlayerThree: Телепорт работает".to_string(),
                kind: "chat".to_string(),
            },
            FeedEntry {
                id: 3,
                role: "assistant".to_string(),
                text: "id = 12 user_id = 99".to_string(),
                kind: "console".to_string(),
            },
        ];

        let r1 = search_feed_entries(&feed, "телепорт", "console", false, false, false, 400);
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["totalMatches"], 2);
        assert_eq!(r1["matchedIds"], json!([1, 2]));

        let r2 = search_feed_entries(&feed, "Телепорт", "chat", true, false, false, 400);
        assert_eq!(r2["matchedIds"], json!([2]));

        let r3 = search_feed_entries(&feed, "id", "console", false, true, false, 400);
        assert_eq!(r3["totalMatches"], 1);
        assert_eq!(r3["matchedIds"], json!([3]));

        let r_bad = search_feed_entries(&feed, "[unclosed", "console", false, false, true, 400);
        assert_eq!(r_bad["ok"], false);
    }

    #[test]
    fn parse_game_info_does_not_assign_the_next_reply_to_a_truncated_block() {
        let people = vec![
            json!({"steamId": "STEAM_0:0:1"}),
            json!({"steamId": "STEAM_0:0:2"}),
        ];
        let log = r#"Информация о First (STEAM_0:0:1)
Информация о Second (STEAM_0:0:2)
Отыграл ( всего ): 10:00:00
Привилегия: 2_lvl"#;
        let results = parse_game_info_text(log, &people, true, true);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["steamId"], "STEAM_0:0:2");
    }

    #[test]
    fn parse_game_info_handles_badmin_and_zero_point_admin() {
        let people = vec![
            json!({ "row": 10, "nickname": "PlayerOne", "steamId": "STEAM_0:0:100001" }),
            json!({ "row": 11, "nickname": "PlayerTwo", "steamId": "STEAM_0:0:100002" }),
        ];
        let log = r#"
[BAdmin] Информация о PlayerOne (STEAM_0:0:100001)
Баллов за жалобы ( за рестарт ): 4
Баллов за жалобы ( всего ): 10
Отыграл ( за рестарт ): 3:39:57
Отыграл ( всего ): 1691:07:14
Варнов: 0, Предупреждений: 1
Привилегия: 2_lvl

| Информация о PlayerTwo (STEAM_0:0:100002)
Отыграл ( за рестарт ): 0:12:00
Отыграл ( всего ): 271:18:53
Привилегия: 8_lvl
"#;
        let parsed = parse_game_info_text(log, &people, true, true);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0]["steamId"], "STEAM_0:0:100001");
        assert_eq!(parsed[0]["hours"], "1691:07:14");
        assert_eq!(parsed[0]["totalPoints"], 10);
        assert_eq!(parsed[0]["restartPoints"], 4);
        assert_eq!(parsed[0]["reprimands"], 1);
        assert_eq!(parsed[1]["steamId"], "STEAM_0:0:100002");
        assert_eq!(parsed[1]["hours"], "271:18:53");
        assert_eq!(parsed[1]["totalPoints"], 0);
        assert_eq!(parsed[1]["rank"], "8_lvl");
    }
}

fn read_file_tail(path: Option<&str>, max_bytes: u64) -> String {
    let Some(p) = path else { return String::new() };
    let Ok(mut f) = File::open(p) else { return String::new() };
    let Ok(meta) = f.metadata() else { return String::new() };
    let start = meta.len().saturating_sub(max_bytes);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).into_owned()
}
