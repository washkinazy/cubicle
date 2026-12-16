# Configuration

Run `cubicle init` to create `~/.config/cubicle/config.toml`. If `XDG_CONFIG_HOME` is set to an absolute path, Cubicle uses `$XDG_CONFIG_HOME/cubicle/config.toml`. The command installs the exact contents of [config.example.toml](../config.example.toml), including comments. It refuses to replace an existing file.

Edit the TOML file in your text editor and validate it with `cubicle check-config`. Use `cubicle --config ./local.toml run` to select another file. `init` and `check-config` also accept `--config PATH`. Omitted settings use built-in defaults. Unknown settings and invalid values produce an error.

The running shell reloads the theme, clock, bar padding, and bar spacing after valid edits, including when an editor replaces the file on save. It keeps the last valid values while the file is missing or invalid. Restart Cubicle to apply other changes to the main config.

| Key | Default | Meaning |
| --- | --- | --- |
| `compositor.backend` | `"auto"` | Detect Umbriel or niri from the session sockets. Select `"umbriel"`, `"niri"`, or `"none"` explicitly as needed. With `"none"`, workspace IPC is disabled. |
| `bar.position` | `"top"` | Screen edge. Also accepts `"bottom"`. |
| `bar.height` | `36` | Height in logical pixels, from 28 to 128. |
| `bar.reserve_space` | `true` | Reserve the bar's height in the compositor's usable area. |
| `bar.padding` | `8` | Horizontal inset in logical pixels, from 0 to 48. |
| `bar.spacing` | `6` | Space between controls in logical pixels, from 0 to 24. |
| `bar.output` | Compositor selects output | Connector name, such as `"DP-1"`. Omit this key to use the session's default output. |
| `modules.workspaces` | `true` | Show workspace buttons. |
| `modules.clock` | `true` | Show the clock and allow opening the calendar. |
| `modules.tray` | `true` | Connect to the session D-Bus and show tray items. |
| `modules.control_center` | `true` | Group shell controls in the Controls popover. Set to `false` to show Wallpaper and any enabled Clipboard, Notifications, Keep Awake, and Night Light controls directly in the bar. |
| `clock.show_seconds` | `false` | Include seconds in the time. |
| `clock.use_24_hour` | `true` | Use a 24-hour clock. Set `false` for a 12-hour clock with AM or PM. |
| `osd.enabled` | `true` | Enable the on-screen display and its observers. |
| `osd.volume` | `true` | Show default output volume and mute changes. |
| `osd.microphone` | `true` | Show mute changes for the default audio input. |
| `osd.brightness` | `true` | Show brightness changes on displays exposed through the kernel backlight interface. |
| `osd.lock_keys` | `true` | Show Caps Lock, Num Lock, and Scroll Lock transitions reported by Linux input LEDs. |
| `osd.timeout_ms` | `1500` | Time in milliseconds to keep the display visible after the latest change, from 250 to 10000. |
| `osd.bottom_margin` | `80` | Bottom inset in logical pixels, from 0 to 240. |
| `notifications.enabled` | `false` | Offer a desktop notification service, popups, and a history panel. |
| `notifications.timeout_ms` | `5000` | Default notification lifetime in milliseconds, from 1000 to 30000. |
| `notifications.history_limit` | `50` | Number of entries retained in memory, from 1 to 200. |
| `notifications.do_not_disturb` | `false` | Start with ordinary popups silenced. Critical popups still appear and all entries go to history. |
| `idle.enabled` | `true` | Enable idle tracking, the Keep Awake control, and configured idle rules. |
| `idle.status_seconds` | `300` | Show Idle after this many inactive seconds, from 1 to 86400. |
| `idle.keep_awake_minutes` | `30` | Duration of the timed Keep awake preset, from 1 to 1440 minutes. |
| `idle.logind.lock_unit` | Unset | A systemd user locker with `Type=notify`. Enables handling of logind lock and sleep events and supplies the locker for built-in actions. |
| `idle.rules` | `[]` | Up to 32 opt-in inactivity rules. See [idle rule examples](idle.md). |
| `idle.rules[].seconds` | Required | Inactivity threshold in seconds, from 1 to 86400 per rule. |
| `idle.rules[].command` | Optional | Executable followed by its arguments. Supply either `command` or `action`. |
| `idle.rules[].action` | Optional | Built-in `"lock"` or `"suspend"`. Requires `idle.logind.lock_unit`. |
| `idle.rules[].inhibit_when` | `[]` | Activity that pauses this rule. Choose any of `"playback"`, `"recording"`, and `"media"`. |
| `idle.rules[].resume` | `[]` | Optional executable and arguments to run when activity resumes after that rule fired. |
| `night_light.enabled` | `false` | Enable the Night Light control and service where gamma control is available. |
| `night_light.temperature` | `4500` | Warm gamma target in Kelvin, from 2000 to 6500. 6500 leaves the gamma unchanged. |
| `night_light.schedule.start` | Unset | Local start time in `HH:MM` format, inclusive. Provide both times to use a fixed schedule. |
| `night_light.schedule.end` | Unset | Local end time in `HH:MM` format, exclusive. An end before the start extends the interval past midnight. |
| `night_light.solar.latitude` | Unset | Latitude in decimal degrees from -90 to 90, positive north. Provide both coordinates to follow sunset and sunrise. Replaces the fixed schedule. |
| `night_light.solar.longitude` | Unset | Longitude in decimal degrees from -180 to 180, positive east. |
| `clipboard.enabled` | `false` | Track the regular Wayland clipboard and show its history button. |
| `clipboard.history_limit` | `30` | Keep 1–100 recent text entries, subject to the total memory limit. |
| `launcher.enabled` | `true` | Add the launcher to the bar and enable its session shortcut endpoint. |
| `launcher.file_roots` | `[]` | Search under home by default. Set up to eight absolute directory paths to scope file name search. |
| `theme.background` | `"#2E3440"` | Bar background. |
| `theme.surface` | `"#3B4252"` | Control and popup surface color. |
| `theme.foreground` | `"#ECEFF4"` | Primary text color. |
| `theme.muted` | `"#D8DEE9"` | Secondary text color. |
| `theme.accent_source` | `"configured"` | Use the configured accent or opt in to `"wallpaper"` to derive one from the bar output’s loaded wallpaper. |
| `theme.accent` | `"#88C0D0"` | Selected and highlighted controls. |
| `theme.accent_foreground` | `"#2E3440"` | Text color on highlighted controls. |
| `theme.radius` | `8` | Control corner radius in logical pixels, from 0 to 32. |
| `theme.opacity` | `0.94` | Opacity of the bar background, from 0 to 1. |

The default palette is Nord. Colors use six-digit sRGB hex strings. For a wallpaper accent, Cubicle samples the image on the bar's output and checks contrast against the configured surfaces. It uses the configured accent and foreground when the image is unavailable or the sample fails the contrast check. To use Nord with an existing config, remove the color settings you want to inherit from `[theme]`. [Nord colors and palettes](https://www.nordtheme.com/docs/colors-and-palettes/)

With `backend = "auto"`, Cubicle looks for the standard IPC socket beside the Wayland display socket. For niri, the `NIRI_SOCKET` filename must match the current display. For Umbriel, Cubicle looks for `umbriel-<display>.sock` in the display directory. To use a custom IPC socket or a Wayland display supplied through an inherited file descriptor, select the compositor explicitly and set `NIRI_SOCKET` or `UMBRIEL_SOCKET` to its IPC socket.

## Wallpaper file

Cubicle reads optional `wallpaper.toml` beside the main config. This includes the main config selected using `--config PATH`. `cubicle check-config` validates both files when the wallpaper file exists. The shell applies valid wallpaper edits live and keeps the last valid values when an edit is invalid. When `wallpaper.toml` is absent, Cubicle's wallpaper is disabled.

For an existing configuration, move the settings out of `[wallpaper]` in the main file into the top level of `wallpaper.toml`. Move `[wallpaper.outputs]`, if present, into `[outputs]` in that file. [Wallpaper template](../wallpaper.example.toml)

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Create a non-interactive background layer on every connected output. |
| `image` | Unset | Default PNG or JPEG path, either absolute or relative to `wallpaper.toml`. |
| `fit` | `"cover"` | Scale and crop to fit. Use `"contain"` to show the whole image or `"fill"` to stretch it. |
| `background` | `theme.background` | Color behind the image or when an image is unavailable. |
| `outputs` | `{}` | Override image paths by Wayland output name. Supports up to eight overrides. |

See [Night Light and wallpaper](display.md) for examples and compositor behavior.

See [clipboard history](clipboard.md) for clipboard controls.

See [launcher](launcher.md) for keyboard navigation and file search behavior.
