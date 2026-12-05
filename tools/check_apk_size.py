#!/usr/bin/env python3
"""Fail when the Android release APK grows by more than the size budget.

docs/perf/size-budget.json records the APK from the green main CI run named
there. This check fails when the file is more than max_growth_percent larger
than apk_bytes. Component sizes are printed next to that record and do not
fail the build.

STRIPPED_ENGINE=off skips the check. That switch ships the official engine,
which is several times the stripped APK this budget was measured on, so the
same 5% line cannot apply. The skip is printed. Any other value, including
unset, runs the check.

    python3 tools/check_apk_size.py dist/Racer-android-arm64.apk
"""

from __future__ import annotations

import json
import os
import sys
import zipfile
from pathlib import Path
from typing import NoReturn

ROOT = Path(__file__).resolve().parent.parent
BUDGET = ROOT / "docs" / "perf" / "size-budget.json"


def fail(msg: str) -> NoReturn:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def allowed(baseline: int, percent: int) -> int:
    """The largest size that is not more than `percent` over `baseline`."""
    if percent < 0:
        fail(f"max_growth_percent must be >= 0, not {percent}")
    return baseline + (baseline * percent) // 100


def components(apk: Path) -> dict[str, int]:
    out: dict[str, int] = {}
    assets = 0
    with zipfile.ZipFile(apk) as z:
        for info in z.infolist():
            name = info.filename
            if name.startswith("lib/arm64-v8a/") or name.endswith(".dex"):
                out[name] = info.file_size
            elif name.startswith("assets/"):
                assets += info.file_size
    out["assets_uncompressed"] = assets
    return out


def note(text: str) -> None:
    print(text)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as f:
            f.write(text + "\n")


def main() -> None:
    if len(sys.argv) != 2:
        fail(f"usage: {Path(sys.argv[0]).name} <apk>")
    if os.environ.get("STRIPPED_ENGINE") == "off":
        note(
            "STRIPPED_ENGINE=off: size budget skipped. "
            "The budget is the stripped-engine APK; the official engine is "
            "several times larger and would fail it."
        )
        return
    apk = Path(sys.argv[1])
    if not apk.is_file():
        fail(f"no {apk}")
    budget = json.loads(BUDGET.read_text(encoding="utf-8"))
    baseline = int(budget["apk_bytes"])
    percent = int(budget["max_growth_percent"])
    limit = allowed(baseline, percent)
    size = apk.stat().st_size
    delta = size - baseline
    note(
        f"APK {size} bytes, budget {baseline}, "
        f"allowed {limit} (+{percent}%), delta {delta:+d}"
    )
    found = components(apk)
    recorded = budget.get("components") or {}
    for name, was in recorded.items():
        got = found.get(name)
        if got is None:
            note(f"  {name}: missing (budget {was})")
        else:
            note(f"  {name}: {got} bytes, budget {was}, delta {got - int(was):+d}")
    if size > limit:
        fail(
            f"APK is {size} bytes, {delta:+d} vs budget {baseline}; "
            f"more than {percent}% (allowed {limit})"
        )


if __name__ == "__main__":
    main()
