"""Pure daily-report rules. No network calls or spreadsheet mutations."""
from datetime import datetime, timedelta, timezone
import re

MSK = timezone(timedelta(hours=3))
CURATOR_ROLE_ID = "1273038671997698122"


def report_date(now=None):
    now = now or datetime.now(timezone.utc)
    if now.tzinfo is None:
        raise ValueError("Expected a timezone-aware timestamp")
    return now.astimezone(MSK).date() - timedelta(days=1)


def week_start(day):
    return day - timedelta(days=day.weekday())


def junior(rank):
    return bool(re.fullmatch(r"[1-4]_lvl", str(rank).strip(), re.I))


def discipline_plan(people, day, last_processed_week):
    """Caller must lock the shared journal and reject already processed days.

    People must be read from live Q/S cells after rating formulas recalculate.
    Only actual junior employee rows with SteamIDs are considered.
    The returned values are a plan, not confirmation that a warning was issued.
    """
    current_week = week_start(day)
    if last_processed_week and current_week < last_processed_week:
        raise ValueError("Нельзя обработать прошлую неделю после новой")
    reset = (last_processed_week is not None and current_week > last_processed_week)
    reset = reset or (last_processed_week is None and day.weekday() == 0)
    updates, penalties, seen = [], [], set()
    for person in people:
        if not junior(person.get("rank")):
            continue
        steam_id = str(person.get("steamId", "")).strip().upper()
        if not re.fullmatch(r"STEAM_[0-5]:[01]:\d+", steam_id):
            raise ValueError("У сотрудника отсутствует корректный SteamID")
        if steam_id in seen:
            raise ValueError("Повторяющийся SteamID: " + steam_id)
        seen.add(steam_id)
        row = person.get("row")
        if not isinstance(row, int) or isinstance(row, bool) or row < 21:
            raise ValueError("Неверная строка младшего сотрудника")
        raw = str(person.get("counter", "")).strip()
        if raw and not re.fullmatch(r"\d+", raw):
            raise ValueError(f"Некорректный счётчик S{row}")
        count = 0 if reset else int(raw or 0)
        status = str(person.get("status", "")).strip().casefold()
        if status not in ("сдал", "не сдал", "инактив", "inactive"):
            raise ValueError(f"Неизвестный статус Q{row}: {status}")
        value = "" if reset else raw
        if status == "не сдал":
            count = count + 1 if count < 4 else count
            value = str(count)
            penalties.append({"steamId": steam_id,
                              "kind": "warn" if count >= 4 else "reprimand"})
        if value != raw:
            updates.append({"range": f"'Рейтинг'!S{row}", "old": raw, "value": value})
    return {"date": day.isoformat(), "week": current_week.isoformat(),
            "updates": updates, "penalties": penalties}


def resolve_member(tag, members):
    """Prefer exact account username; never guess from partial display names."""
    tag = str(tag).strip().lstrip("@").casefold()
    if not tag:
        raise ValueError("Пустой DiscordTag")
    exact = []
    aliases = []
    for member in members:
        user = member["user"]
        username = user.get("username", "")
        discriminator = user.get("discriminator", "0")
        full = f"{username}#{discriminator}" if discriminator != "0" else username
        if tag == full.casefold() or (discriminator == "0" and tag == username.casefold()):
            exact.append(str(user["id"]))
        if tag in {str(member.get("nick") or "").casefold(),
                   str(user.get("global_name") or "").casefold()}:
            aliases.append(str(user["id"]))
    matches = set(exact or aliases)
    if len(matches) != 1:
        raise ValueError(f"Discord: {'не найден' if not matches else 'неоднозначный ник'} @{tag}")
    return matches.pop()


def mention(user_id):
    if not re.fullmatch(r"\d{17,20}", str(user_id)):
        raise ValueError("Для упоминания нужен подтверждённый Discord ID")
    return f"<@{user_id}>"


def points_word(points):
    if 11 <= points % 100 <= 14:
        return "баллов"
    return "балл" if points % 10 == 1 else "балла" if 2 <= points % 10 <= 4 else "баллов"


def format_report(day, results, penalties, discord_ids):
    eligible = [p for p in results if junior(p.get("tableRank", p.get("rank")))
                and isinstance(p.get("restartPoints"), int) and p["restartPoints"] > 0]
    groups = sorted({p["restartPoints"] for p in eligible}, reverse=True)[:3]
    def tag(steam_id):
        key = str(steam_id).strip().upper()
        if key not in discord_ids:
            raise ValueError("Не найден Discord для " + key)
        return mention(discord_ids[key])
    lines = [f"## Итоги {day:%d.%m}", ""]
    for place in range(1, 4):
        if place > len(groups):
            lines.append(f"`{place} место:` Нет.")
            continue
        score = groups[place - 1]
        names = " ".join(dict.fromkeys(tag(p["steamId"]) for p in eligible if p["restartPoints"] == score))
        suffix = ""
        if place == 1:
            suffix = (f" (за наградой — к <@&{CURATOR_ROLE_ID}>)" if score >= 100
                      else " (награда от 100 баллов)")
        lines.append(f"`{place} место:` {names} → {score} {points_word(score)}{suffix}")
    for kind, label in (("reprimand", "Преды"), ("warn", "Варны")):
        names = list(dict.fromkeys(tag(p["steamId"]) for p in penalties if p["kind"] == kind))
        if names:
            if lines[-1] != "" and not lines[-1].startswith(">"):
                lines.append("")
            lines.append(f"> {label} по adm1.2: {' '.join(names)}")
    return "\n".join(lines)
