import os
import tempfile
import unittest
from unittest.mock import patch
import app


class BindingTests(unittest.TestCase):
    def test_rename_survives_new_connection_and_reused_name(self):
        with tempfile.TemporaryDirectory() as folder, patch.dict(os.environ, UTOOL_DB=os.path.join(folder, "report.db"), DISCORD_GUILD_ID="guild"):
            first = [{"user": {"id": "100000000000000001", "username": "original"}}]
            with patch.object(app, "discord_members", return_value=first), patch.object(app, "rows", return_value=[["STEAM_0:1:1", "", "original"]]):
                self.assertEqual(app.discord_ids("test", {"STEAM_0:1:1"})["STEAM_0:1:1"], "100000000000000001")
            renamed = [{"user": {"id": "100000000000000001", "username": "newname"}},
                       {"user": {"id": "200000000000000002", "username": "original"}}]
            with patch.object(app, "discord_members", return_value=renamed), patch.object(app, "rows", side_effect=AssertionError("Should use persisted binding")):
                self.assertEqual(app.discord_ids("test", {"STEAM_0:1:1"})["STEAM_0:1:1"], "100000000000000001")
            with patch.object(app, "discord_members", return_value=renamed[1:]):
                with self.assertRaisesRegex(ValueError, "перепривязка отключена"):
                    app.discord_ids("test", {"STEAM_0:1:1"})


if __name__ == "__main__":
    unittest.main()
