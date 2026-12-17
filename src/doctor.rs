mod resource;

use std::{
    env, ffi::OsStr, fs, os::unix::fs::PermissionsExt, path::Path, sync::mpsc, thread,
    time::Duration,
};

use tokio::time::timeout;
use zbus::{Connection, fdo::DBusProxy};

use crate::{
    app::wayland::{self, Protocols},
    components::osd,
    compositor::Discovery,
    config::{self, Backend, Config, IdleInhibitor},
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const CUBICLE_NOTIFICATIONS: &str = "io.github.washkinazy.Cubicle.Notifications";

#[derive(Default)]
pub(crate) struct Measurement {
    pub seconds: Option<u64>,
    pub pid: Option<u32>,
}

pub(crate) fn parse_seconds(value: Option<&OsStr>) -> config::Result<u64> {
    value
        .and_then(OsStr::to_str)
        .and_then(|value| value.parse().ok())
        .filter(|value| (1..=60).contains(value))
        .ok_or_else(|| "--measure requires a whole number of seconds from 1 to 60".into())
}

pub(crate) fn parse_pid(value: Option<&OsStr>) -> config::Result<u32> {
    value
        .and_then(OsStr::to_str)
        .and_then(|value| value.parse().ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| "--pid requires a positive process ID".into())
}

pub(crate) fn run(path: &Path, default_path: bool, measurement: Measurement) -> config::Result<()> {
    if measurement.pid.is_some() && measurement.seconds.is_none() {
        return Err("--pid requires --measure".into());
    }
    let config = config::load(path, default_path)?;
    if path.try_exists()? {
        println!("Config: valid ({})", path.display());
    } else {
        println!(
            "Config: using built-in defaults ({} is absent)",
            path.display()
        );
    }

    // Capture compositor selection before Wayland consumes WAYLAND_SOCKET.
    let discovery = Discovery::from_env(config.compositor.backend);
    inspect_wayland(&config);
    if config.bar.layout.contains(config::BarItem::Workspaces)
        && config.compositor.backend != Backend::None
    {
        if let Some(backend) = discovery.detected_backend() {
            println!("Workspaces: {backend:?} IPC socket found");
        } else {
            println!("Workspaces: no matching compositor IPC socket found");
        }
    } else {
        println!("Workspaces: disabled");
    }
    if config.idle.enabled
        && config
            .idle
            .timers
            .as_ref()
            .is_some_and(|timers| timers.blank_seconds.is_some())
    {
        if discovery.output_power_available() {
            println!("Idle display blanking: matching compositor IPC socket found");
        } else {
            println!("Idle display blanking: no matching Umbriel or niri IPC socket found");
        }
    }
    inspect_buses(&config)?;
    inspect_hardware(&config);

    if let Some(seconds) = measurement.seconds {
        resource::measure(measurement.pid, Duration::from_secs(seconds))?;
    }
    Ok(())
}

fn inspect_wayland(config: &Config) {
    // Registry round trips are synchronous. Keep a slow or stalled peer from
    // holding up diagnostics for audio, hardware, or D-Bus.
    let (sender, receiver) = mpsc::sync_channel(1);
    let thread = thread::Builder::new()
        .name("cubicle-wayland-probe".into())
        .spawn(move || {
            let result = wayland::inspect()
                .map(|(_, protocols)| protocols)
                .map_err(|error| error.to_string());
            let _ = sender.send(result);
        });
    match thread {
        Ok(_) => match receiver.recv_timeout(PROBE_TIMEOUT) {
            Ok(Ok(protocols)) => print_protocols(&protocols, config),
            Ok(Err(error)) => println!("Wayland: unavailable ({error})"),
            Err(_) => println!("Wayland: registry probe did not complete"),
        },
        Err(error) => println!("Wayland: could not start registry probe ({error})"),
    }
}

fn print_protocols(protocols: &Protocols, config: &Config) {
    match protocols.layer_shell() {
        true => println!("Wayland: layer shell v3 or newer available"),
        false => println!("Wayland: layer shell v3 or newer is required for Cubicle surfaces"),
    }

    feature(
        "Idle tracking",
        config.idle.enabled,
        protocols.has("ext_idle_notifier_v1", 1),
        "ext-idle-notify-v1",
    );
    feature(
        "Keep awake",
        config.idle.enabled,
        protocols.has("zwp_idle_inhibit_manager_v1", 1),
        "idle-inhibit-unstable-v1",
    );
    if config.idle.enabled {
        let fullscreen = config
            .idle
            .inhibitors()
            .any(|source| source == IdleInhibitor::Fullscreen);
        let game = !config.idle.activity.game_app_ids.is_empty()
            && config
                .idle
                .inhibitors()
                .any(|source| source == IdleInhibitor::Game);
        for (name, version) in [
            ("Fullscreen idle safeguard", fullscreen.then_some(2)),
            ("Game idle safeguard", game.then_some(1)),
        ] {
            if let Some(version) = version {
                feature(
                    name,
                    true,
                    protocols.has("zwlr_foreign_toplevel_manager_v1", version),
                    "wlr-foreign-toplevel-management",
                );
            }
        }
    }
    feature(
        "Cubicle lock screen",
        config.lock_screen.enabled,
        protocols.has("ext_session_lock_manager_v1", 1),
        "ext-session-lock-v1",
    );
    feature(
        "Night Light",
        config.night_light.enabled,
        protocols.has("zwlr_gamma_control_manager_v1", 1),
        "wlr-gamma-control",
    );
    let (clipboard, protocol) = if protocols.has("ext_data_control_manager_v1", 1) {
        (true, "ext-data-control-v1")
    } else if protocols.has("zwlr_data_control_manager_v1", 1) {
        (true, "wlr-data-control")
    } else {
        (false, "ext-data-control-v1 or wlr-data-control")
    };
    feature(
        "Clipboard history",
        config.clipboard.enabled,
        clipboard,
        protocol,
    );
}

fn feature(name: &str, enabled: bool, available: bool, protocol: &str) {
    match (enabled, available) {
        (true, true) => println!("{name}: enabled, {protocol} advertised"),
        (true, false) => println!("{name}: unavailable, compositor does not advertise {protocol}"),
        (false, true) => println!("{name}: disabled, {protocol} advertised"),
        (false, false) => println!("{name}: disabled, {protocol} unavailable"),
    }
}

fn inspect_buses(config: &Config) -> config::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let (session, system) = tokio::join!(
            timeout(PROBE_TIMEOUT, notification_owner()),
            timeout(PROBE_TIMEOUT, logind_available(config)),
        );
        match session {
            Ok(Ok(NotificationOwner::Cubicle)) => println!("Notifications: owned by Cubicle"),
            Ok(Ok(NotificationOwner::Other)) => {
                println!("Notifications: owned by another session service")
            }
            Ok(Ok(NotificationOwner::Unowned)) if config.notifications.enabled => {
                println!("Notifications: enabled, no current session owner");
            }
            Ok(Ok(NotificationOwner::Unowned)) => {
                println!("Notifications: disabled, no current session owner")
            }
            _ => println!("Notifications: session bus probe unavailable"),
        }
        match system {
            Ok(Ok(Some(true))) => println!("Sleep protection: logind owns its system bus name"),
            Ok(Ok(Some(false))) => {
                println!("Sleep protection: logind has no current system bus owner")
            }
            Ok(Ok(None)) => println!("Sleep protection: no locker service configured"),
            _ => println!("Sleep protection: system bus probe unavailable"),
        }
    });
    Ok(())
}

enum NotificationOwner {
    Cubicle,
    Other,
    Unowned,
}

async fn notification_owner() -> zbus::Result<NotificationOwner> {
    let connection = Connection::session().await?;
    let bus = DBusProxy::new(&connection).await?;
    let owner = match bus.get_name_owner(NOTIFICATIONS.try_into()?).await {
        Ok(owner) => owner,
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => return Ok(NotificationOwner::Unowned),
        Err(error) => return Err(error.into()),
    };
    // Cubicle uses separate connections so apps allowed to send notifications
    // cannot invoke its history controls. Compare the bus-assigned process IDs.
    let notification_pid = bus.get_connection_unix_process_id(owner.into()).await?;
    let control_pid = match bus
        .get_connection_unix_process_id(CUBICLE_NOTIFICATIONS.try_into()?)
        .await
    {
        Ok(pid) => Some(pid),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
        Err(error) => return Err(error.into()),
    };
    Ok(if control_pid == Some(notification_pid) {
        NotificationOwner::Cubicle
    } else {
        NotificationOwner::Other
    })
}

async fn logind_available(config: &Config) -> zbus::Result<Option<bool>> {
    if !config.idle.enabled || !(config.lock_screen.enabled || config.idle.logind.is_some()) {
        return Ok(None);
    }
    let connection = Connection::system().await?;
    let bus = DBusProxy::new(&connection).await?;
    Ok(Some(
        bus.name_has_owner("org.freedesktop.login1".try_into()?)
            .await?,
    ))
}

fn inspect_hardware(config: &Config) {
    if osd::backlight_available() {
        println!("Display brightness: readable Linux backlight device found");
    } else {
        println!(
            "Display brightness: no readable /sys/class/backlight device (external displays may require separate controls)"
        );
    }

    let audio = config.bar.layout.contains(config::BarItem::Audio)
        || config.bar.layout.contains(config::BarItem::ControlCenter)
        || (config.osd.enabled && (config.osd.volume || config.osd.microphone));
    let pipewire = config.idle.enabled
        && config
            .idle
            .inhibitors()
            .any(|source| matches!(source, IdleInhibitor::Playback | IdleInhibitor::Recording));
    let built_in_locker = config.lock_screen.enabled && config.idle.logind.is_none();
    let locker = built_in_locker || config.idle.logind.is_some();
    for (program, reason, needed) in [
        ("pactl", "audio controls or OSD", audio),
        ("gio", "launcher apps and files", config.launcher.enabled),
        ("pw-dump", "PipeWire idle safeguards", pipewire),
        ("systemctl", "lock and suspend actions", locker),
        (
            "systemd-escape",
            "compositor-specific lock service",
            built_in_locker,
        ),
    ] {
        if needed {
            let available = if in_path(program) {
                "found on PATH"
            } else {
                "missing from PATH"
            };
            println!("{program}: {available} ({reason})");
        }
    }
}

fn in_path(program: &str) -> bool {
    env::var_os("PATH")
        .into_iter()
        .flat_map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .any(|directory| {
            fs::metadata(directory.join(program)).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}
