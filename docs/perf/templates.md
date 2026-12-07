# Custom export templates

Phase 2. Android release exports already ship the stripped engine described
in [godot-templates.md](../godot-templates.md): `optimize=size_extra`,
`lto=full`, `production=yes`, `debug_symbols=no`, and
`tools/godot_build_profile.json`. That profile is Godot's build-profile
JSON (`type: build_profile`). It was already in the repo. Nothing here
generates a second one for Android.

## Modules

The profile disables every module under Godot 4.7.2 `modules/` except
`gdscript`. Phase 0's inventory is why that one stays: `platform_services.gd`
and `addons/device_power` are GDScript. No other module is still enabled, so
this phase does not delete another `module_*_enabled` line. Doing so would
change `godot_template.py key` and the pinned Android library
(`4832f66a…`, build-id `435127186e0f4ef00153f5aeb06eff3b34a3fed5`) would stop
matching until a new attested build was locked. `check` would then warn and
release APKs would fall back to the official engine.

`disable_3d`, `disable_advanced_gui`, both physics switches, both navigation
switches, and `disable_xr` stay as they are. Phase 0 found no 3D nodes, no
navigation, no Godot physics, and none of the controls in the 4.7
`disable_advanced_gui` list.

## `size` versus `size_extra`

Godot 4.7.2's `SConstruct` (commit `ed1daf0`) uses `-Os` for every
`optimize` that starts with `size`. `size_extra` also defines `SIZE_EXTRA`,
which in `core/typedefs.h` makes `_FORCE_INLINE_` a plain `inline`. The
Android engine that ships is already `size_extra`. A second full engine
link, just to diff the two flags, is the same compile as a template rebuild
(the Android CI job allows 90 minutes). It was not run here.
`build-linux` and `build-ios` take `--optimize size` or `size_extra`
(default `size_extra`) for when that comparison is worth a rebuild.

## iOS

`python3 tools/godot_template.py build-ios` (or `just ios-template`) is the
from-scratch path. It needs macOS and Xcode. It is also the `build (ios
arm64)` job in `.github/workflows/godot-templates.yml`, which runs on a pull
request that changes the template inputs, and on `main`. It is not
`workflow_dispatch`-only. The job uploads `ios.zip`. It does not publish a
release.

The iOS preset's `custom_template/release` is
`./build/godot-templates/ios.zip`. Debug exports leave the custom template
empty and keep the official one. `just ios release` and `just testflight`
run `prepare-ios` first. That uses this zip when it is the pinned build or
a local `just ios-template` product, and otherwise copies in the official
4.7.2 `ios.zip` and prints a warning. The export no longer stops just
because the stripped zip was never built.

The zip is the official 4.7.2 `ios.zip` (sha512 of
`Godot_v4.7.2-stable_export_templates.tpz` pinned in the script) with
`libgodot.ios.release.xcframework/ios-arm64/libgodot.a` replaced by the
library this command compiles.

### Metal stays on

The committed profile sets `"metal": false`. Godot 4.7.2 applies
`disabled_build_options` after the command line (`SConstruct`, the
`build_profile` block), so a later `metal=yes` does not win.
`platform/ios/detect.py` defaults Metal on, so the pinned archive still
contains it. The project selects Compatibility (`project.godot`,
`docs/profiling-ios.md`): glslang stays stripped, and Mobile's boot blit
is then a null shader.
`build-ios` writes `build/godot-templates/godot_build_profile.ios.json` with
that one key removed and every other disable kept, including `vulkan=false`,
`disable_3d`, and `disable_advanced_gui`. The committed profile file is not
edited, so the Android key stays `180324282fc917f5`.

`build-ios` and `build-linux` are not in the tuple `key()` hashes. Putting
them there would orphan the pinned Android engine.

`tools/godot_templates.lock.json` still pins the Android library's sha256.
`ios.sha256` is the published `godot-templates-ios-4.7.2-<ios-key>` zip.
`just testflight` and `just ios release` pass `prepare-ios --require`, so
they use that release (or a local `just ios-template` zip) and do not copy
the official engine. While that key stays pinned, the template workflow
does not rebuild or replace it.

## Linux, for a desktop boot

`build-linux` is the same flags as Android (`platform=linuxbsd`,
`arch=x86_64`, the committed profile, so `metal=false` stays) and writes the
template binary into `build/godot-templates/`. The Linux export preset is
not pointed at it. Desktop already runs the Compatibility renderer, which
does not need Metal.

## Desktop boot, this machine

`build-linux -j 2` on this host (gcc, the packages Godot's Linux docs ask
for, uv 0.13.0, SCons 4.11.1) finished in 5 m 45 s. The binary is
`build/godot-templates/godot.linuxbsd.template_release.x86_64`,
21,775,880 bytes, sha256
`a58e3f89e213bf0d351f6a0bd9968225e45890d0bf61320d364e38f8c2fb4342`,
`file(1)` says stripped. It is not committed.

The official 4.7.2 editor (`4.7.2.stable.official.ed1daf0bf`, sha512-checked)
exported the Linux preset with that binary as `custom_template/release` for
the test only. That line is not in `export_presets.cfg`. The export is one
22 MB binary plus `libracer_godot.so`. Running it:

```text
./racer --headless -- --racer-bench --racer-bench-seconds 8
```

```text
Initialize godot-rust (API v4.7.stable.official, runtime v4.7.2.stable.custom_build, safeguards balanced)
racer-bench: starting; seed=20261004 seconds=8 renderer=gl_compatibility
racer: sim epoch 2 (0x47fb6d4a4a467568)
racer-bench: seed=20261004 seconds=8 frames=1158 frame_ms n=871 mean=6.90 p95=7.00 p99=7.06 max=7.18
```

Exit 0. No missing-class panic. This is a desktop host (x86_64), not a phone.
The frame times are headless on this machine. `size` was not built; the
binary above is `size_extra`.
