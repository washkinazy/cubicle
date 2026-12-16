use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::{Event, WlRegistry},
};

use crate::config;

// iced_exwlshell 0.20 binds layer shell versions 3 through 4.
const LAYER_SHELL_MIN_VERSION: u32 = 3;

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

pub fn connect() -> config::Result<Connection> {
    let connection = Connection::connect_to_env().map_err(|err| {
        format!("could not connect to Wayland ({err}). Run Cubicle inside a Wayland session")
    })?;
    let (registry, _queue) = registry_queue_init::<Probe>(&connection)
        .map_err(|err| format!("could not read the Wayland registry: {err}"))?;
    let supported = registry.contents().with_list(|globals| {
        globals
            .iter()
            .find(|global| global.interface == "zwlr_layer_shell_v1")
            .is_some_and(|global| global.version >= LAYER_SHELL_MIN_VERSION)
    });
    registry.destroy();
    if !supported {
        return Err(format!(
            "the Wayland compositor must provide zwlr_layer_shell_v1 version {LAYER_SHELL_MIN_VERSION} or newer"
        ).into());
    }
    Ok(connection)
}
