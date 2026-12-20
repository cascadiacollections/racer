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
