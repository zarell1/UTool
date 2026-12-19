use crate::assets;
use crate::paths::{self, AppPaths};
use crate::win32;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration as ChronoDuration, FixedOffset, NaiveDate, Utc};
use rand::RngCore;
use regex::Regex;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio::task::JoinSet;
use uuid::Uuid;

fn client_id() -> String {
    option_env!("UTOOL_GOOGLE_CLIENT_ID")
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.to_string())
        .or_else(|| {
            std::env::var("UTOOL_GOOGLE_CLIENT_ID")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_default()
}

fn spreadsheet_id() -> String {
    option_env!("UTOOL_SPREADSHEET_ID")
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.to_string())
        .or_else(|| {
            std::env::var("UTOOL_SPREADSHEET_ID")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_default()
}

fn client_secret() -> String {
    option_env!("UTOOL_GOOGLE_CLIENT_SECRET")
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.to_string())
        .or_else(|| {
            std::env::var("UTOOL_GOOGLE_CLIENT_SECRET")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .unwrap_or_default()
}
const SCOPE: &str = "https://www.googleapis.com/auth/spreadsheets";
const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const DPAPI_ENTROPY: &[u8] = b"UTool.Google.v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TokenState {
    access_token: String,
    refresh_token: String,
    expires_at: DateTime<Utc>,
    #[serde(default)]
    scope: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UndoAction {
    id: String,
    created_at: DateTime<Utc>,
    label: String,
    cells: Vec<UndoCell>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UndoCell {
    range: String,
    value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
}

#[derive(Clone, Debug)]
struct RatingColumnMap {
    rank_col: usize,
    nick_col: usize,
    steam_col: usize,
    warns_col: usize,
    reprimands_col: usize,
    marker_col: usize,
    yesterday_col: usize,
    today_col: usize,
}

impl Default for RatingColumnMap {
    fn default() -> Self {
        Self {
            rank_col: 1,
            nick_col: 2,
            steam_col: 3,
            warns_col: 5,
            reprimands_col: 6,
            marker_col: 12,
            yesterday_col: 13,
            today_col: 14,
        }
    }
}

#[derive(Clone, Debug)]
struct RatingSlot {
    hours_row: usize,
    points_row: Option<usize>,
    yesterday_col: usize,
    today_col: usize,
}

#[derive(Clone, Debug)]
struct SmartRosterEntry {
    row: usize,
    section: String,
    rank: String,
    nickname: String,
    steam_id: String,
    warns: String,
    reprimands: String,
    slot: RatingSlot,
}

struct SheetsMutable {
    tokens: Option<TokenState>,
    daily_report: Option<String>,
    daily_report_date: Option<NaiveDate>,
    last_rating_fill_date: Option<NaiveDate>,
}

pub struct GoogleSheetsService {
    paths: AppPaths,
    http: Client,
    refresh_lock: AsyncMutex<()>,
    state: StdMutex<SheetsMutable>,
}

fn is_visual_config_empty(val: &Value) -> bool {
    let Some(obj) = val.as_object() else { return true };
    if let Some(sheets) = obj.get("sheets").and_then(|v| v.as_object()) {
        for sheet in sheets.values() {
            let Some(so) = sheet.as_object() else { continue };
            for key in ["sources", "targets", "sections", "blocks"] {
                if so.get(key).and_then(|v| v.as_array()).map_or(false, |a| !a.is_empty()) {
                    return false;
                }
            }
        }
    }
    for key in ["sections", "manualBlocks"] {
        if obj.get(key).and_then(|v| v.as_array()).map_or(false, |a| !a.is_empty()) {
            return false;
        }
    }
    true
}

fn build_default_visual_config(sheet_id: &str) -> Value {
    let mut cfg = serde_json::from_str::<Value>(assets::DEFAULT_TABLE_CONFIG)
        .ok()
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({ "sheets": {} }));
    if let Some(obj) = cfg.as_object_mut() {
        obj.remove("signature");
        obj.insert("spreadsheetId".to_string(), Value::String(sheet_id.to_string()));
    }
    cfg
}

#[derive(Clone, Default)]
struct CommonGridCell {
    formatted: String,
    has_validation: bool,
    validation_options: Vec<String>,
    has_text_format: bool,
}

fn match_dropdown_option(options: &[String], count: i64) -> Option<String> {
    let target = format!("{count}/3");
    for raw in options {
        let norm = raw
            .trim()
            .trim_start_matches(['\'', '`'])
            .replace(' ', "");
        if norm == target {
            return Some(raw.clone());
        }
    }
    None
}

impl GoogleSheetsService {
    pub fn new(paths: AppPaths) -> Self {
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        let tokens = load_tokens(&paths.token_file());
        Self {
            paths,
            http,
            refresh_lock: AsyncMutex::new(()),
            state: StdMutex::new(SheetsMutable {
                tokens,
                daily_report: None,
                daily_report_date: None,
                last_rating_fill_date: None,
            }),
        }
    }

    fn has_persistent_session(&self) -> bool {
        let st = self.state.lock().unwrap();
        matches!(&st.tokens, Some(t) if !t.refresh_token.trim().is_empty() && t.scope == SCOPE)
    }

    pub fn get_status_sync(&self) -> Value {
        let connected = self.has_persistent_session();
        let msg = if connected {
            "Сессия сохранена. Доступ к таблице ещё не проверен."
        } else {
            "Сессия не настроена. Нажмите «Войти»."
        };
        build_status(connected, false, false, msg)
    }

    pub async fn get_status_async(&self) -> Value {
        if !self.has_persistent_session() {
            return build_status(false, false, false, "Войдите в Google-аккаунт.");
        }
        let token = match self.get_access_token().await {
            Ok(t) => t,
            Err(err) => {
                let connected = self.has_persistent_session();
                return build_status(connected, false, connected, &err);
            }
        };

        let sheet_id = spreadsheet_id();
        let url = format!("https://sheets.googleapis.com/v4/spreadsheets/{sheet_id}?fields=spreadsheetId");
        let resp = match self.http.get(&url).bearer_auth(&token).send().await {
            Ok(r) => r,
            Err(err) => {
                return build_status(true, false, false, &format!("Сессия сохранена, но Google сейчас недоступен: {err}"));
            }
        };
        if resp.status().is_success() {
            build_status(true, true, true, "Доступ к таблице подтверждён.")
        } else if resp.status() == StatusCode::FORBIDDEN {
            build_status(true, false, true, "Сессия сохранена, но у аккаунта нет доступа к таблице.")
        } else if resp.status() == StatusCode::NOT_FOUND {
            build_status(true, false, true, "Сессия сохранена, но Google-таблица не найдена.")
        } else {
            build_status(true, false, true, &format!("Google вернул ошибку HTTP {}. Сессия сохранена.", resp.status().as_u16()))
        }
    }

    pub async fn sign_in(&self) -> Result<Value, String> {
        let cid = client_id();
        if cid.is_empty() || client_secret().is_empty() {
            return Err("В этой сборке не настроены параметры Google OAuth.".to_string());
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| "Не удалось открыть локальный OAuth-порт. Повторите попытку входа.".to_string())?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Не удалось получить порт OAuth: {e}"))?
            .port();
        let local_callback = format!("http://127.0.0.1:{port}/");

        let state_token = random_base64url(32);
        let code_verifier = random_base64url(64);
        let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));

        let mut auth_url = url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").unwrap();
        auth_url
            .query_pairs_mut()
            .append_pair("client_id", &cid)
            .append_pair("redirect_uri", &local_callback)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPE)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent select_account")
            .append_pair("code_challenge", &code_challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state_token);

        win32::shell_open(auth_url.as_str(), None, None)?;

        let (mut stream, _) = tokio::time::timeout(std::time::Duration::from_secs(180), listener.accept())
            .await
            .map_err(|_| "Время ожидания входа истекло.".to_string())?
            .map_err(|e| format!("Ошибка локального OAuth-сервера: {e}"))?;

        let mut buf = vec![0u8; 8192];
        let n = stream.read(&mut buf).await.unwrap_or(0);
        let req_str = String::from_utf8_lossy(&buf[..n]);
        let path_part = req_str
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        let full_url = url::Url::parse(&format!("http://127.0.0.1:{port}{path_part}"))
            .map_err(|_| "Некорректный ответ OAuth.".to_string())?;
        let params: HashMap<String, String> = full_url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        let body_text = if params.contains_key("error") {
            "Авторизация отменена."
        } else {
            "Авторизация завершена. Можно закрыть вкладку."
        };
        let html = format!(
            "<!doctype html><meta charset=utf-8><title>UTool</title><body style='background:#111;color:#eee;font:16px sans-serif;padding:40px'>{body_text}</body>"
        );
        let http_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        let _ = stream.write_all(http_resp.as_bytes()).await;
        let _ = stream.shutdown().await;

        if let Some(err) = params.get("error") {
            return Err(format!("Google отклонил авторизацию: {err}"));
        }
        if params.get("state").map(String::as_str) != Some(state_token.as_str()) {
            return Err("Проверка безопасности OAuth не пройдена.".to_string());
        }
        let code = params.get("code").map(|s| s.trim()).unwrap_or("");
        if code.is_empty() {
            return Err("Google не вернул код авторизации.".to_string());
        }

        let tokens = self
            .exchange_authorization_code(code, &code_verifier, &local_callback)
            .await?;
        save_tokens(&self.paths.token_file(), &tokens)?;
        {
            let mut st = self.state.lock().unwrap();
            st.tokens = Some(tokens);
        }
        Ok(self.get_status_async().await)
    }

    pub fn sign_out(&self) -> Value {
        {
            let mut st = self.state.lock().unwrap();
            st.daily_report = None;
            st.daily_report_date = None;
            st.last_rating_fill_date = None;
            st.tokens = None;
        }
        let _ = fs::remove_file(self.paths.token_file());
        self.get_status_sync()
    }

    pub async fn read_rating(&self) -> Result<Value, String> {
        let rows = self.read_rows("'Рейтинг'!A1:Z300").await?;
        let entries = parse_smart_rating_rows(&rows);
        let people: Vec<Value> = entries
            .into_iter()
            .map(|entry| {
                json!({
                    "row": entry.row,
                    "hoursRow": entry.slot.hours_row,
                    "pointsRow": entry.slot.points_row,
                    "section": entry.section,
                    "rank": entry.rank,
                    "nickname": entry.nickname,
                    "steamId": entry.steam_id,
                    "warns": entry.warns,
                    "reprimands": entry.reprimands,
                    "yesterday": cell(&rows, entry.slot.hours_row.saturating_sub(1), entry.slot.yesterday_col),
                    "today": cell(&rows, entry.slot.hours_row.saturating_sub(1), entry.slot.today_col),
                })
            })
            .collect();
        let count = people.len();
        Ok(json!({ "connected": true, "people": people, "count": count }))
    }

    pub fn get_undo_status(&self) -> Value {
        let history = self.load_undo_history();
        let actions: Vec<Value> = history
            .iter()
            .map(|a| {
                let mut hours_count = 0usize;
                let mut points_count = 0usize;
                let mut raw_count = 0usize;
                let mut has_common = false;
                for c in &a.cells {
                    if is_common_discipline_range(&c.range) {
                        has_common = true;
                    }
                    match infer_undo_cell_kind(c) {
                        "hours" => hours_count += 1,
                        "points" => points_count += 1,
                        _ => raw_count += 1,
                    }
                }
                let category = if has_common { "discipline" } else { "rating" };
                json!({
                    "id": a.id,
                    "createdAt": a.created_at,
                    "label": a.label,
                    "cellCount": a.cells.len(),
                    "hoursCount": hours_count,
                    "pointsCount": points_count,
                    "rawCount": raw_count,
                    "category": category,
                })
            })
            .collect();
        json!({ "available": !actions.is_empty(), "actions": actions })
    }

    pub fn delete_undo_action(&self, action_id: &str, confirmation: &str) -> Result<Value, String> {
        if !confirmation.trim().eq_ignore_ascii_case("удалить")
            && confirmation.trim().to_lowercase() != "удалить"
        {
            return Err("Для удаления введите слово «удалить».".to_string());
        }
        if action_id.trim().is_empty() {
            return Err("Не выбрано действие для удаления.".to_string());
        }
        let mut history = self.load_undo_history();
        let prev_len = history.len();
        history.retain(|a| a.id != action_id);
        if history.len() == prev_len {
            return Err("Выбранное действие уже отсутствует в истории.".to_string());
        }
        self.save_undo_history(&history)?;
        Ok(self.get_undo_status())
    }

    pub async fn apply_automation_results(&self, payload_json: &str) -> Result<Value, String> {
        {
            let mut st = self.state.lock().unwrap();
            st.daily_report = None;
            st.daily_report_date = None;
            st.last_rating_fill_date = None;
        }
        let report_day = moscow_yesterday();
        let payload: Value = serde_json::from_str(payload_json)
            .map_err(|_| "Некорректные результаты автоматизации.".to_string())?;
        let items = payload
            .as_array()
            .ok_or_else(|| "Некорректные результаты автоматизации.".to_string())?;

        let rows = self.read_rows("'Рейтинг'!A1:Z300").await?;
        let slots: HashMap<usize, RatingSlot> = parse_smart_rating_rows(&rows)
            .into_iter()
            .map(|e| (e.row, e.slot))
            .collect();

        let mut carry_updates = Vec::<Value>::new();
        let mut updates = Vec::<Value>::new();
        let mut format_targets = Vec::<(usize, usize, bool)>::new();
        let mut undo_map: HashMap<String, UndoCell> = HashMap::new();

        let (collect_hours, collect_points) = self.read_visual_collection_flags();
        for item in items {
            let row = item.get("row").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let Some(slot) = slots.get(&row) else { continue };
            let y_col_let = column_to_letters(slot.yesterday_col + 1);
            let t_col_let = column_to_letters(slot.today_col + 1);

            if collect_hours {
                let hours_text = item.get("hours").and_then(|v| v.as_str()).unwrap_or("").trim();
                if !hours_text.is_empty() {
                    let y_range = format!("'Рейтинг'!{y_col_let}{}", slot.hours_row);
                    let carry_src = cell(&rows, slot.hours_row - 1, slot.today_col);
                    undo_map.entry(y_range.clone()).or_insert(UndoCell {
                        range: y_range.clone(),
                        value: cell(&rows, slot.hours_row - 1, slot.yesterday_col),
                        kind: Some("hours".to_string()),
                    });
                    carry_updates.push(value_update(&y_range, duration_value(&carry_src)?));
                    format_targets.push((slot.hours_row, slot.yesterday_col, true));

                    let t_range = format!("'Рейтинг'!{t_col_let}{}", slot.hours_row);
                    undo_map.entry(t_range.clone()).or_insert(UndoCell {
                        range: t_range.clone(),
                        value: cell(&rows, slot.hours_row - 1, slot.today_col),
                        kind: Some("hours".to_string()),
                    });
                    updates.push(value_update(&t_range, duration_value(hours_text)?));
                    format_targets.push((slot.hours_row, slot.today_col, true));
                }
            }

            if collect_points {
                if let Some(points_row) = slot.points_row {
                    let y_range = format!("'Рейтинг'!{y_col_let}{points_row}");
                    let carry_src = cell(&rows, points_row - 1, slot.today_col);
                    undo_map.entry(y_range.clone()).or_insert(UndoCell {
                        range: y_range.clone(),
                        value: cell(&rows, points_row - 1, slot.yesterday_col),
                        kind: Some("points".to_string()),
                    });
                    carry_updates.push(value_update(&y_range, points_value(&carry_src)?));
                    format_targets.push((points_row, slot.yesterday_col, false));

                    let t_range = format!("'Рейтинг'!{t_col_let}{points_row}");
                    undo_map.entry(t_range.clone()).or_insert(UndoCell {
                        range: t_range.clone(),
                        value: cell(&rows, points_row - 1, slot.today_col),
                        kind: Some("points".to_string()),
                    });
                    let pts = item.get("totalPoints").and_then(|v| v.as_i64()).unwrap_or(0);
                    updates.push(value_update(&t_range, Value::from(pts)));
                    format_targets.push((points_row, slot.today_col, false));
                }
            }
        }

        let mut all_updates = carry_updates;
        all_updates.extend(updates);

        let undo_action = UndoAction {
            id: Uuid::new_v4().simple().to_string(),
            created_at: Utc::now(),
            label: "Заполнение рейтинга".to_string(),
            cells: undo_map.into_values().collect(),
        };
        let undo_file = self.paths.undo_file();
        let pending_file = undo_file.with_extension("json.pending");
        if let Ok(json_str) = serde_json::to_string(&undo_action) {
            let _ = paths::write_atomic_str(&pending_file, &json_str);
        }

        let res = async {
            if !format_targets.is_empty() {
                self.apply_rating_cell_formats(&format_targets).await?;
            }
            self.apply_value_updates(&all_updates, "RAW").await?;
            Ok::<(), String>(())
        }
        .await;
        let _ = fs::remove_file(&pending_file);
        res?;

        {
            let mut st = self.state.lock().unwrap();
            st.last_rating_fill_date = Some(report_day);
        }
        let mut history = self.load_undo_history();
        history.insert(0, undo_action);
        history.truncate(20);
        self.save_undo_history(&history)?;
        self.read_rating().await
    }

    pub async fn apply_discipline_results(&self, payload_json: &str) -> Result<Value, String> {
        let payload: Value = serde_json::from_str(payload_json)
            .map_err(|_| "Некорректные результаты автоматизации.".to_string())?;
        let items = payload
            .as_array()
            .ok_or_else(|| "Некорректные результаты автоматизации.".to_string())?;

        let (sheet_id, rows, grid) = self.read_common_grid().await?;
        let (row_by_steam, duplicates) = index_common_roster_rows(&rows);
        if !duplicates.is_empty() {
            return Err(format!(
                "Повторяющиеся SteamID в «Общей таблице»: {}. Таблица не изменена.",
                duplicates.join(", ")
            ));
        }

        let mut cell_updates = Vec::<(usize, usize, String, bool, bool)>::new();
        let mut undo_cells = Vec::<UndoCell>::new();
        let mut missing = Vec::<String>::new();
        let mut invalid = Vec::<String>::new();
        let mut sample_diag: Option<String> = None;

        for item in items {
            let steam_id = item.get("steamId").and_then(|v| v.as_str()).unwrap_or("").trim();
            let nick = item.get("nickname").and_then(|v| v.as_str()).unwrap_or("").trim();
            let label = if nick.is_empty() { steam_id } else { nick };
            let Some(&(row1, warns_col, reprimands_col)) = row_by_steam.get(&steam_id.to_ascii_uppercase()) else {
                missing.push(label.to_string());
                continue;
            };
            let Some(warns) = try_discipline_count(item, "warns") else {
                invalid.push(label.to_string());
                continue;
            };
            let Some(reprimands) = try_discipline_count(item, "reprimands") else {
                invalid.push(label.to_string());
                continue;
            };

            let w_range = format!("'Общая таблица'!{}{row1}", column_to_letters(warns_col + 1));
            let r_range = format!("'Общая таблица'!{}{row1}", column_to_letters(reprimands_col + 1));
            let default_cell = CommonGridCell::default();
            let w_meta = grid.get(row1 - 1).and_then(|r| r.get(warns_col)).unwrap_or(&default_cell);
            let r_meta = grid.get(row1 - 1).and_then(|r| r.get(reprimands_col)).unwrap_or(&default_cell);

            let w_val = match_dropdown_option(&w_meta.validation_options, warns)
                .unwrap_or_else(|| format!("{warns}/3"));
            let r_val = match_dropdown_option(&r_meta.validation_options, reprimands)
                .unwrap_or_else(|| format!("{reprimands}/3"));

            if sample_diag.is_none() {
                sample_diag = Some(format!(
                    "has_validation={}, options={:?}, has_text_format={}",
                    w_meta.has_validation, w_meta.validation_options, w_meta.has_text_format
                ));
            }

            undo_cells.push(UndoCell {
                range: w_range,
                value: clean_discipline_text(&w_meta.formatted),
                kind: Some("raw".to_string()),
            });
            undo_cells.push(UndoCell {
                range: r_range,
                value: clean_discipline_text(&r_meta.formatted),
                kind: Some("raw".to_string()),
            });
            cell_updates.push((row1, warns_col, w_val, w_meta.has_validation, w_meta.has_text_format));
            cell_updates.push((row1, reprimands_col, r_val, r_meta.has_validation, r_meta.has_text_format));
        }

        if !missing.is_empty() {
            return Err(format!("Не найдены в «Общей таблице»: {}. Таблица не изменена.", missing.join(", ")));
        }
        if !invalid.is_empty() {
            return Err(format!("Некорректные варны/преды (ожидается 0-3): {}. Таблица не изменена.", invalid.join(", ")));
        }
        if cell_updates.is_empty() {
            return Err("Нет распознанных данных для записи.".to_string());
        }

        let diag_line = format!(
            "count_written={}, {}",
            cell_updates.len(),
            sample_diag.unwrap_or_else(|| "no_sample".to_string())
        );
        paths::append_log_line(&self.paths.logs.join("discipline.log"), &diag_line);

        self.apply_common_cell_updates(sheet_id, &cell_updates).await?;

        let undo_action = UndoAction {
            id: Uuid::new_v4().simple().to_string(),
            created_at: Utc::now(),
            label: "Сверка варнов и предов".to_string(),
            cells: undo_cells,
        };
        let mut history = self.load_undo_history();
        history.insert(0, undo_action);
        history.truncate(20);
        self.save_undo_history(&history)?;
        self.read_rating().await
    }

    pub async fn undo_last_fill(&self, action_id: &str) -> Result<Value, String> {
        let mut history = self.load_undo_history();
        let idx = if action_id.trim().is_empty() {
            0
        } else {
            history
                .iter()
                .position(|a| a.id == action_id)
                .ok_or_else(|| "Выбранное заполнение больше недоступно для отмены.".to_string())?
        };
        if history.is_empty() {
            return Err("Выбранное заполнение больше недоступно для отмены.".to_string());
        }
        let action = history.get(idx).unwrap().clone();
        let undo_cells: Vec<UndoCell> = action
            .cells
            .into_iter()
            .filter(|c| is_rating_cell_range(&c.range) || is_common_discipline_range(&c.range))
            .collect();
        if undo_cells.is_empty() {
            return Err("Снимок последнего заполнения повреждён.".to_string());
        }

        let mut format_targets = Vec::<(usize, usize, bool)>::new();
        let mut rating_updates = Vec::new();
        let mut common_updates = Vec::<(usize, usize, String, bool, bool)>::new();
        for c in &undo_cells {
            if is_common_discipline_range(&c.range) {
                if let (Some(row1), Some(col0)) = (extract_row_number(&c.range), extract_col_index(&c.range)) {
                    common_updates.push((row1, col0, clean_discipline_text(&c.value), true, false));
                }
            } else {
                let kind = infer_undo_cell_kind(c);
                if is_rating_cell_range(&c.range) && matches!(kind, "hours" | "points") {
                    if let (Some(row1), Some(col0)) = (extract_row_number(&c.range), extract_col_index(&c.range)) {
                        format_targets.push((row1, col0, kind == "hours"));
                    }
                }
                rating_updates.push(value_update(&c.range, restore_value_with_kind(c, kind)?));
            }
        }
        if !format_targets.is_empty() {
            self.apply_rating_cell_formats(&format_targets).await?;
        }
        if !rating_updates.is_empty() {
            self.apply_value_updates(&rating_updates, "RAW").await?;
        }
        if !common_updates.is_empty() {
            let token = self.get_access_token().await?;
            let meta = self.get_spreadsheet_sheets_json(&token).await?;
            let sheet_id = meta
                .get("sheets")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter().find(|s| s.get("title").and_then(|t| t.as_str()) == Some("Общая таблица"))
                })
                .and_then(|s| s.get("sheetId").and_then(|id| id.as_i64()))
                .ok_or_else(|| "В таблице не найден лист «Общая таблица».".to_string())?;
            self.apply_common_cell_updates(sheet_id, &common_updates).await?;
        }

        history.retain(|a| a.id != action.id);
        self.save_undo_history(&history)?;
        self.read_rating().await
    }

    pub async fn finalize_day_report(&self, results_json: &str) -> Result<Value, String> {
        let report_day = moscow_yesterday();
        {
            let st = self.state.lock().unwrap();
            if st.last_rating_fill_date != Some(report_day) {
                return Err("Нет заполнения за текущий отчётный день. Старые игровые данные использовать нельзя.".to_string());
            }
        }
        let token = self.get_access_token().await?;
        let results: Value = serde_json::from_str(results_json)
            .map_err(|e| format!("Некорректный JSON отчёта: {e}"))?;
        let body = json!({
            "results": results,
            "date": report_day.format("%Y-%m-%d").to_string()
        });
        let resp = self
            .http
            .post("https://vps28282.mnogoweb.in/v1/finalize")
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Сервис итогов недоступен: {e}"))?;
        let status = resp.status();
        let json_val: Value = resp
            .json()
            .await
            .map_err(|e| format!("Некорректный ответ сервиса итогов: {e}"))?;
        if !status.is_success() {
            let err_msg = json_val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("Сервис итогов недоступен.");
            return Err(err_msg.to_string());
        }
        let text = json_val.get("text").and_then(|v| v.as_str()).unwrap_or("");
        if text.trim().is_empty() {
            return Err("Сервис вернул пустые итоги.".to_string());
        }
        let date_str = json_val.get("date").and_then(|v| v.as_str()).unwrap_or("");
        let day = NaiveDate::parse_from_str(date_str, "%Y-%m-%d")
            .map_err(|_| "Некорректная дата в ответе сервиса итогов.".to_string())?;
        let already = json_val.get("alreadyProcessed").and_then(|v| v.as_bool()).unwrap_or(false);
        {
            let mut st = self.state.lock().unwrap();
            st.daily_report = Some(text.to_string());
            st.daily_report_date = Some(day);
        }
        Ok(json!({
            "ready": true,
            "date": day.format("%d.%m").to_string(),
            "alreadyProcessed": already
        }))
    }

    pub fn get_daily_report_for_copy(&self) -> Result<String, String> {
        let yesterday = moscow_yesterday();
        let st = self.state.lock().unwrap();
        if st.daily_report.is_none() || st.daily_report_date != Some(yesterday) {
            return Err("Сначала завершите заполнение рейтинга за вчера по Москве.".to_string());
        }
        Ok(st.daily_report.clone().unwrap())
    }

    pub fn get_table_visual_config(&self) -> Value {
        let path = self.paths.visual_config_file();
        let sheet_id = spreadsheet_id();
        let parsed = if path.is_file() {
            fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .filter(|v| v.is_object())
        } else {
            None
        };

        let mut cfg = match parsed {
            Some(v) if !is_visual_config_empty(&v) => v,
            _ => {
                let default_cfg = build_default_visual_config(&sheet_id);
                if !is_visual_config_empty(&default_cfg) {
                    if let Ok(pretty) = serde_json::to_string_pretty(&default_cfg) {
                        let _ = paths::write_atomic_str(&path, &pretty);
                    }
                }
                default_cfg
            }
        };

        if let Some(obj) = cfg.as_object_mut() {
            let needs_sid = obj
                .get("spreadsheetId")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().is_empty())
                .unwrap_or(true);
            if needs_sid && !sheet_id.is_empty() {
                obj.insert("spreadsheetId".to_string(), Value::String(sheet_id));
            }
        }
        cfg
    }

    pub fn save_table_visual_config(&self, config_json: &str) -> Result<Value, String> {
        if config_json.trim().is_empty() {
            return Err("Пустая конфигурация таблицы.".to_string());
        }
        let mut parsed: Value = serde_json::from_str(config_json)
            .map_err(|e| format!("Некорректный формат конфигурации таблицы: {e}"))?;
        let Some(obj) = parsed.as_object_mut() else {
            return Err("Некорректный формат конфигурации таблицы.".to_string());
        };
        obj.remove("signature");
        let sheet_id = spreadsheet_id();
        let needs_sid = obj
            .get("spreadsheetId")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true);
        if needs_sid && !sheet_id.is_empty() {
            obj.insert("spreadsheetId".to_string(), Value::String(sheet_id));
        }
        let pretty = serde_json::to_string_pretty(&parsed)
            .map_err(|e| format!("Ошибка сериализации конфигурации: {e}"))?;
        paths::write_atomic_str(&self.paths.visual_config_file(), &pretty)?;
        Ok(json!({ "ok": true }))
    }

    pub async fn get_spreadsheet_sheets(&self) -> Result<Value, String> {
        let token = self.get_access_token().await?;
        self.get_spreadsheet_sheets_json(&token).await
    }

    async fn get_spreadsheet_sheets_json(&self, token: &str) -> Result<Value, String> {
        let sid = spreadsheet_id();
        let url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{sid}?fields=spreadsheetId,properties.title,sheets.properties(sheetId,title,gridProperties(rowCount,columnCount))"
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| format!("Ошибка запроса к Google Таблице: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        ensure_spreadsheet_response(status, body.clone(), None)?;
        let root: Value = serde_json::from_str(&body)
            .map_err(|e| format!("Ошибка разбора ответа Google Таблиц: {e}"))?;
        let title = root
            .pointer("/properties/title")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let mut sheets = Vec::new();
        if let Some(arr) = root.get("sheets").and_then(|v| v.as_array()) {
            for s in arr {
                let Some(sp) = s.get("properties") else { continue };
                let sheet_title = sp.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let sheet_id = sp.get("sheetId").and_then(|v| v.as_i64()).unwrap_or(0);
                let total_rows = sp.pointer("/gridProperties/rowCount").and_then(|v| v.as_u64()).unwrap_or(1000);
                let total_cols = sp.pointer("/gridProperties/columnCount").and_then(|v| v.as_u64()).unwrap_or(26);
                sheets.push(json!({
                    "sheetId": sheet_id,
                    "title": sheet_title,
                    "rowCount": total_rows,
                    "columnCount": total_cols,
                }));
            }
        }
        Ok(json!({
            "spreadsheetId": sid,
            "title": title,
            "sheets": sheets
        }))
    }

    pub async fn read_all_visual_sheets(
        &self,
        priority_sheet: Option<&str>,
        max_rows: usize,
        max_cols: usize,
    ) -> Result<Value, String> {
        let token = self.get_access_token().await?;
        let meta = self.get_spreadsheet_sheets_json(&token).await?;
        let sheets_list = meta
            .get("sheets")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let prio = priority_sheet
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Рейтинг")
            .to_lowercase();
        let mut ordered = sheets_list.clone();
        ordered.sort_by_key(|s| {
            let t = s.get("title").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            if t == prio { 0 } else { 1 }
        });

        let gate = Arc::new(Semaphore::new(4));
        let mut join_set = JoinSet::new();

        for sheet_meta in ordered {
            let title = sheet_meta.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if title.trim().is_empty() {
                continue;
            }
            let meta_rows = sheet_meta.get("rowCount").and_then(|v| v.as_u64()).unwrap_or(max_rows as u64) as usize;
            let meta_cols = sheet_meta.get("columnCount").and_then(|v| v.as_u64()).unwrap_or(max_cols as u64) as usize;
            let req_rows = max_rows.clamp(1, 250).min(meta_rows.max(1));
            let req_cols = max_cols.clamp(1, 45).min(meta_cols.max(1));

            let http = self.http.clone();
            let token_cl = token.clone();
            let gate_cl = gate.clone();

            join_set.spawn(async move {
                let _permit = gate_cl.acquire().await;
                let res = read_visual_sheet_core(&http, &token_cl, &title, req_rows, req_cols).await;
                (title, res)
            });
        }

        let mut sheet_data = Map::new();
        let mut errors = Map::new();
        while let Some(joined) = join_set.join_next().await {
            if let Ok((title, res)) = joined {
                match res {
                    Ok(data) => {
                        let actual = data
                            .get("sheetTitle")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&title)
                            .to_string();
                        sheet_data.insert(actual, data);
                    }
                    Err(err) => {
                        errors.insert(title, Value::String(err));
                    }
                }
            }
        }

        Ok(json!({
            "spreadsheetId": spreadsheet_id(),
            "title": meta.get("title").cloned().unwrap_or(Value::String(String::new())),
            "sheets": sheets_list,
            "sheetData": Value::Object(sheet_data),
            "errors": Value::Object(errors),
        }))
    }

    pub async fn read_visual_sheet(
        &self,
        sheet_title: &str,
        max_rows: usize,
        max_cols: usize,
    ) -> Result<Value, String> {
        let token = self.get_access_token().await?;
        read_visual_sheet_core(&self.http, &token, sheet_title, max_rows, max_cols).await
    }

    async fn read_rows(&self, range: &str) -> Result<Vec<Vec<String>>, String> {
        let token = self.get_access_token().await?;
        let sid = spreadsheet_id();
        let url = format!(
            "https://sheets.googleapis.com/v4/spreadsheets/{sid}/values/{}",
            url::form_urlencoded::byte_serialize(range.as_bytes()).collect::<String>()
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("Ошибка чтения Google Таблицы: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        ensure_spreadsheet_response(status, body.clone(), Some(range))?;
        let doc: Value = serde_json::from_str(&body)
            .map_err(|e| format!("Ошибка JSON при чтении таблицы: {e}"))?;
        let mut rows = Vec::new();
        if let Some(vals) = doc.get("values").and_then(|v| v.as_array()) {
            for r in vals {
                let mut row_vec = Vec::new();
                if let Some(cells) = r.as_array() {
                    for c in cells {
                        let s = match c {
                            Value::String(s) => s.clone(),
                            Value::Null => String::new(),
                            other => other.to_string(),
                        };
                        row_vec.push(s);
                    }
                }
                rows.push(row_vec);
            }
        }
        Ok(rows)
    }

    async fn apply_value_updates(&self, updates: &[Value], value_input_option: &str) -> Result<(), String> {
        if updates.is_empty() {
            return Err("Нет распознанных данных для записи.".to_string());
        }
        let token = self.get_access_token().await?;
        let sid = spreadsheet_id();
        let url = format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}/values:batchUpdate");
        let body = json!({
            "valueInputOption": value_input_option,
            "data": updates
        });
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Ошибка записи в Google Таблицу: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        ensure_spreadsheet_response(status, text, None)
    }

    async fn apply_rating_cell_formats(&self, cells: &[(usize, usize, bool)]) -> Result<(), String> {
        let mut seen = HashSet::<(usize, usize, bool)>::new();
        let unique: Vec<(usize, usize, bool)> = cells
            .iter()
            .copied()
            .filter(|item| seen.insert(*item))
            .collect();
        if unique.is_empty() {
            return Ok(());
        }

        let token = self.get_access_token().await?;
        let meta = self.get_spreadsheet_sheets_json(&token).await?;
        let rating_id = meta
            .get("sheets")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter().find(|s| s.get("title").and_then(|t| t.as_str()) == Some("Рейтинг"))
            })
            .and_then(|s| s.get("sheetId").and_then(|id| id.as_i64()))
            .ok_or_else(|| "В таблице не найден лист «Рейтинг».".to_string())?;

        let requests: Vec<Value> = unique
            .into_iter()
            .map(|(row1, col0, is_hours)| {
                let fmt = if is_hours {
                    json!({ "type": "TIME", "pattern": "[h]:mm:ss" })
                } else {
                    json!({ "type": "NUMBER", "pattern": "0" })
                };
                json!({
                    "repeatCell": {
                        "range": {
                            "sheetId": rating_id,
                            "startRowIndex": row1.saturating_sub(1),
                            "endRowIndex": row1,
                            "startColumnIndex": col0,
                            "endColumnIndex": col0 + 1,
                        },
                        "cell": {
                            "userEnteredFormat": {
                                "numberFormat": fmt
                            }
                        },
                        "fields": "userEnteredFormat.numberFormat"
                    }
                })
            })
            .collect();
        let sid = spreadsheet_id();
        let url = format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}:batchUpdate");
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({ "requests": requests }))
            .send()
            .await
            .map_err(|e| format!("Ошибка форматирования ячеек рейтинга: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        ensure_spreadsheet_response(status, text, None)
    }

    async fn read_common_grid(&self) -> Result<(i64, Vec<Vec<String>>, Vec<Vec<CommonGridCell>>), String> {
        let token = self.get_access_token().await?;
        let sid = spreadsheet_id();
        let url = format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}");
        let resp = self
            .http
            .get(&url)
            .query(&[
                ("ranges", "'Общая таблица'!A1:Z300"),
                ("includeGridData", "true"),
                ("fields", "sheets(properties(sheetId,title),data.rowData.values(formattedValue,dataValidation,userEnteredFormat.numberFormat))"),
            ])
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("Ошибка чтения листа «Общая таблица»: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        ensure_spreadsheet_response(status, text.clone(), None)?;
        let root: Value = serde_json::from_str(&text)
            .map_err(|e| format!("Ошибка разбора данных «Общей таблицы»: {e}"))?;
        let sheet = root
            .pointer("/sheets/0")
            .ok_or_else(|| "В таблице не найден лист «Общая таблица».".to_string())?;
        let sheet_id = sheet
            .pointer("/properties/sheetId")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| "Не удалось определить sheetId листа «Общая таблица».".to_string())?;

        let mut rows = Vec::new();
        let mut grid = Vec::new();
        if let Some(row_data) = sheet.pointer("/data/0/rowData").and_then(|v| v.as_array()) {
            for r in row_data {
                let mut text_row = Vec::new();
                let mut meta_row = Vec::new();
                if let Some(vals) = r.get("values").and_then(|v| v.as_array()) {
                    for c in vals {
                        let formatted = c
                            .get("formattedValue")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let dv = c.get("dataValidation").filter(|v| v.is_object());
                        let has_validation = dv.is_some();
                        let validation_options = dv
                            .and_then(|d| d.pointer("/condition/values"))
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|item| item.get("userEnteredValue").and_then(|v| v.as_str()))
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        let has_text_format = c
                            .pointer("/userEnteredFormat/numberFormat/type")
                            .and_then(|v| v.as_str())
                            == Some("TEXT");
                        text_row.push(formatted.clone());
                        meta_row.push(CommonGridCell {
                            formatted,
                            has_validation,
                            validation_options,
                            has_text_format,
                        });
                    }
                }
                rows.push(text_row);
                grid.push(meta_row);
            }
        }
        Ok((sheet_id, rows, grid))
    }

    async fn apply_common_cell_updates(
        &self,
        sheet_id: i64,
        updates: &[(usize, usize, String, bool, bool)],
    ) -> Result<(), String> {
        if updates.is_empty() {
            return Err("Нет распознанных данных для записи.".to_string());
        }
        let token = self.get_access_token().await?;
        let requests: Vec<Value> = updates
            .iter()
            .map(|(row1, col0, val, has_validation, clear_text_format)| {
                let (cell_obj, fields) = if *has_validation && *clear_text_format {
                    // Clear previously forced TEXT format so native dropdown chip colors apply again.
                    (
                        json!({
                            "userEnteredValue": { "stringValue": val },
                            "userEnteredFormat": {}
                        }),
                        "userEnteredValue,userEnteredFormat.numberFormat",
                    )
                } else if *has_validation {
                    (
                        json!({
                            "userEnteredValue": { "stringValue": val }
                        }),
                        "userEnteredValue",
                    )
                } else {
                    (
                        json!({
                            "userEnteredValue": { "stringValue": val },
                            "userEnteredFormat": { "numberFormat": { "type": "TEXT" } }
                        }),
                        "userEnteredValue,userEnteredFormat.numberFormat",
                    )
                };
                json!({
                    "updateCells": {
                        "range": {
                            "sheetId": sheet_id,
                            "startRowIndex": row1.saturating_sub(1),
                            "endRowIndex": row1,
                            "startColumnIndex": col0,
                            "endColumnIndex": col0 + 1,
                        },
                        "rows": [{ "values": [cell_obj] }],
                        "fields": fields
                    }
                })
            })
            .collect();
        let sid = spreadsheet_id();
        let url = format!("https://sheets.googleapis.com/v4/spreadsheets/{sid}:batchUpdate");
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&token)
            .json(&json!({ "requests": requests }))
            .send()
            .await
            .map_err(|e| format!("Ошибка записи ячеек «Общей таблицы»: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        ensure_spreadsheet_response(status, text, None)
    }

    pub async fn get_access_token(&self) -> Result<String, String> {
        let _guard = self.refresh_lock.lock().await;
        let session = {
            let mut st = self.state.lock().unwrap();
            let Some(tok) = st.tokens.clone() else {
                return Err("Сначала войдите через Google.".to_string());
            };
            if tok.scope != SCOPE {
                st.tokens = None;
                drop(st);
                let _ = fs::remove_file(self.paths.token_file());
                return Err("Для новой таблицы требуется повторный вход в Google.".to_string());
            }
            if tok.refresh_token.trim().is_empty() {
                st.tokens = None;
                drop(st);
                let _ = fs::remove_file(self.paths.token_file());
                return Err("Старая сессия Google не поддерживает автопродление. Войдите ещё один раз.".to_string());
            }
            if tok.expires_at > Utc::now() + ChronoDuration::minutes(1) {
                return Ok(tok.access_token);
            }
            tok
        };

        let cid = client_id();
        let secret = client_secret();
        let resp = self
            .http
            .post(TOKEN_ENDPOINT)
            .form(&[
                ("client_id", cid.as_str()),
                ("client_secret", secret.as_str()),
                ("refresh_token", session.refresh_token.as_str()),
                ("grant_type", "refresh_token"),
            ])
            .send()
            .await
            .map_err(|e| format!("Не удалось продлить сессию Google: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let err = read_oauth_error(&body);
            if err == "invalid_grant" {
                self.sign_out();
                return Err("Google отозвал сессию или срок её действия истёк. Войдите снова.".to_string());
            }
            return Err(format!(
                "Не удалось продлить сессию Google (HTTP {}, {err}). Сессия сохранена; повторите позже.",
                status.as_u16()
            ));
        }

        let v: Value = serde_json::from_str(&body)
            .map_err(|e| format!("Ошибка разбора токена Google: {e}"))?;
        let access_token = v.get("access_token").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let expires_in = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(3600);
        let updated = TokenState {
            access_token: access_token.clone(),
            refresh_token: session.refresh_token,
            expires_at: Utc::now() + ChronoDuration::seconds(expires_in),
            scope: SCOPE.to_string(),
        };
        save_tokens(&self.paths.token_file(), &updated)?;
        {
            let mut st = self.state.lock().unwrap();
            st.tokens = Some(updated);
        }
        Ok(access_token)
    }

    async fn exchange_authorization_code(
        &self,
        code: &str,
        code_verifier: &str,
        redirect_uri: &str,
    ) -> Result<TokenState, String> {
        let cid = client_id();
        let secret = client_secret();
        let resp = self
            .http
            .post(TOKEN_ENDPOINT)
            .form(&[
                ("client_id", cid.as_str()),
                ("client_secret", secret.as_str()),
                ("code", code),
                ("code_verifier", code_verifier),
                ("redirect_uri", redirect_uri),
                ("grant_type", "authorization_code"),
            ])
            .send()
            .await
            .map_err(|e| format!("Ошибка обмена OAuth-кода: {e}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("Google не создал постоянную сессию: {}", read_oauth_error(&body)));
        }
        let root: Value = serde_json::from_str(&body)
            .map_err(|e| format!("Ошибка ответа OAuth: {e}"))?;
        let access_token = root.get("access_token").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let refresh_token = root.get("refresh_token").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let expires_in = root.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(3600);
        if access_token.trim().is_empty() {
            return Err("Google не вернул access token.".to_string());
        }
        if refresh_token.trim().is_empty() {
            return Err("Google не выдал токен автопродления. Отзовите доступ UTool в аккаунте Google и повторите вход.".to_string());
        }
        Ok(TokenState {
            access_token,
            refresh_token,
            expires_at: Utc::now() + ChronoDuration::seconds(expires_in),
            scope: SCOPE.to_string(),
        })
    }

    fn load_undo_history(&self) -> Vec<UndoAction> {
        let path = self.paths.undo_file();
        let Ok(raw) = fs::read_to_string(&path) else { return Vec::new() };
        serde_json::from_str::<Vec<UndoAction>>(&raw).unwrap_or_default()
    }

    fn save_undo_history(&self, history: &[UndoAction]) -> Result<(), String> {
        let path = self.paths.undo_file();
        if history.is_empty() {
            if path.is_file() {
                let _ = fs::remove_file(&path);
            }
            return Ok(());
        }
        let json = serde_json::to_string(history).map_err(|e| format!("Ошибка истории undo: {e}"))?;
        paths::write_atomic_str(&path, &json)
    }

    fn read_visual_collection_flags(&self) -> (bool, bool) {
        let cfg = self.get_table_visual_config();
        let Some(sheets) = cfg.get("sheets").and_then(|v| v.as_object()) else {
            return (true, true);
        };
        let entry = sheets.get("Рейтинг").filter(|v| v.is_object()).or_else(|| {
            sheets.values().find(|v| {
                v.as_object().map_or(false, |o| {
                    o.get("sources").and_then(|s| s.as_array()).map_or(false, |a| !a.is_empty())
                        || o.get("targets").and_then(|s| s.as_array()).map_or(false, |a| !a.is_empty())
                })
            })
        });
        let Some(entry) = entry else { return (true, true) };

        let mut has_hours = entry.get("collectHours").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut has_points = entry.get("collectPoints").and_then(|v| v.as_bool()).unwrap_or(false);
        if !has_hours && !has_points {
            for key in ["sources", "targets"] {
                if let Some(arr) = entry.get(key).and_then(|v| v.as_array()) {
                    for item in arr {
                        match item.get("kind").and_then(|k| k.as_str()) {
                            Some("hours") => has_hours = true,
                            Some("points") => has_points = true,
                            _ => {}
                        }
                    }
                }
            }
        }
        if !has_hours && !has_points {
            (true, true)
        } else {
            (has_hours, has_points)
        }
    }
}

async fn read_visual_sheet_core(
    http: &Client,
    token: &str,
    sheet_title: &str,
    max_rows: usize,
    max_cols: usize,
) -> Result<Value, String> {
    let target = if sheet_title.trim().is_empty() {
        "Рейтинг"
    } else {
        sheet_title.trim()
    };
    let clamped_rows = max_rows.clamp(1, 250);
    let clamped_cols = max_cols.clamp(1, 45);
    let end_col = column_to_letters(clamped_cols);
    let escaped = target.replace('\'', "''");
    let range = format!("'{escaped}'!A1:{end_col}{clamped_rows}");

    let fields = "spreadsheetId,properties.title,sheets(properties(sheetId,title,gridProperties(rowCount,columnCount)),merges,data(rowMetadata(pixelSize,hiddenByUser),columnMetadata(pixelSize,hiddenByUser),rowData.values(formattedValue,effectiveValue.boolValue,dataValidation.condition.type,effectiveFormat(backgroundColor,backgroundColorStyle.rgbColor,horizontalAlignment,verticalAlignment,wrapStrategy,borders(top(style,color,colorStyle.rgbColor),right(style,color,colorStyle.rgbColor),bottom(style,color,colorStyle.rgbColor),left(style,color,colorStyle.rgbColor)),textFormat(foregroundColor,foregroundColorStyle.rgbColor,fontFamily,fontSize,bold,italic,strikethrough,underline)))))";

    let sid = spreadsheet_id();
    let mut url = url::Url::parse(&format!(
        "https://sheets.googleapis.com/v4/spreadsheets/{sid}"
    ))
    .unwrap();
    url.query_pairs_mut()
        .append_pair("ranges", &range)
        .append_pair("includeGridData", "true")
        .append_pair("fields", fields);

    let resp = http
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("Ошибка загрузки листа «{target}»: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    ensure_spreadsheet_response(status, body.clone(), Some(&range))?;

    let root: Value = serde_json::from_str(&body)
        .map_err(|e| format!("Ошибка JSON листа «{target}»: {e}"))?;
    let spreadsheet_title = root
        .pointer("/properties/title")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let sheet_el = root
        .get("sheets")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| format!("В таблице не найден лист «{target}»."))?;

    let actual_title = sheet_el
        .pointer("/properties/title")
        .and_then(|v| v.as_str())
        .unwrap_or(target);
    let total_sheet_rows = sheet_el
        .pointer("/properties/gridProperties/rowCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(clamped_rows as u64) as usize;
    let total_sheet_cols = sheet_el
        .pointer("/properties/gridProperties/columnCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(clamped_cols as u64) as usize;

    let row_count = clamped_rows.min(total_sheet_rows.max(1));
    let col_count = clamped_cols.min(total_sheet_cols.max(1));
    let mut col_widths = vec![96i64; col_count];
    let mut row_heights = vec![24i64; row_count];
    let mut hidden_cols = vec![false; col_count];
    let mut hidden_rows = vec![false; row_count];
    let mut rows: Vec<Vec<Map<String, Value>>> = Vec::with_capacity(row_count);
    let mut last_used_row = 0usize;
    let mut last_used_col = 0usize;

    if let Some(grid) = sheet_el.get("data").and_then(|d| d.as_array()).and_then(|d| d.first()) {
        if let Some(col_meta) = grid.get("columnMetadata").and_then(|m| m.as_array()) {
            for (idx, meta) in col_meta.iter().take(col_count).enumerate() {
                if let Some(w) = meta.get("pixelSize").and_then(|v| v.as_i64()).filter(|&w| w > 0) {
                    col_widths[idx] = w.clamp(24, 360);
                }
                if meta.get("hiddenByUser").and_then(|v| v.as_bool()) == Some(true) {
                    hidden_cols[idx] = true;
                }
            }
        }
        if let Some(row_meta) = grid.get("rowMetadata").and_then(|m| m.as_array()) {
            for (idx, meta) in row_meta.iter().take(row_count).enumerate() {
                if let Some(h) = meta.get("pixelSize").and_then(|v| v.as_i64()).filter(|&h| h > 0) {
                    row_heights[idx] = h.clamp(18, 160);
                }
                if meta.get("hiddenByUser").and_then(|v| v.as_bool()) == Some(true) {
                    hidden_rows[idx] = true;
                }
            }
        }
        if let Some(row_data) = grid.get("rowData").and_then(|r| r.as_array()) {
            for (r_idx, r_node) in row_data.iter().take(row_count).enumerate() {
                let mut row_cells = Vec::with_capacity(col_count);
                if let Some(vals) = r_node.get("values").and_then(|v| v.as_array()) {
                    for (c_idx, cell_node) in vals.iter().take(col_count).enumerate() {
                        let val = cell_node
                            .get("formattedValue")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let checkbox_value = if cell_node
                            .pointer("/dataValidation/condition/type")
                            .and_then(|v| v.as_str())
                            .map_or(false, |s| s.eq_ignore_ascii_case("BOOLEAN"))
                        {
                            Some(
                                cell_node
                                    .pointer("/effectiveValue/boolValue")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false),
                            )
                        } else {
                            None
                        };

                        let mut cell_map = Map::new();
                        let mut has_custom_bg = false;
                        let mut has_borders = false;

                        if let Some(ef) = cell_node.get("effectiveFormat").and_then(|v| v.as_object()) {
                            if let Some(bg) = read_rgb_hex_obj(ef, "backgroundColorStyle", "backgroundColor") {
                                has_custom_bg = !bg.eq_ignore_ascii_case("#ffffff");
                                cell_map.insert("bg".into(), Value::String(bg));
                            }
                            if let Some(tf) = ef.get("textFormat").and_then(|v| v.as_object()) {
                                if let Some(fg) = read_rgb_hex_obj(tf, "foregroundColorStyle", "foregroundColor") {
                                    cell_map.insert("fg".into(), Value::String(fg));
                                }
                                if tf.get("bold").and_then(|v| v.as_bool()) == Some(true) {
                                    cell_map.insert("b".into(), Value::Bool(true));
                                }
                                if tf.get("italic").and_then(|v| v.as_bool()) == Some(true) {
                                    cell_map.insert("i".into(), Value::Bool(true));
                                }
                                if tf.get("underline").and_then(|v| v.as_bool()) == Some(true) {
                                    cell_map.insert("u".into(), Value::Bool(true));
                                }
                                if tf.get("strikethrough").and_then(|v| v.as_bool()) == Some(true) {
                                    cell_map.insert("s".into(), Value::Bool(true));
                                }
                                if let Some(ff) = tf.get("fontFamily").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                                    cell_map.insert("ff".into(), Value::String(ff.to_string()));
                                }
                                if let Some(fs) = tf.get("fontSize").and_then(|v| v.as_i64()).filter(|&n| n > 0) {
                                    cell_map.insert("fs".into(), Value::from(fs));
                                }
                            }
                            if let Some(ha) = ef.get("horizontalAlignment").and_then(|v| v.as_str()) {
                                match ha.to_ascii_lowercase().as_str() {
                                    "center" | "right" | "left" => {
                                        cell_map.insert("a".into(), Value::String(ha.to_ascii_lowercase()));
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(va) = ef.get("verticalAlignment").and_then(|v| v.as_str()) {
                                match va.to_ascii_lowercase().as_str() {
                                    "top" | "middle" | "bottom" => {
                                        cell_map.insert("va".into(), Value::String(va.to_ascii_lowercase()));
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(ws) = ef.get("wrapStrategy").and_then(|v| v.as_str()) {
                                match ws.to_ascii_uppercase().as_str() {
                                    "WRAP" => {
                                        cell_map.insert("w".into(), Value::String("wrap".into()));
                                    }
                                    "CLIP" => {
                                        cell_map.insert("w".into(), Value::String("clip".into()));
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(b_obj) = ef.get("borders").and_then(|v| v.as_object()) {
                                if let Some(bd_map) = read_borders_css(b_obj) {
                                    has_borders = true;
                                    cell_map.insert("bd".into(), Value::Object(bd_map));
                                }
                            }
                        }

                        if !val.is_empty() || checkbox_value.is_some() || has_custom_bg || has_borders {
                            last_used_row = last_used_row.max(r_idx + 1);
                            last_used_col = last_used_col.max(c_idx + 1);
                        }
                        if let Some(cb) = checkbox_value {
                            cell_map.insert("cb".into(), Value::Bool(cb));
                        }
                        cell_map.insert("v".into(), Value::String(val));
                        row_cells.push(cell_map);
                    }
                }
                rows.push(row_cells);
            }
        }
    }

    let mut merges_list = Vec::<(usize, usize, usize, usize)>::new();
    if let Some(merges_arr) = sheet_el.get("merges").and_then(|v| v.as_array()) {
        for m in merges_arr {
            let sr = m.get("startRowIndex").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let er = m.get("endRowIndex").and_then(|v| v.as_u64()).unwrap_or((sr + 1) as u64) as usize;
            let sc = m.get("startColumnIndex").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let ec = m.get("endColumnIndex").and_then(|v| v.as_u64()).unwrap_or((sc + 1) as u64) as usize;
            if sr >= row_count || sc >= col_count || er == 0 || ec == 0 {
                continue;
            }
            let clamped_er = er.min(row_count);
            let clamped_ec = ec.min(col_count);
            last_used_row = last_used_row.max(clamped_er);
            last_used_col = last_used_col.max(clamped_ec);
            merges_list.push((sr, clamped_er, sc, clamped_ec));
        }
    }

    let final_row_count = row_count.min((last_used_row + 6).max(20));
    let final_col_count = col_count.min((last_used_col + 3).max(8));

    rows.truncate(final_row_count);
    while rows.len() < final_row_count {
        rows.push(Vec::with_capacity(final_col_count));
    }
    for row_cells in &mut rows {
        row_cells.truncate(final_col_count);
        while row_cells.len() < final_col_count {
            let mut empty = Map::new();
            empty.insert("v".into(), Value::String(String::new()));
            row_cells.push(empty);
        }
    }

    let trimmed_hidden_cols = hidden_cols[..final_col_count].to_vec();
    let trimmed_hidden_rows = hidden_rows[..final_row_count].to_vec();
    normalize_and_deduplicate_borders(&mut rows, &merges_list, &trimmed_hidden_rows, &trimmed_hidden_cols);

    let merges_json: Vec<Value> = merges_list
        .into_iter()
        .map(|(sr, er, sc, ec)| {
            json!({
                "startRow": sr,
                "endRow": er,
                "startCol": sc,
                "endCol": ec,
            })
        })
        .collect();

    let rows_json: Vec<Value> = rows
        .into_iter()
        .map(|r| Value::Array(r.into_iter().map(Value::Object).collect()))
        .collect();

    Ok(json!({
        "spreadsheetId": sid,
        "spreadsheetTitle": spreadsheet_title,
        "sheetTitle": actual_title,
        "rowCount": final_row_count,
        "colCount": final_col_count,
        "totalSheetRows": total_sheet_rows,
        "totalSheetCols": total_sheet_cols,
        "colWidths": &col_widths[..final_col_count],
        "rowHeights": &row_heights[..final_row_count],
        "hiddenCols": trimmed_hidden_cols,
        "hiddenRows": trimmed_hidden_rows,
        "merges": merges_json,
        "rows": rows_json,
    }))
}

fn read_rgb_hex_obj(node: &Map<String, Value>, style_prop: &str, legacy_prop: &str) -> Option<String> {
    let color_obj = node
        .get(style_prop)
        .and_then(|s| s.get("rgbColor"))
        .and_then(|c| c.as_object())
        .or_else(|| node.get(legacy_prop).and_then(|c| c.as_object()))?;
    let has_ch = color_obj.contains_key("red") || color_obj.contains_key("green") || color_obj.contains_key("blue");
    if !has_ch {
        return None;
    }
    let ch = |name: &str| -> u8 {
        color_obj
            .get(name)
            .and_then(|v| v.as_f64())
            .map(|d| (d.clamp(0.0, 1.0) * 255.0).round() as u8)
            .unwrap_or(0)
    };
    Some(format!("#{:02x}{:02x}{:02x}", ch("red"), ch("green"), ch("blue")))
}

fn read_borders_css(borders: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    for (prop, short) in [("top", "t"), ("right", "r"), ("bottom", "b"), ("left", "l")] {
        let Some(side) = borders.get(prop).and_then(|v| v.as_object()) else { continue };
        let style = side
            .get("style")
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_default();
        if style.is_empty() || style == "NONE" || style == "STYLE_UNSPECIFIED" {
            continue;
        }
        let color = read_rgb_hex_obj(side, "colorStyle", "color").unwrap_or_else(|| "#000000".to_string());
        let css = match style.as_str() {
            "SOLID_MEDIUM" | "SOLID_THICK" => format!("2px solid {color}"),
            "DOUBLE" => format!("3px double {color}"),
            "DASHED" => format!("1px dashed {color}"),
            "DOTTED" => format!("1px dotted {color}"),
            _ => format!("1px solid {color}"),
        };
        out.insert(short.to_string(), Value::String(css));
    }
    if out.is_empty() { None } else { Some(out) }
}

fn normalize_and_deduplicate_borders(
    rows: &mut [Vec<Map<String, Value>>],
    merges: &[(usize, usize, usize, usize)],
    hidden_rows: &[bool],
    hidden_cols: &[bool],
) {
    let row_count = rows.len();
    let col_count = rows.first().map(|r| r.len()).unwrap_or(0);
    if row_count == 0 || col_count == 0 {
        return;
    }

    let mut anchor_row = vec![vec![0usize; col_count]; row_count];
    let mut anchor_col = vec![vec![0usize; col_count]; row_count];
    for r in 0..row_count {
        for c in 0..col_count {
            anchor_row[r][c] = r;
            anchor_col[r][c] = c;
        }
    }

    for &(sr, er, sc, ec) in merges {
        if er <= sr || ec <= sc || er > row_count || ec > col_count {
            continue;
        }
        for cc in sc..ec {
            pull_merge_border(rows, sr, sc, sr, cc, "t");
            pull_merge_border(rows, sr, sc, er - 1, cc, "b");
        }
        for rr in sr..er {
            pull_merge_border(rows, sr, sc, rr, sc, "l");
            pull_merge_border(rows, sr, sc, rr, ec - 1, "r");
        }
        for rr in sr..er {
            for cc in sc..ec {
                anchor_row[rr][cc] = sr;
                anchor_col[rr][cc] = sc;
                if rr != sr || cc != sc {
                    rows[rr][cc].remove("bd");
                }
            }
        }
    }

    let mut last_vis_row: Option<usize> = None;
    for r in 0..row_count {
        if *hidden_rows.get(r).unwrap_or(&false) {
            continue;
        }
        if let Some(prev_r) = last_vis_row {
            let mut strip_top = HashSet::<(usize, usize)>::new();
            for c in 0..col_count {
                if *hidden_cols.get(c).unwrap_or(&false) {
                    continue;
                }
                let ar = anchor_row[r][c];
                let ac = anchor_col[r][c];
                let ur = anchor_row[prev_r][c];
                let uc = anchor_col[prev_r][c];
                if ar == ur && ac == uc {
                    continue;
                }
                if let Some(top_css) = get_cell_border(&rows[ar][ac], "t") {
                    let prev_css = get_cell_border(&rows[ur][uc], "b");
                    let chosen = pick_stronger_border(prev_css.as_deref(), Some(&top_css)).unwrap();
                    set_cell_border(&mut rows[ur][uc], "b", chosen);
                    strip_top.insert((ar, ac));
                }
            }
            for (ar, ac) in strip_top {
                remove_cell_border(&mut rows[ar][ac], "t");
            }
        }
        last_vis_row = Some(r);
    }

    let mut last_vis_col: Option<usize> = None;
    for c in 0..col_count {
        if *hidden_cols.get(c).unwrap_or(&false) {
            continue;
        }
        if let Some(prev_c) = last_vis_col {
            let mut strip_left = HashSet::<(usize, usize)>::new();
            for r in 0..row_count {
                if *hidden_rows.get(r).unwrap_or(&false) {
                    continue;
                }
                let ar = anchor_row[r][c];
                let ac = anchor_col[r][c];
                let lr = anchor_row[r][prev_c];
                let lc = anchor_col[r][prev_c];
                if ar == lr && ac == lc {
                    continue;
                }
                if let Some(left_css) = get_cell_border(&rows[ar][ac], "l") {
                    let prev_css = get_cell_border(&rows[lr][lc], "r");
                    let chosen = pick_stronger_border(prev_css.as_deref(), Some(&left_css)).unwrap();
                    set_cell_border(&mut rows[lr][lc], "r", chosen);
                    strip_left.insert((ar, ac));
                }
            }
            for (ar, ac) in strip_left {
                remove_cell_border(&mut rows[ar][ac], "l");
            }
        }
        last_vis_col = Some(c);
    }
}

fn pull_merge_border(
    rows: &mut [Vec<Map<String, Value>>],
    sr: usize,
    sc: usize,
    rr: usize,
    cc: usize,
    side: &str,
) {
    let Some(val) = get_cell_border(&rows[rr][cc], side) else { return };
    let cur = get_cell_border(&rows[sr][sc], side);
    let chosen = pick_stronger_border(cur.as_deref(), Some(&val)).unwrap();
    set_cell_border(&mut rows[sr][sc], side, chosen);
}

fn get_cell_border(cell: &Map<String, Value>, side: &str) -> Option<String> {
    cell.get("bd")
        .and_then(|v| v.as_object())
        .and_then(|o| o.get(side))
        .and_then(|s| s.as_str())
        .map(ToString::to_string)
}

fn set_cell_border(cell: &mut Map<String, Value>, side: &str, val: String) {
    let bd = cell
        .entry("bd".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(obj) = bd.as_object_mut() {
        obj.insert(side.to_string(), Value::String(val));
    }
}

fn remove_cell_border(cell: &mut Map<String, Value>, side: &str) {
    let empty = if let Some(obj) = cell.get_mut("bd").and_then(|v| v.as_object_mut()) {
        obj.remove(side);
        obj.is_empty()
    } else {
        false
    };
    if empty {
        cell.remove("bd");
    }
}

fn pick_stronger_border(first: Option<&str>, second: Option<&str>) -> Option<String> {
    match (first, second) {
        (None, None) => None,
        (None, Some(s)) => Some(s.to_string()),
        (Some(f), None) => Some(f.to_string()),
        (Some(f), Some(s)) => {
            if border_priority(s) > border_priority(f) {
                Some(s.to_string())
            } else {
                Some(f.to_string())
            }
        }
    }
}

fn border_priority(css: &str) -> u8 {
    if css.contains("double") || css.starts_with("3px ") {
        5
    } else if css.starts_with("2px ") {
        4
    } else if css.starts_with("1px solid") {
        3
    } else if css.starts_with("1px dashed") {
        2
    } else {
        1
    }
}

// ---- Smart Roster Scanner ----

fn is_placeholder(val: &str) -> bool {
    let c = val.trim();
    c.is_empty()
        || matches!(c, "*" | "-" | "—" | "–")
        || c.eq_ignore_ascii_case("н/д")
        || c.eq_ignore_ascii_case("none")
}

fn clean_roster_cell(raw: &str) -> String {
    let c = raw.trim();
    if is_placeholder(c) {
        String::new()
    } else {
        c.to_string()
    }
}

fn is_valid_steam_id(val: &str) -> bool {
    let clean = val.trim();
    if clean.is_empty() {
        return false;
    }
    let re_legacy = Regex::new(r"(?i)^STEAM_[01]:[01]:\d+$").unwrap();
    let re_64 = Regex::new(r"^7656119\d{10}$").unwrap();
    re_legacy.is_match(clean) || re_64.is_match(clean)
}

fn is_summary_text(val: &str) -> bool {
    let low = val.trim().to_lowercase();
    if low.is_empty() {
        return false;
    }
    low.contains("общее количество")
        || low.contains("итого")
        || low == "всего"
        || low.starts_with("всего:")
}

fn is_section_or_summary_text(val: &str) -> bool {
    let low = val.trim().to_lowercase();
    if low.is_empty() {
        return false;
    }
    is_summary_text(&low)
        || low.contains("администрац")
        || low.contains("команда проекта")
        || low.contains("руководство")
}

fn try_detect_rating_header_columns(row: &[String], current: &RatingColumnMap) -> Option<RatingColumnMap> {
    let mut updated = current.clone();
    let mut matches = 0usize;
    for (c, raw_cell) in row.iter().enumerate() {
        let raw = raw_cell.trim();
        if raw.is_empty() || raw.chars().count() > 40 {
            continue;
        }
        let low = raw.to_lowercase();
        if low.contains("ранг") || low == "lvl" || low == "уровень" {
            updated.rank_col = c;
            matches += 1;
        } else if matches!(low.as_str(), "ник" | "nick" | "имя" | "никнейм") {
            updated.nick_col = c;
            matches += 1;
        } else if low.contains("steamid") || low == "steam" || low == "стим" {
            updated.steam_col = c;
            matches += 1;
        } else if low.contains("варн") || low == "warns" {
            updated.warns_col = c;
            matches += 1;
        } else if low.contains("пред") || low == "reprimands" {
            updated.reprimands_col = c;
            matches += 1;
        } else if low.contains("вчера") {
            updated.yesterday_col = c;
            matches += 1;
        } else if low.contains("сегодня") {
            updated.today_col = c;
            matches += 1;
        } else if matches!(low.as_str(), "тип" | "ч/б" | "формат" | "показатель") {
            updated.marker_col = c;
            matches += 1;
        } else if low.contains("бесед") {
            matches += 1;
        }
    }
    if matches >= 2 { Some(updated) } else { None }
}

fn parse_smart_rating_rows(rows: &[Vec<String>]) -> Vec<SmartRosterEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::<String>::new();
    let mut map = RatingColumnMap::default();
    let mut current_section = String::new();
    let re_int = Regex::new(r"^\d+$").unwrap();

    for (i, row) in rows.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        if let Some(next_map) = try_detect_rating_header_columns(row, &map) {
            map = next_map;
            continue;
        }
        let steam_id = cell(rows, i, map.steam_col).trim().to_string();
        if !is_valid_steam_id(&steam_id) {
            for cell_str in row {
                let text = cell_str.trim();
                if text.is_empty() {
                    continue;
                }
                if is_section_or_summary_text(text) && !is_summary_text(text) {
                    current_section = text.to_string();
                    break;
                }
            }
            continue;
        }
        if !seen.insert(steam_id.to_ascii_uppercase()) {
            continue;
        }

        let row1 = i + 1;
        let rank = clean_roster_cell(&cell(rows, i, map.rank_col));
        let nickname = clean_roster_cell(&cell(rows, i, map.nick_col));
        let warns = clean_roster_cell(&cell(rows, i, map.warns_col));
        let reprimands = clean_roster_cell(&cell(rows, i, map.reprimands_col));

        let marker = find_row_marker(rows, i, &map);
        let y_val = cell(rows, i, map.yesterday_col).trim().trim_start_matches('\'').trim().to_string();
        let t_val = cell(rows, i, map.today_col).trim().trim_start_matches('\'').trim().to_string();
        let has_int = re_int.is_match(&y_val) || re_int.is_match(&t_val);
        let has_dur = is_duration_formatted(&y_val) || is_duration_formatted(&t_val);

        let is_points = marker.eq_ignore_ascii_case("Б")
            || (!marker.eq_ignore_ascii_case("Ч") && has_int && !has_dur);

        let mut hours_row = row1;
        let mut points_row = None;

        if is_points && i + 1 < rows.len() {
            let next_row = &rows[i + 1];
            let next_steam = cell(rows, i + 1, map.steam_col);
            if !is_valid_steam_id(&next_steam)
                && try_detect_rating_header_columns(next_row, &RatingColumnMap::default()).is_none()
                && !next_row.iter().any(|s| is_section_or_summary_text(s))
            {
                let next_marker = find_row_marker(rows, i + 1, &map);
                let next_y = cell(rows, i + 1, map.yesterday_col);
                let next_t = cell(rows, i + 1, map.today_col);
                if next_marker.eq_ignore_ascii_case("Ч")
                    || is_duration_formatted(&next_y)
                    || is_duration_formatted(&next_t)
                {
                    points_row = Some(row1);
                    hours_row = row1 + 1;
                }
            }
        }

        entries.push(SmartRosterEntry {
            row: row1,
            section: current_section.clone(),
            rank,
            nickname,
            steam_id,
            warns,
            reprimands,
            slot: RatingSlot {
                hours_row,
                points_row,
                yesterday_col: map.yesterday_col,
                today_col: map.today_col,
            },
        });
    }
    entries
}

fn find_row_marker(rows: &[Vec<String>], row_index: usize, map: &RatingColumnMap) -> String {
    let direct = cell(rows, row_index, map.marker_col).trim().to_string();
    if direct.eq_ignore_ascii_case("Б") || direct.eq_ignore_ascii_case("Ч") {
        return direct;
    }
    if map.yesterday_col > 0 {
        let prev = cell(rows, row_index, map.yesterday_col - 1).trim().to_string();
        if prev.eq_ignore_ascii_case("Б") || prev.eq_ignore_ascii_case("Ч") {
            return prev;
        }
    }
    String::new()
}

fn index_common_roster_rows(rows: &[Vec<String>]) -> (HashMap<String, (usize, usize, usize)>, Vec<String>) {
    let mut map = HashMap::<String, (usize, usize, usize)>::new();
    let mut dupes = HashSet::<String>::new();
    let mut steam_col = 6usize;
    let mut warns_col = 10usize;
    let mut reprimands_col = 11usize;

    for (i, row) in rows.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let mut header_matches = 0usize;
        let mut next_steam = steam_col;
        let mut next_warns = warns_col;
        let mut next_rep = reprimands_col;
        for (c, raw) in row.iter().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 40 {
                continue;
            }
            let low = trimmed.to_lowercase();
            if low.contains("steamid") || low == "steam" || low == "стим" {
                next_steam = c;
                header_matches += 1;
            } else if low.contains("варн") || low == "warns" {
                next_warns = c;
                header_matches += 1;
            } else if low.contains("пред") || low == "reprimands" {
                next_rep = c;
                header_matches += 1;
            } else if matches!(low.as_str(), "ник" | "nick") || low.contains("ранг") || low.contains("бесед") {
                header_matches += 1;
            }
        }
        if header_matches >= 2 {
            steam_col = next_steam;
            warns_col = next_warns;
            reprimands_col = next_rep;
            continue;
        }

        let steam = cell(rows, i, steam_col).trim().to_string();
        if !is_valid_steam_id(&steam) {
            continue;
        }
        let key = steam.to_ascii_uppercase();
        if map.contains_key(&key) {
            dupes.insert(steam);
        } else {
            map.insert(key, (i + 1, warns_col, reprimands_col));
        }
    }
    (map, dupes.into_iter().collect())
}

// ---- Helpers & Self-Test ----

fn build_status(connected: bool, has_access: bool, access_checked: bool, message: &str) -> Value {
    let sid = spreadsheet_id();
    json!({
        "configured": !sid.is_empty() && !client_id().is_empty(),
        "connected": connected,
        "hasAccess": has_access,
        "accessChecked": access_checked,
        "spreadsheetId": sid,
        "message": message
    })
}

fn column_to_letters(mut col1: usize) -> String {
    let mut letters = String::new();
    while col1 > 0 {
        col1 -= 1;
        let ch = (b'A' + (col1 % 26) as u8) as char;
        letters.insert(0, ch);
        col1 /= 26;
    }
    letters
}

fn cell(rows: &[Vec<String>], row: usize, col: usize) -> String {
    rows.get(row)
        .and_then(|r| r.get(col))
        .cloned()
        .unwrap_or_default()
}

fn value_update(range: &str, value: Value) -> Value {
    json!({
        "range": range,
        "majorDimension": "ROWS",
        "values": [[value]]
    })
}

fn duration_value(raw: &str) -> Result<Value, String> {
    let mut clean = raw.trim();
    if clean.is_empty() {
        return Ok(Value::String(String::new()));
    }
    if let Some(rest) = clean.strip_prefix('\'') {
        clean = rest.trim_start();
    }
    let re = Regex::new(r"^(\d+):([0-5]\d):([0-5]\d)$").unwrap();
    let cap = re
        .captures(clean)
        .ok_or_else(|| format!("Некорректное значение часов: «{raw}». Таблица не изменена."))?;
    let h: i64 = cap[1].parse().unwrap_or(0);
    let m: i64 = cap[2].parse().unwrap_or(0);
    let s: i64 = cap[3].parse().unwrap_or(0);
    let total = h * 3600 + m * 60 + s;
    Ok(Value::from(total as f64 / 86400.0))
}

fn points_value(raw: &str) -> Result<Value, String> {
    let mut clean = raw.trim();
    while let Some(rest) = clean.strip_prefix('\'') {
        clean = rest.trim_start();
    }
    if clean.is_empty() {
        return Ok(Value::String(String::new()));
    }
    let pts: i64 = clean
        .parse()
        .map_err(|_| format!("Некорректное значение баллов: «{raw}». Таблица не изменена."))?;
    Ok(Value::from(pts))
}

fn infer_undo_cell_kind(cell_item: &UndoCell) -> &'static str {
    if let Some(kind) = cell_item.kind.as_deref() {
        match kind {
            "hours" => return "hours",
            "points" => return "points",
            "raw" => return "raw",
            _ => {}
        }
    }
    if is_common_discipline_range(&cell_item.range) {
        return "raw";
    }
    let mut clean = cell_item.value.trim();
    while let Some(rest) = clean.strip_prefix('\'') {
        clean = rest.trim_start();
    }
    if is_duration_formatted(clean) {
        return "hours";
    }
    if !clean.is_empty() && clean.parse::<i64>().is_ok() {
        return "points";
    }
    "raw"
}

fn restore_value_with_kind(cell_item: &UndoCell, kind: &str) -> Result<Value, String> {
    match kind {
        "hours" => duration_value(&cell_item.value),
        "points" => points_value(&cell_item.value),
        _ => Ok(Value::String(cell_item.value.clone())),
    }
}

fn is_duration_formatted(val: &str) -> bool {
    let mut clean = val.trim();
    while let Some(rest) = clean.strip_prefix('\'') {
        clean = rest.trim_start();
    }
    let re = Regex::new(r"^\d+:[0-5]\d:[0-5]\d$").unwrap();
    re.is_match(clean)
}

fn is_rating_cell_range(range: &str) -> bool {
    Regex::new(r"^'Рейтинг'![A-Z]{1,2}\d{1,4}$").unwrap().is_match(range)
}

fn is_common_discipline_range(range: &str) -> bool {
    Regex::new(r"^'Общая таблица'![A-Z]{1,2}\d{1,4}$").unwrap().is_match(range)
}

fn extract_row_number(range: &str) -> Option<usize> {
    Regex::new(r"![A-Z]{1,2}(\d+)$")
        .unwrap()
        .captures(range)
        .and_then(|c| c[1].parse().ok())
}

fn extract_col_index(range: &str) -> Option<usize> {
    let cap = Regex::new(r"!([A-Z]{1,3})\d+$").unwrap().captures(range)?;
    let mut idx = 0usize;
    for b in cap[1].bytes() {
        idx = idx * 26 + ((b - b'A') as usize + 1);
    }
    idx.checked_sub(1)
}

fn try_discipline_count(root: &Value, name: &str) -> Option<i64> {
    let n = root.get(name).and_then(|v| v.as_i64())?;
    if (0..=3).contains(&n) { Some(n) } else { None }
}

fn moscow_yesterday() -> NaiveDate {
    let msk = FixedOffset::east_opt(3 * 3600).unwrap();
    (Utc::now().with_timezone(&msk).date_naive()) - ChronoDuration::days(1)
}

fn ensure_spreadsheet_response(status: StatusCode, body: String, range: Option<&str>) -> Result<(), String> {
    if status.is_success() {
        return Ok(());
    }
    if status == StatusCode::FORBIDDEN {
        return Err("Google отклонил запрос к таблице. Проверьте доступ к файлу и повторите попытку. Сессия сохранена.".to_string());
    }
    if status == StatusCode::NOT_FOUND {
        return Err("Google-таблица не найдена. Проверьте ссылку и доступ к файлу.".to_string());
    }
    if status == StatusCode::BAD_REQUEST && body.to_ascii_lowercase().contains("unable to parse range") {
        let sheet = range
            .and_then(|r| r.split('!').next())
            .map(|s| s.trim_matches('\''))
            .unwrap_or("указанный");
        return Err(format!("В таблице не найден лист «{sheet}» или указан неверный диапазон."));
    }
    Err(format!("Google Sheets вернул HTTP {}", status.as_u16()))
}

fn read_oauth_error(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        if let Some(d) = v.get("error_description").and_then(|x| x.as_str()) {
            return d.to_string();
        }
        if let Some(e) = v.get("error").and_then(|x| x.as_str()) {
            return e.to_string();
        }
    }
    "неизвестная ошибка".to_string()
}

fn random_base64url(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn save_tokens(path: &std::path::Path, tokens: &TokenState) -> Result<(), String> {
    let clear = serde_json::to_vec(tokens).map_err(|e| format!("Ошибка токена: {e}"))?;
    let protected = win32::protect_dpapi(&clear, DPAPI_ENTROPY)?;
    paths::write_atomic_bytes(path, &protected)
}

fn load_tokens(path: &std::path::Path) -> Option<TokenState> {
    let protected = fs::read(path).ok()?;
    let clear = win32::unprotect_dpapi(&protected, DPAPI_ENTROPY).ok()?;
    serde_json::from_slice(&clear).ok()
}

pub fn run_smart_roster_self_test() -> Result<(), String> {
    let s = |v: &str| v.to_string();
    let sample_rating = vec![
        vec![s(""), s("Команда проекта")],
        vec![s("#"), s("Ранг"), s("Ник"), s("SteamID"), s("Беседы"), s("Варны"), s("Преды"), s(""), s(""), s(""), s(""), s(""), s(""), s("Вчера"), s("Сегодня")],
        vec![s("1"), s("9_lvl"), s("AdminOne"), s("*")],
        vec![s("4"), s("8_lvl"), s("AdminTwo"), s("STEAM_0:1:100001"), s("0/3"), s("1/3"), s("1/3"), s(""), s(""), s(""), s(""), s(""), s("Б"), s("145"), s("160")],
        vec![s(""), s(""), s(""), s(""), s(""), s(""), s(""), s(""), s(""), s(""), s(""), s(""), s("Ч"), s("12:00:00"), s("14:30:00")],
        vec![s(""), s("7_lvl"), s(""), s(""), s("0/3"), s("0/3"), s("0/3")],
        vec![s(""), s("Старшая администрация")],
        vec![s("1"), s("7_lvl"), s("AdminThree"), s("STEAM_0:1:100002"), s("0/3"), s("1/3"), s("0/3"), s(""), s(""), s(""), s(""), s(""), s("Ч"), s("45:10:00"), s("50:00:00")],
        vec![s("Общее количество Старшей наборной администрации: 7")],
    ];

    let parsed = parse_smart_rating_rows(&sample_rating);
    if parsed.len() != 2 {
        return Err(format!("SmartRosterSelfTest expected 2 valid admins, got {}", parsed.len()));
    }
    if parsed[0].steam_id != "STEAM_0:1:100001"
        || parsed[0].slot.points_row != Some(4)
        || parsed[0].slot.hours_row != 5
    {
        return Err("SmartRosterSelfTest failed for points+hours pair.".to_string());
    }
    if parsed[1].steam_id != "STEAM_0:1:100002"
        || parsed[1].section != "Старшая администрация"
        || parsed[1].slot.points_row.is_some()
        || parsed[1].slot.hours_row != 8
    {
        return Err("SmartRosterSelfTest failed for section banner or single hours row.".to_string());
    }

    let sample_common = vec![
        vec![s("Старшая администрация")],
        vec![s("#"), s("Ранг на сервере"), s("Должность"), s("Ник"), s("SteamID"), s("Возраст"), s("DiscordTag"), s("Инактив"), s("Варны"), s("Преды"), s("Беседы")],
        vec![s("1"), s("7_lvl"), s("Главный куратор"), s("AdminThree"), s("STEAM_0:1:100002"), s("20"), s("user_one"), s("FALSE"), s("1/3"), s("0/3"), s("0/3")],
        vec![s("5"), s("5_lvl"), s("Главный Администратор"), s(""), s(""), s(""), s(""), s(""), s("0/3"), s("0/3"), s("0/3")],
        vec![s("Младшая администрация")],
        vec![s("#"), s("Ранг на сервере"), s("Собрание"), s("Причина отсутствия"), s("Ник"), s("SteamID"), s("Возраст"), s("DiscordTag"), s("Инактив"), s("Варны"), s("Преды"), s("Беседы")],
        vec![s("1"), s("4_lvl"), s("FALSE"), s(""), s("AdminFour"), s("STEAM_0:1:100003"), s("18"), s("user_two"), s("FALSE"), s("0/3"), s("0/3"), s("0/3")],
        vec![s("Общее количество Младшей наборной администрации: 16")],
    ];

    let (idx, dupes) = index_common_roster_rows(&sample_common);
    if !dupes.is_empty() || idx.len() != 2 {
        return Err(format!("SmartRosterSelfTest common index expected 2, got {}", idx.len()));
    }
    if idx.get("STEAM_0:1:100002") != Some(&(3, 8, 9))
        || idx.get("STEAM_0:1:100003") != Some(&(7, 9, 10))
    {
        return Err("SmartRosterSelfTest failed shifted column mapping.".to_string());
    }
    Ok(())
}

fn clean_discipline_text(raw: &str) -> String {
    raw.trim().trim_start_matches(['\'', '`']).trim().to_string()
}

#[cfg(test)]
mod undo_tests {
    use super::*;

    #[test]
    fn extract_col_index_parses_single_and_double_letters() {
        assert_eq!(extract_col_index("'Рейтинг'!A1"), Some(0));
        assert_eq!(extract_col_index("'Рейтинг'!N21"), Some(13));
        assert_eq!(extract_col_index("'Рейтинг'!O21"), Some(14));
        assert_eq!(extract_col_index("'Рейтинг'!Z10"), Some(25));
        assert_eq!(extract_col_index("'Рейтинг'!AA5"), Some(26));
    }

    #[test]
    fn infer_kind_and_restore_preserves_hours_points_and_discipline() {
        let hours = UndoCell {
            range: "'Рейтинг'!O22".to_string(),
            value: "1089:14:25".to_string(),
            kind: None,
        };
        assert_eq!(infer_undo_cell_kind(&hours), "hours");
        let h_val = restore_value_with_kind(&hours, "hours").unwrap();
        let expected = (1089 * 3600 + 14 * 60 + 25) as f64 / 86400.0;
        assert!((h_val.as_f64().unwrap() - expected).abs() < 1e-9);

        let points_row21 = UndoCell {
            range: "'Рейтинг'!N21".to_string(),
            value: "29".to_string(),
            kind: None,
        };
        assert_eq!(infer_undo_cell_kind(&points_row21), "points");
        assert_eq!(restore_value_with_kind(&points_row21, "points").unwrap(), Value::from(29));

        let empty_points = UndoCell {
            range: "'Рейтинг'!N21".to_string(),
            value: "".to_string(),
            kind: Some("points".to_string()),
        };
        assert_eq!(infer_undo_cell_kind(&empty_points), "points");
        assert_eq!(restore_value_with_kind(&empty_points, "points").unwrap(), Value::String(String::new()));

        let discipline = UndoCell {
            range: "'Общая таблица'!I12".to_string(),
            value: "1/3".to_string(),
            kind: None,
        };
        assert_eq!(infer_undo_cell_kind(&discipline), "raw");
        assert_eq!(restore_value_with_kind(&discipline, "raw").unwrap(), Value::String("1/3".to_string()));
    }

    #[test]
    fn clean_discipline_text_strips_quotes_and_preserves_fraction() {
        assert_eq!(clean_discipline_text("'1/3"), "1/3");
        assert_eq!(clean_discipline_text("`1/3"), "1/3");
        assert_eq!(clean_discipline_text(" 2/3 "), "2/3");
        assert_eq!(clean_discipline_text("0/3"), "0/3");
        assert_eq!(clean_discipline_text(""), "");
    }

    #[test]
    fn match_dropdown_option_handles_exact_and_spaced_variants() {
        let opts = vec![
            "0/3".to_string(),
            " 1/3 ".to_string(),
            "2 / 3".to_string(),
            "'3/3".to_string(),
        ];
        assert_eq!(match_dropdown_option(&opts, 0), Some("0/3".to_string()));
        assert_eq!(match_dropdown_option(&opts, 1), Some(" 1/3 ".to_string()));
        assert_eq!(match_dropdown_option(&opts, 2), Some("2 / 3".to_string()));
        assert_eq!(match_dropdown_option(&opts, 3), Some("'3/3".to_string()));
        assert_eq!(match_dropdown_option(&opts, 4), None);
    }
}
