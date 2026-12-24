# On-screen display

Cubicle shows an overlay near the bottom center of the output selected by the compositor. A new change updates the visible overlay and restarts its dismiss timer. The overlay allows clicks to pass through to the window underneath.

Volume and brightness use an icon beside a continuous level bar with square edges. Amplified volume above 100% also shows the exact percentage. Output mute clears the level bar and changes the speaker icon. Microphone changes use distinct icons and short state labels. Keyboard changes show the lock key and whether it is on or off. Cubicle uses short labels when the icon font lacks the needed glyphs.

## What Cubicle observes

- **Output volume and mute, and microphone mute.** Cubicle watches the default playback and input devices on a PulseAudio-compatible server. Install `pactl` (the `pulseaudio-utils` package on Fedora and Debian-based systems) for these features. PipeWire works through `pipewire-pulse`. [pactl reference](https://manpages.ubuntu.com/manpages/focal/man1/pactl.1.html)
- **Display brightness.** Brightness changes reported under `/sys/class/backlight`. External monitors controlled exclusively through DDC/CI usually do not expose a device there. [Linux backlight interface](https://kernel.org/doc/html/latest/admin-guide/abi-stable.html)
- **Caps Lock, Num Lock, and Scroll Lock.** Changes to the keyboard indicators Linux exposes under `/sys/class/leds`. Detection depends on the keyboard and whether the compositor updates its indicators. [Linux LED class](https://kernel.org/doc/html/latest/leds/leds-class.html)

Display brightness follows kernel backlight notifications, with a one-second polling fallback for readable backlights when the notification socket is unavailable. Readable lock indicators are checked every 200 ms because sysfs keyboard LEDs do not reliably send change notifications. When no matching lock LED is readable, the shell only checks for devices every ten seconds. If backlight notifications are unavailable and no backlight is readable, backlight discovery also runs every ten seconds.

The first reading establishes a baseline silently. Cubicle combines mirrored keyboard LEDs by lock key, so an LED catching up to the reported state stays silent. If a feature has no readable device or service, the other observers continue working. The OSD needs no elevated privileges.

## Configuration and shortcuts

The OSD is enabled by default, including for existing configs without an `osd` table. Configure its sources, timeout, and bottom inset under [`osd` in the config reference](configuration.md).

Keep your existing Umbriel or niri media key bindings. A change from the compositor, another app, or a command-line tool can appear in the OSD. For example, in a PipeWire session with WirePlumber:

```sh
wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+
wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-
wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle
wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle
```

For manual checks, run one command at a time while Cubicle is running. [WirePlumber wpctl reference](https://pipewire.pages.freedesktop.org/wireplumber/man/wpctl.html)
