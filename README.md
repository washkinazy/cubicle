# Cubicle

Cubicle is a modular Wayland shell written in Rust. The first surface is a panel with clickable workspaces on the left, a local clock and calendar in the center, and a StatusNotifier system tray on the right. Workspace support is available for Umbriel, niri, and Hyprland.

Open the speaker button to adjust volume, microphone gain and mute, and choose default audio devices. [Audio panel](docs/audio.md)

Open **Controls** for Do Not Disturb, Idles, Night Light, quick audio controls, and links to other shell panels. [Control Center](docs/control-center.md)

The Bluetooth bar icon opens a panel for adapter power, discovery, pairing, and connections through BlueZ. [Bluetooth](docs/bluetooth.md)

The on-screen display (OSD) shows volume, output mute, microphone mute, display brightness, and lock-key changes. It follows the state changes made by your existing media keys and desktop tools. Audio feedback requires `pactl` and a PulseAudio-compatible server, including PipeWire with `pipewire-pulse`. See [OSD setup and hardware support](docs/osd.md).

The bar shows NetworkManager status and opens a native Wi-Fi panel. See [network management](docs/network.md).

Cubicle's **Idles** switch and `cubicle idle toggle` pause automatic idle actions until you turn them back on. Configure optional timers for display blanking, lock, and suspend. Fullscreen windows, media, and configured game IDs can pause the timers automatically. See [idle management](docs/idle.md).

The built-in lock screen shows your wallpaper, the bar clock format, and a password field. Set up a compatible system PAM password policy and bind `cubicle lock` in Umbriel, niri, or Hyprland. [Lock screen setup](docs/lock-screen.md)

Use the button past the tray or bind `cubicle session` to open the menu for locking, suspending, restarting, logging out, and shutting down. [Session menu](docs/session.md)

The desktop notification service uses the D-Bus name when it is free. It shows popups and keeps an in-session history with Do Not Disturb. See [notifications setup](docs/notifications.md).

Run or bind `cubicle wallpaper` to choose an image. Cubicle saves wallpaper settings in `wallpaper.yaml` beside the main config. Night Light can apply warmer display colors on supported outputs. Bind `cubicle night-light toggle` to pause or resume its schedule. [Night Light and wallpaper](docs/display.md)

Optional clipboard history keeps regular clipboard text in memory and lets you search, copy, and remove entries. [Clipboard history](docs/clipboard.md)

Bind `cubicle launcher` to open app search. Use `--actions` or `--files` for separate keyboard shortcuts. [Launcher](docs/launcher.md)

## Develop

Use Linux with a current stable Rust toolchain, a C linker, `pkg-config`, and the libxkbcommon development files. The version workflow and `just check` also require Python 3.11 or newer. For an interactive run, use a Wayland session with `zwlr_layer_shell_v1` version 3 or newer. The tray uses the session D-Bus.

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

Open a GitHub pull request into `main` from a feature branch. Run `just prepare-pr 'PR title'` to prepare the version before validation. After merging, `just sync-main` fast-forwards the checkout and fetches release tags. GitHub publishes a release after validating each merged version. See [contributing](CONTRIBUTING.md) for versioning and validation, and the [security policy](SECURITY.md) for private vulnerability reports.

## Install

### Fedora packages

Cubicle builds x86_64 packages for Fedora 44, Fedora 45, and Rawhide after each GitHub release created from validated `main`. [Cubicle COPR repository](https://copr.fedorainfracloud.org/coprs/washkinazy/cubicle/)

```sh
sudo dnf copr enable washkinazy/cubicle
sudo dnf install cubicle
cubicle init
```

Choose how to launch Cubicle in your compositor session. The systemd setup keeps idle policy, Night Light, notifications, and clipboard history running when you restart the UI. [Installation and startup](docs/installation.md)

### From source

```sh
just install
```

The installer builds a release binary into `~/.local/bin`, adds the initial config and any missing bundled themes, and installs the shell and lock screen user units and the Cubicle desktop entry. It runs as your own user. See [installation and startup](docs/installation.md) to enable the service in Umbriel, niri, or Hyprland.

**Optional runtime dependency.** GeoClue is required for automatic Night Light location. Its package is `geoclue2` on Fedora and `geoclue-2.0` on Debian and Ubuntu. `just install` warns if it cannot find GeoClue and continues the installation. [Night Light setup](docs/display.md#follow-sunset-and-sunrise)

The installer also runs directly as `./scripts/install.sh`. Use `cubicle check-config` to validate the installed configuration or `cubicle doctor` to check session capabilities and dependencies. [Diagnostics and idle measurement](docs/diagnostics.md)

Edit `~/.config/cubicle/config.yaml` in your text editor. Choose a palette from `~/.config/cubicle/themes/` and set the text, monospace, and icon families under `fonts`. The selected theme, clock formatting, bar padding, and bar spacing reload after valid edits. [Configuration reference](docs/configuration.md) · [Architecture](docs/architecture.md)

## License

Cubicle is available under the [MIT License](LICENSE).
