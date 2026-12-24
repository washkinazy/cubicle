"""Exercise version preparation and validation in a disposable Git repository."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


MANIFEST = '''[package] # local crate
name = "cubicle"
version = '2.8.7' # update this value only

[dependencies]
cubicle = { version = "2.8.7" }
'''.replace("\n", "\r\n").encode()

LOCK = b'''# Cargo lockfile
version = 4

[[package]]
name = "cubicle"
version = "2.8.7"
source = "registry+https://example.test/index"

[[package]] # workspace crate
name = "cubicle"
version = '2.8.7' # update this value only

[[package]]
name = "cubicle-tools"
version = "2.8.7"
'''

SPEC = b'''Name:           cubicle
Version:        2.8.7
Release:        1%{?dist}

%changelog
* Thu Dec 24 2026 Fixture - 2.8.7-1
- Initial package
'''


class VersionTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.env = os.environ.copy()
        self.env.pop("GIT_DIR", None)
        self.env.pop("GIT_WORK_TREE", None)
        scripts = self.root / "scripts"
        scripts.mkdir()
        shutil.copyfile(Path(__file__).with_name("version.py"), scripts / "version.py")
        self.manifest = self.root / "Cargo.toml"
        self.lock = self.root / "Cargo.lock"
        self.manifest.write_bytes(MANIFEST)
        self.lock.write_bytes(LOCK)
        self.git("init", "-q", "-b", "main")
        self.git("add", "Cargo.toml", "Cargo.lock")
        self.git("commit", "-qm", "Fixture release")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.git("switch", "-qc", "codex/fixture")
        self.spec = self.root / "packaging" / "cubicle.spec"
        self.spec.parent.mkdir()
        self.spec.write_bytes(SPEC)

    def git(self, *args):
        return subprocess.run(
            [
                "git", "-c", "user.name=Version Fixture", "-c", "user.email=fixture@example.test",
                "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args,
            ],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()

    def cli(self, *args, error=None):
        result = subprocess.run(
            [sys.executable, "scripts/version.py", *args],
            cwd=self.root,
            env=self.env,
            capture_output=True,
            text=True,
        )
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(error, result.stderr)
        return result.stdout.strip()

    def assert_version(self, number):
        self.assertEqual(self.cli("check", "--number"), number)
        target = b"'2.8.7' # update this value only"
        replacement = target.replace(b"2.8.7", number.encode())
        for path, original in [(self.manifest, MANIFEST), (self.lock, LOCK)]:
            self.assertEqual(path.read_bytes(), original.replace(target, replacement))
        self.assertEqual(
            self.spec.read_bytes(),
            SPEC.replace(b"Version:        2.8.7", b"Version:        " + number.encode()),
        )

    def test_patch_and_minor_preparation_only_update_the_local_version(self):
        self.manifest.chmod(0o640)
        self.cli("prepare", "fix: preserve dependency versions")
        self.assert_version("2.8.8")
        self.cli("prepare", "fix: preserve dependency versions")
        self.assert_version("2.8.8")
        self.assertEqual(self.manifest.stat().st_mode & 0o777, 0o640)

        for title in ["feat: support a feature", "feat(bar): support a feature"]:
            self.cli("prepare", title)
            self.assert_version("2.9.0")
            self.cli("check", "--base=origin/main", f"--title={title}")

    def test_check_detects_stale_and_inconsistent_versions(self):
        title = "fix: verify the active base"
        self.cli("check", "--base=origin/main", f"--title={title}", error="expected version 2.8.8")
        self.cli("prepare", title)
        self.git("add", "Cargo.toml", "Cargo.lock", "packaging/cubicle.spec")
        self.git("commit", "-qm", "Updated fixture base")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.cli("check", "--base=origin/main", f"--title={title}", error="expected version 2.8.9")
        self.cli("prepare", title)
        self.assert_version("2.8.9")
        self.spec.write_bytes(SPEC)
        self.cli("check", error="differs from packaging/cubicle.spec version")
        self.cli("prepare", title)
        self.assert_version("2.8.9")

        self.lock.write_bytes(LOCK)
        self.cli("check", error="differs from Cargo.lock version")
        self.cli("prepare", title)
        self.assert_version("2.8.9")
        self.manifest.write_bytes(MANIFEST.replace(b"'2.8.7'", b"'02.8.9'"))
        self.cli("check", error="expected a MAJOR.MINOR.PATCH version")

    def test_major_requires_an_explicit_preparation_and_exact_title(self):
        title = "release: v3.0.0"
        self.cli("prepare", title, error="run just version-major")
        self.cli("prepare", "feat!: a breaking feature", error="use just version-major")
        self.cli("prepare", "release: v3.0.1", error=f"expected the major PR title '{title}'")
        self.assertIn(title, self.cli("major"))
        self.assert_version("3.0.0")
        self.cli("prepare", title)
        self.cli("check", "--base=origin/main", f"--title={title}")
        self.assert_version("3.0.0")

        self.git("switch", "-q", "main")
        self.cli("major", error="prepare versions on a feature branch")
        self.cli("prepare", "fix: safeguard main", error="prepare versions on a feature branch")


if __name__ == "__main__":
    unittest.main()
