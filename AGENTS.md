# Working on Cubicle

Cubicle is a Linux Wayland shell. Keep the panel, compositor IPC, tray D-Bus service, and configuration independently testable. The development and installation commands are in [README.md](README.md). See [the architecture notes](docs/architecture.md) for the module boundaries.

## Branch and review workflow

1. Start each change on a feature branch. Use the `codex/` prefix for agent-created branches unless the user asks for another name. Keep all edits and fixes on that branch.
2. Assign a planning agent to read the relevant code and define scope, assumptions, and acceptance checks. Complete the plan before implementation.
3. Assign an implementation agent to make the change and hand off the implementation, design decisions, and known limitations.
4. Assign a separate testing agent to verify the acceptance checks, run the available checks, and add regression coverage where needed. Record commands, outcomes, and checks that could not run.
5. Assign a separate audit agent to review the tested diff for correctness, security, maintainability, and repository conventions. Resolve findings on the feature branch. Rerun affected tests and have the auditor review the fixes.
6. After testing and audit, push the feature branch and open a draft GitHub pull request targeting `main`. Summarize the change and validation in its description. Keep agent handoffs, audit findings, and status updates in chat. Do not post PR comments or GitHub reviews.
7. Mark the PR ready and merge it through GitHub only after the required `Rust validation` check and any other required checks pass for the audited PR head. If the head changes, test and audit the changes and wait for fresh checks. Use a head commit guard when merging with the CLI. Do not push directly to `main` or bypass GitHub's merge requirements.
8. Verify GitHub reports the PR merged into `main` and report the PR link and any verification limits in chat.

## Conventions

- Use Rust 2024 and commit `Cargo.lock`. Keep protocol types inside the adapters and services that use them.
- Keep IPC and D-Bus work off the UI update path. Test protocol parsing with fixtures or isolated sockets.
- If you add or change a config option, update its defaults, `config.example.toml`, and [the config reference](docs/configuration.md) together. The CLI embeds the example as its init template.
- Use temporary config and runtime directories for tests. Start a nested or disposable compositor for checks that change workspace focus.
- Run the private D-Bus test in GitHub Actions when testing from an SELinux-enforcing sandbox with `NoNewPrivs`. Starting `dbus-run-session` from that sandbox can trigger host SELinux alerts. A nested Wayland test that does not exercise D-Bus can run with both bus addresses pointed at unused temporary paths.
