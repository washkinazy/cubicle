use std::{future, time::Duration};

use tokio::time::timeout;
use zbus::{Connection, Proxy, zvariant::OwnedFd};

pub(super) async fn inhibit() {
    // The descriptor keeps logind's inhibitor alive. Cancelling this future drops
    // it without holding up the Wayland or panel event queues.
    if let Ok(Ok(inhibitor)) = timeout(Duration::from_secs(2), open()).await {
        future::pending::<()>().await;
        drop(inhibitor);
    }
}

async fn open() -> zbus::Result<OwnedFd> {
    let bus = Connection::system().await?;
    let manager = Proxy::new(
        &bus,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    manager
        .call("Inhibit", &("idle", "Cubicle", "Keep awake", "block"))
        .await
}
