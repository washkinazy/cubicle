# Idle tracking and Keep awake

Open **Controls** and use **Keep Awake** to stay awake until you turn it off, or choose the timed preset, which defaults to 30 minutes. When `bar.modules.control_center = false`, left-click the bar's **Keep awake** button for indefinite mode and right-click for timed mode. Turn it off to return to automatic idle handling.

The switch pauses Cubicle's rules and holds a Wayland idle inhibitor when the compositor supports it. Cubicle starts fresh inactivity timers when Keep awake ends. Idle tracking follows one Wayland seat and honors idle inhibitors set by other applications. [Wayland idle notification protocol](https://wayland.app/protocols/ext-idle-notify-v1)

If the compositor closes the inhibitor surface during an output change, Cubicle continues to pause its own rules. Toggle Keep awake off and on to recreate the Wayland inhibitor.

On systems with logind, Cubicle also requests an idle inhibitor while Keep awake is on. It pauses logind's automatic idle action if permitted. Explicit commands such as locking the screen or suspending the machine retain their usual behavior. [systemd inhibitor locks](https://github.com/systemd/systemd/blob/main/docs/INHIBITOR_LOCKS.md)

## Idle rules

The default config reports idle status. Add one or more `[[idle.rules]]` entries to take action after inactivity. A rule can run a command with literal arguments or use a built-in lock or suspend action. For a command rule, an optional resume command runs after the idle command finishes. Activity or Keep awake can trigger it while Cubicle is running.

This rule powers off displays after ten minutes on **niri** and powers them on when activity resumes:

```toml
[[idle.rules]]
seconds = 600
command = ["niri", "msg", "action", "power-off-monitors"]
resume = ["niri", "msg", "action", "power-on-monitors"]
inhibit_when = ["media"]
```

On **Umbriel**, use `command = ["umbriel", "msg", "dpms-off"]` and `resume = ["umbriel", "msg", "dpms-on"]` for the same rule. [Umbriel output power controls](https://docs.noctalia.dev/umbriel/outputs/)

## Locking and sleep

Configure a systemd user unit whose `Type=notify` service reports readiness only after the screen is locked. Cubicle uses it for `cubicle lock`, `cubicle suspend`, logind lock requests, and logind's sleep-delay lock hook. Cubicle requests suspend after the locker reaches its active state. For sleep requested elsewhere, logind gives the locker a limited window before sleep proceeds. [systemd service readiness](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html) · [logind sleep inhibitors](https://github.com/systemd/systemd/blob/main/docs/INHIBITOR_LOCKS.md)

```toml
[idle.logind]
lock_unit = "wm-lock.service"

[[idle.rules]]
seconds = 1200
action = "lock"
inhibit_when = ["media"]

[[idle.rules]]
seconds = 1800
action = "suspend"
inhibit_when = ["playback", "recording", "media"]
```

Each rule chooses which activity pauses it. `playback` and `recording` use PipeWire activity through `pw-dump`. `media` uses MPRIS players reporting playback. A paused rule starts a fresh timeout when its selected activity clears. [PipeWire state inspection](https://docs.pipewire.org/page_man_pw-dump_1.html) · [MPRIS playback status](https://specifications.freedesktop.org/mpris/latest/Player_Interface.html)

Cubicle keeps a single `pw-dump --monitor` process while PipeWire safeguards are configured and updates its graph when PipeWire sends changes. It waits for a fresh inventory after a disconnect. It reads MPRIS when an observer starts and when a player appears, disappears, or signals a playback status change. When a configured source is unavailable, the rules that depend on it stay paused until Cubicle can read it again.

See the [config reference](configuration.md) for every setting.
