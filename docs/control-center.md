# Control Center

Select the speaker or **Controls** button in the bar to adjust audio and session settings. The button pairs a speaker icon with the current volume and uses a muted speaker when output is muted. It adds icons while the microphone is muted, Do Not Disturb is active, or Keep Awake is active. The popover opens below a top bar or above a bottom bar. Click outside it, press Escape, or select **Close** to dismiss it.

- **Output** changes volume in five-point steps and toggles output mute. Volume changes preserve channel balance and stop increasing when a channel reaches 100%.
- **Microphone** toggles mute for the default input device.
- **Do Not Disturb** controls the built-in notification service. Quiet notifications are still recorded in history.
- **Keep Awake** pauses inactivity handling until you turn it off or the configured timed preset expires.
- **Night Light** switches display warmth on or off. **Automatic** returns to the configured schedule. A separate bar icon appears while you have explicitly switched it off. [Night Light keybind](display.md#pause-or-resume-from-a-keybind)

The [Session menu](session.md) has its own button after the tray and reuses the bar popup behavior.

The separate [Bluetooth panel](bluetooth.md) opens from the Bluetooth status icon when a BlueZ adapter is available.

The popover links to **Clipboard** and **Notifications** when enabled. Audio needs `pactl` and a PulseAudio-compatible server. Cubicle shares its audio observer with the OSD. This keeps the popover current when you use a media key or another audio tool. Session switches use the same services as their dedicated panels and need those services enabled and supported.

Audio controls check the displayed device and state again before sending a command to that device. If the check finds a change, retry with the refreshed control.

To put the dedicated controls back on the bar, add `control_center = false` under `[bar.modules]` and restart Cubicle.
