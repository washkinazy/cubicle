#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify that release metadata agrees and print the packaged version."""

import argparse
import json
from pathlib import Path
import re
import tomllib

ROOT = Path(__file__).resolve().parents[1]
SPEC = "packaging/cubicle.spec"
SEMVER = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"


def checked_version():
    version = (ROOT / "VERSION").read_text().strip()
    if not re.fullmatch(SEMVER, version):
        raise ValueError("VERSION must contain a literal MAJOR.MINOR.PATCH")
    manifest = json.loads((ROOT / ".release-please-manifest.json").read_text())
    if manifest["."] != version:
        raise ValueError("Release Please manifest version must match VERSION")
    spec = (ROOT / SPEC).read_text()
    if re.findall(r"^Version:[ \t]+(\S+)[ \t]*$", spec, re.MULTILINE) != [version]:
        raise ValueError(f"{SPEC} must contain one Version field matching VERSION")
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    packages = [
        package["version"] for package in lock["package"]
        if package["name"] == "cubicle" and "source" not in package
    ]
    if manifest["package"]["version"] != version or packages != [version]:
        raise ValueError("Cargo.toml and the local Cargo.lock package must match VERSION")
    return version


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("check",))
    parser.add_argument("--number", action="store_true")
    parser.add_argument("--tag")
    args = parser.parse_args()
    try:
        version = checked_version()
        if args.tag is not None and args.tag != f"v{version}":
            raise ValueError(f"tag {args.tag} does not match v{version}")
    except (KeyError, OSError, ValueError) as error:
        parser.exit(1, f"version: {error}\n")
    print(version)


if __name__ == "__main__":
    main()
