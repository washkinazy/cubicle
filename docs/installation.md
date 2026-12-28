# Installation and startup

## Fedora packages

The Cubicle COPR provides x86_64 packages for Fedora 44, Fedora 45, and Rawhide. [Cubicle COPR repository](https://copr.fedorainfracloud.org/coprs/washkinazy/cubicle/)

```sh
sudo dnf copr enable washkinazy/cubicle
sudo dnf install cubicle
cubicle init
```

The RPM provides `/usr/bin/cubicle`, systemd user units, and a desktop entry. Run `cubicle init` as your regular user to create the initial YAML config and bundled themes. Use the session startup steps below to enable the shell when you are ready.

If you previously installed from source, run `command -v cubicle` and `systemctl --user cat cubicle.service cubicle-lock@.service` to see which executable and units take precedence. Move the old executable and the unit files installed by `just install` out of their locations below when switching to the RPM. Then run `systemctl --user daemon-reload` and restart Cubicle if it was already running.

## Source installation

For a source build, install the build dependencies listed in [the README](../README.md). Run the installer from a Cubicle checkout as your regular user.

```sh
just install
```

You can run `./scripts/install.sh` directly. To install a trusted executable you already built, use `just install --binary /path/to/cubicle` or `./scripts/install.sh --binary /path/to/cubicle`.

The installer writes these files:

| File | Location |
| --- | --- |
| Executable | `~/.local/bin/cubicle` |
| Initial config | `~/.config/cubicle/config.yaml` |
| Bundled themes | `~/.config/cubicle/themes/*.yaml` |
| UI service | `~/.config/systemd/user/cubicle.service` |
| Backend target and services | `~/.config/systemd/user/cubicle-backends.target` and `cubicle-{session-policy,display-policy,notifications,clipboard}.service` in the same directory |
| Lock screen service template | `~/.config/systemd/user/cubicle-lock@.service` |
| Desktop entry | `~/.local/share/applications/io.github.washkinazy.cubicle.desktop` |

An absolute `XDG_CONFIG_HOME` relocates the config and service directories. An absolute `XDG_DATA_HOME` relocates the desktop entry. Running the installer again updates the executable and integration files and adds any missing bundled themes. Existing config and theme files are preserved. If needed, add `~/.local/bin` to your `PATH` to use `cubicle` from a terminal.

The built-in lock screen uses a system PAM password policy. See [lock screen setup](lock-screen.md#enable).

The desktop entry identifies Cubicle when it requests automatic Night Light location. The installer checks for GeoClue in the standard system D-Bus service directories and warns if it is missing. [GeoClue setup](display.md#follow-sunset-and-sunrise)

## Convert existing settings

Cubicle reads YAML for its main settings, wallpaper, and themes. If the default `config.toml` is still present when `config.yaml` is missing, convert it before starting Cubicle or rerunning the installer. Start from the example YAML files and copy your settings into the matching YAML keys. Convert custom palettes to `themes/*.yaml`, update `theme.file`, and put wallpaper settings in `wallpaper.yaml`. Keep your original files as a backup and run `cubicle check-config` before starting Cubicle. [Settings reference](configuration.md)

## Start with your Wayland session

In a systemd-managed Umbriel, niri, or Hyprland session, enable the service from a terminal in that session. It uses the compositor's published Wayland environment, restarts failed processes independently, and stops with the graphical session. [Umbriel session startup](https://docs.noctalia.dev/umbriel/getting-started/) · [niri sessions](https://niri-wm.github.io/niri/Getting-Started.html)

```sh
systemctl --user daemon-reload
systemctl --user enable --now cubicle.service
```

The installer leaves the service's enabled and running state alone. To install a new build and restart the UI and backends, run `just install-restart`. Apply edits to backend settings by restarting the backend target. For UI changes, restart just the UI to retain clipboard history, notification history, Keep Awake, and the current Night Light setting.

```sh
systemctl --user restart cubicle.service
systemctl --user restart cubicle-backends.target
```

Use `systemctl --user stop cubicle.service cubicle-backends.target` to stop the full suite manually.

For a compositor session launched without systemd supervision, run `cubicle run` directly or add it to your compositor's startup configuration. Pick one launch method per session.

### Check niri startup

Use `niri-session` or the niri desktop entry to start a systemd-managed niri session. Run `systemctl --user status niri.service graphical-session.target cubicle.service` from inside the session to distinguish a disabled Cubicle service from a failed start. Run `cubicle doctor` to check the current display's workspace socket and Wayland capabilities. [niri session integration](https://niri-wm.github.io/niri/Integrating-niri.html)

When switching to Cubicle, remove overlapping autostarts for any features it will own. A second bar duplicates the panel, a second idle daemon can issue independent lock and suspend actions, and Gammastep can already hold the exclusive gamma control needed for Night Light. Disable Cubicle's notification service if Mako will continue to own notifications. For standalone niri, `spawn-at-startup "cubicle" "run"` starts Cubicle directly. [niri startup configuration](https://niri-wm.github.io/niri/Configuration%3A-Miscellaneous.html)

### Hyprland

Use the same user service when your Hyprland session starts `graphical-session.target` and publishes its Wayland environment to systemd. UWSM provides this setup, and recent Hyprland also supports native systemd integration. Start the service after `WAYLAND_DISPLAY` and `HYPRLAND_INSTANCE_SIGNATURE` are set for the current session. [Hyprland systemd integration](https://wiki.hypr.land/configuring/extra/systemd/) · [UWSM](https://wiki.hypr.land/useful-utilities/uwsm/)

For standalone Hyprland, add one launch command to the compositor config. The Lua form belongs in `hyprland.lua`.

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("cubicle run")
end)
```

Use `exec-once = cubicle run` in older `hyprland.conf` files. [Hyprland autostart](https://wiki.hypr.land/configuring/core/autostart/)
