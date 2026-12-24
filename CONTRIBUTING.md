# Contributing to Cubicle

Cubicle is a Rust Wayland shell for Umbriel and niri. See the [architecture notes](docs/architecture.md) for component boundaries and the [README](README.md) for dependencies and setup.

## Validate changes

```sh
just fmt
just check
```

Use the relevant [smoke test](docs/testing.md) for changes to shell surfaces and protocols. Use a nested compositor, temporary configuration, and fake hardware actions for interactive checks. GitHub Actions runs private D-Bus integration tests.

## Open a pull request

Create a feature branch and choose the pull request title. Prepare its version before validation and include `Cargo.toml`, `Cargo.lock`, and `packaging/cubicle.spec` in the commit.

```sh
just prepare-pr 'feat: add a new bar widget'
just check
```

`feat:` and `feat(scope):` titles advance the minor version and reset the patch to zero. Other ordinary titles advance the patch. Both use the current version on `origin/main`, so repeating preparation against the same base produces the same version. For a major release, run `just version-major` manually and use the printed `release: vX.0.0` title. [Semantic Versioning](https://semver.org/)

Target `main` with the same title. Describe the user-facing change, configuration impact, and checks you ran. Include any verification limits. GitHub requires the **Rust validation** check before merge. If `main` advances, update your branch and prepare the version again before re-running validation.

After merging, run `just sync-main` to fast-forward local `main` and fetch tags. GitHub publishes a release with generated notes once the merged commit passes validation. Fetch again once the release job finishes if it was still running during the first sync.

## Fedora builds

The Validation workflow submits the published tag to COPR after the GitHub release job succeeds. COPR builds the tagged RPM spec on Fedora 44, Fedora 45, and Rawhide (x86_64). Check the COPR build page for results from the three chroots. [Cubicle COPR builds](https://copr.fedorainfracloud.org/coprs/washkinazy/cubicle/builds/)

To retry a failed submission, dispatch **Build COPR release** on `main` with the published release tag. The workflow authenticates with the repository's `COPR_CONFIG` Actions secret, which contains a COPR API configuration for an account allowed to submit Cubicle builds. Check COPR for an existing queued or successful build before dispatching again.

Report vulnerabilities through the [security policy](SECURITY.md).
