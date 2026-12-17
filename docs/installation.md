# Installation and startup

For a source build, install the build dependencies listed in [the README](../README.md). Run the installer from a Cubicle checkout as your regular user.

```sh
just install
```

You can run `./scripts/install.sh` directly. To install a trusted executable you already built, use `just install --binary /path/to/cubicle` or `./scripts/install.sh --binary /path/to/cubicle`.

The installer writes these files:

| File | Location |
| --- | --- |
| Executable | `~/.local/bin/cubicle` |
| Initial config | `~/.config/cubicle/config.toml` |
| Bundled themes | `~/.config/cubicle/themes/*.toml` |
| User service | `~/.config/systemd/user/cubicle.service` |
| Lock screen service template | `~/.config/systemd/user/cubicle-lock@.service` |
| Desktop entry | `~/.local/share/applications/io.github.washkinazy.cubicle.desktop` |

An absolute `XDG_CONFIG_HOME` relocates the config and service directories. An absolute `XDG_DATA_HOME` relocates the desktop entry. Running the installer again updates the executable and integration files and adds any missing bundled themes. Existing config and theme files are preserved. If needed, add `~/.local/bin` to your `PATH` to use `cubicle` from a terminal.

The built-in lock screen uses a system PAM password policy. See [lock screen setup](lock-screen.md#enable).

The desktop entry identifies Cubicle when it requests automatic Night Light location. The installer checks for GeoClue in the standard system D-Bus service directories and warns if it is missing. [GeoClue setup](display.md#follow-sunset-and-sunrise)

## Start with your Wayland session

In a systemd-managed Umbriel or niri session, enable the service from a terminal in that session. It uses the compositor's published Wayland environment, restarts Cubicle if it exits unexpectedly, and stops with the graphical session. [Umbriel session startup](https://docs.noctalia.dev/umbriel/getting-started/) · [niri sessions](https://niri-wm.github.io/niri/Getting-Started.html)

```sh
systemctl --user daemon-reload
systemctl --user enable --now cubicle.service
```

The installer leaves the service's enabled and running state alone. After an upgrade, reload its definition and restart the running service with `systemctl --user daemon-reload` and `systemctl --user restart cubicle.service`.

For a compositor session launched without systemd supervision, run `~/.local/bin/cubicle run` directly or add that executable to your compositor's startup configuration. Pick one launch method per session.
