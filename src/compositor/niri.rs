use serde::Deserialize;
use serde_json::{Value, json};

use super::{Target, Workspace};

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
