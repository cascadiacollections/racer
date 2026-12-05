# Phase 0 baseline

Measurement only, taken on 5 December 2026 against `main` at
`cb12e299cc4562f7792c0b9025975bf8eecfce0a` (“Feel the race: haptics for gates,
boosts, spins and the run's end”). No gameplay, sim, export, or dependency
change is in this document. No phone or tablet was available, so nothing
below is a device result.

The Android package is the release APK from the latest green `ci` run on
that commit, downloaded read-only. This environment has no Godot binary, no
Android SDK, and no Android NDK, so it did not export locally and did not
dispatch a workflow.

| | |
| --- | --- |
| CI run | [47477964332](https://github.com/cascadiacollections/racer/actions/runs/47477964332) (run number 166, success) |
| Artifact | `dist-android` / `Racer-android-arm64.apk` |
| Export | `--export-release "Android"` (the `Android` preset, arm64) |
| Signing | CI debug key (`ANDROID_DEBUG_KEYSTORE`), not the release keystore |
| Version stamped by CI | `0.1.0-dev.166` (version code 166). The committed preset is still `0.1.0` / code 1 |

## Toolchain

| Pin | Value | Where |
| --- | --- | --- |
| Godot | **4.7.2-stable**, commit `ed1daf0bf001b61586d9930840f2f1394092c079` | `tools/godot_template.py` (`GODOT_VERSION`, `GODOT_COMMIT`); `tools/godot_templates.lock.json`; CI `GODOT_VERSION` |
| Project feature tag | `4.7`, `GL Compatibility` | `project.godot` `config/features`. The feature tag is the minor, not the patch |
| GDExtension minimum | `4.7` | `racer.gdextension` `compatibility_minimum` |
| Rust | **1.99.0** (`b940084d7`, 2026-09-28) | `rust-toolchain.toml` channel `1.99.0`. The tests and the host size build below used this toolchain |
| gdext | **`godot` 0.5.6** | `Cargo.lock`. `godot-core`, `godot-ffi`, `godot-macros`, `godot-bindings`, `godot-cell`, and `godot-codegen` are 0.5.6. `gdextension-api` is **0.5.1** |
| gdext features actually enabled | `api-4-7`, `lazy-function-tables`, and the default `__codegen-full` | `crates/racer-godot/Cargo.toml`. `safeguards-release-disengaged`, `safeguards-dev-balanced`, `experimental-threads`, and `double-precision` are off |

`docs/godot-48-trial.md` still says the locked crate is `godot` 0.5.5. The
lockfile is 0.5.6. That trial does not move the 4.7.2 pin; it is recorded
here only because a later phase might read the stale sentence.

SCons for the stripped engine is pinned at 4.11.1 (`tools/godot_template.py`).

## Renderer per platform

From `project.godot`:

| Platform | `rendering_method` | Notes |
| --- | --- | --- |
| Default (Linux and any platform without an override) | `gl_compatibility` | Compatibility / OpenGL |
| Android | `gl_compatibility` | Override is `renderer/rendering_method.android`, so it matches a phone exactly once |
| iOS | `mobile` | Mobile renderer, Metal. `docs/profiling-ios.md` is the same statement |

`rendering_device/fallback_to_opengl3=true`, so a Metal failure on iOS falls
back to Compatibility. 2D MSAA is 0, screen-space AA is 0, and the default
texture filter is nearest (`default_texture_filter=0`). The viewport is
180×320, stretch `canvas_items` / `keep`.

The frame itself is one runtime `R8` texture plus a `canvas_item` palette
shader in `crates/racer-godot/src/game.rs` (`PALETTE_SHADER`). There is no
`.gdshader` file.

## Export presets

`export_presets.cfg`. Every preset exports all resources except
`design/*`, `build/*`, `target/trackviz/*`, `target/screens/*`,
`target/frames/*`, and `target/.rustc_info.json`. `site/`, `docs/`, and
`tools/godot_build_profile.json` are not excluded, and the APK below contains
them. They are small (see sizes).

| Preset | Platform | What it selects |
| --- | --- | --- |
| Linux | Linux/X11 | `embed_pck=true`. No custom template |
| Android | Android | Gradle. **arm64-v8a only**. Package `com.cascadiacollections.racer`, signed, version name `0.1.0`, version code 1. `permissions/vibrate=true`. `permissions/internet` is unset. This is the preset CI exports |
| iOS | iOS | arm64. `export_project_only=true` (an Xcode project, not an IPA). Team `9L45FNA7XM`, bundle `com.cascadiacollections.racer`, min iOS 16.0, short version `0.1.0`, version `1`, `targeted_device_family=2` (iPhone and iPad). No custom template |
| Linux Shareware | Linux/X11 | Same as Linux, plus custom feature `shareware` |
| Android Shareware | Android | Same Gradle/arm64 shape as Android. Package `com.cascadiacollections.racer.shareware`, name “Racer Shareware”, feature `shareware` |
| F-Droid | Android | **Not** the stripped engine. `gradle_build/use_gradle_build=false`, `package/signed=false`, custom template `./android_release.apk` for both debug and release (that APK is not committed; F-Droid builds it). Package `com.cascadiacollections.racer.foss`, version code `1009999`, `permissions/internet=false`, arm64 only. `runnable=false` |

## Custom templates already in use

Android **release** exports already replace the official engine. The preset
does not name a `custom_template`; `tools/godot_template.py prepare-android`
(CI and `just android-template`) restores the official Gradle template and
then swaps the locked `.so` into `godot-lib.template_release.aar`. Debug
exports keep the official debug engine. `STRIPPED_ENGINE` was empty on the
measured run, and the job passed `--require` because it was a push to
`main`, so a missing lock would have failed the build. The log line was
`stripped engine, 22913264 bytes`.

Lock (`tools/godot_templates.lock.json`):

| | |
| --- | --- |
| Release | `godot-templates-4.7.2-180324282fc917f5` |
| File | `libgodot.android.template_release.arm64.so` |
| Bytes | 22,913,264 |
| sha256 | `4832f66a497c94906d02c1ad6b26e5cc3ec098951d082acf6e73228a8eda3036` |

The downloaded release asset matches that hash. GNU build-id
`435127186e0f4ef00153f5aeb06eff3b34a3fed5`.

SCons flags, from `FLAGS` in `tools/godot_template.py`, checked against
`SConstruct` at the pinned commit (not against current Godot master):

```text
platform=android swappy=no target=template_release production=yes
lto=full optimize=size_extra debug_symbols=no arch=arm64
```

`optimize=size_extra` is already the shipping choice. In that `SConstruct`,
any `optimize` that starts with `size` passes `-Os` (non-MSVC); `size_extra`
also defines `SIZE_EXTRA`. One effect confirmed in `core/typedefs.h` at this
commit: `SIZE_EXTRA` makes `_FORCE_INLINE_` a plain `inline` instead of
always-inline. Official Godot templates are not built with this profile.
Linux, iOS, and F-Droid do not use it.

`tools/godot_build_profile.json` (`type: build_profile`,
`disabled_classes` empty) sets:

| Flag | Value |
| --- | --- |
| `disable_3d`, `disable_advanced_gui`, `disable_physics_2d`, `disable_physics_3d`, `disable_navigation_2d`, `disable_navigation_3d`, `disable_xr` | true |
| `vulkan`, `d3d12`, `metal`, `accesskit`, `brotli`, `minizip` | false |
| `module_*_enabled` | false for every module under Godot 4.7.2 `modules/` **except `gdscript`** |

The module list was the `modules/` directory at tag `4.7.2-stable`. `gdscript`
is the only name in that directory missing from the profile, which matches
the GDScript still in the game (`godot/platform_services.gd`,
`addons/device_power`).

At this commit, `disable_3d` forces `disable_navigation_3d`,
`disable_physics_3d`, and `disable_xr`. It does **not** force
`disable_navigation_2d`. `modules/navigation_2d` is its own server
(`GodotNavigationServer2D`), not a forwarder onto the 3D server. See
“Implications”.

One engine patch, applied only while the stripped Android library is built:
`tools/godot_patches/0001-gles3-update-2d-textures-in-place.patch`. It makes
`texture_2d_update` use `glTexSubImage2D` when the storage already matches.
Other platforms, and an Android export that falls back to the official
engine, run unpatched Godot.

`docs/godot-templates.md` records an October 2026 local measurement (stripped
APK 27,847,206 bytes, `libgodot_android.so` 22,912,848 bytes). Those are not
the numbers below. Its “No audio yet” line is also stale: the game now plays
WAV.

## Sizes

### Android release APK (CI artifact, not an AAB)

File size **32,045,508** bytes. Native libraries and `classes.dex` are stored
uncompressed (ZIP method 0), which is why the APK is close to the sum of its
parts. There is no monolithic `.pck`. Godot's Gradle export wrote loose files
under `assets/` plus `assets/assets.sparsepck`.

| Piece | Uncompressed bytes | Notes |
| --- | ---: | --- |
| APK file | 32,045,508 | The package CI publishes on the `dev` prerelease |
| `lib/arm64-v8a/libgodot_android.so` | 22,913,256 | Same GNU build-id as the lock. The copy inside the APK is 8 bytes shorter than the locked file (22,913,264) and its sha256 differs (`bbfd80824421e922e6d83d50379176108c200335a8a9501b098793e4eae80229`). Section headers moved by 8 bytes and `.shstrtab` went from `0x106` to `0x101` (638 bytes differ). Gradle packaging rewrote the ELF; it is the locked engine |
| `lib/arm64-v8a/libracer_godot.so` | 2,050,384 | ELF aarch64, `file(1)` says stripped, no `.symtab`, 71 dynamic symbols including `gdext_rust_init`. sha256 `617bd373c66d42f4902f7bf55cbfdb4507b80a20c8992ca36e4f0d07a2ae594a`. CI and the Justfile run `llvm-strip --strip-debug` before export; the packaged file has no symbol table at all |
| `lib/arm64-v8a/libc++_shared.so` | 1,374,336 | Official template runtime |
| `classes.dex` | 5,141,408 | Godot's Java side plus the device_power plugin |
| `assets/` altogether | 433,863 | Deflated in the APK (compressed size about 382 KB) |
| of which WAV `.sample` | 306,768 | 16 files. The bulk of the pack |
| of which `.ctex` | 75,450 | 30 files, including `site/` and `docs/screens/` imports |
| `assets/assets.sparsepck` | 10,972 | The only pack file. sha256 `2406d051baeed092d14153f6303150572c069c1a7060cbb4f22ff3dc7383f682` |

`libgodot_android.so` is about 71% of the APK. The Rust library is about 6%.
The resource pack is under half a megabyte.

### iOS

No iOS package was measured. Nothing in run 47477964332 is an iOS artifact,
and `ci.yml` has no iOS job. Locally this machine is Linux x86_64: no
`xcodebuild`, no Godot 4.7.2 editor, no iOS export templates. The preset's
`export_project_only=true` means a Godot export would still be an Xcode
project; signing an IPA needs the team in the preset and a Mac.

### What an AAB would have required

CI exports `build/racer.apk`, not an `.aab`. The artifact set has no AAB.
A local AAB needs Godot 4.7.2, `ANDROID_HOME`, and an NDK (`ANDROID_NDK_HOME`
or `ANDROID_NDK_LATEST_HOME`). JDK 21 is installed. The SDK and NDK variables
are unset and `godot` is not on `PATH`.

## Rust library size (host, cargo-bloat equivalent)

`cargo-bloat` 0.12.1 cannot report this crate. The library target is
`crate-type = ["cdylib", "rlib"]`, and 0.12.1 only accepts the build when the
last artifact is a bin, dylib, or cdylib. Cargo emits the rlib last, and the
tool stops with `only 'bin', 'dylib' and 'cdylib' crate types are supported`
after a successful release build.

The Android NDK is not installed, and the APK's `libracer_godot.so` has no
symbol table, so per-function sizes cannot be read from the shipping file.
The numbers below are the **host** release cdylib, same workspace
`[profile.release]`, target `x86_64-unknown-linux-gnu`:

`/tmp/racer-bloat/release/libracer_godot.so` (not committed)

| | Bytes |
| --- | ---: |
| File | 7,651,832 |
| `.text` | 1,455,365 |
| `.rodata` | 118,964 |
| `.eh_frame` | 121,148 |
| DWARF (`.debug_info`, `.debug_str`, `.debug_line`, `.debug_ranges`, `.debug_abbrev`, `.debug_aranges`) | 4,151,911 |

The file is large because DWARF is still in it (`debug = false` is the
Cargo release default, and this profile does not override it; the debug
sections that did get linked are from the prebuilt standard library, whose
compile units name `library/std`). The Android recipe strips before
packaging, so this 7.6 MB is not the APK's 2.05 MB library. Do not subtract
one from the other: one is x86_64 with DWARF, the other is aarch64 without a
symbol table.

Method: `nm -S --size-sort --radix=d` on `.text` symbols (`T`/`t`), names
through `rustfilt` 0.2.2. 2,426 text symbols cover 1,445,913 bytes (99.4% of
`.text`). Crate groups are the crate named at the start of the demangled
symbol. That is a rougher split than cargo-bloat's rlib matching, and
cargo-bloat's own docs call crate numbers guesswork.

### Top 20 functions

Percent is of the 1,455,365-byte `.text`.

| # | Bytes | % of .text | Symbol |
| ---: | ---: | ---: | --- |
| 1 | 37,302 | 2.56 | `racer_godot::editor::draw::frame` |
| 2 | 30,008 | 2.06 | `racer_godot::screens::frame` |
| 3 | 20,205 | 1.39 | `<racer_godot::app::Game>::tick` |
| 4 | 18,233 | 1.25 | `racer_godot::render::road` |
| 5 | 17,987 | 1.24 | `Racer::ready` (`INode2D`) |
| 6 | 17,770 | 1.22 | `godot_ffi` `BuiltinLifecycleTable::load` |
| 7 | 15,643 | 1.07 | `std::backtrace_rs::symbolize::gimli::Cache::with_global` |
| 8 | 15,622 | 1.07 | `godot_ffi::initialize` |
| 9 | 12,950 | 0.89 | `std::backtrace_rs::symbolize::gimli::Context::new` |
| 10 | 12,799 | 0.88 | `Racer::process` (`INode2D`) |
| 11 | 12,015 | 0.83 | `racer_godot::editor::Editor::act` |
| 12 | 11,720 | 0.81 | `racer_godot::sprites::solid::render` |
| 13 | 10,970 | 0.75 | `racer_godot::editor::model::Draft::apply` |
| 14 | 10,736 | 0.74 | `godot_core` `Variant` `Debug` |
| 15 | 10,408 | 0.72 | `racer_sim::gen::grammar::lay_out` |
| 16 | 10,177 | 0.70 | `racer_godot::game::Racer::apply` |
| 17 | 10,028 | 0.69 | `quicksort::<racer_sim::upgrade::Loadout>` |
| 18 | 9,823 | 0.67 | `godot_ffi` `UtilityFunctionTable::load` |
| 19 | 9,163 | 0.63 | `gimli` `Unit::new` |
| 20 | 9,073 | 0.62 | `godot_core::registry::class::auto_register_classes` |

No single function is large. The biggest is the in-game track editor's
software raster, then the HUD/screens raster, then one sim tick of `Game`.
The gdext table loaders are startup, from `lazy-function-tables`, not a
per-frame cost.

### Crate split of named `.text` symbols

| Crate | Bytes | % of .text |
| --- | ---: | ---: |
| `racer_godot` | 478,195 | 32.9 |
| `core` | 226,431 | 15.6 |
| `godot_core` | 205,767 | 14.1 |
| `racer_sim` | 150,998 | 10.4 |
| `std` | 128,870 | 8.9 |
| `godot_ffi` | 61,314 | 4.2 |
| `alloc` | 52,051 | 3.6 |
| `gimli` | 36,509 | 2.5 |
| `rustc_demangle` | 20,539 | 1.4 |
| `addr2line` | 11,542 | 0.8 |
| `miniz_oxide` | 10,229 | 0.7 |
| `godot_cell` | 1,937 | 0.1 |

`gimli` + `addr2line` + `rustc_demangle` + `miniz_oxide` + `adler2` are about
80 KB (5.5% of `.text`), and the two `std::backtrace_rs` functions in the
top 20 are another 29 KB. That is the unwind/symbolizer stack a
`panic = "abort"` build could drop. It is a modest slice of `.text`. The
game and gdext are the rest of the top of the list.

## Feature inventory

Searched `*.rs`, `*.gd`, `*.tscn`, and `project.godot`. The scene tree is
`godot/main.tscn`: a `Node2D` running `platform_services.gd`, and a child
`Racer` node. `addons/device_power` is `Node`, `RefCounted`, and editor-only
plugin scripts. Rust `Button` in `touch.rs` is a screen rectangle, not a
Godot `Button`. `DecorKind::Tree` in `render.rs` is a roadside sprite, not
Godot's `Tree` control.

The class list the stripped engine is checked against is
`crates/racer-godot/src/engine_classes.rs` (`REQUIRED`). It includes
`Node2D`, `CanvasLayer`, `Label`, `Image`, `ImageTexture`, `RenderingServer`,
`Shader`, `ShaderMaterial`, `AudioStream`, `AudioStreamPlayer`,
`AudioStreamWAV`, `GDScript`, input events, and the scene/window types. It
includes no 3D class, no physics body, no navigation class, and no
networking class.

| Question | Verdict |
| --- | --- |
| 3D nodes (`Node3D`, `MeshInstance`, `Camera3D`, CSG, GridMap, …) | None. `disable_3d` matches the game. The stripped Android engine already ships with it |
| 2D navigation (`NavigationRegion2D`, `NavigationAgent2D`, `NavigationServer2D`) | None. 3D navigation is also unused. The profile disables both. On **this** Godot, 2D navigation does not require 3D; see Implications |
| 2D physics (`CharacterBody`, `RigidBody`, `Area2D`, `CollisionShape`, physics servers) | None in scenes, scripts, or Rust. `racer-sim` does its own collisions. `disable_physics_2d` / `disable_physics_3d` match the game and are already on |
| Advanced GUI (`Tree`, `TextEdit`, `ItemList`, `GraphEdit`, `FileDialog`, `PopupMenu`, and the rest of the 4.7 list below) | None. `disable_advanced_gui` matches the game and is already on |
| `Label` | Used, and only for the debug perf overlay (`perf.rs`). `Label` is not in the 4.7 `disable_advanced_gui` list. The overlay is `debug_assertions` only, so release builds do not construct it. `REQUIRED` still checks that the class exists at startup |
| Networking (`HTTPRequest`, `HTTPClient`, multiplayer, ENet, WebSocket, WebRTC) | None. Those modules are already disabled. F-Droid sets `permissions/internet=false`. The store Android presets leave `permissions/internet` unset |
| Audio | WAV only (`art/audio/*.wav`, `AudioStreamWAV`). Core audio stays. `ogg`, `vorbis`, `mp3`, and `theora` are already disabled |
| Modules still enabled in the stripped profile | `gdscript`, plus whatever is core rather than a module (2D scene, WAV, PNG, the audio server) |

Godot 4.7's [Optimizing a build for size](https://docs.godotengine.org/en/4.7/engine_details/development/compiling/optimizing_for_size.html)
lists everything `disable_advanced_gui` removes:

`AcceptDialog`, `CharFXTransform`, `CodeEdit`, `CodeHighlighter`,
`ColorPicker`, `ColorPickerButton`, `ConfirmationDialog`, `FileDialog`,
`FoldableContainer`, `FoldableGroup`, `GraphEdit`, `GraphElement`,
`GraphFrame`, `GraphNode`, `HSplitContainer`, `MenuBar`, `MenuButton`,
`OptionButton`, `PopupMenu`, `RichTextEffect`, `RichTextLabel`, `SpinBox`,
`SplitContainer`, `SubViewportContainer`, `SyntaxHighlighter`, `TextEdit`,
`Tree`, `TreeItem`, `VSplitContainer`.

None of those names appear as Godot types in this tree. `PopupMenu` is
called out in that doc as also disabling popups on classes that stay, such
as `LineEdit`. The game does not use those either.

The same page says that turning off `module_text_server_adv` without turning
on `module_text_server_fb` leaves no text server, so Godot draws no text.
The profile disables **both**. `docs/godot-templates.md` says Godot falls
back to a built-in dummy text server. Release gameplay text is the bitmap
font in `font.rs`, not a Godot `Label`. The debug overlay's `Label` is
absent from release builds, and debug exports use the official engine, which
has a text server.

## Perf overlay, benchmarks, release profile, panics

### Overlay and benchmarks that already exist

| What | Where | In a release export? |
| --- | --- | --- |
| Perf overlay (`Hud`) | `crates/racer-godot/src/perf.rs`. Frame time mean/p95/p99 over 240 frames, Godot `Performance` monitors, thermal state and memory headroom on iOS. Shown from launch on a phone debug build; `--racer-perf` on desktop | No. The HUD is `debug_assertions` only. `docs/profiling-ios.md` says the same |
| Soak bench | `--racer-bench`, optional `--racer-bench-seconds` (default 300). Demo bot, seed `20261004` (`perf::BENCH_SEED`), fixed fork picks, CSV under `user://bench/`, then quit. Works in any build | Yes, the flag does. There is no separate stress scene. `godot/main.tscn` is only `Node2D` + `Racer` |
| Profiling log | Cargo feature `profiling` (off unless requested). Every 2 seconds of racing: raster, upload, `process`, frame interval. `just android-profile` builds a different package, `com.cascadiacollections.racer.profile` | Only when that feature is on |
| Raster microbench | `render.rs` `raster_bench`, an ignored `cargo test`. Desktop raster microseconds, not a sim tick | No |
| Sim rate | `racer_sim::DT = 1/120` (120 Hz fixed step) | — |

There is no sim-tick benchmark (no criterion harness, no timed tick loop
checked in CI). The determinism binary times nothing; it checks hashes.

### `[profile.release]`

`Cargo.toml`, workspace root. Cargo reads profiles only from the workspace
root. Checked against the Cargo book
([Profiles](https://doc.rust-lang.org/cargo/reference/profiles.html)):

| Key | This repo | Cargo release default |
| --- | --- | --- |
| `lto` | `true`, which the book defines as fat LTO (same as `"fat"`) | `false` |
| `codegen-units` | `1` | `16` |
| `panic` | `"unwind"` (spelled out) | `"unwind"` |
| `opt-level` | unset, so the default **3** | `3`. `"s"` and `"z"` are the size settings. The book says they are not necessarily smaller |
| `strip` | unset, so `"none"` | `"none"` |
| `debug` | unset, so false | false |
| `overflow-checks` | unset, so false | false |
| `debug-assertions` | unset, so false | false |

`[profile.dev.package.racer-sim]` sets `opt-level = 2` so track generation in
tests is not a debug build. That override does not apply to release.

Android release builds then `llvm-strip --strip-debug` the cdylib
(`Justfile` `android-lib`, and the same command in `ci.yml`). The file that
landed in the APK has no symbol table.

### How gdext 0.5.6 handles panics

Read from the crates.io sources of `godot-core` 0.5.6 (the locked version),
not from later git history.

`godot_core::private::handle_panic` runs the callback inside
`std::panic::catch_unwind` and returns the payload. Library init uses
`catch_unwind` directly (`init/mod.rs`). Virtual methods go through
`handle_method_panic`, which catches so a panic does not unwind into C.
`ExtensionLibrary::on_stage_init` documents that a panic there is printed
and that GDExtension loading is not aborted.

`catch_unwind` catches an unwinding panic. With `panic = "abort"` the
process terminates instead, and those catches do not run. There is no gdext
feature that selects the strategy; it is the Cargo `panic` key. The comment
already in `Cargo.toml` matches this: unwind is what lets a Godot callback
survive a panic long enough to report it.

`engine_classes::check` panics from `on_stage_init` when a class is missing.
Under unwind, gdext prints that panic and, per the trait docs, does not
abort loading. Under abort, that same panic would kill the process.

Safeguard level, from `godot` 0.5.6's crate docs: **strict** is the dev
default, **balanced** is the release default. This package enables neither
`safeguards-dev-balanced` nor `safeguards-release-disengaged`, so release
exports are balanced. Balanced still panics on a dead object or a borrow
error. Disengaged is the feature that turns those checks off, and the crate
docs say it allows undefined behavior in safe Rust if misused.

`lazy-function-tables` is on. The crate docs say the table is not
thread-safe and cannot be combined with `experimental-threads` (which is
off). A missing class fails on first call, which is why `engine_classes`
checks up front.

## Determinism and replay tests

They exist. They were run locally with Rust 1.99.0. Nothing failed.

`cargo test -p racer-sim` (dev/test profile; `racer-sim` itself at
`opt-level` 2): **173 passed, 0 failed, 3 ignored**. The ignored tests are
`layout::bundled` `print_codes`, `print_restamped_codes`, and
`golden_runs::regenerate` (rewrites the corpus; only run by hand with a
`SIM_EPOCH` bump).

Replay and golden coverage inside that run, all passed:

- `replay::tests` — a race and a run replay from the log, the text codec,
  fork and end-of-log errors, observation not changing the reconstruction
- `layout::tests::a_custom_race_saves_as_a_v2_run_file_that_replays_exactly`
- `properties::any_race_replays_to_the_same_state` and the log codec property
- `golden_runs` — `golden_runs_reproduce`, corpus shape, epoch history,
  `sim_epoch_matches_its_digest`
- `playstats` replays saved run files, including custom layouts
- `snapshots` pins track digests

Release binary, the check CI compares across machines:

```text
cargo run --release -p racer-sim --bin determinism
```

```text
racer determinism: 200 runs (10 run seeds x 20 players)
target: x86_64
os:     linux
logged events: 431715, runs won: 196/200
replay divergences: 0
digest: 0x4e212342b9780fe7
```

Exit status 0. The same digest is in that CI run's artifacts for
`ubuntu-latest`, `macos-latest`, `windows-latest`, and `android-x86_64`.
iOS is not in the matrix. `crates/racer-sim/src/bin/determinism.rs` says iOS
joins once the game ships there. `SIM_EPOCH` is 2 (`crates/racer-sim/src/lib.rs`).

`cargo test` does not apply the profile's `panic` setting (Cargo ignores it
for tests). The `determinism` binary does, because it is an ordinary release
bin. A later `panic = "abort"` change has to re-run this binary; the unit
tests will not show it.

## Implications for Phases 1–5

These are the places the measurements disagree with the later-phase plan, or
where the lever is already the current baseline. Godot 4.7 docs and the
pinned `SConstruct` win where they disagree with the plan.

### Phase 1 — Rust release profile

Fat LTO and `codegen-units = 1` are already set. Turning them on would not
change this tree. `opt-level` is already 3 via Cargo's default. The size
knobs that are actually unset are `"s"` and `"z"`. The Cargo book says
those are not guaranteed to be smaller than 3, and a different opt-level can
change codegen enough to move the determinism digest
(`0x4e212342b9780fe7` today). Re-run the release `determinism` binary, and
CI's cross-platform compare, before treating a digest change as harmless.

`strip` is unset in Cargo. Android already runs `llvm-strip --strip-debug`,
and the APK library has no symbol table, so a Cargo `strip` is unlikely to
shrink that APK further. It would shrink an unstripped host or desktop
binary (the host cdylib above is 7.6 MB with 4.2 MB of DWARF).

`panic = "abort"` would bypass gdext 0.5.6's `catch_unwind` and kill the
process, including the missing-class panic in `on_stage_init`. The
symbolizer crates are about 80 KB of host `.text`, plus backtrace functions
inside `std`. That is real and modest. The current profile comment chose
unwind on purpose. Abort is a behavior change for crashes, not a free size
win, and it does not remove the editor/screens/road functions at the top of
the list.

### Phase 2 — custom templates and `disable_*`

The stripped Android release engine **already** uses a build profile,
`optimize=size_extra`, `lto=full`, `production=yes`, `debug_symbols=no`,
`disable_3d`, `disable_advanced_gui`, both physics switches, both navigation
switches, `disable_xr`, and every module except GDScript. The measured APK
is that engine (build-id matches the lock). Choosing `size` versus
`size_extra` is not an open Android question: `size_extra` is what ships.
Rebuilding it is a new engine, a new lock key, and the publish workflow on
`main`. This phase did not do that.

`disable_3d` is safe for this game: no 3D nodes, no navigation, no Godot
physics. It is already the Android release library.

The plan's note that 2D navigation depends on the 3D navigation system is
**not true for Godot 4.7.2**. Pinned `SConstruct`
(`ed1daf0bf001b61586d9930840f2f1394092c079`): `disable_3d` forces
`disable_navigation_3d`, `disable_physics_3d`, and `disable_xr`, and leaves
`disable_navigation_2d` alone. `modules/navigation_2d` registers
`GodotNavigationServer2D`. The 4.7 size doc's `disable_3d` section does not
say 2D navigation must go with it. So "disable 3D only if there is no
navigation" is stricter than this pin. The game uses no navigation, and the
profile disables 2D navigation anyway. Keeping that is consistent. It is not
required by `disable_3d`.

`disable_advanced_gui` is safe. None of the controls in the 4.7 list are
used. `Label` is used only by the debug overlay and is not in that list.

Two doc mismatches to carry forward, both already true of the shipping
profile:

- The 4.7 size doc says to keep `module_text_server_fb` if the advanced text
  server is off, or Godot draws no text. This profile disables both text
  servers. Release text is the Rust bitmap font. Enabling a text server
  "because the doc says so" would grow the engine without serving the
  current release game. It would matter only if a release build started
  drawing Godot text on the stripped engine.
- `docs/godot-templates.md` understates the current audio (WAV is in) and
  its October APK figure (27,847,206) is not this artifact (32,045,508). The
  engine file in that table (22,912,848) is 416 bytes under the current lock
  (22,913,264).

iOS, Linux, and F-Droid are still official templates. A Phase 2 win on those
platforms is a new template, not a retune of the Android one. iOS also uses
the Mobile renderer, so a template built with `vulkan=false` / `metal=false`
the way Android's is would not match the iOS preset without a renderer
change. F-Droid's preset points at `android_release.apk`, explicitly not
this lock.

### Phase 3 — overlay and a stress scene

The overlay and the soak bench already exist (`perf.rs`, `--racer-bench`,
`docs/profiling-ios.md`). Release builds omit the overlay. There is no
separate stress scene and no sim-tick benchmark. A new scene would be the
new work; the overlay and the 300 s demo-bot soak are the baseline to extend.
This run has no device timings to attach.

### Phase 4 — batching, MultiMesh, renderer, safeguards

The frame path is one software-rastered texture and one `canvas_item`
shader, uploaded every frame (`texture_2d_update`, patched on the stripped
Android engine). There is no `MultiMesh` and no Godot sprite batch of the
road. A MultiMesh change would be a different renderer, not a tightening of
the one that ships.

Compatibility is already the Android and desktop renderer. The open renderer
question is iOS, which is Mobile/Metal, with Compatibility one switch away
(`docs/profiling-ios.md`). That doc already says to compare with
`--racer-bench` before changing it. No such numbers were taken here.

Release safeguards are already **balanced**, the gdext 0.5.6 default.
`safeguards-release-disengaged` is the feature that would drop them, and
the crate docs require measuring first and treat it as opt-in UB.
`lazy-function-tables` stays required for the stripped engine and stays
single-threaded.

The largest functions are the software raster (`editor::draw::frame`,
`screens::frame`, `render::road`, sprite renderers), then one `Game::tick`.
Those are the per-frame costs a boundary-batching or draw-call change would
have to touch, and they are Rust, not Godot draw calls.

### Phase 5 — results doc and a 5% size budget

There is no size-budget check in `ci.yml`. The Android job prints the APK
size into the step summary and uploads `dist-android`. A 5% budget needs a
new gate and a recorded baseline. The number to budget against, until an
AAB exists, is this APK: **32,045,508** bytes, arm64 release export, stripped
engine, debug signing key, version `0.1.0-dev.166`, commit `cb12e29`.
`libgodot_android.so` at 22,913,256 bytes inside that APK is the part a
template change moves. The Rust library at 2,050,384 bytes is the part a
Cargo profile change moves. The pack is 433,863 bytes uncompressed and is
not where a 5% APK win lives.

No results document existed before this file.
