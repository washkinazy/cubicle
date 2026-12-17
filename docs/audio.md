# Audio panel

The speaker button shows the default output volume and a mute icon when output is muted. A microphone icon appears when the default input is muted. Hover for the audio status or select the button to open the panel. Press Escape or click outside to dismiss it.

- **Output** adjusts volume, toggles mute, and selects the default audio output.
- **Microphone** adjusts input gain when available, toggles mute, and selects the default input. Loopback monitor sources are excluded from the device list.

Volume and gain buttons adjust in five-point steps, preserve channel balance, and stop increasing when a channel reaches 100%. Default device selection sets the server default. Your audio server and applications determine whether existing streams follow that change.

The panel and [Control Center](control-center.md) share an observer with the [OSD](osd.md). They use `pactl` with a PulseAudio-compatible server, including PipeWire with `pipewire-pulse`. Device selection requires a `pactl` version that supports JSON listings. When a listing cannot be read, available controls for the current default devices still work. [pactl manual](https://manpages.debian.org/trixie/pulseaudio-utils/pactl.1.en.html)

Remove `audio` from the bar placement lists and restart Cubicle to hide the dedicated button. When enabled separately, Control Center and OSD remain available.
