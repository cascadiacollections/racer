"""The iOS release export's template, icon, and TestFlight notes.

prepare-ios is what `just testflight` and `just ios release` run before
Godot exports. These tests never download a template or talk to Apple.
"""

import base64
import contextlib
import datetime
import email.message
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
import urllib.error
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


def png_rgb_rows(path: Path) -> tuple[int, int, list[bytes]]:
    """Opaque RGB rows, filter byte removed. Rejects any other PNG."""
    import zlib

    width, height, colour, trns = png_header(path)
    if colour != 2 or trns:
        raise AssertionError(f"{path} is not opaque RGB")
    data = path.read_bytes()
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
    stride = 1 + width * 3
    if len(raw) != height * stride:
        raise AssertionError(f"{path} is not filter-0 RGB")
    rows: list[bytes] = []
    for y in range(height):
        row = raw[y * stride : (y + 1) * stride]
        if row[0] != 0:
            raise AssertionError(f"{path} uses a PNG filter")
        rows.append(bytes(row[1:]))
    return width, height, rows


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
        self.assertEqual(lock["godot"], gt.GODOT_TAG)
        self.assertEqual(gt.key(), lock["key"])
        self.assertEqual(gt.ios_key(), lock["ios"]["key"])
        self.assertEqual(lock["ios"]["release"], gt.ios_release_tag(lock["ios"]["key"]))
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
        sha, _tag = gt.ios_pin(lock)
        self.assertEqual(sha, "ddf09316f66aa89eb14f17878a6ccc5194861f8ac90621b5cc556b78ff58d51b")
        self.assertEqual(lock["ios"]["key"], gt.ios_key())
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

    def test_android_and_fastlane_icons_are_the_1024_scaled_nearest(self) -> None:
        project = (ROOT / "project.godot").read_text(encoding="utf-8")
        self.assertIn('config/icon="res://art/icon_1024.png"', project)
        self.assertIn("textures/lossless_compression/force_png=true", project)
        preset = (ROOT / "export_presets.cfg").read_text(encoding="utf-8")
        self.assertEqual(preset.count('launcher_icons/main_192x192="res://art/icon_192.png"'), 3)
        self.assertEqual(
            preset.count('launcher_icons/adaptive_foreground_432x432="res://art/icon_432.png"'),
            3,
        )
        self.assertEqual(
            preset.count('launcher_icons/adaptive_background_432x432="res://art/icon_432.png"'),
            3,
        )
        # F-Droid keeps its own id and stays unsigned. Store presets stay signed.
        self.assertEqual(preset.count("package/signed=false"), 1)
        self.assertEqual(preset.count('package/unique_name="com.cascadiacollections.racer.foss"'), 1)
        self.assertIn("gradle_build/use_gradle_build=false", preset)
        src_w, src_h, src = png_rgb_rows(ROOT / "art" / "icon_1024.png")
        self.assertEqual((src_w, src_h), (1024, 1024))
        derived = (
            (192, "art/icon_192.png"),
            (432, "art/icon_432.png"),
            (512, "fastlane/metadata/android/en-US/images/icon.png"),
        )
        for size, rel in derived:
            width, height, rows = png_rgb_rows(ROOT / rel)
            self.assertEqual((width, height), (size, size), rel)
            for y, row in enumerate(rows):
                expect = src[y * src_h // size]
                got = b"".join(expect[(x * src_w // size) * 3 : (x * src_w // size) * 3 + 3] for x in range(size))
                self.assertEqual(row, got, f"{rel} row {y}")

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
        self.assertIn("CONTINUE", notes)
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
        self.assertIn('"uploadSymbols": True', source)
        self.assertIn("install_dsyms", source)


def _profile_bytes(extra: dict | None = None, *, bundle: str | None = None) -> bytes:
    meta = {
        "UUID": "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE",
        "Name": "Racer App Store",
        "Entitlements": {
            "application-identifier": f"9L45FNA7XM.{bundle or tf.BUNDLE}",
        },
    }
    if extra:
        meta.update(extra)
    buf = io.BytesIO()
    plistlib.dump(meta, buf, fmt=plistlib.FMT_XML)
    return b"CMS-junk\n" + buf.getvalue() + b"\nCMS-end"


class TestFlightCITests(unittest.TestCase):
    """CI signing flags and the TestFlight workflow.

    Nothing here talks to Apple or writes a keychain. Local signing stays
    Apple Development when IOS_CODE_SIGN_IDENTITY is unset.
    """

    required_secrets = (
        "APP_STORE_CONNECT_API_KEY_ID",
        "APP_STORE_CONNECT_ISSUER_ID",
        "APP_STORE_CONNECT_API_KEY_P8",
        "APPLE_DISTRIBUTION_CERTIFICATE_P12_BASE64",
        "APPLE_DISTRIBUTION_CERTIFICATE_PASSWORD",
    )

    def test_local_archive_stays_on_apple_development(self) -> None:
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertEqual(tf.code_sign_identity(), "Apple Development")
            self.assertEqual(tf.provisioning_auth_args(), ["-allowProvisioningUpdates"])
            settings = tf.archive_signing_settings("9L45FNA7XM")
        self.assertEqual(
            settings,
            [
                "DEVELOPMENT_TEAM=9L45FNA7XM",
                "PRODUCT_BUNDLE_IDENTIFIER=com.cascadiacollections.racer",
                "CODE_SIGN_STYLE=Automatic",
                "CODE_SIGN_IDENTITY=Apple Development",
                "PROVISIONING_PROFILE_SPECIFIER=",
            ],
        )

    def test_distribution_identity_is_opt_in(self) -> None:
        with mock.patch.dict(os.environ, {"IOS_CODE_SIGN_IDENTITY": "  Apple Distribution  "}, clear=True):
            self.assertEqual(tf.code_sign_identity(), "Apple Distribution")
            with self.assertRaises(SystemExit) as raised:
                tf.archive_signing_settings("9L45FNA7XM", "Apple Distribution")
        self.assertIn("provisioning profile", str(raised.exception))
        settings = tf.archive_signing_settings("9L45FNA7XM", "Apple Distribution", "Racer App Store")
        self.assertEqual(
            settings,
            [
                "DEVELOPMENT_TEAM=9L45FNA7XM",
                "PRODUCT_BUNDLE_IDENTIFIER=com.cascadiacollections.racer",
                "CODE_SIGN_STYLE=Manual",
                "CODE_SIGN_IDENTITY=Apple Distribution",
                "PROVISIONING_PROFILE_SPECIFIER=Racer App Store",
            ],
        )
        self.assertNotIn("CODE_SIGN_STYLE=Automatic", settings)
        # "-" would keep automatic signing. Manual signing names the identity.
        self.assertNotIn("CODE_SIGN_IDENTITY=-", settings)

    def test_an_xcode_managed_profile_stays_on_automatic_signing(self) -> None:
        settings = tf.archive_signing_settings(
            "9L45FNA7XM", "Apple Distribution", xcode_managed=True,
        )
        self.assertEqual(
            settings,
            [
                "DEVELOPMENT_TEAM=9L45FNA7XM",
                "PRODUCT_BUNDLE_IDENTIFIER=com.cascadiacollections.racer",
                "CODE_SIGN_STYLE=Automatic",
                "CODE_SIGN_IDENTITY=",
                "PROVISIONING_PROFILE_SPECIFIER=",
            ],
        )
        self.assertNotIn("CODE_SIGN_IDENTITY=Apple Distribution", settings)
        self.assertIn("-allowProvisioningUpdates", tf.provisioning_auth_args())
        self.assertFalse(tf.profile_is_xcode_managed({"IsXcodeManaged": False, "Name": "n"}))
        self.assertTrue(tf.profile_is_xcode_managed({"IsXcodeManaged": True}))
        self.assertFalse(tf.profile_is_xcode_managed({"Name": "n"}))
        automatic = tf.export_options(
            "9L45FNA7XM", external=False, via_altool=True, profile_name=None,
        )
        self.assertEqual(automatic["signingStyle"], "automatic")
        self.assertNotIn("provisioningProfiles", automatic)

    def test_distribution_archive_does_not_mix_automatic_and_distribution(self) -> None:
        """Xcode 26: automatic signing is development, and rejects Apple Distribution."""
        settings = tf.archive_signing_settings("9L45FNA7XM", "Apple Development")
        self.assertIn("CODE_SIGN_STYLE=Automatic", settings)
        self.assertIn("CODE_SIGN_IDENTITY=Apple Development", settings)
        manual = tf.export_options(
            "9L45FNA7XM",
            external=False,
            via_altool=True,
            profile_name="Racer App Store",
        )
        self.assertEqual(manual["signingStyle"], "manual")
        self.assertEqual(manual["signingCertificate"], "Apple Distribution")
        self.assertEqual(
            manual["provisioningProfiles"],
            {"com.cascadiacollections.racer": "Racer App Store"},
        )
        self.assertEqual(manual["destination"], "export")

    def test_a_godot_project_becomes_manual_distribution_signing(self) -> None:
        project = "\n".join([
            "CODE_SIGN_STYLE = Automatic;",
            'CODE_SIGN_IDENTITY = "iPhone Developer";',
            'CODE_SIGN_IDENTITY[sdk=iphoneos*] = "Apple Development";',
            'PROVISIONING_PROFILE_SPECIFIER = "";',
            "ProvisioningStyle = Automatic;",
        ])
        signed = tf.manual_signing_pbxproj(project, profile_name="Racer App Store")
        self.assertNotIn("Automatic", signed)
        self.assertEqual(signed.count('CODE_SIGN_IDENTITY = "Apple Distribution";'), 1)
        self.assertIn('CODE_SIGN_IDENTITY[sdk=iphoneos*] = "Apple Distribution";', signed)
        self.assertIn('PROVISIONING_PROFILE_SPECIFIER = "Racer App Store";', signed)
        with self.assertRaises(SystemExit):
            tf.manual_signing_pbxproj(project, profile_name='bad "name')

    def test_a_godot_48_quoted_signing_style_becomes_manual(self) -> None:
        """Godot 4.8's template is CODE_SIGN_STYLE = "$code_sign_style_release";."""
        name = "iOS Team Store Provisioning Profile: com.cascadiacollections.racer"
        project = "\n".join([
            'CODE_SIGN_IDENTITY = "iPhone Developer";',
            'CODE_SIGN_STYLE = "Automatic";',
            'PROVISIONING_PROFILE_SPECIFIER = "";',
            "ProvisioningStyle = Automatic;",
        ])
        signed = tf.manual_signing_pbxproj(project, profile_name=name)
        self.assertNotIn("Automatic", signed)
        self.assertIn("CODE_SIGN_STYLE = Manual;", signed)
        self.assertIn(f'PROVISIONING_PROFILE_SPECIFIER = "{name}";', signed)
        self.assertIn('CODE_SIGN_IDENTITY = "Apple Distribution";', signed)

    def test_es256_der_signatures_become_raw_jwt_pairs(self) -> None:
        r = b"\x01" * 32
        s = b"\x02" * 32
        der = bytes([0x30, 0x44, 0x02, 0x20]) + r + bytes([0x02, 0x20]) + s
        self.assertEqual(tf.ecdsa_der_to_raw(der), r + s)
        high = b"\x80" + b"\x11" * 31
        der_high = bytes([0x30, 0x45, 0x02, 0x21, 0x00]) + high + bytes([0x02, 0x20]) + s
        self.assertEqual(tf.ecdsa_der_to_raw(der_high), high + s)

    def test_es256_der_rejects_truncated_and_malformed_signatures(self) -> None:
        r = b"\x01" * 32
        s = b"\x02" * 32
        valid = bytes([0x30, 0x44, 0x02, 0x20]) + r + bytes([0x02, 0x20]) + s
        cases = [
            # Truncated s integer (must fail instead of zero-padding).
            valid[:-4],
            # Truncated s integer whose outer SEQUENCE length matches total bytes.
            bytes([0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x20, 0x02]),
            # Truncated r integer whose outer SEQUENCE length matches total bytes.
            bytes([0x30, 0x07, 0x02, 0x20, 0x01, 0x02, 0x02, 0x01, 0x03]),
            # Trailing byte after s.
            valid + b"\x00",
            # Outer SEQUENCE length disagrees with actual buffer length.
            bytes([0x30, 0x45]) + valid[2:],
            # Indefinite SEQUENCE length (0x80).
            bytes([0x30, 0x80]) + valid[2:],
            # Zero-length INTEGER.
            bytes([0x30, 0x05, 0x02, 0x00, 0x02, 0x01, 0x01]),
            # Negative DER INTEGER (high bit set without leading 0x00).
            bytes([0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x01]),
        ]
        for bad in cases:
            with self.subTest(bad=bad.hex()):
                with self.assertRaises(SystemExit):
                    tf.ecdsa_der_to_raw(bad)

    def test_a_valid_app_store_profile_is_reused_and_an_expired_one_is_not(self) -> None:
        now = datetime.datetime(2026, 6, 1, tzinfo=datetime.timezone.utc)
        later = "2027-01-01T00:00:00Z"
        earlier = "2020-01-01T00:00:00Z"
        payload = {
            "data": [
                {
                    "id": "old",
                    "attributes": {
                        "name": "old",
                        "profileType": "IOS_APP_STORE",
                        "expirationDate": earlier,
                        "profileContent": "aaaa",
                    },
                    "relationships": {
                        "bundleId": {"data": {"id": "bundle-1"}},
                        "certificates": {"data": [{"id": "cert-1"}]},
                    },
                },
                {
                    "id": "live",
                    "attributes": {
                        "name": "Racer App Store",
                        "profileType": "IOS_APP_STORE",
                        "expirationDate": later,
                        "profileContent": base64.b64encode(_profile_bytes()).decode("ascii"),
                    },
                    "relationships": {
                        "bundleId": {"data": {"id": "bundle-1"}},
                        "certificates": {"data": [{"id": "cert-1"}]},
                    },
                },
            ]
        }
        chosen = tf.usable_app_store_profile(
            payload, bundle_id="bundle-1", certificate_id="cert-1", now=now,
        )
        self.assertIsNotNone(chosen)
        assert chosen is not None
        self.assertEqual(chosen["id"], "live")
        calls = []

        def fetch(method, path, body):
            calls.append((method, path))
            self.assertNotIn("include=", path)
            if path.startswith("/v1/bundleIds/bundle-1/profiles"):
                return payload
            if path.startswith("/v1/bundleIds"):
                return {"data": [{"id": "bundle-1"}]}
            if path.startswith("/v1/certificates"):
                der = b"\x30\x03\x01\x02\x03"
                return {"data": [{
                    "id": "cert-1",
                    "attributes": {
                        "certificateType": "DISTRIBUTION",
                        "certificateContent": base64.b64encode(der).decode("ascii"),
                    },
                }]}
            raise AssertionError((method, path, body))

        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(tf, "_PROFILES_DIR", Path(tmp)):
                name = tf.distribution_profile_name(
                    specifier="",
                    local_ders=[b"\x30\x03\x01\x02\x03"],
                    fetch=fetch,
                    now=now,
                )
        self.assertEqual(name.name, "Racer App Store")
        self.assertFalse(name.xcode_managed)
        self.assertNotIn("POST", [method for method, _path in calls])
        self.assertTrue(any("/v1/bundleIds/bundle-1/profiles" in path for _method, path in calls))
        self.assertFalse(any("include=" in path for _method, path in calls))
        self.assertEqual(
            tf.matching_certificate_id(
                fetch("GET", "/v1/certificates?x", None)["data"],
                [b"\x30\x03\x01\x02\x03"],
            ),
            "cert-1",
        )

    def test_a_profile_without_a_certificate_link_is_installed_from_its_bytes(self) -> None:
        now = datetime.datetime(2026, 6, 1, tzinfo=datetime.timezone.utc)
        der = b"\x30\x03\x01\x02\x03"
        xcode_name = "iOS Team Store Provisioning Profile: com.cascadiacollections.racer"
        raw = _profile_bytes()
        # Rebuild with the embedded certificate and Xcode's colon name.
        meta = tf.profile_metadata(raw)
        meta["Name"] = xcode_name
        meta["DeveloperCertificates"] = [der]
        buf = io.BytesIO()
        plistlib.dump(meta, buf, fmt=plistlib.FMT_XML)
        profile = b"CMS-junk\n" + buf.getvalue() + b"\nCMS-end"
        content = base64.b64encode(profile).decode("ascii")
        calls = []

        def fetch(method, path, body):
            calls.append((method, path))
            self.assertNotIn("include=", path)
            if path.startswith("/v1/certificates"):
                return {"data": [{
                    "id": "cert-1",
                    "attributes": {
                        "certificateType": "DISTRIBUTION",
                        "certificateContent": base64.b64encode(der).decode("ascii"),
                    },
                }]}
            if path.startswith("/v1/bundleIds?"):
                return {"data": [{"id": "bundle-1"}]}
            if path.startswith("/v1/bundleIds/bundle-1/profiles"):
                return {"data": [
                    {
                        "id": "other-app",
                        "attributes": {
                            "profileType": "IOS_APP_STORE",
                            "expirationDate": "2027-06-01T00:00:00Z",
                        },
                        "relationships": {"bundleId": {"data": {"id": "bundle-9"}}},
                    },
                    {
                        "id": "PROF1",
                        "attributes": {
                            "profileType": "IOS_APP_STORE",
                            "expirationDate": "2027-01-01T00:00:00Z",
                        },
                        "relationships": {"bundleId": {"data": {"id": "bundle-1"}}},
                    },
                ]}
            if path == "/v1/profiles/PROF1":
                return {"data": {"id": "PROF1", "attributes": {"profileContent": content}}}
            raise AssertionError((method, path, body))

        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(tf, "_PROFILES_DIR", Path(tmp)):
                name = tf.distribution_profile_name(
                    specifier="",
                    local_ders=[der],
                    fetch=fetch,
                    now=now,
                )
            self.assertEqual(name.name, xcode_name)
            self.assertFalse(name.xcode_managed)
            installed = Path(tmp) / "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE.mobileprovision"
            self.assertEqual(installed.read_bytes(), profile)
        self.assertNotIn("POST", [method for method, _path in calls])
        self.assertNotIn("/v1/profiles/other-app", [path for _method, path in calls])

    def test_a_profile_matches_when_any_embedded_cert_is_the_keychain_cert(self) -> None:
        """The Dec 13 2027 store profile embeds the CI cert and an older one.

        The Dec 6 profile embeds only the older cert. The keychain holds the
        CI cert, so that older profile is not installed.
        """
        now = datetime.datetime(2026, 12, 14, tzinfo=datetime.timezone.utc)
        ci_der = b"\x30\x03\x01\x02\x03"
        old_der = b"\x30\x03\x09\x08\x07"
        new_uuid = "272dd402-5194-455b-af2f-b205c5b83c19"
        old_uuid = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE"
        xcode_name = "iOS Team Store Provisioning Profile: com.cascadiacollections.racer"

        def pack(name: str, uuid: str, certs: list[bytes], *, managed: bool = False) -> bytes:
            meta = tf.profile_metadata(_profile_bytes())
            meta["Name"] = name
            meta["UUID"] = uuid
            meta["DeveloperCertificates"] = certs
            if managed:
                meta["IsXcodeManaged"] = True
            buf = io.BytesIO()
            plistlib.dump(meta, buf, fmt=plistlib.FMT_XML)
            return b"CMS-junk\n" + buf.getvalue() + b"\nCMS-end"

        # The older certificate is first, so a check of only the first cert would miss.
        current = pack(xcode_name, new_uuid, [old_der, ci_der], managed=True)
        stale = pack("com.cascadiacollections.racer App Store", old_uuid, [old_der])
        self.assertTrue(tf.profile_covers(tf.profile_metadata(current), [ci_der]))
        self.assertFalse(tf.profile_covers(tf.profile_metadata(stale), [ci_der]))
        calls = []

        def fetch(method, path, body):
            calls.append((method, path))
            self.assertNotIn("include=", path)
            if path.startswith("/v1/certificates"):
                return {"data": [{
                    "id": "cert-ci",
                    "attributes": {
                        "certificateType": "DISTRIBUTION",
                        "certificateContent": base64.b64encode(ci_der).decode("ascii"),
                    },
                }]}
            if path.startswith("/v1/bundleIds?"):
                return {"data": [{"id": "bundle-1"}]}
            if path.startswith("/v1/bundleIds/bundle-1/profiles"):
                return {"data": [
                    {
                        "id": "OLDPROF",
                        "attributes": {
                            "name": "com.cascadiacollections.racer App Store",
                            "profileType": "IOS_APP_STORE",
                            "expirationDate": "2027-12-06T00:00:00Z",
                            "profileContent": base64.b64encode(stale).decode("ascii"),
                        },
                        "relationships": {
                            "bundleId": {"data": {"id": "bundle-1"}},
                            "certificates": {"data": [{"id": "cert-old"}]},
                        },
                    },
                    {
                        "id": "NEWPROF",
                        "attributes": {
                            "name": xcode_name,
                            "profileType": "IOS_APP_STORE",
                            "expirationDate": "2027-12-13T00:00:00Z",
                            "profileContent": base64.b64encode(current).decode("ascii"),
                        },
                        "relationships": {
                            "bundleId": {"data": {"id": "bundle-1"}},
                            "certificates": {"data": [{"id": "cert-old"}]},
                        },
                    },
                ]}
            if path.startswith("/v1/profiles/"):
                raise SystemExit(
                    "error: App Store Connect API returned HTTP 404: "
                    "There is no resource of type 'profiles' with id 'NEWPROF'"
                )
            raise AssertionError((method, path, body))

        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(tf, "_PROFILES_DIR", Path(tmp)):
                name = tf.distribution_profile_name(
                    specifier="",
                    local_ders=[ci_der],
                    fetch=fetch,
                    now=now,
                )
            self.assertEqual(name.name, xcode_name)
            self.assertTrue(name.xcode_managed)
            installed = list(Path(tmp).glob("*.mobileprovision"))
            self.assertEqual([path.name for path in installed], [f"{new_uuid}.mobileprovision"])
            self.assertEqual(installed[0].read_bytes(), current)
        self.assertNotIn("POST", [method for method, _path in calls])
        self.assertFalse(any(path.startswith("/v1/profiles/") for _method, path in calls))

    def test_a_404_without_list_content_skips_that_profile(self) -> None:
        """GET /v1/profiles/{id} 404s for an Xcode profile id such as F9CG3B4CYP.

        With no profileContent on that list item, the id is skipped. A later
        profile whose list content matches the keychain cert is installed.
        """
        now = datetime.datetime(2026, 12, 14, tzinfo=datetime.timezone.utc)
        ci_der = b"\x30\x03\x01\x02\x03"
        meta = tf.profile_metadata(_profile_bytes())
        meta["DeveloperCertificates"] = [ci_der]
        buf = io.BytesIO()
        plistlib.dump(meta, buf, fmt=plistlib.FMT_XML)
        current = b"CMS-junk\n" + buf.getvalue() + b"\nCMS-end"
        calls = []

        def fetch(method, path, body):
            calls.append((method, path))
            if path.startswith("/v1/certificates"):
                return {"data": [{
                    "id": "cert-ci",
                    "attributes": {
                        "certificateType": "DISTRIBUTION",
                        "certificateContent": base64.b64encode(ci_der).decode("ascii"),
                    },
                }]}
            if path.startswith("/v1/bundleIds?"):
                return {"data": [{"id": "bundle-1"}]}
            if path.startswith("/v1/bundleIds/bundle-1/profiles"):
                return {"data": [
                    {
                        "id": "F9CG3B4CYP",
                        "attributes": {
                            "name": "missing bytes",
                            "profileType": "IOS_APP_STORE",
                            "expirationDate": "2028-01-01T00:00:00Z",
                        },
                        "relationships": {"bundleId": {"data": {"id": "bundle-1"}}},
                    },
                    {
                        "id": "NEWPROF",
                        "attributes": {
                            "name": "Racer App Store",
                            "profileType": "IOS_APP_STORE",
                            "expirationDate": "2027-12-13T00:00:00Z",
                            "profileContent": base64.b64encode(current).decode("ascii"),
                        },
                        "relationships": {"bundleId": {"data": {"id": "bundle-1"}}},
                    },
                ]}
            if path == "/v1/profiles/F9CG3B4CYP":
                raise SystemExit(
                    "error: App Store Connect API returned HTTP 404: "
                    "There is no resource of type 'profiles' with id 'F9CG3B4CYP'"
                )
            raise AssertionError((method, path, body))

        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(tf, "_PROFILES_DIR", Path(tmp)):
                name = tf.distribution_profile_name(
                    specifier="",
                    local_ders=[ci_der],
                    fetch=fetch,
                    now=now,
                )
            self.assertEqual(name.name, "Racer App Store")
            self.assertFalse(name.xcode_managed)
            self.assertTrue((Path(tmp) / "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE.mobileprovision").is_file())
        self.assertIn("/v1/profiles/F9CG3B4CYP", [path for _method, path in calls])
        self.assertNotIn("POST", [method for method, _path in calls])

    def test_a_forbidden_profile_create_names_the_admin_key(self) -> None:
        now = datetime.datetime(2026, 6, 1, tzinfo=datetime.timezone.utc)
        der = b"\x30\x03\x01\x02\x03"

        def fetch(method, path, body):
            if path.startswith("/v1/certificates"):
                return {"data": [{
                    "id": "cert-1",
                    "attributes": {
                        "certificateType": "DISTRIBUTION",
                        "certificateContent": base64.b64encode(der).decode("ascii"),
                    },
                }]}
            if path.startswith("/v1/bundleIds?"):
                return {"data": [{"id": "bundle-1"}]}
            if path.startswith("/v1/bundleIds/bundle-1/profiles"):
                return {"data": []}
            if method == "POST":
                raise SystemExit(
                    "error: App Store Connect API returned HTTP 403: "
                    "This request is forbidden for security reasons: "
                    "This operation can only be performed by the Account Holder."
                )
            raise AssertionError((method, path, body))

        with self.assertRaises(SystemExit) as raised:
            tf.distribution_profile_name(
                specifier="",
                local_ders=[der],
                fetch=fetch,
                now=now,
            )
        message = str(raised.exception)
        self.assertIn("Admin", message)
        self.assertIn("Certificates, Identifiers & Profiles", message)
        self.assertIn("Account Holder", message)
        self.assertNotIn("Bearer", message)

    def test_a_bundle_route_403_uses_the_team_profile_list(self) -> None:
        now = datetime.datetime(2026, 6, 1, tzinfo=datetime.timezone.utc)
        der = b"\x30\x03\x01\x02\x03"
        content = base64.b64encode(_profile_bytes()).decode("ascii")

        def fetch(method, path, body):
            self.assertNotIn("include=", path)
            if path.startswith("/v1/certificates"):
                return {"data": [{
                    "id": "cert-1",
                    "attributes": {
                        "certificateType": "DISTRIBUTION",
                        "certificateContent": base64.b64encode(der).decode("ascii"),
                    },
                }]}
            if path.startswith("/v1/bundleIds?"):
                return {"data": [{"id": "bundle-1"}]}
            if path.startswith("/v1/bundleIds/bundle-1/profiles"):
                raise SystemExit("error: App Store Connect API returned HTTP 403: no")
            if path.startswith("/v1/profiles?"):
                return {"data": [{
                    "id": "PROF1",
                    "attributes": {
                        "name": "Racer App Store",
                        "profileType": "IOS_APP_STORE",
                        "expirationDate": "2027-06-01T00:00:00Z",
                        "profileContent": content,
                    },
                    "relationships": {
                        "bundleId": {"data": {"id": "bundle-1"}},
                        "certificates": {"data": [{"id": "cert-1"}]},
                    },
                }]}
            raise AssertionError((method, path, body))

        with tempfile.TemporaryDirectory() as tmp:
            with mock.patch.object(tf, "_PROFILES_DIR", Path(tmp)):
                name = tf.distribution_profile_name(
                    specifier="",
                    local_ders=[der],
                    fetch=fetch,
                    now=now,
                )
        self.assertEqual(name.name, "Racer App Store")
        self.assertFalse(name.xcode_managed)

    def test_profile_bytes_must_name_this_bundle_and_certificate(self) -> None:
        der = b"\x30\x03\x01\x02\x03"

        def covers(app_id: str, cert: bytes = der) -> bool:
            meta = {
                "Entitlements": {"application-identifier": app_id},
                "DeveloperCertificates": [cert],
            }
            return tf.profile_covers(meta, [der])

        self.assertTrue(covers("9L45FNA7XM.com.cascadiacollections.racer"))
        self.assertFalse(covers("9L45FNA7XM.com.cascadiacollections.racer.extra"))
        self.assertFalse(covers("TEAM.com.cascadiacollections.racer"))
        self.assertFalse(covers("9L45FNA7XM.com.cascadiacollections.racer", b"other"))

    def test_an_xcode_profile_name_is_usable(self) -> None:
        tf._check_profile_name(
            "iOS Team Store Provisioning Profile: com.cascadiacollections.racer",
        )
        with self.assertRaises(SystemExit):
            tf._check_profile_name('bad "name')

    def test_api_error_keeps_apple_detail(self) -> None:
        body = json.dumps({"errors": [{
            "title": "This request is forbidden for security reasons",
            "detail": "This operation can only be performed by the Account Holder.",
        }]}).encode()
        token = "header.payload.sig"

        def opener(request, timeout):
            self.assertIn(token, request.get_header("Authorization"))
            raise urllib.error.HTTPError(
                request.full_url, 403, "Forbidden", email.message.Message(), io.BytesIO(body),
            )

        with self.assertRaises(SystemExit) as raised:
            tf.asc_json(
                "POST",
                "https://api.appstoreconnect.apple.com/v1/profiles",
                token,
                {"data": {}},
                opener=opener,
            )
        message = str(raised.exception)
        self.assertIn("403", message)
        self.assertIn("forbidden for security reasons", message)
        self.assertIn("Account Holder", message)
        self.assertNotIn(token, message)

    def test_jwt_signing_does_not_print_the_key(self) -> None:
        der = bytes([0x30, 0x44, 0x02, 0x20]) + (b"\x11" * 32) + bytes([0x02, 0x20]) + (b"\x22" * 32)
        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "AuthKey.p8"
            key.write_text("-----BEGIN PRIVATE KEY-----\nSECRET\n-----END PRIVATE KEY-----\n", encoding="utf-8")
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
                token = tf.asc_jwt(
                    key, "AB12CD34EF", "00000000-0000-0000-0000-000000000000",
                    now=1_700_000_000, sign=lambda _data: der,
                )
        self.assertNotIn("SECRET", token)
        self.assertNotIn("SECRET", buf.getvalue())
        self.assertEqual(token.count("."), 2)

    def test_an_unknown_identity_is_refused(self) -> None:
        with mock.patch.dict(os.environ, {"IOS_CODE_SIGN_IDENTITY": "iPhone Distribution"}, clear=True):
            with self.assertRaises(SystemExit) as raised:
                tf.code_sign_identity()
        self.assertIn("Apple Distribution", str(raised.exception))
        self.assertIn("Apple Development", str(raised.exception))

    def test_api_key_flags_require_the_whole_triple(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "AuthKey.p8"
            key.write_text("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n", encoding="utf-8")
            env = {
                "APP_STORE_CONNECT_API_KEY_ID": "AB12CD34EF",
                "APP_STORE_CONNECT_ISSUER_ID": "00000000-0000-0000-0000-000000000000",
                "APP_STORE_CONNECT_API_KEY_PATH": str(key),
            }
            with mock.patch.dict(os.environ, env, clear=True):
                flags = tf.app_store_connect_auth_flags()
                auth = tf.provisioning_auth_args()
            self.assertEqual(
                flags,
                [
                    "-authenticationKeyPath", str(key),
                    "-authenticationKeyID", "AB12CD34EF",
                    "-authenticationKeyIssuerID", "00000000-0000-0000-0000-000000000000",
                ],
            )
            self.assertEqual(auth, ["-allowProvisioningUpdates", *flags])
            env.pop("APP_STORE_CONNECT_ISSUER_ID")
            with mock.patch.dict(os.environ, env, clear=True):
                with self.assertRaises(SystemExit) as raised:
                    tf.app_store_connect_auth_flags()
            self.assertIn("APP_STORE_CONNECT_ISSUER_ID", str(raised.exception))

    def test_a_bad_api_key_file_is_refused_without_dumping_it(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "AuthKey.p8"
            key.write_bytes(b"not a private key")
            env = {
                "APP_STORE_CONNECT_API_KEY_ID": "not-a-key-id",
                "APP_STORE_CONNECT_ISSUER_ID": "00000000-0000-0000-0000-000000000000",
                "APP_STORE_CONNECT_API_KEY_PATH": str(key),
            }
            with mock.patch.dict(os.environ, env, clear=True):
                with self.assertRaises(SystemExit) as raised:
                    tf.app_store_connect_auth_flags()
            self.assertIn("APP_STORE_CONNECT_API_KEY_ID", str(raised.exception))
            self.assertNotIn("not-a-key-id", str(raised.exception))
            env["APP_STORE_CONNECT_API_KEY_ID"] = "AB12CD34EF"
            with mock.patch.dict(os.environ, env, clear=True):
                with self.assertRaises(SystemExit) as raised:
                    tf.app_store_connect_auth_flags()
            self.assertIn("PEM", str(raised.exception))
            self.assertNotIn("not a private key", str(raised.exception))

    def test_decoded_secrets_are_mode_600_and_not_echoed(self) -> None:
        secret = b"super-secret-p12-bytes"
        raw = base64.b64encode(secret).decode("ascii")
        wrapped = "\n".join(raw[i:i + 4] for i in range(0, len(raw), 4))
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "cert.p12"
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
                tf.write_decoded_secret(wrapped, dest, label="APPLE_DISTRIBUTION_CERTIFICATE_P12_BASE64")
            self.assertNotIn("super-secret", buf.getvalue())
            self.assertEqual(dest.read_bytes(), secret)
            self.assertEqual(dest.stat().st_mode & 0o777, 0o600)
            with self.assertRaises(SystemExit) as raised:
                tf.write_decoded_secret("!!!!", dest, label="APPLE_DISTRIBUTION_CERTIFICATE_P12_BASE64")
            self.assertIn("APPLE_DISTRIBUTION_CERTIFICATE_P12_BASE64", str(raised.exception))
            self.assertNotIn("!!!!", str(raised.exception))

    def test_api_key_secret_accepts_pem_or_base64(self) -> None:
        pem = "-----BEGIN PRIVATE KEY-----\nLINE\n-----END PRIVATE KEY-----\n"
        encoded = base64.b64encode(pem.encode("utf-8")).decode("ascii")
        wrapped = "\n".join(encoded[i:i + 4] for i in range(0, len(encoded), 4))
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "AuthKey.p8"
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
                tf.write_api_key_secret(pem.replace("\n", "\r\n"), dest)
            self.assertNotIn("PRIVATE KEY", buf.getvalue())
            self.assertEqual(dest.read_text(encoding="utf-8"), pem)
            self.assertNotIn("\r", dest.read_text(encoding="utf-8"))
            self.assertEqual(dest.stat().st_mode & 0o777, 0o600)
            from_b64 = Path(tmp) / "from-b64.p8"
            tf.write_api_key_secret(wrapped, from_b64)
            self.assertEqual(from_b64.read_bytes(), dest.read_bytes())
            with self.assertRaises(SystemExit) as raised:
                tf.write_api_key_secret("!!!!", dest, label="APP_STORE_CONNECT_API_KEY_P8")
            self.assertIn("APP_STORE_CONNECT_API_KEY_P8", str(raised.exception))
            self.assertNotIn("!!!!", str(raised.exception))
            with self.assertRaises(SystemExit) as raised:
                tf.write_api_key_secret("   \n", dest)
            self.assertIn("empty", str(raised.exception))

    def test_ci_exports_an_ipa_and_local_upload_stays_on_xcodebuild(self) -> None:
        local = tf.export_options("9L45FNA7XM", external=False, via_altool=False)
        ci = tf.export_options("9L45FNA7XM", external=False, via_altool=True)
        external = tf.export_options("9L45FNA7XM", external=True, via_altool=True)
        self.assertEqual(local["destination"], "upload")
        self.assertEqual(ci["destination"], "export")
        self.assertTrue(local["testFlightInternalTestingOnly"])
        self.assertTrue(ci["testFlightInternalTestingOnly"])
        self.assertFalse(external["testFlightInternalTestingOnly"])
        self.assertEqual(ci["method"], "app-store-connect")
        self.assertEqual(ci["signingStyle"], "automatic")
        self.assertTrue(ci["uploadSymbols"])
        self.assertFalse(ci["manageAppVersionAndBuildNumber"])
        source = (ROOT / "tools" / "testflight.py").read_text(encoding="utf-8")
        self.assertIn('any(flag == "-authenticationKeyPath" for flag in auth)', source)
        self.assertIn('"altool"', source)
        self.assertIn('"--upload-app"', source)
        self.assertIn('"--type"', source)
        self.assertIn('"ios"', source)
        self.assertIn('"--apiKey"', source)
        self.assertIn('"--apiIssuer"', source)
        self.assertIn('.appstoreconnect', source)
        self.assertIn("private_keys", source)

    def test_altool_key_copies_are_mode_600_and_a_different_key_is_kept(self) -> None:
        pem = b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            key = root / "AuthKey.p8"
            key.write_bytes(pem)
            home = root / "home"
            work = root / "work"
            created = tf.install_altool_private_key(key, "AB12CD34EF", home=home, work=work)
            home_key = home / ".appstoreconnect" / "private_keys" / "AuthKey_AB12CD34EF.p8"
            work_key = work / "private_keys" / "AuthKey_AB12CD34EF.p8"
            self.assertEqual(created, [home_key, work_key])
            for path in created:
                self.assertEqual(path.read_bytes(), pem)
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            again = tf.install_altool_private_key(key, "AB12CD34EF", home=home, work=work)
            self.assertEqual(again, [])
            other = root / "other.p8"
            other.write_bytes(pem + b"X")
            home_key.unlink()
            with self.assertRaises(SystemExit):
                tf.install_altool_private_key(other, "AB12CD34EF", home=home, work=work)
            self.assertFalse(home_key.exists())
            self.assertEqual(work_key.read_bytes(), pem)

    def test_an_app_store_profile_installs_and_a_development_profile_does_not(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            uuid = tf.install_provisioning_profile(_profile_bytes(), dest)
            self.assertEqual(uuid, "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE")
            installed = dest / f"{uuid}.mobileprovision"
            self.assertEqual(installed.read_bytes(), _profile_bytes())
            with self.assertRaises(SystemExit) as raised:
                tf.install_provisioning_profile(
                    _profile_bytes({"ProvisionedDevices": ["00000000-0000000000000000"]}),
                    dest,
                )
            self.assertIn("ProvisionedDevices", str(raised.exception))
            with self.assertRaises(SystemExit) as raised:
                tf.install_provisioning_profile(_profile_bytes({"ProvisionsAllDevices": True}), dest)
            self.assertIn("enterprise", str(raised.exception))
            with self.assertRaises(SystemExit) as raised:
                tf.install_provisioning_profile(_profile_bytes(bundle="com.example.other"), dest)
            self.assertIn("com.example.other", str(raised.exception))
            with self.assertRaises(SystemExit):
                tf.install_provisioning_profile(b"not a profile", dest)

    def test_archive_and_export_share_the_auth_flags(self) -> None:
        source = (ROOT / "tools" / "testflight.py").read_text(encoding="utf-8")
        self.assertEqual(source.count("*auth,"), 2)
        self.assertIn('"-authenticationKeyPath"', source)
        self.assertIn('"-authenticationKeyID"', source)
        self.assertIn('"-authenticationKeyIssuerID"', source)
        self.assertIn('DEFAULT_CODE_SIGN_IDENTITY = "Apple Development"', source)
        self.assertIn('"signingStyle": "automatic"', source)

    def test_the_testflight_workflow_uploads_main_and_names_its_secrets(self) -> None:
        workflow = (ROOT / ".github/workflows/testflight.yml").read_text(encoding="utf-8")
        doc = (ROOT / "docs/testflight.md").read_text(encoding="utf-8")
        just = (ROOT / "Justfile").read_text(encoding="utf-8")
        source = (ROOT / "tools" / "testflight.py").read_text(encoding="utf-8")
        self.assertIn("workflow_dispatch:", workflow)
        self.assertIn("pull_request:", workflow)
        self.assertNotIn("workflow_call", workflow)
        self.assertNotIn("workflow_run", workflow)
        self.assertNotIn("schedule:", workflow)
        on_block = workflow.split("\non:", 1)[1].split("\npermissions:", 1)[0]
        self.assertIn("workflow_dispatch:", on_block)
        self.assertIn("push:", on_block)
        self.assertIn("branches: [main]", on_block)
        self.assertRegex(
            workflow,
            r"upload:\n\s+description:.*\n\s+type: boolean\n\s+default: false",
        )
        self.assertIn("external:", on_block)
        self.assertIn("build_number:", on_block)
        ignore = on_block.split("paths-ignore:", 1)[1].split("\n  workflow_dispatch:", 1)[0]
        for pattern in ("**/*.md", "docs/**", ".github/**", "LICENSE", "**/*LICENSE*", "**/licenses.html"):
            self.assertIn(pattern, ignore)
        for kept in (
            "godot_templates.lock.json",
            "export_presets.cfg",
            "project.godot",
            "crates/",
            "tools/testflight.py",
        ):
            self.assertNotIn(kept, ignore)
        self.assertIn("github.ref == 'refs/heads/main' || startsWith(github.ref, 'refs/tags/v')", workflow)
        self.assertIn("group: testflight-${{ github.ref }}", workflow)
        self.assertIn("cancel-in-progress: false", workflow)
        self.assertIn("github.event_name == 'push' || inputs.upload", workflow)
        self.assertIn('if [ "$EVENT_NAME" = "push" ]; then', workflow)
        self.assertIn("::notice title=TestFlight secrets not configured::", workflow)
        self.assertIn("cascadiacollections", workflow)
        self.assertIn("skip=true", workflow)
        self.assertRegex(workflow, r'EVENT_NAME" = "push"[\s\S]*?exit 0')
        self.assertIn("::error title=Missing TestFlight secrets::", workflow)
        self.assertIn("exit 1", workflow)
        self.assertIn("destination=export", workflow)
        self.assertIn("altool", workflow)
        permissions = workflow.split("\npermissions:", 1)[1].split("\njobs:", 1)[0]
        self.assertIn("contents: read", permissions)
        self.assertIn("attestations: read", permissions)
        self.assertNotIn("write", permissions)
        self.assertIn("runs-on: xcode-27", workflow)
        self.assertNotIn("runs-on: macos-latest", workflow)
        self.assertIn("/Applications/Xcode_27.1.app", workflow)
        sdk = workflow.split("\n  ios-sdk:", 1)[1]
        self.assertIn("github.event_name == 'pull_request'", sdk)
        self.assertNotIn("secrets.", sdk)
        self.assertIn("CODE_SIGNING_ALLOWED=NO", sdk)
        self.assertIn("just ios-project release", sdk)
        self.assertNotIn("--upload", sdk)
        self.assertIn("persist-credentials: false", workflow)
        self.assertIn("IOS_CODE_SIGN_IDENTITY: Apple Distribution", workflow)
        self.assertIn("just testflight", workflow)
        self.assertIn("python3 tools/testflight.py", just)
        self.assertIn("security delete-keychain", workflow)
        self.assertIn("security create-keychain", workflow)
        self.assertIn("set-key-partition-list", workflow)
        cleanup = workflow.index("security delete-keychain")
        self.assertIn("if: always()", workflow[max(0, cleanup - 800):cleanup])
        self.assertIn('Library" / "MobileDevice" / "Provisioning Profiles"', source)
        self.assertIn("Library/MobileDevice/Provisioning Profiles", workflow)
        check = workflow.split("for name in", 1)[1].split("\n          do", 1)[0]
        for name in self.required_secrets:
            self.assertIn(f"secrets.{name}", workflow)
            self.assertIn(name, check)
            self.assertIn(f"`{name}`", doc)
        self.assertNotIn("IOS_PROVISIONING_PROFILE", check)
        self.assertNotIn("PROVISIONING_PROFILE", check)
        for old in (
            "APP_STORE_CONNECT_API_ISSUER_ID",
            "APP_STORE_CONNECT_API_KEY_P8_BASE64",
            "IOS_DISTRIBUTION_CERTIFICATE_P12_BASE64",
            "IOS_DISTRIBUTION_CERTIFICATE_PASSWORD",
        ):
            self.assertNotIn(old, workflow)
            self.assertNotIn(old, doc)
        self.assertIn("secrets.IOS_PROVISIONING_PROFILE_BASE64", workflow)
        self.assertIn("`IOS_PROVISIONING_PROFILE_BASE64`", doc)
        self.assertIn("optional", doc.lower())
        self.assertIn("if: always()", doc)
        self.assertIn("tools/godot_templates.lock.json", doc)
        self.assertIn("paths-ignore", workflow)
        self.assertIn('"altool"', source)
        self.assertIn("destination=export", source)
        self.assertIn("/v1/betaBuildLocalizations", source)
        self.assertIn("betaBuildLocalizations", source)
        self.assertIn("publish_what_to_test", source)
        self.assertIn("resolve_marketing_version", source)
        self.assertIn("usable_marketing_version", source)
        self.assertIn("$(MARKETING_VERSION)", source)
        self.assertIn("what-to-test", workflow)
        self.assertIn("App Store Connect API", doc)
        self.assertIn("WhatToTest.en-US.txt", doc)
        self.assertIn("application/short_version", (ROOT / "export_presets.cfg").read_text(encoding="utf-8"))
        self.assertEqual(tf.preset_short_version(), "0.1.0")


def _notes() -> str:
    return tf.read_what_to_test()


class WhatToTestUploadTests(unittest.TestCase):
    """App Store Connect What to Test upload. HTTP is mocked; nothing talks to Apple."""

    def setUp(self) -> None:
        self.notes = _notes()
        self.build = "2500.01.02"
        self.short = "0.1.0"
        self.app_id = "6826945227"
        self.build_id = "BUILD123"
        self.loc_id = "LOCENUS"
        self.calls: list[tuple[str, str, dict | None]] = []
        self.clock = 0.0
        self.slept: list[float] = []

    def monotonic(self) -> float:
        return self.clock

    def sleep(self, seconds: float) -> None:
        self.slept.append(seconds)
        self.clock += seconds

    def fetch_factory(self, handler):
        def fetch(method, path, body):
            self.calls.append((method, path, body))
            return handler(method, path, body)

        return fetch

    def app_and_build(self, *, builds, localizations, write=None):
        def handler(method, path, body):
            if path.startswith("/v1/apps?"):
                self.assertIn("filter[bundleId]=com.cascadiacollections.racer", path)
                return {"data": [{"id": self.app_id, "type": "apps"}]}
            if path.startswith("/v1/builds?"):
                self.assertIn(f"filter[app]={self.app_id}", path)
                self.assertIn(f"filter[version]={self.build}", path)
                self.assertIn(f"filter[preReleaseVersion.version]={self.short}", path)
                self.assertIn("filter[preReleaseVersion.platform]=IOS", path)
                payload = builds.pop(0) if builds else {"data": []}
                return payload
            if path == f"/v1/builds/{self.build_id}/betaBuildLocalizations":
                self.assertEqual(method, "GET")
                return localizations
            if write is not None:
                return write(method, path, body)
            raise AssertionError((method, path, body))

        return handler

    def test_polls_until_the_uploaded_build_appears(self) -> None:
        builds = [
            {"data": []},
            {"data": []},
            {"data": [{
                "id": self.build_id,
                "type": "builds",
                "attributes": {"version": self.build, "processingState": "PROCESSING"},
            }]},
        ]

        def write(method, path, body):
            self.assertEqual(method, "POST")
            self.assertEqual(path, "/v1/betaBuildLocalizations")
            return {"data": {"id": "NEWLOC"}}

        fetch = self.fetch_factory(self.app_and_build(
            builds=builds,
            localizations={"data": []},
            write=write,
        ))
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version=self.short,
                fetch=fetch,
                timeout=60,
                interval=5,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertTrue(sent)
        self.assertEqual(self.slept, [5, 5])
        build_gets = [path for method, path, _body in self.calls if path.startswith("/v1/builds?")]
        self.assertEqual(len(build_gets), 3)
        self.assertIn("POST", [method for method, _path, _body in self.calls])
        self.assertIn("What to Test for build 2500.01.02 sent", buf.getvalue())

    def test_posts_en_us_localization_when_absent(self) -> None:
        builds = [{"data": [{
            "id": self.build_id,
            "attributes": {"version": self.build},
        }]}]
        posted: list[dict] = []

        def write(method, path, body):
            self.assertEqual(method, "POST")
            self.assertEqual(path, "/v1/betaBuildLocalizations")
            posted.append(body)
            return {"data": {"id": "NEWLOC"}}

        fetch = self.fetch_factory(self.app_and_build(
            builds=builds,
            localizations={"data": [{
                "id": "LOCFR",
                "attributes": {"locale": "fr-FR", "whatsNew": "autre"},
            }]},
            write=write,
        ))
        with contextlib.redirect_stdout(io.StringIO()):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version=self.short,
                fetch=fetch,
                timeout=10,
                interval=1,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertTrue(sent)
        self.assertEqual(len(posted), 1)
        data = posted[0]["data"]
        self.assertEqual(data["type"], "betaBuildLocalizations")
        self.assertEqual(data["attributes"]["locale"], "en-US")
        self.assertEqual(data["attributes"]["whatsNew"], self.notes)
        self.assertEqual(data["relationships"]["build"]["data"], {"type": "builds", "id": self.build_id})
        self.assertNotIn("PATCH", [method for method, _path, _body in self.calls])

    def test_patches_en_us_localization_when_present(self) -> None:
        builds = [{"data": [{
            "id": self.build_id,
            "attributes": {"version": self.build},
        }]}]
        patched: list[tuple[str, dict]] = []

        def write(method, path, body):
            self.assertEqual(method, "PATCH")
            patched.append((path, body))
            return {"data": {"id": self.loc_id}}

        fetch = self.fetch_factory(self.app_and_build(
            builds=builds,
            localizations={"data": [
                {"id": "LOCFR", "attributes": {"locale": "fr-FR"}},
                {"id": self.loc_id, "attributes": {"locale": "en-US", "whatsNew": "old"}},
            ]},
            write=write,
        ))
        with contextlib.redirect_stdout(io.StringIO()):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version=self.short,
                fetch=fetch,
                timeout=10,
                interval=1,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertTrue(sent)
        self.assertEqual(len(patched), 1)
        path, body = patched[0]
        self.assertEqual(path, f"/v1/betaBuildLocalizations/{self.loc_id}")
        self.assertEqual(body["data"]["id"], self.loc_id)
        self.assertEqual(body["data"]["type"], "betaBuildLocalizations")
        self.assertEqual(body["data"]["attributes"]["whatsNew"], self.notes)
        self.assertNotIn("POST", [method for method, _path, _body in self.calls])

    def test_timeout_prints_a_non_fatal_paste_fallback(self) -> None:
        fetch = self.fetch_factory(self.app_and_build(
            builds=[],
            localizations={"data": []},
        ))
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version=self.short,
                fetch=fetch,
                timeout=10,
                interval=4,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertFalse(sent)
        text = buf.getvalue()
        self.assertIn("Upload succeeded", text)
        self.assertIn(f"build/testflight/{self.build}/WhatToTest.en-US.txt", text)
        self.assertIn("what-to-test", text)
        self.assertNotIn("PATCH", [method for method, _path, _body in self.calls])
        self.assertNotIn("POST", [method for method, _path, _body in self.calls])
        self.assertGreaterEqual(self.clock, 10)

    def test_missing_api_key_prints_a_non_fatal_paste_fallback(self) -> None:
        buf = io.StringIO()
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertFalse(tf.asc_credentials_configured())
            with contextlib.redirect_stdout(buf):
                sent = tf.publish_what_to_test(
                    notes=self.notes,
                    build_number=self.build,
                    short_version=self.short,
                    fetch=None,
                )
        self.assertFalse(sent)
        text = buf.getvalue()
        self.assertIn("Upload succeeded", text)
        self.assertIn(f"build/testflight/{self.build}/WhatToTest.en-US.txt", text)
        self.assertIn("what-to-test", text)
        self.assertEqual(self.calls, [])

    def test_publish_does_not_print_the_api_key_or_jwt(self) -> None:
        der = bytes([0x30, 0x44, 0x02, 0x20]) + (b"\x11" * 32) + bytes([0x02, 0x20]) + (b"\x22" * 32)
        token_holder: list[str] = []

        def fake_asc_json(method, url, token, body=None, opener=None):
            token_holder.append(token)
            if "/v1/apps?" in url:
                return {"data": [{"id": self.app_id}]}
            if "/v1/builds?" in url:
                return {"data": [{"id": self.build_id, "attributes": {"version": self.build}}]}
            if url.endswith("/betaBuildLocalizations"):
                return {"data": []}
            if method == "POST":
                return {"data": {"id": "NEWLOC"}}
            raise AssertionError((method, url, body))

        with tempfile.TemporaryDirectory() as tmp:
            key = Path(tmp) / "AuthKey.p8"
            key.write_text(
                "-----BEGIN PRIVATE KEY-----\nSECRETKEYMATERIAL\n-----END PRIVATE KEY-----\n",
                encoding="utf-8",
            )
            env = {
                "APP_STORE_CONNECT_API_KEY_ID": "AB12CD34EF",
                "APP_STORE_CONNECT_ISSUER_ID": "00000000-0000-0000-0000-000000000000",
                "APP_STORE_CONNECT_API_KEY_PATH": str(key),
            }
            buf = io.StringIO()
            with mock.patch.dict(os.environ, env, clear=True), \
                    mock.patch.object(tf, "asc_json", side_effect=fake_asc_json), \
                    contextlib.redirect_stdout(buf), \
                    contextlib.redirect_stderr(buf):
                fetch = tf.asc_fetch_from_env(now=lambda: 1_700_000_000, sign=lambda _data: der)
                sent = tf.publish_what_to_test(
                    notes=self.notes,
                    build_number=self.build,
                    short_version=self.short,
                    fetch=fetch,
                    timeout=10,
                    interval=1,
                    monotonic=self.monotonic,
                    sleep=self.sleep,
                )
        self.assertTrue(sent)
        self.assertTrue(token_holder)
        output = buf.getvalue()
        self.assertNotIn("SECRETKEYMATERIAL", output)
        self.assertNotIn("PRIVATE KEY", output)
        for token in token_holder:
            self.assertNotIn(token, output)
            self.assertEqual(token.count("."), 2)

    def test_http_500_after_upload_is_non_fatal(self) -> None:
        def handler(method, path, body):
            raise SystemExit(
                "error: App Store Connect API returned HTTP 500: "
                "An unexpected error occurred.: An unexpected error occurred on the server side. "
                "If this issue continues, contact us at https://developer.apple.com/contact/."
            )

        fetch = self.fetch_factory(handler)
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version=self.short,
                fetch=fetch,
                timeout=10,
                interval=1,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertFalse(sent)
        text = buf.getvalue()
        self.assertIn("warning:", text)
        self.assertIn("HTTP 500", text)
        self.assertIn("unexpected error occurred", text)
        self.assertIn("Upload succeeded", text)
        self.assertIn(f"build/testflight/{self.build}/WhatToTest.en-US.txt", text)
        self.assertIn("what-to-test", text)
        self.assertNotIn("PATCH", [method for method, _path, _body in self.calls])
        self.assertNotIn("POST", [method for method, _path, _body in self.calls])

    def test_network_error_after_upload_is_non_fatal(self) -> None:
        def handler(method, path, body):
            raise SystemExit("error: could not reach the App Store Connect API")

        fetch = self.fetch_factory(handler)
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version=self.short,
                fetch=fetch,
                timeout=10,
                interval=1,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertFalse(sent)
        text = buf.getvalue()
        self.assertIn("warning:", text)
        self.assertIn("could not reach the App Store Connect API", text)
        self.assertIn("Upload succeeded", text)
        self.assertIn(f"build/testflight/{self.build}/WhatToTest.en-US.txt", text)

    def test_unresolved_marketing_version_is_not_sent(self) -> None:
        def handler(method, path, body):
            raise AssertionError("placeholder marketing version must not reach App Store Connect")

        fetch = self.fetch_factory(handler)
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            sent = tf.publish_what_to_test(
                notes=self.notes,
                build_number=self.build,
                short_version="$(MARKETING_VERSION)",
                fetch=fetch,
                timeout=10,
                interval=1,
                monotonic=self.monotonic,
                sleep=self.sleep,
            )
        self.assertFalse(sent)
        self.assertEqual(self.calls, [])
        text = buf.getvalue()
        self.assertIn("$(MARKETING_VERSION)", text)
        self.assertIn("Upload succeeded", text)
        self.assertIn(f"build/testflight/{self.build}/WhatToTest.en-US.txt", text)
        with self.assertRaises(SystemExit) as raised:
            tf.builds_query(
                app_id=self.app_id,
                short_version="$(MARKETING_VERSION)",
                build_number=self.build,
            )
        self.assertIn("MARKETING_VERSION", str(raised.exception))
        query = tf.builds_query(
            app_id=self.app_id,
            short_version=self.short,
            build_number=self.build,
        )
        self.assertIn("filter[preReleaseVersion.version]=0.1.0", query)
        self.assertNotIn("MARKETING_VERSION", query)


class MarketingVersionTests(unittest.TestCase):
    """Godot leaves $(MARKETING_VERSION) in the exported plist until archive."""

    def write_plist(self, path: Path, short: object) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("wb") as handle:
            plistlib.dump({"CFBundleShortVersionString": short, "CFBundleVersion": "1"}, handle)

    def test_placeholders_are_rejected(self) -> None:
        self.assertIsNone(tf.usable_marketing_version("$(MARKETING_VERSION)"))
        self.assertIsNone(tf.usable_marketing_version("${MARKETING_VERSION}"))
        self.assertIsNone(tf.usable_marketing_version("$MARKETING_VERSION"))
        self.assertIsNone(tf.usable_marketing_version("  "))
        self.assertIsNone(tf.usable_marketing_version(None))
        self.assertEqual(tf.usable_marketing_version(" 0.1.0 "), "0.1.0")

    def test_exported_godot_plist_placeholder_falls_back_to_the_preset(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            exported = root / "Racer-Info.plist"
            self.write_plist(exported, "$(MARKETING_VERSION)")
            presets = root / "export_presets.cfg"
            presets.write_text('application/short_version="0.1.0"\n', encoding="utf-8")
            self.assertIsNone(tf.plist_short_version(exported))
            version = tf.resolve_marketing_version(exported_plist=exported, presets=presets)
        self.assertEqual(version, "0.1.0")

    def test_the_preset_fallback_uses_the_options_for_the_named_ios_export(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            presets = Path(tmp) / "export_presets.cfg"
            presets.write_text(
                '[preset.0]\nname="Staging"\nplatform="iOS"\n'
                '[preset.0.options]\napplication/short_version="9.9.9"\n'
                '[preset.2]\nname="iOS"\nplatform="iOS"\n'
                '[preset.2.options]\napplication/short_version="0.1.0"\n',
                encoding="utf-8",
            )
            self.assertEqual(tf.resolve_marketing_version(presets=presets), "0.1.0")

    def test_the_preset_fallback_does_not_borrow_a_version_from_another_export(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            presets = Path(tmp) / "export_presets.cfg"
            staging = ('[preset.0]\nname="Staging"\nplatform="iOS"\n'
                       '[preset.0.options]\napplication/short_version="9.9.9"\n')
            for extra in ('', '[preset.2]\nname="iOS"\nplatform="iOS"\n'):
                with self.subTest(extra=extra):
                    presets.write_text(staging + extra, encoding="utf-8")
                    with self.assertRaises(SystemExit):
                        tf.resolve_marketing_version(presets=presets)

    def test_archived_app_plist_wins_over_the_exported_placeholder(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            exported = root / "Racer-Info.plist"
            self.write_plist(exported, "$(MARKETING_VERSION)")
            archive = root / "Racer.xcarchive"
            archived = tf.archived_app_info_plist(archive)
            self.write_plist(archived, "0.1.0")
            presets = root / "export_presets.cfg"
            presets.write_text('application/short_version="9.9.9"\n', encoding="utf-8")
            version = tf.resolve_marketing_version(
                archive=archive,
                exported_plist=exported,
                presets=presets,
            )
        self.assertEqual(version, "0.1.0")

    def test_archived_version_survives_an_invalid_utf8_preset(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "Racer.xcarchive"
            self.write_plist(tf.archived_app_info_plist(archive), "0.1.0")
            presets = Path(tmp) / "export_presets.cfg"
            presets.write_bytes(b"\xff")
            self.assertEqual(tf.resolve_marketing_version(archive=archive, presets=presets), "0.1.0")

    def test_archive_application_properties_are_used_when_the_app_plist_is_missing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "Racer.xcarchive"
            archive.mkdir()
            with (archive / "Info.plist").open("wb") as handle:
                plistlib.dump(
                    {"ApplicationProperties": {"CFBundleShortVersionString": "0.1.0"}},
                    handle,
                )
            version = tf.resolve_marketing_version(archive=archive, presets=Path(tmp) / "missing.cfg")
        self.assertEqual(version, "0.1.0")

    def test_an_unresolved_archive_and_preset_are_an_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            exported = root / "Racer-Info.plist"
            self.write_plist(exported, "$(MARKETING_VERSION)")
            presets = root / "export_presets.cfg"
            presets.write_text('application/short_version="$(MARKETING_VERSION)"\n', encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                tf.resolve_marketing_version(exported_plist=exported, presets=presets)
        self.assertIn("marketing version", str(raised.exception))
        self.assertNotIn("$(MARKETING_VERSION)", str(raised.exception))

    def test_the_repo_preset_short_version_is_resolved(self) -> None:
        self.assertEqual(tf.preset_short_version(), "0.1.0")
        preset = (ROOT / "export_presets.cfg").read_text(encoding="utf-8")
        self.assertIn('application/short_version="0.1.0"', preset)
        source = (ROOT / "tools" / "testflight.py").read_text(encoding="utf-8")
        self.assertNotIn(
            'short_version = metadata.get("CFBundleShortVersionString")',
            source,
        )
        self.assertIn("resolve_marketing_version(", source)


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
