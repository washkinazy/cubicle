use std::{env, time::Duration};

use futures::{StreamExt, pin_mut};
use tokio::{sync::watch, time::timeout};
use zbus::{Connection, Proxy, connection::Builder, fdo::RequestNameFlags};

use crate::{
    config,
    service::{
        ipc::{self, Endpoint, Role, Update},
        policy::DisplayCommand,
    },
};

use super::{Mode, Status, toggle_shortcut};

const NAME: &str = "io.github.washkinazy.Cubicle.NightLight";
const PATH: &str = "/io/github/washkinazy/Cubicle/NightLight";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);
const IPC_TIMEOUT: Duration = Duration::from_secs(2);

struct Control {
    requests: watch::Sender<Mode>,
    has_schedule: bool,
}

#[zbus::interface(name = "io.github.washkinazy.Cubicle.NightLight")]
impl Control {
    fn toggle(&self) {
        toggle_shortcut(&self.requests, self.has_schedule);
    }
}

async fn connect(requests: watch::Sender<Mode>, has_schedule: bool) -> zbus::Result<Connection> {
    let connection = Builder::session()
        .method_timeout(BUS_TIMEOUT)
        .serve_at(
            PATH,
            Control {
                requests,
                has_schedule,
            },
        )
        .build()
        .await?;
    connection
        .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    Ok(connection)
}

pub(super) async fn serve(requests: watch::Sender<Mode>, has_schedule: bool) {
    if let Ok(Ok(connection)) = timeout(BUS_TIMEOUT, connect(requests, has_schedule)).await {
        connection.closed().await;
    }
}

async fn request_toggle() -> zbus::Result<()> {
    let connection = Builder::session()
        .method_timeout(BUS_TIMEOUT)
        .build()
        .await?;
    let proxy = Proxy::new(&connection, NAME, PATH, NAME).await?;
    proxy.call("Toggle", &()).await
}

async fn toggle_managed() -> Option<Result<(), String>> {
    // An inherited Wayland socket can point at a different display than the name.
    if env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let endpoint = Endpoint::for_session(Role::Display).ok()?;
    let generation = {
        let updates = ipc::watch::<Status>(endpoint.clone());
        pin_mut!(updates);
        match timeout(IPC_TIMEOUT, updates.next()).await.ok()?? {
            Update::Snapshot { generation, .. } => generation,
            Update::Disconnected => return None,
        }
    };
    Some(
        ipc::request(
            &endpoint,
            &generation,
            DisplayCommand::ToggleShortcut,
            IPC_TIMEOUT,
        )
        .await
        .map_err(|error| error.to_string())
        .flatten(),
    )
}

pub(crate) fn toggle() -> config::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        // After attempting a managed request, return its result: it may have
        // toggled the mode even if the acknowledgement was lost.
        if let Some(result) = toggle_managed().await {
            return result.map_err(|error| {
                format!("could not toggle the running Cubicle Night Light: {error}").into()
            });
        }
        match timeout(BUS_TIMEOUT, request_toggle()).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                Err(format!("could not toggle the running Cubicle Night Light: {error}").into())
            }
            Err(_) => Err("timed out contacting the running Cubicle Night Light".into()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires a private session D-Bus"]
    async fn night_light_toggle_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1"),
            "run this test against a private session bus"
        );
        timeout(Duration::from_secs(8), async {
            let (requests, state) = watch::channel(Mode::Automatic);
            let control = connect(requests, true).await.unwrap();

            let (blocked, other_state) = watch::channel(Mode::Automatic);
            assert!(matches!(
                connect(blocked, true).await,
                Err(zbus::Error::NameTaken)
            ));

            for expected in [Mode::Off, Mode::Automatic] {
                // Call the real CLI entry point without acknowledging any watch
                // notifications between toggles, as when Wayland falls behind.
                tokio::task::spawn_blocking(|| {
                    crate::run(["night-light", "toggle"].into_iter().map(Into::into))
                        .map_err(|error| error.to_string())
                })
                .await
                .unwrap()
                .unwrap();
                assert_eq!(*state.borrow(), expected);
            }

            assert_eq!(*other_state.borrow(), Mode::Automatic);
            drop(control);
        })
        .await
        .expect("Night Light D-Bus test timed out");
    }
}
