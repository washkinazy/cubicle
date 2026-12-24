use std::{collections::BTreeMap, env, sync::mpsc, thread, time::Duration};

use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::{Event, WlRegistry},
};

use crate::config;

// iced_exwlshell binds layer shell versions 3 through 4.
const LAYER_SHELL_MIN_VERSION: u32 = 3;
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

struct Probe;

impl Dispatch<WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[derive(Debug)]
pub(crate) struct Protocols(BTreeMap<String, u32>);

impl Protocols {
    pub fn has(&self, interface: &str, minimum: u32) -> bool {
        self.0
            .get(interface)
            .is_some_and(|version| *version >= minimum)
    }

    pub fn layer_shell(&self) -> bool {
        self.has("zwlr_layer_shell_v1", LAYER_SHELL_MIN_VERSION)
    }
}

pub(crate) fn inspect() -> config::Result<(Connection, Protocols)> {
    // Adopt an inherited descriptor on the main thread before wayland-client
    // removes WAYLAND_SOCKET. This does not make a blocking socket connection.
    let inherited = env::var_os("WAYLAND_SOCKET")
        .is_some()
        .then(connect_to_env)
        .transpose()?;
    // Both connecting to a named socket and reading its registry can block.
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("cubicle-wayland-probe".into())
        .spawn(move || {
            let result = inherited
                .map_or_else(connect_to_env, Ok)
                .and_then(read_registry);
            let _ = sender.send(result);
        })
        .map_err(|err| format!("could not start the Wayland probe: {err}"))?;

    match receiver.recv_timeout(PROBE_TIMEOUT) {
        Ok(result) => result.map_err(Into::into),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("Wayland connection or registry probe timed out".into())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("Wayland probe stopped unexpectedly".into())
        }
    }
}

fn connect_to_env() -> Result<Connection, String> {
    Connection::connect_to_env().map_err(|err| {
        format!("could not connect to Wayland ({err}). Run Cubicle inside a Wayland session")
    })
}

fn read_registry(connection: Connection) -> Result<(Connection, Protocols), String> {
    let (registry, _queue) = registry_queue_init::<Probe>(&connection)
        .map_err(|err| format!("could not read the Wayland registry: {err}"))?;
    let protocols = registry.contents().with_list(|globals| {
        let mut versions = BTreeMap::<String, u32>::new();
        for global in globals {
            let version = versions.entry(global.interface.clone()).or_default();
            *version = (*version).max(global.version);
        }
        Protocols(versions)
    });
    registry.destroy();
    Ok((connection, protocols))
}

pub fn connect() -> config::Result<Connection> {
    let (connection, protocols) = inspect()?;
    if !protocols.layer_shell() {
        return Err(format!(
            "the Wayland compositor must provide zwlr_layer_shell_v1 version {LAYER_SHELL_MIN_VERSION} or newer"
        ).into());
    }
    Ok(connection)
}
