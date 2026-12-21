import unittest

from sync_discord_ids import (
    build_member_index,
    canonical_steam_key,
    normalize_discord_value,
    parse_common_table_roster,
    reconcile_bindings,
)


class SyncDiscordIdsTests(unittest.TestCase):
    def test_canonical_steam_key_matches_rust(self) -> None:
        id64 = str(76561197960265728 + 123456 * 2 + 1)
        self.assertEqual(canonical_steam_key("STEAM_0:1:123456"), "STEAM_0:1:123456")
        self.assertEqual(canonical_steam_key("steam_1:1:123456\u200b"), "STEAM_0:1:123456")
        self.assertEqual(canonical_steam_key(f"\ufeff{id64}\u00a0"), "STEAM_0:1:123456")
        self.assertIsNone(canonical_steam_key("invalid"))

    def test_normalize_discord_value_handles_edge_cases(self) -> None:
        self.assertEqual(normalize_discord_value("<@!123456789012345678>"), ("id", "123456789012345678"))
        self.assertEqual(normalize_discord_value("@@User#0"), ("tag", "User"))
        self.assertEqual(normalize_discord_value("1.27E+18"), ("invalid", ""))
        self.assertEqual(normalize_discord_value("-"), ("empty", ""))
        self.assertEqual(normalize_discord_value("нет"), ("empty", ""))
        self.assertEqual(normalize_discord_value("@everyone"), ("empty", ""))

    def test_parse_common_table_roster_handles_shifted_blocks_and_false_header(self) -> None:
        rows = [
            ["#", "Ранг", "Ник", "SteamID", "DiscordTag", "Варны"],
            ["1", "6_lvl", "Senior", "STEAM_0:0:100", "senior_tag", "0/3"],
            ["#", "Ранг", "Причина", "Ник", "SteamID", "Возраст", "DiscordTag", "DiscordID"],
            ["2", "2_lvl", "предупредил заранее", "Junior", "STEAM_0:1:200", "19", "@junior_tag", "123456789012345678"],
        ]
        roster = parse_common_table_roster(rows)
        self.assertEqual(len(roster), 2)
        by_steam = {item["steamId"]: item for item in roster}
        self.assertEqual(by_steam["STEAM_0:0:100"]["discordTag"], "senior_tag")
        self.assertEqual(by_steam["STEAM_0:0:200" if False else "STEAM_0:1:200"]["discordId"], "123456789012345678")

    def test_build_member_index_filters_roles_and_rejects_collisions(self) -> None:
        members = [
            {"user": {"id": "111111111111111111", "username": "alice", "bot": False}, "roles": ["r_admin"]},
            {"user": {"id": "222222222222222222", "username": "bob", "bot": False}, "roles": ["r_user"]},
            {"user": {"id": "333333333333333333", "username": "dup", "bot": False}, "roles": ["r_admin"]},
            {"user": {"id": "444444444444444444", "username": "DUP", "bot": False}, "roles": ["r_admin"]},
        ]
        resolved, collisions = build_member_index(members, {"r_admin"})
        self.assertIn("alice", resolved)
        self.assertNotIn("bob", resolved)
        self.assertNotIn("dup", resolved)
        self.assertEqual(collisions, {"dup"})

    def test_reconcile_bindings_preserves_pinned_and_handles_changes(self) -> None:
        roster = [
            {"steamId": "STEAM_0:0:1", "discordTag": "same_tag", "discordId": ""},
            {"steamId": "STEAM_0:0:2", "discordTag": "new_tag", "discordId": ""},
            {"steamId": "STEAM_0:0:3", "discordTag": "any", "discordId": "999999999999999999"},
        ]
        existing = {
            "STEAM_0:0:1": {"discordTag": "same_tag", "discordId": "111111111111111111", "discordUsername": "same_tag"},
            "STEAM_0:0:2": {"discordTag": "old_tag", "discordId": "222222222222222222", "discordUsername": "old_tag"},
        }
        member_index = {
            "same_tag": ("888888888888888888", "same_tag"),
            "new_tag": ("333333333333333333", "new_tag"),
        }
        rows, stats = reconcile_bindings(roster, existing, member_index, "2026-12-21T20:00:00Z")
        self.assertEqual(stats["pinned"], 1)
        self.assertEqual(stats["direct_id"], 1)
        self.assertEqual(stats["resolved"], 3)
        by_steam = {r[0]: r for r in rows[1:]}
        # Pinned ID must stay 111... instead of being hijacked to 888...
        self.assertEqual(by_steam["STEAM_0:0:1"][2], "111111111111111111")
        # Tag changed -> updated to 333...
        self.assertEqual(by_steam["STEAM_0:0:2"][2], "333333333333333333")
        # Direct ID passed through.
        self.assertEqual(by_steam["STEAM_0:0:3"][2], "999999999999999999")


if __name__ == "__main__":
    unittest.main()
