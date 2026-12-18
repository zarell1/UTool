"""UTool daily reports: single VPS writer, durable journal, Discord lookup.

Bind to loopback behind HTTPS. Never log Authorization headers or request bodies.
The desktop sends its short-lived Google access token, never its refresh token.
"""
import json
import os
import re
import sqlite3
import threading
import time
from contextlib import closing
from datetime import date
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.error import HTTPError
from urllib.parse import quote
from urllib.request import Request, urlopen

from daily_report import discipline_plan, format_report, junior, report_date, resolve_member

SHEET = os.environ.get("UTOOL_SPREADSHEET_ID", "")
GOOGLE = f"https://sheets.googleapis.com/v4/spreadsheets/{SHEET}"
LOCK = threading.Lock()
MEMBERS = (0, [])


def request_json(url, token, data=None, method=None):
    request = Request(url, data=None if data is None else json.dumps(data).encode(),
                      method=method, headers={"Authorization": token,
                      "Content-Type": "application/json", "User-Agent": "UTool/1.0"})
    try:
        with urlopen(request, timeout=25) as response:
            return json.load(response)
    except HTTPError as error:
        # Do not include upstream bodies; they can contain personal information.
        if error.code in (401, 403):
            raise ValueError(f"Сервис отклонил доступ (HTTP {error.code}). Проверьте доступ Google и настройки Discord-бота.") from None
        raise ValueError(f"Внешний сервис временно недоступен (HTTP {error.code}). Повторите позже.") from None


def rows(token, range_name):
    return request_json(GOOGLE + "/values/" + quote(range_name, safe=""), token).get("values", [])


def cell(row, index):
    return str(row[index]).strip() if index < len(row) else ""


JUNIOR_FIRST_ROW = 21


def read_people(token):
    result = []
    for number, row in enumerate(rows(token, "'Рейтинг'!B21:S1000"), JUNIOR_FIRST_ROW):
        if not junior(cell(row, 0)):
            continue
        steam_id = cell(row, 2).upper()
        if not steam_id and not cell(row, 1):
            continue  # Empty employee slot, not a person.
        result.append({"row": number, "rank": cell(row, 0), "steamId": steam_id,
                       "nickname": cell(row, 1), "status": cell(row, 15), "counter": cell(row, 17)})
    if not result:
        raise ValueError("В рейтинге не найден младший состав. Счётчики не изменены.")
    return result


def discord_members():
    global MEMBERS
    if time.monotonic() - MEMBERS[0] < 60 and MEMBERS[1]:
        return MEMBERS[1]
    token = os.environ.get("DISCORD_TOKEN", "")
    guild = os.environ.get("DISCORD_GUILD_ID", "")
    if not token or not re.fullmatch(r"\d{17,20}", guild):
        raise ValueError("Discord-бот ещё не настроен. Счётчики не изменены.")
    members, after = [], "0"
    while True:
        page = request_json(f"https://discord.com/api/v10/guilds/{guild}/members?limit=1000&after={after}", "Bot " + token)
        members.extend(page)
        if len(page) < 1000:
            break
        next_after = str(max(int(member["user"]["id"]) for member in page))
        if int(next_after) <= int(after):
            raise ValueError("Discord вернул некорректную страницу участников")
        after = next_after
    MEMBERS = (time.monotonic(), members)
    return members


def discord_ids(token, needed):
    if not needed:
        return {}
    guild = os.environ.get("DISCORD_GUILD_ID", "")
    members = discord_members()
    member_ids = {str(member["user"]["id"]) for member in members}
    path = os.environ.get("UTOOL_DB", "reports.sqlite3") + ".bindings"
    with closing(sqlite3.connect(path, timeout=30)) as db, db:
        db.execute("CREATE TABLE IF NOT EXISTS bindings (guild TEXT NOT NULL, steam TEXT NOT NULL, discord TEXT NOT NULL, original_tag TEXT NOT NULL, PRIMARY KEY(guild, steam))")
        saved = {steam: discord for steam, discord in db.execute(
            "SELECT steam, discord FROM bindings WHERE guild=?", (guild,)) if steam in needed}
        absent = [steam for steam, discord in saved.items() if discord not in member_ids]
        if absent:
            raise ValueError("Привязанный Discord-аккаунт отсутствует на сервере: " + ", ".join(sorted(absent))
                             + ". Автоматическая перепривязка отключена.")
        unresolved = needed - saved.keys()
        if not unresolved:
            return saved
        tags = read_discord_tags(token, unresolved)
        resolved = {steam: resolve_member(tag, members) for steam, tag in tags.items()}
        for steam, discord in resolved.items():
            db.execute("INSERT OR IGNORE INTO bindings VALUES (?, ?, ?, ?)", (guild, steam, discord, tags[steam]))
            actual = db.execute("SELECT discord FROM bindings WHERE guild=? AND steam=?", (guild, steam)).fetchone()[0]
            if actual != discord:
                raise ValueError("Привязка Discord была изменена другим запросом. Повторите действие.")
        return {**saved, **resolved}


def read_discord_tags(token, needed):
    tags = {}
    for row in rows(token, "'Общая таблица'!G1:I1000"):
        steam_id = cell(row, 0).upper()
        if steam_id not in needed:
            continue
        if steam_id in tags:
            raise ValueError("Повторяющийся SteamID в общей таблице: " + steam_id)
        tags[steam_id] = cell(row, 2)
    missing = needed - tags.keys()
    if missing:
        raise ValueError("Нет DiscordTag для: " + ", ".join(sorted(missing)))
    return tags


def apply_plan(token, plan):
    updates = plan["updates"]
    if updates:
        request_json(GOOGLE + "/values:batchUpdate", token, {
            "valueInputOption": "RAW", "data": [
                {"range": item["range"], "values": [[int(item["value"]) if item["value"] else ""]]}
                for item in updates]})


def recover_plan(token, plan):
    """Resolve a crash after an atomic Sheets write without counting twice."""
    current = {f"'Рейтинг'!S{p['row']}": p["counter"] for p in read_people(token)}
    updates = plan["updates"]
    if all(current.get(p["range"]) == p["value"] for p in updates):
        return
    if all(current.get(p["range"]) == p["old"] for p in updates):
        apply_plan(token, plan)
        return
    raise ValueError("Счётчики изменены после незавершённой операции. Нужна ручная проверка; повторного начисления нет.")


def finalize(token, results):
    # Validate access on every request, including reading an already saved report.
    request_json(GOOGLE + "?fields=spreadsheetId", token)
    day = report_date()
    with LOCK, closing(sqlite3.connect(os.environ.get("UTOOL_DB", "reports.sqlite3"), timeout=30)) as db, db:
        db.execute("CREATE TABLE IF NOT EXISTS reports(day TEXT PRIMARY KEY, state TEXT NOT NULL, payload TEXT NOT NULL)")
        previous = db.execute("SELECT day, payload FROM reports WHERE state='pending' ORDER BY day LIMIT 1").fetchone()
        if previous:
            pending = json.loads(previous[1])
            recover_plan(token, pending)
            db.execute("UPDATE reports SET state='done' WHERE day=?", (previous[0],))
            db.commit()
        existing = db.execute("SELECT payload FROM reports WHERE day=? AND state='done'", (day.isoformat(),)).fetchone()
        if existing:
            saved = json.loads(existing[0])
            return {"date": saved["date"], "text": saved["text"], "alreadyProcessed": True}
        latest = db.execute("SELECT payload FROM reports WHERE state='done' ORDER BY day DESC LIMIT 1").fetchone()
        last_week = date.fromisoformat(json.loads(latest[0])["week"]) if latest else None
        people = read_people(token)
        by_id = {p["steamId"]: p for p in people}
        sanitized, seen = [], set()
        if not isinstance(results, list) or len(results) > 1000:
            raise ValueError("Неверный список игровых результатов")
        for result in results:
            steam_id = str(result.get("steamId", "")).strip().upper()
            if steam_id not in by_id:
                continue
            if steam_id in seen:
                raise ValueError("Повторный игровой результат: " + steam_id)
            seen.add(steam_id)
            points = result.get("restartPoints")
            if not isinstance(points, int) or isinstance(points, bool) or points < 0:
                raise ValueError("Неверное число баллов")
            sanitized.append({"steamId": steam_id, "rank": by_id[steam_id]["rank"], "restartPoints": points})
        if seen != by_id.keys():
            raise ValueError("Игровые результаты не совпадают с текущим младшим составом")
        plan = discipline_plan(people, day, last_week)
        top_scores = set(sorted({p["restartPoints"] for p in sanitized if p["restartPoints"] > 0}, reverse=True)[:3])
        needed = {p["steamId"] for p in sanitized if p["restartPoints"] in top_scores}
        needed.update(p["steamId"] for p in plan["penalties"])
        ids = discord_ids(token, needed)
        plan["text"] = format_report(day, sanitized, plan["penalties"], ids)
        db.execute("INSERT INTO reports VALUES (?, 'pending', ?)", (day.isoformat(), json.dumps(plan)))
        db.commit()  # Persist recovery record BEFORE changing Sheets.
        apply_plan(token, plan)
        db.execute("UPDATE reports SET state='done' WHERE day=?", (day.isoformat(),))
        db.commit()
        return {"date": plan["date"], "text": plan["text"], "alreadyProcessed": False}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, data):
        body = json.dumps(data, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/health":
            self.reply(200, {"ok": True, "discordConfigured": bool(os.environ.get("DISCORD_TOKEN") and os.environ.get("DISCORD_GUILD_ID"))})
        else:
            self.reply(404, {"error": "Not found"})

    def do_POST(self):
        if self.path != "/v1/finalize":
            return self.reply(404, {"error": "Not found"})
        token = self.headers.get("Authorization", "")
        if not token.startswith("Bearer ") or len(token) > 8192:
            return self.reply(401, {"error": "Нужен вход в Google"})
        try:
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 < length <= 256000:
                raise ValueError("Неверный размер запроса")
            payload = json.loads(self.rfile.read(length))
            if payload.get("date") != report_date().isoformat():
                raise ValueError("Отчётный день изменился. Старые результаты не обработаны.")
            self.reply(200, finalize(token, payload.get("results")))
        except ValueError as error:
            self.reply(400, {"error": str(error)})
        except Exception:
            self.reply(503, {"error": "Не удалось завершить итоги. Повторите запрос; журнал защищает от повторного начисления."})


if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", 8765), Handler).serve_forever()
