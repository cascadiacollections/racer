#!/usr/bin/env python3
"""Build and run racer's profiling APK on an attached Android device.

The profiling build (`--features profiling`) logs frame timings and can
check that the screen shows what the game drew
(crates/racer-godot/src/profiling.rs). It is its own package,
com.cascadiacollections.racer.profile, so it never installs over the
player's game or its saves.

    android_profile.py build
        Export build/racer-profile.apk: a release export of the Android
        preset with the package id and name changed for the length of the
        export (export_presets.cfg is put back afterwards, whatever
        happens). Uses `just android-apk release profiling`, so it needs
        what that needs (`just android-template` once).

    android_profile.py run [--gpu-check] [--seconds N] [--seed N] [APK]
        Install APK if one is given, write the build's flags to its args
        file on the device, launch it, and print what it logs. Plain: the
        `racer-prof` timing lines of N seconds of racing. With --gpu-check:
        each scene's verdict, and a non-zero exit if one failed.

It never unlocks a device: keep it unlocked and awake (Developer options,
Stay awake) for the length of the run.
"""
from __future__ import annotations

import argparse
import contextlib
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PRESETS = ROOT / "export_presets.cfg"
STORE_ID = "com.cascadiacollections.racer"
PACKAGE = "com.cascadiacollections.racer.profile"
NAME = "Racer Profile"
APK = ROOT / "build" / "racer-profile.apk"
ARGS_FILE = f"/sdcard/Android/data/{PACKAGE}/files/racer-profile-args.txt"
# The game logs under Godot's tag.
TAG = "godot"


def configure_profile(text: str) -> str:
    """`export_presets.cfg` with the preset named Android made the
    profiling package. The shareware and F-Droid presets are left alone."""
    headers = [(m.start(), m.group(1)) for m in re.finditer(r"^\[(preset\.\d+)\]\s*$", text, re.M)]
    found = []
    for i, (start, section) in enumerate(headers):
        end = headers[i + 1][0] if i + 1 < len(headers) else len(text)
        if re.search(r'^name="Android"\s*$', text[start:end], re.M):
            found.append((section, end))
    if len(found) != 1:
        raise ValueError(f"expected exactly one preset named Android, found {len(found)}")
    section, end = found[0]
    options = text.index(f"[{section}.options]")
    if options > end:
        raise ValueError(f"[{section}.options] does not follow [{section}]")
    tail = re.search(r"^\[preset\.\d+\]\s*$", text[options:], re.M)
    stop = options + tail.start() if tail else len(text)
    block = text[options:stop]
    for key, old, new in (("package/unique_name", STORE_ID, PACKAGE), ("package/name", "Racer", NAME)):
        line = f'{key}="{old}"'
        if block.count(line) != 1:
            raise ValueError(f"the Android preset does not have exactly one {line}")
        block = block.replace(line, f'{key}="{new}"')
    return text[:options] + block + text[stop:]


@contextlib.contextmanager
def profile_preset():
    original = PRESETS.read_bytes()
    try:
        PRESETS.write_text(configure_profile(original.decode("utf-8")), encoding="utf-8")
        yield
    finally:
        PRESETS.write_bytes(original)


def build() -> None:
    with profile_preset():
        subprocess.run(["just", "android-apk", "release", "profiling"], cwd=ROOT, check=True)
    APK.parent.mkdir(exist_ok=True)
    shutil.copyfile(ROOT / "build" / "racer.apk", APK)
    print(APK)


class Device:
    def __init__(self, adb: str, serial: str | None):
        self.base = [adb] + (["-s", serial] if serial else [])

    def run(self, *args: str, timeout: float = 60) -> str:
        done = subprocess.run(self.base + list(args), capture_output=True, text=True, timeout=timeout)
        return done.stdout + done.stderr

    def shell(self, command: str, timeout: float = 60) -> str:
        return self.run("shell", command, timeout=timeout)

    def dont_send(self) -> None:
        """Dismiss Play Protect's "send this app for a check?" sheet, which
        otherwise holds an install of an unknown package until it times out."""
        ui = self.run("exec-out", "uiautomator", "dump", "/dev/tty", timeout=20)
        hit = re.search(r'text="Don.t send"[^>]*bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"', ui)
        if hit:
            x0, y0, x1, y1 = map(int, hit.groups())
            self.shell(f"input tap {(x0 + x1) // 2} {(y0 + y1) // 2}")

    def install(self, apk: str) -> None:
        for attempt in (1, 2):
            job = subprocess.Popen(self.base + ["install", "-r", "-d", apk], stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True)
            deadline = time.monotonic() + 300
            while job.poll() is None and time.monotonic() < deadline:
                time.sleep(3)
                if job.poll() is None:
                    self.dont_send()
            if job.poll() is None:
                job.kill()
                sys.exit("install timed out (is the device unlocked?)")
            out = job.stdout.read() if job.stdout else ""
            if "Success" in out:
                return
            if "INSTALL_FAILED_UPDATE_INCOMPATIBLE" in out and attempt == 1:
                # A profiling build signed with another key. It is nobody's
                # game: replace it.
                self.run("uninstall", PACKAGE)
                continue
            sys.exit(f"install failed: {out.strip()}")


U64_MAX = (1 << 64) - 1


def parse_seed(raw: str) -> int:
    """Parse a canonical unsigned 64-bit decimal seed matching profiling.rs."""
    if not re.fullmatch(r"0|[1-9][0-9]*", raw):
        raise argparse.ArgumentTypeError(
            f"seed must be a canonical unsigned integer in 0..={U64_MAX}, got {raw!r}"
        )
    value = int(raw)
    if value > U64_MAX:
        raise argparse.ArgumentTypeError(
            f"seed must be a canonical unsigned integer in 0..={U64_MAX}, got {raw!r}"
        )
    return value


def flags(gpu_check: bool, seed: int | None) -> list[str]:
    """The lines of the args file for this run."""
    if seed is not None and (isinstance(seed, bool) or not 0 <= seed <= U64_MAX):
        raise ValueError(f"seed must be an integer in 0..={U64_MAX}, got {seed!r}")
    out = []
    if seed is not None:
        out.append(f"--racer-profile-seed={seed}")
    if gpu_check:
        out.append("--racer-gpu-check")
    elif seed is None:
        out.append("--racer-profile-seed=7")
    return out


def verdicts(lines: list[str]) -> tuple[dict[str, str], bool]:
    """Each GPU check scene's PASS or FAIL from the log, and whether the
    check said it had finished."""
    out = {}
    for line in lines:
        hit = re.search(r"racer-prof: gpu check scene=(\S+) (PASS|FAIL)\b", line)
        if hit:
            out[hit.group(1)] = hit.group(2)
    return out, any("racer-prof: gpu check done" in line for line in lines)


def run(args: argparse.Namespace) -> None:
    device = Device(args.adb, args.serial)
    if args.apk:
        device.install(args.apk)
    if PACKAGE not in device.shell(f"pm list packages {PACKAGE}"):
        sys.exit(f"{PACKAGE} is not installed: pass an APK (android_profile.py build makes one)")
    device.shell(f"am force-stop {PACKAGE}")
    text = "\\n".join(flags(args.gpu_check, args.seed))
    # World-readable: the file is the shell user's, and since Android 11's
    # storage the app is not let into its own directory's files by group.
    device.shell(f"mkdir -p {os.path.dirname(ARGS_FILE)} && printf '{text}\\n' > {ARGS_FILE} && chmod 666 {ARGS_FILE}")
    device.shell("input keyevent KEYCODE_WAKEUP")
    device.run("logcat", "-G", "4M")
    device.run("logcat", "-c")
    device.shell(f"monkey -p {PACKAGE} -c android.intent.category.LAUNCHER 1")

    deadline = time.monotonic() + (args.timeout if args.gpu_check else args.seconds + 20)
    lines: list[str] = []
    while time.monotonic() < deadline:
        time.sleep(5)
        lines = [l for l in device.run("logcat", "-d", "-s", f"{TAG}:I", timeout=60).splitlines() if "racer" in l]
        if args.gpu_check and verdicts(lines)[1]:
            break
    device.shell(f"am force-stop {PACKAGE}")
    if args.log:
        args.log.write_text("\n".join(lines) + "\n", encoding="utf-8")

    if not args.gpu_check:
        timing = [l[l.index("racer-prof:"):] for l in lines if "racer-prof: raster" in l]
        print("\n".join(timing) or "no racer-prof lines: is the device unlocked and the game in front?")
        sys.exit(0 if timing else 1)
    seen, done = verdicts(lines)
    for line in lines:
        if "racer-prof: gpu check scene=" in line and (" PASS " in line or " FAIL " in line):
            print(line[line.index("racer-prof:"):])
    if not done:
        sys.exit(f"the GPU check did not finish in {args.timeout:.0f} s (scenes reported: {sorted(seen) or 'none'}); "
                 "is the device unlocked and the game in front?")
    sys.exit(0 if seen and all(v == "PASS" for v in seen.values()) else 1)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("build", help="export build/racer-profile.apk")
    r = sub.add_parser("run", help="run the profiling build on a device")
    r.add_argument("apk", nargs="?", help="install this APK first (default: run what is installed)")
    r.add_argument("--gpu-check", action="store_true", help="check the screen against the frames drawn")
    r.add_argument("--seconds", type=float, default=60, help="how long a timing run races (default 60)")
    r.add_argument("--seed", type=parse_seed, help="the seed to race (default 7)")
    r.add_argument("--serial", default=os.environ.get("ANDROID_SERIAL"))
    r.add_argument("--adb", default=os.environ.get("ADB", "adb"))
    r.add_argument("--timeout", type=float, default=240, help="seconds to wait for the GPU check")
    r.add_argument("--log", type=Path, help="write the game's log lines here")
    args = parser.parse_args()
    if args.command == "build":
        build()
    else:
        run(args)


if __name__ == "__main__":
    main()
