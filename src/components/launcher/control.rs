use std::time::Duration;

use futures::{SinkExt, Stream};
use iced::stream;
use tokio::{sync::mpsc, time::timeout};
use zbus::{
    Connection, Proxy,
    connection::Builder,
    fdo::{Error, RequestNameFlags},
};

use crate::config;

const NAME: &str = "io.github.washkinazy.Cubicle.Launcher";
const PATH: &str = "/io/github/washkinazy/Cubicle/Launcher";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);

struct Control(mpsc::Sender<()>);

#[zbus::interface(name = "io.github.washkinazy.Cubicle.Launcher")]
impl Control {
    fn open(&self) -> zbus::fdo::Result<()> {
        match self.0.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                Err(Error::Failed("Cubicle launcher is unavailable".into()))
            }
        }
    }
}

async fn connect(sender: mpsc::Sender<()>) -> zbus::Result<Connection> {
    // Serve the control on its own connection and never displace an owner.
    let connection = Builder::session()?
        .method_timeout(BUS_TIMEOUT)
        .serve_at(PATH, Control(sender))?
        .build()
        .await?;
    connection
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await?;
    Ok(connection)
}

pub(super) fn watch() -> impl Stream<Item = ()> {
    stream::channel(1, async move |mut output| {
        let (sender, mut receiver) = mpsc::channel(1);
        let Ok(Ok(connection)) = timeout(BUS_TIMEOUT, connect(sender)).await else {
            return;
        };
        loop {
            tokio::select! {
                _ = connection.closed() => return,
                event = receiver.recv() => {
                    if event.is_none() || output.send(()).await.is_err() {
                        return;
                    }
                }
            }
        }
    })
}

pub(crate) fn open() -> config::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        timeout(BUS_TIMEOUT, async {
            let connection = Builder::session()?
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

    struct NotificationsStub;

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl NotificationsStub {
        fn get_capabilities(&self) -> Vec<&'static str> {
            Vec::new()
        }
    }

    #[tokio::test]
    #[ignore = "requires a private session D-Bus"]
    async fn launcher_control_round_trip() {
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
                    RequestNameFlags::AllowReplacement | RequestNameFlags::DoNotQueue,
                )
                .await
                .unwrap();
            let client = Builder::session()
                .unwrap()
                .method_timeout(BUS_TIMEOUT)
                .build()
                .await
                .unwrap();
            let bus = DBusProxy::new(&client).await.unwrap();
            let (blocked, _) = mpsc::channel(1);
            assert!(matches!(
                connect(blocked).await,
                Err(zbus::Error::NameTaken)
            ));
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
            let launcher = connect(sender).await.unwrap();
            // Builder waits for the object server before the fake peer owns its name.
            let notification_service = Builder::session()
                .unwrap()
                .serve_at("/org/freedesktop/Notifications", NotificationsStub)
                .unwrap()
                .build()
                .await
                .unwrap();
            notification_service
                .request_name_with_flags(
                    "org.freedesktop.Notifications",
                    RequestNameFlags::DoNotQueue.into(),
                )
                .await
                .unwrap();

            let wrong_route = Proxy::new(&client, "org.freedesktop.Notifications", PATH, NAME)
                .await
                .unwrap();
            let rejection = wrong_route
                .call::<_, _, ()>("Open", &())
                .await
                .expect_err("the notification service accepted the launcher shortcut");
            assert!(
                matches!(&rejection, zbus::Error::MethodError(name, ..)
                    if name.as_str() == "org.freedesktop.DBus.Error.UnknownObject"),
                "expected UnknownObject from the notification service, got {rejection:?}",
            );
            assert!(matches!(
                requests.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));

            let shortcut = Proxy::new(&client, NAME, PATH, NAME).await.unwrap();
            shortcut.call::<_, _, ()>("Open", &()).await.unwrap();
            shortcut.call::<_, _, ()>("Open", &()).await.unwrap();
            assert_eq!(requests.try_recv(), Ok(()));
            assert!(matches!(
                requests.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            drop(launcher);
        })
        .await
        .expect("launcher D-Bus test timed out");
    }
}
