# Lock screen

Cubicle shows a clock, a smaller local date underneath, and a masked password field on each locked display. The clock uses `show_seconds` and `use_24_hour` from `bar.clock`. The lock screen uses the enabled default `image` in `wallpaper.yaml`, with a solid theme background if the image is unavailable. Press Enter to submit your current Linux account password.

Umbriel, niri, and Hyprland use the same `ext-session-lock-v1` interface. The compositor takes over display and input routing for the session and confirms when it is locked. Cubicle's lock process runs separately from the shell service and uses Linux PAM to authenticate. [Wayland session lock](https://wayland.app/protocols/ext-session-lock-v1) · [Linux PAM](https://man7.org/linux/man-pages/man3/pam_start.3.html)

## Enable

Install Cubicle from Fedora COPR or run `just install` to install the lock screen user service template. Then run `systemctl --user daemon-reload`. [Installation options](installation.md)

Cubicle uses `/etc/pam.d/cubicle` when an administrator has installed a dedicated policy. Otherwise it can use Fedora's system `password-auth` profile. On distributions without `password-auth`, install a dedicated PAM policy. For Debian or Ubuntu, use `auth include common-auth` and `account include common-account` in a local copy of [the sample policy](../packaging/cubicle.pam). Ask your administrator to install it as `/etc/pam.d/cubicle` with root ownership and mode `0644`. Use a policy with a single password prompt.

The built-in lock screen is enabled by default. Set `enabled: false` under `lock_screen` in the main config to disable it. Restart Cubicle after changing that setting to update idle and logind integration. The lock screen reads the current theme, clock settings, and wallpaper each time it starts. To select the built-in lock screen on an existing installation, remove the optional external override under `idle.logind`.

Run `cubicle lock` from the session or bind it to a compositor shortcut. Add this entry under `[keybinds]` in Umbriel.

```toml
"Mod+Shift+L" = { action = "spawn cubicle lock", repeat = false }
```

Add this entry to the `binds` block in niri.

```kdl
Mod+Shift+L repeat=false { spawn "cubicle" "lock"; }
```

In Hyprland, add the Lua binding to `hyprland.lua`.

```lua
hl.bind("SUPER + SHIFT + L", hl.dsp.exec_cmd("cubicle lock"))
```

For hyprlang in `hyprland.conf`, use `bind = SUPER SHIFT, L, exec, cubicle lock`.

`cubicle lock` waits for the lock service associated with the calling compositor socket. The service reads the normal XDG config. In a disposable nested session, `cubicle --config PATH lock-screen` runs the foreground locker using a selected config.

Use `cubicle doctor` to check for the Wayland protocol. If the lock service fails to start, read its user journal with `journalctl --user -u 'cubicle-lock@*'`. For idle and suspend behavior, see [Locking and sleep](idle.md#locking-and-sleep).
