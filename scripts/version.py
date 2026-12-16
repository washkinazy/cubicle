"""Prepare and validate Cubicle's SemVer metadata on a feature branch."""

import argparse
import os
from pathlib import Path
import re
from stat import S_IMODE
import subprocess
import sys
from tempfile import NamedTemporaryFile
import tomllib


ROOT = Path(__file__).resolve().parent.parent
BASE = "origin/main"
FILES = ("Cargo.toml", "Cargo.lock")
CORE = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)")
FEATURE = re.compile(r"^feat(?:\([^\r\n()]+\))?:")
BREAKING = re.compile(r"^[a-z]+(?:\([^\r\n()]+\))?!:")
RELEASE = re.compile(r"release: v(\S+)")
TABLE = re.compile(r"(?m)^[ \t]*(\[\[?[^\r\n\]]+\]\]?)[ \t]*(?:#[^\r\n]*)?\r?$")
VERSION = re.compile(r"(?m)^[ \t]*version[ \t]*=[ \t]*(?P<quote>['\"])(?P<value>[^'\"\r\n]+)(?P=quote)[ \t]*(?:#[^\r\n]*)?\r?$")


def parse_version(value):
    match = CORE.fullmatch(value) if isinstance(value, str) else None
    if match is None:
        raise ValueError(f"expected a MAJOR.MINOR.PATCH version, got {value!r}")
    return tuple(map(int, match.groups()))


def describe(version):
    return ".".join(map(str, version))


def expected_version(base, title):
    major, minor, patch = base
    if title.startswith("release:"):
        release = RELEASE.fullmatch(title)
        next_major = (major + 1, 0, 0)
        if release is None or parse_version(release[1]) != next_major:
            raise ValueError(f"expected the major PR title 'release: v{describe(next_major)}'")
        return next_major
    if BREAKING.match(title):
        raise ValueError("use just version-major and the printed release title for a major bump")
    if FEATURE.match(title):
        return major, minor + 1, 0
    return major, minor, patch + 1


def git(*args):
    return subprocess.run(
        ["git", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE
    ).stdout.decode("utf-8")


def read_files(base=None):
    if base is None:
        return tuple((ROOT / name).read_bytes().decode("utf-8") for name in FILES)
    revision = git("rev-parse", "--verify", "--end-of-options", f"{base}^{{commit}}").strip()
    return tuple(git("show", f"{revision}:{file}") for file in FILES)


def package_versions(files):
    manifest, lock = (tomllib.loads(content) for content in files)
    root = manifest["package"]
    if root.get("name") != "cubicle":
        raise ValueError("Cargo.toml package must be cubicle")
    packages = lock["package"]
    local = [
        index for index, package in enumerate(packages)
        if package.get("name") == "cubicle" and "source" not in package
    ]
    if len(local) != 1:
        raise ValueError("Cargo.lock must contain one local cubicle package")
    index = local[0]
    return parse_version(root["version"]), parse_version(packages[index]["version"]), index, len(packages)


def checked_version(files):
    manifest, lock, _, _ = package_versions(files)
    if manifest != lock:
        raise ValueError(f"Cargo.toml version {describe(manifest)} differs from Cargo.lock version {describe(lock)}")
    return manifest


def replace_version(content, heading, index, count, old, new):
    headers = list(TABLE.finditer(content))
    matching = [position for position, header in enumerate(headers) if header[1] == heading]
    if len(matching) != count:
        raise ValueError(f"unexpected layout for {heading} tables")
    position = matching[index]
    start = headers[position].end()
    stop = headers[position + 1].start() if position + 1 < len(headers) else len(content)
    lines = list(VERSION.finditer(content, start, stop))
    if len(lines) != 1 or lines[0]["value"] != describe(old):
        raise ValueError(f"could not identify the version field in {heading}")
    start, stop = lines[0].span("value")
    return content[:start] + describe(new) + content[stop:]


def apply_version(files, version):
    manifest, lock, index, count = package_versions(files)
    updated = (
        replace_version(files[0], "[package]", 0, 1, manifest, version),
        replace_version(files[1], "[[package]]", index, count, lock, version),
    )
    if checked_version(updated) != version:
        raise ValueError("could not update both package versions")

    # Stage both files before replacing either one. Repeating the operation
    # recalculates from the same base and repairs an interrupted replacement.
    staged = []
    try:
        for name, original, replacement in zip(FILES, files, updated):
            if original == replacement:
                continue
            path = ROOT / name
            if path.is_symlink() or not path.is_file():
                raise ValueError(f"{name} must be a regular file")
            with NamedTemporaryFile(dir=ROOT, delete=False) as temp:
                staged.append((Path(temp.name), path))
                os.fchmod(temp.fileno(), S_IMODE(path.stat().st_mode))
                temp.write(replacement.encode("utf-8"))
        for temp, path in staged:
            temp.replace(path)
    finally:
        for temp, _ in staged:
            temp.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    check = commands.add_parser("check", help="validate package metadata and optionally a PR bump")
    check.add_argument("--base")
    check.add_argument("--title")
    check.add_argument("--number", action="store_true", help="print only the version number")
    prepare = commands.add_parser("prepare", help="prepare a feature branch's patch or minor bump")
    prepare.add_argument("title")
    prepare.add_argument("--base", default=BASE)
    major = commands.add_parser("major", help="explicitly prepare the next major release")
    major.add_argument("--base", default=BASE)
    args = parser.parse_args()

    try:
        if args.command == "check" and (args.base is None) != (args.title is None):
            parser.error("check --base and --title must be used together")
        files = read_files()
        if args.command == "check":
            version = checked_version(files)
            if args.base is not None:
                expected = expected_version(checked_version(read_files(args.base)), args.title)
                if version != expected:
                    raise ValueError(f"expected version {describe(expected)} for this PR, got {describe(version)}")
        else:
            branch = git("branch", "--show-current").strip()
            if branch in ("", "main"):
                raise ValueError("prepare versions on a feature branch")
            base = checked_version(read_files(args.base))
            if args.command == "major":
                version = (base[0] + 1, 0, 0)
                apply_version(files, version)
                print(f"Use PR title 'release: v{describe(version)}'")
            else:
                version = expected_version(base, args.title)
                if args.title.startswith("release:"):
                    if checked_version(files) != version:
                        raise ValueError("run just version-major to prepare a major release")
                else:
                    apply_version(files, version)
        print(describe(version) if args.command == "check" and args.number else f"Cubicle {describe(version)}")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"version: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
