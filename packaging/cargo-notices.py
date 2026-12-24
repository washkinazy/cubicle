"""Collect the notices shipped with Cargo's resolved Fedora dependencies."""

import json
from pathlib import Path
import shutil
import subprocess
import sys


NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")


def main():
    output = Path(sys.argv[1])
    output.mkdir()
    platform = subprocess.check_output(["rustc", "--print", "host-tuple"], text=True).strip()
    metadata = subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", platform,
    ])
    for package in json.loads(metadata)["packages"]:
        if package["source"] is None:
            continue
        root = Path(package["manifest_path"]).parent
        notices = {
            path for path in root.iterdir()
            if path.is_file() and path.name.upper().startswith(NOTICE_PREFIXES)
        }
        if package["license_file"]:
            notices.add(root / package["license_file"])
        if notices:
            destination = output / f"{package['name']}-{package['version']}"
            destination.mkdir()
            for path in sorted(notices):
                shutil.copyfile(path, destination / path.name)


if __name__ == "__main__":
    main()
