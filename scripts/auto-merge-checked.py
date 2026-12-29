#!/usr/bin/env python3
"""Select a checked, ready owner, release, or Cargo Dependabot pull request."""

import json
import os
from pathlib import Path
import subprocess

from release_only import release_only

RELEASE_BRANCH = "release-please--branches--main"
DEPENDABOT_ID = 49699333
MERGE_WORKFLOWS = {"Validation", "Compositor smoke", "Auto-merge PR ready"}
SMOKE_FILES = {
    ".github/workflows/compositor-smoke.yml",
    "Cargo.lock",
    "Cargo.toml",
    "scripts/smoke-compositor.py",
}


def event_head(event):
    run = event["workflow_run"]
    if (
        run["name"] in MERGE_WORKFLOWS
        and run["event"] == "pull_request"
        and run["conclusion"] == "success"
        and (run["head_repository"] or {}).get("id") == event["repository"]["id"]
    ):
        return run["head_branch"], run["head_sha"]
    return None


def owner_authored(pr, repo):
    return (pr["user"] or {}).get("id") == repo["owner"]["id"]


def cargo_dependabot(pr):
    author = pr["user"] or {}
    return (
        author.get("id") == DEPENDABOT_ID
        and author.get("type") == "Bot"
        and pr["head"]["ref"].startswith("dependabot/cargo/")
    )


def eligible(pr, repo, branch, head):
    return (
        pr["state"] == "open"
        and not pr["draft"]
        and (owner_authored(pr, repo) or cargo_dependabot(pr))
        and pr["base"]["ref"] == "main"
        and pr["base"]["repo"]["id"] == repo["id"]
        and pr["head"]["ref"] == branch
        and pr["head"]["sha"] == head
        and (pr["head"]["repo"] or {}).get("id") == repo["id"]
    )


def only_cargo_files(files):
    return all(
        file["changeType"] == "MODIFIED" and file["path"] in {"Cargo.lock", "Cargo.toml"}
        for file in files
    )


def needs_smoke(paths):
    # Match compositor-smoke.yml's pull_request path filter.
    return any(path in SMOKE_FILES or path.startswith(("src/", "vendor/")) for path in paths)


def checks_passed(view, head):
    if view["headRefOid"] != head or view["mergeStateStatus"] != "CLEAN":
        return False
    files = view["files"]
    if not 0 < len(files) == view["changedFiles"]:
        return False

    checks = view["statusCheckRollup"]

    def successful(workflow, name):
        return any(
            check.get("workflowName") == workflow
            and check.get("name") == name
            and check["status"] == "COMPLETED"
            and check["conclusion"] == "SUCCESS"
            for check in checks
        )

    if not successful("Validation", "Rust validation"):
        return False
    if needs_smoke(file["path"] for file in files) and not successful(
        "Compositor smoke", "niri in headless Weston"
    ):
        return False
    return all(
        (
            check["status"] == "COMPLETED"
            and check["conclusion"] in {"SUCCESS", "SKIPPED"}
        )
        if check["__typename"] == "CheckRun"
        else check.get("state") == "SUCCESS"
        for check in checks
    )


def verified_release(pr, repo):
    if not owner_authored(pr, repo) or not any(
        label["name"] == "autorelease: pending" for label in pr["labels"]
    ):
        return False
    base, head = pr["base"]["sha"], pr["head"]["sha"]
    subprocess.run(["git", "fetch", "origin", base, head], check=True)
    ancestor = subprocess.check_output(["git", "merge-base", base, head], text=True).strip()
    return release_only(ancestor, head)


def gh_json(*args):
    return json.loads(subprocess.check_output(["gh", *args], text=True))


def main():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
    candidate = event_head(event)
    if candidate is None:
        return
    branch, head = candidate
    repo = event["repository"]
    owner = repo["owner"]["login"]
    prs = gh_json(
        "api",
        "--method",
        "GET",
        f"repos/{repo['full_name']}/pulls",
        "-f",
        "state=open",
        "-f",
        "base=main",
        "-f",
        f"head={owner}:{branch}",
    )
    for pr in prs:
        if not eligible(pr, repo, branch, head):
            continue
        number = pr["number"]
        view = gh_json(
            "pr", "view", str(number), "--json",
            "headRefOid,mergeStateStatus,statusCheckRollup,changedFiles,files",
        )
        if not checks_passed(view, head):
            continue
        if cargo_dependabot(pr) and not only_cargo_files(view["files"]):
            continue
        if branch == RELEASE_BRANCH and not verified_release(pr, repo):
            continue
        with Path(os.environ["GITHUB_OUTPUT"]).open("a") as output:
            output.write(f"number={number}\nhead={head}\n")
        return


if __name__ == "__main__":
    main()
