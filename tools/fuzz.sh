#!/usr/bin/env bash
set -euo pipefail

# Fuzz the readers of everything the game takes from outside: share codes,
# run files, ghosts, saves. For example
#   bash tools/fuzz.sh                 every target, 60 seconds each
#   bash tools/fuzz.sh 600             every target, ten minutes each
#   bash tools/fuzz.sh 300 race saves  two targets, five minutes each
# Exits 1 at the first finding, with the input under fuzz/artifacts/ and the
# command that replays it. fuzz/README.md has the targets and what to do
# with a finding.
#
# Needs cargo-fuzz (`cargo install cargo-fuzz --locked`). It runs on the
# pinned toolchain: the targets are built without a sanitizer, which is the
# one part of cargo-fuzz that wants nightly, and safe Rust has nothing for
# AddressSanitizer to find that a panic or an overflow check does not.
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"

# The rustup shim reads rust-toolchain.toml; a system cargo earlier on PATH
# does not (the Justfile's `cargo` has the same line).
if command -v rustup >/dev/null; then
    PATH="$(dirname "$(rustup which cargo)"):$PATH"
fi
if ! cargo fuzz --version >/dev/null 2>&1; then
    echo "error: cargo-fuzz is not installed: cargo install cargo-fuzz --locked" >&2
    exit 2
fi

seconds=60
if [[ "${1:-}" =~ ^[0-9]+$ ]]; then
    seconds=$1
    shift
fi
all=(layout_bytes layout_code codec race run_file ghost_store saves app)
targets=("$@")
if [ ${#targets[@]} -eq 0 ]; then
    targets=("${all[@]}")
fi

# No sanitizer, debug assertions and overflow checks on. `saves` reads
# racer-godot's files, so everything is built with that feature: one build.
build=(--sanitizer none --debug-assertions --features godot)

# The seeds are made from the encoders, so they follow the formats.
cargo run --quiet --manifest-path fuzz/Cargo.toml --features godot --example seeds
cargo fuzz build "${build[@]}"

for target in "${targets[@]}"; do
    echo "== $target: $seconds s"
    mkdir -p "fuzz/corpus/$target"
    # A unit over 20 s is a hang; the longest honest one, a race run to its
    # cap, is tens of milliseconds.
    cargo fuzz run "${build[@]}" "$target" "fuzz/corpus/$target" "fuzz/seeds/$target" -- \
        -max_total_time="$seconds" -timeout=20 -rss_limit_mb=2048 -print_final_stats=1 2>&1 |
        { grep -v -E '^#[0-9]+[[:space:]]+(NEW|REDUCE|RELOAD|pulse)|NEW_FUNC|^WARNING: Failed to find function' || true; }
done
echo "no findings: ${#targets[@]} targets, $seconds s each"
