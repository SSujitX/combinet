#!/usr/bin/env python3
"""Combinet's version lives in one file: VERSION (X.Y.Z).

This script keeps everything else in step with it.

  python scripts/version.py show              print the version
  python scripts/version.py bump patch|minor|major
  python scripts/version.py set 1.2.3
  python scripts/version.py sync              copy VERSION into Cargo.toml / Cargo.lock
  python scripts/version.py check             fail if anything disagrees with VERSION

Every crate takes its version from [workspace.package] in Cargo.toml, so
the workspace version and the Combinet entries in Cargo.lock are all there is
to update.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VERSION_FILE = ROOT / "VERSION"
CARGO_TOML = ROOT / "Cargo.toml"
CARGO_LOCK = ROOT / "Cargo.lock"
SEMVER = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")
WORKSPACE_VERSION = re.compile(r'(\[workspace\.package\][^\[]*?\nversion\s*=\s*")([^"]+)(")', re.S)
LOCK_ENTRY = re.compile(r'(\[\[package\]\]\nname = "combinet-[a-z-]+"\nversion = ")([^"]+)(")')


def read_version() -> str:
    version = VERSION_FILE.read_text(encoding="utf-8").strip()
    if not SEMVER.match(version):
        sys.exit(f"VERSION must be X.Y.Z, got {version!r}")
    return version


def write_text(path: Path, text: str) -> None:
    path.write_text(text, encoding="utf-8", newline="\n")


def sync(version: str) -> None:
    toml = CARGO_TOML.read_text(encoding="utf-8")
    toml, n = WORKSPACE_VERSION.subn(rf"\g<1>{version}\g<3>", toml)
    if n != 1:
        sys.exit("could not find version in [workspace.package] of Cargo.toml")
    write_text(CARGO_TOML, toml)
    if CARGO_LOCK.exists():
        lock = CARGO_LOCK.read_text(encoding="utf-8")
        write_text(CARGO_LOCK, LOCK_ENTRY.sub(rf"\g<1>{version}\g<3>", lock))


def check(version: str) -> None:
    problems = []
    match = WORKSPACE_VERSION.search(CARGO_TOML.read_text(encoding="utf-8"))
    if not match or match.group(2) != version:
        problems.append(f"Cargo.toml workspace version is {match.group(2) if match else 'missing'}")
    if CARGO_LOCK.exists():
        for m in LOCK_ENTRY.finditer(CARGO_LOCK.read_text(encoding="utf-8")):
            if m.group(2) != version:
                problems.append(f"Cargo.lock: {m.group(0).splitlines()[1]} is {m.group(2)}")
    if problems:
        sys.exit(f"out of sync with VERSION {version}:\n  " + "\n  ".join(problems))
    print(f"all versions match {version}")


def bump(version: str, part: str) -> str:
    major, minor, patch = (int(x) for x in SEMVER.match(version).groups())
    if part == "major":
        return f"{major + 1}.0.0"
    if part == "minor":
        return f"{major}.{minor + 1}.0"
    if part == "patch":
        return f"{major}.{minor}.{patch + 1}"
    if part == "current":
        return version
    sys.exit(f"bump must be current, patch, minor or major, not {part!r}")


def main(argv: list[str]) -> None:
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__)
        return
    command, args = argv[0], argv[1:]
    version = read_version()
    if command == "show":
        print(version)
    elif command == "check":
        check(version)
    elif command == "sync":
        sync(version)
        print(f"synced {version}")
    elif command in ("bump", "set"):
        if len(args) != 1:
            sys.exit(f"usage: version.py {command} <value>")
        new = bump(version, args[0]) if command == "bump" else args[0]
        if not SEMVER.match(new):
            sys.exit(f"not a version: {new!r}")
        write_text(VERSION_FILE, new + "\n")
        sync(new)
        print(f"{version} -> {new}")
    else:
        sys.exit(f"unknown command {command!r}; see --help")


if __name__ == "__main__":
    main(sys.argv[1:])
