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

An absolute `XDG_CONFIG_HOME` relocates the config and service directories. Running the installer again updates the executable and service and adds any missing bundled themes. Existing config and theme files are preserved. If needed, add `~/.local/bin` to your `PATH` to use `cubicle` from a terminal.

## Start with your Wayland session

In a systemd-managed Umbriel or niri session, enable the service from a terminal in that session. It uses the compositor's published Wayland environment, restarts Cubicle if it exits unexpectedly, and stops with the graphical session. [Umbriel session startup](https://docs.noctalia.dev/umbriel/getting-started/) · [niri sessions](https://niri-wm.github.io/niri/Getting-Started.html)

```sh
systemctl --user daemon-reload
systemctl --user enable --now cubicle.service
```

The installer leaves the service's enabled and running state alone. After an upgrade, reload its definition and restart the running service with `systemctl --user daemon-reload` and `systemctl --user restart cubicle.service`.

For a compositor session launched without systemd supervision, run `~/.local/bin/cubicle run` directly or add that executable to your compositor's startup configuration. Pick one launch method per session.
