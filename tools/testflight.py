#!/usr/bin/env python3
"""Build a signed iOS archive; optionally upload for TestFlight testing.

What to Test is read from ios/WhatToTest.en-US.txt. xcodebuild's upload
does not send that field to App Store Connect; the text is checked, copied
next to the archive, and printed so it can be pasted after Apple processes
the build. The release export's custom template is resolved first
(tools/godot_template.py prepare-ios): a pinned or locally built stripped
ios.zip, or the official Godot template of the pinned version with a warning.

A Mac signs with the Apple Account already in Xcode. The archive identity
is Apple Development unless IOS_CODE_SIGN_IDENTITY is set. GitHub Actions
sets it to Apple Distribution and sets APP_STORE_CONNECT_API_KEY_ID,
APP_STORE_CONNECT_ISSUER_ID, and APP_STORE_CONNECT_API_KEY_PATH.
xcodebuild then receives -authenticationKeyPath, -authenticationKeyID,
and -authenticationKeyIssuerID next to the -allowProvisioningUpdates a
local upload already passes. With those variables unset, signing is unchanged.

`just testflight --upload` with those variables unset keeps
destination=upload, and xcodebuild sends the archive with the Apple Account
in Xcode. When the API key is set, destination=upload ignores the key on a
CI runner and asks for a signed-in Apple ID. The export then uses
destination=export, and `xcrun altool --upload-app` sends the IPA. altool
reads AuthKey_<id>.p8 from ~/.appstoreconnect/private_keys or ./private_keys.
"""
import argparse
import base64
import datetime
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys

import godot_template

ROOT = Path(__file__).resolve().parent.parent
APP = "Racer"
CRATE = "racer-godot"
LIB = "libracer_godot"
BUNDLE = "com.cascadiacollections.racer"
# export_presets.cfg application/min_ios_version, and Justfile ios_min.
IOS_MIN = "16.0"
IOS_TARGET = "aarch64-apple-ios"
WHAT_TO_TEST = ROOT / "ios" / "WhatToTest.en-US.txt"
# App Store Connect rejects a longer What to Test field.
WHAT_TO_TEST_MAX = 4000

def run(*args, **kwargs):
    kwargs.setdefault("cwd", ROOT)
    kwargs.setdefault("check", True)
    subprocess.run([str(arg) for arg in args], **kwargs)


def read_what_to_test() -> str:
    """The TestFlight What to Test text. Empty or overlong notes fail the build."""
    try:
        rel = WHAT_TO_TEST.relative_to(ROOT)
    except ValueError:
        rel = WHAT_TO_TEST
    if not WHAT_TO_TEST.is_file():
        raise SystemExit(f"error: missing TestFlight What to Test notes: {rel}")
    text = WHAT_TO_TEST.read_text(encoding="utf-8").strip()
    if len(text) < 80:
        raise SystemExit(f"error: {rel} is too short to show testers what to try")
    if len(text) > WHAT_TO_TEST_MAX:
        raise SystemExit(
            f"error: {rel} is {len(text)} characters; Apple allows {WHAT_TO_TEST_MAX}"
        )
    return text


def prepare_ios_template(dry_run: bool) -> None:
    # --require: a TestFlight build does not ship the official iOS engine
    # when the stripped zip is missing.
    args = ["python3", "tools/godot_template.py", "prepare-ios", "--require"]
    if dry_run:
        args.append("--dry-run")
    run(*args)


# Mach-O 64-bit, little endian. LC_BUILD_VERSION is the iOS min OS rustc records
# from IPHONEOS_DEPLOYMENT_TARGET.
_MH_MAGIC_64 = 0xFEEDFACF
_LC_BUILD_VERSION = 0x32
_LC_VERSION_MIN_IPHONEOS = 0x25


def parse_os_version(text: str) -> tuple[int, int, int]:
    parts = text.split(".")
    if not 1 <= len(parts) <= 3:
        raise ValueError(f"not an OS version: {text!r}")
    numbers = tuple(int(part) for part in parts)
    if any(part < 0 for part in numbers):
        raise ValueError(f"not an OS version: {text!r}")
    major, minor, patch = (numbers + (0, 0))[:3]
    return major, minor, patch


def format_os_version(version: tuple[int, int, int]) -> str:
    major, minor, patch = version
    if patch:
        return f"{major}.{minor}.{patch}"
    return f"{major}.{minor}"


def _decode_os_version(packed: int) -> tuple[int, int, int]:
    return (packed >> 16) & 0xFFFF, (packed >> 8) & 0xFF, packed & 0xFF


_LC_UUID = 0x1B


def _load_commands(data: bytes):
    """(cmd, payload) for a thin little-endian 64-bit Mach-O. Payload excludes cmd and cmdsize."""
    if len(data) < 32 or int.from_bytes(data[0:4], "little") != _MH_MAGIC_64:
        return
    ncmds = int.from_bytes(data[16:20], "little")
    sizeofcmds = int.from_bytes(data[20:24], "little")
    offset = 32
    end = min(len(data), 32 + sizeofcmds)
    for _ in range(ncmds):
        if offset + 8 > end:
            return
        cmd = int.from_bytes(data[offset : offset + 4], "little")
        cmdsize = int.from_bytes(data[offset + 4 : offset + 8], "little")
        if cmdsize < 8 or offset + cmdsize > len(data):
            return
        yield cmd, data[offset + 8 : offset + cmdsize]
        offset += cmdsize


def macho_uuid(path: Path) -> str | None:
    """LC_UUID of a thin arm64 Mach-O, as 32 lowercase hex digits."""
    data = path.read_bytes()
    for cmd, payload in _load_commands(data):
        if cmd == _LC_UUID and len(payload) >= 16:
            return payload[:16].hex()
    return None


def macho_min_os(path: Path) -> tuple[int, int, int] | None:
    """Minimum iOS version of a thin little-endian 64-bit Mach-O, if present.

    rustc records IPHONEOS_DEPLOYMENT_TARGET in LC_BUILD_VERSION. Older
    toolchains used LC_VERSION_MIN_IPHONEOS. The higher of the two is what
    App Store Connect compares to the framework plist.
    """
    data = path.read_bytes()
    if len(data) < 32 or int.from_bytes(data[0:4], "little") != _MH_MAGIC_64:
        return None
    ncmds = int.from_bytes(data[16:20], "little")
    sizeofcmds = int.from_bytes(data[20:24], "little")
    offset = 32
    end = min(len(data), 32 + sizeofcmds)
    found: tuple[int, int, int] | None = None
    for _ in range(ncmds):
        if offset + 8 > end:
            return found
        cmd = int.from_bytes(data[offset : offset + 4], "little")
        cmdsize = int.from_bytes(data[offset + 4 : offset + 8], "little")
        if cmdsize < 8 or offset + cmdsize > len(data):
            return found
        version: tuple[int, int, int] | None = None
        if cmd == _LC_BUILD_VERSION and cmdsize >= 24:
            version = _decode_os_version(int.from_bytes(data[offset + 12 : offset + 16], "little"))
        elif cmd == _LC_VERSION_MIN_IPHONEOS and cmdsize >= 16:
            version = _decode_os_version(int.from_bytes(data[offset + 8 : offset + 12], "little"))
        if version is not None and (found is None or version > found):
            found = version
        offset += cmdsize
    return found


def framework_binary(framework: Path) -> Path | None:
    for name in (LIB, f"{LIB}.dylib"):
        path = framework / name
        if path.is_file():
            return path
    return None


def align_rust_framework(project: Path, minimum: str = IOS_MIN) -> str:
    """Set the gdext framework's MinimumOSVersion to the OS the binary needs.

    Godot (4.7.2 and 4.8) stamps its platform floor (15.0) into the framework plist
    (`get_minimum_deployment_target`). The Rust library is built for the
    app's deployment target. App Store Connect rejects a plist minimum
    lower than the Mach-O min OS. Returns the version written.
    """
    floor = parse_os_version(minimum)
    frameworks = sorted(project.rglob(f"{LIB}.framework"))
    if not frameworks:
        raise RuntimeError(f"no {LIB}.framework under {project}")
    written = format_os_version(floor)
    for framework in frameworks:
        required = floor
        binary = framework_binary(framework)
        if binary is not None:
            minos = macho_min_os(binary)
            if minos is not None and minos > required:
                required = minos
        version = format_os_version(required)
        written = version
        plist_path = framework / "Info.plist"
        if not plist_path.is_file():
            raise RuntimeError(f"missing {plist_path}")
        with plist_path.open("rb") as handle:
            metadata = plistlib.load(handle)
        previous = metadata.get("MinimumOSVersion")
        metadata["MinimumOSVersion"] = version
        with plist_path.open("wb") as handle:
            plistlib.dump(metadata, handle, fmt=plistlib.FMT_XML)
        print(f"{plist_path}: MinimumOSVersion {previous} -> {version}", flush=True)
    if parse_os_version(written) > floor:
        print(
            f"warning: {LIB} was built for iOS {written}, above the app "
            f"deployment target {format_os_version(floor)}",
            file=sys.stderr,
        )
    return written


def _dsymutil(binary: Path, dsym: Path) -> None:
    if dsym.exists():
        shutil.rmtree(dsym)
    subprocess.run(["dsymutil", str(binary), "-o", str(dsym)], check=True)


def _strip_binary(binary: Path) -> None:
    # -S drops debug info, -x drops local symbols. Global exports stay, and
    # LC_UUID is not a symbol, so the dSYM still matches.
    subprocess.run(["strip", "-S", "-x", str(binary)], check=True)


def _dwarf_binary(dsym: Path, name: str) -> Path:
    return dsym / "Contents" / "Resources" / "DWARF" / name


def symbolicate_export(project: Path, dest: Path, *, dsymutil=None, strip=None) -> list[Path]:
    """Write a dSYM for each gdext framework, then strip the shipped binary.

    Release cargo is built with debug info so dsymutil has symbols to copy.
    The framework that lands in the app is stripped. The dSYM's UUID has to
    match the binary before and after strip, or crash reports will not.
    """
    if dsymutil is None:
        dsymutil = _dsymutil
    if strip is None:
        strip = _strip_binary
    frameworks = sorted(project.rglob(f"{LIB}.framework"))
    if not frameworks:
        raise RuntimeError(f"no {LIB}.framework under {project}")
    dest.mkdir(parents=True, exist_ok=True)
    written: list[Path] = []
    for framework in frameworks:
        binary = framework_binary(framework)
        if binary is None:
            raise RuntimeError(f"{framework} has no {LIB} binary")
        before = macho_uuid(binary)
        if before is None:
            raise RuntimeError(f"{binary} has no LC_UUID")
        dsym = dest / f"{framework.name}.dSYM"
        dsymutil(binary, dsym)
        dwarf = _dwarf_binary(dsym, binary.name)
        if macho_uuid(dwarf) != before:
            raise RuntimeError(f"dSYM UUID does not match {binary} ({before})")
        strip(binary)
        if macho_uuid(binary) != before:
            raise RuntimeError(f"strip changed the UUID of {binary}")
        print(f"{binary}: stripped; dSYM {dsym} UUID {before}", flush=True)
        written.append(dsym)
    return written


def install_dsyms(archive: Path, dsyms: list[Path]) -> None:
    """Put dSYMs where xcodebuild -exportArchive looks when uploadSymbols is set."""
    root = archive / "dSYMs"
    root.mkdir(parents=True, exist_ok=True)
    for dsym in dsyms:
        target = root / dsym.name
        if target.exists():
            shutil.rmtree(target)
        shutil.copytree(dsym, target)
        print(f"archive dSYM: {target}", flush=True)

def default_build_number():
    now = datetime.datetime.now(datetime.timezone.utc)
    days = (now.date() - datetime.date(2020, 1, 1)).days
    return f"{days}.{now.hour}.{now.minute}"


# Local archives use the development certificate Xcode already has. CI imports
# an Apple Distribution certificate and sets IOS_CODE_SIGN_IDENTITY. Export
# re-signs for App Store Connect in either case. Godot's exported project sets
# CODE_SIGN_IDENTITY to iPhone Developer, including the iphoneos SDK variant.
# Overriding only the base identity to Apple Distribution makes Xcode 26 report
# that the target is automatically signed for development while a distribution
# identity was specified by hand. The SDK-specific setting has to name the
# same identity. CODE_SIGN_IDENTITY=- is ad hoc signing, which the iOS 26 SDK
# refuses.
CODE_SIGN_IDENTITIES = ("Apple Development", "Apple Distribution")
DEFAULT_CODE_SIGN_IDENTITY = "Apple Development"
_API_KEY_ID = re.compile(r"[A-Za-z0-9]{10}")
_ISSUER_ID = re.compile(r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}")
_PROFILE_UUID = re.compile(r"[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12}")
# A .p8 is about 300 bytes. A .p12 or a profile is larger, still far under this.
_MAX_SECRET_BYTES = 1024 * 1024
_PROFILES_DIR = Path.home() / "Library" / "MobileDevice" / "Provisioning Profiles"


def code_sign_identity() -> str:
    """CODE_SIGN_IDENTITY for the archive. Unset stays Apple Development."""
    identity = os.environ.get("IOS_CODE_SIGN_IDENTITY", "").strip()
    if not identity:
        return DEFAULT_CODE_SIGN_IDENTITY
    if identity not in CODE_SIGN_IDENTITIES:
        allowed = " or ".join(repr(item) for item in CODE_SIGN_IDENTITIES)
        raise SystemExit(f"error: IOS_CODE_SIGN_IDENTITY must be {allowed}")
    return identity


def app_store_connect_auth_flags() -> list[str]:
    """xcodebuild -authenticationKey* flags when the API key is configured.

    Local `just testflight` leaves the three variables unset and signs with
    the Apple Account in Xcode. CI sets all three. One without the others is
    a configuration error, so a runner does not fall through to an interactive
    Apple Account prompt.
    """
    key_id = os.environ.get("APP_STORE_CONNECT_API_KEY_ID", "").strip()
    issuer = os.environ.get("APP_STORE_CONNECT_ISSUER_ID", "").strip()
    path = os.environ.get("APP_STORE_CONNECT_API_KEY_PATH", "").strip()
    if not key_id and not issuer and not path:
        return []
    missing = [
        name
        for name, value in (
            ("APP_STORE_CONNECT_API_KEY_ID", key_id),
            ("APP_STORE_CONNECT_ISSUER_ID", issuer),
            ("APP_STORE_CONNECT_API_KEY_PATH", path),
        )
        if not value
    ]
    if missing:
        raise SystemExit(
            "error: App Store Connect API key auth needs " + ", ".join(missing)
        )
    if not _API_KEY_ID.fullmatch(key_id):
        raise SystemExit("error: APP_STORE_CONNECT_API_KEY_ID must be 10 letters or digits")
    if not _ISSUER_ID.fullmatch(issuer):
        raise SystemExit("error: APP_STORE_CONNECT_ISSUER_ID must be a UUID")
    key = Path(path)
    if not key.is_file():
        raise SystemExit(f"error: App Store Connect API key not found: {path}")
    if key.stat().st_size > 16 * 1024:
        raise SystemExit(f"error: {path} is too large to be an App Store Connect API key")
    try:
        text = key.read_text(encoding="utf-8")
    except UnicodeError:
        raise SystemExit(f"error: {path} is not a PEM private key") from None
    if "PRIVATE KEY" not in text:
        raise SystemExit(f"error: {path} is not a PEM private key")
    return [
        "-authenticationKeyPath", str(key),
        "-authenticationKeyID", key_id,
        "-authenticationKeyIssuerID", issuer,
    ]


def provisioning_auth_args() -> list[str]:
    """-allowProvisioningUpdates, plus the API key flags when they are set."""
    return ["-allowProvisioningUpdates", *app_store_connect_auth_flags()]


def archive_signing_settings(team: str, identity: str | None = None) -> list[str]:
    """Build settings for the archive. The export plist carries its own signing.

    Apple Development is passed through: it matches the exported project's
    automatic development signing. Apple Distribution has to be set on the
    base identity and on ``CODE_SIGN_IDENTITY[sdk=iphoneos*]``. Godot writes
    ``iPhone Developer`` into both. Overriding only the base value leaves the
    SDK setting as development, and Xcode 26 then rejects the archive:
    automatically signed for development, with a distribution identity
    specified by hand. ``-`` is ad hoc signing, which the iOS 26 SDK refuses.
    """
    if identity is None:
        identity = code_sign_identity()
    settings = [
        f"DEVELOPMENT_TEAM={team}",
        f"PRODUCT_BUNDLE_IDENTIFIER={BUNDLE}",
        "CODE_SIGN_STYLE=Automatic",
        f"CODE_SIGN_IDENTITY={identity}",
        "PROVISIONING_PROFILE_SPECIFIER=",
    ]
    if identity == "Apple Distribution":
        settings.append(f"CODE_SIGN_IDENTITY[sdk=iphoneos*]={identity}")
    return settings


def write_api_key_secret(value: str, dest: Path, *, label: str = "APP_STORE_CONNECT_API_KEY_P8") -> None:
    """Write an App Store Connect .p8 from raw PEM text or base64-encoded PEM.

    The secret value is not printed. The cascadiacollections organization
    secret is stored either way: the PEM, including the BEGIN and END lines,
    or base64 of that file.
    """
    text = value.replace("\r\n", "\n").replace("\r", "\n")
    if "PRIVATE KEY" in text:
        data = text.strip().encode("utf-8") + b"\n"
    else:
        raw = "".join(text.split())
        if not raw:
            raise SystemExit(f"error: {label} is empty")
        try:
            decoded = base64.b64decode(raw, validate=True)
        except Exception:
            raise SystemExit(
                f"error: {label} is neither a PEM private key nor base64 of one"
            ) from None
        try:
            pem = decoded.decode("utf-8")
        except UnicodeError:
            raise SystemExit(f"error: {label} is not a PEM private key") from None
        if "PRIVATE KEY" not in pem:
            raise SystemExit(f"error: {label} is not a PEM private key")
        data = pem.strip().encode("utf-8") + b"\n"
    if not data:
        raise SystemExit(f"error: {label} is empty")
    if len(data) > _MAX_SECRET_BYTES:
        raise SystemExit(f"error: {label} is larger than {_MAX_SECRET_BYTES} bytes")
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(data)
    dest.chmod(0o600)


def write_decoded_secret(value: str, dest: Path, *, label: str) -> None:
    """Write a base64 Actions secret to a mode-600 file. The value is not printed."""
    raw = "".join(value.split())
    if not raw:
        raise SystemExit(f"error: {label} is empty")
    try:
        data = base64.b64decode(raw, validate=True)
    except Exception:
        raise SystemExit(f"error: {label} is not valid base64") from None
    if not data:
        raise SystemExit(f"error: {label} decoded to empty")
    if len(data) > _MAX_SECRET_BYTES:
        raise SystemExit(f"error: {label} is larger than {_MAX_SECRET_BYTES} bytes")
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(data)
    dest.chmod(0o600)


def profile_metadata(profile: bytes) -> dict:
    """The plist embedded in an Apple .mobileprovision."""
    start = profile.find(b"<?xml")
    end = profile.find(b"</plist>")
    if start < 0 or end < start:
        raise SystemExit("error: provisioning profile has no XML plist")
    try:
        meta = plistlib.loads(profile[start:end + len(b"</plist>")])
    except Exception:
        raise SystemExit("error: provisioning profile plist could not be read") from None
    if not isinstance(meta, dict):
        raise SystemExit("error: provisioning profile plist is not a dictionary")
    return meta


def install_provisioning_profile(profile: bytes, dest_dir: Path | None = None) -> str:
    """Install an App Store profile where Xcode looks, and return its UUID.

    A development profile (ProvisionedDevices) or an enterprise profile
    (ProvisionsAllDevices) cannot ship a TestFlight build. The profile's
    application-identifier has to be this app's bundle id.
    """
    meta = profile_metadata(profile)
    uuid = meta.get("UUID")
    if not isinstance(uuid, str) or not _PROFILE_UUID.fullmatch(uuid):
        raise SystemExit("error: provisioning profile has no UUID")
    entitlements = meta.get("Entitlements")
    app_id = ""
    if isinstance(entitlements, dict):
        value = entitlements.get("application-identifier")
        if isinstance(value, str):
            app_id = value
    if not app_id.endswith("." + BUNDLE):
        raise SystemExit(
            f"error: provisioning profile application-identifier {app_id!r} "
            f"does not end with .{BUNDLE}"
        )
    if "ProvisionedDevices" in meta:
        raise SystemExit(
            "error: provisioning profile lists ProvisionedDevices; "
            "TestFlight needs an App Store profile"
        )
    if meta.get("ProvisionsAllDevices") is True:
        raise SystemExit(
            "error: provisioning profile is an enterprise profile; "
            "TestFlight needs an App Store profile"
        )
    if dest_dir is None:
        dest_dir = _PROFILES_DIR
    dest_dir.mkdir(parents=True, exist_ok=True)
    (dest_dir / f"{uuid}.mobileprovision").write_bytes(profile)
    name = meta.get("Name")
    label = name if isinstance(name, str) and name else uuid
    print(f"provisioning profile: {label} ({uuid})", flush=True)
    return uuid


def export_options(team: str, *, external: bool, via_altool: bool) -> dict:
    """ExportOptions.plist values for a TestFlight upload.

    destination=upload makes xcodebuild talk to App Store Connect. On a CI
    runner that path ignores -authenticationKeyPath and asks for a signed-in
    Apple ID. via_altool exports an IPA (destination=export) so altool can
    upload it with the API key. A local `just testflight --upload` leaves
    the key unset, so via_altool is false and destination stays upload.
    """
    return dict(
        method="app-store-connect",
        destination="export" if via_altool else "upload",
        teamID=team,
        signingStyle="automatic",
        testFlightInternalTestingOnly=not external,
        manageAppVersionAndBuildNumber=False,
        uploadSymbols=True,
    )


def exported_ipa(export_dir: Path) -> Path:
    ipas = sorted(path for path in export_dir.glob("*.ipa") if path.is_file())
    if len(ipas) != 1:
        raise SystemExit(f"error: expected one IPA in {export_dir}, found {len(ipas)}")
    return ipas[0]


def install_altool_private_key(key: Path, key_id: str, *, home: Path, work: Path) -> list[Path]:
    """Copy AuthKey_<id>.p8 where `xcrun altool --apiKey` looks.

    altool searches ./private_keys (relative to its working directory),
    ~/private_keys, ~/.private_keys, and ~/.appstoreconnect/private_keys.
    This writes ./private_keys under work and ~/.appstoreconnect/private_keys
    under home. An existing file with different bytes is left in place and
    the call fails. Returns the paths this call created.
    """
    if not _API_KEY_ID.fullmatch(key_id):
        raise SystemExit("error: APP_STORE_CONNECT_API_KEY_ID must be 10 letters or digits")
    payload = key.read_bytes()
    if b"PRIVATE KEY" not in payload:
        raise SystemExit("error: App Store Connect API key is not a PEM private key")
    name = f"AuthKey_{key_id}.p8"
    destinations = (
        home / ".appstoreconnect" / "private_keys" / name,
        work / "private_keys" / name,
    )
    created: list[Path] = []
    try:
        for dest in destinations:
            dest.parent.mkdir(parents=True, exist_ok=True)
            if dest.exists():
                if dest.read_bytes() != payload:
                    raise SystemExit(
                        f"error: refusing to overwrite {dest} with a different App Store Connect API key"
                    )
                continue
            dest.write_bytes(payload)
            dest.chmod(0o600)
            created.append(dest)
    except BaseException:
        for path in created:
            path.unlink(missing_ok=True)
        raise
    return created


def upload_ipa(ipa: Path, *, key_id: str, issuer: str, key_path: Path, home: Path | None = None) -> None:
    """Upload an exported IPA with xcrun altool and the App Store Connect API key."""
    if home is None:
        home = Path.home()
    if not _ISSUER_ID.fullmatch(issuer):
        raise SystemExit("error: APP_STORE_CONNECT_ISSUER_ID must be a UUID")
    created = install_altool_private_key(key_path, key_id, home=home, work=ipa.parent)
    try:
        print(f"Uploading {ipa.name} with xcrun altool", flush=True)
        run(
            "xcrun", "altool", "--upload-app", "--type", "ios",
            "--file", ipa,
            "--apiKey", key_id,
            "--apiIssuer", issuer,
            cwd=ipa.parent,
        )
    finally:
        for path in created:
            path.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upload", action="store_true", help="upload the archive to TestFlight (internal-only unless --external is set)")
    parser.add_argument("--external", action="store_true", help="allow an uploaded build to be submitted for external beta review")
    parser.add_argument("--check", action="store_true", help="check local prerequisites without building or contacting Apple")
    parser.add_argument("--build-number", default=default_build_number())
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("Run on macOS with Xcode installed")
    for tool in ("xcodebuild", "rustup", "python3"):
        if not shutil.which(tool):
            parser.error(f"Missing {tool}")
    godot = os.environ.get("GODOT_BIN", "godot")
    version = subprocess.check_output([godot, "--version"], text=True).strip()
    if not version.startswith(f"{godot_template.GODOT_VERSION}."):
        parser.error(f"Godot {godot_template.GODOT_VERSION} and matching export templates required; "
                     f"found {version}. Set GODOT_BIN.")
    preset = (ROOT / "export_presets.cfg").read_text()
    match = re.search(r'^application/app_store_team_id="([^"\n]+)"', preset, re.M)
    team = os.environ.get("IOS_TEAM") or (match.group(1) if match else "")
    if not re.fullmatch(r"[A-Z0-9]{10}", team):
        parser.error("Set IOS_TEAM to your Apple Developer Program team ID")
    if not re.fullmatch(r"[1-9][0-9]{0,3}(?:\.[0-9]{1,2}){0,2}", args.build_number):
        parser.error("Build number must have a positive major of up to four digits and up to two components of two digits")
    # A bad API key or identity fails here, before Rust and Godot run.
    identity = code_sign_identity()
    auth = provisioning_auth_args()
    settings = archive_signing_settings(team, identity)
    run("xcodebuild", "-version")
    notes = read_what_to_test()
    print(f"{APP}: {BUNDLE}; team {team}; build {args.build_number}", flush=True)
    print(f"code sign identity: {identity}", flush=True)
    if any(flag == "-authenticationKeyPath" for flag in auth):
        print("App Store Connect API key configured for xcodebuild", flush=True)
    print(f"What to Test: {WHAT_TO_TEST.relative_to(ROOT)} ({len(notes)} characters)", flush=True)
    if args.check:
        prepare_ios_template(dry_run=True)
        return
    # Resolve ios.zip before the Rust build so a missing template fails first.
    # Release exports name this path; without it Godot stops.
    prepare_ios_template(dry_run=False)
    cargo = subprocess.check_output(["rustup", "which", "cargo"], cwd=ROOT, text=True).strip()
    rustc = subprocess.check_output(["rustup", "which", "rustc"], cwd=ROOT, text=True).strip()
    env = dict(os.environ, RUSTC=rustc, IPHONEOS_DEPLOYMENT_TARGET=IOS_MIN)
    run("rustup", "target", "add", IOS_TARGET)
    run(cargo, "build", "-p", CRATE, env=env)
    # debug info stays in this dylib so dsymutil can write a dSYM. The copy
    # inside the exported framework is stripped afterwards. Other release
    # builds (Android, desktop) are not given this debug info.
    run(cargo, "build", "--release", "-p", CRATE, "--target", IOS_TARGET,
        "--config", "profile.release.debug=true", env=env)
    stage = ROOT / "build" / "testflight" / args.build_number
    stage.mkdir(parents=True, exist_ok=False)
    project = stage / "project"
    project.mkdir()
    run("bash", "tools/godot_headless.sh", "--frame-delay", "800", "--import")
    run("bash", "tools/godot_headless.sh", "--export-release", "iOS", project / f"{APP}.ipa")
    if not list(project.rglob(f"{LIB}.framework")):
        raise RuntimeError("Export is missing the iOS GDExtension framework")
    # Godot writes MinimumOSVersion 15.0 into the framework. The binary is 16.0.
    align_rust_framework(project)
    dsyms = symbolicate_export(project, stage / "dSYMs")
    info = project / APP / f"{APP}-Info.plist"
    with info.open("rb") as f:
        metadata = plistlib.load(f)
    metadata["CFBundleVersion"] = args.build_number
    # Neither game requests camera, microphone, or photo access.
    for key in ("NSCameraUsageDescription", "NSMicrophoneUsageDescription", "NSPhotoLibraryUsageDescription"):
        if metadata.get(key) == "":
            metadata.pop(key)
    with info.open("wb") as f:
        plistlib.dump(metadata, f)
    archive = stage / f"{APP}.xcarchive"
    run(
        "xcodebuild", "-project", project / f"{APP}.xcodeproj", "-scheme", APP,
        "-configuration", "Release", "-destination", "generic/platform=iOS",
        "-archivePath", archive,
        *auth,
        *settings,
        "archive",
    )
    install_dsyms(archive, dsyms)
    print(f"Archive: {archive}", flush=True)
    staged_notes = stage / "WhatToTest.en-US.txt"
    staged_notes.write_text(notes + "\n", encoding="utf-8")
    print(f"What to Test for build {args.build_number} ({staged_notes.relative_to(ROOT)}):", flush=True)
    print(notes, flush=True)
    print(
        "The upload does not send What to Test. After Apple finishes processing, "
        "paste the text above into the build's TestFlight What to Test field "
        "before submitting it for Beta App Review.",
        flush=True,
    )
    if args.upload:
        # An API key means this is CI (or a local upload that passed the same
        # variables). destination=upload would ignore the key there.
        via_altool = any(flag == "-authenticationKeyPath" for flag in auth)
        options = stage / "ExportOptions.plist"
        with options.open("wb") as f:
            plistlib.dump(
                export_options(team, external=args.external, via_altool=via_altool),
                f,
            )
        export_dir = stage / "ipa" if via_altool else stage / "upload"
        run(
            "xcodebuild", "-exportArchive", "-archivePath", archive,
            "-exportOptionsPlist", options, "-exportPath", export_dir,
            *auth,
        )
        if via_altool:
            ipa = exported_ipa(export_dir)
            upload_ipa(
                ipa,
                key_id=os.environ["APP_STORE_CONNECT_API_KEY_ID"].strip(),
                issuer=os.environ["APP_STORE_CONNECT_ISSUER_ID"].strip(),
                key_path=Path(os.environ["APP_STORE_CONNECT_API_KEY_PATH"].strip()),
            )
        print("Uploaded. Wait for Apple processing, then assign the build to a TestFlight group.")

if __name__ == "__main__":
    main()
