# Night Light and wallpaper

Cubicle manages Night Light and wallpaper through the bar. Use `cubicle check-config` to validate your display settings.

## Night Light

Night Light is enabled by default on supported outputs. The switch in **Controls** pauses or resumes the schedule. It stays on when the schedule is enabled during daylight or a temporary activity pause. With no schedule, it switches display warmth on or off. If you place `night-light` in the bar, left-click its button to toggle warmth and right-click to return to the schedule. A manual setting lasts until a restart or until you resume the schedule.

A fresh configuration created by `cubicle init` schedules warmth from sunset to sunrise using [GeoClue](#follow-sunset-and-sunrise). To use fixed local times, replace the solar settings with a fixed schedule.

```yaml
night_light:
  temperature: 4500

  schedule:
    start: "21:00"
    end: "07:00"
```

The two times use your local 24-hour clock and must differ. This example applies warmth from 21:00 until 07:00 the next morning. Cubicle releases gamma control when warmth ends, including after a fade-out, so the compositor can restore the display. Hover the standalone Night Light bar item to see output status. Gamma control requires a compatible compositor and display backend. It is exclusive per output, so stop other color-temperature tools such as Gammastep before switching that output to Cubicle. [Wayland gamma control](https://wayland.app/protocols/wlr-gamma-control-unstable-v1)

With a fixed or solar schedule, Night Light gradually warms the display over 30 minutes starting at the configured time or sunset. For a 21:00 start, it reaches the configured temperature at 21:30 and holds it until the schedule ends. Resuming the schedule uses the warmth for the current time, including full warmth when 30 minutes have passed. Manual changes fade in or out over about one second.

Automatic Night Light pauses during MPRIS video playback and during playback that does not identify its media type. It also pauses when the compositor reports an active fullscreen window or an open game matching `idle.activity.game_app_ids`, even when idle management is disabled. Turn these behaviors off with `night_light.pause_on_media` or `night_light.pause_for_fullscreen_and_games`. Activity pauses fade out over the same short interval. When the activity ends, warmth fades back to the scheduled level for the current time. Manual On applies full warmth until you turn it off or return to Automatic.

### Pause or resume from a keybind

`cubicle night-light toggle` sends a request to the running Cubicle session. With a fixed or solar schedule, the shortcut pauses Night Light and the next press resumes the schedule. This follows Gammastep's toggle behavior and works during the day as well as at night. With no schedule, the shortcut toggles manual warmth. [Gammastep release notes](https://sources.debian.org/src/gammastep/2.0.9-1/NEWS.md)

If the bar has Control Center and no standalone Night Light module, it shows a separate Night Light icon while manually paused or when activity interrupts scheduled warmth. Hover to see the reason. Click after a manual pause to resume the schedule or turn manual warmth back on. Click during an activity pause to open Controls. Normal automatic operation stays in Control Center, including daytime when warmth is off. If you disabled Night Light, remove `enabled: false` under `night_light` and restart Cubicle before using the shortcut.

In Umbriel, add this to your bindings table.

```toml
"Mod+Shift+G" = { action = "spawn cubicle night-light toggle", repeat = false }
```

In niri, add this to your `binds` block.

```kdl
Mod+Shift+G repeat=false hotkey-overlay-title="Toggle Night Light" { spawn "cubicle" "night-light" "toggle"; }
```

In Hyprland, add the Lua binding to `hyprland.lua`.

```lua
hl.bind("SUPER + SHIFT + G", hl.dsp.exec_cmd("cubicle night-light toggle"))
```

For hyprlang in `hyprland.conf`, use `bind = SUPER SHIFT, G, exec, cubicle night-light toggle`.

### Follow sunset and sunrise

Use `night_light.solar` in place of `night_light.schedule` to apply warmth between sunset and sunrise. Set `source: "geoclue"` to get an approximate location from the system GeoClue service.

```yaml
night_light:
  solar:
    source: "geoclue"
```

Cubicle requests city-level accuracy while automatic Night Light can apply warmth. It refreshes the location hourly and keeps it in memory. GeoClue uses the system's location providers, which can include network services. The desktop or system must authorize Cubicle's desktop ID, `io.github.washkinazy.cubicle`. In standalone Wayland sessions, authorization depends on the session's GeoClue agent or the system's GeoClue policy. When location is unavailable, automatic warmth stays off and Cubicle retries in five minutes. The standalone Night Light bar item's hover shows the location status. Manual warmth remains available wherever gamma control is supported. [GeoClue client API](https://www.freedesktop.org/software/geoclue/docs/gdbus-org.freedesktop.GeoClue2.Client.html) · [GeoClue policy and providers](https://man.archlinux.org/man/extra/geoclue/geoclue.5.en)

For a fixed location, supply both coordinates in decimal degrees, with north and east positive. This example uses London.

```yaml
night_light:
  temperature: 4500

  solar:
    latitude: 51.507
    longitude: -0.127
```

Cubicle calculates the sun's position locally and checks it at minute boundaries, with more frequent checks during the warm-up. Solar mode uses UTC, so changes to your local timezone or daylight saving time do not shift the schedule. During polar night warmth stays on, and during polar day it stays off. [NOAA solar calculation details](https://www.gml.noaa.gov/grad/solcalc/solareqns.PDF)

## Wallpaper

Run `cubicle wallpaper` from your Wayland session or bind that command in your compositor. You can also find **Wallpaper** in the launcher or place `wallpaper` in the bar. Browse a folder, select a PNG or JPEG, and click **Apply** after its preview loads. The picker enables wallpaper and updates the default image immediately. Per-output overrides still take precedence.

The picker saves to `wallpaper.yaml` beside your main configuration. You can edit that file directly to choose a fit, set a fallback color, add per-output images, or disable Cubicle's wallpaper. Valid edits apply without restarting. [Wallpaper template](../wallpaper.example.yaml)

```yaml
image: "wallpapers/default.png"
fit: "cover"
background: "#2E3440"

outputs:
  "DP-1": "wallpapers/desk.png"
```

The default image applies to all outputs without an override. Paths may be absolute or relative to the wallpaper file's directory. PNG and JPEG images can be at most 32 MiB, 8192 pixels on either side, and 16 million pixels total. Cubicle decodes one image at a time and caches up to 48 million pixels across the connected outputs. It uses the configured background color for an unset or unreadable image, or when an image exceeds the cache budget. Without a wallpaper background color, Cubicle uses `theme.background`.

The wallpaper opens at the Wayland background layer, leaves the panel's usable area intact, and allows pointer input to pass through. If another background tool is running, stop it when switching to Cubicle.
