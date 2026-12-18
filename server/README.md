# UTool reports

Python 3.12 standard-library service. Telegram runs independently and is not modified.
HTTPS is terminated by Caddy; the Python listener is loopback-only.

Secrets: `/etc/utool-reports.env` (root-owned, mode 600):

```
DISCORD_TOKEN=<bot token>
DISCORD_GUILD_ID=1273038671985250358
```

Enable **Server Members Intent** for this Discord bot. No message sending or
moderation is performed. The service resolves usernames to mention IDs.

The desktop sends a short-lived Google access token over HTTPS. Tokens are used
for the fixed moderation spreadsheet and are never persisted in the journal.

`POST /v1/finalize` accepts `{ "results": [...] }`. It runs AFTER the existing
rating fill, reads Q/S, resolves all required Discord mentions, then journals and
updates junior counters. Copy only accesses a previously prepared text in UTool.
A failed finalization may be retried with Copy without filling hours again.

Journal: `/var/lib/utool-reports/reports.sqlite3`. Back up this file: losing it
loses cross-computer duplicate protection. Run only one service instance.
Discord bindings persist separately in `reports.sqlite3.bindings`; include it in
backups as well. First successful resolution saves guild + SteamID -> Discord ID.
Subsequent requests use that ID even if the nickname changes or is reused. If the
account leaves the guild, processing stops instead of silently rebinding to another
person. Changing the actual Discord account requires an explicit administrative
correction of the binding. Existing bindings are never overwritten from sheet tags.
The current sheet layout reads junior rows from `Рейтинг!B21:S1000`: status is Q,
counter is S. Project rows 7–10 and senior rows 12–20 are ignored. Reports and counters use yesterday in Moscow, with resets at the first processed
report of a new week. Existing senior counters are never changed.
First deployment outside Monday retains existing counters because their week
cannot safely be inferred. Manual counters >=4 remain unchanged on a miss.

The journal records a pending plan before a Sheets atomic batch update. Recovery
compares expected old/new counter values before retrying. Mixed/manual changes
block automated recovery. Simultaneous human editing is not locked by Google
Sheets: avoid editing S while a report is being finalized.

The existing local Undo restores hours/points only; it does not undo the shared
daily journal or S counters. A report is a fixed daily snapshot after finalization.
No warnings are automatically issued inside the game or Discord.

Tests: `python -m unittest discover -s server -p "test_*.py"`.
