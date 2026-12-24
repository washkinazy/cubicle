# Diagnostics

Run `cubicle doctor` in the session you want to inspect. Pass `--config PATH` to select the same configuration used for `cubicle run`.

```sh
cubicle doctor
cubicle --config /path/to/config.yaml doctor
```

The command checks the YAML, reports advertised Wayland protocols, and looks for the selected compositor's workspace IPC socket. It checks who currently owns the notification service, whether the compositor advertises session lock and logind owns its bus name when a locker is configured, which required tools are on `PATH`, and whether Linux exposes a readable backlight. The diagnostic uses D-Bus ownership queries, which leave service activation to the session. A compositor can advertise gamma control while declining control on an individual output.

A missing session or optional capability appears in the report. Invalid or missing explicitly selected YAML causes an error.

## Measure idle resource use

```sh
cubicle doctor --measure 15
cubicle doctor --measure 15 --pid 12345
```

Use `--pid` when multiple Cubicle instances are running. The sample lasts 1–60 seconds. The process CPU figure is relative to one logical CPU and covers Cubicle's threads. Context-switch counts come from the main thread. The measurement excludes child-process CPU, GPU usage, and renderer frame counts.

For a before-and-after comparison, run both builds in the same compositor with the same config and no input during the sample. Start the sample after the bar and observers have settled. Track subprocess launches separately when comparing idle observers.

With PipeWire safeguards enabled, Cubicle uses one monitor process until the connection drops. Backlight reads follow Linux kernel notifications when available. Readable keyboard lock LEDs retain a polling fallback. [Idle safeguards](idle.md) · [Hardware OSD](osd.md)
