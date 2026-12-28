use std::{
    collections::BTreeMap,
    future::poll_fn,
    io,
    os::fd::{AsFd, OwnedFd},
    sync::Arc,
    task::Poll,
    time::Duration,
};

use crate::local_fd;
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    pipe::{PipeFlags, pipe_with},
};
use tokio::{
    io::{Interest, unix::AsyncFd},
    sync::{mpsc, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::WaylandError,
    protocol::{wl_callback, wl_registry, wl_seat},
};

use super::{
    Command, Phase, QueuedCommand, Snapshot,
    history::{History, MAX_ITEM_BYTES, OWN_MIME, UTF8_MIME, UTF8_STRING},
};

mod wire;
use wire::{Device, Manager, Offer, SourceHandle};

const MAX_TRANSFERS: usize = 4;
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(2);
type Error = Box<dyn std::error::Error + Send + Sync>;

struct Transfer(JoinHandle<Option<String>>);

impl Drop for Transfer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Source {
    handle: SourceHandle,
}

impl Drop for Source {
    fn drop(&mut self) {
        self.handle.destroy();
    }
}

#[derive(Default)]
struct State {
    initialized: bool,
    paused: bool,
    dirty: bool,
    seats: BTreeMap<u32, u32>,
    seat: Option<(u32, wl_seat::WlSeat)>,
    fallback: Option<(u32, Manager)>,
    preferred: Option<(u32, Manager)>,
    device: Option<(u32, Device)>,
    next_offer: Option<Offer>,
    clipboard: Option<Offer>,
    selection_changed: bool,
    incoming: Option<OwnedFd>,
    outgoing: Vec<(OwnedFd, Arc<str>)>,
    own_source: Option<Source>,
}

impl State {
    fn bind_seat(&mut self, registry: &wl_registry::WlRegistry, queue: &QueueHandle<Self>) {
        if self.seat.is_none()
            && let Some((&name, &version)) = self.seats.first_key_value()
        {
            let seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), queue, ());
            self.seat = Some((name, seat));
        }
    }

    fn manager(&self) -> Option<&(u32, Manager)> {
        self.preferred.as_ref().or(self.fallback.as_ref())
    }

    fn bind_device(&mut self, queue: &QueueHandle<Self>) {
        if self.initialized
            && self.device.is_none()
            && let (Some((name, manager)), Some((_, seat))) = (self.manager(), &self.seat)
        {
            self.device = Some((*name, manager.device(seat, queue)));
        }
    }

    fn release_device(&mut self) {
        if let Some((_, device)) = self.device.take() {
            device.destroy();
        }
        if let Some(offer) = self.next_offer.take() {
            offer.destroy();
        }
        if let Some(offer) = self.clipboard.take() {
            offer.destroy();
        }
        self.own_source.take();
        self.incoming.take();
        self.outgoing.clear();
        self.selection_changed = true;
    }

    fn release_seat(&mut self) {
        if let Some((_, seat)) = self.seat.take()
            && seat.version() >= 5
        {
            seat.release();
        }
    }

    fn regular_selection(&mut self, selection: Option<Offer>) {
        self.next_offer.take();
        if let Some(offer) = self.clipboard.take() {
            offer.destroy();
        }
        self.incoming = None;
        self.selection_changed = true;
        let Some(offer) = selection else {
            return;
        };
        if !self.paused
            && let Some(mime) = offer.mime()
            && let Ok((read, write)) = pipe_with(PipeFlags::CLOEXEC)
        {
            offer.receive(&mime, write.as_fd());
            self.incoming = Some(read);
        }
        self.clipboard = Some(offer);
    }

    fn restore(&mut self, queue: &QueueHandle<Self>, data: Arc<str>) -> bool {
        let Some((id, device)) = &self.device else {
            return false;
        };
        let Some((_, manager)) = [self.preferred.as_ref(), self.fallback.as_ref()]
            .into_iter()
            .flatten()
            .find(|(name, _)| name == id)
        else {
            return false;
        };
        let source = manager.source(queue, data);
        for mime in [UTF8_MIME, "text/plain", UTF8_STRING, OWN_MIME] {
            source.offer(mime);
        }
        device.set_selection(&source);
        self.own_source = Some(Source { handle: source });
        true
    }

    fn phase(&self) -> Phase {
        if self.device.is_some() {
            Phase::Ready
        } else if self.initialized {
            Phase::Unavailable
        } else {
            Phase::Connecting
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.release_device();
        for (_, manager) in [self.preferred.take(), self.fallback.take()]
            .into_iter()
            .flatten()
        {
            manager.destroy();
        }
        self.release_seat();
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_seat" => {
                    state.seats.insert(name, version);
                }
                "ext_data_control_manager_v1" if state.preferred.is_none() => {
                    state.preferred = Some((name, Manager::ext(registry, name, queue)));
                }
                "zwlr_data_control_manager_v1" if state.fallback.is_none() => {
                    state.fallback = Some((name, Manager::wlr(registry, name, version, queue)));
                }
                _ => return,
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.seats.remove(&name);
                if state.seat.as_ref().is_some_and(|(id, _)| *id == name) {
                    state.release_device();
                    state.release_seat();
                }
                if state.device.as_ref().is_some_and(|(id, _)| *id == name) {
                    state.release_device();
                }
                for manager in [&mut state.preferred, &mut state.fallback] {
                    if manager.as_ref().is_some_and(|(id, _)| *id == name)
                        && let Some((_, manager)) = manager.take()
                    {
                        manager.destroy();
                    }
                }
            }
            _ => return,
        }
        state.bind_seat(registry, queue);
        state.bind_device(queue);
        state.dirty = true;
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        state.initialized = true;
        state.bind_device(queue);
        state.dirty = true;
    }
}

pub(super) async fn run(
    connection: Connection,
    mut commands: mpsc::Receiver<QueuedCommand>,
    snapshots: watch::Sender<Snapshot>,
    limit: usize,
) -> Result<(), Error> {
    let mut queue = connection.new_event_queue::<State>();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    connection.display().sync(&handle, ());
    let writable =
        local_fd::register(connection.as_fd().try_clone_to_owned()?, Interest::WRITABLE)?;
    let mut state = State::default();
    let mut history = History::new(limit);
    let mut receiving: Option<Transfer> = None;
    let mut sending = JoinSet::new();

    let result = async {
        loop {
            if state.selection_changed {
                state.selection_changed = false;
                receiving = state.incoming.take().map(|fd| Transfer(tokio::spawn(receive(fd))));
            }
            for (fd, data) in state.outgoing.drain(..) {
                if sending.len() < MAX_TRANSFERS {
                    sending.spawn(send(fd, data));
                }
            }
            let wait_for_writable = match connection.flush() {
                Ok(()) => false,
                Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => true,
                Err(error) => return Err(Error::from(error)),
            };
            let snapshot = Snapshot { phase: state.phase(), paused: state.paused, entries: history.entries() };
            snapshots.send_if_modified(|previous| {
                if *previous == snapshot {
                    false
                } else {
                    *previous = snapshot;
                    true
                }
            });
            state.dirty = false;

            tokio::select! {
                biased;
                event = poll_fn(|cx| {
                    match queue.poll_dispatch_pending(cx, &mut state) {
                        Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                        _ if state.dirty => Poll::Ready(Ok(())),
                        _ => Poll::Pending,
                    }
                }) => event?,
                command = commands.recv() => {
                    let Some(QueuedCommand { command, reply }) = command else { break };
                    if reply.as_ref().is_some_and(|reply| reply.is_closed()) {
                        continue;
                    }
                    if state.phase() != Phase::Ready
                        && let Some(reply) = reply
                    {
                        let _ = reply.send(false);
                        continue;
                    }
                    let applied = match command {
                        Command::Pause(paused) => {
                            state.paused = paused;
                            receiving.take();
                            state.incoming.take();
                            true
                        }
                        Command::Clear => {
                            history.clear();
                            receiving.take();
                            state.incoming.take();
                            true
                        }
                        Command::Remove(id) => {
                            history.remove(id);
                            true
                        }
                        Command::Restore(id) => history
                            .get(id)
                            .is_some_and(|data| state.restore(&handle, data)),
                    };
                    if let Some(reply) = reply {
                        let _ = reply.send(applied);
                    }
                }
                result = async { (&mut receiving.as_mut().expect("guarded transfer").0).await }, if receiving.is_some() => {
                    receiving.take();
                    if let Ok(Some(text)) = result {
                        history.insert(text);
                    }
                }
                _ = sending.join_next(), if !sending.is_empty() => {}
                ready = writable.writable(), if wait_for_writable => ready?.clear_ready(),
            }
        }
        Ok(())
    }.await;
    drop(receiving);
    drop(state);
    let _ = connection.flush();
    result
}

fn async_fd(fd: OwnedFd, interest: Interest) -> io::Result<AsyncFd<OwnedFd>> {
    let flags = fcntl_getfl(&fd)?;
    fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?;
    local_fd::register(fd, interest)
}

async fn receive(fd: OwnedFd) -> Option<String> {
    let fd = async_fd(fd, Interest::READABLE).ok()?;
    timeout(TRANSFER_TIMEOUT, async {
        let mut data = Vec::new();
        let mut buffer = [0_u8; 4096];
        loop {
            let length = fd
                .async_io(Interest::READABLE, |fd| {
                    rustix::io::read(fd, &mut buffer[..]).map_err(io::Error::from)
                })
                .await
                .ok()?;
            if length == 0 {
                return String::from_utf8(data).ok();
            }
            if data.len() + length > MAX_ITEM_BYTES {
                return None;
            }
            data.extend_from_slice(&buffer[..length]);
        }
    })
    .await
    .ok()
    .flatten()
}

async fn send(fd: OwnedFd, data: Arc<str>) {
    let Ok(fd) = async_fd(fd, Interest::WRITABLE) else {
        return;
    };
    let _ = timeout(TRANSFER_TIMEOUT, async {
        let mut remaining = data.as_bytes();
        while !remaining.is_empty() {
            let length = fd
                .async_io(Interest::WRITABLE, |fd| {
                    rustix::io::write(fd, remaining).map_err(io::Error::from)
                })
                .await?;
            if length == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero));
            }
            remaining = &remaining[length..];
        }
        Ok(())
    })
    .await;
}
