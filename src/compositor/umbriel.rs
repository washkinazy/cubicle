use serde::Deserialize;
use serde_json::{Value, json};

use super::{Target, Workspace};

#[derive(Deserialize)]
struct UmbrielWorkspace {
    name: Option<String>,
    index: u32,
    output: Option<String>,
    active: bool,
}

pub fn subscribe() -> Value {
    json!({ "cmd": "subscribe", "events": ["workspaces"] })
}

pub(super) fn logout() -> Value {
    json!({ "cmd": "action", "action": "session-quit", "skip_confirmation": false })
}

pub(super) fn set_outputs_powered(powered: bool) -> Value {
    let action = if powered { "dpms-on" } else { "dpms-off" };
    json!({ "cmd": "action", "action": action })
}

pub fn activate(index: u32, output: Option<String>) -> Value {
    let mut request = json!({ "cmd": "action", "action": "workspace-switch", "workspace": index });
    if let Some(output) = output {
        request["output"] = json!(output);
    }
    request
}

pub fn apply(mut event: Value, state: &mut Vec<Workspace>) -> serde_json::Result<bool> {
    if event.get("event").and_then(Value::as_str) != Some("workspaces") {
        return Ok(false);
    }
    let workspaces: Vec<UmbrielWorkspace> = serde_json::from_value(event["data"].take())?;
    *state = workspaces
        .into_iter()
        .map(|workspace| Workspace {
            target: Target::Umbriel {
                index: workspace.index,
                output: workspace.output.clone(),
            },
            label: workspace
                .name
                .unwrap_or_else(|| workspace.index.to_string()),
            order: workspace.index,
            output: workspace.output,
            active: workspace.active,
        })
        .collect();
    Ok(true)
}
