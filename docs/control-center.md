# Control Center

Select **Controls** in the bar to adjust audio and session settings. The button shows output volume and adds indicators while the microphone is muted, Do Not Disturb is active, Keep Awake is active, or Night Light is warming a display. Close the popover with **Close**, Escape, or the same bar button.

- **Output** changes volume in five-point steps and toggles output mute. Volume changes preserve channel balance and stop increasing when a channel reaches 100%.
- **Microphone** toggles mute for the default input device.
- **Do Not Disturb** controls the built-in notification service. Quiet notifications are still recorded in history.
- **Keep Awake** pauses inactivity handling until you turn it off or the configured timed preset expires.
- **Night Light** switches display warmth on or off. **Automatic** returns to the configured schedule.

The popover links to **Settings** and, when enabled, **Clipboard** and **Notifications**. Audio needs `pactl` and a PulseAudio-compatible server. Cubicle shares its audio observer with the OSD. This keeps the popover current when you use a media key or another audio tool. Session switches use the same services as their dedicated panels and need those services enabled and supported.

Audio controls check the displayed device and state again before sending a command to that device. If the check finds a change, retry with the refreshed control.

To put the dedicated controls back on the bar, add `control_center = false` under `[modules]` and restart Cubicle.
