mod history;
mod remote;
mod wayland;

use std::{
    fmt,
    hash::{Hash, Hasher},
    sync::Arc,
};

use iced::{
    Element, Length, Subscription,
    futures::SinkExt,
    mouse, stream,
    widget::{Column, button, column, container, mouse_area, row, scrollable, text, text_input},
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use wayland_client::Connection;

use crate::{
    config,
    service::ipc,
    ui::{fonts, style},
};

use self::history::Entry;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
enum Phase {
    #[default]
    Connecting,
    Ready,
    Unavailable,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    phase: Phase,
    paused: bool,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
enum Command {
    Pause(bool),
    Restore(u64),
    Remove(u64),
    Clear,
}

struct QueuedCommand {
    command: Command,
    reply: Option<oneshot::Sender<bool>>,
}

#[derive(Clone)]
pub(crate) struct Action {
    command: Command,
    generation: Option<String>,
}

#[derive(Clone)]
pub(crate) enum Message {
    Updated(Snapshot),
    Remote(remote::Event),
    Search(String),
    Act(Action),
    Close,
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Updated(_) => "ClipboardUpdated",
            Self::Remote(_) => "ClipboardRemote",
            Self::Search(_) => "ClipboardSearch",
            Self::Act(_) => "ClipboardAct",
            Self::Close => "ClipboardClose",
        })
    }
}

#[derive(Clone)]
struct Service(Arc<ServiceState>);

struct ServiceState {
    connection: Connection,
    limit: usize,
    sender: mpsc::Sender<QueuedCommand>,
    commands: Mutex<Option<mpsc::Receiver<QueuedCommand>>>,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    fn start(connection: Connection, limit: usize) -> Self {
        let (sender, commands) = mpsc::channel(16);
        Self(Arc::new(ServiceState {
            connection,
            limit,
            sender,
            commands: Mutex::new(Some(commands)),
        }))
    }

    fn stream(&self) -> impl iced::futures::Stream<Item = Message> + use<> {
        let service = self.clone();
        stream::channel(1, async move |mut output| {
            let Some(commands) = service.0.commands.lock().await.take() else {
                return;
            };
            let (states, mut snapshots) = watch::channel(Snapshot::default());
            let forward = async move {
                loop {
                    let snapshot = snapshots.borrow_and_update().clone();
                    if output.send(Message::Updated(snapshot)).await.is_err()
                        || snapshots.changed().await.is_err()
                    {
                        return;
                    }
                }
            };
            let drive = async {
                if let Err(error) = wayland::run(
                    service.0.connection.clone(),
                    commands,
                    states.clone(),
                    service.0.limit,
                )
                .await
                {
                    eprintln!("cubicle: Wayland clipboard history unavailable: {error}");
                    states.send_modify(|snapshot| snapshot.phase = Phase::Unavailable);
                }
            };
            tokio::join!(drive, forward);
        })
    }
}

enum Backend {
    Local {
        service: Service,
        snapshot: Snapshot,
    },
    Managed {
        client: remote::Client,
        view: remote::View,
    },
}

pub(crate) struct Clipboard {
    backend: Backend,
    query: String,
    command_error: bool,
}

impl Clipboard {
    pub fn new(connection: Connection, config: config::Clipboard) -> Self {
        Self {
            backend: Backend::Local {
                service: Service::start(connection, config.history_limit),
                snapshot: Snapshot::default(),
            },
            query: String::new(),
            command_error: false,
        }
    }

    pub fn managed(_config: config::Clipboard, endpoint: ipc::Endpoint) -> Self {
        Self {
            backend: Backend::Managed {
                client: remote::Client::new(endpoint),
                view: remote::View::default(),
            },
            query: String::new(),
            command_error: false,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        match &self.backend {
            Backend::Local { service, .. } => {
                Subscription::run_with(service.clone(), Service::stream)
            }
            Backend::Managed { client, .. } => {
                Subscription::run_with(client.clone(), remote::Client::stream).map(Message::Remote)
            }
        }
    }

    pub fn opened(&mut self) {
        if let Backend::Managed { client, view } = &mut self.backend {
            view.opened(client, &self.query);
        }
    }

    pub fn closed(&mut self) {
        self.query.clear();
        self.command_error = false;
        if let Backend::Managed { client, view } = &mut self.backend {
            view.closed(client);
        }
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Updated(update) => {
                if let Backend::Local { snapshot, .. } = &mut self.backend {
                    *snapshot = update;
                }
            }
            Message::Remote(event) => {
                if let Backend::Managed { client, view } = &mut self.backend
                    && let Some(command_error) = view.update(client, event, &self.query)
                {
                    self.command_error = command_error;
                }
            }
            Message::Search(mut query) => {
                if let Some((end, _)) = query.char_indices().nth(MAX_QUERY_CHARS) {
                    query.truncate(end);
                }
                self.query = query;
                if let Backend::Managed { client, view } = &mut self.backend {
                    view.refresh(client, &self.query);
                }
            }
            Message::Act(action) => match &self.backend {
                Backend::Local { service, .. } => {
                    self.command_error = service
                        .0
                        .sender
                        .try_send(QueuedCommand {
                            command: action.command,
                            reply: None,
                        })
                        .is_err();
                }
                Backend::Managed { client, view } => {
                    self.command_error = !view.submit(client, action);
                }
            },
            Message::Close => {}
        }
    }

    fn action(&self, command: Command) -> Message {
        let generation = match &self.backend {
            Backend::Local { .. } => None,
            Backend::Managed { view, .. } => view.generation().map(str::to_owned),
        };
        Message::Act(Action {
            command,
            generation,
        })
    }

    pub fn view<'a>(&'a self, theme: &'a config::Theme) -> Element<'a, Message> {
        let (phase, paused, has_entries, previews, searching, search_error) = match &self.backend {
            Backend::Local { snapshot, .. } => (
                snapshot.phase,
                snapshot.paused,
                !snapshot.entries.is_empty(),
                search(&snapshot.entries, &self.query),
                false,
                false,
            ),
            Backend::Managed { view, .. } => (
                view.phase(),
                view.paused(),
                view.has_entries(),
                view.previews().to_vec(),
                view.searching(),
                view.search_error(),
            ),
        };
        let ready = phase == Phase::Ready;
        let can_edit = ready || matches!(self.backend, Backend::Local { .. });
        let heading = row![
            text("Clipboard history")
                .size(fonts::standard_size(22))
                .width(Length::Fill),
            button(if paused {
                "Resume capture"
            } else {
                "Pause capture"
            })
            .style(style::control(theme, paused))
            .on_press_maybe(ready.then(|| self.action(Command::Pause(!paused)))),
            button("Clear")
                .style(style::control(theme, false))
                .on_press_maybe((can_edit && has_entries).then(|| self.action(Command::Clear))),
            button("Close")
                .style(style::control(theme, false))
                .on_press(Message::Close)
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        let search = text_input("Search clipboard history", &self.query).on_input(Message::Search);
        let mut entries = previews
            .into_iter()
            .map(|entry| {
                row![
                    text(entry.label)
                        .size(fonts::standard_size(14))
                        .width(Length::Fill),
                    entry_action(
                        "Copy",
                        ready.then(|| self.action(Command::Restore(entry.id))),
                        true,
                        theme
                    ),
                    entry_action(
                        "Remove",
                        can_edit.then(|| self.action(Command::Remove(entry.id))),
                        false,
                        theme
                    )
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into()
            })
            .peekable();
        let mut content = column![heading, search].spacing(10).height(Length::Fill);
        let status = match phase {
            Phase::Connecting => Some("Connecting to Wayland data control."),
            Phase::Unavailable => Some("Wayland clipboard history is unavailable in this session."),
            Phase::Ready if paused => Some("Capture is paused."),
            Phase::Ready if !has_entries => Some("Copy text to add it to history."),
            Phase::Ready if search_error => Some("Clipboard history could not be loaded."),
            Phase::Ready if searching => Some("Searching clipboard history."),
            Phase::Ready if entries.peek().is_none() => Some("No matching entries."),
            Phase::Ready => None,
        };
        if let Some(status) = status {
            content = content.push(text(status).size(fonts::standard_size(14)));
        }
        if self.command_error {
            content = content.push(
                text("Clipboard command is unavailable. Try again.").size(fonts::standard_size(14)),
            );
        }
        let list = Column::with_children(entries).spacing(8);
        content = content.push(scrollable(list).height(Length::Fill));
        container(content)
            .padding(18)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| style::panel(theme))
            .into()
    }
}

pub(crate) async fn run_managed(
    connection: Connection,
    config: config::Clipboard,
    endpoint: ipc::Endpoint,
) -> config::Result<()> {
    remote::run(connection, config, endpoint).await
}

fn entry_action<'a>(
    label: &'static str,
    message: Option<Message>,
    emphasized: bool,
    theme: &'a config::Theme,
) -> Element<'a, Message> {
    let enabled = message.is_some();
    let surface = container(text(label).size(fonts::standard_size(14)))
        .padding([5, 10])
        .style(move |_| {
            let mut appearance = style::card(theme);
            if !enabled {
                appearance.text_color = Some(style::color(theme.muted));
            } else if emphasized {
                appearance.background = Some(style::color(theme.accent).into());
                appearance.text_color = Some(style::color(theme.accent_foreground));
            } else {
                appearance.background = Some(style::color(theme.background).into());
            }
            appearance
        });
    // History can shift beneath the pointer before release. Use the entry ID
    // from the pressed row instead of arming a button at its visual position.
    match message {
        Some(message) => mouse_area(surface)
            .interaction(mouse::Interaction::Pointer)
            .on_press(message)
            .into(),
        None => surface.into(),
    }
}

fn excerpt(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value
        .chars()
        .filter(|character| character.is_whitespace() || !character.is_control());
    for character in chars.by_ref().take(140) {
        result.push(if character.is_whitespace() {
            ' '
        } else {
            character
        });
    }
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

const MAX_QUERY_CHARS: usize = 128;

#[derive(Clone, Deserialize, Serialize)]
struct Preview {
    id: u64,
    label: String,
}

fn search(entries: &[Entry], query: &str) -> Vec<Preview> {
    let lowered = query.to_lowercase();
    entries
        .iter()
        .filter(|entry| lowered.is_empty() || entry.contents.to_lowercase().contains(&lowered))
        .map(|entry| Preview {
            id: entry.id,
            label: excerpt(&entry.contents),
        })
        .collect()
}
