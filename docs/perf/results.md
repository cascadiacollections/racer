# Perf results

Phases 0–3 and 5. Phase 4 was skipped. No sim-logic change and no
dependency upgrade. Sizes are release APKs from green `ci` runs on `main`,
arm64, stripped engine, debug signing key. Frame times from a desktop host
are labeled as such. The Pixel 10 numbers are Kevin's device run.

## Size

| Piece | Phase 0 baseline | After #81 | Delta |
| --- | ---: | ---: | ---: |
| APK | 32,045,508 | 32,046,420 | +912 |
| `libgodot_android.so` | 22,913,256 | 22,913,256 | 0 |
| `libracer_godot.so` | 2,050,384 | 2,051,264 | +880 |
| `libc++_shared.so` | 1,374,336 | 1,374,336 | 0 |
| `classes.dex` | 5,141,408 | 5,141,408 | 0 |
| `assets/` uncompressed | 433,863 | 433,923 | +60 |

Phase 0 is CI run
[47477964332](https://github.com/cascadiacollections/racer/actions/runs/47477964332),
commit `cb12e29`, recorded in [baseline.md](baseline.md). There is no
monolithic `.pck`. `assets/` is the loose Gradle pack plus
`assets.sparsepck`.

The final column is the green `main` CI run after #81 merged:
[47564615744](https://github.com/cascadiacollections/racer/actions/runs/47564615744),
commit `f3d6a58215011bb1370738576bbf5659e255ff99`. The engine library is the
same locked stripped build (sha256
`4832f66a497c94906d02c1ad6b26e5cc3ec098951d082acf6e73228a8eda3036`). The Rust
library grew by 880 bytes, which is the perf counters from Phase 3. The APK
grew by 912 bytes, 0.003%.

The size budget is that final APK. `docs/perf/size-budget.json` records
32,046,420 bytes and a 5% ceiling (33,648,741 bytes). The Android job runs
`tools/check_apk_size.py` after the APK is built and checked. It fails when
the package is larger than that ceiling, and it prints each component next
to the recorded size without failing on the components.

`STRIPPED_ENGINE=off` skips the check. That switch ships the official
engine, which is several times this APK, so the stripped-engine budget
cannot apply to it. The skip is printed. Any other value, including unset,
runs the check.

## Frame time

Desktop, this host, headless, Compatibility, the stripped Linux template
from [hotspots.md](hotspots.md). `--racer-bench` for 8 seconds, seed
`20261004`, after a 2 second warm-up:

| | |
| --- | ---: |
| Frame interval | 6.90 ms |
| `process` | 0.061 ms |
| `Game::tick` | 0.0036 ms |
| Godot physics monitor | 0.006 ms |

Almost all of the 6.90 ms is outside `process`. That run is waiting on the
frame interval. It is not a phone trace.

Pixel 10, Android 17, Kevin's run of the #81 release APK. Steady 120 Hz.
1,811 frames over 14.5 seconds of the demo bot. 0 janky or missed frames.
Main thread about one third of one core. Cold start 158–327 ms. No crashes,
panics, or Godot errors in logcat. The engine was the locked stripped 4.7.2
custom build, Compatibility renderer. The release APK has no overlay and
ignores `--racer-bench`, so there is no on-device split of process, sim, and
draw. That split needs a profiling build.

## What each phase did

**Phase 1.** Fat LTO and `codegen-units = 1` were already set. `panic` stays
`unwind` because gdext 0.5.6 catches callback panics with `catch_unwind`.
Cargo `strip` stays unset; Android still runs `llvm-strip --strip-debug`.
Host release library after `strip --strip-all`, and nanoseconds per sim step:

| opt-level | Stripped library | ns / step |
| --- | ---: | ---: |
| 3, kept | 2,313,296 | 84 |
| s | 2,362,336 | 98 |
| z | 2,215,880 | 152 |

`s` is larger once symbols are gone. `z` saves about 97 KB and costs about
80% more time per step. The choice is spelled in `Cargo.toml` as
`opt-level = 3`. The digest did not move. Full table:
[opt-level.md](opt-level.md).

**Phase 2.** No further module could be removed. The profile already
disables every Godot 4.7.2 module except `gdscript`, which the game uses.
Editing the profile would change the Android lock key and drop the pinned
engine. `size` versus `size_extra` was not a second engine rebuild; the
shipping Android engine is already `size_extra`.

An iOS release template path was added (`just ios-template`, and a macOS job
on pull requests that touch the template inputs). The iOS preset points its
release custom template at `build/godot-templates/ios.zip`. Metal stays
compiled into that archive, because Godot 4.7.2 applies the profile after
the command line and a later `metal=yes` cannot put it back. The project
setting is Compatibility: the same archive leaves glslang out, and Mobile's
boot blit needs it.
`ios.sha256` in `tools/godot_templates.lock.json` pins the published zip
for this ios key. The template workflow does not rebuild or replace it.
`just testflight` does not fill a missing pin with the official template.
The Android sha256 is unchanged. A desktop `build-linux` of the same flags booted
headless and finished an 8 second bench (mean 6.90 ms). Details:
[templates.md](templates.md).

**Phase 4.** Skipped. The desktop bench is frame pacing, not a sim or raster
hotspot (`Game::tick` is 0.0036 ms). On the Pixel 10 the same release APK
holds 120 Hz with no missed frames and the main thread at about one third of
a core. There is no measured hotspot to batch or to move onto MultiMesh.

## Still for Kevin

On the Pixel 10, not done in the device run above:

- Resume after the screen turns off.
- The back gesture.
- A real run played through to a finish, not only the demo bot.
- Whether touch feels right.

iOS device checks in [device-checklist.md](device-checklist.md) are all still
pending, and the iOS template zip has no published checksum yet.

A profiling build is what would put the overlay and `--racer-bench` on the
phone. The release APK does not.
