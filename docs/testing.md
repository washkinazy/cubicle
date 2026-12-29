# Panel smoke test

Run this in a disposable Umbriel, niri, or Hyprland session with an isolated session bus for the D-Bus checks. Use the executable built by `cargo build --locked`.

```sh
config_dir=$(mktemp -d)
target/debug/cubicle --config "$config_dir/config.yaml" init
target/debug/cubicle --config "$config_dir/config.yaml" check-config
target/debug/cubicle --config "$config_dir/config.yaml" run
```

1. Check that the bar spans the screen and reserves its configured height. Repeat with `position: "bottom"`.
2. Switch workspaces from the compositor and check that the highlighted workspace updates. Click another workspace button and verify that it activates.
3. Open the calendar from the centered clock. Compare the highlighted date with the local date, move forward and backward a month, and dismiss the popup.
4. Launch two apps that export StatusNotifier items. Check that both icons appear together between the controls and the Session button. Test activation and context menus, then exit both apps and check that the tray section disappears. For an item that exports a DBusMenu, open a submenu and activate an enabled row. Verify that a changing icon or status updates even with the clock disabled.
5. Disable each module in turn and relaunch. Check that the remaining modules are visible and the clock stays centered.

## Automated compositor smoke checks

The smoke script creates temporary Wayland and config directories, checks native workspace IPC discovery, and waits for the compositor to report Cubicle's bar in its layer list. The script starts niri without session integration and keeps both D-Bus addresses inside the fixture. GitHub's **Compositor smoke** workflow checks foreground and managed startup on pull requests that touch application code or the harness. With `--check-notifications`, the foreground check uses a private D-Bus daemon to verify the bottom-center toast anchor. The managed check stops the UI, sends a fixture notification, and verifies its history and toast after the UI returns.

Use `--managed` to launch the session policy, display policy, and clipboard workers and restart the UI in isolation. It verifies worker generations across the restart, opens UI shortcuts with the session bus unavailable, and exercises the idle toggle and clipboard history on supported compositors. Install `wl-copy` from `wl-clipboard` to run the clipboard fixture.

Build Cubicle first, then run the desired check as a regular user.

```sh
cargo build --locked
python3 scripts/smoke-compositor.py niri target/debug/cubicle
python3 scripts/smoke-compositor.py umbriel target/debug/cubicle --render-node /dev/dri/renderD128
python3 scripts/smoke-compositor.py niri target/debug/cubicle --managed
```

The niri check requires Weston and Mesa software rendering. Umbriel needs an accessible graphics render node even on a headless output. Select the render node for your machine. The checks below cover additional features and hardware-dependent behavior.

## Disposable Hyprland sessions

Run the panel, session menu, and idle checks below in a nested Hyprland session. Start Hyprland under a disposable niri or other nested Wayland compositor, with temporary XDG paths and access to a GPU render node. An exercised setup ran Hyprland 0.57.2 under nested niri with a headless Weston parent. Inside Hyprland, run `cubicle doctor` and check that it identifies Hyprland workspace IPC for the child display.

## Session menu smoke test

In disposable Umbriel, niri, and Hyprland sessions, check that the Session button stays at the right end of the bar with an empty or populated tray. Click it and check that the popup opens into the screen from the bar edge. Escape and an outside click should dismiss it. Run `cubicle session` on an isolated session bus and confirm that the same actions appear in a centered overlay. Use fixture power commands or disposable compositor sessions when testing the actions. In Hyprland, cancel the Log out confirmation and verify the session stays open, then confirm and verify the child compositor exits.

## File reload and panel snapshots

`just test` renders a narrow panel and calendar with Iced's headless tiny-skia renderer at 1× and 1.5×. The test checks panel colors, clock centering, popup direction, and the current-day accent. It uses a fixed date and no desktop services.

Run Cubicle with a temporary config in a nested session. Edit a theme color and check that the running bar redraws. Save an invalid edit, then check that the last valid theme is still visible. Restore valid YAML and check that live reload resumes. Change the bar edge and restart Cubicle to verify placement. On a nested compositor with multiple outputs, repeat with different output scales and both bar edges.

## OSD smoke test

1. Start Cubicle and check that no OSD appears until an observed value changes.
2. Raise, lower, and mute the default playback device using your existing shortcuts. Check the speaker icon and level bar, and confirm mute clears the bar. Toggle microphone mute and check its icon. With supported hardware, change display brightness and toggle the keyboard locks.
3. Make several changes in quick succession. Check that one overlay updates and dismisses after the configured timeout from the last change.
4. Click where the overlay overlaps a window. The underlying window should receive the click. Check that the panel still responds and the overlay never reserves screen space.
5. Set `enabled: false` under `osd` and restart. Check that volume and brightness changes no longer open the overlay.

## Idle smoke test

Run in a disposable nested session. Give Cubicle a short idle rule whose `command` and `resume` each write a distinct marker to a temporary file. Check that the idle marker appears once, then move the pointer and check for the resume marker.

Turn **Idles** off before the next timeout. Verify that the rule stays paused. Turn **Idles** on and check that a fresh timeout elapses before the next idle marker. Repeat with `cubicle idle toggle`. If you use the optional `keep-awake` bar item, right-click it to try its timed preset.

Enable the named schedule with short test delays and an isolated test locker. In Umbriel, niri, and Hyprland, verify blanking, then locking after the specified delay. Activity during the delay should restore display power and restart the schedule. Check fullscreen protection and confirm that toggling manual Keep Awake works independently. Use fixture media and fake suspend commands for power action tests.

## Isolated tray and media tests

GitHub Actions runs the StatusNotifier and MPRIS integration checks on private session buses. These cover registration, event-driven item updates and removal, menu layout and activation, watcher replacement, and media status and owner changes.

```sh
dbus-run-session -- env CUBICLE_TEST_PRIVATE_BUS=1 cargo test --locked status_notifier_round_trip -- --ignored
dbus-run-session -- env CUBICLE_TEST_PRIVATE_BUS=1 cargo test --locked event_driven_tray_round_trip -- --ignored
dbus-run-session -- env CUBICLE_TEST_PRIVATE_BUS=1 cargo test --locked mpris_signal_round_trip -- --ignored
```

## Lock screen smoke test

Run in disposable Umbriel, niri, and Hyprland sessions with an isolated PAM test account. Use a temporary Cubicle config with the default lock screen and a fixture image in `wallpaper.yaml`. Run `cubicle --config PATH lock-screen` from inside each nested session.

1. Check that the lock covers every output and the password field masks input. Add or remove an output while locked.
2. Check that the clock displays the same time format as the bar, including its seconds and 12-hour or 24-hour settings.
3. Submit an incorrect password and confirm that the session remains locked. Submit the test account's correct password and confirm that the compositor restores the session.
4. Repeat with the wallpaper disabled and with an unreadable image. The themed background should leave the prompt usable.
5. Check that a second locker is refused while the first owns the lock. The power action tests use a fake `systemctl` to verify that Cubicle waits for lock readiness before requesting suspend.
