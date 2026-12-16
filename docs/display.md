# Night Light and wallpaper

These features run inside Cubicle. Enable either section in your `config.toml`, validate with `cubicle check-config`, and restart Cubicle.

## Night Light

With Night Light enabled, open **Controls** to switch warmth on or off or select **Automatic** to return to the schedule. When `modules.control_center = false`, left-click the **Night Light** bar button to toggle warmth and right-click to return to the schedule. Without a schedule, automatic mode keeps warmth off. A manual setting lasts until a restart or until you switch back to automatic mode.

```toml
[night_light]
enabled = true
temperature = 4500

[night_light.schedule]
start = "21:00"
end = "07:00"
```

The two times use your local 24-hour clock and must differ. This example applies warmth from 21:00 until 07:00 the next morning. The service only holds gamma control while it applies warmth and releases it so the compositor can restore the display. The control shows availability and how many displays received the adjustment. Gamma control requires a compatible compositor and display backend. It is exclusive per output, so stop other color-temperature tools such as Gammastep before switching that output to Cubicle. [Wayland gamma control](https://wayland.app/protocols/wlr-gamma-control-unstable-v1)

## Wallpaper

```toml
[wallpaper]
enabled = true
image = "wallpapers/default.png"
fit = "cover"
background = "#2E3440"

[wallpaper.outputs]
"DP-1" = "wallpapers/desk.png"
```

The default image applies to all outputs without an override. Paths may be absolute or relative to the config file's directory. PNG images can be at most 32 MiB, 8192 pixels on either side, and 16 million pixels total. Cubicle decodes one image at a time and caches up to 48 million pixels across the connected outputs. It uses the configured background color for an unset or unreadable image, or when an image exceeds the cache budget. Without a wallpaper background color, Cubicle uses `theme.background`.

The wallpaper opens at the Wayland background layer, leaves the panel's usable area intact, and allows pointer input to pass through. If another background tool is running, stop it when switching to Cubicle.
