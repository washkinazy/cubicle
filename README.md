# Cubicle

Cubicle is a modular Wayland shell written in Rust. The first surface is a panel with clickable workspaces on the left, a local clock and calendar in the center, and a StatusNotifier system tray on the right. Workspace support is available for Umbriel and niri.

Open **Controls** in the bar for volume, microphone mute, Do Not Disturb, Keep Awake, Night Light, and links to other shell panels. [Control Center](docs/control-center.md)

The on-screen display (OSD) shows volume, output mute, microphone mute, display brightness, and lock-key changes. It follows the state changes made by your existing media keys and desktop tools. Audio feedback requires `pactl` and a PulseAudio-compatible server, including PipeWire with `pipewire-pulse`. See [OSD setup and hardware support](docs/osd.md).

Cubicle's idle manager provides **Keep Awake** in Control Center. Optional idle rules can run commands after inactivity and again when activity resumes. See [idle tracking and Keep Awake](docs/idle.md).

The optional desktop notification service shows popups and keeps an in-session history with Do Not Disturb. See [notifications setup](docs/notifications.md).

Cubicle can manage a static wallpaper per output and apply warmer display colors on compositors with Wayland gamma control. Both features are opt-in. See [Night Light and wallpaper](docs/display.md).

The **Settings** panel previews Appearance and Bar changes, shows a TOML diff, and edits the same configuration file as the CLI. Optional clipboard history keeps regular clipboard text in memory and lets you search, copy, and remove entries. See [settings and clipboard history](docs/settings-clipboard.md).

Open **Launcher** in the bar to find Cubicle actions, installed apps, and files. [Launcher](docs/launcher.md)

## Develop

Use Linux with a current stable Rust toolchain, a C linker, `pkg-config`, and the libxkbcommon development files. For an interactive run, use a Wayland session with `zwlr_layer_shell_v1` version 3 or newer. The tray uses the session D-Bus.

On Fedora, install the native build dependencies and recipe runner with `sudo dnf install gcc pkgconf-pkg-config libxkbcommon-devel just`. On Debian-based systems, use `sudo apt install build-essential pkg-config libxkbcommon-dev` and install Just for the recipes. [Just](https://just.systems/)

```sh
just build
just run
just --list
```

## Test

```sh
just test
just check
```

Use [the panel smoke test](docs/testing.md) for compositor, calendar, and tray behavior that needs a session.

## Contribute

Open a GitHub pull request into `main` from a feature branch. GitHub requires the **Rust validation** check before merge. See [contributing](CONTRIBUTING.md) for validation and the [security policy](SECURITY.md) for private vulnerability reports.

## Install

```sh
just install
```

The installer builds a release binary into `~/.local/bin`, creates an initial config if one is missing, and installs `cubicle.service` for your systemd user manager. It runs as your own user. See [installation and startup](docs/installation.md) to enable the service in Umbriel or niri.

The installer also runs directly as `./scripts/install.sh`. Use `cubicle check-config` to validate the installed configuration or `cubicle doctor` to check session capabilities and dependencies. [Diagnostics and idle measurement](docs/diagnostics.md)

See [configuration](docs/configuration.md) for all settings and [architecture](docs/architecture.md) for the UI and compositor boundaries.
