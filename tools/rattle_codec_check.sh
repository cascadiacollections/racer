#!/usr/bin/env bash
# Dual-build check: rustc and proved Rattle run the same codec vectors
# and must print the same lines, including the FNV-1a digest.
#
# Needs Linux x86-64 with AVX2, rustc, and a proved-capable `rattle-run`
# on PATH (or RATTLE_RUN). Does not add a Cargo dependency.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

rattle_run=${RATTLE_RUN:-rattle-run}
if ! command -v "$rattle_run" > /dev/null 2>&1; then
  echo "rattle-run is not on PATH; install the pinned toolchain first" >&2
  echo "see verify/rattle-codec/README.md" >&2
  exit 1
fi
if ! command -v rustc > /dev/null 2>&1; then
  echo "rustc is not on PATH" >&2
  exit 1
fi

python3 tools/gen_rattle_codec.py --check

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

rustc --edition 2021 -O verify/rattle-codec/rustc.rs -o "$work/rustc-vectors"
"$work/rustc-vectors" > "$work/rustc.out"

# --proved checks every proof. An unproved build prints a note and is
# refused here: this check is the verdict, not a compile-only smoke test.
proved_log="$work/rattle-proved.log"
if ! "$rattle_run" --proved --name rattle_codec -o "$work/rattle-vectors" \
    verify/rattle-codec > "$work/rattle.out" 2> "$proved_log"; then
  echo "proved rattle-run failed:" >&2
  cat "$proved_log" >&2
  cat "$work/rattle.out" >&2
  exit 1
fi
if grep -q 'checks no proof' "$proved_log" "$work/rattle.out"; then
  echo "rattle-run did not run in proved mode" >&2
  cat "$proved_log" >&2
  exit 1
fi
if grep -q 'proved = False' "$proved_log"; then
  echo "rattle reported proved = False" >&2
  exit 1
fi

if ! diff -u "$work/rustc.out" "$work/rattle.out"; then
  echo "rustc and proved rattle printed different codec vectors" >&2
  exit 1
fi

if ! grep -q '^digest 0x[0-9a-f]\{16\}$' "$work/rustc.out"; then
  echo "missing digest line" >&2
  cat "$work/rustc.out" >&2
  exit 1
fi

echo "rustc and proved rattle agree:"
tail -1 "$work/rustc.out"
