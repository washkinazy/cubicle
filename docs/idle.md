# Idle tracking and Keep awake

Cubicle runs its idle manager inside the shell. Left-click **Keep awake** to enable it until you turn it off. Right-click to enable it for the configured duration, which defaults to 30 minutes. Click again to return to automatic idle handling. The bar shows when Cubicle sees an idle session, when Keep awake is on, or when a timer is running.

The switch pauses Cubicle's rules and holds a Wayland idle inhibitor when the compositor supports it. Cubicle starts fresh inactivity timers when Keep awake ends. Idle tracking follows one Wayland seat and honors idle inhibitors set by other applications. [Wayland idle notification protocol](https://wayland.app/protocols/ext-idle-notify-v1)

If the compositor closes the inhibitor surface during an output change, Cubicle continues to pause its own rules. Toggle Keep awake off and on to recreate the Wayland inhibitor.

On systems with logind, Cubicle also requests an idle inhibitor while Keep awake is on. It pauses logind's automatic idle action if permitted. Explicit commands such as locking the screen or suspending the machine retain their usual behavior. [systemd inhibitor locks](https://github.com/systemd/systemd/blob/main/docs/INHIBITOR_LOCKS.md)

## Idle rules

The default config reports idle status. To run commands at a timeout, add one or more `[[idle.rules]]` entries. Cubicle passes each argument as written, so pipes, variable expansion, and shell syntax require an explicit shell or a script. Within a rule, the resume command runs after the idle command finishes. Resume commands run on activity or Keep awake while Cubicle is running. A locker such as `swaylock -f` can return after locking while keeping the session locked.

This rule powers off displays after ten minutes on **niri** and powers them on when activity resumes:

```toml
[[idle.rules]]
seconds = 600
command = ["niri", "msg", "action", "power-off-monitors"]
resume = ["niri", "msg", "action", "power-on-monitors"]
```

On **Umbriel**, use `command = ["umbriel", "msg", "dpms-off"]` and `resume = ["umbriel", "msg", "dpms-on"]` for the same rule. Add a separate rule to invoke your session locker if you want inactivity to lock the session. [Umbriel output power controls](https://docs.noctalia.dev/umbriel/outputs/)

When using Cubicle for both locking and suspending, put those actions in a single command or script that confirms the locker is ready before requesting suspend. Cubicle's rules run on desktop inactivity.

See the [config reference](configuration.md) for every setting.
