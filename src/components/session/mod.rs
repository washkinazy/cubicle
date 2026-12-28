mod control;
pub(crate) mod view;

use std::{process::Stdio, time::Duration};

use tokio::{process::Command, time::timeout};

use crate::{
    components::idle,
    compositor::Discovery,
    config::{Config, IdleAction},
};

pub(crate) use control::{open, watch};

const POWER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Action {
    Lock,
    Suspend,
    Restart,
    Logout,
    LogoutConfirmed,
    Shutdown,
}

#[derive(Clone)]
pub(crate) struct Service {
    idle: idle::PowerActions,
    compositor: Discovery,
    confirm_logout: bool,
}

impl Service {
    pub(crate) fn new(config: &Config, discovery: Discovery, named_wayland_display: bool) -> Self {
        Self {
            idle: idle::PowerActions::new(config, named_wayland_display),
            confirm_logout: discovery.requires_logout_confirmation(),
            compositor: discovery,
        }
    }

    pub(crate) fn needs_logout_confirmation(&self) -> bool {
        self.confirm_logout
    }

    pub(crate) async fn perform(self, action: Action) -> Result<(), String> {
        match action {
            Action::Lock => self
                .idle
                .perform(IdleAction::Lock)
                .await
                .map_err(|error| error.to_string()),
            Action::Suspend => self
                .idle
                .perform(IdleAction::Suspend)
                .await
                .map_err(|error| error.to_string()),
            Action::Restart => request_system_power("reboot").await,
            Action::Logout | Action::LogoutConfirmed => self
                .compositor
                .logout(action == Action::LogoutConfirmed)
                .await
                .map_err(|error| error.to_string()),
            Action::Shutdown => request_system_power("poweroff").await,
        }
    }
}

async fn request_system_power(operation: &str) -> Result<(), String> {
    let status = timeout(POWER_TIMEOUT, system_power_command(operation).status())
        .await
        .map_err(|_| format!("system {operation} request timed out"))?
        .map_err(|error| format!("could not request system {operation}: {error}"))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("system {operation} request failed ({status})"))
}

fn system_power_command(operation: &str) -> Command {
    let mut command = Command::new("systemctl");
    command
        .args(["--check-inhibitors=yes", operation])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_power_requests_use_inhibitor_checks() {
        for operation in ["reboot", "poweroff"] {
            let command = system_power_command(operation);
            assert_eq!(command.as_std().get_program(), "systemctl");
            assert!(
                command
                    .as_std()
                    .get_args()
                    .eq(["--check-inhibitors=yes", operation])
            );
        }
    }
}
