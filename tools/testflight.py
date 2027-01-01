#!/usr/bin/env python3
"""Build a signed iOS archive; optionally upload for TestFlight testing.

What to Test is read from ios/WhatToTest.en-US.txt. The text is checked,
copied next to the archive, and printed. After `xcrun altool` upload
succeeds and an App Store Connect API key is configured, the script polls
for the new build and writes the notes to the en-US betaBuildLocalization.
xcodebuild's own upload does not send that field. Godot 4.8 writes
$(MARKETING_VERSION) into the exported Info.plist; the marketing version
is read from the archived app after xcodebuild, or from the iOS preset,
and an unresolved $(...) placeholder is never sent to App Store Connect.
When the API key is unset, the build does not appear before the poll
timeout, or a post-upload App Store Connect call fails, the upload still
succeeds and the notes can be pasted from the staged file. The
release export's custom template is resolved first
(tools/godot_template.py prepare-ios): a pinned or locally built stripped
ios.zip, or the official Godot template of the pinned version with a warning.

A Mac signs with the Apple Account already in Xcode. The archive identity
is Apple Development unless IOS_CODE_SIGN_IDENTITY is set, and that archive
stays automatically signed. GitHub Actions sets the identity to Apple
Distribution. Xcode 26 rejects automatic signing combined with that
identity, so a distribution archive is signed manually with an App Store
profile: the optional IOS_PROVISIONING_PROFILE_SPECIFIER when a profile is
already installed, otherwise one downloaded with the App Store Connect
API key. The profile list leaves include= off, because Apple drops the
certificate link when the included resources are truncated. A profile
whose link is missing is installed when its embedded certificate matches
the keychain. Creating a profile needs an Admin team key. Export re-signs
with that same profile. With the identity unset, signing is unchanged.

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
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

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
WHAT_TO_TEST_LOCALE = "en-US"
# Newly uploaded builds usually appear within a few minutes. Polling
# refreshes the App Store Connect JWT before Apple's twenty-minute expiry.
BUILD_POLL_TIMEOUT_SEC = 20 * 60
BUILD_POLL_INTERVAL_SEC = 20
ASC_JWT_REFRESH_SEC = 15 * 60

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
# re-signs for App Store Connect in either case. Xcode 26 rejects an automatic
# archive whose CODE_SIGN_IDENTITY is Apple Distribution (the exported target
# is "automatically signed for development"). Passing that identity as "-"
# would leave the choice to automatic signing. A distribution archive does
# not: it is manual, with an App Store profile, so the identity and the
# profile agree.
CODE_SIGN_IDENTITIES = ("Apple Development", "Apple Distribution")
DEFAULT_CODE_SIGN_IDENTITY = "Apple Development"
_API_KEY_ID = re.compile(r"[A-Za-z0-9]{10}")
_ISSUER_ID = re.compile(r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}")
_PROFILE_UUID = re.compile(r"[0-9A-Fa-f]{8}-(?:[0-9A-Fa-f]{4}-){3}[0-9A-Fa-f]{12}")
_ASC_RESOURCE_ID = re.compile(r"[A-Za-z0-9-]{1,64}\Z")
_PROFILE_CREATE_FORBIDDEN = (
    "App Store Connect refused to create a distribution provisioning profile. "
    "Reading profiles succeeded. Creating an App Store profile needs an Admin "
    "team key. Create the profile once in Certificates, Identifiers & Profiles "
    "for this bundle id and the Apple Distribution certificate, or replace the "
    "key with an Admin team key."
)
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


def _check_profile_name(name: str) -> None:
    """A profile name that can sit in a build setting and a pbxproj string."""
    if (
        not name
        or len(name) > 180
        or any(ch in name for ch in '"\n\r;')
    ):
        raise SystemExit("error: provisioning profile name cannot be used as a build setting")


def archive_signing_settings(
    team: str,
    identity: str | None = None,
    profile_name: str | None = None,
    *,
    xcode_managed: bool = False,
) -> list[str]:
    """Build settings for the archive. The export plist carries its own signing.

    Apple Development is passed through: it matches the exported project's
    automatic development signing. Apple Distribution is not. Xcode 26 stops
    the archive with "conflicting provisioning settings" when that identity
    is set on an automatically signed target. A profile created in
    Certificates, Identifiers & Profiles is archived manually. An
    Xcode-managed profile is rejected by manual signing, so the identity is
    left unset and the style stays automatic. ``-allowProvisioningUpdates``
    is already on the xcodebuild command.
    """
    if identity is None:
        identity = code_sign_identity()
    common = [
        f"DEVELOPMENT_TEAM={team}",
        f"PRODUCT_BUNDLE_IDENTIFIER={BUNDLE}",
    ]
    if identity == "Apple Distribution" and xcode_managed:
        return [
            *common,
            "CODE_SIGN_STYLE=Automatic",
            "CODE_SIGN_IDENTITY=",
            "PROVISIONING_PROFILE_SPECIFIER=",
        ]
    if identity == "Apple Distribution":
        if not profile_name:
            raise SystemExit(
                "error: Apple Distribution archive needs an App Store provisioning profile"
            )
        _check_profile_name(profile_name)
        return [
            *common,
            "CODE_SIGN_STYLE=Manual",
            f"CODE_SIGN_IDENTITY={identity}",
            f"PROVISIONING_PROFILE_SPECIFIER={profile_name}",
        ]
    if profile_name:
        raise SystemExit(
            "error: a provisioning profile name is only used with Apple Distribution"
        )
    return [
        *common,
        "CODE_SIGN_STYLE=Automatic",
        f"CODE_SIGN_IDENTITY={identity}",
        "PROVISIONING_PROFILE_SPECIFIER=",
    ]


def manual_signing_pbxproj(text: str, *, profile_name: str) -> str:
    """Turn an automatically signed Godot export into a manual distribution archive.

    Command-line build settings are not enough on their own: Xcode still
    reads ProvisioningStyle = Automatic from the project and reports a
    conflict with Apple Distribution.
    """
    _check_profile_name(profile_name)
    if "CODE_SIGN_STYLE" not in text and "ProvisioningStyle" not in text:
        raise SystemExit("error: Xcode project has no signing style to set")
    # Godot 4.8 writes CODE_SIGN_STYLE = "Automatic"; the quotes are part of
    # the template. An unquoted Automatic is the older form.
    text = re.sub(
        r'(CODE_SIGN_STYLE\s*=\s*)(?:"Automatic"|Automatic)\s*;',
        r"\1Manual;",
        text,
    )
    text = re.sub(r"(ProvisioningStyle\s*=\s*)Automatic\s*;", r"\1Manual;", text)
    text = re.sub(
        r'(CODE_SIGN_IDENTITY(?:\[[^\]]+\])?\s*=\s*)"[^"]*"\s*;',
        r'\1"Apple Distribution";',
        text,
    )
    specifier = f'PROVISIONING_PROFILE_SPECIFIER = "{profile_name}";'
    if re.search(r"PROVISIONING_PROFILE_SPECIFIER\s*=", text):
        text = re.sub(
            r'PROVISIONING_PROFILE_SPECIFIER\s*=\s*(?:"[^"]*"|[^;]*);',
            specifier,
            text,
        )
    else:
        text = text.replace(
            "CODE_SIGN_STYLE = Manual;",
            "CODE_SIGN_STYLE = Manual;\n\t\t\t\t" + specifier,
        )
    if re.search(r'CODE_SIGN_STYLE\s*=\s*"?Manual"?\s*;', text) is None:
        raise SystemExit("error: Xcode project still has no manual signing style")
    return text


def apply_manual_signing(project: Path, profile_name: str) -> None:
    """Rewrite the exported project's signing, in place."""
    pbx = project / f"{APP}.xcodeproj" / "project.pbxproj"
    if not pbx.is_file():
        raise SystemExit(f"error: exported Xcode project has no {pbx.name}")
    pbx.write_text(
        manual_signing_pbxproj(pbx.read_text(encoding="utf-8"), profile_name=profile_name),
        encoding="utf-8",
    )
    print("xcode project signing: manual, Apple Distribution", flush=True)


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


class InstalledProfile:
    """The profile name Xcode matches, and whether Xcode created the profile."""

    __slots__ = ("name", "xcode_managed")

    def __init__(self, name: str, xcode_managed: bool) -> None:
        self.name = name
        self.xcode_managed = xcode_managed


def profile_is_xcode_managed(meta: dict) -> bool:
    """True only when the profile says Xcode created it.

    Manual signing rejects that profile. A profile from Certificates,
    Identifiers & Profiles omits the key.
    """
    return meta.get("IsXcodeManaged") is True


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


ASC_API = "https://api.appstoreconnect.apple.com"


def _b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def _redact(text: str) -> str:
    """Drop key material and long tokens before an error is printed."""
    text = re.sub(
        r"-----BEGIN [^-]+-----.*?-----END [^-]+-----",
        "[redacted]",
        text,
        flags=re.S,
    )
    text = re.sub(r"\bBearer\s+\S+", "Bearer [redacted]", text)
    text = re.sub(r"[A-Za-z0-9+/]{60,}={0,2}", "[redacted]", text)
    text = re.sub(r"[A-Za-z0-9_-]{60,}", "[redacted]", text)
    return text[:400]


def ecdsa_der_to_raw(der: bytes) -> bytes:
    """JWT ES256 wants R and S concatenated, 32 bytes each. openssl emits DER."""
    def fail() -> None:
        raise SystemExit("error: could not sign the App Store Connect request")

    if len(der) < 8 or der[0] != 0x30:
        fail()
    if der[1] < 0x80:
        seq_len = der[1]
        index = 2
    else:
        len_bytes = der[1] & 0x7F
        if len_bytes == 0 or 2 + len_bytes > len(der):
            fail()
        seq_len = int.from_bytes(der[2:2 + len_bytes], "big")
        index = 2 + len_bytes
    if index + seq_len != len(der):
        fail()

    def read_int(at: int) -> tuple[bytes, int]:
        if at + 2 > len(der) or der[at] != 0x02:
            fail()
        size = der[at + 1]
        end = at + 2 + size
        if size == 0 or size >= 0x80 or end > len(der):
            fail()
        encoded = der[at + 2:end]
        if encoded[0] & 0x80:
            fail()
        raw = encoded.lstrip(b"\x00") or b"\x00"
        if len(raw) > 32:
            fail()
        return raw.rjust(32, b"\x00"), end

    r, index = read_int(index)
    s, index = read_int(index)
    if index != len(der):
        fail()
    return r + s


def asc_jwt(key_path: Path, key_id: str, issuer: str, *, now: int | None = None, sign=None) -> str:
    """An App Store Connect bearer token. The private key is not printed."""
    if now is None:
        now = int(datetime.datetime.now(datetime.timezone.utc).timestamp())
    header = {"alg": "ES256", "kid": key_id, "typ": "JWT"}
    payload = {
        "iss": issuer,
        "iat": now - 30,
        "exp": now + 20 * 60,
        "aud": "appstoreconnect-v1",
    }

    def enc(obj: dict) -> str:
        return _b64url(json.dumps(obj, separators=(",", ":")).encode("utf-8"))

    signing = f"{enc(header)}.{enc(payload)}".encode("ascii")
    if sign is None:
        proc = subprocess.run(
            ["openssl", "dgst", "-sha256", "-sign", str(key_path)],
            input=signing,
            capture_output=True,
            check=False,
        )
        if proc.returncode != 0:
            raise SystemExit("error: could not sign the App Store Connect request")
        signature = proc.stdout
    else:
        signature = sign(signing)
    return signing.decode("ascii") + "." + _b64url(ecdsa_der_to_raw(signature))


def asc_error_text(payload: object) -> str:
    """Apple's title and detail. The detail is kept when it says more.

    The title is often only "This request is forbidden for security reasons".
    The detail is the part that names the role or the agreement.
    """
    if not isinstance(payload, dict):
        return ""
    errors = payload.get("errors")
    if not isinstance(errors, list) or not errors or not isinstance(errors[0], dict):
        return ""
    first = errors[0]
    title = str(first.get("title") or "").replace("\n", " ").strip()
    detail = str(first.get("detail") or "").replace("\n", " ").strip()
    if title and detail and detail not in title:
        text = f"{title}: {detail}"
    else:
        text = title or detail
    return _redact(text)[:240]


def asc_json(
    method: str,
    url: str,
    token: str,
    body: dict | None = None,
    opener=None,
) -> dict:
    """One App Store Connect API call. The bearer token is not printed."""
    data = None
    headers = {"Authorization": f"Bearer {token}", "Accept": "application/json"}
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    open_url = opener if opener is not None else urllib.request.urlopen
    try:
        with open_url(req, timeout=60) as resp:
            raw = resp.read()
    except urllib.error.HTTPError as exc:
        raw_body = exc.read().decode("utf-8", "replace")
        detail = ""
        try:
            detail = asc_error_text(json.loads(raw_body))
        except (json.JSONDecodeError, UnicodeError):
            detail = ""
        if not detail:
            detail = _redact(raw_body)
        raise SystemExit(
            f"error: App Store Connect API returned HTTP {exc.code}: {detail}"
        ) from None
    except urllib.error.URLError:
        raise SystemExit("error: could not reach the App Store Connect API") from None
    try:
        parsed = json.loads(raw.decode("utf-8"))
    except (UnicodeError, json.JSONDecodeError):
        raise SystemExit("error: App Store Connect API returned a response that is not JSON") from None
    if not isinstance(parsed, dict):
        raise SystemExit("error: App Store Connect API returned an unexpected response")
    return parsed


def pem_certificates(text: str) -> list[bytes]:
    """DER certificates from a PEM bundle. The text is not logged."""
    ders = []
    for match in re.finditer(
        r"-----BEGIN CERTIFICATE-----\s*(.*?)\s*-----END CERTIFICATE-----",
        text,
        re.S,
    ):
        ders.append(base64.b64decode("".join(match.group(1).split())))
    return ders


def keychain_distribution_ders() -> list[bytes]:
    """Public Apple Distribution certificates in the default keychain."""
    proc = subprocess.run(
        ["security", "find-certificate", "-a", "-c", "Apple Distribution", "-p"],
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0 or not proc.stdout:
        raise SystemExit("error: the keychain has no Apple Distribution certificate")
    ders = pem_certificates(proc.stdout.decode("utf-8", "replace"))
    if not ders:
        raise SystemExit("error: the keychain has no Apple Distribution certificate")
    return ders


def matching_certificate_id(resources: list, local_ders: list[bytes]) -> str:
    """The App Store Connect id of a certificate whose bytes are in the keychain."""
    wanted = {hashlib.sha256(der).digest() for der in local_ders}
    types = {"DISTRIBUTION", "IOS_DISTRIBUTION"}
    for item in resources:
        if not isinstance(item, dict):
            continue
        attrs = item.get("attributes") or {}
        if attrs.get("certificateType") not in types:
            continue
        content = attrs.get("certificateContent")
        if not isinstance(content, str):
            continue
        try:
            der = base64.b64decode("".join(content.split()))
        except Exception:
            continue
        ident = item.get("id")
        if hashlib.sha256(der).digest() in wanted and isinstance(ident, str) and ident:
            return ident
    raise SystemExit(
        "error: the keychain Apple Distribution certificate is not in App Store Connect"
    )


def _parse_expiration(value: object) -> datetime.datetime | None:
    if not isinstance(value, str) or not value:
        return None
    try:
        when = datetime.datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None
    if when.tzinfo is None:
        when = when.replace(tzinfo=datetime.timezone.utc)
    return when


def _require_resource_id(value: object, label: str) -> str:
    if not isinstance(value, str) or _ASC_RESOURCE_ID.fullmatch(value) is None:
        raise SystemExit(f"error: App Store Connect {label} is not usable")
    return value


def profile_bundle_resource(profile: dict) -> str | None:
    """Bundle id resource linked from a profile, or None when the link is absent."""
    data = ((profile.get("relationships") or {}).get("bundleId") or {}).get("data")
    if isinstance(data, dict):
        ident = data.get("id")
        return ident if isinstance(ident, str) else None
    return None


def profile_certificate_ids(profile: dict) -> list[str] | None:
    """Certificate resource ids linked from a profile.

    None means the payload had no certificates link. An empty list means
    the profile named no certificates.
    """
    rel = (profile.get("relationships") or {}).get("certificates")
    if not isinstance(rel, dict) or "data" not in rel:
        return None
    data = rel.get("data") or []
    if isinstance(data, dict):
        data = [data]
    if not isinstance(data, list):
        return None
    found = []
    for item in data:
        if isinstance(item, dict) and isinstance(item.get("id"), str):
            found.append(item["id"])
    return found


def usable_app_store_profile(
    payload: dict,
    *,
    bundle_id: str,
    certificate_id: str,
    now: datetime.datetime,
) -> dict | None:
    """The unexpired IOS_APP_STORE profile for this bundle id and certificate, if any.

    A missing bundle or certificate link does not match. include= can drop
    those links, and the caller then checks the profile bytes.
    """
    chosen = None
    chosen_exp = None
    for item in payload.get("data") or []:
        if not isinstance(item, dict):
            continue
        attrs = item.get("attributes") or {}
        if attrs.get("profileType") != "IOS_APP_STORE":
            continue
        if profile_bundle_resource(item) != bundle_id:
            continue
        certs = profile_certificate_ids(item)
        if certs is None or certificate_id not in certs:
            continue
        exp = _parse_expiration(attrs.get("expirationDate"))
        if exp is None or exp <= now:
            continue
        if not isinstance(attrs.get("name"), str):
            continue
        if chosen_exp is None or exp > chosen_exp:
            chosen = item
            chosen_exp = exp
    return chosen


def profiles_for_bundle(profiles: list, bundle_resource_id: str, now: datetime.datetime) -> list:
    """Unexpired App Store profiles that may belong to this bundle id.

    A missing bundle link stays: the collection can drop it, and the profile
    bytes still name the app. A link to a different bundle goes. At most
    fifteen, newest expiration first.
    """
    found = []
    for profile in profiles:
        if not isinstance(profile, dict):
            continue
        attrs = profile.get("attributes") or {}
        if attrs.get("profileType") != "IOS_APP_STORE":
            continue
        exp = _parse_expiration(attrs.get("expirationDate"))
        if exp is None or exp <= now:
            continue
        linked = profile_bundle_resource(profile)
        if linked not in (None, bundle_resource_id):
            continue
        found.append(profile)
    found.sort(
        key=lambda profile: (profile.get("attributes") or {}).get("expirationDate") or "",
        reverse=True,
    )
    return found[:15]


def profile_covers(meta: dict, local_ders: list[bytes]) -> bool:
    """True when any embedded certificate matches the keychain and the app id is this archive.

    A profile may embed an older distribution certificate next to the one
    in the keychain. One match is enough. A profile that holds only the
    older certificate does not.

    application-identifier is TEAMID.bundle. The team id is ten letters or
    digits, so a longer bundle id cannot pass by being a suffix.
    """
    entitlements = meta.get("Entitlements")
    app_id = ""
    if isinstance(entitlements, dict):
        value = entitlements.get("application-identifier")
        if isinstance(value, str):
            app_id = value
    suffix = "." + BUNDLE
    if not app_id.endswith(suffix):
        return False
    team = app_id[:-len(suffix)]
    if re.fullmatch(r"[A-Z0-9]{10}", team) is None:
        return False
    if "ProvisionedDevices" in meta or meta.get("ProvisionsAllDevices") is True:
        return False
    wanted = {hashlib.sha256(der).digest() for der in local_ders}
    certs = meta.get("DeveloperCertificates") or []
    if not isinstance(certs, list):
        return False
    for der in certs:
        if isinstance(der, bytes) and hashlib.sha256(der).digest() in wanted:
            return True
    return False


def new_profile_body(*, name: str, bundle_id: str, certificate_id: str) -> dict:
    _check_profile_name(name)
    return {
        "data": {
            "type": "profiles",
            "attributes": {"name": name, "profileType": "IOS_APP_STORE"},
            "relationships": {
                "bundleId": {"data": {"type": "bundleIds", "id": bundle_id}},
                "certificates": {"data": [{"type": "certificates", "id": certificate_id}]},
            },
        }
    }


def fetch_collection(fetch, path: str) -> dict:
    """Follow a few pages of an App Store Connect list."""
    data: list = []
    included: list = []
    url = path
    for _ in range(5):
        page = fetch("GET", url, None)
        data.extend(page.get("data") or [])
        included.extend(page.get("included") or [])
        nxt = (page.get("links") or {}).get("next")
        if not isinstance(nxt, str) or not nxt:
            break
        url = nxt
    return {"data": data, "included": included}


def list_app_store_profiles(fetch, bundle_resource_id: str) -> dict:
    """Profiles for this bundle id. fetch(method, path, body) returns one page.

    The bundle route cannot mix in another app. A 400, 403, or 404 falls
    back to the team list, which is what a key that can read profiles
    already answered. include= stays off the collection: Apple drops the
    certificate link when the included resources are truncated, and a
    real profile then looks unmatched.
    """
    direct = f"/v1/bundleIds/{bundle_resource_id}/profiles?limit=200"
    try:
        return fetch_collection(fetch, direct)
    except SystemExit as exc:
        text = str(exc)
        if not any(code in text for code in ("HTTP 400", "HTTP 403", "HTTP 404")):
            raise
    return fetch_collection(
        fetch,
        "/v1/profiles?filter[profileType]=IOS_APP_STORE&limit=200",
    )


def _attr_dict(resource: dict) -> dict:
    attrs = resource.get("attributes")
    return attrs if isinstance(attrs, dict) else {}


def decode_profile_content(content: object) -> bytes | None:
    """Base64 profile bytes, or None when the attribute is absent."""
    if not isinstance(content, str) or not content.strip():
        return None
    try:
        raw = base64.b64decode("".join(content.split()), validate=True)
    except ValueError as exc:
        raise SystemExit("error: App Store Connect profile content is not base64") from exc
    if not raw:
        return None
    return raw


def listed_profile_bytes(profile: dict, fetch) -> bytes | None:
    """Bytes from the list, or from GET /v1/profiles/{id}.

    Xcode's App Store profile is on the bundle-id list with profileContent
    already set. GET /v1/profiles/{id} answers 404 for that id, so the list
    content is the file. A 404 with no list content skips the profile. Any
    other GET error still fails.
    """
    attrs = _attr_dict(profile)
    raw = decode_profile_content(attrs.get("profileContent"))
    if raw is not None:
        return raw
    ident = profile.get("id")
    if not isinstance(ident, str) or _ASC_RESOURCE_ID.fullmatch(ident) is None:
        return None
    try:
        full = fetch("GET", f"/v1/profiles/{ident}", None)
    except SystemExit as exc:
        if "HTTP 404" in str(exc):
            return None
        raise
    data = full.get("data") if isinstance(full, dict) else None
    got = data.get("attributes") if isinstance(data, dict) else None
    if not isinstance(got, dict):
        return None
    return decode_profile_content(got.get("profileContent"))


def profile_from_embedded_certificate(
    profiles: list,
    bundle_resource_id: str,
    local_ders: list[bytes],
    fetch,
    now: datetime.datetime,
) -> InstalledProfile | None:
    """Install a profile whose certificate link was missing or disagreed.

    A list can omit the certificate link, and that link's id can disagree
    with the certificate resource id. Any embedded certificate that matches
    the keychain is enough. A profile whose certificates are all older is
    left in place. Returns the installed profile, or None.
    """
    for profile in profiles_for_bundle(profiles, bundle_resource_id, now):
        if not isinstance(profile, dict):
            continue
        raw = listed_profile_bytes(profile, fetch)
        if raw is None:
            continue
        try:
            meta = profile_metadata(raw)
        except SystemExit:
            continue
        if not profile_covers(meta, local_ders):
            continue
        name = meta.get("Name")
        if not isinstance(name, str):
            api_name = _attr_dict(profile).get("name")
            name = api_name if isinstance(api_name, str) else ""
        try:
            _check_profile_name(name)
        except SystemExit:
            continue
        install_provisioning_profile(raw)
        return InstalledProfile(name, profile_is_xcode_managed(meta))
    return None


def create_distribution_profile(fetch, bundle_id: str, certificate_id: str, now: datetime.datetime) -> dict:
    """POST an App Store profile. A 403 names the Admin key and keeps Apple's detail."""
    stamp = now.astimezone(datetime.timezone.utc).strftime("%Y%m%d%H")
    names = (f"{BUNDLE} App Store", f"{BUNDLE} App Store {stamp}")
    created = None
    for index, name in enumerate(names):
        try:
            created = fetch(
                "POST",
                "/v1/profiles",
                new_profile_body(
                    name=name,
                    bundle_id=bundle_id,
                    certificate_id=certificate_id,
                ),
            )
            break
        except SystemExit as exc:
            text = str(exc)
            if "HTTP 403" in text:
                raise SystemExit(f"error: {_PROFILE_CREATE_FORBIDDEN} {text}") from None
            if index + 1 == len(names) or "HTTP 409" not in text:
                raise
    chosen = created.get("data") if isinstance(created, dict) else None
    if not isinstance(chosen, dict):
        raise SystemExit("error: App Store Connect did not return a provisioning profile")
    return chosen


def distribution_profile_name(
    *,
    specifier: str,
    local_ders: list[bytes],
    fetch,
    now: datetime.datetime | None = None,
) -> InstalledProfile:
    """The App Store profile for a distribution archive.

    `specifier` is set when a profile was already installed (the optional
    secret). Otherwise `fetch(method, path, body)` is the App Store Connect
    API and `local_ders` are the keychain's Apple Distribution certificates.
    The profile list does not use include=. A profile whose certificate
    link is missing is installed when any embedded certificate matches.
    Xcode's profile bytes are profileContent on that list. GET
    /v1/profiles/{id} answers 404 for the same id, so the list content is
    the file. A 404 with no list content skips that profile. Creating a
    profile needs an Admin team key.
    """
    if specifier:
        _check_profile_name(specifier)
        return InstalledProfile(specifier, _named_profile_is_xcode_managed(specifier))
    if not local_ders:
        raise SystemExit("error: the keychain has no Apple Distribution certificate")
    if fetch is None:
        raise SystemExit(
            "error: Apple Distribution signing needs an installed App Store profile "
            "or an App Store Connect API key"
        )
    if now is None:
        now = datetime.datetime.now(datetime.timezone.utc)
    bundles = fetch(
        "GET",
        f"/v1/bundleIds?filter[identifier]={urllib.parse.quote(BUNDLE)}",
        None,
    )
    rows = bundles.get("data") or []
    if not rows or not isinstance(rows[0], dict) or not rows[0].get("id"):
        raise SystemExit(f"error: App Store Connect has no bundle id {BUNDLE}")
    bundle_id = _require_resource_id(rows[0]["id"], "bundle id")
    certs: list = []
    for kind in ("DISTRIBUTION", "IOS_DISTRIBUTION"):
        page = fetch("GET", f"/v1/certificates?filter[certificateType]={kind}&limit=200", None)
        certs.extend(page.get("data") or [])
    certificate_id = _require_resource_id(
        matching_certificate_id(certs, local_ders), "certificate id",
    )
    profiles = list_app_store_profiles(fetch, bundle_id)
    candidates = profiles_for_bundle(profiles.get("data") or [], bundle_id, now)
    print(f"App Store profiles for this bundle: {len(candidates)}", flush=True)
    chosen = usable_app_store_profile(
        profiles,
        bundle_id=bundle_id,
        certificate_id=certificate_id,
        now=now,
    )
    if chosen is not None:
        raw = listed_profile_bytes(chosen, fetch)
        if raw is not None:
            meta = profile_metadata(raw)
            plist_name = meta.get("Name")
            name = plist_name if isinstance(plist_name, str) else _attr_dict(chosen).get("name")
            if not isinstance(name, str):
                raise SystemExit("error: App Store Connect did not return a provisioning profile")
            _check_profile_name(name)
            install_provisioning_profile(raw)
            return InstalledProfile(name, profile_is_xcode_managed(meta))
    installed = profile_from_embedded_certificate(
        profiles.get("data") or [],
        bundle_id,
        local_ders,
        fetch,
        now,
    )
    if installed is not None:
        return installed
    chosen = create_distribution_profile(fetch, bundle_id, certificate_id, now)
    raw = listed_profile_bytes(chosen, fetch)
    if raw is None:
        raise SystemExit("error: App Store Connect did not return a provisioning profile")
    meta = profile_metadata(raw)
    plist_name = meta.get("Name")
    name = plist_name if isinstance(plist_name, str) else _attr_dict(chosen).get("name")
    if not isinstance(name, str):
        raise SystemExit("error: App Store Connect did not return a provisioning profile")
    _check_profile_name(name)
    install_provisioning_profile(raw)
    return InstalledProfile(name, profile_is_xcode_managed(meta))


def _named_profile_is_xcode_managed(name: str) -> bool:
    """Whether an already installed profile with this name was made by Xcode."""
    if not _PROFILES_DIR.is_dir():
        return False
    for path in _PROFILES_DIR.glob("*.mobileprovision"):
        try:
            meta = profile_metadata(path.read_bytes())
        except SystemExit:
            continue
        if meta.get("Name") == name and profile_is_xcode_managed(meta):
            return True
    return False


def export_options(
    team: str,
    *,
    external: bool,
    via_altool: bool,
    profile_name: str | None = None,
) -> dict:
    """ExportOptions.plist values for a TestFlight upload.

    destination=upload makes xcodebuild talk to App Store Connect. On a CI
    runner that path ignores -authenticationKeyPath and asks for a signed-in
    Apple ID. via_altool exports an IPA (destination=export) so altool can
    upload it with the API key. A local `just testflight --upload` leaves
    the key unset, so via_altool is false and destination stays upload.

    A manually created distribution profile passes `profile_name` and the
    export stays on that profile. An Xcode-managed profile leaves
    `profile_name` unset, so the export stays automatic.
    """
    options: dict[str, str | bool | dict[str, str]] = {
        "method": "app-store-connect",
        "destination": "export" if via_altool else "upload",
        "teamID": team,
        "signingStyle": "automatic",
        "testFlightInternalTestingOnly": not external,
        "manageAppVersionAndBuildNumber": False,
        "uploadSymbols": True,
    }
    if profile_name:
        _check_profile_name(profile_name)
        options["signingStyle"] = "manual"
        options["signingCertificate"] = "Apple Distribution"
        options["provisioningProfiles"] = {BUNDLE: profile_name}
    return options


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


def staged_what_to_test_path(build_number: str) -> Path:
    return ROOT / "build" / "testflight" / build_number / "WhatToTest.en-US.txt"


def what_to_test_fallback_message(build_number: str, staged_notes: Path | None = None) -> str:
    """Non-fatal note after a successful upload that did not send What to Test."""
    path = staged_notes if staged_notes is not None else staged_what_to_test_path(build_number)
    try:
        rel = path.relative_to(ROOT)
    except ValueError:
        rel = path
    return (
        f"Upload succeeded. What to Test was not sent to App Store Connect. "
        f"Paste the notes from {rel} or the what-to-test workflow artifact."
    )


def print_what_to_test_fallback(build_number: str, staged_notes: Path | None = None) -> None:
    print(what_to_test_fallback_message(build_number, staged_notes), flush=True)


def what_to_test_warning_detail(detail: object) -> str:
    """Error text for a post-upload What to Test warning. Secrets stay redacted."""
    text = str(detail).replace("\n", " ").strip()
    if text.startswith("error: "):
        text = text[len("error: "):]
    return _redact(text) if text else "App Store Connect did not accept What to Test"


def print_what_to_test_api_failure(
    detail: object,
    build_number: str,
    staged_notes: Path | None = None,
) -> None:
    """Warn that What to Test failed after a successful upload, then print the paste fallback."""
    print(
        f"warning: What to Test was not sent: {what_to_test_warning_detail(detail)}",
        flush=True,
    )
    print_what_to_test_fallback(build_number, staged_notes)


# Godot 4.8's exported Info.plist keeps Xcode build-setting placeholders
# until xcodebuild archive substitutes them. $(MARKETING_VERSION) is the
# short version; ${CURRENT_PROJECT_VERSION} is the same shape.
_UNRESOLVED_BUILD_SETTING = re.compile(
    r"\$\([^)]*\)|\$\{[^}]*\}|\$[A-Za-z_][A-Za-z0-9_]*"
)
_PRESET_SHORT_VERSION = re.compile(
    r'^application/short_version="([^"\n]+)"',
    re.M,
)
_PRESET_SECTION = re.compile(r"^[ \t]*\[([\w.-]+)\][ \t]*(?:;[^\n]*)?$", re.M)
_IOS_PRESET_NAME = re.compile(r'^[ \t]*name[ \t]*=[ \t]*"iOS"[ \t]*(?:;[^\n]*)?$', re.M)


def usable_marketing_version(value: object) -> str | None:
    """A marketing version that can be sent as preReleaseVersion.version.

    Empty values and unresolved Xcode placeholders such as
    $(MARKETING_VERSION) are rejected.
    """
    if not isinstance(value, str):
        return None
    text = value.strip()
    if not text or _UNRESOLVED_BUILD_SETTING.search(text):
        return None
    return text


def plist_short_version(path: Path) -> str | None:
    """CFBundleShortVersionString from a plist, or None when it is missing or unresolved."""
    if not path.is_file():
        return None
    try:
        with path.open("rb") as handle:
            metadata = plistlib.load(handle)
    except Exception:
        return None
    if not isinstance(metadata, dict):
        return None
    return usable_marketing_version(metadata.get("CFBundleShortVersionString"))


def archive_application_short_version(archive: Path) -> str | None:
    """CFBundleShortVersionString from the xcarchive ApplicationProperties."""
    info = archive / "Info.plist"
    if not info.is_file():
        return None
    try:
        with info.open("rb") as handle:
            metadata = plistlib.load(handle)
    except Exception:
        return None
    if not isinstance(metadata, dict):
        return None
    props = metadata.get("ApplicationProperties")
    if not isinstance(props, dict):
        return None
    return usable_marketing_version(props.get("CFBundleShortVersionString"))


def archived_app_info_plist(archive: Path) -> Path:
    return archive / "Products" / "Applications" / f"{APP}.app" / "Info.plist"


def preset_short_version(presets: Path | None = None) -> str | None:
    """iOS application/short_version from export_presets.cfg."""
    path = ROOT / "export_presets.cfg" if presets is None else presets
    if not path.is_file():
        return None
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    parts = _PRESET_SECTION.split(text)
    if len(parts) > 1:
        sections = dict(zip(parts[1::2], parts[2::2]))
        # Match the name passed to Godot's --export-release, not just any iOS platform preset.
        for name, body in sections.items():
            if re.fullmatch(r"preset\.[0-9]+", name) and _IOS_PRESET_NAME.search(body):
                text = sections.get(f"{name}.options", "")
                break
        else:
            return None
    match = _PRESET_SHORT_VERSION.search(text)
    if match is None:
        return None
    return usable_marketing_version(match.group(1))


def resolve_marketing_version(
    *,
    archive: Path | None = None,
    exported_plist: Path | None = None,
    presets: Path | None = None,
) -> str:
    """The marketing version App Store Connect stores as preReleaseVersion.version.

    Prefer the archived app, which has Xcode's substituted Info.plist, then
    the xcarchive ApplicationProperties, then a resolved exported plist, then
    the iOS preset. An unresolved $(...) placeholder is never returned.
    """
    if archive is not None:
        version = plist_short_version(archived_app_info_plist(archive)) or archive_application_short_version(archive)
        if version:
            return version
    if exported_plist is not None and (version := plist_short_version(exported_plist)):
        return version
    if version := preset_short_version(presets):
        return version
    raise SystemExit(
        "error: could not resolve a marketing version without an Xcode placeholder"
    )


def asc_credentials_configured() -> bool:
    """True when the App Store Connect API key triple is fully set."""
    return bool(app_store_connect_auth_flags())


def asc_fetch_from_env(*, now=None, sign=None):
    """App Store Connect fetch that refreshes the JWT. The token is not printed."""
    key_id = os.environ["APP_STORE_CONNECT_API_KEY_ID"].strip()
    issuer = os.environ["APP_STORE_CONNECT_ISSUER_ID"].strip()
    key_path = Path(os.environ["APP_STORE_CONNECT_API_KEY_PATH"].strip())
    token = ""
    made = 0.0

    def fetch(method: str, path: str, body: dict | None) -> dict:
        nonlocal token, made
        clock = time.time() if now is None else float(now())
        if not token or clock - made >= ASC_JWT_REFRESH_SEC:
            token = asc_jwt(key_path, key_id, issuer, now=int(clock), sign=sign)
            made = clock
        url = path if path.startswith("https://") else ASC_API + path
        return asc_json(method, url, token, body)

    return fetch


def lookup_app_id(fetch) -> str:
    """App Store Connect app id for this bundle. filter[app] uses that id."""
    payload = fetch(
        "GET",
        f"/v1/apps?filter[bundleId]={urllib.parse.quote(BUNDLE)}",
        None,
    )
    rows = payload.get("data") or []
    if not rows or not isinstance(rows[0], dict):
        raise SystemExit(f"error: App Store Connect has no app for bundle id {BUNDLE}")
    return _require_resource_id(rows[0].get("id"), "app id")


def builds_query(*, app_id: str, short_version: str, build_number: str) -> str:
    """GET /v1/builds filtered by app, marketing version, and CFBundleVersion."""
    version = usable_marketing_version(short_version)
    if version is None:
        raise SystemExit(
            "error: marketing version "
            f"{short_version!r} is not a resolved App Store version"
        )
    return (
        "/v1/builds?"
        f"filter[app]={urllib.parse.quote(app_id)}"
        f"&filter[version]={urllib.parse.quote(build_number)}"
        f"&filter[preReleaseVersion.version]={urllib.parse.quote(version)}"
        "&filter[preReleaseVersion.platform]=IOS"
        "&limit=10"
    )


def matching_build_id(payload: dict, *, build_number: str) -> str | None:
    """The uploaded build's id when the list names this CFBundleVersion."""
    for item in payload.get("data") or []:
        if not isinstance(item, dict):
            continue
        attrs = item.get("attributes") if isinstance(item.get("attributes"), dict) else {}
        version = attrs.get("version")
        if version not in (None, build_number):
            continue
        ident = item.get("id")
        if isinstance(ident, str) and _ASC_RESOURCE_ID.fullmatch(ident):
            return ident
    return None


def poll_uploaded_build(
    fetch,
    *,
    app_id: str,
    short_version: str,
    build_number: str,
    timeout: float = BUILD_POLL_TIMEOUT_SEC,
    interval: float = BUILD_POLL_INTERVAL_SEC,
    monotonic=time.monotonic,
    sleep=time.sleep,
) -> str | None:
    """Wait until App Store Connect lists the uploaded build, or timeout."""
    query = builds_query(
        app_id=app_id, short_version=short_version, build_number=build_number,
    )
    deadline = monotonic() + timeout
    while True:
        found = matching_build_id(fetch("GET", query, None), build_number=build_number)
        if found is not None:
            return found
        remaining = deadline - monotonic()
        if remaining <= 0:
            return None
        sleep(min(interval, remaining))


def en_us_localization_id(payload: dict) -> str | None:
    """betaBuildLocalization id whose locale is en-US, if Apple already created one."""
    for item in payload.get("data") or []:
        if not isinstance(item, dict):
            continue
        attrs = item.get("attributes") if isinstance(item.get("attributes"), dict) else {}
        if attrs.get("locale") != WHAT_TO_TEST_LOCALE:
            continue
        ident = item.get("id")
        if isinstance(ident, str) and _ASC_RESOURCE_ID.fullmatch(ident):
            return ident
    return None


def beta_build_localization_patch(loc_id: str, notes: str) -> dict:
    return {
        "data": {
            "type": "betaBuildLocalizations",
            "id": loc_id,
            "attributes": {"whatsNew": notes},
        }
    }


def beta_build_localization_create(*, build_id: str, notes: str) -> dict:
    return {
        "data": {
            "type": "betaBuildLocalizations",
            "attributes": {"locale": WHAT_TO_TEST_LOCALE, "whatsNew": notes},
            "relationships": {
                "build": {"data": {"type": "builds", "id": build_id}},
            },
        }
    }


def set_what_to_test(fetch, *, build_id: str, notes: str) -> str:
    """Write What to Test on the build. PATCH when en-US exists, otherwise POST.

    Returns "PATCH" or "POST".
    """
    ident = _require_resource_id(build_id, "build id")
    payload = fetch("GET", f"/v1/builds/{ident}/betaBuildLocalizations", None)
    loc_id = en_us_localization_id(payload if isinstance(payload, dict) else {})
    if loc_id is not None:
        fetch(
            "PATCH",
            f"/v1/betaBuildLocalizations/{loc_id}",
            beta_build_localization_patch(loc_id, notes),
        )
        return "PATCH"
    fetch(
        "POST",
        "/v1/betaBuildLocalizations",
        beta_build_localization_create(build_id=ident, notes=notes),
    )
    return "POST"


def publish_what_to_test(
    *,
    notes: str,
    build_number: str,
    short_version: str,
    staged_notes: Path | None = None,
    fetch=None,
    timeout: float = BUILD_POLL_TIMEOUT_SEC,
    interval: float = BUILD_POLL_INTERVAL_SEC,
    monotonic=time.monotonic,
    sleep=time.sleep,
) -> bool:
    """Send What to Test after a successful upload.

    Missing API credentials, an unresolved marketing version, a poll timeout,
    and an App Store Connect API or network error print a fallback and return
    False. The IPA is already in App Store Connect in those cases.
    """
    notes_path = staged_notes if staged_notes is not None else staged_what_to_test_path(build_number)
    if fetch is None:
        print_what_to_test_fallback(build_number, notes_path)
        return False
    version = usable_marketing_version(short_version)
    if version is None:
        print_what_to_test_api_failure(
            f"marketing version {short_version!r} is not a resolved App Store version",
            build_number,
            notes_path,
        )
        return False
    print(
        f"Waiting for App Store Connect to list build {build_number} "
        f"({version}) so What to Test can be set",
        flush=True,
    )
    try:
        app_id = lookup_app_id(fetch)
        build_id = poll_uploaded_build(
            fetch,
            app_id=app_id,
            short_version=version,
            build_number=build_number,
            timeout=timeout,
            interval=interval,
            monotonic=monotonic,
            sleep=sleep,
        )
        if build_id is None:
            print_what_to_test_fallback(build_number, notes_path)
            return False
        action = set_what_to_test(fetch, build_id=build_id, notes=notes)
    except SystemExit as exc:
        print_what_to_test_api_failure(exc, build_number, notes_path)
        return False
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        print_what_to_test_api_failure(exc, build_number, notes_path)
        return False
    print(
        f"What to Test for build {build_number} sent to App Store Connect ({action})",
        flush=True,
    )
    return True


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
    # --check does not contact Apple, so the profile is resolved after it.
    identity = code_sign_identity()
    auth = provisioning_auth_args()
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
    installed = None
    if identity == "Apple Distribution":
        specifier = os.environ.get("IOS_PROVISIONING_PROFILE_SPECIFIER", "").strip()
        if specifier:
            installed = distribution_profile_name(
                specifier=specifier, local_ders=[], fetch=None,
            )
        else:
            if not any(flag == "-authenticationKeyPath" for flag in auth):
                raise SystemExit(
                    "error: Apple Distribution signing needs an installed App Store "
                    "profile or an App Store Connect API key"
                )
            key_path = Path(os.environ["APP_STORE_CONNECT_API_KEY_PATH"].strip())
            token = asc_jwt(
                key_path,
                os.environ["APP_STORE_CONNECT_API_KEY_ID"].strip(),
                os.environ["APP_STORE_CONNECT_ISSUER_ID"].strip(),
            )

            def fetch(method: str, path: str, body: dict | None) -> dict:
                url = path if path.startswith("https://") else ASC_API + path
                return asc_json(method, url, token, body)

            installed = distribution_profile_name(
                specifier="",
                local_ders=keychain_distribution_ders(),
                fetch=fetch,
            )
        print(f"provisioning profile: {installed.name}", flush=True)
        if installed.xcode_managed:
            print("Xcode-managed profile: automatic signing", flush=True)
    xcode_managed = installed is not None and installed.xcode_managed
    # A manual profile name is passed through. An Xcode-managed profile is
    # installed for Xcode to find, and the command stays automatic.
    profile_name = None if installed is None or xcode_managed else installed.name
    settings = archive_signing_settings(
        team, identity, profile_name, xcode_managed=xcode_managed,
    )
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
    if profile_name:
        apply_manual_signing(project, profile_name)
    # Godot writes MinimumOSVersion 15.0 into the framework. The binary is 16.0.
    align_rust_framework(project)
    dsyms = symbolicate_export(project, stage / "dSYMs")
    info = project / APP / f"{APP}-Info.plist"
    with info.open("rb") as f:
        metadata = plistlib.load(f)
    metadata["CFBundleVersion"] = args.build_number
    # Godot 4.8 leaves CFBundleShortVersionString as $(MARKETING_VERSION)
    # until xcodebuild archive substitutes MARKETING_VERSION. Resolve the
    # uploaded marketing version from the archived app after that.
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
        "The notes above are copied next to the archive as a backup. "
        "After a successful upload with an App Store Connect API key, "
        "they are sent to the build's en-US What to Test field.",
        flush=True,
    )
    # A distribution archive always exports an IPA, so a run with upload left
    # off still produces the App Store-signed package. altool runs only for
    # --upload. A local development archive without --upload stops at the
    # xcarchive, as before.
    if args.upload or installed is not None:
        via_altool = any(flag == "-authenticationKeyPath" for flag in auth) or not args.upload
        options = stage / "ExportOptions.plist"
        with options.open("wb") as f:
            plistlib.dump(
                export_options(
                    team,
                    external=args.external,
                    via_altool=via_altool,
                    profile_name=profile_name,
                ),
                f,
            )
        export_dir = stage / "ipa" if via_altool else stage / "upload"
        run(
            "xcodebuild", "-exportArchive", "-archivePath", archive,
            "-exportOptionsPlist", options, "-exportPath", export_dir,
            *auth,
        )
        if args.upload and via_altool:
            ipa = exported_ipa(export_dir)
            upload_ipa(
                ipa,
                key_id=os.environ["APP_STORE_CONNECT_API_KEY_ID"].strip(),
                issuer=os.environ["APP_STORE_CONNECT_ISSUER_ID"].strip(),
                key_path=Path(os.environ["APP_STORE_CONNECT_API_KEY_PATH"].strip()),
            )
        if args.upload:
            print("Uploaded. Wait for Apple processing, then assign the build to a TestFlight group.")
            try:
                short_version = resolve_marketing_version(
                    archive=archive,
                    exported_plist=info,
                )
            except SystemExit as exc:
                print_what_to_test_api_failure(exc, args.build_number, staged_notes)
                return
            print(f"marketing version: {short_version}", flush=True)
            fetch = asc_fetch_from_env() if asc_credentials_configured() else None
            publish_what_to_test(
                notes=notes,
                build_number=args.build_number,
                short_version=short_version,
                staged_notes=staged_notes,
                fetch=fetch,
            )
        else:
            print(f"Exported {exported_ipa(export_dir)} (not uploaded)", flush=True)

if __name__ == "__main__":
    main()
