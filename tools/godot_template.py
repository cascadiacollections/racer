#!/usr/bin/env python3
"""racer's own Godot Android engine: Godot built from source without the
parts of the engine this game never uses (docs/godot-templates.md). Ported
from Salt Line's tools/godot_template.py. Standard library only, Python 3.9+.

    godot_template.py key [--track current|next]
        Print the key: a hash of everything that decides what the build
        produces. Two halves: the engine inputs (Godot tag and commit, the
        SCons version, the build profile, the patches, the SCons flags) and
        the recipe (the source of this file's build functions). The
        release holding a build is named godot-templates-<version>-<key>.
        CI workflow files are deliberately not part of it: bumping an action
        pin must not orphan the pinned engine (docs/godot-templates.md).
        --track next is the engine NEXT stages ("Changing the engine").

    godot_template.py ios-key [--track current|next]
        The iOS zip's key (its own release, godot-templates-ios-*).

    godot_template.py plan {android,ios} [--all] [--github-output FILE]
        What the godot-templates workflow builds and publishes, one entry
        per track, as JSON (and as step outputs for the workflow).

    godot_template.py build [--track T] [--arch A] [--src DIR] [--out DIR] [-j N]
        Fetch the pinned Godot source (a shallow clone of the tag, checked
        against the pinned commit and refused if its tracked files are
        changed), apply tools/godot_patches/*.patch for the length of the
        build, and build the Android release engine into --out (default
        build/godot-templates). Runs the pinned SCons through uv; needs
        ANDROID_HOME (Godot installs the NDK it wants with sdkmanager).

    godot_template.py build-ios [--track T] [--optimize size_extra|size] [--src DIR] [--out DIR] [-j N]
        Same profile and patches, for the iOS arm64 release static library,
        packed into build/godot-templates/ios.zip by replacing
        libgodot.a inside the track's official ios.zip. Also copies that zip
        to ios-stripped.zip and marks it local. Needs Xcode (macOS).
        The committed profile sets metal=false; this command drops that one
        key, because Godot 4.7.2 applies a profile after the command line
        and the pinned iOS archive keeps Metal (detect.py defaults it on).
        The project selects Compatibility; glslang stays stripped, so Mobile's
        boot blit has no shader. Not part of the Android key.

    godot_template.py prepare-ios [--require] [--dry-run]
        Put a zip Godot can export at build/godot-templates/ios.zip, which
        is the iOS preset's custom_template/release. Order: the lock's
        ios.sha256 when a local file or the pinned release matches, else a
        local `just ios-template` zip, else the official 4.7.2 ios.zip with
        a warning. --require makes the official fallback an error. --dry-run
        prints the choice and writes nothing. STRIPPED_ENGINE=off forces the
        official template, same as Android.

    godot_template.py build-linux [--optimize size_extra|size] [--src DIR] [--out DIR] [-j N]
        The Android profile and flags, for a Linux x86_64 release template.
        Desktop uses gl_compatibility, so metal=false stays. Not part of
        the Android key.

    godot_template.py check
        Report whether tools/godot_templates.lock.json pins an engine for the
        current key. A key that moved only by recipe is a warning (exports
        keep the pinned engine); other drift and an unpinned lock are
        warnings too (exports fall back to the official engine); a lock
        written from a local build (`lock --dir`) is an error, since nobody
        else can fetch it.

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

    godot_template.py lock [--dir DIR | --release | --ios]
        Rewrite the lock for the current key from the build in DIR (default
        build/godot-templates; marked "source": "local", for trying a build
        on a phone, never for a pull request), or with --release from the
        file the godot-templates workflow published for this key, after
        `gh attestation verify` proves that workflow built it on main.
        --ios pins the iOS zip published for the current iOS key the same way.

    godot_template.py plan {android,ios} [--all] [--github-output FILE]
    godot_template.py needs-repin [--github-output FILE]
        What the godot-templates workflow builds per track (current, NEXT),
        and whether a published current key is not yet pinned.
"""

from __future__ import annotations

import argparse
import ast
import dataclasses
import hashlib
import inspect
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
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

GODOT_VERSION = "4.7.2"
GODOT_TAG = f"{GODOT_VERSION}-stable"
# The commit the tag points at. A moved tag fails the build instead of
# quietly building something else.
GODOT_COMMIT = "ed1daf0bf001b61586d9930840f2f1394092c079"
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


@dataclasses.dataclass(frozen=True)
class Track:
    """One engine the godot-templates workflow builds: a Godot source pin
    plus the build profile and patches applied to it.

    `current` is the engine exports use (the constants above, read at call
    time). `NEXT`, when set, is the staged one: the workflow builds, attests
    and publishes it on main, exports keep using `current`, and a later pull
    request promotes it (docs/godot-templates.md, "Changing the engine").
    The keys hash what a track builds, never its name or file paths, so the
    promoted engine keeps the keys it was published under.
    """

    name: str
    version: str
    commit: str
    profile: Path
    patches: Path
    # sha512 of Godot_v<version>-stable_export_templates.tpz (build-ios
    # repacks its ios.zip).
    templates_sha512: str

    @property
    def tag(self) -> str:
        return f"{self.version}-stable"


def current_track() -> Track:
    return Track("current", GODOT_VERSION, GODOT_COMMIT, PROFILE, PATCHES, TEMPLATES_SHA512)


# The staged engine, or None. Set it in the pull request that starts a bump
# (or a profile or patch change) and clear it in the one that promotes it:
#
#   NEXT = Track(
#       name="next",
#       version="4.8",
#       commit="<the commit refs/tags/4.8-stable points at>",
#       profile=ROOT / "tools" / "godot_build_profile.next.json",
#       patches=ROOT / "tools" / "godot_patches.next",  # or PATCHES if unchanged
#       templates_sha512="<sha512 of Godot_v4.8-stable_export_templates.tpz>",
#   )
NEXT: Optional[Track] = None


def tracks() -> list[Track]:
    """Every engine the workflow keeps published: current, then NEXT."""
    out = [current_track()]
    if NEXT is not None:
        if NEXT.name != "next":
            fail(f"NEXT is named {NEXT.name!r}; the staged track must be named 'next'")
        if not NEXT.patches.is_dir() or not NEXT.profile.is_file():
            fail(f"NEXT names {show(NEXT.profile)} and {show(NEXT.patches)}; both must exist")
        if key(NEXT) == key(out[0]):
            fail("NEXT builds exactly what the current track builds; clear it or change what it builds")
        out.append(NEXT)
    return out


def track_named(name: str) -> Track:
    for t in tracks():
        if t.name == name:
            return t
    fail(f"no {name!r} track (NEXT is {'set' if NEXT else 'None'} in tools/godot_template.py)")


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


def engine_inputs(track: Optional[Track] = None) -> str:
    """Hash of what the Android engine is built from: the Godot tag and
    commit, the SCons version, the SCons flags, the patches and the build
    profile. Not the code that runs the build (`recipe_digest`).

    The lock records it as `inputs`. A lock whose key is out of date only
    because the recipe changed still names an engine built from these exact
    inputs, and `lock_state` keeps exporting it until the re-pin lands.
    """
    track = track or current_track()
    h = hashlib.sha256()
    h.update(f"{track.tag}\n{track.commit}\nscons {SCONS_VERSION}\n".encode())
    h.update(" ".join(scons_args(ARCH)).encode())
    for patch in patches(track):
        h.update(patch.name.encode())
        h.update(patch.read_bytes())
    # Canonical JSON, so reformatting the profile does not force a rebuild.
    profile = json.loads(track.profile.read_text(encoding="utf-8"))
    h.update(json.dumps(profile, sort_keys=True, separators=(",", ":")).encode())
    return h.hexdigest()[:16]


def code(fn: Callable) -> str:
    """What a key hashes of a function: its syntax tree, without docstrings
    or comments, so a version named in prose (which a promotion updates)
    does not move a published key."""
    tree = ast.parse(textwrap.dedent(inspect.getsource(fn)))
    for node in ast.walk(tree):
        body = getattr(node, "body", None)
        if (isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and body
                and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Constant)
                and isinstance(body[0].value.value, str)):
            node.body = body[1:] or [ast.Pass()]
    return ast.dump(tree)


def recipe_digest() -> str:
    """Hash of the code that builds: this file's build functions (`RECIPE`).
    A change to one moves every track's key."""
    h = hashlib.sha256()
    for fn in RECIPE:
        h.update(code(fn).encode())
    return h.hexdigest()[:16]


def key(track: Optional[Track] = None) -> str:
    track = track or current_track()
    h = hashlib.sha256(f"inputs {engine_inputs(track)}\nrecipe {recipe_digest()}\n".encode())
    return h.hexdigest()[:16]


def release_tag(k: str, track: Optional[Track] = None) -> str:
    return f"godot-templates-{(track or current_track()).version}-{k}"


def run(cmd: list[str], cwd: Optional[Path] = None) -> None:
    print("+ " + " ".join(cmd), flush=True)
    subprocess.run(cmd, cwd=cwd, check=True)


def fetch_source(src: Path, track: Optional[Track] = None) -> None:
    track = track or current_track()
    if not (src / ".git").exists():
        src.parent.mkdir(parents=True, exist_ok=True)
        run(["git", "clone", "--depth", "1", "--branch", track.tag, GODOT_GIT, str(src)])
    head = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=src, check=True, capture_output=True, text=True
    ).stdout.strip()
    if head != track.commit:
        fail(f"{src} is at {head}, not {track.tag} ({track.commit})")
    dirty = subprocess.run(
        ["git", "status", "--porcelain", "--untracked-files=no"],
        cwd=src, check=True, capture_output=True, text=True,
    ).stdout.strip()
    if dirty:
        fail(f"{src} has local changes to tracked files (a build that was killed leaves "
             f"its patches on: `git -C {src} checkout -- .` takes them off):\n{dirty}")


def check_profile(src: Path, track: Optional[Track] = None) -> None:
    """Godot applies a build profile's options without checking their names,
    so an option renamed or removed in a new Godot would be silently ignored.
    Fail instead when this source tree does not know one."""
    track = track or current_track()
    profile = json.loads(track.profile.read_text(encoding="utf-8"))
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
        fail(f"{track.profile.name} sets options Godot {track.tag} does not have: {', '.join(unknown)}")


def patches(track: Optional[Track] = None) -> list[Path]:
    return sorted((track or current_track()).patches.glob("*.patch"))


def patch_source(src: Path, reverse: bool = False, track: Optional[Track] = None) -> None:
    """Apply every patch to the source tree, or take them off again. A patch
    that does not apply cleanly (a Godot upgrade moved the code) fails the
    build instead of building something half patched."""
    todo = patches(track)
    for patch in reversed(todo) if reverse else todo:
        run(["git", "apply", *(["--reverse"] if reverse else []), "--whitespace=nowarn", str(patch)], cwd=src)


def build(arch: str, src: Path, out: Path, jobs: int, track: Optional[Track] = None) -> None:
    track = track or current_track()
    fetch_source(src, track)
    check_profile(src, track)
    patch_source(src, track=track)
    try:
        run([*SCONS, f"-j{jobs}", *scons_args(arch), f"build_profile={track.profile}"], cwd=src)
    finally:
        # The tree goes back to the tag, so the next build's check of it holds.
        patch_source(src, reverse=True, track=track)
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


def lock_state(lock: dict) -> tuple[Optional[str], str]:
    """Whether exports may use the lock's engine, and why.

    ``exact``: the lock is for the current key. ``recipe``: the key moved
    only because the build code did (`recipe_digest`), and the lock still
    names an engine attested from main and built from the current inputs;
    exports keep using it, with a warning, until the re-pin lands.
    ``None``: the lock is for another engine (Godot version, profile,
    patches or flags), or is missing.
    """
    k = key()
    if lock.get("key") == k:
        return "exact", f"the lock is for the current key {k}"
    if lock.get("key") and lock.get("inputs") == engine_inputs():
        return "recipe", (
            f"the build code changed since {lock.get('release')} was pinned (key {lock.get('key')}, "
            f"current {k}); it was built from the current engine inputs, so it is still used. The "
            "godot-templates workflow publishes the new key on main and pushes a godot-templates/pin-* "
            "branch, or run `godot_template.py lock --release`"
        )
    return None, (
        f"tools/godot_templates.lock.json is for key {lock.get('key')}, the build inputs are {k} "
        "(run the godot-templates workflow on main, then `godot_template.py lock --release`; to change "
        "the engine without falling back, stage it as NEXT: docs/godot-templates.md, 'Changing the engine')"
    )


def lock_status() -> tuple[Optional[str], dict]:
    """(why the lock cannot be used, or None; the lock). A recipe-only
    drift is usable and prints a warning."""
    lock = read_lock()
    if not lock.get("files", {}).get(ENGINE):
        return f"tools/godot_templates.lock.json pins no {ENGINE}", lock
    state, why = lock_state(lock)
    if state is None:
        return why, lock
    if lock.get("release") != release_tag(lock["key"]):
        return (f"tools/godot_templates.lock.json names release {lock.get('release')}, "
                f"not {release_tag(lock['key'])} for its key; write it with `lock --release`"), lock
    if state == "recipe":
        warn(why)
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
        print(f"lock pins {lock['release']} ({lock_state(lock)[0]}: {lock['key']})")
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
    out = {name: lock[name] for name in ("godot", "commit", "key", "inputs", "release", "files") if name in lock}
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
    previous = (read_lock().get("ios") or {}).get("key")
    if previous and previous != ios_key():
        print(f"the iOS key is now {ios_key()} (the lock pins {previous}); "
              "`lock --ios` pins it once the workflow has published it")


def write_lock(engine: Path, local: bool) -> None:
    if not engine.is_file():
        fail(f"no {engine}; run `just godot-template` first")
    k = key()
    lock = {
        "godot": GODOT_TAG,
        "commit": GODOT_COMMIT,
        "key": k,
        "inputs": engine_inputs(),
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

def templates_name(track: Track) -> str:
    return f"Godot_v{track.tag}_export_templates.tpz"


def templates_url(track: Track) -> str:
    return f"https://github.com/godotengine/godot/releases/download/{track.tag}/{templates_name(track)}"


# Official export templates for this pin. build-ios swaps one static library
# inside ios.zip; it does not change the Android engine.
TEMPLATES_NAME = f"Godot_v{GODOT_TAG}_export_templates.tpz"
TEMPLATES_URL = (
    "https://github.com/godotengine/godot/releases/download/"
    f"{GODOT_TAG}/{TEMPLATES_NAME}"
)
TEMPLATES_SHA512 = (
    "ca4d71c4d7b81dfc15d1a98baa07534aa95b03fdda78a0075b06672e1648d2e5"
    "f40980c9adc28d23e1b92e732ee7bf3461997aa804af74ec2fcd7a93ccb84079"
)
# Inside the official ios.zip. Godot 4.7.2's Apple export looks this up by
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


def ios_profile(dest: Path, track: Optional[Track] = None) -> Path:
    """The committed profile with `metal` removed.

    Godot 4.7.2's SConstruct copies a profile's options onto the environment
    after it has read the command line, so `metal=yes` on the scons line
    cannot override `"metal": false`. platform/ios/detect.py defaults Metal
    on, and the iOS preset ships the Mobile renderer, which is Metal.
    """
    profile = json.loads((track or current_track()).profile.read_text(encoding="utf-8"))
    profile.setdefault("disabled_build_options", {}).pop("metal", None)
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_text(json.dumps(profile, indent="\t") + "\n", encoding="utf-8")
    return dest


def platform_patches(platform: str, track: Optional[Track] = None) -> list[Path]:
    """Patches only one platform's engine takes: tools/godot_patches/<platform>/
    (docs/godot-templates.md). `patches()` does not look in the folders, so
    neither the Android key nor the Android build sees them, and a change to
    one moves only the key of the platform it is for."""
    return sorted(((track or current_track()).patches / platform).glob("*.patch"))


def apply_patches(src: Path, todo: list[Path], reverse: bool = False) -> None:
    for patch in reversed(todo) if reverse else todo:
        run(["git", "apply", *(["--reverse"] if reverse else []), "--whitespace=nowarn", str(patch)], cwd=src)


def scons_release(src: Path, jobs: int, flags: list[str], profile: Path, platform: str = "",
                  track: Optional[Track] = None) -> None:
    """A release build from the patched source: the shared patches, then
    the platform's own (`platform_patches`) on top, taken off in reverse."""
    track = track or current_track()
    extra = platform_patches(platform, track) if platform else []
    fetch_source(src, track)
    check_profile(src, track)
    patch_source(src, track=track)
    try:
        apply_patches(src, extra)
        try:
            run([*SCONS, f"-j{jobs}", *flags, f"build_profile={profile}"], cwd=src)
        finally:
            apply_patches(src, extra, reverse=True)
    finally:
        patch_source(src, reverse=True, track=track)


def one_product(src: Path, pred: Callable[[str], bool]) -> Path:
    found = sorted(p for p in (src / "bin").iterdir() if p.is_file() and pred(p.name))
    if len(found) != 1:
        names = ", ".join(sorted(p.name for p in (src / "bin").glob("*"))) or "(empty bin/)"
        fail(f"expected one build product, found {len(found)} ({names})")
    return found[0]


def official_ios_zip(cache: Path, track: Optional[Track] = None) -> Path:
    """ios.zip from the track's official export templates, sha512-checked."""
    track = track or current_track()
    # Per version: build-ios caches in the parent of every track's source.
    dest = cache / f"ios-{track.tag}.zip"
    if dest.is_file():
        return dest
    cache.mkdir(parents=True, exist_ok=True)
    name, url = templates_name(track), templates_url(track)
    tpz = cache / name
    if not tpz.is_file() or sha512(tpz) != track.templates_sha512:
        print(f"downloading {url}", flush=True)
        urllib.request.urlretrieve(url, tpz)
        got = sha512(tpz)
        if got != track.templates_sha512:
            tpz.unlink(missing_ok=True)
            fail(f"{name} sha512 {got} != {track.templates_sha512}")
    with zipfile.ZipFile(tpz) as archive:
        name = next((n for n in archive.namelist() if n.endswith("/ios.zip") or n == "ios.zip"), None)
        if name is None:
            fail(f"{templates_name(track)} has no ios.zip")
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


def build_ios(src: Path, out: Path, jobs: int, optimize: str, official_zip: Optional[Path],
              track: Optional[Track] = None) -> None:
    track = track or current_track()
    profile = ios_profile(out / "godot_build_profile.ios.json", track)
    flags = [*release_flags("ios", "arm64", optimize), "simulator=no"]
    scons_release(src, jobs, flags, profile, platform="ios", track=track)
    library = one_product(
        src,
        lambda name: "template_release" in name and name.endswith(".a") and "simulator" not in name and "ios" in name,
    )
    official = official_zip if official_zip is not None else official_ios_zip(src.parent, track)
    dest = out / IOS_ZIP
    repack_ios(official, library, dest)
    stripped = out / IOS_STRIPPED
    if stripped.resolve() != dest.resolve():
        shutil.copy2(dest, stripped)
    (out / IOS_KIND).write_text("local\n", encoding="utf-8")
    print(f"{dest}  {dest.stat().st_size} bytes  sha256 {sha256(dest)}")
    print(f"static library {library.name}  {library.stat().st_size} bytes")
    print(f"ios key {ios_key(track)}  release {ios_release_tag(ios_key(track), track)}")
    print("prepare-ios uses this local zip. `just testflight` does not fall back "
          "to the official template; it downloads the published release when this "
          "tree has no local build.")


def ios_release_tag(ios_k: str, track: Optional[Track] = None) -> str:
    """Separate from the Android release: build-ios is not part of that key."""
    return f"godot-templates-ios-{(track or current_track()).version}-{ios_k}"


def ios_key(track: Optional[Track] = None) -> str:
    """Hash of what the stripped iOS zip contains. Not part of the Android key.

    The committed profile sets metal=false. The iOS build removes that one
    key (the Mobile renderer is Metal) and repacks the official ios.zip, so
    the official template hash is part of this key too.
    """
    track = track or current_track()
    h = hashlib.sha256()
    h.update(f"{track.tag}\n{track.commit}\nscons {SCONS_VERSION}\n".encode())
    for fn in (ios_profile, release_flags, scons_release, one_product, repack_ios,
               build_ios, official_ios_zip, fetch_source, check_profile, patch_source,
               platform_patches, apply_patches):
        h.update(code(fn).encode())
    h.update(" ".join([*release_flags("ios", "arm64", "size_extra"), "simulator=no"]).encode())
    for patch in patches(track):
        h.update(patch.name.encode())
        h.update(patch.read_bytes())
    for patch in platform_patches("ios", track):
        h.update(f"ios/{patch.name}".encode())
        h.update(patch.read_bytes())
    profile = json.loads(track.profile.read_text(encoding="utf-8"))
    profile.setdefault("disabled_build_options", {}).pop("metal", None)
    h.update(json.dumps(profile, sort_keys=True, separators=(",", ":")).encode())
    h.update(track.templates_sha512.encode())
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


def release_assets(tag: str) -> Optional[list[str]]:
    """Asset names of a release, or None when there is no such release."""
    cmd = ["gh", "release", "view", tag, "--repo", REPO, "--json", "assets"]
    got = subprocess.run(cmd, check=False, capture_output=True, text=True)
    if got.returncode != 0:
        if "release not found" in got.stderr.lower():
            return None
        # Anything else (rate limit, network) must not look unpublished and
        # start a build whose publish would then collide.
        fail(f"`{' '.join(cmd)}` failed: {got.stderr.strip()}")
    return [a["name"] for a in json.loads(got.stdout).get("assets", [])]


def plan(kind: str, build_all: bool = False,
         assets: Optional[Callable[[str], Optional[list[str]]]] = None) -> list[dict]:
    """What the godot-templates workflow should build, one entry per track.

    android: every track whose release does not exist yet (a published key
    is never rebuilt). ios: the current track while the lock does not pin
    its ios key, and a staged next track until its iOS release has ios.zip;
    ``build_all`` builds the rest too, without publishing. Each entry says
    whether to ``publish``.
    """
    assets = assets or release_assets
    ios_note = read_lock().get("ios") or {}
    entries = []
    for t in tracks():
        k, ik = key(t), ios_key(t)
        entry = {
            "track": t.name, "version": t.version, "tag": t.tag, "commit": t.commit,
            "key": k, "release": release_tag(k, t), "ios_key": ik, "ios_release": ios_release_tag(ik, t),
        }
        if kind == "android":
            if assets(entry["release"]) is None:
                entries.append({**entry, "publish": True})
            else:
                print(f"{t.name}: {entry['release']} is already published", file=sys.stderr)
            continue
        published = IOS_ZIP in (assets(entry["ios_release"]) or [])
        if t.name == "current":
            # A macOS rebuild of a pinned or published key is not
            # byte-identical: skip it (`needs_repin` pins a published one).
            pinned = ios_note.get("key") == ik and ios_pinned_sha({"ios": ios_note})
            needed = not pinned and not published
        else:
            needed = not published
        if needed or build_all:
            entries.append({**entry, "publish": needed})
        else:
            print(f"{t.name}: ios key {ik} needs no build", file=sys.stderr)
    return entries


def needs_repin(kind: str = "android",
                assets: Optional[Callable[[str], Optional[list[str]]]] = None) -> bool:
    """True when the lock is not for the current key (android) or iOS key
    (ios) but that build is already published, so `lock --release` or
    `lock --ios` would pin it."""
    assets = assets or release_assets
    lock = read_lock()
    if kind == "ios":
        ik = ios_key()
        if (lock.get("ios") or {}).get("key") == ik and ios_pinned_sha(lock):
            return False
        return IOS_ZIP in (assets(ios_release_tag(ik)) or [])
    if lock_state(lock)[0] == "exact":
        return False
    return assets(release_tag(key())) is not None


def write_plan(entries: list[dict], github_output: Optional[Path], repin: bool = False) -> None:
    """Print the plan; with --github-output also write the workflow outputs:
    ``matrix`` and ``any`` (what to build), ``publish`` and ``publish_any``
    (what to publish), ``current`` (whether the current track is among
    them, which the re-pin job waits for) and ``repin`` (re-pin without a
    publish: `needs_repin`)."""
    publish = [e for e in entries if e["publish"]]
    print(json.dumps(entries, indent=2))
    if github_output is None:
        return
    with github_output.open("a", encoding="utf-8") as out:
        out.write(f"repin={'true' if repin else 'false'}\n")
        out.write(f"matrix={json.dumps({'include': entries})}\n")
        out.write(f"any={'true' if entries else 'false'}\n")
        out.write(f"publish={json.dumps({'include': publish})}\n")
        out.write(f"publish_any={'true' if publish else 'false'}\n")
        out.write(f"current={'true' if any(e['track'] == 'current' for e in publish) else 'false'}\n")


def build_linux(src: Path, out: Path, jobs: int, optimize: str, track: Optional[Track] = None) -> None:
    track = track or current_track()
    scons_release(src, jobs, release_flags("linuxbsd", "x86_64", optimize), track.profile, track=track)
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
    for name in ("key", "ios-key"):
        k = sub.add_parser(name)
        k.add_argument("--track", choices=("current", "next"), default="current")
    pl = sub.add_parser("plan")
    pl.add_argument("kind", choices=("android", "ios"))
    pl.add_argument("--all", action="store_true")
    pl.add_argument("--github-output", type=Path)
    nr = sub.add_parser("needs-repin")
    nr.add_argument("--github-output", type=Path)
    sub.add_parser("check")
    b = sub.add_parser("build")
    b.add_argument("--arch", default=ARCH)
    b.add_argument("--track", choices=("current", "next"), default="current")
    b.add_argument("--src", type=Path, help="default ~/.cache/racer/godot-<tag>")
    b.add_argument("--out", type=Path, default=DEFAULT_OUT)
    b.add_argument("-j", "--jobs", type=int, default=os.cpu_count() or 4)
    for name in ("build-ios", "build-linux"):
        extra = sub.add_parser(name)
        extra.add_argument("--track", choices=("current", "next"), default="current")
        extra.add_argument("--src", type=Path, help="default ~/.cache/racer/godot-<tag>")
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

    def source(track: Track) -> Path:
        return (args.src or Path.home() / ".cache" / "racer" / f"godot-{track.tag}").resolve()

    if args.cmd == "key":
        print(key(track_named(args.track)))
    elif args.cmd == "ios-key":
        print(ios_key(track_named(args.track)))
    elif args.cmd == "plan":
        write_plan(plan(args.kind, args.all), args.github_output, repin=needs_repin(args.kind))
    elif args.cmd == "needs-repin":
        need = {kind: needs_repin(kind) for kind in ("android", "ios")}
        print(", ".join(f"{kind}: {'re-pin' if v else 'nothing to re-pin'}" for kind, v in need.items()))
        if args.github_output:
            with args.github_output.open("a", encoding="utf-8") as out:
                for kind, v in need.items():
                    out.write(f"{kind}={'true' if v else 'false'}\n")
    elif args.cmd == "check":
        check()
    elif args.cmd == "build":
        track = track_named(args.track)
        build(args.arch, source(track), args.out.resolve(), args.jobs, track)
    elif args.cmd == "build-ios":
        track = track_named(args.track)
        official = args.official_zip.resolve() if args.official_zip else None
        build_ios(source(track), args.out.resolve(), args.jobs, args.optimize, official, track)
    elif args.cmd == "build-linux":
        track = track_named(args.track)
        build_linux(source(track), args.out.resolve(), args.jobs, args.optimize, track)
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
