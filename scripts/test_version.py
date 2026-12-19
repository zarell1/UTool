#!/usr/bin/env python3
"""Unit tests for scripts/version.py."""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import version as vmod


class VersionTests(unittest.TestCase):
    def test_parse_strict_and_rejections(self):
        self.assertEqual(str(vmod.parse_strict("1.0.100.0")), "1.0.100.0")
        self.assertEqual(str(vmod.parse_strict("v1.0.100.2")), "1.0.100.2")
        for bad in [
            "",
            "1.0.100",
            "1.0.01.0",
            "1.0.100.0-fix1",
            "v1",
            "abc",
            "70000.0.0.0",
        ]:
            with self.assertRaises(ValueError, msg=f"Should reject {bad!r}"):
                vmod.parse_strict(bad)

    def test_compute_next_all_four_modes(self):
        self.assertEqual(str(vmod.compute_next(vmod.parse_strict("1.0.100.9"), "patch")), "1.0.100.10")
        self.assertEqual(str(vmod.compute_next(vmod.parse_strict("1.0.100.15"), "build")), "1.0.101.0")
        self.assertEqual(str(vmod.compute_next(vmod.parse_strict("1.0.101.5"), "minor")), "1.1.102.0")
        self.assertEqual(str(vmod.compute_next(vmod.parse_strict("1.1.102.3"), "major")), "2.0.103.0")

    def test_migration_from_legacy_tags(self):
        with tempfile.TemporaryDirectory() as td:
            vf = Path(td) / "VERSION"
            vf.write_text("1.0.100.0\n", encoding="utf-8")
            res1 = vmod.resolve_release_version(bump="patch", existing_tags=["v1"], repo_version_file=vf)
            self.assertEqual(str(res1), "1.0.100.0")
            res2 = vmod.resolve_release_version(bump="patch", existing_tags=["v1.0.43", "v1"], repo_version_file=vf)
            self.assertEqual(str(res2), "1.0.100.0")

    def test_immutability_and_monotonic_guards(self):
        existing = ["v1.0.100.0", "v1.0.100.1"]
        # Automatic bumps pick next after highest 4-part tag.
        self.assertEqual(str(vmod.resolve_release_version(bump="patch", existing_tags=existing)), "1.0.100.2")
        self.assertEqual(str(vmod.resolve_release_version(bump="build", existing_tags=existing)), "1.0.101.0")
        self.assertEqual(str(vmod.resolve_release_version(bump="minor", existing_tags=existing)), "1.1.101.0")
        self.assertEqual(str(vmod.resolve_release_version(bump="major", existing_tags=existing)), "2.0.101.0")

        # Duplicate rejected.
        with self.assertRaises(ValueError):
            vmod.resolve_release_version(explicit="1.0.100.1", existing_tags=existing)
        # Downgrade rejected.
        with self.assertRaises(ValueError):
            vmod.resolve_release_version(explicit="1.0.99.0", existing_tags=existing)
        # Minor bump without build bump rejected.
        with self.assertRaises(ValueError):
            vmod.resolve_release_version(explicit="1.1.100.0", existing_tags=existing)
        # Build jump without patch reset rejected.
        with self.assertRaises(ValueError):
            vmod.resolve_release_version(explicit="1.0.101.1", existing_tags=existing)
        # Valid explicit accepted.
        self.assertEqual(
            str(vmod.resolve_release_version(explicit="1.0.101.0", existing_tags=existing)),
            "1.0.101.0",
        )

    def test_cargo_semver_mapping(self):
        self.assertEqual(vmod.parse_strict("1.0.100.0").cargo_semver, "1.0.100")
        self.assertEqual(vmod.parse_strict("1.0.100.2").cargo_semver, "1.0.100+2")


if __name__ == "__main__":
    unittest.main()
