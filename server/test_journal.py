import json
import os
import sqlite3
import tempfile
import unittest
from datetime import date
from unittest.mock import patch

import app


class JournalTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.env = patch.dict(os.environ, UTOOL_DB=os.path.join(self.temp.name, "test.db"))
        self.env.start()
        self.person = {"row": 21, "rank": "4_lvl", "steamId": "STEAM_0:1:1",
                       "status": "Не сдал", "counter": "3"}
        self.results = [{"steamId": "STEAM_0:1:1", "restartPoints": 200}]

    def tearDown(self):
        self.env.stop()
        self.temp.cleanup()

    def test_repeated_day_never_rewrites_counter(self):
        with patch.object(app, "request_json", return_value={}), \
             patch.object(app, "report_date", return_value=date(2026, 9, 6)), \
             patch.object(app, "read_people", return_value=[self.person]), \
             patch.object(app, "discord_ids", return_value={"STEAM_0:1:1": "100000000000000001"}), \
             patch.object(app, "apply_plan") as apply:
            first = app.finalize("Bearer test", self.results)
            second = app.finalize("Bearer test", self.results)
            self.assertEqual(first["text"], second["text"])
            self.assertTrue(second["alreadyProcessed"])
            self.assertEqual(apply.call_count, 1)

    def test_crash_after_sheet_write_recovers_without_increment(self):
        def write_and_disconnect(token, plan):
            self.person["counter"] = "4"
            raise TimeoutError("simulated response loss")
        with patch.object(app, "request_json", return_value={}), \
             patch.object(app, "report_date", return_value=date(2026, 9, 6)), \
             patch.object(app, "read_people", return_value=[self.person]), \
             patch.object(app, "discord_ids", return_value={"STEAM_0:1:1": "100000000000000001"}), \
             patch.object(app, "apply_plan", side_effect=write_and_disconnect) as apply:
            with self.assertRaises(TimeoutError):
                app.finalize("Bearer test", self.results)
            recovered = app.finalize("Bearer test", self.results)
            self.assertTrue(recovered["alreadyProcessed"])
            self.assertEqual(apply.call_count, 1)

    def test_failed_discord_lookup_never_writes(self):
        with patch.object(app, "request_json", return_value={}), \
             patch.object(app, "report_date", return_value=date(2026, 9, 6)), \
             patch.object(app, "read_people", return_value=[self.person]), \
             patch.object(app, "discord_ids", side_effect=ValueError("ambiguous")), \
             patch.object(app, "apply_plan") as apply:
            with self.assertRaises(ValueError):
                app.finalize("Bearer test", self.results)
            apply.assert_not_called()


if __name__ == "__main__":
    unittest.main()
