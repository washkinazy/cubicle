mod history;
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
use tokio::sync::{Mutex, mpsc, watch};
use wayland_client::Connection;

use crate::{
    config,
    ui::{fonts, style},
};

use self::history::Entry;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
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

#[derive(Debug, Clone, Copy)]
enum Command {
    Pause(bool),
    Restore(u64),
    Remove(u64),
    Clear,
}

#[derive(Clone)]
pub(crate) enum Message {
    Updated(Snapshot),
    Search(String),
    Pause,
    Restore(u64),
    Remove(u64),
    Clear,
    Close,
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Updated(_) => "ClipboardUpdated",
            Self::Search(_) => "ClipboardSearch",
            Self::Pause => "ClipboardPause",
            Self::Restore(_) => "ClipboardRestore",
            Self::Remove(_) => "ClipboardRemove",
            Self::Clear => "ClipboardClear",
            Self::Close => "ClipboardClose",
        })
    }
}

#[derive(Clone)]
struct Service(Arc<ServiceState>);

struct ServiceState {
    connection: Connection,
    limit: usize,
    sender: mpsc::Sender<Command>,
    commands: Mutex<Option<mpsc::Receiver<Command>>>,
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

pub(crate) struct Clipboard {
    service: Service,
    snapshot: Snapshot,
    query: String,
    command_error: bool,
}

impl Clipboard {
    pub fn new(connection: Connection, config: config::Clipboard) -> Self {
        Self {
            service: Service::start(connection, config.history_limit),
            snapshot: Snapshot::default(),
            query: String::new(),
            command_error: false,
        }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::run_with(self.service.clone(), Service::stream)
    }

    pub fn closed(&mut self) {
        self.query.clear();
        self.command_error = false;
    }

    pub fn update(&mut self, message: Message) {
        let command = match message {
            Message::Updated(snapshot) => {
                self.snapshot = snapshot;
                return;
            }
            Message::Search(mut query) => {
                if let Some((end, _)) = query.char_indices().nth(128) {
                    query.truncate(end);
                }
                self.query = query;
                return;
            }
            Message::Pause => Command::Pause(!self.snapshot.paused),
            Message::Restore(id) => Command::Restore(id),
            Message::Remove(id) => Command::Remove(id),
            Message::Clear => Command::Clear,
            Message::Close => return,
        };
        self.command_error = self.service.0.sender.try_send(command).is_err();
    }

    pub fn view<'a>(&'a self, theme: &'a config::Theme) -> Element<'a, Message> {
        let ready = self.snapshot.phase == Phase::Ready;
        let heading = row![
            text("Clipboard history")
                .size(fonts::standard_size(22))
                .width(Length::Fill),
            button(if self.snapshot.paused {
                "Resume capture"
            } else {
                "Pause capture"
            })
            .style(style::control(theme, self.snapshot.paused))
            .on_press_maybe(ready.then_some(Message::Pause)),
            button("Clear")
                .style(style::control(theme, false))
                .on_press_maybe((!self.snapshot.entries.is_empty()).then_some(Message::Clear)),
            button("Close")
                .style(style::control(theme, false))
                .on_press(Message::Close)
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center);
        let search = text_input("Search clipboard history", &self.query).on_input(Message::Search);
        let lowered = self.query.to_lowercase();
        let mut entries = self
            .snapshot
            .entries
            .iter()
            .filter(|entry| lowered.is_empty() || entry.contents.to_lowercase().contains(&lowered))
            .map(|entry| {
                row![
                    text(excerpt(&entry.contents))
                        .size(fonts::standard_size(14))
                        .width(Length::Fill),
                    entry_action(
                        "Copy",
                        ready.then_some(Message::Restore(entry.id)),
                        true,
                        theme
                    ),
                    entry_action("Remove", Some(Message::Remove(entry.id)), false, theme)
                ]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into()
            })
            .peekable();
        let mut content = column![heading, search].spacing(10).height(Length::Fill);
        let status = match self.snapshot.phase {
            Phase::Connecting => Some("Connecting to Wayland data control."),
            Phase::Unavailable => Some("Wayland clipboard history is unavailable in this session."),
            Phase::Ready if self.snapshot.paused => Some("Capture is paused."),
            Phase::Ready if self.snapshot.entries.is_empty() => {
                Some("Copy text to add it to history.")
            }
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
            .style(move |_| style::panel_card(theme))
            .into()
    }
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
