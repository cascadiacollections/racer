"""Tests for tools/android_profile.py: the preset it rewrites and the log it reads."""

import unittest
from pathlib import Path

import android_profile as ap

ROOT = Path(__file__).resolve().parent.parent


class PresetTests(unittest.TestCase):
    def test_only_the_android_preset_becomes_the_profiling_package(self):
        before = (ROOT / "export_presets.cfg").read_text(encoding="utf-8")
        after = ap.configure_profile(before)
        self.assertEqual(after.count(f'package/unique_name="{ap.PACKAGE}"'), 1)
        self.assertEqual(after.count(f'package/name="{ap.NAME}"'), 1)
        # The shareware and F-Droid ids are as they were, and nothing else moved.
        for other in ("com.cascadiacollections.racer.shareware", "com.cascadiacollections.racer.foss"):
            self.assertEqual(after.count(f'"{other}"'), before.count(f'"{other}"'))
        changed = [a for a, b in zip(before.splitlines(), after.splitlines()) if a != b]
        self.assertEqual(len(changed), 2)
        self.assertEqual(len(before.splitlines()), len(after.splitlines()))

    def test_a_preset_file_without_one_android_preset_is_refused(self):
        with self.assertRaisesRegex(ValueError, "exactly one preset named Android"):
            ap.configure_profile('[preset.0]\n\nname="Linux"\n\n[preset.0.options]\n')
        twice = '[preset.0]\n\nname="Android"\n\n[preset.0.options]\n\n[preset.1]\n\nname="Android"\n\n[preset.1.options]\n'
        with self.assertRaisesRegex(ValueError, "found 2"):
            ap.configure_profile(twice)
        with self.assertRaisesRegex(ValueError, "exactly one package/unique_name"):
            ap.configure_profile('[preset.0]\n\nname="Android"\n\n[preset.0.options]\n\npackage/name="Racer"\n')


class RunTests(unittest.TestCase):
    def test_the_args_file_names_a_seed_unless_the_check_picks_its_own(self):
        self.assertEqual(ap.flags(False, None), ["--racer-profile-seed=7"])
        self.assertEqual(ap.flags(False, 9), ["--racer-profile-seed=9"])
        self.assertEqual(ap.flags(True, None), ["--racer-gpu-check"])
        self.assertEqual(ap.flags(True, 9), ["--racer-profile-seed=9", "--racer-gpu-check"])

    def test_verdicts_are_read_per_scene_and_done_is_its_own_line(self):
        log = [
            "12-03 10:21:16.1 I/godot (1): racer-prof: gpu check scene=race starting",
            "12-03 10:21:48.8 I/godot (1): racer-prof: gpu check scene=race PASS frames=900 exact_newest=900",
            "12-03 10:22:00.0 I/godot (1): racer-prof: gpu check scene=race-halloween FAIL frames=900 exact_newest=3",
        ]
        self.assertEqual(ap.verdicts(log), ({"race": "PASS", "race-halloween": "FAIL"}, False))
        self.assertTrue(ap.verdicts(log + ["I/godot (1): racer-prof: gpu check done"])[1])
        self.assertEqual(ap.verdicts([]), ({}, False))


if __name__ == "__main__":
    unittest.main()
