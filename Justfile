default:
    @just --list

# Build and test the Rust simulation in local rootless Podman (see tools/podman-headless.md).
podman-headless:
    bash tools/podman-headless.sh

# The pinned toolchain (rust-toolchain.toml), put first on PATH for every
# cargo call: a Homebrew or system Rust earlier on PATH has neither the
# pinned toolchain nor an Android std. On PATH, not just called by its full
# path, because cargo finds `cargo fmt`, `cargo clippy` and rustc there: the
# pinned cargo alone would still run another toolchain's clippy.
cargo := 'PATH="$(dirname "$(rustup which cargo)"):$PATH" cargo'

# Build the GDExtension (debug) that the editor and `run` load.
build:
    @mkdir -p target/trackviz && touch target/trackviz/.gdignore
    {{ cargo }} build -p racer-godot

# Build, import, and play on the desktop: a portrait window, letterboxed
# when wider than it is tall.
run *args: build
    bash tools/godot_headless.sh --frame-delay 800 --import
    godot --path . {{ args }}

# Play the free shareware edition (crates/racer-godot/src/tier.rs): runs end after 2 tracks; no TRACKS/editor.
run-shareware: build
    bash tools/godot_headless.sh --frame-delay 800 --import
    godot --path . -- --racer-shareware

# Android Shareware is a release export signed with the debug key, as android-apk does (run `just android-template` once first).
# Export the shareware edition: "Linux" or "Android". Writes build/shareware/.
export-shareware platform="Linux":
    #!/usr/bin/env bash
    set -euo pipefail
    case "{{ platform }}" in
        Linux) out=racer-shareware.x86_64; {{ cargo }} build --release -p racer-godot ;;
        Android) exec just android-apk release "" "Android Shareware" ;;
        *) echo "error: no shareware preset for '{{ platform }}'" >&2; exit 2 ;;
    esac
    mkdir -p build/shareware
    bash tools/godot_headless.sh --frame-delay 800 --import
    bash tools/godot_headless.sh --export-release "{{ platform }} Shareware" "build/shareware/$out"
    # --export-release has been known to exit 0 having written nothing.
    test -e "build/shareware/$out" || { echo "error: export wrote nothing" >&2; exit 1; }
    echo "build/shareware/$out"

# Unit, property, snapshot and golden-run tests.
test:
    {{ cargo }} test --workspace

# Sim benches (divan): one tick, track generation, the solvability proof.
# docs/perf/benches.md records one run. Does not fail on a number.
bench:
    {{ cargo }} bench -p racer-sim --bench sim

# Fuzz the readers of share codes, run files, ghosts and saves with
# cargo-fuzz (`cargo install cargo-fuzz --locked`): `just fuzz` runs every
# target for a minute, `just fuzz 600 race saves` two of them for ten.
# Exit status 1 on a finding. fuzz/README.md has the targets.
fuzz *args:
    bash tools/fuzz.sh {{ args }}

fmt:
    {{ cargo }} fmt --all -- --check
    {{ cargo }} fmt --manifest-path fuzz/Cargo.toml -- --check

lint:
    {{ cargo }} clippy --workspace --all-targets -- -D warnings
    {{ cargo }} clippy --manifest-path fuzz/Cargo.toml --all-targets --features godot -- -D warnings

# Generate tracks across many run seeds, validate each with the bots and print
# the solvability gate report (DESIGN §2.4). Exit status 1 if any gate fails.
balance seeds="200":
    {{ cargo }} run --release -p racer-sim --bin batch -- --seeds {{ seeds }}

# What the generator's first draws fail on, before the solver's ladder hides
# it (NOTES §3): `just survey draws`, `hits` or `losses`, `--seeds N`.
survey *args:
    {{ cargo }} run --release -p racer-sim --bin survey -- {{ args }}

# Cross-platform determinism digest (DESIGN §6): 200 noisy bot runs, each
# replayed from its log. CI compares the digest across platforms.
digest:
    {{ cargo }} run --release -p racer-sim --bin determinism

# Dual-build codec check: rustc and proved Rattle, same vectors, same digest.
# Linux x86-64 with AVX2, and `rattle-run` on PATH (verify/rattle-codec/README.md).
rattle-codec:
    bash tools/rattle_codec_check.sh

# Look at one generated track: `just trackviz 7 2 1` prints a strip chart of
# run seed 7, track index 2, branch 1; add `--png out.png` for a picture.
trackviz seed="1" index="0" branch="0" *flags:
    {{ cargo }} run --release -p racer-sim --bin trackviz -- --seed {{ seed }} --index {{ index }} --branch {{ branch }} {{ flags }}

# Layout tools (DESIGN §9): `just layout export --seed 7 --index 2 --branch 1`
# (a draft code and its origin), `just layout prove course.txt` (the gate
# report and the proven share code), `just layout show RL…`,
# `just layout check --verify a.txt b.txt`, `just layout survey --seeds 50`.
layout *args:
    {{ cargo }} run --release -q -p racer-sim --bin layout -- {{ args }}

# List the bundled courses and prove each again to the timers it carries.
layout-courses:
    {{ cargo }} run --release -q -p racer-sim --bin layout -- bundled

# Regenerate the sounds and title music in art/audio (tools/gen_audio.py,
# standard library only, byte-for-byte reproducible). Commit the result.
gen-audio:
    python3 tools/gen_audio.py

# Fail unless art/audio is exactly what tools/gen_audio.py makes (CI runs it).
check-audio:
    python3 tools/gen_audio.py --check

# Check advisories, licences, bans and sources (deny.toml). Needs cargo-deny.
deny:
    {{ cargo }} deny check

# Cargo.toml, the F-Droid preset and fdroid/version.txt must agree.
check-fdroid-version:
    python3 tools/check_fdroid_version.py

# ------------------------------------------------------------------ Android
#
# Godot 4.8's Gradle build template, arm64 only; release exports carry
# racer's stripped engine when tools/godot_templates.lock.json pins one
# (docs/godot-templates.md). Always the SDK's adb: mixing it with a system
# adb kills the server.
#
# These recipes export the "Android" and "Android Shareware" presets. The
# "F-Droid" preset is separate (non-Gradle, unsigned, its own application
# id). Its version name stays in step with the Android presets; its version
# code is fdroid/version.txt (`just check-fdroid-version`).

android_sdk := env("ANDROID_HOME", home_directory() / "Android/Sdk")
android_ndk := env("ANDROID_NDK_HOME", `ls -d "${ANDROID_HOME:-$HOME/Android/Sdk}"/ndk/* 2>/dev/null | sort -V | tail -1`)
android_host := if os() == "macos" { "darwin-x86_64" } else { "linux-x86_64" }
android_bin := android_ndk / "toolchains/llvm/prebuilt" / android_host / "bin"
adb := android_sdk / "platform-tools/adb"
java_home := env("JAVA_HOME", home_directory() / ".local/share/mise/installs/java/temurin-21.0.12+101.0.LTS")
keystore := env("GODOT_ANDROID_KEYSTORE_DEBUG_PATH", if path_exists(home_directory() / ".android/debug.keystore") == "true" { home_directory() / ".android/debug.keystore" } else { home_directory() / ".local/share/godot/keystores/debug.keystore" })
package := "com.cascadiacollections.racer"

# Cross-compile the GDExtension for Android (arm64) and strip its debug
# info. `just android-lib release profiling` builds the timing build.
android-lib profile="debug" features="":
    rustup target add aarch64-linux-android
    {{ cargo }} build -p racer-godot --target aarch64-linux-android \
        {{ if profile == "release" { "--release" } else { "" } }} \
        {{ if features != "" { "--features " + features } else { "" } }} \
        --config 'target.aarch64-linux-android.linker="{{ android_bin }}/aarch64-linux-android24-clang"'
    "{{ android_bin }}/llvm-strip" --strip-debug target/aarch64-linux-android/{{ profile }}/libracer_godot.so

# Unpack Godot's official Android build template into android/build, which
# Gradle exports need (and which bundles the device_power Kotlin plugin), and
# put the stripped engine the lock pins into its release AAR. Without a
# usable pin it keeps the official engine and prints a loud warning;
# STRIPPED_ENGINE=off forces the official one. Re-run after a Godot upgrade;
# android/build is not tracked.
android-template:
    python3 tools/godot_template.py prepare-android

# Build racer's stripped Godot engine (Android arm64) from source into
# build/godot-templates (docs/godot-templates.md). Needs uv (it runs the pinned
# SCons) and the Android SDK; about 3 minutes on 16 cores. `lock --dir` then
# pins it locally to try on a phone (never commit that lock).
godot-template *args:
    ANDROID_HOME="{{ android_sdk }}" python3 tools/godot_template.py build {{ args }}

# Opt-in Godot 4.9-dev1 trial. Does not change the 4.8 pin, the lock, or
# the api-4-7 feature (docs/godot-49-trial.md). Linux only.
godot-49-trial *args:
    python3 tools/godot_49_trial.py run {{ args }}

# Export the APK to build/racer.apk: a debug export, or with
# profile=release a release export signed with the same debug key. A Gradle
# build: run `just android-template` once first. preset="Android Shareware"
# exports the shareware edition to build/shareware/racer-shareware.apk.
android-apk profile="debug" features="" preset="Android": build (android-lib profile features)
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p build && touch build/.gdignore
    export JAVA_HOME="{{ java_home }}"
    export GODOT_ANDROID_KEYSTORE_DEBUG_PATH="{{ keystore }}"
    export GODOT_ANDROID_KEYSTORE_DEBUG_USER="${GODOT_ANDROID_KEYSTORE_DEBUG_USER:-androiddebugkey}"
    export GODOT_ANDROID_KEYSTORE_DEBUG_PASSWORD="${GODOT_ANDROID_KEYSTORE_DEBUG_PASSWORD:-android}"
    export GODOT_ANDROID_KEYSTORE_RELEASE_PATH="${GODOT_ANDROID_KEYSTORE_RELEASE_PATH:-{{ keystore }}}"
    export GODOT_ANDROID_KEYSTORE_RELEASE_USER="${GODOT_ANDROID_KEYSTORE_RELEASE_USER:-androiddebugkey}"
    export GODOT_ANDROID_KEYSTORE_RELEASE_PASSWORD="${GODOT_ANDROID_KEYSTORE_RELEASE_PASSWORD:-android}"
    bash tools/godot_headless.sh --frame-delay 800 --import
    [ -f android/.build_version ] || { echo "run 'just android-template' first" >&2; exit 1; }
    # Re-select the engine on every release export, so a lock change (or
    # STRIPPED_ENGINE=off) takes effect without re-unpacking the template.
    {{ if profile == "release" { "python3 tools/godot_template.py engine" } else { "" } }}
    apk={{ if preset == "Android" { "build/racer.apk" } else { "build/shareware/racer-shareware.apk" } }}
    mkdir -p "$(dirname "$apk")"
    bash tools/godot_headless.sh --export-{{ profile }} "{{ preset }}" "$apk"
    ls -l "$apk"
    unzip -lv "$apk" 'lib/*/libgodot_android.so' | tail -n +4 | head -n 1

# Build, install and launch on the attached device.
android profile="debug" features="": (android-apk profile features)
    "{{ adb }}" install -r -d build/racer.apk
    "{{ adb }}" shell am force-stop {{ package }}
    "{{ adb }}" shell input keyevent KEYCODE_WAKEUP
    "{{ adb }}" shell monkey -p {{ package }} -c android.intent.category.LAUNCHER 1 >/dev/null 2>&1

# Build the profiling APK (its own package, never the player's game) to
# build/racer-profile.apk, or run it on the attached device:
# `just android-profile build`, `just android-profile run build/racer-profile.apk`,
# `just android-profile run --gpu-check` (tools/android_profile.py).
android-profile *args:
    ADB="{{ adb }}" python3 tools/android_profile.py {{ args }}

# Count (`stat`) or sample (`record`) the installed build's GL thread with
# simpleperf (tools/android_simpleperf.py says what each prints and how to
# build so that `record` can name the game's functions).
android-simpleperf *args:
    python3 tools/android_simpleperf.py --adb "{{ adb }}" {{ args }}

# Play the determinism corpus on the attached phone (arm64) and fail unless
# its digest equals this machine's: the sim must agree bit for bit across
# CPUs, not just across the CI OS matrix (DESIGN §6).
android-digest:
    #!/usr/bin/env bash
    set -euo pipefail
    rustup target add aarch64-linux-android
    {{ cargo }} build --release -q -p racer-sim --bin determinism \
        --target aarch64-linux-android \
        --config 'target.aarch64-linux-android.linker="{{ android_bin }}/aarch64-linux-android24-clang"'
    host=$({{ cargo }} run --release -q -p racer-sim --bin determinism | grep -oE 'digest: 0x[0-9a-f]+' | cut -d' ' -f2)
    echo "host ($(uname -sm)) digest: $host"
    ADB="{{ adb }}" bash tools/android_digest.sh target/aarch64-linux-android/release/determinism --expect "$host"

# Copy the runs the game kept on the attached phone to target/runs and
# compare them with the human-like bot (playstats; NOTES.md "Playtest
# capture"). The files stay on the phone. A `.tmp` is included: that is a
# run whose write finished and whose rename over the `.txt` did not, so it
# is the run until the game next adopts it.
pull-runs:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p target/runs
    touch target/runs/.gdignore
    "{{ adb }}" pull /sdcard/Android/data/{{ package }}/files/Documents/runs/. target/runs/
    shopt -s nullglob
    files=(target/runs/run-*.txt target/runs/run-*.tmp)
    if ((${#files[@]} == 0)); then
        echo "no run files in target/runs" >&2
        exit 1
    fi
    {{ cargo }} run --release -q -p racer-sim --bin playstats -- "${files[@]}"

# Follow the game's log on the device.
android-log:
    "{{ adb }}" logcat --pid="$("{{ adb }}" shell pidof {{ package }})"

# Save a device screenshot to target/screens/<name>.png.
screen name:
    mkdir -p target/screens && touch target/screens/.gdignore
    "{{ adb }}" exec-out screencap -p > target/screens/{{ name }}.png

# Signed archive; add --upload to distribute to internal TestFlight testers.
# With the App Store Connect API key in the environment, --upload exports an
# IPA and sends it with xcrun altool. Without that key, --upload uses the
# Apple Account already in Xcode.
# .github/workflows/testflight.yml runs this on a push to main (upload) and
# on workflow_dispatch.
testflight *args:
    python3 tools/testflight.py {{ args }}

# iOS (arm64), as in Salt Line. macOS only. Needs Xcode signed in to the developer account
# (Settings > Accounts), rustup, Godot 4.8's export templates, and the Team ID in the iOS
# preset (application/app_store_team_id; IOS_TEAM overrides it). xcodebuild signs with
# automatic provisioning, which also registers the phone; devicectl installs and launches.
# IOS_DEVICE picks the phone (a name or UDID; `xcrun devicectl list devices`).

# The iOS preset's application/min_ios_version; the library is built for the same floor.
ios_min := "16.0"

# Stripped iOS release template (macOS, Xcode). Writes
# build/godot-templates/ios.zip. Release exports prefer the published
# godot-templates-ios release (tools/godot_template.py ios-key), then this
# local zip. `just ios release` and `just testflight` pass --require and do
# not copy the official engine in. Debug exports stay on the official
# template. Not the Android key: docs/perf/templates.md.
ios-template *args:
    python3 tools/godot_template.py build-ios {{ args }}

# Build the GDExtension for iOS.
ios-lib profile="debug":
    rustup target add aarch64-apple-ios
    IPHONEOS_DEPLOYMENT_TARGET={{ ios_min }} {{ cargo }} build -p racer-godot \
        --target aarch64-apple-ios {{ if profile == "release" { "--release --config profile.release.debug=true" } else { "" } }}

# Export the Xcode project to build/ios (open build/ios/Racer.xcodeproj to run from Xcode).
ios-project profile="debug": build (ios-lib profile)
    #!/usr/bin/env bash
    set -euo pipefail
    if [ "{{ profile }}" = "release" ]; then
        # Pinned or published stripped zip, or a local ios-template build.
        # --require: do not copy in the official engine.
        python3 tools/godot_template.py prepare-ios --require
    fi
    rm -rf build/ios && mkdir -p build/ios
    bash tools/godot_headless.sh --frame-delay 800 --import
    bash tools/godot_headless.sh --export-{{ profile }} "iOS" build/ios/Racer.ipa
    test -d build/ios/Racer.xcodeproj
    # Godot emits empty usage strings for permissions racer never asks for.
    info=build/ios/Racer/Racer-Info.plist
    for key in NSCameraUsageDescription NSMicrophoneUsageDescription NSPhotoLibraryUsageDescription; do
        plutil -remove "$key" "$info" 2>/dev/null || true
    done
    # Godot skips a missing extension library without a word; the app then starts empty.
    if ! find build/ios -name 'libracer_godot.framework' | grep -q .; then
        echo "error: the export has no libracer_godot.framework; is target/aarch64-apple-ios built?" >&2
        exit 1
    fi
    # Godot (4.7.2 and 4.8) writes MinimumOSVersion 15.0 into the framework plist. The
    # library is built for ios_min (16.0). App Store Connect rejects the mismatch.
    python3 -c 'import pathlib, sys; sys.path.insert(0, "tools"); import testflight; testflight.align_rust_framework(pathlib.Path("build/ios"))'
    if [ "{{ profile }}" = "release" ]; then
        # dSYM from the unstripped binary, then strip the framework that ships.
        python3 -c 'import pathlib, sys; sys.path.insert(0, "tools"); import testflight; testflight.symbolicate_export(pathlib.Path("build/ios"), pathlib.Path("build/ios-dsyms"))'
    fi

# Sign, install and launch on the iPhone. `just ios release` for the optimised build.
ios profile="debug": (ios-project profile)
    #!/usr/bin/env bash
    set -euo pipefail
    team="${IOS_TEAM:-$(sed -n 's/^application\/app_store_team_id="\(.*\)"$/\1/p' export_presets.cfg)}"
    device="${IOS_DEVICE:?set IOS_DEVICE to the iPhone name or UDID}"
    # Stage outside any file-provider folder: copied frameworks pick up FinderInfo there,
    # which codesign rejects.
    stage=$(mktemp -d "${TMPDIR:-/tmp}/racer-ios.XXXXXX")
    trap 'rm -rf "$stage"' EXIT
    mkdir -p "$stage/project" "$stage/out"
    rsync -a build/ios/ "$stage/project/"
    xattr -cr "$stage"
    config={{ if profile == "release" { "Release" } else { "Debug" } }}
    if [[ "$device" =~ ^[0-9A-Fa-f-]{24,}$ ]]; then dest="id=$device"; else dest="name=$device"; fi
    # Built for the phone itself, so automatic provisioning registers a new
    # one with the team; the identity is Development's, as in testflight.py,
    # since the release preset otherwise names Apple Distribution.
    xcodebuild -project "$stage/project/Racer.xcodeproj" -scheme Racer -configuration "$config" \
        -destination "$dest" -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
        DEVELOPMENT_TEAM="$team" CODE_SIGN_STYLE=Automatic CODE_SIGN_IDENTITY="Apple Development" \
        COMPILER_INDEX_STORE_ENABLE=NO SYMROOT="$stage/out" -quiet build
    xcrun devicectl device install app --device "$device" "$(ls -d "$stage/out/$config-iphoneos"/*.app | head -1)"
    xcrun devicectl device process launch --device "$device" {{ package }}

# E.g. `just ios-launch --racer-perf` or `just ios-launch --rendering-method gl_compatibility`.
# Launch the installed app on the iPhone with developer flags, streaming its log.
ios-launch *args:
    xcrun devicectl device process launch --console --terminate-existing \
        --device "${IOS_DEVICE:?set IOS_DEVICE to the iPhone name or UDID}" {{ package }} {{ args }}

# renderer is gl_compatibility (what ships) or mobile on an official template;
# the CSV lands in the app's Documents/bench.
# Soak benchmark on the iPhone (docs/profiling-ios.md): `just ios release` first, then this.
ios-bench seconds="300" renderer="gl_compatibility":
    just ios-launch --rendering-method {{ renderer }} --racer-bench --racer-bench-seconds {{ seconds }}

# Copy the benchmark CSVs off the iPhone into build/bench.
ios-bench-pull:
    mkdir -p build/bench
    xcrun devicectl device copy from --device "${IOS_DEVICE:?set IOS_DEVICE to the iPhone name or UDID}" \
        --domain-type appDataContainer --domain-identifier {{ package }} \
        --source Documents/bench --destination build/bench
