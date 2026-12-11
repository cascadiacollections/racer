"""The iOS release export's template, icon, and TestFlight notes.

prepare-ios is what `just testflight` and `just ios release` run before
Godot exports. These tests never download a template or talk to Apple.
"""

import contextlib
import io
import json
import re
import os
import plistlib
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from collections.abc import Callable
from pathlib import Path
from unittest import mock

import build_site
import godot_template as gt
import testflight as tf

ROOT = Path(__file__).resolve().parent.parent


def tiny_zip(path: Path, payload: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w") as archive:
        archive.writestr("payload.txt", payload)


def png_header(path: Path) -> tuple[int, int, int, bool]:
    """Width, height, colour type, and whether a tRNS chunk is present."""
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise AssertionError(f"{path} is not a PNG")
    i = 8
    width = height = colour = 0
    trns = False
    while i < len(data):
        length = struct.unpack(">I", data[i : i + 4])[0]
        tag = data[i + 4 : i + 8]
        body = data[i + 8 : i + 8 + length]
        if tag == b"IHDR":
            width, height, _depth, colour = struct.unpack(">IIBB", body[:10])
        elif tag == b"tRNS":
            trns = True
        elif tag == b"IEND":
            break
        i += 12 + length
    return width, height, colour, trns


class TemplateTests(unittest.TestCase):
    def test_the_ios_preset_starts_compatibility_on_the_iphone_se(self):
        # ios/0002 reads godot_cmdline_models from Info.plist; the preset's
        # additional_plist_content must parse as plist keys of the root dict.
        presets = (ROOT / "export_presets.cfg").read_text(encoding="utf-8")
        found = re.search(r'^application/additional_plist_content="(.*?)"$', presets, re.M | re.S)
        assert found is not None, "no additional_plist_content in the iOS preset"
        doc = f'<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict>{found.group(1)}</dict></plist>'
        models = plistlib.loads(doc.encode("utf-8"))["godot_cmdline_models"]
        compat = ["--rendering-method", "gl_compatibility"]
        self.assertEqual(models, {"iPhone12,8": compat, "iPhone14,6": compat})

    def setUp(self) -> None:
        self._env = os.environ.copy()
        os.environ.pop("STRIPPED_ENGINE", None)
        self.tmp = tempfile.TemporaryDirectory()
        self.out = Path(self.tmp.name) / "out"
        self.stock = Path(self.tmp.name) / "templates" / "ios.zip"
        tiny_zip(self.stock, b"official")
        self.fetched: list[Path] = []

    def tearDown(self) -> None:
        os.environ.clear()
        os.environ.update(self._env)
        self.tmp.cleanup()

    def fetch(self, _lock: dict, _dest: Path) -> bool:
        self.fetched.append(_dest)
        return False

    def stock_fn(self, _dry_run: bool) -> tuple[Path | None, bool]:
        return (self.stock if self.stock.is_file() else None), False

    def prepare(
        self,
        lock: dict,
        *,
        dry_run: bool = False,
        require: bool = False,
        fetch: Callable[[dict, Path], bool] | None = None,
        stock: Callable[[bool], tuple[Path | None, bool]] | None = None,
    ) -> str:
        return gt.prepare_ios(
            self.out,
            lock=lock,
            dry_run=dry_run,
            require=require,
            fetch=self.fetch if fetch is None else fetch,
            stock=self.stock_fn if stock is None else stock,
        )

    def test_android_lock_key_is_unchanged(self) -> None:
        lock = json.loads((ROOT / "tools" / "godot_templates.lock.json").read_text(encoding="utf-8"))
        # An engine bump moves both keys before godot-templates on main
        # publishes the new builds; the follow-up lock change pins them
        # (docs/godot-templates.md). Until then the lock names the previous
        # engine, and pull requests fall back to the official one.
        if lock["godot"] == gt.GODOT_TAG:
            self.assertEqual(gt.key(), lock["key"])
            self.assertEqual(gt.ios_key(), lock["ios"]["key"])
            self.assertEqual(lock["ios"]["release"], gt.ios_release_tag(lock["ios"]["key"]))
        else:
            self.assertEqual(lock["godot"], "4.7.2-stable")
        # Null between a recipe change and the pin of its attested build.
        sha = lock["ios"]["sha256"]
        self.assertTrue(sha is None or re.fullmatch(r"[0-9a-f]{64}", sha), sha)
        # The iOS recipe is not part of the Android key.
        self.assertNotEqual(gt.ios_key(), gt.key())

    def test_a_pinned_ios_key_is_not_rebuilt_or_replaced(self) -> None:
        # The published zip is what TestFlight downloads. A later macOS
        # rebuild of the same key is different bytes, so the workflow must
        # skip it and must not fail the publish job for that difference.
        lock = json.loads((ROOT / "tools" / "godot_templates.lock.json").read_text(encoding="utf-8"))
        sha, tag = gt.ios_pin(lock)
        if lock["godot"] == gt.GODOT_TAG:
            self.assertEqual(sha, "faf730178f2776ce3c0e98149f26d1aeb335d112bbd911af35a27f5d009ca523")
            self.assertEqual(lock["ios"]["key"], gt.ios_key())
        else:
            # Engine bump: the old pin names another key, so it is ignored and
            # main builds and publishes ios.zip for the new key.
            self.assertIsNone(sha)
            self.assertEqual(tag, gt.ios_release_tag(gt.ios_key()))
        workflow = (ROOT / ".github" / "workflows" / "godot-templates.yml").read_text(encoding="utf-8")
        self.assertIn("needs.key.outputs.ios_pinned != 'true'", workflow)
        self.assertIn("A published key is never replaced.", workflow)
        self.assertNotIn("A published key is not replaced.", workflow)
        self.assertNotIn("exit 1", workflow[workflow.index("publish-ios:"):])

    def test_ios_profile_keeps_metal_and_gdscript(self) -> None:
        dest = Path(self.tmp.name) / "profile.json"
        written = gt.ios_profile(dest)
        opts = json.loads(written.read_text(encoding="utf-8"))["disabled_build_options"]
        self.assertNotIn("metal", opts)
        self.assertTrue(opts["disable_3d"])
        self.assertIs(opts["module_webp_enabled"], False)
        self.assertNotIn("module_gdscript_enabled", opts)
        committed = json.loads((ROOT / "tools" / "godot_build_profile.json").read_text(encoding="utf-8"))
        self.assertIs(committed["disabled_build_options"]["metal"], False)
        self.assertEqual(committed["disabled_classes"], [])

    def test_ios_ships_compatibility_because_the_blit_shader_needs_glslang(self) -> None:
        # Mobile's boot splash compiles a GLSL blit through glslang. This
        # profile turns that module off, so the shader object is null and
        # command_bind_push_constants faults at offset 0x28. The project
        # setting is the fix; ios_profile() stays as pinned (its source is
        # part of ios_key).
        project = (ROOT / "project.godot").read_text(encoding="utf-8")
        self.assertIn('renderer/rendering_method.ios="gl_compatibility"', project)
        self.assertNotIn('renderer/rendering_method.ios="mobile"', project)
        committed = json.loads((ROOT / "tools" / "godot_build_profile.json").read_text(encoding="utf-8"))
        self.assertIs(committed["disabled_build_options"]["module_glslang_enabled"], False)

    def test_an_attested_download_is_used_when_nothing_is_pinned(self) -> None:
        def fetch(lock: dict, dest: Path) -> bool:
            self.fetched.append(dest)
            tiny_zip(dest, b"published-stripped")
            return True

        kind = self.prepare({"ios": {"sha256": None}}, fetch=fetch)
        self.assertEqual(kind, "published")
        self.assertIn(b"published-stripped", (self.out / "ios.zip").read_bytes())
        self.assertEqual((self.out / "ios.zip.kind").read_text(encoding="utf-8").strip(), "published")

    def test_unpinned_export_uses_the_official_template_and_says_so(self) -> None:
        with mock.patch("sys.stderr") as err:
            kind = self.prepare({"ios": {"sha256": None}})
        text = "".join(call.args[0] for call in err.write.call_args_list)
        self.assertEqual(kind, "official")
        self.assertIn("official", text.lower())
        self.assertIn("not racer's stripped", text)
        self.assertEqual((self.out / "ios.zip").read_bytes(), self.stock.read_bytes())
        self.assertEqual((self.out / "ios.zip.kind").read_text(encoding="utf-8").strip(), "official")
        # Unpinned, so the published release is tried before the official copy.
        self.assertEqual(len(self.fetched), 1)

    def test_dry_run_prints_the_fallback_and_writes_nothing(self) -> None:
        with contextlib.redirect_stderr(io.StringIO()):
            kind = self.prepare({"ios": {}}, dry_run=True)
        self.assertEqual(kind, "official")
        self.assertFalse(self.out.exists())
        self.assertEqual(self.fetched, [])

    def test_a_local_build_is_kept_when_nothing_is_pinned(self) -> None:
        tiny_zip(self.out / "ios.zip", b"local-build")
        kind = self.prepare({"ios": {"sha256": None}})
        self.assertEqual(kind, "local")
        self.assertIn(b"local-build", (self.out / "ios.zip").read_bytes())
        self.assertEqual((self.out / "ios.zip.kind").read_text(encoding="utf-8").strip(), "local")

    def test_ios_stripped_zip_is_copied_into_the_preset_path(self) -> None:
        tiny_zip(self.out / "ios-stripped.zip", b"from-build-ios")
        kind = self.prepare({"ios": {"sha256": None}})
        self.assertEqual(kind, "local")
        self.assertIn(b"from-build-ios", (self.out / "ios.zip").read_bytes())

    def test_a_matching_pin_wins_over_the_official_template(self) -> None:
        tiny_zip(self.out / "ios.zip", b"pinned-bytes")
        digest = gt.sha256(self.out / "ios.zip")
        kind = self.prepare({"ios": {"sha256": digest}, "release": "godot-templates-test"})
        self.assertEqual(kind, "pinned")
        self.assertIn(b"pinned-bytes", (self.out / "ios.zip").read_bytes())
        self.assertEqual(self.fetched, [])

    def test_an_unmarked_zip_is_kept_when_a_pin_cannot_be_fetched(self) -> None:
        tiny_zip(self.out / "ios.zip", b"old-build-ios")
        with contextlib.redirect_stderr(io.StringIO()):
            kind = self.prepare({"ios": {"sha256": "ef" * 32}, "release": "missing"})
        self.assertEqual(kind, "official")
        self.assertIn(b"old-build-ios", (self.out / "ios-stripped.zip").read_bytes())
        self.assertEqual((self.out / "ios.zip").read_bytes(), self.stock.read_bytes())

    def test_a_missed_pin_falls_back_and_keeps_the_local_build(self) -> None:
        tiny_zip(self.out / "ios.zip", b"local-build")
        (self.out / "ios.zip.kind").write_text("local\n", encoding="utf-8")
        with contextlib.redirect_stderr(io.StringIO()):
            kind = self.prepare(
                {"ios": {"sha256": "ab" * 32}, "release": "godot-templates-missing"}
            )
        self.assertEqual(kind, "official")
        self.assertEqual((self.out / "ios.zip").read_bytes(), self.stock.read_bytes())
        self.assertIn(b"local-build", (self.out / "ios-stripped.zip").read_bytes())
        self.assertEqual(len(self.fetched), 1)

    def test_stripped_engine_off_uses_the_official_template(self) -> None:
        tiny_zip(self.out / "ios.zip", b"local-build")
        (self.out / "ios.zip.kind").write_text("local\n", encoding="utf-8")
        os.environ["STRIPPED_ENGINE"] = "off"
        with contextlib.redirect_stderr(io.StringIO()):
            kind = self.prepare({"ios": {"sha256": None}})
        self.assertEqual(kind, "official")
        self.assertEqual((self.out / "ios.zip").read_bytes(), self.stock.read_bytes())
        self.assertTrue((self.out / "ios-stripped.zip").is_file())

    def test_require_refuses_the_official_fallback(self) -> None:
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.prepare({"ios": {"sha256": None}}, require=True)
        self.assertFalse((self.out / "ios.zip").exists())

    def test_a_bad_pin_is_an_error(self) -> None:
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.prepare({"ios": {"sha256": "not-a-hash"}})

    def test_pinned_dry_run_does_not_download_or_write(self) -> None:
        kind = self.prepare(
            {"ios": {"sha256": "cd" * 32}, "release": "godot-templates-test"},
            dry_run=True,
        )
        self.assertEqual(kind, "official")
        self.assertFalse((self.out / "ios.zip").exists())
        self.assertEqual(self.fetched, [])

    def test_cli_dry_run_uses_an_installed_official_template(self) -> None:
        templates = Path(self.tmp.name) / "installed"
        tiny_zip(templates / "ios.zip", b"installed-official")
        out = Path(self.tmp.name) / "cli-out"
        env = os.environ.copy()
        env["GODOT_TEMPLATES"] = str(templates)
        env.pop("STRIPPED_ENGINE", None)
        proc = subprocess.run(
            [sys.executable, str(ROOT / "tools" / "godot_template.py"), "prepare-ios", "--dry-run", "--out", str(out)],
            cwd=ROOT,
            env=env,
            check=False,
            capture_output=True,
            text=True,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr + proc.stdout)
        self.assertIn("official", (proc.stderr + proc.stdout).lower())
        self.assertFalse(out.exists())


class IconAndNotesTests(unittest.TestCase):
    def test_the_app_store_icon_is_opaque_1024_and_uses_the_game_palette(self) -> None:
        icon = ROOT / "art" / "icon_1024.png"
        width, height, colour, trns = png_header(icon)
        self.assertEqual((width, height), (1024, 1024))
        # Colour type 2 is truecolor RGB. Apple rejects an alpha channel.
        self.assertEqual(colour, 2)
        self.assertFalse(trns)
        allowed = set(build_site.PAL)
        data = icon.read_bytes()
        # Decode only enough to know the pixels are the game's colours.
        # The file is filter-0 RGB, written by the same layout the test checks.
        import zlib
        i = 8
        idat = b""
        while i < len(data):
            length = struct.unpack(">I", data[i : i + 4])[0]
            tag = data[i + 4 : i + 8]
            body = data[i + 8 : i + 8 + length]
            if tag == b"IDAT":
                idat += body
            elif tag == b"IEND":
                break
            i += 12 + length
        raw = zlib.decompress(idat)
        stride = 1 + 1024 * 3
        self.assertEqual(len(raw), 1024 * stride)
        saw_red = False
        for y in range(1024):
            row = raw[y * stride : (y + 1) * stride]
            self.assertEqual(row[0], 0)
            for x in range(0, 1024 * 3, 3):
                pixel = tuple(row[1 + x : 4 + x])
                self.assertIn(pixel, allowed)
                if pixel == (204, 50, 54):
                    saw_red = True
        self.assertTrue(saw_red)
        # Full-bleed square: the corners are scene pixels, not a transparent
        # rounded mask. Top-left is sky.
        self.assertEqual(tuple(raw[1:4]), (68, 116, 196))

    def test_the_ios_preset_points_at_that_icon_and_keeps_the_app_record(self) -> None:
        preset = (ROOT / "export_presets.cfg").read_text(encoding="utf-8")
        self.assertIn('icons/app_store_1024x1024="res://art/icon_1024.png"', preset)
        self.assertIn('icons/icon_1024x1024="res://art/icon_1024.png"', preset)
        self.assertNotIn("favicon.png", preset)
        self.assertIn('application/icon_interpolation=0', preset)
        self.assertIn('custom_template/release="./build/godot-templates/ios.zip"', preset)
        self.assertIn('application/bundle_identifier="com.cascadiacollections.racer"', preset)
        self.assertEqual(preset.count('application/app_store_team_id="9L45FNA7XM"'), 1)
        self.assertEqual(tf.BUNDLE, "com.cascadiacollections.racer")
        self.assertEqual(tf.IOS_MIN, "16.0")
        self.assertEqual(tf.IOS_TARGET, "aarch64-apple-ios")
        gdext = (ROOT / "racer.gdextension").read_text(encoding="utf-8")
        self.assertIn(
            'ios.release = "res://target/aarch64-apple-ios/release/libracer_godot.dylib"',
            gdext,
        )
        just = (ROOT / "Justfile").read_text(encoding="utf-8")
        self.assertIn('ios_min := "16.0"', just)
        self.assertIn("godot_template.py prepare-ios --require", just)
        self.assertIn("profile.release.debug=true", just)
        self.assertIn("testflight.align_rust_framework", just)
        self.assertIn("testflight.symbolicate_export", just)
        self.assertNotIn("run 'just ios-template' first", just)

    def test_what_to_test_is_the_text_the_upload_reads(self) -> None:
        notes = tf.read_what_to_test()
        self.assertGreaterEqual(len(notes), 80)
        self.assertLessEqual(len(notes), tf.WHAT_TO_TEST_MAX)
        self.assertIn("START", notes)
        self.assertIn("DAILY", notes)
        self.assertIn("RESUME", notes)
        self.assertEqual(tf.WHAT_TO_TEST, ROOT / "ios" / "WhatToTest.en-US.txt")

    def test_short_notes_are_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "WhatToTest.en-US.txt"
            path.write_text("test\n", encoding="utf-8")
            with mock.patch.object(tf, "WHAT_TO_TEST", path):
                with self.assertRaises(SystemExit):
                    tf.read_what_to_test()


def macho_with_minos(major: int, minor: int = 0, patch: int = 0, uuid: bytes | None = None) -> bytes:
    minos = (major << 16) | (minor << 8) | patch
    commands = [struct.pack("<IIIIII", 0x32, 24, 2, minos, minos, 0)]
    if uuid is not None:
        commands.append(struct.pack("<II", 0x1B, 24) + uuid)
    payload = b"".join(commands)
    header = struct.pack("<IIIIIIII", 0xFEEDFACF, 0x0100000C, 0, 6, len(commands), len(payload), 0, 0)
    return header + payload


class FrameworkMinimumTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.project = Path(self.tmp.name)
        self.framework = self.project / "Racer" / "libracer_godot.framework"
        self.framework.mkdir(parents=True)
        self.plist = self.framework / "Info.plist"
        with self.plist.open("wb") as handle:
            plistlib.dump({"MinimumOSVersion": "15.0", "CFBundlePackageType": "FMWK"}, handle)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_godot_floor_is_raised_to_the_app_target_when_the_binary_is_absent(self) -> None:
        version = tf.align_rust_framework(self.project)
        self.assertEqual(version, "16.0")
        with self.plist.open("rb") as handle:
            self.assertEqual(plistlib.load(handle)["MinimumOSVersion"], "16.0")

    def test_plist_follows_a_binary_built_for_16(self) -> None:
        (self.framework / "libracer_godot").write_bytes(macho_with_minos(16))
        version = tf.align_rust_framework(self.project, minimum="15.0")
        self.assertEqual(version, "16.0")
        self.assertEqual(tf.macho_min_os(self.framework / "libracer_godot"), (16, 0, 0))
        with self.plist.open("rb") as handle:
            self.assertEqual(plistlib.load(handle)["MinimumOSVersion"], "16.0")

    def test_a_newer_binary_is_not_declared_older_than_it_is(self) -> None:
        (self.framework / "libracer_godot").write_bytes(macho_with_minos(16, 1))
        with contextlib.redirect_stderr(io.StringIO()):
            version = tf.align_rust_framework(self.project)
        self.assertEqual(version, "16.1")

    def test_other_frameworks_and_the_app_plist_stay_put(self) -> None:
        other = self.project / "Something.framework"
        other.mkdir()
        other_plist = other / "Info.plist"
        with other_plist.open("wb") as handle:
            plistlib.dump({"MinimumOSVersion": "12.0"}, handle)
        app = self.project / "Racer" / "Racer-Info.plist"
        with app.open("wb") as handle:
            plistlib.dump({"MinimumOSVersion": "16.0", "CFBundleVersion": "1"}, handle)
        tf.align_rust_framework(self.project)
        with other_plist.open("rb") as handle:
            self.assertEqual(plistlib.load(handle)["MinimumOSVersion"], "12.0")
        with app.open("rb") as handle:
            self.assertEqual(plistlib.load(handle)["CFBundleVersion"], "1")

    def test_a_missing_framework_is_an_error(self) -> None:
        with self.assertRaises(RuntimeError):
            tf.align_rust_framework(Path(self.tmp.name) / "empty")

    def test_dsym_uuid_matches_the_stripped_binary(self) -> None:
        uuid = bytes(range(16))
        binary = self.framework / "libracer_godot"
        binary.write_bytes(macho_with_minos(16, uuid=uuid))
        seen: list[str] = []

        def dsymutil(src: Path, dsym: Path) -> None:
            seen.append("dsymutil")
            dwarf = dsym / "Contents" / "Resources" / "DWARF" / src.name
            dwarf.parent.mkdir(parents=True)
            dwarf.write_bytes(src.read_bytes())

        def strip(src: Path) -> None:
            seen.append("strip")
            data = bytearray(src.read_bytes())
            data[24] ^= 0xFF
            src.write_bytes(data)

        dsyms = tf.symbolicate_export(
            self.project, self.project / "dSYMs", dsymutil=dsymutil, strip=strip
        )
        self.assertEqual(seen, ["dsymutil", "strip"])
        self.assertEqual(len(dsyms), 1)
        self.assertEqual(tf.macho_uuid(binary), uuid.hex())
        dwarf = dsyms[0] / "Contents" / "Resources" / "DWARF" / "libracer_godot"
        self.assertEqual(tf.macho_uuid(dwarf), uuid.hex())

    def test_a_dsym_with_a_different_uuid_is_refused(self) -> None:
        uuid = bytes(range(16))
        binary = self.framework / "libracer_godot"
        binary.write_bytes(macho_with_minos(16, uuid=uuid))

        def dsymutil(src: Path, dsym: Path) -> None:
            dwarf = dsym / "Contents" / "Resources" / "DWARF" / src.name
            dwarf.parent.mkdir(parents=True)
            other = bytes((b + 1) % 256 for b in uuid)
            dwarf.write_bytes(macho_with_minos(16, uuid=other))

        with self.assertRaises(RuntimeError) as raised:
            tf.symbolicate_export(self.project, self.project / "dSYMs", dsymutil=dsymutil, strip=lambda _src: None)
        self.assertIn("UUID", str(raised.exception))

    def test_release_cargo_keeps_debug_info_for_the_dsym(self) -> None:
        source = (ROOT / "tools" / "testflight.py").read_text(encoding="utf-8")
        self.assertIn('"profile.release.debug=true"', source)
        self.assertIn("uploadSymbols=True", source)
        self.assertIn("install_dsyms", source)


class PlatformPatches(unittest.TestCase):
    """tools/godot_patches/<platform>/: one platform's engine only."""

    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        (self.dir / "0001-shared.patch").write_text("shared")
        (self.dir / "ios").mkdir()
        (self.dir / "ios" / "0001-ios.patch").write_text("ios")

    def test_a_platform_patch_is_outside_the_shared_set_and_the_android_key(self) -> None:
        with mock.patch.object(gt, "PATCHES", self.dir):
            before = gt.key()
            self.assertEqual([p.name for p in gt.patches()], ["0001-shared.patch"])
            self.assertEqual([p.name for p in gt.platform_patches("ios")], ["0001-ios.patch"])
            self.assertEqual(gt.platform_patches("android"), [])
            (self.dir / "ios" / "0001-ios.patch").write_text("changed")
            self.assertEqual(gt.key(), before)

    def test_an_ios_release_applies_shared_then_its_own_and_takes_them_off_in_reverse(self) -> None:
        calls = []

        def run(cmd, cwd=None):
            if cmd[:2] == ["git", "apply"]:
                calls.append(("off" if "--reverse" in cmd else "on", Path(cmd[-1]).name))
            else:
                calls.append(("scons",))

        with mock.patch.object(gt, "PATCHES", self.dir), \
                mock.patch.object(gt, "run", side_effect=run), \
                mock.patch.object(gt, "fetch_source"), \
                mock.patch.object(gt, "check_profile"):
            gt.scons_release(self.dir, 1, [], self.dir / "profile.json", platform="ios")
        self.assertEqual(calls, [
            ("on", "0001-shared.patch"), ("on", "0001-ios.patch"), ("scons",),
            ("off", "0001-ios.patch"), ("off", "0001-shared.patch"),
        ])


if __name__ == "__main__":
    unittest.main()
