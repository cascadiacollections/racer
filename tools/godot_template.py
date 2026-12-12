#!/usr/bin/env python3
"""racer's own Godot Android engine: Godot built from source without the
parts of the engine this game never uses (docs/godot-templates.md). Ported
from Salt Line's tools/godot_template.py. Standard library only, Python 3.9+.

    godot_template.py key
        Print the key: a hash of everything that decides what the build
        produces (Godot tag and commit, the SCons version, the build profile,
        the patches, the SCons flags, and the source of this file's build
        functions). The
        release holding a build is named godot-templates-<version>-<key>.
        CI workflow files are deliberately not part of it: bumping an action
        pin must not orphan the pinned engine (docs/godot-templates.md).

    godot_template.py build [--arch A] [--src DIR] [--out DIR] [-j N]
        Fetch the pinned Godot source (a shallow clone of the tag, checked
        against the pinned commit and refused if its tracked files are
        changed), apply tools/godot_patches/*.patch for the length of the
        build, and build the Android release engine into --out (default
        build/godot-templates). Runs the pinned SCons through uv; needs
        ANDROID_HOME (Godot installs the NDK it wants with sdkmanager).

    godot_template.py build-ios [--optimize size_extra|size] [--src DIR] [--out DIR] [-j N]
        Same profile and patches, for the iOS arm64 release static library,
        packed into build/godot-templates/ios.zip by replacing
        libgodot.a inside the official 4.8 ios.zip. Also copies that zip
        to ios-stripped.zip and marks it local. Needs Xcode (macOS).
        The committed profile sets metal=false and rendering_device=false;
        this command drops those two keys, because Godot applies a profile
        after the command line, 4.8 turns Metal off with RenderingDevice,
        and the pinned iOS archive keeps Metal (detect.py defaults it on).
        The project selects Compatibility; glslang stays stripped, so Mobile's
        boot blit has no shader. Not part of the Android key.

    godot_template.py prepare-ios [--require] [--dry-run]
        Put a zip Godot can export at build/godot-templates/ios.zip, which
        is the iOS preset's custom_template/release. Order: the lock's
        ios.sha256 when a local file or the pinned release matches, else a
        local `just ios-template` zip, else the official 4.8 ios.zip with
        a warning. --require makes the official fallback an error. --dry-run
        prints the choice and writes nothing. STRIPPED_ENGINE=off forces the
        official template, same as Android.

    godot_template.py build-linux [--optimize size_extra|size] [--src DIR] [--out DIR] [-j N]
        The Android profile and flags, for a Linux x86_64 release template.
        Desktop uses gl_compatibility, so metal=false stays. Not part of
        the Android key.

    godot_template.py check
        Report whether tools/godot_templates.lock.json pins an engine for the
        current key. Drift and an unpinned lock are warnings (exports fall
        back to the official engine); a lock written from a local build
        (`lock --dir`) is an error, since nobody else can fetch it.

    godot_template.py prepare-android [--require]
        Unpack the official Gradle build template (android_source.zip) into
        android/build, then `engine`.

    godot_template.py engine [--require]
        Put the engine the lock pins into android/build's release godot-lib
        AAR (Gradle exports ignore custom_template/release, so the library is
        swapped inside the AAR the Gradle project links), after checking its
        sha256 against the lock and that the official engine's compiler built
        it (both share the template's libc++_shared.so). The engine comes
        from build/godot-templates when a file there matches the lock, else
        from the pinned release (gh CLI). When the lock does not match the
        current key, pins nothing, or STRIPPED_ENGINE=off is set, the AAR
        gets the official engine back and a loud warning is printed;
        --require makes that an error. Always restores the official entry
        first, so switching back never keeps a stale stripped library.

    godot_template.py lock [--dir DIR | --release]
        Rewrite the lock for the current key from the build in DIR (default
        build/godot-templates; marked "source": "local", for trying a build
        on a phone, never for a pull request), or with --release from the
        file the godot-templates workflow published for this key, after
        `gh attestation verify` proves that workflow built it on main.
"""

from __future__ import annotations

import argparse
import hashlib
import inspect
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path
from typing import Callable, NoReturn, Optional

ROOT = Path(__file__).resolve().parent.parent
PROFILE = ROOT / "tools" / "godot_build_profile.json"
LOCK = ROOT / "tools" / "godot_templates.lock.json"
# Patches to the Godot source, applied in name order before the build and
# taken off again after it (docs/godot-templates.md). Part of the key.
PATCHES = ROOT / "tools" / "godot_patches"
DEFAULT_OUT = ROOT / "build" / "godot-templates"
ANDROID_BUILD = ROOT / "android" / "build"
REPO = "cascadiacollections/racer"

GODOT_VERSION = "4.8"
GODOT_TAG = f"{GODOT_VERSION}-stable"
# The commit the tag points at. A moved tag fails the build instead of
# quietly building something else.
GODOT_COMMIT = "6b1d9928daae3867beddb1110a99468b4b09cf34"
GODOT_GIT = "https://github.com/godotengine/godot.git"
# SCons, pinned: a different SCons can build different bytes. Run through uv.
SCONS_VERSION = "4.11.1"
SCONS = ["uvx", "--from", f"scons=={SCONS_VERSION}", "scons"]
# Who may have built a release this lock trusts (lock --release).
SIGNER_WORKFLOW = f"{REPO}/.github/workflows/godot-templates.yml"
SIGNER_REF = "refs/heads/main"

# How it is compiled; the build profile holds what is left out. `lto` and
# `production` must be on the command line: SConstruct sets them after it
# reads the profile. Swappy paces Vulkan frames; this build has no Vulkan.
FLAGS = [
    "platform=android",
    "swappy=no",
    "target=template_release",
    "production=yes",
    "lto=full",
    "optimize=size_extra",
    "debug_symbols=no",
]
ARCH = "arm64"
# export_presets.cfg, Android: arm64-v8a only.
ANDROID_ABI = "arm64-v8a"
ENGINE = f"libgodot.android.template_release.{ARCH}.so"


def fail(msg: str) -> NoReturn:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def warn(msg: str) -> None:
    # GitHub turns this into an annotation; locally it is a banner, since
    # this is the line that says a 71 MB engine is about to ship.
    if os.environ.get("GITHUB_ACTIONS"):
        print(f"::warning::{msg}", file=sys.stderr)
    else:
        bar = "!" * 72
        print(f"\n{bar}\nWARNING: {msg}\n{bar}\n", file=sys.stderr)


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def scons_args(arch: str) -> list[str]:
    return [*FLAGS, f"arch={arch}"]


def key() -> str:
    h = hashlib.sha256()
    h.update(f"{GODOT_TAG}\n{GODOT_COMMIT}\nscons {SCONS_VERSION}\n".encode())
    # The code that builds, so a change to it moves the key.
    for fn in RECIPE:
        h.update(inspect.getsource(fn).encode())
    h.update(" ".join(scons_args(ARCH)).encode())
    for patch in patches():
        h.update(patch.name.encode())
        h.update(patch.read_bytes())
    # Canonical JSON, so reformatting the profile does not force a rebuild.
    profile = json.loads(PROFILE.read_text(encoding="utf-8"))
    h.update(json.dumps(profile, sort_keys=True, separators=(",", ":")).encode())
    return h.hexdigest()[:16]


def release_tag(k: str) -> str:
    return f"godot-templates-{GODOT_VERSION}-{k}"


def run(cmd: list[str], cwd: Optional[Path] = None) -> None:
    print("+ " + " ".join(cmd), flush=True)
    subprocess.run(cmd, cwd=cwd, check=True)


def fetch_source(src: Path) -> None:
    if not (src / ".git").exists():
        src.parent.mkdir(parents=True, exist_ok=True)
        run(["git", "clone", "--depth", "1", "--branch", GODOT_TAG, GODOT_GIT, str(src)])
    head = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=src, check=True, capture_output=True, text=True
    ).stdout.strip()
    if head != GODOT_COMMIT:
        fail(f"{src} is at {head}, not {GODOT_TAG} ({GODOT_COMMIT})")
    dirty = subprocess.run(
        ["git", "status", "--porcelain", "--untracked-files=no"],
        cwd=src, check=True, capture_output=True, text=True,
    ).stdout.strip()
    if dirty:
        fail(f"{src} has local changes to tracked files (a build that was killed leaves "
             f"its patches on: `git -C {src} checkout -- .` takes them off):\n{dirty}")


def check_profile(src: Path) -> None:
    """Godot applies a build profile's options without checking their names,
    so an option renamed or removed in a new Godot would be silently ignored.
    Fail instead when this source tree does not know one."""
    profile = json.loads(PROFILE.read_text(encoding="utf-8"))
    known = (src / "SConstruct").read_text(encoding="utf-8")
    for detect in (src / "platform").glob("*/detect.py"):
        known += detect.read_text(encoding="utf-8")
    unknown = []
    for option in profile.get("disabled_build_options", {}):
        m = re.fullmatch(r"module_(\w+)_enabled", option)
        if m:
            if not (src / "modules" / m.group(1) / "config.py").is_file():
                unknown.append(option)
        elif f'"{option}"' not in known:
            unknown.append(option)
    if unknown:
        fail(f"{PROFILE.name} sets options Godot {GODOT_TAG} does not have: {', '.join(unknown)}")


def patches() -> list[Path]:
    return sorted(PATCHES.glob("*.patch"))


def patch_source(src: Path, reverse: bool = False) -> None:
    """Apply every patch to the source tree, or take them off again. A patch
    that does not apply cleanly (a Godot upgrade moved the code) fails the
    build instead of building something half patched."""
    todo = patches()
    for patch in reversed(todo) if reverse else todo:
        run(["git", "apply", *(["--reverse"] if reverse else []), "--whitespace=nowarn", str(patch)], cwd=src)


def build(arch: str, src: Path, out: Path, jobs: int) -> None:
    fetch_source(src)
    check_profile(src)
    patch_source(src)
    try:
        run([*SCONS, f"-j{jobs}", *scons_args(arch), f"build_profile={PROFILE}"], cwd=src)
    finally:
        # The tree goes back to the tag, so the next build's check of it holds.
        patch_source(src, reverse=True)
    # Android builds move the library into the Gradle project's libs.
    abi = {"arm64": "arm64-v8a", "x86_64": "x86_64"}.get(arch, arch)
    built = src / "platform" / "android" / "java" / "lib" / "libs" / "release" / abi / "libgodot_android.so"
    if not built.is_file():
        fail(f"SCons finished but {built} is missing")
    out.mkdir(parents=True, exist_ok=True)
    dest = out / f"libgodot.android.template_release.{arch}.so"
    shutil.copy2(built, dest)
    print(f"{dest}  {dest.stat().st_size} bytes  sha256 {sha256(dest)}")


def elf_comment(data: bytes) -> list[str]:
    """The strings in an ELF64 little-endian file's .comment section: the
    compiler and linker versions that built it."""
    if data[:6] != b"\x7fELF\x02\x01":
        fail("not a 64-bit little-endian ELF file")
    shoff = int.from_bytes(data[0x28:0x30], "little")
    shentsize = int.from_bytes(data[0x3A:0x3C], "little")
    shnum = int.from_bytes(data[0x3C:0x3E], "little")
    shstrndx = int.from_bytes(data[0x3E:0x40], "little")

    def section(i: int) -> tuple[int, int, int]:
        base = shoff + i * shentsize
        name = int.from_bytes(data[base : base + 4], "little")
        off = int.from_bytes(data[base + 0x18 : base + 0x20], "little")
        size = int.from_bytes(data[base + 0x20 : base + 0x28], "little")
        return name, off, size

    _, stroff, _ = section(shstrndx)
    for i in range(shnum):
        name, off, size = section(i)
        end = data.index(b"\0", stroff + name)
        if data[stroff + name : end] == b".comment":
            return [x.decode("utf-8", "replace") for x in data[off : off + size].split(b"\0") if x]
    return []


def check_compiler(engine: bytes, official: bytes) -> None:
    """The stripped engine and the official one must come from the same
    compiler: they load the same libc++_shared.so from the template."""
    ours, theirs = elf_comment(engine), elf_comment(official)
    if not ours or not theirs or ours[0] != theirs[0]:
        fail(
            "the engine was not built by the compiler the official template was "
            f"(ours: {ours[:1]}, official: {theirs[:1]}); build with the NDK Godot "
            "asks for (platform/android/detect.py, get_ndk_version)"
        )
    print(f"compiler matches the official engine: {ours[0]}")


def official_templates() -> Path:
    """Where the Godot editor keeps the official templates for this version."""
    if "GODOT_TEMPLATES" in os.environ:
        return Path(os.environ["GODOT_TEMPLATES"])
    if sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support" / "Godot"
    elif sys.platform == "win32":
        base = Path(os.environ["APPDATA"]) / "Godot"
    else:
        base = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local" / "share")) / "godot"
    return base / "export_templates" / f"{GODOT_VERSION}.stable"


def source_zip() -> Path:
    source = official_templates() / "android_source.zip"
    if not source.is_file():
        fail(f"missing {source}; install Godot's {GODOT_VERSION} export templates")
    return source


AAR = Path("libs") / "release" / "godot-lib.template_release.aar"
AAR_ENTRY = f"jni/{ANDROID_ABI}/libgodot_android.so"


def prepare_android(require: bool) -> None:
    """Install the official Gradle project, then choose its engine."""
    source = source_zip()
    if ANDROID_BUILD.exists():
        shutil.rmtree(ANDROID_BUILD)
    ANDROID_BUILD.mkdir(parents=True)
    with zipfile.ZipFile(source) as archive:
        for info in archive.infolist():
            dest = (ANDROID_BUILD / info.filename).resolve()
            if ANDROID_BUILD.resolve() not in dest.parents and dest != ANDROID_BUILD.resolve():
                fail("Android source template contains an unsafe path")
        archive.extractall(ANDROID_BUILD)
    (ANDROID_BUILD / ".gdignore").touch()
    (ANDROID_BUILD.parent / ".build_version").write_text(f"{GODOT_VERSION}.stable\n")
    (ANDROID_BUILD / "gradlew").chmod(0o755)
    print(f"Android Gradle template unpacked: {ANDROID_BUILD}")
    select_engine(require)


def read_lock() -> dict:
    try:
        return json.loads(LOCK.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return {}


def lock_status() -> tuple[Optional[str], dict]:
    """(why the lock cannot be used, or None; the lock)."""
    lock = read_lock()
    k = key()
    if not lock.get("files", {}).get(ENGINE):
        return f"tools/godot_templates.lock.json pins no {ENGINE}", lock
    if lock.get("key") != k:
        return (
            f"tools/godot_templates.lock.json is for key {lock.get('key')}, the build inputs are {k} "
            "(run the godot-templates workflow on main, then `godot_template.py lock --release`)"
        ), lock
    return None, lock


def pinned_engine(lock: dict) -> Path:
    """The pinned engine, verified against the lock: the local build if it
    matches, else downloaded from the pinned release."""
    want = lock["files"][ENGINE]
    local = DEFAULT_OUT / ENGINE
    if local.is_file() and sha256(local) == want:
        print(f"{local}  sha256 {want}  (matches the lock)")
        return local
    if lock.get("source") == "local":
        fail(f"the lock was written from a local build and {local} no longer matches it")
    DEFAULT_OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        cmd = ["gh", "release", "download", lock["release"], "--repo", REPO,
               "--dir", tmp, "--pattern", ENGINE]
        print("+ " + " ".join(cmd), flush=True)
        if subprocess.run(cmd, check=False).returncode != 0:
            # The lock is current, so this build is meant to ship it.
            fail(f"could not download {ENGINE} from {lock['release']}")
        got = Path(tmp) / ENGINE
        digest = sha256(got)
        if digest != want:
            fail(f"{ENGINE} from {lock['release']} has sha256 {digest}, the lock says {want}")
        shutil.move(str(got), local)
    print(f"{local}  sha256 {want}  (downloaded, matches the lock)")
    return local


def write_aar(aar: Path, native: bytes) -> None:
    with tempfile.NamedTemporaryFile(dir=aar.parent, suffix=".aar", delete=False) as temp:
        staged = Path(temp.name)
    try:
        with zipfile.ZipFile(aar) as original, zipfile.ZipFile(staged, "w") as output:
            for info in original.infolist():
                data = native if info.filename == AAR_ENTRY else original.read(info)
                output.writestr(info, data, compress_type=info.compress_type)
    except BaseException:
        staged.unlink(missing_ok=True)
        raise
    staged.replace(aar)


def select_engine(require: bool) -> None:
    aar = ANDROID_BUILD / AAR
    if not aar.is_file():
        fail(f"no {aar}; run `just android-template` first")
    # The official engine, from the source zip, every time: switching back
    # to it must never leave a stripped library in place.
    with zipfile.ZipFile(source_zip()) as src:
        official_aar = src.read(AAR.as_posix())
    aar.write_bytes(official_aar)

    def official(reason: str) -> None:
        if require:
            fail(reason)
        warn(
            f"{reason}. The release APK will carry the OFFICIAL Godot engine "
            "(~71 MB uncompressed), not racer's stripped one (docs/godot-templates.md)."
        )

    if os.environ.get("STRIPPED_ENGINE") == "off":
        official("STRIPPED_ENGINE=off")
        return
    reason, lock = lock_status()
    if reason:
        official(reason)
        return
    engine = pinned_engine(lock)
    native = engine.read_bytes()
    with zipfile.ZipFile(aar) as original:
        check_compiler(native, original.read(AAR_ENTRY))
    write_aar(aar, native)
    print(f"{aar.relative_to(ROOT)}: stripped engine, {len(native)} bytes "
          f"(release exports only; debug exports keep the official engine)")


def check() -> None:
    reason, lock = lock_status()
    if lock.get("source") == "local":
        fail("tools/godot_templates.lock.json was written from a local build (`lock --dir`); "
             "pin a published release with `lock --release` instead")
    if reason:
        warn(f"{reason}; Android release exports fall back to the official Godot engine")
    else:
        print(f"lock pins {lock['release']} for the current key {lock['key']}")
    ios = lock.get("ios") or {}
    current = ios_key()
    if ios.get("key") and ios.get("key") != current:
        warn(
            f"ios lock key is {ios.get('key')}, the iOS build inputs are {current}. "
            "The old ios.sha256 is not used. Publish the new key "
            f"({ios_release_tag(current)}) and pin it with `lock --ios`."
        )
    elif not ios.get("sha256"):
        # Not a GitHub warning: until the macOS job has published, every CI
        # run would wear the annotation. testflight passes --require and
        # refuses the official template on its own.
        print(
            f"ios.zip is not pinned (no sha256) for {ios_release_tag(current)}. "
            "just testflight downloads that release when it exists, or uses a "
            "local `just ios-template` zip, and does not fall back to the official template."
        )
    else:
        print(f"lock pins ios.zip sha256 {ios['sha256']} ({ios.get('release')})")


def lock_ios() -> None:
    """Pin the attested iOS zip for the current ios key. Leaves the Android pin."""
    k = ios_key()
    tag = ios_release_tag(k)
    with tempfile.TemporaryDirectory() as tmp:
        cmd = ["gh", "release", "download", tag, "--repo", REPO, "--dir", tmp, "--pattern", IOS_ZIP]
        print("+ " + " ".join(cmd), flush=True)
        if subprocess.run(cmd, check=False).returncode != 0:
            fail(f"no release {tag}; the godot-templates workflow publishes it from main")
        got = Path(tmp) / IOS_ZIP
        if not _attest_main_build(got):
            fail(f"{IOS_ZIP} in {tag} has no attestation from {SIGNER_WORKFLOW} on {SIGNER_REF}")
        digest = sha256(got)
    lock = read_lock()
    out = {name: lock[name] for name in ("godot", "commit", "key", "release", "files") if name in lock}
    if lock.get("source"):
        out["source"] = lock["source"]
    out["ios"] = {"archive": IOS_ZIP, "key": k, "release": tag, "sha256": digest}
    LOCK.write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {LOCK.relative_to(ROOT)} ios.sha256 {digest} ({tag})")


def lock_from_release() -> None:
    k = key()
    with tempfile.TemporaryDirectory() as tmp:
        cmd = ["gh", "release", "download", release_tag(k), "--repo", REPO,
               "--dir", tmp, "--pattern", ENGINE]
        print("+ " + " ".join(cmd), flush=True)
        if subprocess.run(cmd, check=False).returncode != 0:
            fail(f"no release {release_tag(k)}; run the godot-templates workflow on main first")
        f = Path(tmp) / ENGINE
        # Built by the godot-templates workflow, from main, in this repo.
        cmd = [
            "gh", "attestation", "verify", str(f), "--repo", REPO,
            "--signer-workflow", SIGNER_WORKFLOW, "--source-ref", SIGNER_REF,
        ]
        print("+ " + " ".join(cmd), flush=True)
        if subprocess.run(cmd, check=False).returncode != 0:
            fail(f"{ENGINE} in {release_tag(k)} has no valid attestation from {SIGNER_WORKFLOW} on {SIGNER_REF}")
        write_lock(f, local=False)


def write_lock(engine: Path, local: bool) -> None:
    if not engine.is_file():
        fail(f"no {engine}; run `just godot-template` first")
    k = key()
    lock = {
        "godot": GODOT_TAG,
        "commit": GODOT_COMMIT,
        "key": k,
        "release": release_tag(k),
        "files": {ENGINE: sha256(engine)},
    }
    if local:
        lock["source"] = "local"
    # build-ios does not change the Android key. Keep an iOS note across a
    # later Android re-lock so `check` still says whether ios.zip is pinned.
    previous_ios = read_lock().get("ios")
    if previous_ios:
        lock["ios"] = previous_ios
    LOCK.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {LOCK.relative_to(ROOT)} for {lock['release']}"
          + (" (local build: do not commit)" if local else ""))


# What `key` hashes the source of. Defined after them; read at call time.
# build_ios / build_linux are deliberately not here. Hashing them would move
# the Android key and drop the pinned engine before a new attested build
# exists. They call the functions above; they do not change those functions.
RECIPE = (scons_args, fetch_source, check_profile, patches, patch_source, build, elf_comment,
          check_compiler, write_aar)

# Official export templates for this pin. build-ios swaps one static library
# inside ios.zip; it does not change the Android engine.
TEMPLATES_NAME = "Godot_v4.8-stable_export_templates.tpz"
TEMPLATES_URL = (
    "https://github.com/godotengine/godot/releases/download/"
    f"{GODOT_TAG}/{TEMPLATES_NAME}"
)
# sha512 from godot-builds' 4.8-stable SHA512-SUMS.txt.
TEMPLATES_SHA512 = (
    "1a9f118018565249d83751c9278940b08c1c00bf5c02951a55741a122cefed49"
    "7fe7178832ec3818b3887f7adab03b0e4f07b0526080325292d2a08679f7e307"
)
# Inside the official ios.zip. Godot 4.8's Apple export looks this up by
# the xcframework name (editor/export/editor_export_platform_apple_embedded.cpp).
IOS_LIB_SUFFIX = "libgodot.ios.release.xcframework/ios-arm64/libgodot.a"
# What the iOS preset's custom_template/release names. build-ios also keeps
# a copy that prepare-ios will not overwrite with the official template.
IOS_ZIP = "ios.zip"
IOS_KIND = "ios.zip.kind"
IOS_STRIPPED = "ios-stripped.zip"


def sha512(path: Path) -> str:
    h = hashlib.sha512()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def release_flags(platform: str, arch: str, optimize: str) -> list[str]:
    """The Android release flags, for another platform. `swappy` is Android-only
    (it paces Vulkan, and this profile has no Vulkan)."""
    if optimize not in ("size", "size_extra"):
        fail(f"optimize must be size or size_extra, not {optimize}")
    return [
        f"platform={platform}",
        "target=template_release",
        "production=yes",
        "lto=full",
        f"optimize={optimize}",
        "debug_symbols=no",
        f"arch={arch}",
    ]


def ios_profile(dest: Path) -> Path:
    """The committed profile with `metal` and `rendering_device` removed.

    Godot's SConstruct copies a profile's options onto the environment
    after it has read the command line, so `metal=yes` on the scons line
    cannot override `"metal": false`. platform/ios/detect.py defaults Metal
    on, and the iOS preset ships the Mobile renderer, which is Metal.

    Since 4.8, SConstruct also turns `metal` off whenever `rendering_device`
    is off, and the Mobile renderer needs RenderingDevice. The committed
    profile sets `rendering_device: false` for Android, so iOS drops that
    option too and keeps 4.8's default (on).
    """
    profile = json.loads(PROFILE.read_text(encoding="utf-8"))
    options = profile.setdefault("disabled_build_options", {})
    options.pop("metal", None)
    options.pop("rendering_device", None)
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_text(json.dumps(profile, indent="\t") + "\n", encoding="utf-8")
    return dest


def platform_patches(platform: str) -> list[Path]:
    """Patches only one platform's engine takes: tools/godot_patches/<platform>/
    (docs/godot-templates.md). `patches()` does not look in the folders, so
    neither the Android key nor the Android build sees them, and a change to
    one moves only the key of the platform it is for."""
    return sorted((PATCHES / platform).glob("*.patch"))


def apply_patches(src: Path, todo: list[Path], reverse: bool = False) -> None:
    for patch in reversed(todo) if reverse else todo:
        run(["git", "apply", *(["--reverse"] if reverse else []), "--whitespace=nowarn", str(patch)], cwd=src)


def scons_release(src: Path, jobs: int, flags: list[str], profile: Path, platform: str = "") -> None:
    """A release build from the patched source: the shared patches, then
    the platform's own (`platform_patches`) on top, taken off in reverse."""
    extra = platform_patches(platform) if platform else []
    fetch_source(src)
    check_profile(src)
    patch_source(src)
    try:
        apply_patches(src, extra)
        try:
            run([*SCONS, f"-j{jobs}", *flags, f"build_profile={profile}"], cwd=src)
        finally:
            apply_patches(src, extra, reverse=True)
    finally:
        patch_source(src, reverse=True)


def one_product(src: Path, pred: Callable[[str], bool]) -> Path:
    found = sorted(p for p in (src / "bin").iterdir() if p.is_file() and pred(p.name))
    if len(found) != 1:
        names = ", ".join(sorted(p.name for p in (src / "bin").glob("*"))) or "(empty bin/)"
        fail(f"expected one build product, found {len(found)} ({names})")
    return found[0]


def official_ios_zip(cache: Path) -> Path:
    """ios.zip from the official 4.8 export templates, sha512-checked."""
    dest = cache / "ios.zip"
    if dest.is_file():
        return dest
    cache.mkdir(parents=True, exist_ok=True)
    tpz = cache / TEMPLATES_NAME
    if not tpz.is_file() or sha512(tpz) != TEMPLATES_SHA512:
        print(f"downloading {TEMPLATES_URL}", flush=True)
        urllib.request.urlretrieve(TEMPLATES_URL, tpz)
        got = sha512(tpz)
        if got != TEMPLATES_SHA512:
            tpz.unlink(missing_ok=True)
            fail(f"{TEMPLATES_NAME} sha512 {got} != {TEMPLATES_SHA512}")
    with zipfile.ZipFile(tpz) as archive:
        name = next((n for n in archive.namelist() if n.endswith("/ios.zip") or n == "ios.zip"), None)
        if name is None:
            fail(f"{TEMPLATES_NAME} has no ios.zip")
        dest.write_bytes(archive.read(name))
    return dest


def repack_ios(official: Path, library: Path, dest: Path) -> None:
    data = library.read_bytes()
    replaced = False
    dest.parent.mkdir(parents=True, exist_ok=True)
    tmp = dest.with_suffix(".zip.partial")
    with zipfile.ZipFile(official) as src, zipfile.ZipFile(tmp, "w") as out:
        for info in src.infolist():
            payload = src.read(info.filename)
            if info.filename.endswith(IOS_LIB_SUFFIX):
                payload = data
                replaced = True
            out.writestr(info, payload)
    if not replaced:
        tmp.unlink(missing_ok=True)
        fail(f"{official} has no member ending in {IOS_LIB_SUFFIX}")
    tmp.replace(dest)


def build_ios(src: Path, out: Path, jobs: int, optimize: str, official_zip: Optional[Path]) -> None:
    profile = ios_profile(out / "godot_build_profile.ios.json")
    flags = [*release_flags("ios", "arm64", optimize), "simulator=no"]
    scons_release(src, jobs, flags, profile, platform="ios")
    library = one_product(
        src,
        lambda name: "template_release" in name and name.endswith(".a") and "simulator" not in name and "ios" in name,
    )
    official = official_zip if official_zip is not None else official_ios_zip(src.parent)
    dest = out / IOS_ZIP
    repack_ios(official, library, dest)
    stripped = out / IOS_STRIPPED
    if stripped.resolve() != dest.resolve():
        shutil.copy2(dest, stripped)
    (out / IOS_KIND).write_text("local\n", encoding="utf-8")
    print(f"{dest}  {dest.stat().st_size} bytes  sha256 {sha256(dest)}")
    print(f"static library {library.name}  {library.stat().st_size} bytes")
    print(f"ios key {ios_key()}  release {ios_release_tag(ios_key())}")
    print("prepare-ios uses this local zip. `just testflight` does not fall back "
          "to the official template; it downloads the published release when this "
          "tree has no local build.")


def ios_release_tag(ios_k: str) -> str:
    """Separate from the Android release: build-ios is not part of that key."""
    return f"godot-templates-ios-{GODOT_VERSION}-{ios_k}"


def ios_key() -> str:
    """Hash of what the stripped iOS zip contains. Not part of the Android key.

    The committed profile sets metal=false and rendering_device=false. The
    iOS build removes those keys (the Mobile renderer is Metal on RenderingDevice) and repacks the official ios.zip, so
    the official template hash is part of this key too.
    """
    h = hashlib.sha256()
    h.update(f"{GODOT_TAG}\n{GODOT_COMMIT}\nscons {SCONS_VERSION}\n".encode())
    for fn in (ios_profile, release_flags, scons_release, one_product, repack_ios,
               build_ios, official_ios_zip, fetch_source, check_profile, patch_source,
               platform_patches, apply_patches):
        h.update(inspect.getsource(fn).encode())
    h.update(" ".join([*release_flags("ios", "arm64", "size_extra"), "simulator=no"]).encode())
    for patch in patches():
        h.update(patch.name.encode())
        h.update(patch.read_bytes())
    for patch in platform_patches("ios"):
        h.update(f"ios/{patch.name}".encode())
        h.update(patch.read_bytes())
    profile = json.loads(PROFILE.read_text(encoding="utf-8"))
    profile.setdefault("disabled_build_options", {}).pop("metal", None)
    h.update(json.dumps(profile, sort_keys=True, separators=(",", ":")).encode())
    h.update(TEMPLATES_SHA512.encode())
    return h.hexdigest()[:16]


def ios_pin(lock: dict) -> tuple[Optional[str], str]:
    """(sha256 if this ios key is pinned, else None; release tag to fetch).

    A sha256 whose ``ios.key`` names a different build is ignored. A sha256
    with no key (the older lock shape) still counts.
    """
    ios = lock.get("ios") or {}
    current = ios_key()
    tag = ios_release_tag(current)
    sha = ios.get("sha256")
    if sha is None or sha == "":
        sha = None
    elif not isinstance(sha, str) or re.fullmatch(r"[0-9a-f]{64}", sha) is None:
        fail(
            "tools/godot_templates.lock.json ios.sha256 must be a sha256 hex "
            f"string or null, not {sha!r}"
        )
    pinned_key = ios.get("key")
    if sha and pinned_key and pinned_key != current:
        sha = None
    if sha and ios.get("release") and (not pinned_key or pinned_key == current):
        tag = str(ios["release"])
    return sha, tag


def build_linux(src: Path, out: Path, jobs: int, optimize: str) -> None:
    scons_release(src, jobs, release_flags("linuxbsd", "x86_64", optimize), PROFILE)
    binary = one_product(
        src,
        lambda name: "template_release" in name and "linux" in name and not name.endswith((".o", ".a", ".debug")),
    )
    out.mkdir(parents=True, exist_ok=True)
    dest = out / binary.name
    shutil.copy2(binary, dest)
    dest.chmod(0o755)
    print(f"{dest}  {dest.stat().st_size} bytes  sha256 {sha256(dest)}")


def show(path: Path) -> str:
    try:
        return str(path.relative_to(ROOT))
    except ValueError:
        return str(path)


def ios_pinned_sha(lock: dict) -> Optional[str]:
    """The lock's ios.sha256, or None when iOS is unpinned. A bad value fails."""
    sha = (lock.get("ios") or {}).get("sha256")
    if sha is None or sha == "":
        return None
    if not isinstance(sha, str) or re.fullmatch(r"[0-9a-f]{64}", sha) is None:
        fail(
            "tools/godot_templates.lock.json ios.sha256 must be a sha256 hex "
            f"string or null, not {sha!r}"
        )
    return sha


def read_ios_kind(out: Path) -> Optional[str]:
    path = out / IOS_KIND
    if not path.is_file():
        return None
    text = path.read_text(encoding="utf-8").strip()
    return text.split()[0] if text else None


def write_ios_kind(out: Path, kind: str) -> None:
    (out / IOS_KIND).write_text(kind + "\n", encoding="utf-8")


def assert_zip(path: Path) -> None:
    with path.open("rb") as handle:
        sig = handle.read(2)
    if sig != b"PK":
        fail(f"{show(path)} is not a zip file")


def installed_ios_template() -> Optional[Path]:
    path = official_templates() / IOS_ZIP
    return path if path.is_file() else None


def stock_ios_zip(dry_run: bool) -> tuple[Optional[Path], bool]:
    """The official ios.zip, and whether a real run still has to download it.

    The second value is true only for a dry run whose editor templates are
    not installed. A real run downloads the sha512-pinned export templates
    instead of reporting that.
    """
    installed = installed_ios_template()
    if installed is not None:
        return installed, False
    if dry_run:
        return None, True
    cached = official_ios_zip(Path.home() / ".cache" / "racer" / f"godot-{GODOT_TAG}")
    return cached, False


def _attest_main_build(path: Path) -> bool:
    """True when gh can show this file was built by godot-templates.yml on main."""
    if shutil.which("gh") is None:
        print("gh is not installed; not trusting an unpinned ios.zip", file=sys.stderr)
        return False
    cmd = [
        "gh", "attestation", "verify", str(path), "--repo", REPO,
        "--signer-workflow", SIGNER_WORKFLOW, "--source-ref", SIGNER_REF,
    ]
    print("+ " + " ".join(cmd), flush=True)
    return subprocess.run(cmd, check=False).returncode == 0


def fetch_pinned_ios(lock: dict, dest: Path) -> bool:
    """Download the stripped ios.zip for the current iOS key.

    A pinned sha256 must match. An unpinned download is kept only when its
    attestation names this workflow on main, so a release that exists is
    usable before `lock --ios` writes the hash down.
    """
    want, release = ios_pin(lock)
    if lock.get("source") == "local":
        print("the lock was written from a local Android build; not downloading ios.zip", file=sys.stderr)
        return False
    if shutil.which("gh") is None:
        print("gh is not installed; not downloading ios.zip", file=sys.stderr)
        return False
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        cmd = [
            "gh", "release", "download", release, "--repo", REPO,
            "--dir", tmp, "--pattern", IOS_ZIP,
        ]
        print("+ " + " ".join(cmd), flush=True)
        if subprocess.run(cmd, check=False).returncode != 0:
            return False
        got = Path(tmp) / IOS_ZIP
        if not got.is_file():
            return False
        digest = sha256(got)
        if want and digest != want:
            print(f"downloaded ios.zip sha256 {digest}, the lock says {want}", file=sys.stderr)
            return False
        if not want and not _attest_main_build(got):
            print(f"{release} ios.zip has no main-branch attestation; not using it", file=sys.stderr)
            return False
        if dest.exists():
            dest.unlink()
        shutil.move(str(got), dest)
    print(f"{show(dest)}  sha256 {digest}  ({'pinned' if want else 'attested, not pinned'})")
    return True


def _matches_pin(path: Path, want: str) -> bool:
    return path.is_file() and sha256(path) == want


def prepare_ios(
    out: Path,
    *,
    require: bool = False,
    dry_run: bool = False,
    lock: Optional[dict] = None,
    fetch: Optional[Callable[[dict, Path], bool]] = None,
    stock: Optional[Callable[[bool], tuple[Optional[Path], bool]]] = None,
) -> str:
    """Make out/ios.zip a template the iOS release export can open.

    Returns ``pinned``, ``local``, or ``official``. A pinned sha256 wins
    when a local file or the lock's release matches. Otherwise a zip from
    ``just ios-template`` is kept. With neither, the official Godot ios.zip
    is copied in and a warning is printed. ``require`` makes that fallback
    an error. ``dry_run`` prints the choice and writes nothing.
    ``STRIPPED_ENGINE=off`` forces the official template.
    """
    if lock is None:
        lock = read_lock()
    if fetch is None:
        fetch = fetch_pinned_ios
    if stock is None:
        stock = stock_ios_zip
    want, ios_tag = ios_pin(lock)
    off = os.environ.get("STRIPPED_ENGINE") == "off"
    dest = out / IOS_ZIP
    stripped = out / IOS_STRIPPED
    kind = read_ios_kind(out)

    def unpinned_local(path: Path) -> bool:
        if off or want or not path.is_file():
            return False
        if path == stripped:
            return True
        return path == dest and kind in (None, "local")

    chosen: Optional[Path] = None
    chosen_kind = ""
    if not off and want:
        for candidate in (stripped, dest):
            if _matches_pin(candidate, want):
                chosen = candidate
                chosen_kind = "pinned"
                break
    if chosen is None and unpinned_local(stripped):
        chosen = stripped
        chosen_kind = "local"
    elif chosen is None and unpinned_local(dest):
        chosen = dest
        chosen_kind = "local"
    if chosen is None and not off and not dry_run and fetch(lock, stripped) and stripped.is_file():
        digest = sha256(stripped)
        if want is None or digest == want:
            chosen = stripped
            chosen_kind = "pinned" if want else "published"

    if chosen is not None:
        labels = {
            "pinned": "pinned stripped",
            "published": "published stripped (attested, not pinned)",
            "local": "local stripped (not pinned)",
        }
        label = labels.get(chosen_kind, chosen_kind)
        print(
            f"{show(dest)}: {label} iOS template, sha256 {sha256(chosen)}"
            + (" (dry run)" if dry_run else "")
        )
        if not dry_run:
            out.mkdir(parents=True, exist_ok=True)
            if chosen.resolve() != dest.resolve():
                shutil.copyfile(chosen, dest)
            write_ios_kind(out, chosen_kind)
        return chosen_kind

    # A dry run has not asked the release yet. --require (just testflight,
    # just ios release) will not use the official template.
    if not off and dry_run:
        if want:
            print(
                f"dry run: no local ios.zip matches pinned sha256 {want}. "
                f"Export downloads {ios_tag} (pattern {IOS_ZIP})."
            )
        else:
            print(
                f"dry run: no local stripped ios.zip. "
                f"Export downloads {ios_tag} (pattern {IOS_ZIP})."
            )
        if require:
            print("dry run: --require does not fall back to the official template.")
            return "published"
        print(
            "dry run: without --require, a failed download uses the official "
            f"Godot {GODOT_VERSION} iOS template."
        )
        stock_path, will_download = stock(True)
        if stock_path is None and not will_download:
            fail(
                "the official iOS template is not installed at "
                f"{official_templates() / IOS_ZIP} and could not be downloaded"
            )
        if stock_path is None:
            print(
                f"dry run: official template is not installed at "
                f"{official_templates() / IOS_ZIP}; the fallback would download {TEMPLATES_NAME}"
            )
        else:
            print(f"dry run: official fallback is {show(stock_path)}")
        return "official"

    if off:
        reason = "STRIPPED_ENGINE=off"
    elif want:
        reason = (
            f"pinned ios.zip sha256 {want} is not local and {ios_tag} "
            "has no matching file"
        )
    else:
        reason = (
            f"no stripped ios.zip for {ios_tag} (not published or not attested, "
            "and no local `just ios-template` build)"
        )
    if require:
        fail(f"{reason}. Refusing to fall back to the official iOS template")

    stock_path, will_download = stock(dry_run)
    if stock_path is None and will_download:
        where = official_templates() / IOS_ZIP
        warn(
            f"{reason}. The iOS release export will download the official Godot "
            f"{GODOT_VERSION} template ({TEMPLATES_NAME}; sha512 pinned) because "
            f"{where} is not installed."
        )
        print(f"dry run: would install the official ios.zip to {show(dest)}")
        return "official"
    if stock_path is None:
        fail(
            f"{reason}. The official iOS template is not installed at "
            f"{official_templates() / IOS_ZIP} and could not be downloaded."
        )
    warn(
        f"{reason}. The iOS release export will use the official Godot "
        f"{GODOT_VERSION} template ({show(stock_path)}), not racer's stripped "
        "engine. Build the stripped one with `just ios-template` on a Mac."
    )
    print(f"{show(dest)}: official iOS template" + (" (dry run)" if dry_run else ""))
    if dry_run:
        return "official"
    out.mkdir(parents=True, exist_ok=True)
    # An official copy is the fallback itself. Anything else at the preset
    # path is a build-ios product (kind `local`, or an older zip with no
    # kind file) and should survive being replaced.
    if dest.is_file() and kind != "official" and not stripped.is_file():
        shutil.copyfile(dest, stripped)
        print(f"kept the local stripped zip at {show(stripped)}")
    assert_zip(stock_path)
    if not dest.is_file() or sha256(dest) != sha256(stock_path):
        shutil.copyfile(stock_path, dest)
    write_ios_kind(out, "official")
    return "official"


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("key")
    sub.add_parser("ios-key")
    sub.add_parser("check")
    b = sub.add_parser("build")
    b.add_argument("--arch", default=ARCH)
    b.add_argument("--src", type=Path, default=Path.home() / ".cache" / "racer" / f"godot-{GODOT_TAG}")
    b.add_argument("--out", type=Path, default=DEFAULT_OUT)
    b.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 4)
    for name in ("build-ios", "build-linux"):
        extra = sub.add_parser(name)
        extra.add_argument("--src", type=Path, default=Path.home() / ".cache" / "racer" / f"godot-{GODOT_TAG}")
        extra.add_argument("--out", type=Path, default=DEFAULT_OUT)
        extra.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 4)
        extra.add_argument("--optimize", choices=("size", "size_extra"), default="size_extra")
        if name == "build-ios":
            extra.add_argument("--official-zip", type=Path)
    for name in ("prepare-android", "engine"):
        p = sub.add_parser(name)
        p.add_argument("--require", action="store_true")
    ios_prep = sub.add_parser("prepare-ios")
    ios_prep.add_argument("--out", type=Path, default=DEFAULT_OUT)
    ios_prep.add_argument("--require", action="store_true")
    ios_prep.add_argument("--dry-run", action="store_true")
    lk = sub.add_parser("lock")
    lk_src = lk.add_mutually_exclusive_group()
    lk_src.add_argument("--dir", type=Path, nargs="?", const=DEFAULT_OUT, default=DEFAULT_OUT)
    lk_src.add_argument("--release", action="store_true")
    lk_src.add_argument("--ios", action="store_true")
    args = ap.parse_args()

    if args.cmd == "key":
        print(key())
    elif args.cmd == "ios-key":
        print(ios_key())
    elif args.cmd == "check":
        check()
    elif args.cmd == "build":
        build(args.arch, args.src.resolve(), args.out.resolve(), args.jobs)
    elif args.cmd == "build-ios":
        official = args.official_zip.resolve() if args.official_zip else None
        build_ios(args.src.resolve(), args.out.resolve(), args.jobs, args.optimize, official)
    elif args.cmd == "build-linux":
        build_linux(args.src.resolve(), args.out.resolve(), args.jobs, args.optimize)
    elif args.cmd == "prepare-android":
        prepare_android(args.require)
    elif args.cmd == "prepare-ios":
        prepare_ios(args.out.resolve(), require=args.require, dry_run=args.dry_run)
    elif args.cmd == "engine":
        select_engine(args.require)
    elif args.cmd == "lock":
        if args.ios:
            lock_ios()
        elif args.release:
            lock_from_release()
        else:
            write_lock(args.dir.resolve() / ENGINE, local=True)


if __name__ == "__main__":
    main()
