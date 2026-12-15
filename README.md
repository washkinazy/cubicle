# Cubicle

Cubicle is a modular Wayland shell written in Rust. The first surface is a panel with clickable workspaces on the left, a local clock and calendar in the center, and a StatusNotifier system tray on the right. Workspace support is available for Umbriel and niri.

The on-screen display (OSD) shows volume, mute, display brightness, and lock-key changes. It follows the state changes made by your existing media keys and desktop tools. Volume feedback requires `pactl` and a PulseAudio-compatible server, including PipeWire with `pipewire-pulse`. See [OSD setup and hardware support](docs/osd.md).

Cubicle's idle manager adds a **Keep awake** switch to the bar. Optional idle rules can run commands after inactivity and again when activity resumes. See [idle tracking and Keep awake](docs/idle.md).

## Develop

Use Linux with a current stable Rust toolchain, a C linker, `pkg-config`, and the libxkbcommon development files. For an interactive run, use a Wayland session with `zwlr_layer_shell_v1` version 3 or newer. The tray uses the session D-Bus.

On Fedora, install native build dependencies with `sudo dnf install gcc pkgconf-pkg-config libxkbcommon-devel`. On Debian-based systems, use `sudo apt install build-essential pkg-config libxkbcommon-dev`.

```sh
cargo build --locked
cargo run --locked -- --help
cargo run --locked -- run
```

## Test

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Use [the panel smoke test](docs/testing.md) for compositor, calendar, and tray behavior that needs a session.

## Contribute

Open a GitHub pull request into `main` from a feature branch. GitHub requires the **Rust validation** check before merge. It runs formatting, Clippy, a locked build, and the tests, including the isolated D-Bus test.

## Install

```sh
cargo install --locked --path .
cubicle init
cubicle check-config
cubicle run
```

Cargo usually installs the binary in `~/.cargo/bin`. Run `cubicle` from your compositor's startup configuration to launch it on login. On niri, add `spawn-at-startup "cubicle"` to your KDL configuration.

The initializer writes `~/.config/cubicle/config.toml` by default, or uses an absolute `$XDG_CONFIG_HOME` when set. If the file already exists, Cubicle preserves it and reports an error. The bar can also start with built-in defaults before you initialize a config.

See [configuration](docs/configuration.md) for all settings and [architecture](docs/architecture.md) for the UI and compositor boundaries.
