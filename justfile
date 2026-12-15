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

# Run Clippy with warnings treated as errors.
lint:
    cargo clippy --locked --all-targets -- -D warnings

# Run the standard test suite.
test:
    cargo test --locked

# Run formatting, lint, build, and test checks.
check: fmt-check lint build test

# Validate the current config or a file selected with --config.
check-config *args:
    cargo run --locked -- check-config "$@"

# Install Cubicle, initialize its config, and install the user service.
install *args:
    ./scripts/install.sh "$@"
