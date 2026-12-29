# Idle management

Open **Controls** and switch **Idles** off to pause idle timers until you turn them back on. If the bar has Control Center and no standalone `keep-awake` module, Cubicle shows an icon while inactivity handling is paused. Click the icon to open **Controls** and see the reason.

The optional `keep-awake` bar module also supports a timed pause. Left-click its button to toggle the indefinite pause. Right-click when idle handling is active to pause for `idle.keep_awake_minutes`, which defaults to 30 minutes.

When you pause idle handling, Cubicle pauses its rules and holds a Wayland idle inhibitor if the compositor supports it. Cubicle starts fresh inactivity timers when you resume. Idle tracking follows one Wayland seat and honors idle inhibitors set by other applications. [Wayland idle notification protocol](https://wayland.app/protocols/ext-idle-notify-v1)

If the compositor closes the inhibitor surface during an output change, Cubicle continues to pause its own rules. Switch **Idles** on and then off to recreate the Wayland inhibitor.

On systems with logind, Cubicle also requests an inhibitor for logind's automatic idle action while **Idles** is off. Use `cubicle lock` or `cubicle suspend` to request either action immediately. [systemd inhibitor locks](https://github.com/systemd/systemd/blob/main/docs/INHIBITOR_LOCKS.md)

## Toggle from a keybind

`cubicle idle toggle` switches between the indefinite pause and automatic idle handling. In niri, add this to the `binds` block.

```kdl
Mod+Shift+I repeat=false hotkey-overlay-title="Toggle Idles" { spawn "cubicle" "idle" "toggle"; }
```

In Umbriel, add this to the bindings table.

```toml
"Mod+Shift+I" = { action = "spawn cubicle idle toggle", repeat = false }
```

## Display, lock, and suspend timers

A fresh configuration created by `cubicle init` blanks displays after 15 minutes, locks after 16, and suspends after 30. To add these timers to an existing configuration, edit `config.yaml` and restart Cubicle. Set up the [Cubicle lock screen](lock-screen.md) or configure an external locker for the lock and suspend stages.

```yaml
idle:
  timers:
    blank_seconds: 900
    lock_seconds: 960
    suspend_seconds: 1800
    inhibit_when: ["fullscreen", "playback", "media", "game"]

  activity:
    game_app_ids: [] # Add the exact Wayland app IDs of games to keep awake.
```

All three timers count from the start of inactivity. This example blanks at 15 minutes, locks at 16 minutes, and suspends at 30 minutes. Set `lock_seconds` below, above, or equal to `blank_seconds` to choose when locking is due. Omit any timer to disable its action. Suspend always waits for lock confirmation, including when the lock timer is omitted. Screen power comes back when you return to the session.

Cubicle uses the native display-power controls on Umbriel, niri, and Hyprland. This follows the timeout and resume model used by swayidle and Hypridle. [swayidle manual](https://github.com/swaywm/swayidle/blob/master/swayidle.1.scd) · [Hypridle configuration examples](https://wiki.hypr.land/hypr-ecosystem/user/hypridle/)

## Automatic idle pause

While **Idles** is on, Cubicle pauses the configured timer sequence when any selected source is active. The **Idles** row shows what prompted the pause. When the last selected source clears, the affected timers start again from the beginning.

| Source | When it pauses the timers |
| --- | --- |
| `fullscreen` | A focused window reports fullscreen through Wayland. |
| `playback` | PipeWire reports an active, unmuted playback stream. |
| `media` | An MPRIS player reports that media is playing. |
| `game` | An open window matches an exact app ID in `idle.activity.game_app_ids`. This also covers windowed games. |
| `recording` | PipeWire reports an active audio recording stream. Add this for calls and recording apps. |

The default schedule sources are `fullscreen`, `playback`, `media`, and `game`. Use `inhibit_when: []` to clear them. Cubicle still honors app-requested Wayland idle inhibitors. Fullscreen and game detection use the compositor's foreign-toplevel support. Where that protocol is unavailable, the remaining selected safeguards still work. [Wayland foreign toplevel state](https://wayland.app/protocols/wlr-foreign-toplevel-management-unstable-v1) · [Vigil activity safeguards](https://github.com/washkinazy/vigil)

## Independent rules and custom actions

Use `idle.rules` for custom commands or per-rule activity safeguards. A command receives literal arguments. Its optional resume command runs after the idle command finishes and activity returns. Rules can also use Cubicle's built-in lock or suspend action and select their own activity safeguards.

This rule powers off displays after ten minutes on **niri** and powers them on when activity resumes:

```yaml
idle:
  rules:
    - seconds: 600
      command: ["niri", "msg", "action", "power-off-monitors"]
      resume: ["niri", "msg", "action", "power-on-monitors"]
      inhibit_when: ["media"]
```

On **Umbriel**, use `command: ["umbriel", "msg", "dpms-off"]` and `resume: ["umbriel", "msg", "dpms-on"]` for the same rule. [Umbriel output power controls](https://docs.noctalia.dev/umbriel/outputs/)

## Locking and sleep

Set up the [Cubicle lock screen](lock-screen.md) to use it through `cubicle lock`, `cubicle suspend`, idle actions, and logind. An explicit `idle.logind.lock_unit` selects an external `Type=notify` locker. The selected locker must confirm the lock before Cubicle requests suspend. For sleep requested elsewhere, logind gives the locker a limited window before sleep proceeds. [systemd service readiness](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html) · [logind sleep inhibitors](https://github.com/systemd/systemd/blob/main/docs/INHIBITOR_LOCKS.md)

```yaml
idle:
  rules:
    - seconds: 1200
      action: "lock"
      inhibit_when: ["media"]

    - seconds: 1800
      action: "suspend"
      inhibit_when: ["playback", "recording", "media"]
```

Each automatic rule starts a fresh timeout when its selected activity clears. [PipeWire state inspection](https://docs.pipewire.org/page_man_pw-dump_1.html) · [MPRIS playback status](https://specifications.freedesktop.org/mpris/latest/Player_Interface.html)

Cubicle keeps a single `pw-dump --monitor` process while PipeWire safeguards are configured and updates its graph when PipeWire sends changes. It waits for a fresh inventory after a disconnect. It reads MPRIS when an observer starts and when a player appears, disappears, or signals a playback status change. When a configured source is unavailable, the rules that depend on it stay paused until Cubicle can read it again.

See the [config reference](configuration.md) for every setting.
