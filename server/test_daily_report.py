import unittest
from datetime import date, datetime, timezone
from daily_report import discipline_plan, format_report, report_date, resolve_member


class DailyReportTests(unittest.TestCase):
    def person(self, **changes):
        return dict({"row": 21, "rank": "4_lvl", "steamId": "STEAM_0:1:1",
                     "counter": "3", "status": "Не сдал", "restartPoints": 200}, **changes)

    def test_moscow_yesterday(self):
        self.assertEqual(report_date(datetime(2026, 9, 6, 21, tzinfo=timezone.utc)), date(2026, 9, 6))

    def test_four_means_warn(self):
        plan = discipline_plan([self.person()], date(2026, 9, 6), date(2026, 8, 31))
        self.assertEqual(plan["updates"][0]["value"], "4")
        self.assertEqual(plan["penalties"][0]["kind"], "warn")

    def test_manual_five_not_changed(self):
        plan = discipline_plan([self.person(counter="5")], date(2026, 9, 6), date(2026, 8, 31))
        self.assertEqual(plan["updates"], [])
        self.assertEqual(len(plan["penalties"]), 1)

    def test_pass_inactive_and_senior_untouched(self):
        for changes in ({"status": "Сдал"}, {"status": "Инактив"}, {"rank": "5_lvl", "row": 10}):
            plan = discipline_plan([self.person(**changes)], date(2026, 9, 6), date(2026, 8, 31))
            self.assertEqual(plan["updates"], [])
            self.assertEqual(plan["penalties"], [])

    def test_new_reporting_week_resets_before_increment(self):
        plan = discipline_plan([self.person(counter="5")], date(2026, 9, 7), date(2026, 8, 31))
        self.assertEqual(plan["updates"][0]["value"], "1")
        self.assertEqual(plan["penalties"][0]["kind"], "reprimand")

    def test_duplicate_rejected(self):
        with self.assertRaises(ValueError):
            discipline_plan([self.person(), self.person(row=22)], date(2026, 9, 6), None)

    def test_report_ties_zero_and_mentions(self):
        people = [self.person(), self.person(steamId="STEAM_0:1:2"),
                  self.person(steamId="STEAM_0:1:3", restartPoints=22),
                  self.person(steamId="STEAM_0:1:4", restartPoints=0)]
        ids = {f"STEAM_0:1:{i}": str(100000000000000000 + i) for i in range(1, 5)}
        text = format_report(date(2026, 9, 4), people, [], ids)
        self.assertIn("200 баллов", text)
        self.assertIn("22 балла", text)
        self.assertIn("`3 место:` Нет.", text)
        self.assertIn("<@&1273038671997698122>", text)
        self.assertNotIn(ids["STEAM_0:1:4"], text)

    def test_ambiguous_discord_not_guessed(self):
        members = [{"nick": "Same", "user": {"id": str(i), "username": str(i)}} for i in (1, 2)]
        with self.assertRaises(ValueError):
            resolve_member("Same", members)


if __name__ == "__main__":
    unittest.main()
