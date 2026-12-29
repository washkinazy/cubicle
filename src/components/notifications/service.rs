use std::{
    collections::HashMap,
    future::{self, Future},
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use futures::{SinkExt, Stream};
use iced::stream;
use tokio::{
    sync::{Mutex, mpsc, oneshot, watch},
    time::{Instant, sleep, sleep_until, timeout},
};
use zbus::{
    Connection, Proxy, Variant,
    connection::Builder,
    fdo::{self, RequestNameFlags},
    message::Header,
    names::OwnedUniqueName,
    object_server::SignalEmitter,
};

use crate::config;

use super::model::{Availability, Model, NewNotice, Signal, Snapshot, UiCommand};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const CONTROL: &str = "io.github.washkinazy.Cubicle.Notifications";
const CONTROL_PATH: &str = "/io/github/washkinazy/Cubicle/Notifications";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);
const BUS_RETRY: Duration = Duration::from_secs(3);
const MAX_MESSAGE_BYTES: u32 = 64 * 1024;
const MAX_ACTIONS: usize = 6;

enum Request {
    Notify(NewNotice, oneshot::Sender<Option<u32>>),
    Close(OwnedUniqueName, u32, oneshot::Sender<bool>),
    Ui(UiCommand),
}

fn submit<T>(sender: &mpsc::Sender<T>, request: T) -> fdo::Result<()> {
    sender.try_send(request).map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => {
            fdo::Error::LimitsExceeded("notification queue is full".into())
        }
        mpsc::error::TrySendError::Closed(_) => stopped(),
    })
}

struct Notifications(mpsc::Sender<Request>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["body", "actions"]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("Cubicle", "Cubicle", env!("CARGO_PKG_VERSION"), "1.3")
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<&str>,
        hints: HashMap<&str, Variant<'_>>,
        expire_timeout: i32,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<u32> {
        // The daemon's plain-text UI does not read app icon paths or image hints.
        if header.primary().body_len() > MAX_MESSAGE_BYTES
            || app_name.len() > 256
            || summary.len() > 1024
            || body.len() > 8192
            || actions.len() > MAX_ACTIONS * 2
            || !actions.len().is_multiple_of(2)
            || actions.iter().any(|action| action.len() > 256)
            || expire_timeout < -1
        {
            return Err(fdo::Error::InvalidArgs(
                "invalid or oversized notification".into(),
            ));
        }
        let pairs = actions
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[key, label]| ((*key).to_owned(), (*label).to_owned()))
            .collect();
        let notice = NewNotice {
            owner: sender(&header)?,
            replaces_id,
            app_name: app_name.to_owned(),
            summary: summary.to_owned(),
            body: body.to_owned(),
            critical: hints
                .get("urgency")
                .and_then(|value| u8::try_from(value).ok())
                == Some(2),
            resident: hints
                .get("resident")
                .and_then(|value| bool::try_from(value).ok())
                == Some(true),
            actions: pairs,
            expire_timeout,
        };
        let (reply, result) = oneshot::channel();
        submit(&self.0, Request::Notify(notice, reply))?;
        result
            .await
            .map_err(|_| stopped())?
            .ok_or_else(|| fdo::Error::LimitsExceeded("notification IDs exhausted".into()))
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<()> {
        let (reply, result) = oneshot::channel();
        submit(&self.0, Request::Close(sender(&header)?, id, reply))?;
        if result.await.map_err(|_| stopped())? {
            Ok(())
        } else {
            Err(fdo::Error::Failed(
                "notification ID is not active for this caller".into(),
            ))
        }
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

struct Control(mpsc::Sender<UiCommand>);

#[zbus::interface(name = "io.github.washkinazy.Cubicle.Notifications")]
impl Control {
    fn open_history(&self) -> fdo::Result<()> {
        submit(&self.0, UiCommand::OpenHistory)
    }
}

fn sender(header: &Header<'_>) -> fdo::Result<OwnedUniqueName> {
    header
        .sender()
        .map(|name| name.to_owned().into())
        .ok_or_else(|| fdo::Error::AccessDenied("missing notification sender".into()))
}

fn stopped() -> fdo::Error {
    fdo::Error::Failed("notification service has stopped".into())
}

pub(super) async fn open_history() -> zbus::Result<()> {
    let bus = Builder::session()
        .method_timeout(BUS_TIMEOUT)
        .build()
        .await?;
    let proxy = Proxy::new(&bus, CONTROL, CONTROL_PATH, CONTROL).await?;
    proxy.call("OpenHistory", &()).await
}

struct Queue {
    commands: mpsc::Sender<UiCommand>,
    requests: Mutex<Option<mpsc::Receiver<UiCommand>>>,
}

#[derive(Clone)]
pub(super) struct Service {
    config: config::Notifications,
    queue: Arc<Queue>,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.queue).hash(state);
    }
}

impl Service {
    pub fn new(config: config::Notifications) -> Self {
        let (requests, receiver) = mpsc::channel(64);
        Self {
            config,
            queue: Arc::new(Queue {
                commands: requests,
                requests: Mutex::new(Some(receiver)),
            }),
        }
    }

    pub fn submit(&self, command: UiCommand) {
        if let Err(error) = self.try_submit(command) {
            eprintln!("cubicle: notification command: {error}");
        }
    }

    pub fn try_submit(&self, command: UiCommand) -> fdo::Result<()> {
        submit(&self.queue.commands, command)
    }

    pub fn stream(&self) -> impl Stream<Item = Arc<Snapshot>> + use<> {
        let service = self.clone();
        stream::channel::<Arc<Snapshot>>(1, async move |mut output| {
            let (updates, mut snapshots) =
                watch::channel(Arc::new(Snapshot::starting(service.config.do_not_disturb)));
            let forward = async move {
                loop {
                    let snapshot = snapshots.borrow_and_update().clone();
                    if output.send(snapshot).await.is_err() || snapshots.changed().await.is_err() {
                        break;
                    }
                }
            };
            tokio::join!(service.run(updates, true), forward);
        })
    }

    pub(super) async fn run(&self, updates: watch::Sender<Arc<Snapshot>>, local_history: bool) {
        let Some(commands) = self.queue.requests.lock().await.take() else {
            return;
        };
        // History is exposed on a separate connection so applications with
        // access to the freedesktop service cannot invoke the history control.
        tokio::select! {
            () = run_notifications(Model::new(self.config), updates, commands) => {}
            () = watch_history_bus(self.queue.commands.clone()), if local_history => {}
        }
    }
}

async fn run_notifications(
    mut model: Model,
    updates: watch::Sender<Arc<Snapshot>>,
    mut commands: mpsc::Receiver<UiCommand>,
) {
    let mut availability = Availability::Starting;
    loop {
        // Bus names can be reused after a disconnect. Drop pending application
        // requests with their connection before accepting any from a new bus.
        let (notifications, mut requests) = mpsc::channel(64);
        let Some(connection) = wait_while_offline(
            timeout(BUS_TIMEOUT, connect(notifications)),
            &mut model,
            &updates,
            &mut commands,
            availability,
        )
        .await
        else {
            return;
        };
        let next = match connection {
            Ok(Ok(bus)) => {
                availability = Availability::Ready;
                eprintln!("cubicle: notification service ready");
                updates.send_replace(Arc::new(model.snapshot(availability)));
                if serve_notifications(&bus, &mut model, &updates, &mut commands, &mut requests)
                    .await
                {
                    return;
                }
                model.disconnect();
                eprintln!("cubicle: notification service disconnected");
                Availability::Disconnected
            }
            Ok(Err(zbus::Error::NameTaken)) => {
                if availability != Availability::NameTaken {
                    eprintln!("cubicle: another desktop service owns {NAME}");
                }
                Availability::NameTaken
            }
            failure => {
                if availability != Availability::Disconnected {
                    let error = match failure {
                        Ok(Err(error)) => error.to_string(),
                        Err(_) => "connection timed out".into(),
                        Ok(Ok(_)) => unreachable!(),
                    };
                    eprintln!("cubicle: notification service unavailable; retrying: {error}");
                }
                Availability::Disconnected
            }
        };
        drop(requests);
        if availability != next {
            availability = next;
            updates.send_replace(Arc::new(model.snapshot(availability)));
        }
        if wait_while_offline(
            sleep(BUS_RETRY),
            &mut model,
            &updates,
            &mut commands,
            availability,
        )
        .await
        .is_none()
        {
            return;
        }
    }
}

async fn wait_while_offline<F: Future>(
    waiting: F,
    model: &mut Model,
    updates: &watch::Sender<Arc<Snapshot>>,
    commands: &mut mpsc::Receiver<UiCommand>,
    availability: Availability,
) -> Option<F::Output> {
    tokio::pin!(waiting);
    loop {
        tokio::select! {
            _ = updates.closed() => return None,
            finished = &mut waiting => return Some(finished),
            command = commands.recv() => {
                model.ui(command?, &mut Vec::new());
                updates.send_replace(Arc::new(model.snapshot(availability)));
            }
        }
    }
}

// True means the worker is stopping. A lost bus should reconnect instead.
async fn serve_notifications(
    bus: &Connection,
    model: &mut Model,
    updates: &watch::Sender<Arc<Snapshot>>,
    commands: &mut mpsc::Receiver<UiCommand>,
    requests: &mut mpsc::Receiver<Request>,
) -> bool {
    let Ok(emitter) = SignalEmitter::new(bus, PATH) else {
        return false;
    };
    loop {
        let request = tokio::select! {
            biased;
            _ = updates.closed() => return true,
            _ = bus.closed() => return false,
            _ = wait_until(model.deadline()) => None,
            command = commands.recv() => {
                let Some(command) = command else { return true };
                Some(Request::Ui(command))
            }
            request = requests.recv() => {
                let Some(request) = request else { return false };
                Some(request)
            }
        };
        let now = Instant::now();
        let mut signals = Vec::new();
        model.expire(now, &mut signals);
        match request {
            Some(Request::Notify(notice, reply)) => {
                let _ = reply.send(model.receive(notice, now, &mut signals));
            }
            Some(Request::Close(owner, id, reply)) => {
                let _ = reply.send(model.close(&owner, id, &mut signals));
            }
            Some(Request::Ui(command)) => model.ui(command, &mut signals),
            None => {}
        }
        updates.send_replace(Arc::new(model.snapshot(Availability::Ready)));
        if !signals.is_empty()
            && timeout(BUS_TIMEOUT, emit_all(&emitter, signals))
                .await
                .is_err()
        {
            eprintln!("cubicle: notification signals timed out");
        }
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => future::pending::<()>().await,
    }
}

async fn connect(endpoint: mpsc::Sender<Request>) -> zbus::Result<Connection> {
    let bus = Builder::session()
        .method_timeout(BUS_TIMEOUT)
        .serve_at(PATH, Notifications(endpoint))
        .build()
        .await?;
    bus.request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    Ok(bus)
}

async fn connect_control(endpoint: mpsc::Sender<UiCommand>) -> zbus::Result<Connection> {
    let bus = Builder::session()
        .method_timeout(BUS_TIMEOUT)
        .serve_at(CONTROL_PATH, Control(endpoint))
        .build()
        .await?;
    bus.request_name_with_flags(CONTROL, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    Ok(bus)
}

async fn watch_history_bus(sender: mpsc::Sender<UiCommand>) {
    loop {
        tokio::select! {
            _ = sender.closed() => return,
            bus = timeout(BUS_TIMEOUT, connect_control(sender.clone())) => {
                if let Ok(Ok(bus)) = bus {
                    tokio::select! {
                        _ = sender.closed() => return,
                        _ = bus.closed() => {}
                    }
                }
            }
        }
        tokio::select! {
            _ = sender.closed() => return,
            _ = sleep(BUS_RETRY) => {}
        }
    }
}

pub(super) fn watch_history_requests() -> impl Stream<Item = ()> {
    stream::channel(1, async move |mut output| {
        let (sender, mut requests) = mpsc::channel(1);
        let forward = async {
            while requests.recv().await.is_some() {
                if output.send(()).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = watch_history_bus(sender) => {}
            () = forward => {}
        }
    })
}

async fn emit_all(emitter: &SignalEmitter<'_>, signals: Vec<Signal>) {
    for signal in signals {
        let result = match signal {
            Signal::Closed(owner, id, reason) => {
                let target = emitter.clone().set_destination(owner.into());
                Notifications::notification_closed(&target, id, reason as u32).await
            }
            Signal::Action(owner, id, key) => {
                let target = emitter.clone().set_destination(owner.into());
                Notifications::action_invoked(&target, id, &key).await
            }
        };
        if let Err(error) = result {
            eprintln!("cubicle: could not emit notification signal: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use zbus::{fdo::DBusProxy, proxy::SignalStream};

    async fn client() -> Connection {
        Builder::session()
            .method_timeout(BUS_TIMEOUT)
            .build()
            .await
            .unwrap()
    }

    async fn notify(client: &Proxy<'_>, replaces_id: u32, timeout_ms: i32) -> u32 {
        client
            .call(
                "Notify",
                &(
                    "Cubicle Test",
                    replaces_id,
                    "",
                    "Build finished",
                    "Fixture notification",
                    ["open", "Open"].to_vec(),
                    HashMap::<&str, Variant<'_>>::new(),
                    timeout_ms,
                ),
            )
            .await
            .unwrap()
    }

    async fn next_signal(stream: &mut SignalStream<'_>) -> zbus::Message {
        timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("notification signal timed out")
            .expect("notification signal stream closed")
    }

    #[tokio::test]
    #[ignore = "requires a private session D-Bus"]
    async fn notification_service_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1"),
            "run this test against a private session bus"
        );
        let incumbent = client().await;
        incumbent
            .request_name_with_flags(
                NAME,
                RequestNameFlags::ALLOW_REPLACEMENT | RequestNameFlags::DO_NOT_QUEUE,
            )
            .await
            .unwrap();
        incumbent
            .request_name_with_flags(
                CONTROL,
                RequestNameFlags::ALLOW_REPLACEMENT | RequestNameFlags::DO_NOT_QUEUE,
            )
            .await
            .unwrap();
        let owner = client().await;
        let dbus = DBusProxy::new(&owner).await.unwrap();
        let service = Service::new(config::Notifications::default());
        let (updates, mut snapshots) = watch::channel(Arc::new(Snapshot::starting(false)));
        let worker = service.clone();
        let runner = tokio::spawn(async move { worker.run(updates, true).await });
        timeout(
            Duration::from_secs(5),
            snapshots.wait_for(|snapshot| snapshot.availability == Availability::NameTaken),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            dbus.get_name_owner(NAME.try_into().unwrap())
                .await
                .unwrap()
                .as_str(),
            incumbent.unique_name().unwrap().as_str()
        );
        incumbent.release_name(NAME).await.unwrap();
        timeout(
            Duration::from_secs(5),
            snapshots.wait_for(|snapshot| snapshot.availability == Availability::Ready),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            dbus.get_name_owner(CONTROL.try_into().unwrap())
                .await
                .unwrap()
                .as_str(),
            incumbent.unique_name().unwrap().as_str()
        );
        incumbent.release_name(CONTROL).await.unwrap();
        timeout(Duration::from_secs(5), async {
            while !dbus
                .name_has_owner(CONTROL.try_into().unwrap())
                .await
                .unwrap()
            {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("notification history shortcut did not recover");

        let proxy = Proxy::new(&owner, NAME, PATH, NAME).await.unwrap();
        let stranger = client().await;
        let foreign = Proxy::new(&stranger, NAME, PATH, NAME).await.unwrap();
        let mut closes = proxy.receive_signal("NotificationClosed").await.unwrap();
        let mut actions = proxy.receive_signal("ActionInvoked").await.unwrap();

        let id = notify(&proxy, 0, 0).await;
        assert_ne!(id, 0);
        assert_eq!(notify(&proxy, id, 0).await, id);
        assert_ne!(notify(&foreign, id, 0).await, id);
        assert!(
            foreign
                .call::<_, _, ()>("CloseNotification", &(id,))
                .await
                .is_err()
        );
        let target = snapshots
            .borrow_and_update()
            .history
            .iter()
            .find_map(|entry| (entry.notice.token.id == id).then_some(entry.notice.token))
            .unwrap();
        service.submit(UiCommand::Invoke(target, "open".into()));
        let action = next_signal(&mut actions).await;
        assert_eq!(
            action.body().deserialize::<(u32, String)>().unwrap(),
            (id, "open".into())
        );
        let closed = next_signal(&mut closes).await;
        assert_eq!(closed.body().deserialize::<(u32, u32)>().unwrap(), (id, 2));

        let expiring = notify(&proxy, 0, 50).await;
        let expired = next_signal(&mut closes).await;
        assert_eq!(
            expired.body().deserialize::<(u32, u32)>().unwrap(),
            (expiring, 1)
        );
        let explicit = notify(&proxy, 0, 0).await;
        proxy
            .call::<_, _, ()>("CloseNotification", &(explicit,))
            .await
            .unwrap();
        let closed = next_signal(&mut closes).await;
        assert_eq!(
            closed.body().deserialize::<(u32, u32)>().unwrap(),
            (explicit, 3)
        );
        assert!(
            proxy
                .call::<_, _, ()>("CloseNotification", &(explicit,))
                .await
                .is_err()
        );

        for path in [PATH, CONTROL_PATH] {
            let public = Proxy::new(&owner, NAME, path, CONTROL).await.unwrap();
            assert!(public.call::<_, _, ()>("OpenHistory", &()).await.is_err());
        }
        let control = Proxy::new(&owner, CONTROL, CONTROL_PATH, CONTROL)
            .await
            .unwrap();
        control.call::<_, _, ()>("OpenHistory", &()).await.unwrap();
        timeout(
            Duration::from_secs(5),
            snapshots.wait_for(|item| item.open_request == 1),
        )
        .await
        .unwrap()
        .unwrap();
        runner.abort();
        let _ = runner.await;
        timeout(Duration::from_secs(5), async {
            while dbus.name_has_owner(NAME.try_into().unwrap()).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("foreground notification service did not release its D-Bus name");
        super::super::remote::tests::managed_history_survives_ui_reconnect(&owner).await;
    }
}
