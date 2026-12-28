set positional-arguments

# List the available recipes.
default:
    @just --list

# Build a debug binary.
build:
    cargo build --locked

# Build an optimized binary.
release:
    cargo build --locked --release

# Run Cubicle from the checkout.
run *args:
    cargo run --locked -- "$@"

# Format Rust source files.
fmt:
    cargo fmt --all

# Verify Rust formatting.
fmt-check:
    cargo fmt --all -- --check

# Check that the Cargo files and RPM spec agree on the Cubicle version.
version-check:
    python3 scripts/version.py check

# Prepare the patch or minor version for a pull request title.
prepare-pr title:
    git fetch origin main
    python3 scripts/version.py prepare -- "$1"

# Explicitly prepare the next major version for a release pull request.
version-major:
    git fetch origin main
    python3 scripts/version.py major

# Fast-forward local main and fetch release tags after a merge.
sync-main:
    git switch main
    git pull --ff-only --tags origin main

# Run Clippy with warnings treated as errors.
lint:
    cargo clippy --locked --all-targets -- -D warnings

# Run the standard test suite.
test:
    cargo test --locked

# Run formatting, lint, build, and test checks.
check: version-check fmt-check lint build test

# Validate the current config or a file selected with --config.
check-config *args:
    cargo run --locked -- check-config "$@"

# Install Cubicle, initialize its config, and install the user service.
install *args:
    ./scripts/install.sh "$@"

# Install Cubicle and restart the shell service in the current session.
install-restart: install
    systemctl --user daemon-reload
    systemctl --user restart cubicle-backends.target cubicle.service
