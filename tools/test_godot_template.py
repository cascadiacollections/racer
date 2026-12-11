"""Staged template tracks and the lock rules: what CI may export, what the
godot-templates workflow builds, and what `lock --release` writes. These
tests never build Godot or talk to GitHub."""

import contextlib
import dataclasses
import hashlib
import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import godot_template as gt

ROOT = Path(__file__).resolve().parent.parent
ENGINE = gt.ENGINE


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def another_build_function() -> None:
    """Stands in for an edited build function: added to RECIPE, it moves
    the recipe half of the key."""


class TrackFixture(unittest.TestCase):
    """A scratch profile, patches and lock, so nothing here depends on the
    committed ones."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.profile = self.dir / "profile.json"
        self.profile.write_text('{"disabled_build_options": {"disable_3d": false}}')
        self.patches = self.dir / "patches"
        self.patches.mkdir()
        (self.patches / "0001-a.patch").write_text("a")
        self.lock = self.dir / "lock.json"
        for name, value in (("PROFILE", self.profile), ("PATCHES", self.patches),
                            ("LOCK", self.lock), ("NEXT", None)):
            patcher = mock.patch.object(gt, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        env = mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "true"})
        env.start()
        self.addCleanup(env.stop)

    def change_recipe(self):
        return mock.patch.object(gt, "RECIPE", (*gt.RECIPE, another_build_function))

    def next_track(self, **change) -> "gt.Track":
        track = gt.Track(name="next", version="4.8", commit="6" * 40, profile=self.profile,
                         patches=self.patches, templates_sha512="0" * 128)
        return dataclasses.replace(track, **change)

    def write_lock(self, **fields) -> dict:
        lock = {"godot": gt.GODOT_TAG, "commit": gt.GODOT_COMMIT, "key": gt.key(),
                "inputs": gt.engine_inputs(), "release": gt.release_tag(gt.key()),
                "files": {ENGINE: "a" * 64},
                "ios": {"archive": "ios.zip", "key": gt.ios_key(),
                        "release": gt.ios_release_tag(gt.ios_key()), "sha256": None}}
        lock.update(fields)
        self.lock.write_text(json.dumps(lock))
        return lock


class Keys(TrackFixture):
    def test_a_missing_next_profile_is_refused(self) -> None:
        with mock.patch.object(gt, "NEXT", self.next_track(profile=self.dir / "nope.json")), \
                contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            gt.tracks()

    def test_prose_in_a_hashed_function_does_not_move_a_key(self) -> None:
        def a(x):
            """Godot 4.7.2 does this."""
            return x + 1  # 4.7.2

        def b(x):
            """Godot 4.8 does this."""
            return x + 1

        def c(x):
            return x + 2
        # The names differ in the tree, so compare everything below them.
        strip = lambda fn: gt.code(fn).replace(f"name='{fn.__name__}'", "")  # noqa: E731
        self.assertEqual(strip(a), strip(b))
        self.assertNotEqual(strip(a), strip(c))

    def test_a_recipe_change_moves_the_key_but_not_the_engine_inputs(self) -> None:
        key, inputs = gt.key(), gt.engine_inputs()
        with self.change_recipe():
            self.assertNotEqual(gt.key(), key)
            self.assertEqual(gt.engine_inputs(), inputs)

    def test_an_input_change_moves_both(self) -> None:
        key, inputs = gt.key(), gt.engine_inputs()
        (self.patches / "0002-b.patch").write_text("b")
        self.assertNotEqual(gt.engine_inputs(), inputs)
        self.assertNotEqual(gt.key(), key)

    def test_the_keys_ignore_a_tracks_name_and_file_paths(self) -> None:
        # Promotion moves NEXT's profile onto the shared file; the builds it
        # was published under must keep their keys.
        moved = self.dir / "profile.next.json"
        moved.write_text(json.dumps(json.loads(self.profile.read_text()), indent=4))
        twin = self.next_track(version=gt.GODOT_VERSION, commit=gt.GODOT_COMMIT,
                               templates_sha512=gt.TEMPLATES_SHA512, profile=moved)
        self.assertEqual(gt.key(twin), gt.key())
        self.assertEqual(gt.ios_key(twin), gt.ios_key())
        with mock.patch.object(gt, "NEXT", twin), contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit):
            gt.tracks()

    def test_next_gets_its_own_keys_and_releases(self) -> None:
        with mock.patch.object(gt, "NEXT", self.next_track()):
            current, staged = gt.tracks()
        self.assertEqual((current.name, staged.name), ("current", "next"))
        self.assertNotEqual(gt.key(staged), gt.key(current))
        self.assertNotEqual(gt.ios_key(staged), gt.ios_key(current))
        self.assertEqual(gt.release_tag(gt.key(staged), staged), f"godot-templates-4.8-{gt.key(staged)}")
        self.assertEqual(gt.ios_release_tag(gt.ios_key(staged), staged),
                         f"godot-templates-ios-4.8-{gt.ios_key(staged)}")

    def test_the_workflow_reads_the_pin_from_the_plan(self) -> None:
        text = (ROOT / ".github" / "workflows" / "godot-templates.yml").read_text(encoding="utf-8")
        self.assertNotIn(gt.GODOT_COMMIT, text)
        self.assertNotIn(gt.GODOT_TAG, text)
        self.assertIn('build --track "$TRACK"', text)
        self.assertIn('build-ios --track "$TRACK"', text)
        self.assertIn("plan android", text)
        self.assertIn("plan ios", text)


class LockState(TrackFixture):
    def test_exact(self) -> None:
        self.assertEqual(gt.lock_state(self.write_lock())[0], "exact")

    def test_a_recipe_change_keeps_the_pinned_engine(self) -> None:
        lock = self.write_lock()
        with self.change_recipe():
            self.assertEqual(gt.lock_state(lock)[0], "recipe")
            with contextlib.redirect_stderr(io.StringIO()) as err:
                reason, _ = gt.lock_status()
            self.assertIsNone(reason)
            self.assertIn("build code changed", err.getvalue())

    def test_an_engine_change_does_not(self) -> None:
        lock = self.write_lock()
        self.profile.write_text('{"disabled_build_options": {}}')
        self.assertIsNone(gt.lock_state(lock)[0])
        self.assertIsNotNone(gt.lock_status()[0])

    def test_a_lock_without_inputs_must_match_exactly(self) -> None:
        lock = self.write_lock()
        del lock["inputs"]
        with self.change_recipe():
            self.assertIsNone(gt.lock_state(lock)[0])
        self.assertIsNone(gt.lock_state({})[0])

    def test_a_lock_naming_another_release_is_refused(self) -> None:
        self.write_lock(release="godot-templates-elsewhere")
        self.assertIn("names release", gt.lock_status()[0] or "")


class Plan(TrackFixture):
    def setUp(self) -> None:
        super().setUp()
        nxt = mock.patch.object(gt, "NEXT", self.next_track())
        nxt.start()
        self.addCleanup(nxt.stop)
        self.published: dict[str, list[str]] = {}

    def plan(self, kind: str, build_all: bool = False) -> list[dict]:
        with contextlib.redirect_stderr(io.StringIO()):
            return gt.plan(kind, build_all, assets=self.published.get)

    def test_android_builds_every_unpublished_track(self) -> None:
        self.write_lock()
        self.assertEqual([e["track"] for e in self.plan("android")], ["current", "next"])
        self.published[gt.release_tag(gt.key())] = [ENGINE]
        (entry,) = self.plan("android")
        self.assertEqual((entry["track"], entry["tag"], entry["commit"]), ("next", "4.8-stable", "6" * 40))
        self.assertTrue(entry["publish"])

    def test_ios_skips_a_pinned_current_key_and_a_published_next_zip(self) -> None:
        self.write_lock(ios={"archive": "ios.zip", "key": gt.ios_key(),
                             "release": gt.ios_release_tag(gt.ios_key()), "sha256": "b" * 64})
        (entry,) = self.plan("ios")
        self.assertEqual((entry["track"], entry["publish"]), ("next", True))
        nxt = gt.tracks()[1]
        self.published[gt.ios_release_tag(gt.ios_key(nxt), nxt)] = ["ios.zip", "SHA256SUMS"]
        self.assertEqual(self.plan("ios"), [])
        self.assertEqual([(e["track"], e["publish"]) for e in self.plan("ios", build_all=True)],
                         [("current", False), ("next", False)])

    def test_ios_builds_current_while_its_key_is_not_pinned(self) -> None:
        self.write_lock(ios={"archive": "ios.zip", "key": "0" * 16, "release": "old", "sha256": "b" * 64})
        self.assertEqual([e["track"] for e in self.plan("ios")], ["current", "next"])

    def test_a_published_current_ios_key_is_pinned_not_rebuilt(self) -> None:
        self.write_lock(ios={"archive": "ios.zip", "key": "0" * 16, "release": "old", "sha256": "b" * 64})
        self.assertFalse(gt.needs_repin("ios", self.published.get))
        self.published[gt.ios_release_tag(gt.ios_key())] = ["ios.zip", "SHA256SUMS"]
        self.assertEqual([e["track"] for e in self.plan("ios")], ["next"])
        self.assertTrue(gt.needs_repin("ios", self.published.get))

    def test_a_lock_behind_an_already_published_key_is_re_pinned(self) -> None:
        self.write_lock()
        self.assertFalse(gt.needs_repin("android", self.published.get))
        self.write_lock(key="0" * 16, release=gt.release_tag("0" * 16))
        self.assertFalse(gt.needs_repin("android", self.published.get))
        self.published[gt.release_tag(gt.key())] = [ENGINE]
        self.assertTrue(gt.needs_repin("android", self.published.get))

    def test_only_a_missing_release_counts_as_unpublished(self) -> None:
        def gh(stderr: str):
            return mock.patch.object(gt.subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 1, stdout="", stderr=stderr))
        with gh("release not found\n"):
            self.assertIsNone(gt.release_assets("x"))
        with gh("HTTP 502: Bad Gateway\n"), contextlib.redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit):
            gt.release_assets("x")

    def test_github_outputs(self) -> None:
        self.write_lock()
        out = self.dir / "github_output"
        with contextlib.redirect_stdout(io.StringIO()):
            gt.write_plan(self.plan("android"), out, repin=False)
        lines = dict(line.split("=", 1) for line in out.read_text().splitlines())
        self.assertEqual((lines["any"], lines["current"], lines["repin"]), ("true", "true", "false"))
        self.assertEqual([e["track"] for e in json.loads(lines["matrix"])["include"]], ["current", "next"])


class LockFromRelease(TrackFixture):
    def setUp(self) -> None:
        super().setUp()
        self.verified: list[str] = []

    def relock(self, data: bytes, attested: bool = True) -> dict:
        def run(cmd, check=False, **kwargs):
            if cmd[:3] == ["gh", "release", "download"]:
                (Path(cmd[cmd.index("--dir") + 1]) / ENGINE).write_bytes(data)
                return subprocess.CompletedProcess(cmd, 0)
            if cmd[:3] == ["gh", "attestation", "verify"]:
                self.verified.append(cmd[cmd.index("--source-ref") + 1])
                return subprocess.CompletedProcess(cmd, 0 if attested else 1)
            raise AssertionError(cmd)
        with mock.patch.object(gt.subprocess, "run", side_effect=run), mock.patch.object(gt, "ROOT", self.dir), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            gt.lock_from_release()
        return json.loads(self.lock.read_text())

    def test_a_repin_records_the_inputs_and_keeps_the_ios_note(self) -> None:
        before = self.write_lock(key="0" * 16, release="godot-templates-old")
        got = self.relock(b"engine")
        self.assertEqual((got["key"], got["inputs"]), (gt.key(), gt.engine_inputs()))
        self.assertEqual(got["files"], {ENGINE: sha(b"engine")})
        self.assertEqual(got["ios"], before["ios"])
        self.assertEqual(self.verified, ["refs/heads/main"])

    def test_an_unattested_build_is_refused(self) -> None:
        before = self.write_lock(key="0" * 16)
        with self.assertRaises(SystemExit):
            self.relock(b"engine", attested=False)
        self.assertEqual(json.loads(self.lock.read_text()), before)


if __name__ == "__main__":
    unittest.main()
