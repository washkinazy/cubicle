use std::{
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use futures::{SinkExt, Stream, StreamExt};
use iced::stream;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, mpsc, watch};

use crate::{config, service::ipc};

use super::{
    Event,
    model::{Availability, Notice, Snapshot, Token, UiCommand},
    service::Service,
};

const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) struct HistoryItem {
    pub token: Token,
    pub active: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Status {
    pub availability: Availability,
    pub do_not_disturb: bool,
    pub toast: Option<Notice>,
    pub history: Vec<HistoryItem>,
}

impl From<&Snapshot> for Status {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            availability: snapshot.availability,
            do_not_disturb: snapshot.do_not_disturb,
            toast: snapshot.toast.as_deref().cloned(),
            history: snapshot
                .history
                .iter()
                .map(|entry| HistoryItem {
                    token: entry.notice.token,
                    active: entry.active,
                })
                .collect(),
        }
    }
}

#[derive(Deserialize, Serialize)]
enum Request {
    Read(Token),
    Apply(UiCommand),
}

#[derive(Deserialize, Serialize)]
enum Reply {
    Notice(Option<Notice>),
    Applied(bool),
}

pub(crate) async fn run_managed(
    config: config::Notifications,
    endpoint: ipc::Endpoint,
) -> config::Result<()> {
    if !config.enabled {
        return Ok(());
    }
    let service = Service::new(config);
    let initial = Arc::new(Snapshot::starting(config.do_not_disturb));
    let (snapshots, mut state) = watch::channel(Arc::clone(&initial));
    let (publish, updates) = watch::channel(Status::from(initial.as_ref()));
    let (submit, mut requests) = mpsc::channel::<ipc::Request<Request, Reply>>(16);
    let bridge = async {
        loop {
            tokio::select! {
                update = state.changed() => {
                    if update.is_err() {
                        return;
                    }
                    publish.send_replace(Status::from(state.borrow_and_update().as_ref()));
                }
                request = requests.recv() => {
                    let Some(request) = request else { return };
                    if request.reply.is_closed() {
                        continue;
                    }
                    let snapshot = state.borrow();
                    let reply = match request.payload {
                        Request::Read(token) => Reply::Notice(snapshot.history.iter()
                            .find(|entry| entry.notice.token == token)
                            .map(|entry| entry.notice.as_ref().clone())),
                        Request::Apply(command) => Reply::Applied(
                            snapshot.availability == Availability::Ready
                                && !matches!(command, UiCommand::OpenHistory)
                                && service.try_submit(command).is_ok()
                        ),
                    };
                    let _ = request.reply.send(reply);
                }
            }
        }
    };
    // Leave the socket available if another daemon owns the freedesktop name.
    // The UI can report this state and the user can restart the worker to retry.
    let daemon = service.run(snapshots.clone(), false);
    let serve = ipc::serve(endpoint, updates, submit);
    tokio::select! {
        biased;
        result = serve => result?,
        () = async { tokio::join!(daemon, bridge); } => {},
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Read {
    pub generation: String,
    pub token: Token,
}

struct Commands {
    sender: mpsc::Sender<(String, UiCommand)>,
    receiver: Mutex<Option<mpsc::Receiver<(String, UiCommand)>>>,
}

#[derive(Clone)]
pub(super) struct Client {
    endpoint: ipc::Endpoint,
    commands: Arc<Commands>,
    read: watch::Sender<Option<Read>>,
}

impl Hash for Client {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.commands).hash(state);
    }
}

impl Client {
    pub fn new(endpoint: ipc::Endpoint) -> Self {
        let (sender, receiver) = mpsc::channel(8);
        Self {
            endpoint,
            commands: Arc::new(Commands {
                sender,
                receiver: Mutex::new(Some(receiver)),
            }),
            read: watch::channel(None).0,
        }
    }

    pub fn apply(&self, generation: &str, command: UiCommand) {
        if self
            .commands
            .sender
            .try_send((generation.into(), command))
            .is_err()
        {
            eprintln!("cubicle: notification command queue unavailable");
        }
    }

    pub fn read(&self, next: Option<Read>) {
        self.read.send_if_modified(|current| {
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }

    pub fn stream(&self) -> impl Stream<Item = Event> + use<> {
        let client = self.clone();
        stream::channel(4, async move |mut output| {
            let mut updates = Box::pin(ipc::watch::<Status>(client.endpoint.clone()));
            let mut watcher = output.clone();
            let watch = async {
                while let Some(update) = updates.next().await {
                    if watcher
                        .send(Event::ManagedUpdate(Arc::new(update)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            };
            let commands = async {
                let Some(mut commands) = client.commands.receiver.lock().await.take() else {
                    return;
                };
                while let Some((generation, command)) = commands.recv().await {
                    if !matches!(
                        ipc::request::<_, Reply>(
                            &client.endpoint,
                            &generation,
                            Request::Apply(command),
                            DEADLINE,
                        )
                        .await,
                        Ok(Reply::Applied(true))
                    ) {
                        eprintln!("cubicle: notification command could not be applied");
                    }
                }
            };
            let mut read = client.read.subscribe();
            let history = async {
                while read.changed().await.is_ok() {
                    let Some(next) = read.borrow_and_update().clone() else {
                        continue;
                    };
                    let reply = tokio::select! {
                        result = ipc::request::<_, Reply>(
                            &client.endpoint,
                            &next.generation,
                            Request::Read(next.token),
                            DEADLINE,
                        ) => result,
                        changed = read.wait_for(|current| current.as_ref() != Some(&next)) => {
                            if changed.is_err() { return }
                            continue;
                        }
                    };
                    let notice = match reply {
                        Ok(Reply::Notice(notice)) => notice.map(Arc::new),
                        _ => None,
                    };
                    if output
                        .send(Event::ManagedNotice(next, notice))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            };
            tokio::select! { () = watch => {}, () = commands => {}, () = history => {} }
        })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use zbus::{Connection, Proxy, Variant};

    use super::*;

    const NAME: &str = "org.freedesktop.Notifications";

    async fn next_status<W>(updates: &mut W, ready: impl Fn(&Status) -> bool) -> (String, Status)
    where
        W: Stream<Item = ipc::Update<Status>> + Unpin,
    {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let ipc::Update::Snapshot { generation, value } = updates.next().await.unwrap()
                    && ready(&value)
                {
                    return (generation, value);
                }
            }
        })
        .await
        .expect("notification worker did not publish the expected state")
    }

    pub(in crate::components::notifications) async fn managed_history_survives_ui_reconnect(
        connection: &Connection,
    ) {
        let runtime = tempfile::tempdir().unwrap();
        let endpoint = ipc::Endpoint::for_test(runtime.path(), ipc::Role::Notifications);
        let managed = endpoint.clone();
        let worker = tokio::spawn(async move {
            run_managed(config::Notifications::default(), managed)
                .await
                .expect("notification worker failed");
        });
        let mut ui = Box::pin(ipc::watch::<Status>(endpoint.clone()));
        let (generation, _) =
            next_status(&mut ui, |status| status.availability == Availability::Ready).await;
        let app = Proxy::new(connection, NAME, "/org/freedesktop/Notifications", NAME)
            .await
            .unwrap();
        let id: u32 = app
            .call(
                "Notify",
                &(
                    "Cubicle test",
                    0_u32,
                    "",
                    "Build finished",
                    "Managed fixture body",
                    Vec::<&str>::new(),
                    std::collections::HashMap::<&str, Variant<'_>>::new(),
                    0_i32,
                ),
            )
            .await
            .unwrap();
        next_status(&mut ui, |status| {
            status
                .history
                .first()
                .is_some_and(|entry| entry.token.id == id)
        })
        .await;
        assert!(matches!(
            ipc::request::<_, Reply>(
                &endpoint,
                &generation,
                Request::Apply(UiCommand::ToggleDoNotDisturb),
                DEADLINE,
            )
            .await,
            Ok(Reply::Applied(true))
        ));
        next_status(&mut ui, |status| status.do_not_disturb).await;
        drop(ui);

        let mut restarted_ui = Box::pin(ipc::watch::<Status>(endpoint.clone()));
        let (connected, status) =
            next_status(&mut restarted_ui, |status| status.do_not_disturb).await;
        assert_eq!(connected, generation);
        assert!(status.toast.is_none());
        let entry = &status.history[0];
        assert_eq!(entry.token.id, id);
        assert!(entry.active);
        let reply: Reply =
            ipc::request(&endpoint, &connected, Request::Read(entry.token), DEADLINE)
                .await
                .unwrap();
        assert!(
            matches!(reply, Reply::Notice(Some(notice)) if notice.body == "Managed fixture body")
        );
        worker.abort();
        let _ = worker.await;
    }
}
