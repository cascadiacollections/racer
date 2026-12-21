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

`--check` confirms Xcode, Godot 4.8, the team id, the What to Test notes, and which iOS template the export will use. It does not build and it does not contact Apple. The default command creates a signed release archive under `build/testflight/<UTC build number>/`. `--upload` additionally sends it to App Store Connect with `testFlightInternalTestingOnly=true`, so it is limited to internal testers. On a Mac that is signed into Xcode and has no API key in the environment, xcodebuild uploads the archive itself. When `APP_STORE_CONNECT_API_KEY_ID`, `APP_STORE_CONNECT_ISSUER_ID`, and `APP_STORE_CONNECT_API_KEY_PATH` are set, the export writes an `.ipa` (`destination=export`) and `xcrun altool --upload-app` sends it. After that upload succeeds, `tools/testflight.py` polls App Store Connect for the new build and writes `ios/WhatToTest.en-US.txt` to the en-US What to Test field. `destination=upload` ignores that API key on a CI runner and asks for a signed-in Apple ID. Build numbers use UTC days since 2020, hour, and minute, fitting Apple’s four/two/two digit limits. Allow a minute between builds or use `--build-number` to provide a higher value. After Apple processes the upload, install through TestFlight using the Apple Account in your internal group. Builds expire after 90 days.

GitHub Actions runs the same command on a push to `main` and when someone dispatches [`.github/workflows/testflight.yml`](../.github/workflows/testflight.yml). A push uploads an internal build. A dispatch leaves `upload` false unless you opt in. With `upload` false the job still archives, and a distribution identity also exports an IPA, and neither is sent to App Store Connect. The secrets are listed under [GitHub Actions](#github-actions).

## Release template

The iOS preset's `custom_template/release` is `./build/godot-templates/ios.zip`. `just testflight` and `just ios release` run `python3 tools/godot_template.py prepare-ios --require` before exporting. That does not copy in the official engine. It fills the path from:

1. The zip whose sha256 is `ios.sha256` in `tools/godot_templates.lock.json`, when `ios.key` matches `python3 tools/godot_template.py ios-key`, from a local file or from `ios.release`.
2. Otherwise a local `just ios-template` build.
3. Otherwise `ios.zip` on the GitHub release `godot-templates-ios-4.8-<ios-key>`, and only if `gh attestation verify` shows the godot-templates workflow on `main` built it.

The macOS job in `.github/workflows/godot-templates.yml` builds that zip. On `main`, `publish-ios` attests it and uploads the release. `python3 tools/godot_template.py lock --ios` writes the hash into the lock. Until that release exists, `just testflight` stops instead of uploading the official template. `just ios` (debug) never uses this zip. While the lock's `ios.key` is the current key and `ios.sha256` is set, the macOS job is skipped: a rebuild of the same key is not the same bytes, and the published zip is kept. A hand run can still build an artifact; it does not replace the release.

The profile is `tools/godot_build_profile.json`, the same shape as Salt Line's, with `module_webp` left out (the project icon is PNG via `force_png`). The iOS build drops the profile's `metal: false` and `rendering_device: false`, so the pinned archive still contains Metal. The project does not select it: `module_glslang` stays off, and Mobile's boot blit then has a null shader. iOS ships Compatibility (`project.godot`). `disabled_classes` is empty. GDScript stays enabled. Label, Shader, ShaderMaterial and AudioStreamWAV are not behind `disable_advanced_gui` in Godot 4.7.2, and the startup check in `engine_classes.rs` names every class the game uses.

The Rust library is still built for `aarch64-apple-ios` and `racer.gdextension` maps `ios.release` at `target/aarch64-apple-ios/release/libracer_godot.dylib`. The export refuses to continue if that framework is missing. The release build passes `profile.release.debug=true` so `dsymutil` can write a dSYM, then `strip -S -x` removes debug info from the framework that ships. The dSYM is copied into the xcarchive's `dSYMs` folder. `uploadSymbols` is already set, so App Store Connect receives it. The dSYM UUID is checked against the binary before and after strip.

Godot (4.7.2 and 4.8) writes its platform floor, `15.0`, into that framework's `Info.plist` `MinimumOSVersion`. The library is built with `IPHONEOS_DEPLOYMENT_TARGET` 16.0, the same as the app. After export, the framework plist is set to 16.0 (or higher if the binary's Mach-O min OS is higher). App Store Connect rejects a plist minimum below the binary.

## What to Test

`ios/WhatToTest.en-US.txt` is the note testers should see. The command reads it and refuses to archive when it is missing or too short. The same text is printed at the end of the archive and copied to `build/testflight/<build number>/WhatToTest.en-US.txt`. Neither `xcodebuild -exportArchive` nor `xcrun altool` sends that field with the IPA. After `xcrun altool` upload succeeds and the App Store Connect API key is configured, `tools/testflight.py` polls `GET /v1/builds` for this app, short version, and build number, then writes the notes through `betaBuildLocalizations` (`PATCH` when an `en-US` localization already exists, `POST` when it does not). The short version is `CFBundleShortVersionString` from the archived app after `xcodebuild archive`. Godot 4.8 writes `$(MARKETING_VERSION)` into the exported `Racer-Info.plist`, and that placeholder is never sent as `filter[preReleaseVersion.version]`. If the archived plist cannot be read, the iOS preset's `application/short_version` is used. Manual paste is the fallback: if the build does not appear before the poll timeout, the upload ran locally with no API key, or a post-upload App Store Connect call fails, the command prints that the upload succeeded and the notes can be pasted from `build/testflight/<build>/WhatToTest.en-US.txt` or the `what-to-test` workflow artifact.

On a Mac, Xcode manages signing and provisioning through its existing account. The archive uses `Apple Development`; export re-signs for App Store Connect. No credentials or signing keys are committed. These commands do not publish an App Store release. For quick device development, `just ios` builds, signs and installs on a connected iPhone; for frame-time profiling and the soak benchmark, see [profiling-ios.md](profiling-ios.md).

References: [Apple TestFlight](https://developer.apple.com/testflight/), [add internal testers](https://developer.apple.com/help/app-store-connect/test-a-beta-version/add-internal-testers).

Initial upload verified on October 25, 2026: build `2489.23.11`. Apple accepted the signed archive for internal TestFlight processing. Upload reported a non-blocking missing dSYM warning for the Rust GDExtension, so Rust crash reports may lack symbol names. Device installation has not yet been verified.

## GitHub Actions

`.github/workflows/testflight.yml` runs `just testflight` on `xcode-27` (Xcode 27.1, iOS 27 SDK). `macos-latest` is macOS 26 and does not have Xcode 27. A push to `main` uploads an internal build. The job also stays on `workflow_dispatch`. On a dispatch, leave `upload` false to archive and store the `.xcarchive` as the `racer-xcarchive` artifact. Set `upload` to true to pass `--upload` (internal testers, `testFlightInternalTestingOnly`). `external` passes `--external` and is ignored unless `upload` is true. `build_number` overrides `CFBundleVersion`; leave it empty for the UTC default. Concurrency is `testflight-${{ github.ref }}` with `cancel-in-progress: false`, so a second run on the same ref waits and an upload already talking to Apple is not cancelled. The signing job runs only for `refs/heads/main` or `refs/tags/v*`. A pull request runs `ios-sdk` instead: it selects the same Xcode, exports the iOS project, and builds it with signing off. It does not upload and it does not receive the organization secrets.

Pushes ignore paths that do not change the iOS app: `**/*.md` (including `NOTES.md`, which the sim golden-run test reads and the app does not), `docs/**`, `.github/**`, and license files (`LICENSE`, `**/LICENSE`, `third_party/*LICENSE*`, `site/licenses.html`). A change to game code, the Rust crates, Godot scenes and assets (`godot/`, `art/`, `addons/`), `tools/godot_templates.lock.json`, or build config (`export_presets.cfg`, `project.godot`, `Justfile`, `tools/testflight.py`) still deploys.

```sh
gh workflow run testflight.yml -R cascadiacollections/racer
gh workflow run testflight.yml -R cascadiacollections/racer -f upload=true
gh workflow run testflight.yml -R cascadiacollections/racer -f upload=true -f external=true -f build_number=2500.01.02
```

The job installs Godot 4.8 and Rust, then runs the same pipeline as a Mac: `prepare-ios --require`, the `aarch64-apple-ios` release library with debug info, the iOS export, the framework `MinimumOSVersion` fix, dSYMs, and `xcodebuild` archive. A push, or a dispatch with `upload` true, exports an `.ipa` with `destination=export` in `ExportOptions.plist` and uploads it with `xcrun altool --upload-app --type ios --apiKey --apiIssuer`. The key file is `AuthKey_<id>.p8` in `~/.appstoreconnect/private_keys/` and in `./private_keys/` next to the IPA, which is where altool looks. After that upload, the same API key polls App Store Connect and writes What to Test for `en-US`. The `what-to-test` artifact still stores `build/testflight/<build>/WhatToTest.en-US.txt` as a backup if polling times out or a post-upload App Store Connect call fails.

The runner has no Xcode account. The workflow writes the API key to `$RUNNER_TEMP/AuthKey.p8`, creates a temporary keychain, and imports the Apple Distribution certificate. `IOS_CODE_SIGN_IDENTITY` is `Apple Distribution` for that job. Xcode 26 treats automatic signing as development signing and rejects that identity on the archive, so the archive is manual: `CODE_SIGN_STYLE=Manual`, `CODE_SIGN_IDENTITY=Apple Distribution`, and the App Store profile's name. When `IOS_PROVISIONING_PROFILE_BASE64` is set, that profile is installed and its name is passed through. When it is unset, `tools/testflight.py` lists the App Store profiles for `com.cascadiacollections.racer` and leaves `include=` off that collection, because Apple drops the certificate link when the included resources are truncated. A profile whose link is missing is still installed when any of its embedded certificates matches the one in the keychain. A profile that holds only an older certificate is skipped. Xcode's profile is named `iOS Team Store Provisioning Profile: com.cascadiacollections.racer`. Its bytes are `profileContent` on that bundle-id list. `GET /v1/profiles/{id}` answers 404 for the same id, so the script installs the list content and does not download it that way. A 404 with no list content skips that profile. The script creates a profile only when none matches. The export plist uses the same profile. A local `just testflight` leaves the identity unset and still archives with automatic `Apple Development`. A cleanup step with `if: always()` deletes the keychain, the `.p12`, the `.p8`, the altool key copies, and any profile the job installed. The keychain password is a per-job random value and is discarded with the keychain. The API token and the private key are not printed.

Creating that profile needs an **Admin** team key. A key that is not Admin can download a profile that already exists and cannot create a distribution profile. Apple then answers 403, "This request is forbidden for security reasons". Create the App Store profile once in Certificates, Identifiers & Profiles for `com.cascadiacollections.racer` and this Apple Distribution certificate, or replace the API key with an Admin team key. An App Manager key can upload the build and cannot create the profile. The log keeps Apple's detail.

Add these five secrets on the **cascadiacollections** organization (Settings → Secrets and variables → Actions). The same names cover ShoutKit, Racer, and Saltline. The values stay in Actions secrets.

- `APP_STORE_CONNECT_API_KEY_ID` — Key ID of the App Store Connect API key.
- `APP_STORE_CONNECT_ISSUER_ID` — Issuer ID shown at the top of Users and Access → Integrations → App Store Connect API.
- `APP_STORE_CONNECT_API_KEY_P8` — the `.p8` downloaded when the key is created. Paste the PEM, including the BEGIN and END lines, or base64 of that file (`base64 -i AuthKey_<KEYID>.p8 | pbcopy`). Apple shows that file once.
- `APPLE_DISTRIBUTION_CERTIFICATE_P12_BASE64` — the Apple Distribution certificate and its private key, exported from Keychain Access as a `.p12`, then base64-encoded. `base64 -i Certificates.p12 | pbcopy`
- `APPLE_DISTRIBUTION_CERTIFICATE_PASSWORD` — the password set when exporting that `.p12`.

A push to `main` with any of those five empty logs a notice naming the missing organization secrets and exits 0, so the push stays green until the secrets exist. `workflow_dispatch` fails if any of the five is missing. With `upload` true that failure blocks the upload; a hand run that only archives fails too, because the runner cannot sign without the certificate.

Uploading the build needs an **App Manager** or **Admin** key. Creating the App Store profile needs an **Admin** team key. The certificate is an **Apple Distribution** certificate for team `9L45FNA7XM`: on the Mac that holds the private key, Keychain Access → My Certificates → export the certificate and its private key together as a `.p12`.

A profile from Certificates, Identifiers & Profiles is archived manually. An Xcode-managed profile is archived automatically. Optional, and not one of the five organization secrets: repository secret `IOS_PROVISIONING_PROFILE_BASE64`, base64 of an App Store `.mobileprovision` for `com.cascadiacollections.racer`. The profile has to omit `ProvisionedDevices` (that is a development profile) and its application identifier has to end with `.com.cascadiacollections.racer`. When this secret is unset, the API key downloads an existing App Store profile. Creating one needs an Admin team key. `-allowProvisioningUpdates` and the API key stay on the xcodebuild command for the export.

`IOS_TEAM` still overrides the team id in the iOS preset. The preset already names `9L45FNA7XM`, so leave `IOS_TEAM` unset unless you mean to override that team. `IOS_CODE_SIGN_IDENTITY` overrides the archive identity (`Apple Development` or `Apple Distribution`). Unset, the archive identity stays `Apple Development` and the style stays automatic. Xcode 26 rejects `CODE_SIGN_STYLE=Automatic` together with `CODE_SIGN_IDENTITY=Apple Distribution` (the exported target is signed for development). A profile created in Certificates, Identifiers & Profiles switches the archive and the export to manual signing. A profile Xcode created (`IsXcodeManaged`), including `iOS Team Store Provisioning Profile: com.cascadiacollections.racer`, stays on automatic signing: `CODE_SIGN_IDENTITY` is left unset and `-allowProvisioningUpdates` stays on the xcodebuild command. Manual signing rejects that profile.

## Public beta

Upload with `just testflight --upload --external` to allow external testing. The default upload remains internal-only. After a successful upload with an App Store Connect API key, `tools/testflight.py` writes `ios/WhatToTest.en-US.txt` to the build's **What to Test** field. Paste that file only when the command reports the fallback (poll timeout, a local upload with no API key, or a post-upload App Store Connect error). Then add the build to the **Public Beta** external group and submit it for Beta App Review. External testers can install after approval.

Public invitation: https://testflight.apple.com/join/9USbkcSq
