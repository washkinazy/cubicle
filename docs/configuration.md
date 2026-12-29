# Configuration

Run `cubicle init` to install [config.example.yaml](../config.example.yaml) as `~/.config/cubicle/config.yaml` and add the bundled themes in `~/.config/cubicle/themes/`. An absolute `XDG_CONFIG_HOME` puts both under `$XDG_CONFIG_HOME/cubicle/`. Run `cubicle init` again to add missing preset files while keeping your existing config and themes.

The installed example explicitly sets idle timers for display blanking, locking, and suspend, and enables the GeoClue sunset-to-sunrise schedule for Night Light. The **Default** column below describes how Cubicle interprets omitted keys.

Edit the YAML file in your text editor and validate it with `cubicle check-config`. Use `cubicle --config ./local.yaml run` to select another file. `init` and `check-config` also accept `--config PATH`. Use regular files of at most 256 KiB for the main config, palettes, and wallpaper settings. Omitted settings use built-in defaults. Features with an `enabled` switch are on by default. Set that feature’s `enabled: false` to disable it. Unknown settings and invalid values produce an error. Use a single YAML document without duplicate keys, aliases, anchors, merge keys, or custom tags. Quote strings that look like numbers or booleans, hex colors, and the bar divider `"|"`.

The running shell reloads the selected theme, clock formatting, bar padding and spacing, bar border and tray icon size, and background transparency after valid edits, including when an editor replaces a file on save. It keeps the last valid values while the main config or selected theme is missing or invalid. Restart Cubicle to apply other changes to the main config.

Menus, popovers, the launcher, notification toasts, and the OSD share a one-pixel square border in the current palette accent. The bar has its own border settings.

| Key | Default | Meaning |
| --- | --- | --- |
| `compositor.backend` | `"auto"` | Detect Umbriel, niri, or Hyprland from the session sockets. Select `"umbriel"`, `"niri"`, `"hyprland"`, or `"none"` explicitly as needed. With `"none"`, workspace IPC is disabled. |
| `bar.position` | `"top"` | Screen edge. Also accepts `"bottom"`. |
| `bar.height` | `36` | Height in logical pixels, from 28 to 128. |
| `bar.reserve_space` | `true` | Reserve the bar's height in the compositor's usable area. |
| `bar.padding` | `8` | Horizontal inset in logical pixels, from 0 to 48. |
| `bar.spacing` | `6` | Space between controls in logical pixels, from 0 to 24. |
| `bar.border.width` | `0` | Bar border width in logical pixels, from 0 to 4. Zero disables the bar border. |
| `bar.border.color` | Palette accent | Optional quoted hex color for the bar border. |
| `bar.tray.icon_size` | `18` | Tray artwork size in logical pixels, from 8 to 24. |
| `bar.output` | Compositor selects output | Connector name, such as `"DP-1"`. Omit this key to use the session's default output. |
| `bar.left` | `["workspaces"]` | Ordered items in the left region. |
| `bar.middle` | `["clock"]` | Ordered items centered in the bar. |
| `bar.right` | `["control-center", "audio", "bluetooth", "network", "clipboard", "notifications", "system-tray", "|", "session-menu"]` | Ordered items in the right region. |
| `bar.clock.show_seconds` | `false` | Include seconds in the time. |
| `bar.clock.use_24_hour` | `true` | Use a 24-hour clock. Set `false` for a 12-hour clock with AM or PM. |
| `appearance.transparency.bar` | `0` | Bar background transparency as an integer from 0 to 100. |
| `appearance.transparency.osd` | `0` | On-screen display background transparency as an integer from 0 to 100. |
| `appearance.transparency.notifications` | `0` | Notification popup and history background transparency as an integer from 0 to 100. |
| `appearance.transparency.panels` | `0` | Management panel, popover, tray menu, and tooltip background transparency as an integer from 0 to 100. |
| `osd.enabled` | `true` | Enable the on-screen display and its observers. |
| `osd.volume` | `true` | Show default output volume and mute changes. |
| `osd.microphone` | `true` | Show mute changes for the default audio input. |
| `osd.brightness` | `true` | Show brightness changes on displays exposed through the kernel backlight interface. |
| `osd.lock_keys` | `true` | Show Caps Lock, Num Lock, and Scroll Lock transitions reported by Linux input LEDs. |
| `osd.timeout_ms` | `1500` | Time in milliseconds to keep the display visible after the latest change, from 250 to 10000. |
| `osd.bottom_margin` | `80` | Bottom inset in logical pixels, from 0 to 240. |
| `notifications.enabled` | `true` | Offer a desktop notification service, popups, and a history panel. |
| `notifications.placement` | `"follow-bar"` | Popup placement. Also accepts `"top-left"`, `"top-center"`, `"top-right"`, `"bottom-left"`, `"bottom-center"`, and `"bottom-right"`. |
| `notifications.timeout_ms` | `5000` | Default notification lifetime in milliseconds, from 1000 to 30000. |
| `notifications.history_limit` | `50` | Number of entries retained in memory, from 1 to 200. |
| `notifications.do_not_disturb` | `false` | Start with ordinary popups silenced. Critical popups still appear and all entries go to history. |
| `idle.enabled` | `true` | Enable idle tracking, the Idles control, and configured idle rules. |
| `idle.status_seconds` | `300` | Show Idle after this many inactive seconds, from 1 to 86400. |
| `idle.keep_awake_minutes` | `30` | Right-click duration for the optional `keep-awake` bar module, from 1 to 1440 minutes. |
| `idle.timers.blank_seconds` | Unset | Turn displays off after 1–86400 seconds of inactivity on Umbriel, niri, or Hyprland. |
| `idle.timers.lock_seconds` | Unset | Lock after 1–86400 seconds of inactivity. Requires a configured locker. |
| `idle.timers.suspend_seconds` | Unset | Suspend after 1–86400 seconds of inactivity and lock confirmation. |
| `idle.timers.lock_after_blank_seconds` | Unset | Compatibility setting for v0.3.0 configs. Lock 0–86400 seconds after blanking succeeds. Requires `blank_seconds` and a locker. Set either this or `lock_seconds`. In this mode, `suspend_seconds` must be at least the sum of the blank deadline and lock delay. |
| `idle.timers.inhibit_when` | `["fullscreen", "playback", "media", "game"]` | Activity that pauses the whole schedule. Add `"recording"` to protect active audio capture. Use `[]` to clear the automatic safeguards. |
| `idle.activity.game_app_ids` | `[]` | Up to 64 exact Wayland app IDs. Any open matching window triggers the `"game"` safeguard. |
| `idle.logind.lock_unit` | Unset | Optional external systemd user locker with `Type=notify`. Overrides the Cubicle lock screen. |
| `idle.rules` | `[]` | Up to 32 opt-in inactivity rules. See [idle rule examples](idle.md). |
| `idle.rules[].seconds` | Required | Inactivity threshold in seconds, from 1 to 86400 per rule. |
| `idle.rules[].command` | Optional | Executable followed by its arguments. Supply either `command` or `action`. |
| `idle.rules[].action` | Optional | Built-in `"lock"` or `"suspend"`. Requires `lock_screen.enabled` or `idle.logind.lock_unit`. |
| `idle.rules[].inhibit_when` | `[]` | Activity that pauses this rule. Choose from `"fullscreen"`, `"playback"`, `"recording"`, `"media"`, and `"game"`. |
| `idle.rules[].resume` | `[]` | Optional executable and arguments to run when activity resumes after that rule fired. |
| `lock_screen.enabled` | `true` | Use the [Cubicle lock screen](lock-screen.md) with a compatible system PAM password policy and Wayland session lock support. |
| `night_light.enabled` | `true` | Enable the Night Light control and service where gamma control is available. |
| `night_light.temperature` | `4500` | Warm gamma target in Kelvin, from 2000 to 6500. Automatic warmth builds from neutral to this target over 30 minutes. 6500 leaves the gamma unchanged. |
| `night_light.pause_on_media` | `true` | Pause automatic warmth for MPRIS video and players that report active playback without identifying its type. Known audio-only players and tracks keep their scheduled warmth. |
| `night_light.pause_for_fullscreen_and_games` | `true` | Pause automatic warmth for active fullscreen apps or windows that match `idle.activity.game_app_ids`, where the compositor reports window state. |
| `night_light.schedule.start` | Unset | Local start time in `HH:MM` format, inclusive. Provide both times to use a fixed schedule. |
| `night_light.schedule.end` | Unset | Local end time in `HH:MM` format, exclusive. An end before the start extends the interval past midnight. |
| `night_light.solar.source` | Unset | Set to `"geoclue"` for automatic location. Use this key or a manual coordinate pair in the solar table. Solar mode replaces the fixed schedule. |
| `night_light.solar.latitude` | Unset | Manual latitude in decimal degrees from -90 to 90, positive north. Provide both coordinates for a manual solar schedule. |
| `night_light.solar.longitude` | Unset | Longitude in decimal degrees from -180 to 180, positive east. |
| `clipboard.enabled` | `true` | Track regular text from the Wayland clipboard in memory. Set to `false` to disable capture. |
| `clipboard.history_limit` | `30` | Keep 1–100 recent text entries, subject to the total memory limit. |
| `launcher.enabled` | `true` | Make the launcher available to the bar and enable its session shortcut endpoint. |
| `launcher.file_roots` | `[]` | Search under home by default. Set up to eight absolute directory paths to scope file name search. |
| `theme.file` | Built-in Nord | Select a single `.yaml` filename in `themes/` beside the main config. |
| `fonts.standard.name` | `"sans-serif"` | Installed family for labels, prompts, and message text. |
| `fonts.standard.size` | `16` | Base size for standard text, from 8 to 24 logical pixels. |
| `fonts.monospace.name` | `"monospace"` | Installed family for fixed-width text such as paths, calendar numbers, and numeric readouts. |
| `fonts.monospace.size` | `16` | Base size for fixed-width text, from 8 to 24 logical pixels. |
| `fonts.nerd.name` | `"Symbols Nerd Font Mono"` | Installed [Nerd Fonts](https://www.nerdfonts.com/) family for Cubicle’s own UI icons. |
| `fonts.nerd.size` | `16` | Base size for Nerd Font icons, from 8 to 24 logical pixels. |

Before upgrading a config with flat font settings, move each family under its role’s `name` key and any corresponding `_size` value under `size`. For example, `standard: "Inter"` and `standard_size: 16` become `standard: {name: "Inter", size: 16}` under `fonts`. The nested format is required. Each field uses its own default when omitted.

Cubicle scales each role from its base size. Bar status labels and text icons use their role’s base size. Increase `bar.height` if larger text or icons need more room in the bar. The standard and monospace roles fall back to their generic system families. If the default Symbols Nerd Font Mono family is missing, Cubicle picks the first installed patched Nerd Font Mono family in alphabetical order and uses its proportional variant when installed. When the icon font or a glyph is unavailable, Cubicle shows text or a standard symbol at the standard text size. Tray icons supplied by applications keep their artwork and open their menus on click where supported. Restart Cubicle after changing a font family or size.

## Bar placement

List a module to show it and omit it to hide it. An omitted region uses its default. Use `[]` to leave a region empty and `"|"` to divide visible items. Place a module only once across the three regions. Restart Cubicle after changing placements.

```yaml
bar:
  left: ["workspaces"]
  middle: ["clock"]
  right: ["control-center", "system-tray", "|", "session-menu"]
```

The bar accepts `launcher`, `workspaces`, `clock`, `control-center`, `audio`, `bluetooth`, `network`, `system-tray`, `session-menu`, `wallpaper`, `clipboard`, `notifications`, `keep-awake`, and `night-light`. Items that need a service or protocol appear when that service is available. Control Center groups quick settings. Place `keep-awake` or `night-light` to show its own control instead of Control Center's conditional status icon. Bar placement controls visibility. A feature's `enabled: false` turns the feature itself off.

Existing `bar.modules` and `modules` boolean layouts still work. Replace the whole legacy table when adopting placement lists. Previous configs can still use `clock` or inline theme values. Use `bar.clock` for clock options and set `theme.file` to a palette in `themes/` when migrating.

With `backend: "auto"`, Cubicle looks for the standard IPC socket beside the Wayland display socket. For niri, it derives `niri.<display>.<pid>.sock` from the display socket's peer process and checks that IPC comes from the same process and user. This works with an unset or stale `NIRI_SOCKET`. For Umbriel, Cubicle looks for `umbriel-<display>.sock` in the display directory. To use a custom IPC socket for workspaces, including when Wayland is supplied through an inherited file descriptor, select the compositor explicitly and set `NIRI_SOCKET` or `UMBRIEL_SOCKET`. Display power and logout still require IPC for the current named Wayland display.

Scroll over the workspace buttons to move through the workspaces on that display. Scroll up to go to the previous workspace or down to go to the next. Scrolling stops at the first and last workspace.

Hyprland uses `HYPRLAND_INSTANCE_SIGNATURE` and its standard command and event sockets under `$XDG_RUNTIME_DIR/hypr/`. Both automatic and explicit Hyprland selection require a named Wayland socket and the matching instance lock record. Normal workspaces appear in the bar. Special workspaces stay in Hyprland's scratchpad workflow. [Hyprland IPC](https://wiki.hypr.land/ipc/)

## Theme files

Set `file` under `theme` in the main config. When `--config PATH` is used, Cubicle looks for `themes/` beside that file.

```yaml
theme:
  file: "catppuccin-mocha.yaml"
```

Cubicle ships Nord, Tokyo Night, Catppuccin Mocha and Latte, Dracula, and Gruvbox Dark. Copy a preset to a new filename to make your own variant. [Bundled theme files](../themes) · [Nord](https://www.nordtheme.com/docs/colors-and-palettes/) · [Tokyo Night](https://github.com/tokyo-night/tokyo-night-vscode-theme) · [Catppuccin](https://catppuccin.com/palette/) · [Dracula](https://github.com/dracula/dracula-theme#color-palette-oss) · [Gruvbox](https://github.com/morhetz/gruvbox/blob/master/colors/gruvbox.vim)

Each theme file uses the following keys at its top level. Colors are six-digit sRGB hex strings. Omitted values use the Nord defaults.

| Key | Nord default | Meaning |
| --- | --- | --- |
| `background` | `"#2E3440"` | Bar background. |
| `surface` | `"#3B4252"` | Control and popup surface color. |
| `foreground` | `"#ECEFF4"` | Primary text color. |
| `muted` | `"#D8DEE9"` | Secondary text color. |
| `accent_source` | `"configured"` | Use the preset accent or select `"wallpaper"` to sample the wallpaper on the bar output. |
| `accent` | `"#88C0D0"` | Selected and highlighted controls. |
| `accent_foreground` | `"#2E3440"` | Text on highlighted controls. |
| `radius` | `0` | Control corner radius in logical pixels, from 0 to 32. Popups and the OSD use square edges. |

Zero background transparency is opaque. At 100 the background is fully transparent while labels, icons, and controls still render normally. The lock screen remains opaque. Older palette files may contain `opacity`, which is accepted for compatibility. Set `appearance.transparency.bar` in the main configuration to change the bar background.

`cubicle check-config` validates the selected file, including whether it exists. Cubicle uses its built-in Nord palette when selection is omitted. A wallpaper accent falls back to the preset accent and foreground when the image is unavailable or the sample fails the contrast check.

## Wallpaper file

Cubicle reads optional `wallpaper.yaml` beside the main config. This includes the main config selected using `--config PATH`. `cubicle check-config` also validates the wallpaper file when it exists. The shell applies valid wallpaper edits live and keeps the last valid values when an edit is invalid. When `wallpaper.yaml` is absent, Cubicle's wallpaper is disabled.

Convert any previous `wallpaper.toml` into `wallpaper.yaml` before using the picker. Keep `image`, `fit`, and `background` as top-level keys and put display-specific paths under `outputs`. [Wallpaper template](../wallpaper.example.yaml)

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` when the file exists | Create a non-interactive background layer on every connected output. |
| `image` | Unset | Default PNG or JPEG path, either absolute or relative to `wallpaper.yaml`. |
| `fit` | `"cover"` | Scale and crop to fit. Use `"contain"` to show the whole image or `"fill"` to stretch it. |
| `background` | `theme.background` | Color behind the image or when an image is unavailable. |
| `outputs` | `{}` | Override image paths by Wayland output name. Supports up to eight overrides. |

See [Night Light and wallpaper](display.md) for examples and compositor behavior.

See [clipboard history](clipboard.md) for clipboard controls.

See [launcher](launcher.md) for keyboard navigation and file search behavior.
