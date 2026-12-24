# Session menu

Run `cubicle session` to open a centered menu on the active output. The **Session** button sits to the right of the system tray. It opens the same menu below a top bar or above a bottom bar. Press Escape to dismiss either menu.

- **Lock** uses the configured [lock screen](lock-screen.md).
- **Suspend** confirms the lock before asking systemd to suspend.
- **Restart** reboots the computer.
- **Log out** asks the current Umbriel or niri compositor to end its session. The compositor provides its normal confirmation. On Hyprland, Cubicle confirms the action in its own menu, then stops the current UWSM compositor unit when identified or requests native exit for a standalone session.
- **Shut down** powers off the computer.

Restart and Shut down use systemd's usual authorization and inhibitor checks. [systemctl power commands](https://www.freedesktop.org/software/systemd/man/latest/systemctl.html#poweroff) · [Umbriel actions](https://docs.noctalia.dev/umbriel/actions/) · [niri IPC](https://niri-wm.github.io/niri/niri_ipc/enum.Action.html#variant.Quit)

## Shortcut

Add an entry to `[keybinds]` in Umbriel.

```toml
"Ctrl+Alt+Delete" = { action = "spawn cubicle session", repeat = false }
```

Add an entry to the `binds` block in niri.

```kdl
Ctrl+Alt+Delete repeat=false hotkey-overlay-title="Session Menu" { spawn "cubicle" "session"; }
```

In Hyprland, use `hl.bind("CTRL + ALT + Delete", hl.dsp.exec_cmd("cubicle session"))` in Lua or `bind = CTRL ALT, Delete, exec, cubicle session` in hyprlang.
