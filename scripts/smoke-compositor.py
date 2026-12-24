#!/usr/bin/env python3
"""Check Cubicle's bar and workspace discovery in a disposable Wayland session."""

import argparse
import json
from contextlib import ExitStack
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time


def stop(process):
    for sig in (signal.SIGTERM, signal.SIGKILL):
        if process.poll() is not None:
            return
        try:
            os.killpg(process.pid, sig)
        except ProcessLookupError:
            break
        try:
            process.wait(timeout=3)
            return
        except subprocess.TimeoutExpired:
            pass
    process.wait(timeout=3)


def launch(stack, argv, env, log):
    with log.open("wb") as output:
        process = subprocess.Popen(
            argv, env=env, stdin=subprocess.DEVNULL,
            stdout=output, stderr=subprocess.STDOUT, start_new_session=True,
        )
    stack.callback(stop, process)
    return process


def check_output(argv, env):
    return subprocess.check_output(
        argv, env=env, stdin=subprocess.DEVNULL, stderr=subprocess.STDOUT,
        text=True, timeout=5,
    )


def await_value(description, probe, child, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError(f"child exited while waiting for {description}: {child.returncode}")
        result = probe()
        if result:
            return result
        time.sleep(0.05)
    raise RuntimeError(f"timed out waiting for {description}")


def socket_paths(directory, pattern):
    return sorted(path for path in directory.glob(pattern) if path.is_socket())


def niri_sockets(runtime):
    for socket in socket_paths(runtime, "niri.*.*.sock"):
        match = re.fullmatch(r"niri\.(.+)\.\d+\.sock", socket.name)
        if match and (runtime / match[1]).is_socket():
            return match[1], socket
    return None


def nested_env(root):
    runtime = root / "runtime"
    for directory in (root / "home", root / "cache", root / "config", root / "data", runtime):
        directory.mkdir(mode=0o700)
    return {
        "PATH": os.environ.get("PATH", os.defpath),
        "LANG": "C.UTF-8",
        "HOME": str(root / "home"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_DATA_HOME": str(root / "data"),
        "XDG_RUNTIME_DIR": str(runtime),
        "DBUS_SESSION_BUS_ADDRESS": f"unix:path={root / 'unused-session-bus'}",
        "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={root / 'unused-system-bus'}",
        "PULSE_SERVER": f"unix:{root / 'unused-pulse-socket'}",
    }


def run_smoke(stack, root, backend, binary, render_node, notifications):
    env = nested_env(root)
    if notifications:
        socket = root / "notification-bus"
        address = f"unix:path={socket}"
        bus = launch(
            stack, ["dbus-daemon", "--session", "--nofork", "--nopidfile", f"--address={address}"],
            env, root / "dbus.log",
        )
        await_value("the private notification bus", socket.is_socket, bus)
        env["DBUS_SESSION_BUS_ADDRESS"] = address
    runtime = Path(env["XDG_RUNTIME_DIR"])
    if backend == "niri":
        env["LIBGL_ALWAYS_SOFTWARE"] = "1"
        parent_display = "cubicle-parent"
        parent = launch(
            stack, ["weston", "--backend=headless", "--renderer=gl", "--fake-seat",
                    "--width=1200", "--height=720", "--idle-time=0",
                    "--no-config", f"--socket={parent_display}"],
            env, root / "weston.log",
        )
        await_value(
            "the headless Weston display",
            lambda: (runtime / parent_display).is_socket(), parent,
        )
        niri_config = root / "niri.kdl"
        niri_config.write_text("hotkey-overlay { skip-at-startup; }\n", encoding="utf-8")
        compositor = launch(
            stack, ["niri", "--config", str(niri_config)],
            env | {"WAYLAND_DISPLAY": parent_display},
            root / "niri.log",
        )
        display_name, ipc = await_value("the nested niri sockets", lambda: niri_sockets(runtime), compositor)
        env = env | {"WAYLAND_DISPLAY": display_name, "NIRI_SOCKET": str(ipc)}
        native_ipc = ["niri", "msg"]
        workspaces = json.loads(check_output([*native_ipc, "--json", "workspaces"], env))
    else:
        umbriel_config = root / "umbriel.toml"
        umbriel_config.touch()
        render_env = env | {"WLR_BACKENDS": "headless", "WLR_HEADLESS_OUTPUTS": "1"}
        if render_node is not None:
            render_env["WLR_RENDER_DRM_DEVICE"] = str(render_node)
        compositor = launch(
            stack, ["umbriel", "-c", str(umbriel_config)],
            render_env, root / "umbriel.log",
        )
        display = await_value(
            "the headless Umbriel display",
            lambda: socket_paths(runtime, "wayland-*"), compositor,
        )[0]
        ipc = await_value(
            "the Umbriel IPC socket",
            lambda: socket_paths(runtime, f"umbriel-{display.name}.sock"), compositor,
        )[0]
        env = env | {"WAYLAND_DISPLAY": display.name, "UMBRIEL_SOCKET": str(ipc)}
        native_ipc = ["umbriel"]
        workspaces = check_output([*native_ipc, "workspaces"], env).strip()

    config = root / "cubicle.yaml"
    config.write_text(
        'bar:\n  left: [workspaces]\n  middle: [clock]\n  right: []\n'
        + ''.join(f"\n{feature}:\n  enabled: false\n" for feature in (
            "osd", "idle", "lock_screen", "night_light", "clipboard", "launcher",
        ))
        + ("\nnotifications:\n  placement: bottom-center\n" if notifications
           else "\nnotifications:\n  enabled: false\n"),
        encoding="utf-8",
    )
    diagnostics = check_output([binary, "--config", str(config), "doctor"], env)
    for required in (
        "Wayland: layer shell v3 or newer available",
        f"Workspaces: {backend.capitalize()} IPC socket found",
    ):
        if required not in diagnostics:
            raise RuntimeError(f"missing diagnostic {required!r}\n{diagnostics}")
    if not workspaces:
        raise RuntimeError("the native workspace query did not return a workspace")

    cubicle_log = root / "cubicle.log"
    cubicle = launch(
        stack, [binary, "--config", str(config), "run"],
        env | ({"WAYLAND_DEBUG": "client"} if notifications else {}), cubicle_log,
    )

    def bar_mapped():
        return "cubicle" in check_output([*native_ipc, "layers"], env).lower()

    await_value("the Cubicle bar in the compositor's layer list", bar_mapped, cubicle)
    print(f"Cubicle mapped its bar and found workspace IPC in {backend}")

    if notifications:
        owner = ["gdbus", "call", "--session", "--dest", "org.freedesktop.DBus",
                 "--object-path", "/org/freedesktop/DBus",
                 "--method", "org.freedesktop.DBus.NameHasOwner", "org.freedesktop.Notifications"]
        await_value("Cubicle's notification bus name", lambda: "true" in check_output(owner, env), cubicle)
        check_output(
            ["gdbus", "call", "--session", "--dest", "org.freedesktop.Notifications",
             "--object-path", "/org/freedesktop/Notifications",
             "--method", "org.freedesktop.Notifications.Notify",
             "Cubicle smoke", "0", "", "Placement fixture", "", "[]", "{}", "0"],
            env,
        )
        await_value(
            "the notification toast in the compositor's layer list",
            lambda: "cubicle-notification" in check_output([*native_ipc, "layers"], env),
            cubicle,
        )
        # Match the notification surface by namespace before checking the
        # bottom-only layer-shell anchor. No horizontal edge means centered.
        trace = cubicle_log.read_text(errors="replace")
        surface = re.search(
            r'get_layer_surface\([^\n]*?(zwlr_layer_surface_v1[@#]\d+)[^\n]*"cubicle-notification"\)',
            trace,
        )
        if not surface or f"{surface[1]}.set_anchor(2)" not in trace:
            raise RuntimeError("notification toast did not request a bottom-center anchor")
        print(f"Cubicle mapped a bottom-center notification toast in {backend}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", choices=("umbriel", "niri"))
    parser.add_argument("binary", type=Path)
    parser.add_argument("--render-node", type=Path, help="DRM render node for Umbriel")
    parser.add_argument(
        "--check-notifications", action="store_true",
        help="start a private D-Bus daemon and check notification mapping (enabled in hosted CI)",
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    render_node = None
    if args.render_node is not None:
        if args.backend != "umbriel":
            parser.error("--render-node is only used for Umbriel")
        render_node = args.render_node.resolve()
        if not re.fullmatch(r"renderD\d+", render_node.name) or not render_node.is_char_device():
            parser.error("--render-node must identify a DRM render device")

    with tempfile.TemporaryDirectory(prefix="cubicle-smoke-") as directory:
        root = Path(directory)
        try:
            with ExitStack() as stack:
                run_smoke(
                    stack, root, args.backend, str(binary), render_node, args.check_notifications,
                )
        except (RuntimeError, OSError, subprocess.SubprocessError) as error:
            for log in sorted(root.glob("*.log")):
                print(f"{log.name}\n{log.read_text(errors='replace')[-6000:]}")
            raise SystemExit(str(error)) from error


if __name__ == "__main__":
    main()
