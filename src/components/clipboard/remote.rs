use std::{
    hash::{Hash, Hasher},
    sync::Arc,
    time::Duration,
};

use iced::{
    futures::{SinkExt, Stream, StreamExt},
    stream,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use wayland_client::Connection;

use crate::{config, service::ipc};

use super::{
    Action, Command, MAX_QUERY_CHARS, Phase, Preview, QueuedCommand, Snapshot, search, wayland,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
struct Metadata {
    phase: Phase,
    paused: bool,
    has_entries: bool,
    revision: u64,
}

#[derive(Deserialize, Serialize)]
enum Request {
    Search { query: String, revision: u64 },
    Apply(Command),
}

#[derive(Deserialize, Serialize)]
enum Reply {
    Matches(Vec<Preview>),
    Applied(bool),
    Unavailable,
}

#[derive(Clone, PartialEq, Eq)]
struct SearchKey {
    generation: String,
    revision: u64,
    sequence: u64,
    query: String,
}

#[derive(Clone)]
enum EventKind {
    State {
        generation: Option<String>,
        metadata: Metadata,
    },
    Search(SearchKey, Option<Vec<Preview>>),
    Applied {
        generation: String,
        success: bool,
    },
}

#[derive(Clone)]
pub(crate) struct Event(EventKind);

#[derive(Clone)]
pub(super) struct Client(Arc<ClientState>);

struct RemoteAction {
    command: Command,
    generation: String,
}

struct ClientState {
    endpoint: ipc::Endpoint,
    search: watch::Sender<Option<SearchKey>>,
    actions: mpsc::Sender<RemoteAction>,
    pending: Mutex<Option<mpsc::Receiver<RemoteAction>>>,
}

impl Hash for Client {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Client {
    pub(super) fn new(endpoint: ipc::Endpoint) -> Self {
        let (actions, pending) = mpsc::channel(8);
        Self(Arc::new(ClientState {
            endpoint,
            search: watch::channel(None).0,
            actions,
            pending: Mutex::new(Some(pending)),
        }))
    }

    pub(super) fn stream(&self) -> impl Stream<Item = Event> + use<> {
        let client = self.clone();
        stream::channel(1, async move |mut output| {
            let Some(mut pending) = client.0.pending.lock().await.take() else {
                return;
            };
            let mut updates = Box::pin(ipc::watch(client.0.endpoint.clone()));
            let mut state_output = output.clone();
            let mut search_output = output.clone();
            let mut searches = client.0.search.subscribe();
            let endpoint = &client.0.endpoint;
            let states = async {
                while let Some(update) = updates.next().await {
                    let (generation, metadata) = match update {
                        ipc::Update::Snapshot { generation, value } => (Some(generation), value),
                        ipc::Update::Disconnected => (
                            None,
                            Metadata {
                                phase: Phase::Unavailable,
                                ..Metadata::default()
                            },
                        ),
                    };
                    if state_output
                        .send(Event(EventKind::State {
                            generation,
                            metadata,
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            };
            let searches = async {
                loop {
                    let search = searches.borrow_and_update().clone();
                    if let Some(key) = search {
                        let query = Request::Search {
                            query: key.query.clone(),
                            revision: key.revision,
                        };
                        tokio::select! {
                            next = searches.changed() => {
                                if next.is_err() {
                                    return;
                                }
                                continue;
                            }
                            reply = ipc::request(endpoint, &key.generation, query, REQUEST_TIMEOUT) => {
                                let entries = match reply {
                                    Ok(Reply::Matches(entries)) => Some(entries),
                                    _ => None,
                                };
                                if search_output.send(Event(EventKind::Search(key, entries))).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    if searches.changed().await.is_err() {
                        return;
                    }
                }
            };
            let actions = async {
                while let Some(RemoteAction {
                    command,
                    generation,
                }) = pending.recv().await
                {
                    let success = matches!(
                        ipc::request(
                            endpoint,
                            &generation,
                            Request::Apply(command),
                            REQUEST_TIMEOUT
                        )
                        .await,
                        Ok(Reply::Applied(true)),
                    );
                    if output
                        .send(Event(EventKind::Applied {
                            generation,
                            success,
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            };
            tokio::select! {
                () = states => {}
                () = searches => {}
                () = actions => {}
            }
        })
    }
}

#[derive(Default)]
pub(super) struct View {
    generation: Option<String>,
    metadata: Metadata,
    opened: bool,
    search_sequence: u64,
    active_search: Option<SearchKey>,
    pending: bool,
    search_error: bool,
    previews: Vec<Preview>,
}

impl View {
    pub(super) fn opened(&mut self, backend: &Client, query: &str) {
        self.opened = true;
        self.refresh(backend, query);
    }

    pub(super) fn closed(&mut self, backend: &Client) {
        self.opened = false;
        self.refresh(backend, "");
    }

    pub(super) fn refresh(&mut self, backend: &Client, query: &str) {
        let next = self
            .generation
            .as_ref()
            .filter(|_| {
                self.opened && self.metadata.phase == Phase::Ready && self.metadata.has_entries
            })
            .map(|generation| {
                self.search_sequence = self.search_sequence.wrapping_add(1);
                SearchKey {
                    generation: generation.clone(),
                    revision: self.metadata.revision,
                    sequence: self.search_sequence,
                    query: query.to_owned(),
                }
            });
        self.pending = next.is_some();
        self.search_error = false;
        self.previews.clear();
        backend.0.search.send_replace(next.clone());
        self.active_search = next;
    }

    pub(super) fn update(&mut self, backend: &Client, event: Event, query: &str) -> Option<bool> {
        match event.0 {
            EventKind::State {
                generation,
                metadata,
            } => {
                let changed = self.generation != generation;
                self.generation = generation;
                self.metadata = metadata;
                self.refresh(backend, query);
                changed.then_some(false)
            }
            EventKind::Search(key, entries) if self.active_search.as_ref() == Some(&key) => {
                self.pending = false;
                self.search_error = entries.is_none();
                self.previews = entries.unwrap_or_default();
                None
            }
            EventKind::Applied {
                generation,
                success,
            } if self.opened && self.generation.as_deref() == Some(generation.as_str()) => {
                Some(!success)
            }
            _ => None,
        }
    }

    pub(super) fn submit(&self, backend: &Client, action: Action) -> bool {
        let Some(generation) = action.generation else {
            return false;
        };
        self.metadata.phase == Phase::Ready
            && self.opened
            && self.generation.as_deref() == Some(generation.as_str())
            && backend
                .0
                .actions
                .try_send(RemoteAction {
                    command: action.command,
                    generation,
                })
                .is_ok()
    }

    pub(super) fn generation(&self) -> Option<&str> {
        self.generation.as_deref()
    }

    pub(super) fn previews(&self) -> &[Preview] {
        &self.previews
    }

    pub(super) fn searching(&self) -> bool {
        self.pending
    }

    pub(super) fn search_error(&self) -> bool {
        self.search_error
    }

    pub(super) fn phase(&self) -> Phase {
        self.metadata.phase
    }

    pub(super) fn paused(&self) -> bool {
        self.metadata.paused
    }

    pub(super) fn has_entries(&self) -> bool {
        self.metadata.has_entries
    }
}

pub(super) async fn run(
    connection: Connection,
    config: config::Clipboard,
    endpoint: ipc::Endpoint,
) -> config::Result<()> {
    if !config.enabled {
        return Ok(());
    }
    let (commands, pending) = mpsc::channel(8);
    let (history, snapshots) = watch::channel(Snapshot::default());
    let (metadata, advertised) = watch::channel(Metadata::default());
    let (requests, incoming) = mpsc::channel(8);
    tokio::select! {
        result = ipc::serve(endpoint, advertised, requests) => result.map_err(Into::into),
        result = wayland::run(connection, pending, history, config.history_limit) => {
            result.map_err(|error| -> Box<dyn std::error::Error> { error })
        }
        () = handle_requests(snapshots, metadata, incoming, commands) => Ok(()),
    }
}

async fn handle_requests(
    mut updates: watch::Receiver<Snapshot>,
    metadata: watch::Sender<Metadata>,
    mut incoming: mpsc::Receiver<ipc::Request<Request, Reply>>,
    commands: mpsc::Sender<QueuedCommand>,
) {
    let mut revision = 0_u64;
    loop {
        let snapshot = updates.borrow_and_update().clone();
        metadata.send_replace(Metadata {
            phase: snapshot.phase,
            paused: snapshot.paused,
            has_entries: !snapshot.entries.is_empty(),
            revision,
        });
        loop {
            tokio::select! {
                biased;
                changed = updates.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    revision = revision.wrapping_add(1);
                    break;
                }
                request = incoming.recv() => {
                    let Some(ipc::Request { payload, mut reply }) = request else { return };
                    if reply.is_closed() {
                        continue;
                    }
                    match payload {
                        Request::Search { query, revision: expected }
                            if expected == revision && query.chars().count() <= MAX_QUERY_CHARS =>
                        {
                            let _ = reply.send(Reply::Matches(search(&snapshot.entries, &query)));
                        }
                        Request::Apply(command) if snapshot.phase == Phase::Ready => {
                            let (applied, result) = oneshot::channel();
                            if commands.try_send(QueuedCommand { command, reply: Some(applied) }).is_err() {
                                let _ = reply.send(Reply::Applied(false));
                                continue;
                            }
                            tokio::select! {
                                outcome = result => {
                                    let _ = reply.send(Reply::Applied(outcome.unwrap_or(false)));
                                }
                                () = reply.closed() => {}
                            }
                        }
                        _ => {
                            let _ = reply.send(Reply::Unavailable);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::clipboard::history::Entry;

    #[tokio::test]
    async fn clipboard_worker_searches_private_text_and_replies_with_excerpts() {
        let marker = "clipboard search fixture";
        let (_history, snapshots) = watch::channel(Snapshot {
            phase: Phase::Ready,
            paused: false,
            entries: vec![Entry {
                id: 1,
                contents: format!("{} {marker}", "x".repeat(160)).into(),
            }],
        });
        let (metadata, mut advertised) = watch::channel(Metadata::default());
        let (requests, incoming) = mpsc::channel(1);
        let (commands, _pending) = mpsc::channel(1);
        let worker = tokio::spawn(handle_requests(snapshots, metadata, incoming, commands));

        tokio::time::timeout(REQUEST_TIMEOUT, async {
            advertised.changed().await.unwrap();
            let snapshot = *advertised.borrow_and_update();
            assert!(snapshot.has_entries);
            assert!(!serde_json::to_string(&snapshot).unwrap().contains(marker));

            let (reply, answer) = oneshot::channel();
            assert!(
                requests
                    .send(ipc::Request {
                        payload: Request::Search {
                            query: marker.into(),
                            revision: snapshot.revision,
                        },
                        reply,
                    })
                    .await
                    .is_ok()
            );
            let Reply::Matches(entries) = answer.await.unwrap() else {
                panic!("clipboard search did not return previews");
            };
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].id, 1);
            assert_eq!(entries[0].label, format!("{}…", "x".repeat(140)));
        })
        .await
        .unwrap();
        worker.abort();
    }
}
