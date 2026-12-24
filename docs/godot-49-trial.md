# Godot 4.9 dev 1 trial

Godot **4.8** stays the editor, the CI export, and the stripped Android
and iOS engines. This path does not change `GODOT_VERSION`,
`project.godot`'s feature list, `racer.gdextension`'s
`compatibility_minimum`, the `api-4-7` feature, `tools/godot_template.py`,
or `tools/godot_templates.lock.json`. It does not rebuild stripped
templates.

4.9 dev 1 (23 December 2026, commit `1d0a6fe97e8e19781f4915dafa6f745f795ce73e`)
is a preview with matching export templates. It is not a migration.

The retired 4.8 trial is [docs/godot-48-trial.md](godot-48-trial.md).

## What gdext can target

The locked crate is `godot` 0.5.6 (`gdextension-api` 0.5.1).
`tools/godot_49_trial.py report` prints the features Cargo actually
resolved.

- Pregenerated API levels in this gdext release stop at `api-4-7`. There
  is no `api-4-8` or `api-4-9`.
- gdext loads only when the runtime is at least the API it was compiled
  for. The committed `api-4-7` library is the one that can run on 4.8
  and on 4.9. A library generated from a 4.9 editor would refuse to load
  on 4.8, so this trial does not switch the feature.

## Run it

```sh
just godot-49-trial
# or
python3 tools/godot_49_trial.py run
python3 tools/godot_49_trial.py run --godot-version 4.9-dev1
```

`run` downloads the official Linux editor
(`Godot_v4.9-dev1_linux.x86_64.zip`) and export templates
(`Godot_v4.9-dev1_export_templates.tpz`) from
`godotengine/godot-builds`. It checks SHA-512 against that release's
`SHA512-SUMS.txt`, then checks:

- editor `--version` (includes the build and the commit, for example
  `4.9.dev1.official.1d0a6fe97`)
- engine commit (that same 9-character prefix)
- template build key: `templates/version.txt`, the
  `GODOT_VERSION_FULL_CONFIG` string the editor uses as the
  export-templates directory name (`4.9.dev1`). The editor version must
  start with it.
- `cargo test --workspace`
- the committed `api-4-7` GDExtension (debug for the editor, release for
  the export)
- headless import (`tools/godot_headless.sh --import`)
- the audio shutdown check (`tools/check_audio_shutdown.py`)
- the ignored Linux Godot tests (`checkpoint_startup`)
- a Linux release export of this project on the official 4.9-dev1
  templates, then a short headless run of that export
- whether `tools/godot_patches/*.patch` apply to the 4.9-dev1 commit
  (recorded; a patch that needs a rebase does not fail this Linux lane)

Downloads go to `~/.cache/racer/godot-trial`. The report is
`build/godot-49-trial/report.txt`. Nothing is written into the 4.8
template directory or the stripped-engine lock.

CI runs the same `run` only on request, in the opt-in **godot-4.9-trial**
workflow (`.github/workflows/godot-4.9-trial.yml`, `workflow_dispatch`
only, Linux only):

```
gh workflow run godot-4.9-trial.yml -R cascadiacollections/racer
gh workflow run godot-4.9-trial.yml -R cascadiacollections/racer -f godot_version=4.9-dev1
```

Pull requests and pushes to main never run it, so it costs nothing until
someone dispatches it. Its `trial` job uploads `report.txt` as the
`godot-49-trial-report` artifact. In `ci.yml`,
`python3 tools/godot_49_trial.py self-test` is the blocking check: it
asserts the 4.8 pin, that the trial workflow stays dispatch-only and
Linux-only, and that the trial stays out of `ci.yml`.

## Engine patches

The stripped 4.8 engine still uses the patches in `tools/godot_patches/`.
This trial does not rebuild that engine. Against Godot 4.9-dev1
(`1d0a6fe97`):

| Patch | Status on 4.9-dev1 |
| --- | --- |
| `0001-gles3-update-2d-textures-in-place` | Applies with line offsets. 4.9-dev1 still updates a 2D texture with `glTexImage2D`. |
| `ios/0001-ios-gles-context-for-any-opengl3-driver` | Does not apply. 4.9 reads `OS::get_singleton()->get_current_rendering_method()` instead of `GLOBAL_GET("rendering/renderer/rendering_method")`. The context is still created only when that method is `gl_compatibility`. |
| `ios/0002-ios-launch-arguments-per-device-model` | Applies cleanly. |

A later 4.9 pin would rebase `ios/0001` onto the new check. This trial
does not edit the patches: they are part of the 4.8 stripped-engine key.
