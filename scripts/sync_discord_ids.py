from __future__ import annotations

import base64
import datetime as dt
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

INVISIBLE_CHARS = ("\u200b", "\u200c", "\u200d", "\ufeff")
STEAM_LEGACY_RE = re.compile(r"^STEAM_[0-5]:([01]):(\d+)$", re.IGNORECASE)
STEAM_64_RE = re.compile(r"^7656119(\d{10})$")
SNOWFLAKE_RE = re.compile(r"^\d{17,20}$")
SCIENTIFIC_ID_RE = re.compile(r"^\d+(?:[.,]\d+)?e\+?\d+$", re.IGNORECASE)
STEAM64_BASE = 76561197960265728
PLACEHOLDERS = {"", "-", "*", "\u2014", "\u2013", "н/д", "none", "нет", "false", "null", "no"}


def strip_invisible_and_trim(raw: Any) -> str:
    text = str(raw if raw is not None else "")
    for ch in INVISIBLE_CHARS:
        text = text.replace(ch, "")
    return text.replace("\u00a0", " ").replace("\r", " ").replace("\n", " ").strip()


def canonical_steam_key(raw: Any) -> str | None:
    clean = strip_invisible_and_trim(raw)
    if not clean:
        return None
    m = STEAM_LEGACY_RE.match(clean)
    if m:
        return f"STEAM_0:{m.group(1)}:{m.group(2)}"
    if STEAM_64_RE.match(clean):
        id64 = int(clean)
        if id64 >= STEAM64_BASE:
            offset = id64 - STEAM64_BASE
            return f"STEAM_0:{offset % 2}:{offset // 2}"
    return None


def normalize_discord_value(raw: Any) -> tuple[str, str]:
    clean = strip_invisible_and_trim(raw)
    if not clean or clean.lower() in PLACEHOLDERS:
        return ("empty", "")
    if SCIENTIFIC_ID_RE.match(clean):
        return ("invalid", "")
    if clean.startswith("<@!") and clean.endswith(">"):
        clean = clean[3:-1].strip()
    elif clean.startswith("<@") and clean.endswith(">"):
        clean = clean[2:-1].strip()
    if SNOWFLAKE_RE.match(clean):
        return ("id", clean)
    tag = clean.lstrip("@").strip()
    if tag.endswith("#0"):
        tag = tag[:-2].strip()
    tag = tag.replace("`", "").strip()
    if not tag or tag.lower() in PLACEHOLDERS or tag.lower() in {"everyone", "here"}:
        return ("empty", "")
    return ("tag", tag)


def parse_common_table_roster(rows: list[list[Any]]) -> list[dict[str, str]]:
    roster: dict[str, dict[str, str]] = {}
    steam_col = 6
    discord_tag_col: int | None = None
    discord_id_col: int | None = None

    for row in rows:
        if not row:
            continue
        row_has_steam = any(canonical_steam_key(c) is not None for c in row)
        if not row_has_steam:
            header_matches = 0
            next_steam = steam_col
            next_tag: int | None = None
            next_id: int | None = None
            for idx, raw_cell in enumerate(row):
                trimmed = strip_invisible_and_trim(raw_cell)
                if not trimmed or len(trimmed) > 40:
                    continue
                low = trimmed.lower()
                if "steamid" in low or low in {"steam", "стим"}:
                    next_steam = idx
                    header_matches += 1
                elif low in {"discordid", "discord id", "дс id", "ds id"}:
                    next_id = idx
                    header_matches += 1
                elif "discord" in low or "дискорд" in low or low in {"ds", "дс"}:
                    next_tag = idx
                    header_matches += 1
                elif low in {"ник", "nick"} or "ранг" in low or "варн" in low or "бесед" in low:
                    header_matches += 1
            if header_matches >= 2:
                steam_col = next_steam
                discord_tag_col = next_tag
                discord_id_col = next_id
                continue

        steam_raw = row[steam_col] if steam_col < len(row) else ""
        steam_key = canonical_steam_key(steam_raw)
        if not steam_key:
            continue
        tag_raw = row[discord_tag_col] if discord_tag_col is not None and discord_tag_col < len(row) else ""
        id_raw = row[discord_id_col] if discord_id_col is not None and discord_id_col < len(row) else ""
        existing = roster.setdefault(steam_key, {"steamId": steam_key, "discordTag": "", "discordId": ""})
        tag_clean = strip_invisible_and_trim(tag_raw)
        id_clean = strip_invisible_and_trim(id_raw)
        if not existing["discordTag"] and tag_clean:
            existing["discordTag"] = tag_clean
        if not existing["discordId"] and id_clean:
            existing["discordId"] = id_clean

    return [roster[k] for k in sorted(roster.keys())]


def parse_existing_bindings(rows: list[list[Any]]) -> dict[str, dict[str, str]]:
    bindings: dict[str, dict[str, str]] = {}
    steam_col, tag_col, id_col, user_col = 0, 1, 2, 3
    for i, row in enumerate(rows):
        if not row:
            continue
        if i == 0:
            matched = 0
            for idx, raw in enumerate(row):
                low = strip_invisible_and_trim(raw).lower()
                if "steam" in low:
                    steam_col = idx
                    matched += 1
                elif "discordid" in low or low == "discord id":
                    id_col = idx
                    matched += 1
                elif "username" in low:
                    user_col = idx
                    matched += 1
                elif "tag" in low or "discord" in low:
                    tag_col = idx
                    matched += 1
            if matched >= 2:
                continue
        steam_key = canonical_steam_key(row[steam_col] if steam_col < len(row) else "")
        if not steam_key:
            continue
        id_kind, id_val = normalize_discord_value(row[id_col] if id_col < len(row) else "")
        if id_kind != "id":
            continue
        bindings[steam_key] = {
            "discordTag": strip_invisible_and_trim(row[tag_col] if tag_col < len(row) else ""),
            "discordId": id_val,
            "discordUsername": strip_invisible_and_trim(row[user_col] if user_col < len(row) else ""),
        }
    return bindings


def build_member_index(
    members: list[dict[str, Any]],
    allowed_role_ids: set[str] | None = None,
) -> tuple[dict[str, tuple[str, str]], set[str]]:
    candidates: dict[str, list[tuple[str, str]]] = {}
    role_filter = {r.strip() for r in (allowed_role_ids or set()) if r.strip()}
    for member in members:
        user = member.get("user") or {}
        if user.get("bot"):
            continue
        if role_filter:
            roles = {str(r) for r in (member.get("roles") or [])}
            if not (roles & role_filter):
                continue
        uid = str(user.get("id") or "").strip()
        username = strip_invisible_and_trim(user.get("username") or "")
        if not SNOWFLAKE_RE.match(uid) or not username:
            continue
        candidates.setdefault(username.lower(), []).append((uid, username))

    resolved: dict[str, tuple[str, str]] = {}
    collisions: set[str] = set()
    for key, entries in candidates.items():
        unique_ids = {uid for uid, _ in entries}
        if len(unique_ids) == 1:
            resolved[key] = entries[0]
        else:
            collisions.add(key)
    return resolved, collisions


def reconcile_bindings(
    roster: list[dict[str, str]],
    existing_bindings: dict[str, dict[str, str]],
    member_index: dict[str, tuple[str, str]],
    now_utc: str,
) -> tuple[list[list[str]], dict[str, int]]:
    output_rows: list[list[str]] = [
        ["SteamID", "DiscordTag", "DiscordID", "DiscordUsername", "UpdatedAtUtc"]
    ]
    stats = {"total": 0, "resolved": 0, "pinned": 0, "direct_id": 0, "unresolved": 0}

    for entry in roster:
        steam_key = entry["steamId"]
        raw_tag = entry.get("discordTag", "")
        raw_id = entry.get("discordId", "")
        id_kind, id_val = normalize_discord_value(raw_id)
        tag_kind, tag_val = normalize_discord_value(raw_tag)
        prev = existing_bindings.get(steam_key)
        stats["total"] += 1

        if id_kind == "id":
            stats["direct_id"] += 1
            stats["resolved"] += 1
            output_rows.append([steam_key, tag_val if tag_kind == "tag" else raw_tag, id_val, prev["discordUsername"] if prev else "", now_utc])
            continue

        if tag_kind == "id":
            stats["direct_id"] += 1
            stats["resolved"] += 1
            output_rows.append([steam_key, tag_val, tag_val, prev["discordUsername"] if prev else "", now_utc])
            continue

        if tag_kind == "tag":
            prev_kind, prev_tag = normalize_discord_value(prev["discordTag"]) if prev else ("empty", "")
            # Keep pinned binding when tag did not change to prevent tag spoofing/hijacking.
            if prev and prev_kind == "tag" and prev_tag.lower() == tag_val.lower():
                stats["pinned"] += 1
                stats["resolved"] += 1
                output_rows.append([steam_key, tag_val, prev["discordId"], prev.get("discordUsername", ""), now_utc])
                continue
            found = member_index.get(tag_val.lower())
            if found:
                uid, username = found
                stats["resolved"] += 1
                output_rows.append([steam_key, tag_val, uid, username, now_utc])
                continue

        stats["unresolved"] += 1
    return output_rows, stats


def _b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _http_json(
    url: str,
    method: str = "GET",
    headers: dict[str, str] | None = None,
    body: dict[str, Any] | bytes | None = None,
    timeout: int = 30,
) -> tuple[int, Any, dict[str, str]]:
    payload: bytes | None = None
    req_headers = dict(headers or {})
    if isinstance(body, dict):
        payload = json.dumps(body).encode("utf-8")
        req_headers.setdefault("Content-Type", "application/json")
    elif isinstance(body, bytes):
        payload = body
    req = urllib.request.Request(url, data=payload, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            resp_headers = {k.lower(): v for k, v in resp.headers.items()}
            try:
                data = json.loads(raw) if raw else {}
            except json.JSONDecodeError:
                data = raw
            return resp.status, data, resp_headers
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        resp_headers = {k.lower(): v for k, v in err.headers.items()}
        try:
            data = json.loads(raw) if raw else {}
        except json.JSONDecodeError:
            data = raw
        return err.code, data, resp_headers


def fetch_google_access_token(sa_info: dict[str, Any]) -> str:
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import padding

    now = int(time.time())
    header = _b64url(json.dumps({"alg": "RS256", "typ": "JWT"}).encode("utf-8"))
    claims = _b64url(
        json.dumps(
            {
                "iss": sa_info["client_email"],
                "scope": "https://www.googleapis.com/auth/spreadsheets",
                "aud": sa_info.get("token_uri", "https://oauth2.googleapis.com/token"),
                "iat": now,
                "exp": now + 3600,
            }
        ).encode("utf-8")
    )
    signing_input = f"{header}.{claims}".encode("ascii")
    private_key = serialization.load_pem_private_key(sa_info["private_key"].encode("utf-8"), password=None)
    signature = private_key.sign(signing_input, padding.PKCS1v15(), hashes.SHA256())
    jwt_token = f"{header}.{claims}.{_b64url(signature)}"

    form = urllib.parse.urlencode(
        {
            "grant_type": "urn:ietf:params:oauth:grant-type:jwt-bearer",
            "assertion": jwt_token,
        }
    ).encode("ascii")
    status, data, _ = _http_json(
        sa_info.get("token_uri", "https://oauth2.googleapis.com/token"),
        method="POST",
        headers={"Content-Type": "application/x-www-form-urlencoded"},
        body=form,
    )
    if status != 200 or not isinstance(data, dict) or not data.get("access_token"):
        raise RuntimeError(f"Google OAuth token exchange failed: HTTP {status}")
    return str(data["access_token"])


def fetch_all_guild_members(bot_token: str, guild_id: str) -> list[dict[str, Any]]:
    members: list[dict[str, Any]] = []
    after = "0"
    headers = {
        "Authorization": f"Bot {bot_token}",
        "User-Agent": "DiscordBot (https://github.com/zarell1/UTool, 1.0)",
    }
    for _ in range(200):
        url = f"https://discord.com/api/v10/guilds/{guild_id}/members?limit=1000&after={after}"
        for attempt in range(5):
            status, data, resp_headers = _http_json(url, headers=headers, timeout=30)
            if status == 429:
                retry = float(resp_headers.get("retry-after", "2"))
                time.sleep(min(max(retry, 0.5), 30.0))
                continue
            if status != 200 or not isinstance(data, list):
                raise RuntimeError(f"Discord API /members failed: HTTP {status}")
            break
        else:
            raise RuntimeError("Discord API rate limit exceeded after retries")
        if not data:
            break
        members.extend(data)
        last_uid = str((data[-1].get("user") or {}).get("id") or "")
        if len(data) < 1000 or not SNOWFLAKE_RE.match(last_uid):
            break
        after = last_uid
        time.sleep(0.25)
    return members


def ensure_hidden_sheet(token: str, spreadsheet_id: str, sheet_title: str) -> int:
    auth = {"Authorization": f"Bearer {token}"}
    meta_url = (
        f"https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}"
        "?fields=sheets.properties(sheetId,title,hidden)"
    )
    status, data, _ = _http_json(meta_url, headers=auth)
    if status != 200 or not isinstance(data, dict):
        raise RuntimeError(f"Google Sheets metadata read failed: HTTP {status}")
    for sheet in data.get("sheets") or []:
        props = sheet.get("properties") or {}
        if props.get("title") == sheet_title:
            return int(props["sheetId"])

    add_url = f"https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}:batchUpdate"
    status, created, _ = _http_json(
        add_url,
        method="POST",
        headers=auth,
        body={
            "requests": [
                {
                    "addSheet": {
                        "properties": {
                            "title": sheet_title,
                            "hidden": True,
                            "gridProperties": {"rowCount": 1000, "columnCount": 6},
                        }
                    }
                }
            ]
        },
    )
    if status != 200 or not isinstance(created, dict):
        raise RuntimeError(f"Failed to create hidden sheet '{sheet_title}': HTTP {status}")
    return int(created["replies"][0]["addSheet"]["properties"]["sheetId"])


def read_sheet_values(token: str, spreadsheet_id: str, range_a1: str) -> list[list[Any]]:
    encoded = urllib.parse.quote(range_a1, safe="!:'")
    url = f"https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{encoded}"
    status, data, _ = _http_json(url, headers={"Authorization": f"Bearer {token}"})
    if status == 400:
        return []
    if status != 200 or not isinstance(data, dict):
        raise RuntimeError(f"Failed to read range {range_a1}: HTTP {status}")
    return data.get("values") or []


def write_hidden_ids_sheet(
    token: str,
    spreadsheet_id: str,
    sheet_id: int,
    sheet_title: str,
    rows: list[list[str]],
) -> None:
    auth = {"Authorization": f"Bearer {token}"}
    batch_url = f"https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}:batchUpdate"
    # Force column C (DiscordID) to TEXT so 18-digit Snowflake IDs are never converted to floats.
    status, _, _ = _http_json(
        batch_url,
        method="POST",
        headers=auth,
        body={
            "requests": [
                {
                    "repeatCell": {
                        "range": {
                            "sheetId": sheet_id,
                            "startRowIndex": 0,
                            "endRowIndex": max(len(rows) + 50, 1000),
                            "startColumnIndex": 0,
                            "endColumnIndex": 5,
                        },
                        "cell": {"userEnteredFormat": {"numberFormat": {"type": "TEXT"}}},
                        "fields": "userEnteredFormat.numberFormat",
                    }
                }
            ]
        },
    )
    if status != 200:
        raise RuntimeError(f"Failed to format hidden sheet '{sheet_title}': HTTP {status}")

    clear_range = urllib.parse.quote(f"'{sheet_title}'!A1:F1000", safe="!:'")
    _http_json(
        f"https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{clear_range}:clear",
        method="POST",
        headers=auth,
        body={},
    )

    write_range = urllib.parse.quote(f"'{sheet_title}'!A1:E{len(rows)}", safe="!:'")
    status, _, _ = _http_json(
        f"https://sheets.googleapis.com/v4/spreadsheets/{spreadsheet_id}/values/{write_range}?valueInputOption=RAW",
        method="PUT",
        headers=auth,
        body={"range": f"'{sheet_title}'!A1:E{len(rows)}", "majorDimension": "ROWS", "values": rows},
    )
    if status != 200:
        raise RuntimeError(f"Failed to write hidden sheet '{sheet_title}': HTTP {status}")


def main() -> int:
    bot_token = os.environ.get("DISCORD_BOT_TOKEN", "").strip()
    guild_id = os.environ.get("DISCORD_GUILD_ID", "").strip()
    spreadsheet_id = os.environ.get("UTOOL_SPREADSHEET_ID", "").strip()
    sa_raw = os.environ.get("GOOGLE_SERVICE_ACCOUNT_JSON", "").strip()
    sheet_title = os.environ.get("DISCORD_IDS_SHEET", "_discord_ids (bot)").strip() or "_discord_ids (bot)"
    role_ids_raw = os.environ.get("DISCORD_ADMIN_ROLE_IDS", "").strip()
    allowed_roles = {r.strip() for r in role_ids_raw.split(",") if r.strip()} if role_ids_raw else None

    if not bot_token or not guild_id or not spreadsheet_id or not sa_raw:
        print("Missing required env vars: DISCORD_BOT_TOKEN, DISCORD_GUILD_ID, UTOOL_SPREADSHEET_ID, GOOGLE_SERVICE_ACCOUNT_JSON", file=sys.stderr)
        return 1

    sa_info = json.loads(sa_raw)
    google_token = fetch_google_access_token(sa_info)
    sheet_id = ensure_hidden_sheet(google_token, spreadsheet_id, sheet_title)
    common_rows = read_sheet_values(google_token, spreadsheet_id, "'Общая таблица'!A1:Z1000")
    existing_rows = read_sheet_values(google_token, spreadsheet_id, f"'{sheet_title}'!A1:E1000")

    roster = parse_common_table_roster(common_rows)
    existing_bindings = parse_existing_bindings(existing_rows)
    members = fetch_all_guild_members(bot_token, guild_id)
    member_index, collisions = build_member_index(members, allowed_roles)

    now_utc = dt.datetime.now(dt.timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")
    output_rows, stats = reconcile_bindings(roster, existing_bindings, member_index, now_utc)
    write_hidden_ids_sheet(google_token, spreadsheet_id, sheet_id, sheet_title, output_rows)

    print(
        f"Sync done: roster={stats['total']}, resolved={stats['resolved']} "
        f"(pinned={stats['pinned']}, direct={stats['direct_id']}), "
        f"unresolved={stats['unresolved']}, collisions={len(collisions)}, members_scanned={len(members)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
