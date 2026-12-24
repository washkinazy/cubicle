# Architecture

Cubicle runs as one Rust executable. `main.rs` loads the configuration and dispatches commands. `app.rs` starts the Wayland and Iced runtime, combines subscriptions, and routes messages and window events. The application translates requests to open a layer or popup into backend actions. Each component owns its state and the logic for its surfaces.

## Components

| Module | Responsibilities |
| --- | --- |
| `components/bar` | Owns the panel layout and calendar popup. Presents workspaces, the clock, tray items, and buttons for Control Center and the session menu. |
| `components/control_center` | Presents audio, notification, idle, and display controls and routes requests through the application. |
| `components/audio` | Shares default output and microphone state over one pactl subscription and runs bounded audio commands. |
| `components/idle` | Owns inactivity timers, media safeguards, logind integration, and the Keep awake inhibitor. Exposes status and accepts commands. |
| `components/lock_screen` | Owns Wayland session lock surfaces and PAM authentication. Runs as a separate process for each locked compositor socket. |
| `components/session` | Owns the session menu, its open-only D-Bus shortcut, and the dispatch of user-selected power actions. |
| `components/launcher` | Owns command palette state, bounded app and file discovery, and a separate D-Bus shortcut endpoint. |
| `components/night_light` | Computes the warm color schedule and owns per-output gamma controls on a separate Wayland event queue. |
| `components/wallpaper` | Tracks outputs, caches decoded images, and owns one non-interactive background layer per output. Its picker browses local images and saves to the separate wallpaper configuration. |
| `components/osd` | Observes audio and hardware feedback and owns the overlay and its dismissal timer. |
| `components/tray` | Hosts StatusNotifier items on D-Bus and exposes item data and actions to panel consumers. |
| `components/notifications` | Hosts the desktop notification service and owns the popup and history panel. |
| `components/clipboard` | Reads regular data-control selections, manages bounded text history, and offers selected entries back to Wayland. |

The application passes idle status to the bar and forwards Keep awake requests to the idle service. The bar uses the tray service and compositor adapters through their typed interfaces. Shared presentation helpers live in `ui/style.rs`. Configuration parsing and validation are independent of the UI. The read-only `config/watch` module watches the main and wallpaper TOML files and sends validated settings to the application.

Add shell features under `components/` and wire their subscriptions and surfaces through the application.

## UI and theme

[Iced](https://iced.rs/) provides the widgets and rendering. [iced_exwlshell](https://github.com/waycrate/exwlshelleventloop) gives the bar a Wayland layer surface and the calendar an anchored popup. The panel is edge-anchored and can reserve an exclusive zone for maximized and tiled windows.

[COSMIC's design system](https://system76.com/cosmic/ux) is the reference for a shared palette and independently configurable panel modules. Cubicle defines semantic color, spacing, and corner-radius settings in TOML. The panel and other surfaces use the same theme helpers.

## Compositors

The workspace view consumes normalized workspace state and sends an activation request through the selected adapter. The [Umbriel](https://docs.noctalia.dev/umbriel/ipc/) and [niri](https://docs.rs/niri-ipc/latest/niri_ipc/) adapters translate workspace events directly. The [Hyprland adapter](https://wiki.hypr.land/ipc/) coalesces workspace and monitor events and refreshes workspace state on demand. Activation uses a separate request connection. To add another compositor, implement its workspace stream and activation mapping behind this boundary. A compositor with layer shell can run the clock and tray with `compositor.backend = "none"`.

## Tray

The tray is a StatusNotifier host over session D-Bus. It joins an existing KDE-compatible watcher if present and can provide its own watcher. The bar displays named PNG/SVG icons from common installed icon themes or ARGB pixmaps supplied by the item. The tray listens for watcher and item events and refreshes its bounded snapshot on change. The bar opens a menu on demand for items that publish a DBusMenu path. Each page reflects the menu when opened. Reopen it to refresh the layout. The tray checks that the item’s D-Bus name still belongs to the same owner before sending an action. Apps without a usable menu can handle their own context-menu request.

## On-screen display

Observers translate sound-server and kernel state changes into display events. The UI presents the newest event in a themed overlay and refreshes the dismiss timer with each update. The overlay has an empty pointer input region, takes no keyboard focus, and leaves the compositor's usable area unchanged. Add a new feedback type at the event boundary and give it a source and a presentation.

## Notifications

The session D-Bus endpoint passes validated requests through a bounded queue to the notification model. One timer follows the nearest expiry. The UI receives snapshots and submits user actions through the same queue. The model owns the notification lifecycle and verifies sender ownership and the revision of an action before emitting D-Bus signals.

## Idle tracking

The idle service owns a dedicated event queue on Cubicle's Wayland connection. It consumes compositor idle notifications and runs configured commands outside the UI update path. Keep awake holds an idle inhibitor on a transparent, click-through layer surface.
