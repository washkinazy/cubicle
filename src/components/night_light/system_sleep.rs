use std::time::Duration;

use futures::StreamExt;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use zbus::{Connection, Proxy};

const LOGIND: &str = "org.freedesktop.login1";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_secs(15);

pub(super) async fn watch_resume(updates: watch::Sender<()>) {
    loop {
        let _ = watch_session(&updates).await;
        sleep(RETRY).await;
    }
}

async fn watch_session(
    updates: &watch::Sender<()>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let bus = timeout(CONNECT_TIMEOUT, Connection::system()).await??;
    let manager = timeout(
        CONNECT_TIMEOUT,
        Proxy::new(
            &bus,
            LOGIND,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        ),
    )
    .await??;
    let mut owners = timeout(CONNECT_TIMEOUT, manager.receive_owner_changed()).await??;
    let mut sleep_events =
        timeout(CONNECT_TIMEOUT, manager.receive_signal("PrepareForSleep")).await??;
    loop {
        tokio::select! {
            _ = owners.next() => return Ok(()),
            event = sleep_events.next() => {
                let Some(event) = event else { return Ok(()); };
                if let Ok((false,)) = event.body().deserialize::<(bool,)>() {
                    updates.send_replace(());
                }
            }
        }
    }
}
