# Personal TestFlight testing

Bundle ID: `com.cascadiacollections.racer`. Apple team: `9L45FNA7XM`.

App Store Connect record: [Racer Dev](https://appstoreconnect.apple.com/apps/6826945227/distribution) (Apple ID `6826945227`). The **Personal Testing** internal group has automatic distribution enabled and includes the account-holder Apple Account.

Use a paid Apple Developer Program team, Xcode signed into that account in Settings > Accounts, Rust via rustup, and Godot **4.8** with matching iOS export templates. Set `GODOT_BIN` if your default Godot differs. Set `IOS_TEAM` to override the preset team.

The app record and internal group are already registered. For another Apple team, create an iOS app with the matching bundle ID and an internal group containing your App Store Connect user, with automatic distribution enabled. Complete any Apple agreements yourself and answer export compliance based on the app's actual use of encryption.

```sh
just testflight --check
just testflight
just testflight --upload
```

`--check` confirms Xcode, Godot 4.8, the team id, the What to Test notes, and which iOS template the export will use. It does not build and it does not contact Apple. The default command creates a signed release archive under `build/testflight/<UTC build number>/`. `--upload` additionally sends it to App Store Connect with `testFlightInternalTestingOnly=true`, so it is limited to internal testers. Build numbers use UTC days since 2020, hour, and minute, fitting Apple’s four/two/two digit limits. Allow a minute between builds or use `--build-number` to provide a higher value. After Apple processes the upload, install through TestFlight using the Apple Account in your internal group. Builds expire after 90 days.

GitHub Actions runs the same command when someone dispatches [`.github/workflows/testflight.yml`](../.github/workflows/testflight.yml). Only that manual dispatch starts it. `upload` defaults to false, so a dispatch archives unless you opt in. The secrets are listed under [GitHub Actions](#github-actions).

## Release template

The iOS preset's `custom_template/release` is `./build/godot-templates/ios.zip`. `just testflight` and `just ios release` run `python3 tools/godot_template.py prepare-ios --require` before exporting. That does not copy in the official engine. It fills the path from:

1. The zip whose sha256 is `ios.sha256` in `tools/godot_templates.lock.json`, when `ios.key` matches `python3 tools/godot_template.py ios-key`, from a local file or from `ios.release`.
2. Otherwise a local `just ios-template` build.
3. Otherwise `ios.zip` on the GitHub release `godot-templates-ios-4.8-<ios-key>`, and only if `gh attestation verify` shows the godot-templates workflow on `main` built it.

The macOS job in `.github/workflows/godot-templates.yml` builds that zip. On `main`, `publish-ios` attests it and uploads the release. `python3 tools/godot_template.py lock --ios` writes the hash into the lock. Until that release exists, `just testflight` stops instead of uploading the official template. `just ios` (debug) never uses this zip. While the lock's `ios.key` is the current key and `ios.sha256` is set, the macOS job is skipped: a rebuild of the same key is not the same bytes, and the published zip is kept. A hand run can still build an artifact; it does not replace the release.

The profile is `tools/godot_build_profile.json`, the same shape as Salt Line's, with `module_webp` left out (racer imports no images). The iOS build drops the profile's `metal: false` and `rendering_device: false`, so the pinned archive still contains Metal. The project does not select it: `module_glslang` stays off, and Mobile's boot blit then has a null shader. iOS ships Compatibility (`project.godot`). `disabled_classes` is empty. GDScript stays enabled. Label, Shader, ShaderMaterial and AudioStreamWAV are not behind `disable_advanced_gui` in Godot 4.7.2, and the startup check in `engine_classes.rs` names every class the game uses.

The Rust library is still built for `aarch64-apple-ios` and `racer.gdextension` maps `ios.release` at `target/aarch64-apple-ios/release/libracer_godot.dylib`. The export refuses to continue if that framework is missing. The release build passes `profile.release.debug=true` so `dsymutil` can write a dSYM, then `strip -S -x` removes debug info from the framework that ships. The dSYM is copied into the xcarchive's `dSYMs` folder. `uploadSymbols` is already set, so App Store Connect receives it. The dSYM UUID is checked against the binary before and after strip.

Godot (4.7.2 and 4.8) writes its platform floor, `15.0`, into that framework's `Info.plist` `MinimumOSVersion`. The library is built with `IPHONEOS_DEPLOYMENT_TARGET` 16.0, the same as the app. After export, the framework plist is set to 16.0 (or higher if the binary's Mach-O min OS is higher). App Store Connect rejects a plist minimum below the binary.

## What to Test

`ios/WhatToTest.en-US.txt` is the note testers should see. The command reads it and refuses to archive when it is missing or too short. `xcodebuild -exportArchive` does not send the field to App Store Connect, so after Apple finishes processing, paste that text into the build's TestFlight **What to Test** box before submitting it for Beta App Review. The same text is printed at the end of the archive and copied to `build/testflight/<build number>/WhatToTest.en-US.txt`.

On a Mac, Xcode manages signing and provisioning through its existing account. The archive uses `Apple Development`; export re-signs for App Store Connect. No credentials or signing keys are committed. These commands do not publish an App Store release. For quick device development, `just ios` builds, signs and installs on a connected iPhone; for frame-time profiling and the soak benchmark, see [profiling-ios.md](profiling-ios.md).

References: [Apple TestFlight](https://developer.apple.com/testflight/), [add internal testers](https://developer.apple.com/help/app-store-connect/test-a-beta-version/add-internal-testers).

Initial upload verified on October 25, 2026: build `2489.23.11`. Apple accepted the signed archive for internal TestFlight processing. Upload reported a non-blocking missing dSYM warning for the Rust GDExtension, so Rust crash reports may lack symbol names. Device installation has not yet been verified.

## GitHub Actions

`.github/workflows/testflight.yml` runs `just testflight` on `macos-latest`. The trigger is `workflow_dispatch` only. Leave `upload` false to archive and store the `.xcarchive` as the `racer-xcarchive` artifact. Set `upload` to true to pass `--upload` (internal testers, `testFlightInternalTestingOnly`). `external` passes `--external` and is ignored unless `upload` is true. `build_number` overrides `CFBundleVersion`; leave it empty for the UTC default. One run at a time: a second dispatch waits, so two builds do not share a minute. The job checks out the branch selected in the Actions UI.

```sh
gh workflow run testflight.yml -R cascadiacollections/racer
gh workflow run testflight.yml -R cascadiacollections/racer -f upload=true
gh workflow run testflight.yml -R cascadiacollections/racer -f upload=true -f external=true -f build_number=2500.01.02
```

The job installs Godot 4.8 and Rust, then runs the same pipeline as a Mac: `prepare-ios --require`, the `aarch64-apple-ios` release library with debug info, the iOS export, the framework `MinimumOSVersion` fix, dSYMs, `xcodebuild` archive, and, when `upload` is true, `xcodebuild -exportArchive`. What to Test is still only printed and copied next to the archive (`what-to-test` artifact). Paste it into App Store Connect after Apple finishes processing.

The runner has no Xcode account. The workflow writes the API key to `$RUNNER_TEMP/AuthKey.p8`, creates a temporary keychain, and imports the Apple Distribution certificate. `xcodebuild` gets `-authenticationKeyPath`, `-authenticationKeyID`, `-authenticationKeyIssuerID`, and the same `-allowProvisioningUpdates` a local upload uses, so it can download or create the provisioning profile. `IOS_CODE_SIGN_IDENTITY` is `Apple Distribution` for that job. A cleanup step with `if: always()` deletes the keychain, the `.p12`, the `.p8`, and any profile the job installed. The keychain password is a per-job random value and is discarded with the keychain.

Add these secrets under Settings → Secrets and variables → Actions, on the repository or the organization. The values stay in Actions secrets.

- `APP_STORE_CONNECT_API_KEY_ID` — Key ID of the App Store Connect API key.
- `APP_STORE_CONNECT_API_ISSUER_ID` — Issuer ID shown at the top of Users and Access → Integrations → App Store Connect API.
- `APP_STORE_CONNECT_API_KEY_P8_BASE64` — the `.p8` downloaded when the key is created, base64-encoded. Apple shows that file once. `base64 -i AuthKey_<KEYID>.p8 | pbcopy`
- `IOS_DISTRIBUTION_CERTIFICATE_P12_BASE64` — the Apple Distribution certificate and its private key, exported from Keychain Access as a `.p12`, then base64-encoded. `base64 -i Certificates.p12 | pbcopy`
- `IOS_DISTRIBUTION_CERTIFICATE_PASSWORD` — the password set when exporting that `.p12`.

Create the API key as **App Manager** (Admin also works) so it can manage profiles and upload a build. The certificate is an **Apple Distribution** certificate for team `9L45FNA7XM`: on the Mac that holds the private key, Keychain Access → My Certificates → export the certificate and its private key together as a `.p12`.

Optional: `IOS_PROVISIONING_PROFILE_BASE64`, base64 of an App Store `.mobileprovision` for `com.cascadiacollections.racer`. The profile has to omit `ProvisionedDevices` (that is a development profile) and its application identifier has to end with `.com.cascadiacollections.racer`. When this secret is unset, Xcode creates or downloads the profile through `-allowProvisioningUpdates` and the API key.

`IOS_TEAM` still overrides the team id in the iOS preset. The preset already names `9L45FNA7XM`, so leave `IOS_TEAM` unset unless you mean to override that team. `IOS_CODE_SIGN_IDENTITY` overrides the archive identity (`Apple Development` or `Apple Distribution`). Unset, the archive identity stays `Apple Development`.

## Public beta

Upload with `just testflight --upload --external` to allow external testing. The default upload remains internal-only. After Apple processing, paste `ios/WhatToTest.en-US.txt` into **What to Test**, add the build to the **Public Beta** external group, and submit it for Beta App Review. External testers can install after approval.

Public invitation: https://testflight.apple.com/join/9USbkcSq
