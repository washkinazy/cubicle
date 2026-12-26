use std::time::Duration;

use futures::{SinkExt, Stream};
use iced::stream;
use tokio::{sync::watch, time::timeout};
use zbus::{
    Connection, Proxy,
    connection::Builder,
    fdo::{Error, RequestNameFlags},
};

use crate::config;

use super::Mode;

const NAME: &str = "io.github.washkinazy.Cubicle.Launcher";
const PATH: &str = "/io/github/washkinazy/Cubicle/Launcher";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);

struct Control(watch::Sender<Mode>);

impl Control {
    fn request(&self, mode: Mode) -> zbus::fdo::Result<()> {
        self.0
            .send(mode)
            .map_err(|_| Error::Failed("Cubicle launcher is unavailable".into()))
    }
}

#[zbus::interface(name = "io.github.washkinazy.Cubicle.Launcher")]
impl Control {
    fn open(&self) -> zbus::fdo::Result<()> {
        self.request(Mode::Apps)
    }

    fn open_mode(&self, mode: u8) -> zbus::fdo::Result<()> {
        self.request(
            Mode::from_wire(mode)
                .ok_or_else(|| Error::InvalidArgs("Unknown launcher mode".into()))?,
        )
    }
}

async fn connect(sender: watch::Sender<Mode>) -> zbus::Result<Connection> {
    // Serve the control on its own connection and never displace an owner.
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

pub(super) fn watch() -> impl Stream<Item = Mode> {
    stream::channel(1, async move |mut output| {
        let (sender, mut receiver) = watch::channel(Mode::Apps);
        let Ok(Ok(connection)) = timeout(BUS_TIMEOUT, connect(sender)).await else {
            return;
        };
        loop {
            tokio::select! {
                _ = connection.closed() => return,
                change = receiver.changed() => {
                    if change.is_err() {
                        return;
                    }
                    let mode = *receiver.borrow_and_update();
                    if output.send(mode).await.is_err() {
                        return;
                    }
                }
            }
        }
    })
}

pub(crate) fn open(mode: Mode) -> config::Result<()> {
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
            if mode == Mode::Apps {
                proxy.call::<_, _, ()>("Open", &()).await
            } else {
                proxy.call::<_, _, ()>("OpenMode", &(mode as u8,)).await
            }
        })
        .await??;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::fdo::DBusProxy;

    #[test]
    fn newer_mode_replaces_pending_request() {
        let (sender, mut requests) = watch::channel(Mode::Apps);
        let control = Control(sender);
        control.open_mode(Mode::Actions as u8).unwrap();
        control.open_mode(Mode::Files as u8).unwrap();
        assert!(matches!(control.open_mode(3), Err(Error::InvalidArgs(_))));
        assert_eq!(*requests.borrow_and_update(), Mode::Files);
        assert!(!requests.has_changed().unwrap());
        control.open().unwrap();
        assert_eq!(*requests.borrow_and_update(), Mode::Apps);
    }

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
                    RequestNameFlags::ALLOW_REPLACEMENT | RequestNameFlags::DO_NOT_QUEUE,
                )
                .await
                .unwrap();
            let client = Builder::session()
                .method_timeout(BUS_TIMEOUT)
                .build()
                .await
                .unwrap();
            let bus = DBusProxy::new(&client).await.unwrap();
            let (blocked, _) = watch::channel(Mode::Apps);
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
            let (sender, mut requests) = watch::channel(Mode::Apps);
            let launcher = connect(sender).await.unwrap();
            // Builder waits for the object server before the fake peer owns its name.
            let notification_service = Builder::session()
                .serve_at("/org/freedesktop/Notifications", NotificationsStub)
                .build()
                .await
                .unwrap();
            notification_service
                .request_name_with_flags(
                    "org.freedesktop.Notifications",
                    RequestNameFlags::DO_NOT_QUEUE,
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
                matches!(&rejection, zbus::Error::FDO(error)
                    if matches!(error.as_ref(), Error::UnknownObject(_))),
                "expected UnknownObject from the notification service, got {rejection:?}",
            );
            assert!(!requests.has_changed().unwrap());

            let shortcut = Proxy::new(&client, NAME, PATH, NAME).await.unwrap();
            shortcut
                .call::<_, _, ()>("OpenMode", &(Mode::Actions as u8,))
                .await
                .unwrap();
            assert_eq!(*requests.borrow_and_update(), Mode::Actions);
            shortcut.call::<_, _, ()>("Open", &()).await.unwrap();
            assert_eq!(*requests.borrow_and_update(), Mode::Apps);
            for mode in [Mode::Actions, Mode::Files] {
                shortcut
                    .call::<_, _, ()>("OpenMode", &(mode as u8,))
                    .await
                    .unwrap();
            }
            let rejection = shortcut.call::<_, _, ()>("OpenMode", &(3_u8,)).await;
            assert!(matches!(rejection, Err(zbus::Error::FDO(error)) if matches!(*error, Error::InvalidArgs(_))));
            assert_eq!(*requests.borrow_and_update(), Mode::Files);
            assert!(!requests.has_changed().unwrap());
            drop(launcher);
        })
        .await
        .expect("launcher D-Bus test timed out");
    }
}
