use std::time::Duration;

use futures::{SinkExt, Stream};
use iced::stream;
use tokio::{
    sync::mpsc,
    time::{sleep, timeout},
};
use zbus::{
    Connection, Proxy,
    connection::Builder,
    fdo::{Error, RequestNameFlags},
};

use crate::config;

const NAME: &str = "io.github.washkinazy.Cubicle.Session";
const PATH: &str = "/io/github/washkinazy/Cubicle/Session";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(5);

struct Control(mpsc::Sender<()>);

#[zbus::interface(name = "io.github.washkinazy.Cubicle.Session")]
impl Control {
    fn open(&self) -> zbus::fdo::Result<()> {
        match self.0.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                Err(Error::Failed("Cubicle session menu is unavailable".into()))
            }
        }
    }
}

async fn connect(sender: mpsc::Sender<()>) -> zbus::Result<Connection> {
    // Serve only the open method on a dedicated connection. An existing
    // Cubicle process keeps control of its shortcut if another instance runs.
    let connection = Builder::session()
        .method_timeout(BUS_TIMEOUT)
        .serve_at(PATH, Control(sender))
        .build()
        .await?;
    connection
        .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    Ok(connection)
}

pub(crate) fn watch() -> impl Stream<Item = ()> {
    stream::channel(1, async move |mut output| {
        loop {
            let (sender, mut receiver) = mpsc::channel(1);
            if let Ok(Ok(connection)) = timeout(BUS_TIMEOUT, connect(sender)).await {
                loop {
                    tokio::select! {
                        _ = connection.closed() => break,
                        event = receiver.recv() => {
                            if event.is_none() {
                                break;
                            }
                            if output.send(()).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
            sleep(RETRY).await;
        }
    })
}

pub(crate) fn open() -> config::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        timeout(BUS_TIMEOUT, async {
            let connection = Builder::session()
                .method_timeout(BUS_TIMEOUT)
                .build()
                .await?;
            let proxy = Proxy::new(&connection, NAME, PATH, NAME).await?;
            proxy.call::<_, _, ()>("Open", &()).await
        })
        .await??;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::fdo::DBusProxy;

    #[tokio::test]
    #[ignore = "requires a private session D-Bus"]
    async fn session_control_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1"),
            "run this test against a private session bus"
        );
        timeout(Duration::from_secs(5), async {
            let incumbent = Connection::session().await.unwrap();
            incumbent
                .request_name_with_flags(
                    NAME,
                    RequestNameFlags::ALLOW_REPLACEMENT | RequestNameFlags::DO_NOT_QUEUE,
                )
                .await
                .unwrap();
            let client = Connection::session().await.unwrap();
            let bus = DBusProxy::new(&client).await.unwrap();
            let (sender, _) = mpsc::channel(1);
            assert!(matches!(connect(sender).await, Err(zbus::Error::NameTaken)));
            let queued = bus
                .list_queued_owners(NAME.try_into().unwrap())
                .await
                .unwrap();
            assert_eq!(queued.len(), 1);
            assert_eq!(
                queued[0].as_str(),
                incumbent.unique_name().unwrap().as_str()
            );

            incumbent.release_name(NAME).await.unwrap();
            let (sender, mut requests) = mpsc::channel(1);
            let owner = connect(sender).await.unwrap();
            let proxy = Proxy::new(&client, NAME, PATH, NAME).await.unwrap();
            for method in ["Lock", "Suspend", "Restart", "Logout", "Shutdown"] {
                let rejection = proxy.call::<_, _, ()>(method, &()).await.unwrap_err();
                assert!(matches!(
                    &rejection,
                    zbus::Error::FDO(error) if matches!(error.as_ref(), Error::UnknownMethod(_))
                ));
            }
            assert!(matches!(
                requests.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));

            // Exercise the same entry point as the bound command.
            tokio::task::spawn_blocking(|| open().unwrap())
                .await
                .unwrap();
            proxy.call::<_, _, ()>("Open", &()).await.unwrap();
            assert_eq!(requests.try_recv(), Ok(()));
            assert!(matches!(
                requests.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            drop(owner);
        })
        .await
        .expect("session menu D-Bus test timed out");
    }
}
