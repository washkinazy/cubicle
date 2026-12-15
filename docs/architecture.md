# Architecture

Cubicle is one Rust executable with modules for the bar, compositor adapters, the StatusNotifier tray service, and config. The first release focuses on the bar. Add new shell surfaces once the panel behavior and theme have had time to develop.

## UI and theme

[Iced](https://iced.rs/) provides the widgets and rendering. [iced_exwlshell](https://github.com/waycrate/exwlshelleventloop) gives the bar a Wayland layer surface and the calendar an anchored popup. The panel is edge-anchored and can reserve an exclusive zone for maximized and tiled windows.

[COSMIC's design system](https://system76.com/cosmic/ux) is the reference for a shared palette and independently configurable panel modules. Cubicle defines its own semantic color, spacing, and corner-radius settings in TOML. The panel and its controls consume the same settings. Theme rendering belongs in the UI while config validation remains independent of Iced.

## Compositors

The workspace view consumes normalized workspace state and sends an activation request through the selected adapter. The adapters subscribe to [Umbriel IPC](https://docs.noctalia.dev/umbriel/ipc/) or [niri IPC](https://docs.rs/niri-ipc/latest/niri_ipc/). Each adapter translates events and uses a separate connection for activation. To add another compositor, implement its workspace stream and activation mapping behind this boundary. A compositor with layer shell can run the clock and tray with `compositor.backend = "none"`.

## Tray

The tray is a StatusNotifier host over session D-Bus. It joins an existing KDE-compatible watcher if present and can provide its own watcher. It displays named PNG/SVG icons from common installed icon themes or ARGB pixmaps supplied by the item. It forwards clicks to StatusNotifier activation and context-menu methods. Apps that require a host-rendered D-Bus menu may have only partial interaction in this release.
