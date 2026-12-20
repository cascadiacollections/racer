# Device checklist

For a person with the phone. Nothing in this file was measured on a device.
Desktop numbers, where they exist, are labeled as desktop in
[hotspots.md](hotspots.md) and [opt-level.md](opt-level.md).

Use a release export. A debug build still has the perf overlay and an
unoptimised Rust library, so its frame times are not the ones to keep.

## Android

The release APK CI already builds is the baseline in
[baseline.md](baseline.md): arm64, stripped engine, about 32 MB. After a
template or profile change, install that APK (uninstall first if the signing
key changed; that deletes saved runs).

1. Cold start. `adb logcat` should show `racer: sim epoch` and must not show
   `this Godot engine build lacks classes racer uses`.
2. `Device power: backend=android_plugin` (or the Java fallback, which caps
   frames at 60). Note which one.
3. Play one real run through a finish, not only DEMO. Quit with the back
   gesture from the title and it should leave the app; from a race it should
   pause or return, not kill the process from the middle of a track.
4. Touch: steer, brake, drift. Letterbox presses must not steer.
5. Optional: `just android-profile` is a different package. It is the one
   with the 2-second timing log. The shipping release APK does not print it.

Record the APK byte size, the log lines above, and whether a run finished.
Do not compare those notes with a desktop `--racer-bench`.

## iPhone

The low-end phone is the iPhone SE (2nd generation). Setup is
[profiling-ios.md](../profiling-ios.md). `just ios release` uses the
stripped template: the published `godot-templates-ios` release, or a local
`just ios-template` zip. It does not copy the official engine.

1. On a Mac with Xcode, if that release is not published yet:
   `just ios-template`. That compiles Godot and writes
   `build/godot-templates/ios.zip`.
2. `just ios release`, then launch on the phone.
3. Cold start. The log should show the sim epoch and must not show the
   missing-class panic. The renderer line from `--racer-bench` should say
   the Compatibility renderer. `--rendering-method mobile` is the official
   template only; the stripped archive crashes in the boot splash.
4. `just ios-bench 60` for a short soak, then `just ios-bench-pull`. Keep the
   CSV. The overlay is not in a release build; the CSV is the timing record.
5. Do not compare that soak with `just ios-bench 60 mobile` on the stripped
   archive. That launch dies in `command_bind_push_constants`.
6. Save and resume: start a real run, background it, then relaunch after
   the process is reclaimed. CONTINUE should return to the same corner and
   timer. After finishing the run, CONTINUE should no longer appear.

`just ios` without `release` stays on the official debug template and does
not need `ios.zip`. A release export that printed the official-template
warning is not the stripped engine.

Record which template zip you used (its sha256 if you have it), the phone,
iOS version, the bench mean/p95/p99, and the worst thermal state. Those are
the device results. This repository does not have them yet.

## Checkpoint acceptance — outstanding

These cases need physical devices. Record build, edition, OS, hardware,
and the track, timer and upgrades before and after each relaunch. Preserve
the original saves and use an isolated test profile for incompatible files.

- [ ] **iOS / TestFlight** — Build 2545.1.24 corresponds to merge
  `d0d923e12336cb60f14694e2eb76db0d73a0423f` (#153, format 3). Resume a
  same-edition save from that build after background reclamation, both
  mid-race and paused. Separately upgrade from 2544.23.37 with a complete
  format-2 save. Expect COULD NOT RESUME, the original bytes kept aside
  and no Continue offer. That format carries no edition.
- [ ] **Android** — Test the actual full and shareware exports. Background
  each during a race and at the first fork, let the process exit, then
  relaunch. Close during the opening demo and verify Continue survives.
  With test copies across the two package IDs, check both mismatched
  directions are kept aside. Shareware must end after track two.
- [ ] **Steam Deck** — In Gaming Mode, use the controller to suspend and
  wake, then try normal exit and relaunch while racing, paused, at a fork
  and just after picking an upgrade. Verify the same choice or upgrade
  stack and a clean shutdown while the next roads are building.
- [ ] **All three** — Continue a later daily attempt across UTC midnight.
  Check the original date and attempt, no extra try, and a fresh daily
  for the new day. Finish and abandon separate runs, repeat background
  and close, then verify exactly one replay per ending and no stale Continue.
