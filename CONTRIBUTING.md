# Contributing to Cubicle

Cubicle is a Rust Wayland shell for Umbriel and niri. See the [architecture notes](docs/architecture.md) for component boundaries and the [README](README.md) for dependencies and setup.

## Validate changes

```sh
just fmt
just check
```

Use the relevant [smoke test](docs/testing.md) for changes to shell surfaces and protocols. Use a nested compositor, temporary configuration, and fake hardware actions for interactive checks. GitHub Actions runs private D-Bus integration tests.

## Open a pull request

Create a feature branch and target `main` with a pull request. Describe the user-facing change, configuration impact, and checks you ran. Include any verification limits. GitHub requires the **Rust validation** check before merge.

Report vulnerabilities through the [security policy](SECURITY.md).
