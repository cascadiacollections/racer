# The stripped Godot engine

racer draws every pixel in Rust (`crates/racer-godot`) and hands Godot one
texture a frame and the input events. The official export templates carry
the whole engine anyway: 3D, physics, navigation, XR, Vulkan, the text
shaping stack, every image and audio codec. On Android that is a 71 MB
`libgodot_android.so`, and racer's Gradle export stores it uncompressed (so
Android can map it straight from the APK), which is most of a 76 MB APK.

So the Android release APK ships a Godot engine built from the same source
tag without those parts. Everything else in the APK (the Java side, the
manifest, the device_power plugin, the resources) is the official Gradle
template of the same Godot version; only the arm64 `libgodot_android.so` in
the template's release `godot-lib` AAR is replaced.

| Release APK (arm64, 4.7.2, `release profiling`) | Official engine | Stripped engine |
| --- | ---: | ---: |
| APK | 76,048,830 B | 27,847,206 B (−63%) |
| `libgodot_android.so` (stored uncompressed) | 71,114,944 B | 22,912,848 B (−68%) |
| Installed on a Pixel 10 (`extractNativeLibs=false`) | 73 MB (`du`) | 27 MB (`du`) |

Because the Gradle template stores native libraries uncompressed and does
not extract them, the installed size tracks the APK. Measured October 18,
2026 from a local build (`just godot-template`, SCons 4.11.1, NDK
29.0.14206865, 5m47s on 16 threads). The December 2026 CI APK on current
`main` is larger (32,045,508 bytes, engine library 22,913,256 inside the
APK); that measurement is [docs/perf/baseline.md](perf/baseline.md). On the phone, a release profiling
build on the stripped engine ran DEMO at 120 fps on USB and 60 fps with
`dumpsys battery unplug`, with `Device power: backend=android_plugin`, the
engine class check passing and no engine errors in logcat.

This is Salt Line's pipeline (its `docs/godot-templates.md`), ported: the
same build profile with one more module left out, the same build recipe,
lock file, attested prerelease and startup class check.

## What is left out, and why it is safe

`tools/godot_build_profile.json` is a Godot build profile: the SCons options
it sets are applied as if passed on the command line. `tools/godot_template.py`
adds how it is compiled: `platform=android swappy=no target=template_release
production=yes lto=full optimize=size_extra debug_symbols=no`.

| Left out | Why racer does not need it |
| --- | --- |
| `disable_3d`, `disable_physics_2d/3d`, `disable_navigation_2d/3d`, `disable_xr` | The pseudo-3D road is a software raster; one `Node2D` draws one texture. `racer-sim` does its own physics. |
| `disable_advanced_gui` | No `Control` nodes; every button and HUD element is rastered in Rust. |
| `vulkan`, `d3d12`, `metal` | `rendering_method` is `gl_compatibility` everywhere (project.godot). |
| `module_text_server_*`, `module_freetype`, `module_msdfgen`, `brotli` | No Godot text is drawn (`font.rs` is a bitmap font). Godot falls back to its built-in dummy text server. |
| `module_webp`, `module_svg`, `jpg`, `tga`, `bmp`, `hdr`, `dds`, `ktx`, `tinyexr`, `basis_universal`, `astcenc`, `etcpak`, `bcdec`, `betsy`, `cvtt` | racer imports no image at all: its one texture is made at runtime (`Image::create_from_data`). PNG (the boot splash) is core. |
| `ogg`, `vorbis`, `mp3`, `theora`, `interactive_music` | Playback is WAV (`art/audio`, `AudioStreamWAV`), which is core. |
| `gltf`, `fbx`, `csg`, `gridmap`, `meshoptimizer`, `xatlas_unwrap`, `vhacd`, `lightmapper_rd`, `raycast`, `noise`, `visual_shader`, `navigation_*`, `godot_physics_*`, `jolt_physics`, `openxr`, `mobile_vr`, `webxr`, `camera` | 3D, physics, XR and editor-side tooling. |
| `enet`, `multiplayer`, `webrtc`, `websocket`, `upnp`, `jsonrpc`, `mbedtls`, `regex`, `zip`, `minizip` | No networking, no TLS, no regex, no zip packs. Core's own hashing still builds its few mbedtls files. |
| `objectdb_profiler`, `mono`, `accesskit`, `glslang` | Debugging, C#, screen readers. glslang is the GLSL-to-SPIR-V compiler Mobile's boot blit uses. Without it that shader is null and the splash faults in `command_bind_push_constants`, so iOS ships Compatibility like Android. |

Kept: GDScript (`godot/platform_services.gd` and the device_power addon run
on every platform), and everything in core and the 2D scene tree.

**Differences from Salt Line's profile.** One: racer also leaves out
`module_webp`. Salt Line keeps it because its sprites are imported lossless,
and Godot's lossless texture import stores WebP inside the `.ctex` (unless
`rendering/textures/lossless_compression/force_png` is set). racer imports no
textures, so nothing decodes WebP. The first imported image (a title card, a
sprite sheet) needs `module_webp` back, or `force_png` on.

**Audio.** racer plays WAV (`art/audio/*.wav` through `AudioStreamPlayer` and
`AudioStreamWAV`). Those types are core and stay whatever the profile says (a
build profile can only drop them with `disabled_classes`, which this one
leaves empty). OGG Vorbis or MP3 needs `module_ogg` + `module_vorbis` or
`module_mp3` back in the profile. Keeping the disabled audio modules identical
to Salt Line's here is deliberate: the two games then need the
same engine, apart from WebP.

**Android plugin v2 (device_power).** The Kotlin plugin is Java side and
untouched (the AAR's `classes.jar` is the official one). Its native face,
`JNISingleton`, and the fallback `JavaClassWrapper` live in
`platform/android/api`, which no profile option removes; Salt Line ships the
same addon on the same profile and reports `backend=android_plugin`. Its
`EditorExportPlugin` is editor-only and never in a template.

Also kept, deliberately: `deprecated`. SConstruct reads that option before it
applies a build profile, so a profile cannot turn it off.

Godot applies a profile's options without checking their names: an option a
future Godot renames would be silently ignored. `godot_template.py build`
checks every option in the profile against the source tree it is about to
build and refuses an unknown one.

### gdext and missing classes

`crates/racer-godot/Cargo.toml` enables gdext's `lazy-function-tables`: an
engine method is looked up on its first call instead of every method of every
class at load, which would panic on the first 3D class this engine lacks. The
costs: the table is not thread-safe, so no engine call may be made off the
main thread (`builder.rs`'s worker makes none), and a call into a removed
class would panic only when made.

That last one is covered at startup instead. `src/engine_classes.rs` lists
every engine class the game uses, and the library checks them all with
`ClassDB.class_exists` when the Scene stage initialises, failing at once with
`this Godot engine build lacks classes racer uses: ...` in `adb logcat`. A
unit test reads every `godot::classes::` path in the crate and fails if one
names a class that is not on the list. `JNISingleton` and `JavaClassWrapper`
are not on it: platform APIs register after extensions initialise, so the
`Device power: backend=android_plugin` log line is their check.

## Adding something back

1. Add the class to `REQUIRED` in `crates/racer-godot/src/engine_classes.rs`
   (the unit test insists, for anything imported from `godot::classes`).
2. Find what provides it: a module under `modules/` in the Godot source, or
   one of the `disable_*` switches (the class's source directory tells you).
3. Delete that line from `tools/godot_build_profile.json`. The profile is
   canonicalised before hashing, so formatting does not matter, but any real
   change gives a new key.
4. `just godot-template`, `python3 tools/godot_template.py lock --dir`, then
   `just android release` to try it on a phone. Restore the lock afterwards
   (`git checkout tools/godot_templates.lock.json`): a local lock is refused
   by CI.
5. Merge; the workflow publishes the build for the new key; pin it (below).

## Patches

`tools/godot_patches/*.patch` are changes to the Godot source itself,
applied in name order for the length of the build and taken off again
after it, so the source tree is the tag before and after. They are part of
the key: a new or changed patch is a new engine, staged, published and
pinned like any other ("Changing the engine"). A patch that no longer
applies fails the build.

Each patch says at its top what it does and why. There is one:

| Patch | What it does |
| --- | --- |
| `0001-gles3-update-2d-textures-in-place` | `RenderingServer.texture_2d_update()` writes into the texture's storage (`glTexSubImage2D`) instead of giving it new storage on every call (`glTexImage2D`). racer uploads its frame through that call every frame. On a Galaxy A16 the upload went from 0.400 to 0.263 ms a frame (NOTES, "The engine's upload, patched"). |

`tools/godot_patches/<platform>/*.patch` are for one platform's engine
only. `patches()` does not look in the folders, so
the Android key and the Android build never see them, and a change to one
moves only that platform's key. `scons_release(..., platform=...)` applies
them on top of the shared patches and takes them off first. Only `ios/`
exists; `build-ios` applies it, and the iOS key hashes it.

| Patch | What it does |
| --- | --- |
| `ios/0001-ios-gles-context-for-any-opengl3-driver` | `GDTOpenGLLayer` creates its GL ES context whenever the opengl3 driver runs. Godot 4.7.2 created it only when the `rendering_method` setting read `gl_compatibility`, so `--rendering-method gl_compatibility` and `rendering_device/fallback_to_opengl3` crashed on a nil context (`docs/profiling-ios.md`). |
| `ios/0002-ios-launch-arguments-per-device-model` | Info.plist `godot_cmdline_models` maps a device model (`hw.machine`) to launch arguments for that model. They go before the launch arguments, so `ios-launch`/`ios-bench` still choose the renderer. The iOS preset uses it to start Compatibility on the iPhone SE (2nd and 3rd generation); `docs/profiling-ios.md`. |

Only the stripped Android engine carries them. Every other platform, and
an Android export that falls back to the official engine, runs unpatched
Godot, so a patch must only make something faster, never change what the
game sees. A patch worth keeping is worth sending upstream; drop it here
when a Godot release has it.

## Building it

```sh
just godot-template                          # build/godot-templates/libgodot.android.template_release.arm64.so
python3 tools/godot_template.py lock --dir   # pin that local build (do not commit)
just android-template                        # official Gradle template + the pinned engine
just android release                         # release APK on it, installed
```

`godot_template.py build` clones the pinned tag into
`~/.cache/racer/godot-4.7.2-stable` (checking the commit it resolves to and
refusing a tree with changed tracked files) and runs the pinned SCons there
through uv (`uvx --from scons==4.11.1 scons`). It needs `ANDROID_HOME`;
Godot wants NDK 29.0.14206865 (`platform/android/detect.py`) and installs it
with `sdkmanager` when missing. The engine must come from the same compiler
as the official one, since both load the template's `libc++_shared.so`;
`engine` refuses one that does not.

## Choosing the engine for an export

`just android-template` unpacks `android_source.zip` and then runs
`godot_template.py engine`, which `just android-apk release` also runs
before every release export:

- It first restores the official engine into
  `android/build/libs/release/godot-lib.template_release.aar`, so switching
  back never keeps a stale stripped library.
- If `tools/godot_templates.lock.json` pins an engine for the current key,
  or for an older key that differs only in the build code (`lock_state`
  "recipe", with a warning; see "How CI uses it"), it takes
  `build/godot-templates/<engine>` when its sha256 matches the lock, else
  downloads the pinned release with `gh` and checks the sha256; any
  mismatch or download failure is an error.
- If the lock is for other engine inputs (the profile, patches, flags or
  Godot changed and nobody has pinned the new build) or pins nothing, it
  keeps the official engine and prints a banner warning. `--require` makes
  that an error.
- `STRIPPED_ENGINE=off` forces the official engine, with the same warning.

Debug exports always use the official debug engine (`godot-lib.template_debug`);
only release templates are built.

## How CI uses it

1. **Key.** `godot_template.py key` hashes two things:
   - the **engine inputs** (`engine_inputs`): the Godot tag and commit, the
     pinned SCons version, the SCons flags, the patches and the build
     profile;
   - the **recipe** (`recipe_digest`): the source of the script's build
     functions (`RECIPE`).

   Workflow files are deliberately left out: Salt Line's key included its
   workflow, so a routine action-pin bump moved the key, CI fell back to the
   official engine and a 71 MB engine shipped without anyone noticing. Here
   the workflow only calls `godot_template.py build`; what it builds is
   decided by the hashed inputs.
2. **Tracks.** There is always the `current` track: the constants at the
   top of `tools/godot_template.py` (`GODOT_VERSION`, `GODOT_COMMIT`,
   `TEMPLATES_SHA512`), the profile and `tools/godot_patches/`. When `NEXT`
   in that file is set, there is also a `next` track: another Godot
   version, profile or patch directory, staged so it can be built and
   attested on `main` while exports keep using `current` ("Changing the
   engine"). `godot_template.py plan android` and `plan ios` list what the
   workflow builds for each track.
3. **Build and publish.** `.github/workflows/godot-templates.yml` runs when
   one of those inputs changes on `main` or in a pull request, or by hand.
   It builds each track
   whose `godot-templates-<version>-<key>` release does not exist yet
   (Android arm64) in a job with a read-only token. Only on `main`, a
   separate job (with write, OIDC and attestation permissions, and no build
   code) attests each file's provenance and publishes it as that
   prerelease. A published key is never rebuilt or overwritten. The iOS
   job does the same for each track's iOS key (below the Android jobs in
   the workflow).
4. **Pin it.** `python3 tools/godot_template.py lock --release` downloads the
   current track's published file, runs `gh attestation verify` on it
   (signer `cascadiacollections/racer/.github/workflows/godot-templates.yml`,
   source ref `refs/heads/main`), and writes the lock: the release, the
   sha256, the key and the engine inputs. `lock --ios` does the same for
   the iOS zip. When the current track's key or iOS key is published but
   not pinned (`needs-repin`), the workflow's `repin` job
   runs those commands on that commit and pushes the lock as a
   `godot-templates/pin-<sha>` branch; the job summary links the pull
   request to open from it (the run's own token cannot open one that runs
   CI). To try a pinned engine on a phone: `just android-template`, `just
   android release`.
5. **Check.** The `ci.yml` hygiene job runs `godot_template.py check`:
   - a lock for the current key passes;
   - a lock whose key moved only because the recipe did, and whose
     `inputs` equal the current engine inputs, is a warning: the engine it
     names was built, attested and pinned from exactly this Godot source,
     profile, flags and patches by the previous recipe, so exports keep
     using it until the re-pin lands;
   - a lock for other inputs, or that pins nothing, is a warning
     annotation on every run, and exports fall back to the official engine;
   - a lock written from a local build fails.
6. **Export.** The `ci.yml` `android` job runs `godot_template.py
   prepare-android` after installing the templates, with `--require` on
   pushes to main (the builds `dev release` publishes), and honours a
   `vars.STRIPPED_ENGINE` off switch as Salt Line's `ci.yml` does.
   `--require` accepts the "recipe" state; it refuses only the fallback.

## Changing the engine

A Godot bump, a profile change or a patch is done in two pull requests, and
each is green before it merges (no official-engine fallback, so the size
budget holds):

1. **Stage** (pull request 1). Set `NEXT` in `tools/godot_template.py` to a
   `Track` named `next` (the comment above `NEXT` shows the fields), and
   put what it changes in new files: `tools/godot_build_profile.next.json`
   for a profile, `tools/godot_patches.next/` (a copy of
   `tools/godot_patches/`, with `ios/`) for patches; the workflow watches
   both names. The current track and the lock are untouched, so exports
   use exactly the engine they used before. The workflow runs on this pull
   request and builds the next Android engine and iOS zip (never
   publishing), so a profile option the new Godot does not know or a patch
   that no longer applies fails here, not on `main`.
2. **Publish** (automatic). On `main`, the workflow builds, attests and
   publishes `godot-templates-<next version>-<next key>` and
   `godot-templates-ios-<next version>-<next ios key>`.
3. **Promote** (pull request 2). Move the next track into the current one:
   `GODOT_VERSION`, `GODOT_COMMIT` and `TEMPLATES_SHA512` take `NEXT`'s
   values, the next profile or patch directory replaces the shared one
   (`git mv`), and `NEXT = None`. Do not change the recipe in the same pull
   request (this file's build functions, and the iOS build functions
   `ios_key` lists): the keys must stay the ones the builds were published
   under. Their docstrings and comments are not hashed, so prose that names
   the version can change. Then run `python3 tools/godot_template.py
   lock --release` and `lock --ios`; both check the attestation from
   `main`. In the same pull request, everything else that names the version
   moves too: `GODOT_VERSION` in `ci.yml`, the editor and templates,
   `project.godot`, F-Droid metadata, the docs, and the trial for that
   version (`godot_48_trial.py self-test` in CI insists the stable pin is
   4.7.2, so retire it in this pull request). The tests read versions and hashes from the lock and the tool,
   so they need no edit. The `android` job exports on the promoted engine,
   so the size budget is checked against it before merge, and its
   `dist-android` artifact is the APK to try on devices.

   If a recipe change lands on `main` between the two pull requests, both
   tracks get new keys and are published again. Rebase pull request 2 and
   lock again; if it merged with the older key, it still passes (`lock_state`
   "recipe"), and the lock push makes `repin` push a branch for the new key.

A **recipe change** (an edit to a build function) needs no staging: it
moves the key but not the engine inputs, so its pull request and `main`
keep exporting the pinned engine. `main` then publishes the new key, and
the `repin` job pushes a pin branch. That grace is Android's only: when the
edit also moves the iOS key (`ios_key` lists its functions), `prepare-ios
--require` (`just testflight`) fails until `main` publishes the new iOS zip
and its pin branch merges.

Changing the current track in place still works, the old way: release
exports fall back to the official engine, with the warning, until a lock
pull request lands, and `main` fails `--require`.

### Bumping Godot

1. Stage the new version as `NEXT` (above): `version` as the tag spells it
   (`4.8` for `4.8-stable`), `commit` (`git ls-remote
   https://github.com/godotengine/godot 'refs/tags/<version>-stable*'`; take
   the `^{}` line if the tag is annotated), and `templates_sha512` (of
   `Godot_v<version>-stable_export_templates.tpz`, from the release's
   `SHA512-SUMS.txt`).
2. New modules default to enabled; check the new version's `modules/` list
   and `SConstruct` options for anything worth adding to the next profile.
   Rebase each patch onto the new tag in `tools/godot_patches.next/`, or
   drop one the new version has taken.
3. Merge, let `main` publish it, then promote it.

Trying the 4.8 beta 3 editor without moving `GODOT_VERSION` is
[docs/godot-48-trial.md](godot-48-trial.md). That path does not rewrite this
pin or `tools/godot_templates.lock.json`.
