use std::path::Path;

use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, UCred, connect, socket_with,
    sockopt::socket_peercred,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Connection, Target, Workspace, is_socket};
use crate::config::Backend;

pub(super) fn display_connection(display: &Path) -> Option<Connection> {
    let name = display.file_name()?.to_str()?;
    let peer = peer_at(display)?;
    let path = display.with_file_name(format!("niri.{name}.{}.sock", peer.pid.as_raw_pid()));
    is_socket(&path).then_some(Connection {
        backend: Backend::Niri,
        path,
        expected_peer: Some(peer),
        hyprland: None,
    })
}

pub(super) fn peer_at(path: &Path) -> Option<UCred> {
    // Avoid a blocking connect if the peer has an overloaded accept queue.
    let address = SocketAddrUnix::new(path).ok()?;
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )
    .ok()?;
    connect(&socket, &address).ok()?;
    socket_peercred(&socket).ok()
}

#[derive(Deserialize)]
struct NiriWorkspace {
    id: u64,
    idx: u32,
    name: Option<String>,
    output: Option<String>,
    is_active: bool,
}

#[derive(Deserialize)]
struct Inventory {
    workspaces: Vec<NiriWorkspace>,
}

#[derive(Deserialize)]
struct Activation {
    id: u64,
}

pub fn subscribe() -> Value {
    json!("EventStream")
}

pub(super) fn logout() -> Value {
    json!({ "Action": { "Quit": { "skip_confirmation": false } } })
}

pub(super) fn set_outputs_powered(powered: bool) -> Value {
    if powered {
        json!({ "Action": { "PowerOnMonitors": {} } })
    } else {
        json!({ "Action": { "PowerOffMonitors": {} } })
    }
}

pub fn activate(id: u64) -> Value {
    json!({ "Action": { "FocusWorkspace": { "reference": { "Id": id } } } })
}

pub fn apply(mut event: Value, state: &mut Vec<Workspace>) -> serde_json::Result<bool> {
    if let Some(payload) = event.get_mut("WorkspacesChanged") {
        let inventory: Inventory = serde_json::from_value(payload.take())?;
        *state = inventory
            .workspaces
            .into_iter()
            .map(|workspace| Workspace {
                target: Target::Niri(workspace.id),
                label: workspace.name.unwrap_or_else(|| workspace.idx.to_string()),
                order: workspace.idx,
                output: workspace.output,
                active: workspace.is_active,
            })
            .collect();
        return Ok(true);
    }

    if let Some(payload) = event.get_mut("WorkspaceActivated") {
        let activation: Activation = serde_json::from_value(payload.take())?;
        let target = Target::Niri(activation.id);
        if let Some(workspace) = state.iter().find(|workspace| workspace.target == target) {
            let output = workspace.output.clone();
            for workspace in state
                .iter_mut()
                .filter(|workspace| workspace.output == output)
            {
                workspace.active = workspace.target == target;
            }
            return Ok(true);
        }
    }
    Ok(false)
}
