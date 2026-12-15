# Panel smoke test

Run this in a disposable or nested Umbriel or niri session with session D-Bus. Use the executable built by `cargo build --locked`.

```sh
config_dir=$(mktemp -d)
target/debug/cubicle --config "$config_dir/config.toml" init
target/debug/cubicle --config "$config_dir/config.toml" check-config
target/debug/cubicle --config "$config_dir/config.toml" run
```

1. Check that the bar spans the screen and reserves its configured height. Repeat with `position = "bottom"`.
2. Switch workspaces from the compositor and check that the highlighted workspace updates. Click another workspace button and verify that it activates.
3. Open the calendar from the centered clock. Compare the highlighted date with the local date, move forward and backward a month, and dismiss the popup.
4. Launch an app that exports a StatusNotifier item. Check that its icon appears on the right, test its activation and context-menu methods, then exit the app and check that the item disappears.
5. Disable each module in turn and relaunch. Check that the remaining modules are visible and the clock stays centered.

## Isolated tray test

Run the StatusNotifier registration, activation, and removal test against a private session bus.

```sh
dbus-run-session -- env CUBICLE_TEST_PRIVATE_BUS=1 cargo test --locked status_notifier_round_trip -- --ignored
```
