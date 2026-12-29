#!/usr/bin/env python3
"""Test Cubicle's checked merge selection."""

from pathlib import Path
from runpy import run_path
import unittest

selection = run_path(str(Path(__file__).with_name("auto-merge-checked.py")))
HEAD = "1" * 40
REPO = {"id": 1, "owner": {"id": 2}}
OWNER_PR = {
    "state": "open",
    "draft": False,
    "user": {"id": 2, "type": "User"},
    "base": {"ref": "main", "repo": {"id": 1}},
    "head": {"ref": "topic", "sha": HEAD, "repo": {"id": 1}},
}
RUST = {
    "__typename": "CheckRun",
    "workflowName": "Validation",
    "name": "Rust validation",
    "status": "COMPLETED",
    "conclusion": "SUCCESS",
}
SMOKE = {
    **RUST,
    "workflowName": "Compositor smoke",
    "name": "niri in headless Weston",
}


def view(path, checks):
    return {
        "headRefOid": HEAD,
        "mergeStateStatus": "CLEAN",
        "statusCheckRollup": list(checks),
        "changedFiles": 1,
        "files": [{"changeType": "MODIFIED", "path": path}],
    }


class CheckedMergeTests(unittest.TestCase):
    def test_only_ready_owned_current_heads_enter_the_merge_gate(self):
        eligible = selection["eligible"]
        self.assertTrue(eligible(OWNER_PR, REPO, "topic", HEAD))
        self.assertFalse(eligible({**OWNER_PR, "draft": True}, REPO, "topic", HEAD))
        self.assertFalse(eligible(OWNER_PR, REPO, "topic", "2" * 40))
        self.assertFalse(eligible({
            **OWNER_PR, "user": {"id": 5, "type": "User"},
        }, REPO, "topic", HEAD))
        self.assertFalse(eligible({
            **OWNER_PR, "head": {**OWNER_PR["head"], "repo": {"id": 8}},
        }, REPO, "topic", HEAD))

    def test_successful_pull_request_smoke_can_recheck_a_head(self):
        event = {
            "repository": REPO,
            "workflow_run": {
                "name": "Compositor smoke",
                "event": "pull_request",
                "conclusion": "success",
                "head_repository": REPO,
                "head_branch": "topic",
                "head_sha": HEAD,
            },
        }
        self.assertEqual(selection["event_head"](event), ("topic", HEAD))
        event["workflow_run"]["event"] = "workflow_dispatch"
        self.assertIsNone(selection["event_head"](event))

    def test_smoke_is_required_before_its_check_is_registered(self):
        for path in ("Cargo.toml", "Cargo.lock", "src/app.rs", "vendor/test.rs"):
            with self.subTest(path=path):
                self.assertFalse(selection["checks_passed"](view(path, [RUST]), HEAD))
                self.assertTrue(selection["checks_passed"](view(path, [RUST, SMOKE]), HEAD))

    def test_unrelated_pr_does_not_need_compositor_smoke(self):
        self.assertTrue(selection["checks_passed"](view("README.md", [RUST]), HEAD))

    def test_pending_failed_or_stale_checks_do_not_merge(self):
        self.assertFalse(selection["checks_passed"](view("README.md", []), HEAD))
        self.assertFalse(selection["checks_passed"](view("Cargo.toml", [RUST, {
            **SMOKE, "conclusion": "FAILURE",
        }]), HEAD))
        self.assertFalse(selection["checks_passed"](view("README.md", [RUST]), "2" * 40))
        self.assertFalse(selection["checks_passed"]({
            **view("README.md", [RUST]), "changedFiles": 2,
        }, HEAD))

    def test_dependabot_is_limited_to_cargo_updates(self):
        self.assertTrue(selection["only_cargo_files"](view("Cargo.toml", [RUST, SMOKE])["files"]))
        self.assertFalse(selection["only_cargo_files"](view("src/app.rs", [RUST, SMOKE])["files"]))


if __name__ == "__main__":
    unittest.main()
