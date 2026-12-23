#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod bridge;
mod game_locator;
mod google_sheets;
mod injector;
mod paths;
mod updates;
mod win32;

use bridge::BridgeService;
use google_sheets::GoogleSheetsService;
use injector::InjectorService;
use paths::AppPaths;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::WindowBuilder;
use updates::{AppUpdater, ConfigUpdateService};
use wry::{WebContext, WebViewBuilder};

const WEBVIEW_BRIDGE_SCRIPT: &str = r#"
(() => {
  if (window.utool && window.utool.api) {
    return;
  }

  let nextId = 1;
  const pending = new Map();

  window.__utoolOnMessage = (message) => {
    const waiter = pending.get(message.id);
    if (!waiter) {
      return;
    }
    pending.delete(message.id);
    if (message.ok) {
      waiter.resolve(message.result);
    } else {
      waiter.reject(new Error(message.error || 'WebView2 host error'));
    }
  };

  function callHost(method, args) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      window.ipc.postMessage(JSON.stringify({ id, method, args }));
    });
  }

  window.utool = {
    api: new Proxy({}, {
      get(_target, method) {
        return (...args) => callHost(String(method), args);
      }
    })
  };

  function dispatchReady() {
    window.dispatchEvent(new Event('utoolready'));
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', () => setTimeout(dispatchReady, 0), { once: true });
  } else {
    setTimeout(dispatchReady, 0);
  }

  setTimeout(dispatchReady, 150);
  setTimeout(dispatchReady, 500);
  document.addEventListener('contextmenu', (event) => {
    event.preventDefault();
  });
})();
"#;

#[derive(Deserialize)]
struct ApiRequest {
    id: i64,
    method: String,
    #[serde(default)]
    args: Value,
}

enum UserEvent {
    IpcResponse {
        id: i64,
        ok: bool,
        result: Value,
        error: Option<String>,
    },
    WindowMinimize {
        id: i64,
    },
    WindowClose {
        id: i64,
    },
    WindowDragStart {
        id: i64,
    },
    ExportTableConfig {
        id: i64,
    },
    PushEvent {
        name: String,
        payload: Value,
    },
    ShutdownAfterUpdate,
}

struct AppServices {
    paths: AppPaths,
    bridge: Arc<BridgeService>,
    google: Arc<GoogleSheetsService>,
    updater: Arc<AppUpdater>,
    config_update: Arc<ConfigUpdateService>,
}

fn main() {
    let paths = AppPaths::resolve();
    paths.initialize();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a.eq_ignore_ascii_case("--self-test")) {
        match run_self_test(&paths) {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                paths::append_log_line(&paths.startup_log(), &format!("self-test failed: {err}"));
                eprintln!("{err}");
                std::process::exit(2);
            }
        }
    }

    paths::append_log_line(&paths.startup_log(), "rust-boot-start");
    if let Err(err) = assets::validate_required() {
        paths::append_log_line(&paths.startup_log(), &format!("assets-validate failed: {err}"));
        std::process::exit(2);
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to initialize Tokio runtime");

    let injector = Arc::new(InjectorService::new(paths.clone()));
    let bridge = Arc::new(BridgeService::new(paths.clone(), injector));
    let google = Arc::new(GoogleSheetsService::new(paths.clone()));
    let updater = Arc::new(AppUpdater::new(paths.clone()));
    let config_update = Arc::new(ConfigUpdateService::new(google.clone(), None, None, &paths));
    paths::append_log_line(&paths.startup_log(), "rust-services-ready");

    let services = Arc::new(AppServices {
        paths: paths.clone(),
        bridge,
        google,
        updater,
        config_update,
    });

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let (start_w, start_h, pos) = compute_initial_geometry();
    let mut win_builder = WindowBuilder::new()
        .with_title("UTool")
        .with_decorations(false)
        .with_inner_size(LogicalSize::new(start_w, start_h))
        .with_min_inner_size(LogicalSize::new(760.0, 520.0))
        .with_visible(false);
    if let Some((x, y)) = pos {
        win_builder = win_builder.with_position(LogicalPosition::new(x, y));
    }

    let window = match win_builder.build(&event_loop) {
        Ok(w) => w,
        Err(err) => {
            paths::append_log_line(&paths.startup_log(), &format!("rust-window-failed: {err}"));
            std::process::exit(2);
        }
    };
    win32::apply_native_window_styling(window.hwnd());
    paths::append_log_line(&paths.startup_log(), "rust-window-created");

    let debug_enabled = std::env::var("UTOOL_WEBVIEW_DEBUG_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .map_or(false, |p| p > 0);

    let mut web_context = WebContext::new(Some(paths.root.join("webview-rs")));
    let rt_handle = rt.handle().clone();
    let services_for_ipc = services.clone();
    let proxy_for_ipc = proxy.clone();

    let webview = match WebViewBuilder::with_web_context(&mut web_context)
        .with_initialization_script(WEBVIEW_BRIDGE_SCRIPT)
        .with_devtools(debug_enabled)
        .with_hotkeys_zoom(false)
        .with_incognito(false)
        .with_background_color((3, 3, 3, 255))
        .with_html(assets::APP_HTML)
        .with_ipc_handler(move |req| {
            let body = req.body();
            let Ok(parsed) = serde_json::from_str::<ApiRequest>(body) else { return };
            dispatch_ipc_call(parsed, &services_for_ipc, &rt_handle, &proxy_for_ipc);
        })
        .build(&window)
    {
        Ok(wv) => wv,
        Err(err) => {
            paths::append_log_line(&paths.startup_log(), &format!("rust-webview-failed: {err}"));
            std::process::exit(2);
        }
    };

    window.set_visible(true);
    paths::append_log_line(&paths.startup_log(), "rust-main-window-shown");

    let stop_push = Arc::new(AtomicBool::new(false));
    {
        let stop_flag = stop_push.clone();
        let bridge_for_push = services.bridge.clone();
        let proxy_for_push = proxy.clone();
        std::thread::spawn(move || {
            let mut last_feed_id: i64 = 0;
            let mut last_state_json = String::new();
            let mut tick: u64 = 0;
            while !stop_flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(400));
                if stop_flag.load(Ordering::Relaxed) {
                    break;
                }
                if let Some(delta) = bridge_for_push.poll_feed_delta(last_feed_id) {
                    let cleared = delta.get("cleared").and_then(|v| v.as_bool()).unwrap_or(false);
                    let next_id = delta.get("lastId").and_then(|v| v.as_i64()).unwrap_or(0);
                    last_feed_id = if cleared { 0 } else { next_id };
                    if proxy_for_push
                        .send_event(UserEvent::PushEvent {
                            name: "feed_delta".to_string(),
                            payload: delta,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                tick = tick.wrapping_add(1);
                if tick % 5 == 0 {
                    let state = bridge_for_push.get_bridge_state();
                    if let Ok(serialized) = serde_json::to_string(&state) {
                        if serialized != last_state_json {
                            last_state_json = serialized;
                            if proxy_for_push
                                .send_event(UserEvent::PushEvent {
                                    name: "bridge_state".to_string(),
                                    payload: state,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        });
    }

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                stop_push.store(true, Ordering::Relaxed);
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(ev) => match ev {
                UserEvent::IpcResponse { id, ok, result, error } => {
                    let msg = json!({
                        "id": id,
                        "ok": ok,
                        "result": result,
                        "error": error
                    });
                    if let Ok(serialized) = serde_json::to_string(&msg) {
                        let script = format!("window.__utoolOnMessage({serialized});");
                        let _ = webview.evaluate_script(&script);
                    }
                }
                UserEvent::PushEvent { name, payload } => {
                    if let (Ok(name_json), Ok(payload_json)) =
                        (serde_json::to_string(&name), serde_json::to_string(&payload))
                    {
                        let script = format!(
                            "window.__utoolOnPush && window.__utoolOnPush({name_json}, {payload_json});"
                        );
                        let _ = webview.evaluate_script(&script);
                    }
                }
                UserEvent::WindowMinimize { id } => {
                    window.set_minimized(true);
                    send_ipc_ok(&proxy, id, json!({ "ok": true }));
                }
                UserEvent::WindowClose { id } => {
                    stop_push.store(true, Ordering::Relaxed);
                    send_ipc_ok(&proxy, id, json!({ "ok": true }));
                    window.set_visible(false);
                    *control_flow = ControlFlow::Exit;
                }
                UserEvent::WindowDragStart { id } => {
                    let _ = window.drag_window();
                    send_ipc_ok(&proxy, id, json!({ "ok": true }));
                }
                UserEvent::ExportTableConfig { id } => {
                    let json_text = services.config_update.build_exportable_config_json();
                    let picked = rfd::FileDialog::new()
                        .set_title("Экспорт конфигурации таблицы")
                        .set_file_name("table-config.json")
                        .add_filter("JSON конфиг", &["json"])
                        .set_parent(&window)
                        .save_file();
                    match picked {
                        Some(path) => match paths::write_atomic_str(&path, &json_text) {
                            Ok(()) => send_ipc_ok(
                                &proxy,
                                id,
                                json!({ "ok": true, "saved": true, "path": path.to_string_lossy() }),
                            ),
                            Err(err) => send_ipc_err(&proxy, id, err),
                        },
                        None => send_ipc_ok(
                            &proxy,
                            id,
                            json!({ "ok": true, "saved": false, "path": Value::Null }),
                        ),
                    }
                }
                UserEvent::ShutdownAfterUpdate => {
                    stop_push.store(true, Ordering::Relaxed);
                    window.set_visible(false);
                    *control_flow = ControlFlow::Exit;
                }
            },
            _ => {}
        }
    });
}

fn compute_initial_geometry() -> (f64, f64, Option<(f64, f64)>) {
    if let Some((w, h)) = win32::get_work_area() {
        let width = ((w as f64) * 0.92).floor().clamp(760.0, 1280.0);
        let height = ((h as f64) * 0.92).floor().clamp(520.0, 800.0);
        let x = (((w as f64) - width) / 2.0).max(0.0).floor();
        let y = (((h as f64) - height) / 2.0).max(0.0).floor();
        (width, height, Some((x, y)))
    } else {
        (1280.0, 800.0, None)
    }
}

fn run_self_test(paths: &AppPaths) -> Result<(), String> {
    assets::validate_required()?;
    let injector = InjectorService::new(paths.clone());
    injector.ensure_native_dll()?;
    updates::run_config_update_self_test()?;
    google_sheets::run_smart_roster_self_test()?;
    Ok(())
}

fn send_ipc_ok(proxy: &EventLoopProxy<UserEvent>, id: i64, result: Value) {
    let _ = proxy.send_event(UserEvent::IpcResponse {
        id,
        ok: true,
        result,
        error: None,
    });
}

fn send_ipc_err(proxy: &EventLoopProxy<UserEvent>, id: i64, error: String) {
    let _ = proxy.send_event(UserEvent::IpcResponse {
        id,
        ok: false,
        result: Value::Null,
        error: Some(error),
    });
}

fn arg_str(args: &Value, index: usize) -> String {
    args.as_array()
        .and_then(|a| a.get(index))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        })
        .unwrap_or_default()
}

fn arg_usize(args: &Value, index: usize, fallback: usize) -> usize {
    args.as_array()
        .and_then(|a| a.get(index))
        .and_then(|v| {
            v.as_u64()
                .map(|n| n as usize)
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(fallback)
}

fn arg_bool(args: &Value, index: usize, fallback: bool) -> bool {
    args.as_array()
        .and_then(|a| a.get(index))
        .and_then(|v| {
            v.as_bool()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(fallback)
}

fn dispatch_ipc_call(
    req: ApiRequest,
    services: &Arc<AppServices>,
    rt: &tokio::runtime::Handle,
    proxy: &EventLoopProxy<UserEvent>,
) {
    let id = req.id;
    match req.method.as_str() {
        "window_minimize" => {
            let _ = proxy.send_event(UserEvent::WindowMinimize { id });
            return;
        }
        "window_close" => {
            let _ = proxy.send_event(UserEvent::WindowClose { id });
            return;
        }
        "window_drag_start" => {
            let _ = proxy.send_event(UserEvent::WindowDragStart { id });
            return;
        }
        "export_table_config" => {
            let _ = proxy.send_event(UserEvent::ExportTableConfig { id });
            return;
        }
        _ => {}
    }

    let svc = services.clone();
    let pxy = proxy.clone();
    rt.spawn(async move {
        let outcome = invoke_api_async(&svc, &pxy, &req.method, &req.args).await;
        match outcome {
            Ok(val) => send_ipc_ok(&pxy, id, val),
            Err(err) => {
                paths::append_log_line(&svc.paths.error_log(), &format!("{} failed: {err}", req.method));
                send_ipc_err(&pxy, id, err);
            }
        }
    });
}

async fn invoke_api_async(
    svc: &Arc<AppServices>,
    proxy: &EventLoopProxy<UserEvent>,
    method: &str,
    args: &Value,
) -> Result<Value, String> {
    match method {
        "get_bridge_state" => {
            let b = svc.bridge.clone();
            tokio::task::spawn_blocking(move || b.get_bridge_state())
                .await
                .map_err(|e| e.to_string())
        }
        "get_feed" => {
            let b = svc.bridge.clone();
            let since_id = args.get(0).and_then(|v| v.as_i64()).unwrap_or(0);
            tokio::task::spawn_blocking(move || b.get_feed(since_id))
                .await
                .map_err(|e| e.to_string())
        }
        "search_feed" => {
            let b = svc.bridge.clone();
            let query = arg_str(args, 0);
            let mode = arg_str(args, 1);
            let case_sensitive = arg_bool(args, 2, false);
            let whole_word = arg_bool(args, 3, false);
            let use_regex = arg_bool(args, 4, false);
            let limit = arg_usize(args, 5, 400);
            tokio::task::spawn_blocking(move || {
                b.search_feed(&query, &mode, case_sensitive, whole_word, use_regex, limit)
            })
            .await
            .map_err(|e| e.to_string())
        }
        "parse_automation_results" => {
            let b = svc.bridge.clone();
            let people_json = arg_str(args, 0);
            let collect_hours = arg_bool(args, 1, true);
            let collect_points = arg_bool(args, 2, true);
            tokio::task::spawn_blocking(move || {
                b.parse_automation_results(&people_json, collect_hours, collect_points)
            })
            .await
            .map_err(|e| e.to_string())
        }
        "install_bridge" => {
            let b = svc.bridge.clone();
            tokio::task::spawn_blocking(move || b.install_bridge())
                .await
                .map_err(|e| e.to_string())
        }
        "restart_game" => {
            let b = svc.bridge.clone();
            tokio::task::spawn_blocking(move || b.restart_game())
                .await
                .map_err(|e| e.to_string())
        }
        "send_command" => {
            let b = svc.bridge.clone();
            let cmd = arg_str(args, 0);
            tokio::task::spawn_blocking(move || b.send_command(&cmd))
                .await
                .map_err(|e| e.to_string())
        }
        "inject_bridge" => {
            let b = svc.bridge.clone();
            tokio::task::spawn_blocking(move || b.inject_bridge())
                .await
                .map_err(|e| e.to_string())
        }
        "clear_feed" => Ok(svc.bridge.clear_feed()),
        "get_automation_output" => Ok(svc.bridge.get_automation_output()),
        "clear_automation_output" => Ok(svc.bridge.clear_automation_output()),
        "google_status" => Ok(svc.google.get_status_async().await),
        "google_sign_in" => svc.google.sign_in().await,
        "google_sign_out" => Ok(svc.google.sign_out()),
        "rating_read" => svc.google.read_rating().await,
        "rating_undo_status" => Ok(svc.google.get_undo_status()),
        "rating_undo_fill" => svc.google.undo_last_fill(&arg_str(args, 0)).await,
        "rating_undo_delete" => svc.google.delete_undo_action(&arg_str(args, 0), &arg_str(args, 1)),
        "rating_apply_results" => svc.google.apply_automation_results(&arg_str(args, 0)).await,
        "rating_sync_results" => svc.google.apply_discipline_results(&arg_str(args, 0)).await,
        "day_report_default_date" => Ok(svc.google.get_default_report_date()),
        "finalize_day_report" => {
            let date_arg = arg_str(args, 1);
            let date_opt = if date_arg.trim().is_empty() { None } else { Some(date_arg.as_str()) };
            svc.google.finalize_day_report(&arg_str(args, 0), date_opt).await
        }
        "copy_day_report" => {
            let date_arg = arg_str(args, 0);
            let date_opt = if date_arg.trim().is_empty() { None } else { Some(date_arg.as_str()) };
            let prepared = svc.google.prepare_daily_report_for_copy(date_opt).await?;
            let text = prepared
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "Не удалось сформировать текст итогов.".to_string())?;
            win32::set_clipboard_text(text)?;
            Ok(json!({
                "ok": true,
                "date": prepared.get("date").cloned().unwrap_or(Value::Null),
                "dateIso": prepared.get("dateIso").cloned().unwrap_or(Value::Null),
                "warnings": prepared.get("warnings").cloned().unwrap_or_else(|| json!([])),
                "degraded": prepared.get("degraded").and_then(|v| v.as_bool()).unwrap_or(false),
            }))
        }
        "work_plan_calculate" => {
            let date_arg = arg_str(args, 1);
            svc.google.calculate_work_plan(&arg_str(args, 0), Some(&date_arg)).await
        }
        "copy_plain_text" => {
            let text = arg_str(args, 0);
            if text.trim().is_empty() {
                return Err("Пустой текст для копирования.".to_string());
            }
            win32::set_clipboard_text(&text)?;
            Ok(json!({ "ok": true }))
        }
        "table_config_get" => Ok(svc.google.get_table_visual_config()),
        "table_config_save" => svc.google.save_table_visual_config(&arg_str(args, 0)),
        "table_sheets_list" => svc.google.get_spreadsheet_sheets().await,
        "table_sheet_read" => {
            svc.google
                .read_visual_sheet(&arg_str(args, 0), arg_usize(args, 1, 250), arg_usize(args, 2, 45))
                .await
        }
        "table_sheets_read_all" => {
            let prio = arg_str(args, 0);
            let prio_opt = if prio.trim().is_empty() { None } else { Some(prio.as_str()) };
            svc.google
                .read_all_visual_sheets(prio_opt, arg_usize(args, 1, 250), arg_usize(args, 2, 45))
                .await
        }
        "check_app_update" => serde_json::to_value(svc.updater.check_for_update().await).map_err(|e| e.to_string()),
        "prepare_app_update" => serde_json::to_value(svc.updater.prepare_update().await).map_err(|e| e.to_string()),
        "app_update_status" => serde_json::to_value(svc.updater.get_status()).map_err(|e| e.to_string()),
        "apply_app_update" => {
            let started = svc.updater.apply_update();
            if started {
                let _ = proxy.send_event(UserEvent::ShutdownAfterUpdate);
            }
            Ok(Value::Bool(started))
        }
        "check_config_update" => serde_json::to_value(svc.config_update.check_for_config_update(arg_bool(args, 0, false)).await)
            .map_err(|e| e.to_string()),
        "config_update_status" => serde_json::to_value(svc.config_update.get_status()).map_err(|e| e.to_string()),
        "apply_config_update" => svc.config_update.apply_config_update(),
        "dismiss_config_update" => serde_json::to_value(svc.config_update.dismiss_config_update()).map_err(|e| e.to_string()),
        other => Err(format!("Unknown API method: {other}")),
    }
}
