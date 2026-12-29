# Control Center

Select **Controls** in the bar to adjust session settings and access quick audio controls. The dedicated [Audio panel](audio.md) is available from the speaker button. If the Audio module is disabled, the Controls button shows speaker volume and microphone mute status when available. The popover opens below a top bar or above a bottom bar. Click outside it or press Escape to dismiss it.

- **Wi-Fi** switches the wireless radio on or off when NetworkManager reports a supported adapter. Use **Networks** to manage connections.
- **Bluetooth** switches the selected adapter on or off. Use **Devices** to manage pairing and connections.
- **Volume** sets output level with a slider and provides a mute button. Changes preserve channel balance and stop increasing when a channel reaches 100%.
- **Microphone** adjusts gain when the default input reports a level and provides a mute control.
- **Do Not Disturb** controls the built-in notification service. Quiet notifications are still recorded in history.
- **Idles** pauses inactivity handling when switched off and resumes it when switched on. [Idle keybind](idle.md#toggle-from-a-keybind)
- **Night Light** switches display warmth on or off. **Automatic** returns to the configured schedule. A separate bar icon appears while you have explicitly switched it off. [Night Light keybind](display.md#pause-or-resume-from-a-keybind)

The [Session menu](session.md) has its own button after the tray and reuses the bar popup behavior.

The separate [Bluetooth panel](bluetooth.md) opens from the Bluetooth status icon when a BlueZ adapter is available.

The popover links to **Wallpaper** and, when enabled, **Clipboard** and **Notifications**. Audio needs `pactl` and a PulseAudio-compatible server. Cubicle shares its audio observer with the OSD. This keeps the popover current when you use a media key or another audio tool. Session switches use the same services as their dedicated panels and need those services enabled and supported.

Audio controls check the displayed device and state again before sending a command to that device. If the check finds a change, retry with the refreshed control.

To use separate buttons, add the desired modules to `bar.left`, `bar.middle`, or `bar.right`. Remove `control-center` from the lists if you want to hide the grouped control. Restart Cubicle after editing the layout.
