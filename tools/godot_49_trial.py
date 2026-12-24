#!/usr/bin/env python3
"""Opt-in Godot 4.9-dev1 compatibility trial.

The stable pin stays Godot 4.8: editor, CI, export templates and the
stripped Android/iOS engines (tools/godot_template.py,
tools/godot_templates.lock.json). This script never writes that lock,
never rebuilds stripped templates, and never passes a different version
to those commands.

    godot_49_trial.py self-test
        Pin and workflow checks. No downloads.

    godot_49_trial.py report
        What the locked gdext crate can say about a 4.9 API.

    godot_49_trial.py fetch [--godot-version 4.9-dev1]
        Download the official Linux editor and export templates from
        godotengine/godot-builds. SHA-512 is checked against that
        release's SHA512-SUMS.txt.

    godot_49_trial.py provenance [--godot-version 4.9-dev1]
        Editor --version, engine commit, and the template build key
        (version.txt, which the editor version must start with).

    godot_49_trial.py patches [--godot-version 4.9-dev1]
        Whether tools/godot_patches/*.patch apply to the trial commit.
        Does not change the patches or the 4.8 lock.

    godot_49_trial.py run [--godot-version 4.9-dev1]
        report, fetch, provenance, cargo test, build the GDExtension as
        committed (api-4-7), headless import, the audio shutdown check,
        the ignored Linux Godot tests, a Linux release export on the
        official templates, and a short headless run of that export.
        Patch apply status is recorded; a patch that needs a rebase
        does not fail this Linux lane.

Downloads land in ~/.cache/racer/godot-trial. Exports land in
build/godot-49-trial, which is gitignored with the rest of build/.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import zipfile
from pathlib import Path
from typing import NoReturn, Optional

ROOT = Path(__file__).resolve().parent.parent
CACHE = Path.home() / ".cache" / "racer" / "godot-trial"
OUT = ROOT / "build" / "godot-49-trial"
GODOT_GIT = "https://github.com/godotengine/godot.git"
BUILDS = "https://github.com/godotengine/godot-builds/releases/download"
PATCHES = ROOT / "tools" / "godot_patches"

# Stable pin this trial is required to leave alone. self-test reads the
# same strings out of the files CI and the editor actually use.
STABLE_VERSION = "4.8"
STABLE_SETUP_VERSION = "4.8.0"
STABLE_TAG = "4.8-stable"
STABLE_COMMIT = "6b1d9928daae3867beddb1110a99468b4b09cf34"

# Official 4.9 dev 1, 23 December 2026. godot-builds names the commit in
# the release notes. The default --godot-version.
DEFAULT_VERSION = "4.9-dev1"
TRIAL_COMMIT = "1d0a6fe97e8e19781f4915dafa6f745f795ce73e"
TRIAL_COMMIT_SHORT = TRIAL_COMMIT[:9]

# SHA-512 lines copied from SHA512-SUMS.txt on the 4.9-dev1 godot-builds
# release. fetch still downloads that file and refuses a mismatch.
PINNED_SHA512 = {
    "Godot_v4.9-dev1_linux.x86_64.zip": (
        "55d05b2edc6300a82a64ed1aecc7d5b4c06c0f67690ae6ae6e2ada2591409fb5cc"
        "05588737261fa988bca1e6ea5ffbb1cf5da75b5e7918556fb8a016a98f122d"
    ),
    "Godot_v4.9-dev1_export_templates.tpz": (
        "2f8461ad74a3cf717be10d8a2cffa934f9fc0e654887f590928ea96f50f054fdf7"
        "53b40611c8e309364f6d224048b6ed146c38663a7301b6b53fddd12d9cbb76"
    ),
}

VERSION_RE = re.compile(r"^[0-9]+\.[0-9]+([.][0-9]+)?(-[A-Za-z0-9.]+)?$")

# 4.8 warned when the desktop GameMode daemon is absent. racer does not
# use that daemon. Record the line if 4.9 still prints it.
_GAME_MODE_WARNING = "WARNING: GameMode: Failed to enable"


def fail(msg: str) -> NoReturn:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def run(cmd: list[str], cwd: Optional[Path] = None, env: Optional[dict[str, str]] = None) -> None:
    print("+ " + " ".join(cmd), flush=True)
    subprocess.run(cmd, cwd=cwd, env=env, check=True)


def sha512_file(path: Path) -> str:
    h = hashlib.sha512()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_sha512_sums(text: str) -> dict[str, str]:
    sums: dict[str, str] = {}
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) != 2:
            fail(f"SHA512-SUMS.txt line is not 'hash  name': {raw}")
        digest, name = parts
        if len(digest) != 128 or any(c not in "0123456789abcdef" for c in digest):
            fail(f"SHA512-SUMS.txt has a bad digest for {name}")
        sums[name] = digest
    if not sums:
        fail("SHA512-SUMS.txt is empty")
    return sums


def download(url: str, dest: Path, digest: str) -> None:
    if dest.is_file() and sha512_file(dest) == digest:
        print(f"{dest.name}  sha512 ok")
        return
    dest.parent.mkdir(parents=True, exist_ok=True)
    partial = dest.with_suffix(dest.suffix + ".partial")
    if partial.exists():
        partial.unlink()
    run(["curl", "-fL", "--retry", "3", "--retry-delay", "2", "-o", str(partial), url])
    got = sha512_file(partial)
    if got != digest:
        partial.unlink(missing_ok=True)
        fail(f"{dest.name} sha512 {got}, release sums say {digest}")
    partial.replace(dest)
    print(f"{dest.name}  {dest.stat().st_size} bytes  sha512 ok")


def editor_name(version: str) -> str:
    return f"Godot_v{version}_linux.x86_64.zip"


def templates_name(version: str) -> str:
    return f"Godot_v{version}_export_templates.tpz"


def require_version(version: str) -> str:
    if not VERSION_RE.fullmatch(version):
        fail(f"godot version {version!r} is not a godot-builds tag such as 4.9-dev1")
    return version


def fetch_sums(version: str) -> dict[str, str]:
    folder = CACHE / version
    folder.mkdir(parents=True, exist_ok=True)
    dest = folder / "SHA512-SUMS.txt"
    url = f"{BUILDS}/{version}/SHA512-SUMS.txt"
    run(["curl", "-fL", "--retry", "3", "--retry-delay", "2", "-o", str(dest), url])
    sums = parse_sha512_sums(dest.read_text(encoding="utf-8"))
    if version == DEFAULT_VERSION:
        for name, pinned in PINNED_SHA512.items():
            got = sums.get(name)
            if got != pinned:
                fail(
                    f"{version} SHA512-SUMS.txt has {name} = {got}, "
                    f"the trial pin is {pinned}"
                )
    return sums


def fetch_release(version: str) -> tuple[Path, Path, dict[str, str]]:
    version = require_version(version)
    sums = fetch_sums(version)
    folder = CACHE / version
    editor = editor_name(version)
    templates = templates_name(version)
    for name in (editor, templates):
        if name not in sums:
            fail(f"{version} SHA512-SUMS.txt has no {name}")
        download(f"{BUILDS}/{version}/{name}", folder / name, sums[name])
    return folder / editor, folder / templates, sums


def read_zip_text(archive: Path, name: str) -> str:
    with zipfile.ZipFile(archive) as zf:
        try:
            return zf.read(name).decode("utf-8")
        except KeyError:
            fail(f"{archive.name} has no {name}")


def extract_editor(archive: Path, dest: Path) -> Path:
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    with zipfile.ZipFile(archive) as zf:
        names = [n for n in zf.namelist() if not n.endswith("/")]
        bins = [n for n in names if Path(n).name.startswith("Godot_v")]
        if len(bins) != 1:
            fail(f"{archive.name} editor entries: {bins}")
        name = bins[0]
        target = (dest / Path(name).name).resolve()
        root = dest.resolve()
        if target != root and root not in target.parents:
            fail(f"unsafe path in archive: {name}")
        with zf.open(name) as src, target.open("wb") as out:
            shutil.copyfileobj(src, out)
        binary = target
    binary.chmod(binary.stat().st_mode | stat.S_IEXEC)
    return binary


def editor_version(binary: Path) -> str:
    out = subprocess.run(
        [str(binary), "--version"], check=True, capture_output=True, text=True
    )
    line = next((ln.strip() for ln in out.stdout.splitlines() if ln.strip()), "")
    if not line:
        fail(f"{binary} --version printed nothing: {out.stderr}")
    return line


def isolated_env(home: Path, binary: Path) -> dict[str, str]:
    """Keep the trial off the machine's real Godot config and templates."""
    env = os.environ.copy()
    env["XDG_DATA_HOME"] = str(home / "share")
    env["XDG_CONFIG_HOME"] = str(home / "config")
    env["XDG_CACHE_HOME"] = str(home / "cache")
    env["GODOT_BIN"] = str(binary)
    env["PATH"] = str(binary.parent) + os.pathsep + env.get("PATH", "")
    return env


def install_linux_templates(tpz: Path, home: Path, version: str) -> Path:
    dest = home / "share" / "godot" / "export_templates" / version
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    wanted = []
    with zipfile.ZipFile(tpz) as zf:
        for name in zf.namelist():
            base = Path(name).name
            if name == "templates/version.txt" or base in {
                "linux_release.x86_64",
                "linux_debug.x86_64",
            }:
                wanted.append(name)
        if "templates/version.txt" not in wanted or not any(
            n.endswith("linux_release.x86_64") for n in wanted
        ):
            fail(f"{tpz.name} is missing version.txt or linux_release.x86_64")
        root = dest.resolve()
        for name in wanted:
            target = (dest / Path(name).name).resolve()
            if root not in target.parents and target != root:
                fail(f"unsafe template path {name}")
            with zf.open(name) as src, target.open("wb") as out:
                shutil.copyfileobj(src, out)
            if "linux_" in target.name:
                target.chmod(target.stat().st_mode | stat.S_IEXEC)
    text = (dest / "version.txt").read_text(encoding="utf-8").strip()
    if text != version:
        fail(f"installed version.txt is {text}, editor is {version}")
    return dest


def prepare(version: str) -> dict[str, object]:
    editor_zip, tpz, sums = fetch_release(version)
    # version.txt is the template build key and the export-templates directory
    # name (GODOT_VERSION_FULL_CONFIG, e.g. 4.8.stable or 4.9.dev1).
    # `godot --version` is longer: it appends the build and the commit
    # (4.9.dev1.official.1d0a6fe97).
    version_txt = read_zip_text(tpz, "templates/version.txt").strip()
    home = CACHE / version / "home"
    binary = extract_editor(editor_zip, CACHE / version / "editor")
    reported = editor_version(binary)
    if not (reported == version_txt or reported.startswith(version_txt + ".")):
        fail(f"{version}: editor --version {reported} does not match template build key {version_txt}")
    if version == DEFAULT_VERSION and TRIAL_COMMIT_SHORT not in reported:
        fail(f"{version}: editor version {reported} does not name commit {TRIAL_COMMIT_SHORT}")
    install_linux_templates(tpz, home, version_txt)
    print(f"{version}: editor {reported}; template build key {version_txt}")
    return {
        "label": version,
        "binary": binary,
        "home": home,
        "version": reported,
        "build_key": version_txt,
        "commit": TRIAL_COMMIT if version == DEFAULT_VERSION else reported.rsplit(".", 1)[-1],
        "tpz": tpz,
        "editor_zip": editor_zip,
        "sums": sums,
    }


def godot_feature_report() -> list[str]:
    meta = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--locked"],
            cwd=ROOT,
            text=True,
        )
    )
    godot_pkg = next(p for p in meta["packages"] if p["name"] == "godot")
    api_pkg = next(p for p in meta["packages"] if p["name"] == "gdextension-api")
    declared = sorted(godot_pkg["features"])
    enabled: list[str] = []
    for node in meta["resolve"]["nodes"]:
        ident = node["id"]
        if ident.startswith("godot ") or "#godot@" in ident:
            enabled = sorted(node.get("features", []))
            break
    api_levels = [name for name in declared if name.startswith("api-")]
    lines = [
        f"godot crate {godot_pkg['version']} (Cargo.lock), gdextension-api {api_pkg['version']}",
        "declared api features: " + ", ".join(api_levels),
        "features enabled for this dependency: " + ", ".join(enabled),
    ]
    newer = [name for name in ("api-4-8", "api-4-9") if name in declared]
    if newer:
        lines.append(
            f"{', '.join(newer)} is declared by this crate. The project still enables api-4-7; "
            "switching would be a pin change, which this trial does not do."
        )
    else:
        lines.append(
            "No api-4-8 or api-4-9 feature. Pregenerated bindings in this gdext release stop at api-4-7."
        )
        lines.append(
            "gdext loads when the runtime version is >= the API it was compiled for, "
            "and refuses a runtime older than that. An api-4-7 extension is the build "
            "that can run on 4.8 and on a newer 4.9."
        )
    if "api-4-7" not in enabled:
        fail("racer-godot is not building godot with api-4-7 enabled")
    if "api-custom" in enabled or "api-4-8" in enabled or "api-4-9" in enabled:
        fail("racer-godot resolved a newer API feature; the stable features changed")
    return lines


def assert_stable_pin() -> None:
    checks = [
        (ROOT / "tools" / "godot_template.py", f'GODOT_VERSION = "{STABLE_VERSION}"'),
        (ROOT / "tools" / "godot_template.py", f'GODOT_COMMIT = "{STABLE_COMMIT}"'),
        (ROOT / "project.godot", 'PackedStringArray("4.8", "GL Compatibility")'),
        (ROOT / "racer.gdextension", "compatibility_minimum = 4.7"),
        (
            ROOT / "crates" / "racer-godot" / "Cargo.toml",
            'features = ["api-4-7", "lazy-function-tables"]',
        ),
        (ROOT / ".github" / "workflows" / "ci.yml", f'GODOT_VERSION: "{STABLE_VERSION}"'),
        (ROOT / ".github" / "workflows" / "ci.yml", f'GODOT_SETUP_VERSION: "{STABLE_SETUP_VERSION}"'),
        (ROOT / ".github" / "workflows" / "testflight.yml", f'GODOT_VERSION: "{STABLE_VERSION}"'),
    ]
    for path, needle in checks:
        if needle not in path.read_text(encoding="utf-8"):
            fail(f"stable pin missing {needle} in {path.relative_to(ROOT)}")
    lock = json.loads((ROOT / "tools" / "godot_templates.lock.json").read_text(encoding="utf-8"))
    if lock.get("godot") != STABLE_TAG or lock.get("commit") != STABLE_COMMIT:
        fail("tools/godot_templates.lock.json is not the 4.8-stable pin")
    # The trial runs only when someone dispatches godot-4.9-trial.yml. It must
    # not land in ci.yml, where it would bill every pull request.
    ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
    if "godot_49_trial.py run" in ci or "godot-49-trial:" in ci:
        fail("ci.yml must not run the 4.9 trial; it lives in godot-4.9-trial.yml")
    trial = (ROOT / ".github" / "workflows" / "godot-4.9-trial.yml").read_text(encoding="utf-8")
    on = re.search(r"^on:\n(.*?)^\S", trial, re.S | re.M)
    if not on:
        fail("godot-4.9-trial.yml has no on: block")
    triggers = set(re.findall(r"^  ([a-z_]+):", on.group(1), re.M))
    if triggers != {"workflow_dispatch"}:
        fail(f"godot-4.9-trial.yml must be workflow_dispatch only, found {sorted(triggers)}")
    if re.search(r"^\s+GODOT_VERSION:", trial, re.M):
        fail("godot-4.9-trial.yml must not set GODOT_VERSION")
    if "macos" in trial or "macos-latest" in trial:
        fail("godot-4.9-trial.yml must stay Linux-only")
    if "ubuntu-latest" not in trial:
        fail("godot-4.9-trial.yml must run on ubuntu-latest")
    if "godot_version" not in trial:
        fail("godot-4.9-trial.yml must accept a godot_version input")
    if 'default: "4.9-dev1"' not in trial and "default: '4.9-dev1'" not in trial:
        fail("godot-4.9-trial.yml godot_version must default to 4.9-dev1")
    if "godot_template.py build" in trial:
        fail("godot-4.9-trial.yml must not rebuild stripped templates")


def snapshot_status() -> set[str]:
    out = subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT, text=True)
    return {line for line in out.splitlines() if line}


def restore_godot_rewrites(before: set[str]) -> None:
    """Put back tracked files Godot rewrote while opening the project."""
    after = snapshot_status()
    for line in sorted(after - before):
        path = line[3:]
        if line.startswith("??") and (path.endswith(".import") or path.endswith(".uid")):
            target = ROOT / path
            if target.is_file():
                target.unlink()
                print(f"removed {path} (Godot import sidecar)")
            continue
        if line.startswith("??"):
            continue
        if line.startswith(" M") or line.startswith("M "):
            print(f"restoring {path} (Godot rewrote it)")
            subprocess.run(["git", "checkout", "--", path], cwd=ROOT, check=True)


def project_bytes() -> dict[Path, bytes]:
    paths = [ROOT / "project.godot", ROOT / "export_presets.cfg", ROOT / "racer.gdextension"]
    return {p: p.read_bytes() for p in paths}


def restore_bytes(saved: dict[Path, bytes]) -> None:
    for path, data in saved.items():
        if path.read_bytes() != data:
            path.write_bytes(data)
            print(f"restored {path.relative_to(ROOT)}")


def cargo_build_extension() -> None:
    # The editor loads linux.debug; a release export packages linux.release.
    run(["cargo", "build", "-p", "racer-godot"], cwd=ROOT)
    run(["cargo", "build", "--release", "-p", "racer-godot"], cwd=ROOT)


def cargo_workspace_tests() -> None:
    run(["cargo", "test", "--workspace"], cwd=ROOT)


def elf_desc(header: bytes) -> str:
    if header[:4] != b"\x7fELF":
        return "not-elf"
    bits = {1: "32", 2: "64"}.get(header[4], "?")
    machine = int.from_bytes(header[18:20], "little")
    names = {183: "aarch64", 62: "x86_64", 3: "x86", 40: "arm"}
    return f"ELF{bits} {names.get(machine, hex(machine))}"


def describe_so(path: Path) -> str:
    header = path.read_bytes()[:64]
    return f"{path.relative_to(ROOT)}  {path.stat().st_size} bytes  {elf_desc(header)}"


def audio_shutdown(binary: Path, env: dict[str, str]) -> None:
    """Same check as tools/check_audio_shutdown.py, plus the GameMode note."""
    result = subprocess.run(
        [sys.executable, "tools/check_audio_shutdown.py", "--godot", str(binary)],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        errors="replace",
        timeout=600,
    )
    output = result.stdout + result.stderr
    if result.returncode == 0:
        print(output, end="" if output.endswith("\n") else "\n")
        return
    other = [
        line for line in output.splitlines()
        if ("WARNING:" in line or "ERROR:" in line or "Leaked instance:" in line
            or "resources still in use" in line)
        and _GAME_MODE_WARNING not in line
    ]
    if _GAME_MODE_WARNING in output and not other and "Audio shutdown failed" in output:
        print(f"noted, not a failure: {_GAME_MODE_WARNING}")
        # Re-run the seasons the way the 4.8 trial did, ignoring only GameMode.
        for season in ("none", "halloween"):
            smoked = subprocess.run(
                [
                    str(binary), "--headless", "--verbose", "--path", str(ROOT),
                    "--quit-after", "120", "--", "--racer-season", season,
                ],
                cwd=ROOT,
                env=env,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=180,
            )
            text = smoked.stdout + smoked.stderr
            leftover = [
                line for line in text.splitlines()
                if ("WARNING:" in line or "ERROR:" in line or "Leaked instance:" in line
                    or "resources still in use" in line)
                and _GAME_MODE_WARNING not in line
            ]
            if smoked.returncode or "racer: sim epoch" not in text or leftover:
                print(text[-8000:])
                fail(f"audio shutdown failed: {season} (exit {smoked.returncode})")
            print(f"Audio shutdown clean: {season}")
        return
    print(output)
    fail(f"audio shutdown failed (exit {result.returncode})")


def godot_import_and_smoke(prepared: dict[str, object]) -> None:
    binary = prepared["binary"]
    assert isinstance(binary, Path)
    home = prepared["home"]
    assert isinstance(home, Path)
    env = isolated_env(home, binary)
    godot_dir = ROOT / ".godot"
    if godot_dir.exists():
        shutil.rmtree(godot_dir)
    (ROOT / "build").mkdir(exist_ok=True)
    (ROOT / "build" / ".gdignore").touch()
    run(["bash", "tools/godot_headless.sh", "--frame-delay", "800", "--import"], cwd=ROOT, env=env)
    audio_shutdown(binary, env)
    # Linux Godot tests that stay ignored without an editor (checkpoint_startup).
    godot_link = binary.parent / "godot"
    if godot_link.exists() or godot_link.is_symlink():
        godot_link.unlink()
    godot_link.symlink_to(binary.name)
    test_env = env.copy()
    test_env["PATH"] = str(binary.parent) + os.pathsep + test_env.get("PATH", "")
    run(
        [
            "cargo", "test", "-p", "racer-godot", "--test", "checkpoint_startup",
            "--", "--ignored",
        ],
        cwd=ROOT,
        env=test_env,
    )


def godot_export_linux(prepared: dict[str, object]) -> Path:
    binary = prepared["binary"]
    assert isinstance(binary, Path)
    home = prepared["home"]
    assert isinstance(home, Path)
    label = str(prepared["label"])
    dest = OUT / "export" / label / "racer.x86_64"
    dest.parent.mkdir(parents=True, exist_ok=True)
    env = isolated_env(home, binary)
    run(
        ["bash", "tools/godot_headless.sh", "--export-release", "Linux", str(dest)],
        cwd=ROOT,
        env=env,
    )
    if not dest.is_file():
        fail(f"{label} export did not write {dest}")
    dest.chmod(dest.stat().st_mode | stat.S_IEXEC)
    return dest


def run_exported(dest: Path, home: Path) -> None:
    env = os.environ.copy()
    env["XDG_DATA_HOME"] = str(home / "share")
    env["XDG_CONFIG_HOME"] = str(home / "config")
    env["XDG_CACHE_HOME"] = str(home / "cache")
    result = subprocess.run(
        [str(dest), "--headless", "--quit-after", "30"],
        cwd=dest.parent,
        env=env,
        capture_output=True,
        text=True,
        errors="replace",
        timeout=120,
    )
    output = result.stdout + result.stderr
    leftover = [
        line for line in output.splitlines()
        if ("WARNING:" in line or "ERROR:" in line)
        and _GAME_MODE_WARNING not in line
    ]
    if result.returncode or "racer: sim epoch" not in output or leftover:
        print(output[-8000:])
        fail(f"exported Linux binary failed (exit {result.returncode})")
    if _GAME_MODE_WARNING in output:
        print(f"noted, not a failure: {_GAME_MODE_WARNING} (exported binary)")
    print("exported Linux binary started and printed the sim epoch")


def export_listing(dest: Path) -> list[str]:
    lines = []
    root = dest.parent
    files = [p for p in root.rglob("*") if p.is_file()]
    total = 0
    for path in sorted(files):
        size = path.stat().st_size
        total += size
        extra = ""
        if path.suffix == ".so" or path.name.startswith("lib"):
            extra = "  " + elf_desc(path.read_bytes()[:64])
        lines.append(f"  {path.relative_to(root)}  {size} bytes{extra}")
    lines.append(f"  total  {total} bytes")
    return lines


def patch_files() -> list[Path]:
    found = sorted(PATCHES.glob("*.patch"))
    for folder in sorted(p for p in PATCHES.iterdir() if p.is_dir()):
        found.extend(sorted(folder.glob("*.patch")))
    return found


def fetch_trial_source(src: Path, commit: str) -> None:
    src.parent.mkdir(parents=True, exist_ok=True)
    if not (src / ".git").exists():
        run(["git", "init", str(src)])
        run(["git", "-C", str(src), "remote", "add", "origin", GODOT_GIT])
    run(["git", "-C", str(src), "fetch", "--depth", "1", "origin", commit])
    run(["git", "-C", str(src), "checkout", "--detach", "FETCH_HEAD"])
    head = subprocess.check_output(
        ["git", "-C", str(src), "rev-parse", "HEAD"], text=True
    ).strip()
    if head != commit:
        fail(f"{src} is at {head}, not {commit}")
    dirty = subprocess.check_output(
        ["git", "-C", str(src), "status", "--porcelain", "--untracked-files=no"],
        text=True,
    ).strip()
    if dirty:
        run(["git", "-C", str(src), "checkout", "--", "."])


def cmd_patches(version: str) -> list[str]:
    version = require_version(version)
    commit = TRIAL_COMMIT if version == DEFAULT_VERSION else ""
    if not commit:
        fail(f"patch check needs a pinned commit; {version} is not {DEFAULT_VERSION}")
    src = Path.home() / ".cache" / "racer" / f"godot-{version}"
    fetch_trial_source(src, commit)
    lines = [f"## patches against Godot {version} ({commit})"]
    for patch in patch_files():
        rel = patch.relative_to(ROOT)
        proc = subprocess.run(
            ["git", "apply", "--check", "--verbose", str(patch)],
            cwd=src,
            capture_output=True,
            text=True,
        )
        detail = (proc.stderr or proc.stdout).strip()
        if proc.returncode == 0:
            status = "applies"
            if "succeeded at" in detail and "offset" in detail:
                status = "applies with offsets"
            lines.append(f"{rel}: {status}")
        else:
            lines.append(f"{rel}: does not apply")
        if detail:
            for line in detail.splitlines():
                lines.append(f"  {line}")
        # Leave the tree clean for the next patch.
        subprocess.run(["git", "-C", str(src), "checkout", "--", "."], check=True)
    return lines


def write_report(lines: list[str]) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    text = "\n".join(lines) + "\n"
    (OUT / "report.txt").write_text(text, encoding="utf-8")
    print(text)


def cmd_report() -> list[str]:
    assert_stable_pin()
    lines = ["Stable pin left at Godot 4.8 / api-4-7.", *godot_feature_report()]
    return lines


def cmd_fetch(version: str) -> None:
    fetch_release(version)


def cmd_provenance(version: str) -> list[str]:
    prepared = prepare(version)
    sums = prepared["sums"]
    assert isinstance(sums, dict)
    lines = [
        f"## {version}",
        f"editor version: {prepared['version']}",
        f"engine commit: {prepared['commit']}",
        f"template build key: {prepared['build_key']} (version.txt)",
        f"editor sha512: {sums[editor_name(version)]}",
        f"templates sha512: {sums[templates_name(version)]}",
    ]
    return lines


def cmd_run(version: str, skip_patches: bool) -> None:
    version = require_version(version)
    before = snapshot_status()
    saved = project_bytes()
    lines = cmd_report()
    try:
        prepared = prepare(version)
        lines.append(f"## provenance {version}")
        lines.append(f"editor version: {prepared['version']}")
        lines.append(f"engine commit: {prepared['commit']}")
        lines.append(f"template build key: {prepared['build_key']} (version.txt)")
        cargo_workspace_tests()
        lines.append("## cargo test --workspace")
        cargo_build_extension()
        lines.append("## gdextension built with the committed features (api-4-7)")
        lines.append(describe_so(ROOT / "target" / "debug" / "libracer_godot.so"))
        lines.append(describe_so(ROOT / "target" / "release" / "libracer_godot.so"))
        print(f"=== {version}: import, audio shutdown, Godot tests, Linux export ===", flush=True)
        godot_import_and_smoke(prepared)
        dest = godot_export_linux(prepared)
        home = prepared["home"]
        assert isinstance(home, Path)
        run_exported(dest, home)
        lines.append(f"## Linux release export ({version}, official templates, api-4-7 extension)")
        lines.extend(export_listing(dest))
        if not skip_patches:
            lines.extend(cmd_patches(version))
    except BaseException as exc:
        if isinstance(exc, KeyboardInterrupt):
            raise
        lines.append(f"## trial failed\n{type(exc).__name__}: {exc}")
        raise
    finally:
        restore_bytes(saved)
        restore_godot_rewrites(before)
        write_report(lines)


def cmd_self_test() -> None:
    assert_stable_pin()
    for name, digest in PINNED_SHA512.items():
        if len(digest) != 128 or any(c not in "0123456789abcdef" for c in digest):
            fail(f"bad sha512 for {name}")
    if len(TRIAL_COMMIT) != 40:
        fail("4.9-dev1 commit is not 40 hex chars")
    if TRIAL_COMMIT_SHORT != "1d0a6fe97":
        fail("short commit no longer matches the 4.9-dev1 release notes")
    parsed = parse_sha512_sums(
        "\n".join(f"{digest}  {name}" for name, digest in PINNED_SHA512.items()) + "\n"
    )
    if parsed != PINNED_SHA512:
        fail("SHA512-SUMS parser does not round-trip the pinned 4.9-dev1 hashes")
    if not patch_files():
        fail("tools/godot_patches has no patches to check")
    print(
        "self-test ok: stable pin is 4.8, trial workflow is dispatch-only and Linux-only, "
        "4.9-dev1 hashes match the pinned SHA512-SUMS lines"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    sub.add_parser("self-test")
    sub.add_parser("report")
    for name in ("fetch", "provenance", "patches", "run"):
        item = sub.add_parser(name)
        item.add_argument("--godot-version", default=DEFAULT_VERSION)
        if name == "run":
            item.add_argument("--skip-patches", action="store_true")
    args = parser.parse_args()

    if args.cmd == "self-test":
        cmd_self_test()
    elif args.cmd == "report":
        print("\n".join(cmd_report()))
    elif args.cmd == "fetch":
        cmd_fetch(args.godot_version)
    elif args.cmd == "provenance":
        print("\n".join(cmd_provenance(args.godot_version)))
    elif args.cmd == "patches":
        print("\n".join(cmd_patches(args.godot_version)))
    elif args.cmd == "run":
        cmd_run(args.godot_version, args.skip_patches)


if __name__ == "__main__":
    main()
