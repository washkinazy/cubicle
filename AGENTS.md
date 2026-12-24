# Working on Cubicle

Cubicle is a Linux Wayland shell. See [README.md](README.md) for development and installation, [CONTRIBUTING.md](CONTRIBUTING.md) for the contributor workflow, and [the architecture notes](docs/architecture.md) for component boundaries.

## Repository map

- `src/main.rs` dispatches CLI commands. `src/app.rs` owns the Iced runtime, subscriptions, and window routing.
- `src/components/` contains peer shell components. Each component owns its state and behavior. The bar presents controls for other components through their typed interfaces.
- `src/compositor/` translates Umbriel and niri IPC into shared models. Probe Wayland capabilities for features that depend on optional protocols.
- `src/config.rs` owns YAML defaults, loading, and validation. Keep option definitions aligned with `config.example.yaml` and [the config reference](docs/configuration.md).
- `src/ui/` contains reusable presentation and theme helpers. `packaging/` and `scripts/` contain the systemd unit and installer.

## Branch and review workflow

1. Start each change on a feature branch. Use the `codex/` prefix for agent-created branches unless the user asks for another name. Keep all edits and fixes on that branch.
2. Assign a planning agent to read the relevant code and define scope, assumptions, and acceptance checks. Complete the plan before implementation.
3. Assign an implementation agent to make the change and hand off the implementation, design decisions, and known limitations. Choose the intended PR title and run `just prepare-pr 'PR title'` before testing and audit. Titles beginning with `feat:` or `feat(scope):` select a minor bump. Other ordinary titles select a patch bump. Use `just version-major` only for a requested major release and use the `release: vX.0.0` title it prints. Commit the synchronized Cargo version files with the change.
4. Assign a separate testing agent to verify the acceptance checks, run the available checks, and add regression coverage where needed. Record commands, outcomes, and checks that could not run.
5. Assign a separate audit agent to review the tested diff for correctness, security, maintainability, and repository conventions. Resolve findings on the feature branch. Rerun affected tests and have the auditor review the fixes.
6. After testing and audit, push the feature branch and open a draft GitHub pull request targeting `main`. Summarize the change and validation in its description. Keep agent handoffs, audit findings, and status updates in chat. Do not post PR comments or GitHub reviews.
7. Mark the PR ready and merge it through GitHub only after the required `Rust validation` check and any other required checks pass for the audited PR head. If `main` advances before the merge, update the feature branch and rerun `just prepare-pr` with the same title. For any head change, test and audit the refreshed revision and wait for fresh checks. Use a head commit guard when merging with the CLI. Do not push directly to `main` or bypass GitHub's merge requirements.
8. After GitHub reports the merge, run `just sync-main` and verify the local version with `just version-check`. The validated push to `main` publishes the matching GitHub Release. Fetch tags again after it finishes if the release job was still running at the first sync. Report the PR link and any verification limits in chat.

## Conventions

- Use Rust 2024 and keep `Cargo.lock` checked in. Keep protocol types inside the adapters and services that use them. Prefer safe Rust and document the safety invariants of any necessary FFI.
- Keep blocking IPC, D-Bus requests, image decoding, and filesystem work off the UI update path. Prefer subscriptions and one-shot deadlines. When a source requires polling, bound the interval and lifetime and document the reason.
- Treat session D-Bus payloads, compositor events, paths, clipboard data, and image inputs as external data. Bound their size and lifetime. Pass subprocess arguments directly as argv. Preserve ownership checks when exposing actions over IPC.
- When adding a settings writer, validate with the same parser as `cubicle check-config`. Commit complete files atomically and preserve other edits or report a conflict. Keep the last valid state when a watched config becomes invalid.
- If you add or change a config option, update its defaults, `config.example.yaml`, and [the config reference](docs/configuration.md) together. The CLI embeds the example as its init template.
- Run `just check` before the audit. Exercise changed Wayland surfaces in both nested or disposable Umbriel and niri sessions. Use shared Wayland protocols for features that both compositors support and document capability-dependent behavior. Use temporary config and runtime directories, fake mutating commands, and fixture media or clipboard data. Keep personal content, real hostnames, and local paths out of screenshots and fixtures.
- Run private D-Bus tests in GitHub Actions when testing from the SELinux-enforcing sandbox with `NoNewPrivs`. Starting `dbus-run-session` from that sandbox can trigger host SELinux alerts. A nested Wayland test that does not exercise D-Bus can run with both bus addresses pointed at unused temporary paths.
