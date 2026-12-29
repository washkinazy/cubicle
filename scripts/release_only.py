#!/usr/bin/env python3
"""Check that a generated release PR changes only release metadata."""

import json
import re
import subprocess
import tomllib


def read(ref, path):
    return subprocess.check_output(["git", "show", f"{ref}:{path}"], text=True)


def normalized(path, text):
    if path == "Cargo.toml":
        data = tomllib.loads(text)
        data["package"].pop("version")
        return data
    if path == "Cargo.lock":
        data = tomllib.loads(text)
        for package in data["package"]:
            if "source" not in package and package["name"] == "cubicle":
                package.pop("version")
        return data
    if path == "packaging/cubicle.spec":
        return re.sub(r"^Version:.*$", "Version:", text, flags=re.MULTILINE)
    if path == ".release-please-manifest.json":
        data = json.loads(text)
        data.pop(".")
        return data
    return None


def changed_paths(base, head):
    return (
        subprocess.check_output(
            ["git", "diff", "--no-renames", "--name-only", "-z", base, head], text=True
        )
        .rstrip("\0")
        .split("\0")
    )


def release_only(base, head):
    paths = changed_paths(base, head)
    allowed = {
        "VERSION",
        "CHANGELOG.md",
        "Cargo.toml",
        "Cargo.lock",
        "packaging/cubicle.spec",
        ".release-please-manifest.json",
    }
    if not {"VERSION", ".release-please-manifest.json"} <= set(paths) <= allowed:
        return False
    for path in paths:
        before, after = read(base, path), read(head, path)
        if normalized(path, before) != normalized(path, after):
            return False
    return True
