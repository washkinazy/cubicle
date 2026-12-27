mod agent;
mod backend;
mod view;

use std::{fmt, sync::Arc};

use futures::{Stream, channel::mpsc, stream};
use iced::Task;
use tokio::sync::oneshot;

use self::agent::{Prompt, Replies, Reply};

pub(crate) use view::{HEIGHT, WIDTH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Status {
    Off,
    On,
    Connected(usize),
}

impl Status {
    pub(crate) fn detail(self) -> String {
        match self {
            Self::Off => "Off".into(),
            Self::On => "On · No connected devices".into(),
            Self::Connected(1) => "1 device connected".into(),
            Self::Connected(count) => format!("{count} devices connected"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Adapter {
    id: String,
    label: String,
    powered: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Device {
    id: String,
    adapter: String,
    label: String,
    paired: bool,
    connected: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Snapshot {
    client: Option<backend::Client>,
    adapters: Vec<Adapter>,
    devices: Vec<Device>,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.owner() == other.owner()
            && self.adapters == other.adapters
            && self.devices == other.devices
    }
}

impl Snapshot {
    fn owner(&self) -> Option<&zbus::names::OwnedUniqueName> {
        self.client.as_ref().map(|client| &client.owner)
    }

    pub(crate) fn status(&self) -> Option<Status> {
        if self.adapters.is_empty() {
            return None;
        }
        if !self.adapters.iter().any(|adapter| adapter.powered) {
            return Some(Status::Off);
        }
        let connected = self
            .devices
            .iter()
            .filter(|device| device.connected)
            .count();
        Some(if connected == 0 {
            Status::On
        } else {
            Status::Connected(connected)
        })
    }
}

pub(crate) fn watch() -> impl Stream<Item = Snapshot> {
    backend::observe()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Failure {
    Authentication,
    Unavailable,
    Denied,
    TimedOut,
    Busy,
    NotReady,
    Canceled,
    CouldNotComplete,
}

impl Failure {
    fn detail(self) -> &'static str {
        match self {
            Self::Authentication => "Bluetooth authentication failed.",
            Self::Unavailable => "The Bluetooth service is unavailable.",
            Self::Denied => "Bluetooth permission was denied.",
            Self::TimedOut => "Bluetooth operation timed out.",
            Self::Busy => "BlueZ is already working on this device.",
            Self::NotReady => "The Bluetooth adapter is not ready.",
            Self::Canceled => "Bluetooth pairing canceled.",
            Self::CouldNotComplete => "BlueZ could not complete the Bluetooth operation.",
        }
    }
}

#[derive(Clone)]
pub(crate) struct CodeInput(String);

impl fmt::Debug for CodeInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CodeInput")
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Message {
    SelectAdapter(String),
    Power {
        adapter: String,
        enabled: bool,
    },
    StartScan(String),
    StopScan(u64),
    Pair(String),
    Connect(String),
    Disconnect(String),
    ConfirmForget(String),
    Forget(String),
    CancelForget,
    CancelPairing,
    AcceptPrompt {
        operation: u64,
        revision: u64,
    },
    Code {
        operation: u64,
        revision: u64,
        code: CodeInput,
    },
    Prompt {
        operation: u64,
        revision: u64,
        prompt: Option<Prompt>,
    },
    ActionFinished(u64, Result<(), Failure>),
    ScanFinished(u64, Result<(), Failure>),
    PairFinished(u64, Result<(), Failure>),
}

struct Scan {
    operation: u64,
    _cancel: oneshot::Sender<()>,
}

struct Pairing {
    operation: u64,
    _cancel: oneshot::Sender<()>,
    replies: Arc<Replies>,
    device: String,
    label: String,
    revision: u64,
    prompt: Option<Prompt>,
    code: String,
}

#[derive(Default)]
pub(crate) struct Panel {
    snapshot: Snapshot,
    selected: Option<String>,
    sequence: u64,
    action: Option<u64>,
    scan: Option<Scan>,
    pairing: Option<Pairing>,
    forget: Option<String>,
    error: Option<Failure>,
}

impl Panel {
    pub(crate) fn quick_power(&self) -> Option<(bool, Option<Message>, Option<&'static str>)> {
        let adapter = self.selected()?;
        self.snapshot.owner()?;
        let busy = self.busy() || self.forget.is_some();
        let action = (!busy).then(|| Message::Power {
            adapter: adapter.id.clone(),
            enabled: !adapter.powered,
        });
        let detail = if busy {
            Some("Bluetooth is busy")
        } else {
            self.error.map(Failure::detail)
        };
        Some((adapter.powered, action, detail))
    }

    pub(crate) fn set_snapshot(&mut self, snapshot: Snapshot) {
        let changed_owner = self.snapshot.owner() != snapshot.owner();
        self.snapshot = snapshot;
        if changed_owner {
            self.closed();
            self.action = None;
        }
        if self.selected().is_none() {
            self.selected = self
                .snapshot
                .adapters
                .first()
                .map(|adapter| adapter.id.clone());
            self.scan = None;
            self.forget = None;
            self.pairing = None;
        }
        if !self.selected().is_some_and(|adapter| adapter.powered) {
            self.scan = None;
            self.pairing = None;
        }
        if self
            .pairing
            .as_ref()
            .is_some_and(|pair| self.device(&pair.device).is_none())
        {
            self.pairing = None;
        }
    }

    pub(crate) fn closed(&mut self) {
        self.scan = None;
        self.pairing = None;
        self.forget = None;
        self.error = None;
    }

    fn selected(&self) -> Option<&Adapter> {
        self.selected.as_deref().and_then(|selected| {
            self.snapshot
                .adapters
                .iter()
                .find(|adapter| adapter.id == selected)
        })
    }

    fn selected_for(&self, id: &str) -> Option<&Adapter> {
        self.selected().filter(|adapter| adapter.id == id)
    }

    fn device(&self, id: &str) -> Option<&Device> {
        let selected = self.selected()?;
        self.snapshot
            .devices
            .iter()
            .find(|device| device.id == id && device.adapter == selected.id)
    }

    fn next_operation(&mut self) -> u64 {
        self.sequence = self.sequence.wrapping_add(1);
        self.error = None;
        self.sequence
    }

    fn busy(&self) -> bool {
        self.action.is_some() || self.pairing.is_some()
    }

    pub(crate) fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectAdapter(id) => {
                if !self.busy()
                    && self
                        .snapshot
                        .adapters
                        .iter()
                        .any(|adapter| adapter.id == id)
                {
                    self.selected = Some(id);
                    self.scan = None;
                    self.forget = None;
                    self.error = None;
                }
            }
            Message::Power { adapter, enabled } => {
                if self
                    .selected_for(&adapter)
                    .is_some_and(|selected| selected.powered != enabled)
                    && !self.busy()
                    && self.forget.is_none()
                {
                    self.scan = None;
                    return self.apply(backend::Action::SetPower { adapter, enabled });
                }
            }
            Message::StartScan(adapter) => return self.start_scan(&adapter),
            Message::StopScan(operation)
                if self
                    .scan
                    .as_ref()
                    .is_some_and(|scan| scan.operation == operation) =>
            {
                self.scan = None;
            }
            Message::Pair(id) => return self.start_pair(&id),
            Message::Connect(id) => {
                if self
                    .device(&id)
                    .is_some_and(|device| device.paired && !device.connected)
                {
                    return self.apply(backend::Action::Connect(id));
                }
            }
            Message::Disconnect(id) => {
                if self.device(&id).is_some_and(|device| device.connected) {
                    return self.apply(backend::Action::Disconnect(id));
                }
            }
            Message::ConfirmForget(id) => {
                if !self.busy() && self.device(&id).is_some_and(|device| device.paired) {
                    self.forget = Some(id);
                }
            }
            Message::Forget(target) => {
                if self.forget.as_deref() == Some(target.as_str())
                    && let Some(id) = self.forget.take()
                    && let Some(device) = self.device(&id).filter(|device| device.paired)
                {
                    return self.apply(backend::Action::Forget {
                        adapter: device.adapter.clone(),
                        device: id,
                    });
                }
            }
            Message::CancelForget => {
                self.forget = None;
            }
            Message::CancelPairing => {
                if let Some(pair) = self.pairing.take() {
                    pair.replies.respond(pair.revision, Reply::Reject);
                }
            }
            Message::AcceptPrompt {
                operation,
                revision,
            } => {
                if let Some(pairing) = &mut self.pairing
                    && pairing.operation == operation
                    && pairing.revision == revision
                {
                    let reply = match pairing.prompt.as_ref() {
                        Some(Prompt::Compare(_)) => Some(Reply::Confirm),
                        Some(prompt) if agent::valid_code(prompt, &pairing.code) => {
                            Some(Reply::Code(std::mem::take(&mut pairing.code)))
                        }
                        _ => None,
                    };
                    if let Some(reply) = reply
                        && pairing.replies.respond(pairing.revision, reply)
                    {
                        pairing.prompt = None;
                    }
                }
            }
            Message::Code {
                operation,
                revision,
                code,
            } => {
                if let Some(pairing) = &mut self.pairing
                    && pairing.operation == operation
                    && pairing.revision == revision
                {
                    pairing.code = code.0.chars().take(16).collect();
                }
            }
            Message::Prompt {
                operation,
                revision,
                prompt,
            } => {
                if let Some(pairing) = &mut self.pairing
                    && pairing.operation == operation
                    && revision > pairing.revision
                {
                    pairing.revision = revision;
                    pairing.prompt = prompt;
                    pairing.code.clear();
                }
            }
            Message::ActionFinished(operation, result) if self.action == Some(operation) => {
                self.action = None;
                self.error = result.err();
            }
            Message::ScanFinished(operation, result)
                if self
                    .scan
                    .as_ref()
                    .is_some_and(|scan| scan.operation == operation) =>
            {
                self.scan = None;
                self.error = result.err();
            }
            Message::PairFinished(operation, result)
                if self
                    .pairing
                    .as_ref()
                    .is_some_and(|pair| pair.operation == operation) =>
            {
                self.pairing = None;
                self.error = result.err();
            }
            _ => {}
        }
        Task::none()
    }

    fn apply(&mut self, action: backend::Action) -> Task<Message> {
        if self.busy() || self.forget.is_some() {
            return Task::none();
        }
        let Some(client) = self.snapshot.client.clone() else {
            return Task::none();
        };
        let operation = self.next_operation();
        self.action = Some(operation);
        Task::perform(backend::apply(client, action), move |result| {
            Message::ActionFinished(operation, result)
        })
    }

    fn start_scan(&mut self, adapter: &str) -> Task<Message> {
        if self.busy() || self.scan.is_some() || self.forget.is_some() {
            return Task::none();
        }
        let (Some(owner), Some(adapter)) = (
            self.snapshot.owner().cloned(),
            self.selected_for(adapter).filter(|adapter| adapter.powered),
        ) else {
            return Task::none();
        };
        let adapter = adapter.id.clone();
        let operation = self.next_operation();
        let (send, receive) = oneshot::channel();
        self.scan = Some(Scan {
            operation,
            _cancel: send,
        });
        Task::perform(backend::scan(owner, adapter, receive), move |result| {
            Message::ScanFinished(operation, result)
        })
    }

    fn start_pair(&mut self, id: &str) -> Task<Message> {
        if self.busy()
            || self.forget.is_some()
            || !self.selected().is_some_and(|adapter| adapter.powered)
        {
            return Task::none();
        }
        let (Some(owner), Some(device)) = (
            self.snapshot.owner().cloned(),
            self.device(id)
                .filter(|device| !device.paired && !device.connected),
        ) else {
            return Task::none();
        };
        let device = device.clone();
        let operation = self.next_operation();
        let (send, receive) = oneshot::channel();
        let (events, prompts) = mpsc::channel(3);
        let replies = Arc::new(Replies::default());
        self.scan = None;
        self.pairing = Some(Pairing {
            operation,
            _cancel: send,
            replies: replies.clone(),
            device: device.id.clone(),
            label: device.label,
            revision: 0,
            prompt: None,
            code: String::new(),
        });
        let worker = stream::once(async move {
            Message::PairFinished(
                operation,
                agent::pair(owner, device.id, operation, events, replies, receive).await,
            )
        });
        Task::run(stream::select(prompts, worker), |message| message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "/org/bluez/hci0";
    const SECOND: &str = "/org/bluez/hci1";

    fn snapshot(adapter: &str) -> Snapshot {
        Snapshot {
            adapters: vec![Adapter {
                id: adapter.to_owned(),
                label: "Fixture adapter".into(),
                powered: true,
            }],
            ..Snapshot::default()
        }
    }

    #[test]
    fn adapter_controls_do_not_follow_a_replacement_adapter() {
        let mut panel = Panel::default();
        panel.set_snapshot(snapshot(FIRST));
        assert!(panel.selected_for(FIRST).is_some());
        panel.set_snapshot(snapshot(SECOND));
        assert!(panel.selected_for(FIRST).is_none());
        assert!(panel.selected_for(SECOND).is_some());

        let (cancel, mut scan) = oneshot::channel();
        panel.scan = Some(Scan {
            operation: 2,
            _cancel: cancel,
        });
        drop(panel.update(Message::Power {
            adapter: FIRST.to_owned(),
            enabled: false,
        }));
        drop(panel.update(Message::StartScan(FIRST.to_owned())));
        drop(panel.update(Message::StopScan(1)));
        assert!(matches!(
            scan.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert_eq!(panel.scan.as_ref().map(|scan| scan.operation), Some(2));

        drop(panel.update(Message::StopScan(2)));
        assert!(matches!(
            scan.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ));
        assert!(panel.scan.is_none());
    }
}
