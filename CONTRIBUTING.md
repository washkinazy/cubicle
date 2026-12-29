# Contributing to Cubicle

Cubicle is a Rust Wayland shell for Umbriel and niri. See the [architecture notes](docs/architecture.md) for component boundaries and the [README](README.md) for dependencies and setup.

## Validate changes

```sh
just fmt
just check
```

Use the relevant [smoke test](docs/testing.md) for changes to shell surfaces and protocols. Use a nested compositor, temporary configuration, and fake hardware actions for interactive checks. GitHub Actions runs private D-Bus integration tests.

## Open a pull request

Create a feature branch, run `just check`, and open a draft PR targeting
`main` with a Conventional Commit title. Describe the change and the checks
you ran. Mark the PR ready after reviewing validation for its current head.
Owner-authored PRs and Cargo-only Dependabot PRs merge automatically once
**Rust validation** and applicable compositor smoke tests pass.

Release Please opens a separate PR to update the changelog and synchronize
the Cargo and RPM versions. The version PR goes through the same checks
before auto-merge. The release workflow publishes its tag and submits it to
COPR. It uses the `RELEASE_PLEASE_TOKEN` Actions secret to open release PRs
and merge checked changes.

After merging, run `just sync-main` to fast-forward local `main` and fetch tags.

## Fedora builds

The Release Cubicle workflow submits the published tag to COPR. COPR builds the tagged RPM spec on Fedora 44, Fedora 45, and Rawhide (x86_64). Check the COPR build page for results from the three chroots. [Cubicle COPR builds](https://copr.fedorainfracloud.org/coprs/washkinazy/cubicle/builds/)

To retry a failed submission, dispatch **Build COPR release** on `main` with the published release tag. The workflow authenticates with the repository's `COPR_CONFIG` Actions secret, which contains a COPR API configuration for an account allowed to submit Cubicle builds. Check COPR for an existing queued or successful build before dispatching again.

Report vulnerabilities through the [security policy](SECURITY.md).
