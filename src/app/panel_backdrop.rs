use std::{
    collections::BTreeMap,
    future::poll_fn,
    hash::{Hash, Hasher},
    io,
    os::fd::AsFd,
    sync::Arc,
    task::Poll,
};

use futures::{SinkExt, Stream, StreamExt, channel::mpsc, stream};
use iced::window::Id;
use tokio::sync::watch;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface, wl_touch,
    },
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1 as shell, zwlr_layer_surface_v1 as layer,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    window: Id,
    output: Option<u32>,
}

struct Setup {
    connection: Connection,
    requests: watch::Sender<Option<Request>>,
}

#[derive(Clone)]
pub(super) struct Backdrop(Arc<Setup>);

impl Hash for Backdrop {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Backdrop {
    pub fn new(connection: Connection) -> Self {
        Self(Arc::new(Setup {
            connection,
            requests: watch::channel(None).0,
        }))
    }

    pub fn open(&self, window: Id, output: Option<u32>) {
        self.0
            .requests
            .send_replace(Some(Request { window, output }));
    }

    pub fn close(&self) {
        self.0.requests.send_replace(None);
    }

    pub fn stream(&self) -> impl Stream<Item = Id> + use<> {
        let setup = self.0.clone();
        let (sender, receiver) = mpsc::channel(2);
        let worker = stream::once(async move {
            if let Err(error) =
                run(setup.connection.clone(), setup.requests.subscribe(), sender).await
            {
                eprintln!("cubicle: management panel click-away unavailable ({error})");
            }
        });
        stream::select(receiver, worker.filter_map(|()| async { None }))
    }
}

type RunResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct Surface {
    request: Request,
    output: Option<wl_output::WlOutput>,
    wl_surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
    layer: layer::ZwlrLayerSurfaceV1,
    buffer: wl_buffer::WlBuffer,
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.layer.destroy();
        self.viewport.destroy();
        self.wl_surface.destroy();
        self.buffer.destroy();
        if let Some(output) = &self.output
            && output.version() >= 3
        {
            output.release();
        }
    }
}

struct Seat {
    proxy: wl_seat::WlSeat,
    capabilities: wl_seat::Capability,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    focused: bool,
}

impl Seat {
    fn sync(&mut self, enabled: bool, id: u32, q: &QueueHandle<State>) {
        if enabled && self.capabilities.contains(wl_seat::Capability::Pointer) {
            self.pointer
                .get_or_insert_with(|| self.proxy.get_pointer(q, id));
        } else if let Some(pointer) = self.pointer.take() {
            pointer.release();
            self.focused = false;
        }
        if enabled && self.capabilities.contains(wl_seat::Capability::Touch) {
            self.touch
                .get_or_insert_with(|| self.proxy.get_touch(q, id));
        } else if let Some(touch) = self.touch.take() {
            touch.release();
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if let Some(pointer) = &self.pointer {
            pointer.release();
        }
        if let Some(touch) = &self.touch {
            touch.release();
        }
        self.proxy.release();
    }
}

#[derive(Default)]
struct State {
    ready: bool,
    dirty: bool,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    shell: Option<shell::ZwlrLayerShellV1>,
    outputs: BTreeMap<u32, u32>,
    seats: BTreeMap<u32, Seat>,
    surface: Option<Surface>,
    dismissed: Option<Id>,
}

impl State {
    fn sync(
        &mut self,
        requested: Option<Request>,
        registry: &wl_registry::WlRegistry,
        q: &QueueHandle<Self>,
    ) -> io::Result<()> {
        if self.surface.as_ref().map(|surface| surface.request) != requested {
            self.surface = None;
            if let Some(request) = requested {
                self.surface = self.create(request, registry, q)?;
            }
        }
        for (&id, seat) in &mut self.seats {
            seat.sync(self.surface.is_some(), id, q);
        }
        Ok(())
    }

    fn create(
        &self,
        request: Request,
        registry: &wl_registry::WlRegistry,
        q: &QueueHandle<Self>,
    ) -> io::Result<Option<Surface>> {
        let (Some(compositor), Some(shm), Some(viewporter), Some(shell)) =
            (&self.compositor, &self.shm, &self.viewporter, &self.shell)
        else {
            return Ok(None);
        };
        let output = match request.output {
            Some(name) => {
                let Some(&version) = self.outputs.get(&name) else {
                    return Ok(None);
                };
                Some(registry.bind(name, version.min(3), q, ()))
            }
            None => None,
        };
        // A single zero-initialized ARGB pixel supplies a transparent input
        // surface without making Iced allocate a fullscreen rendered buffer.
        let pixel = tempfile::tempfile()?;
        pixel.set_len(4)?;
        let pool = shm.create_pool(pixel.as_fd(), 4, q, ());
        let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, q, ());
        pool.destroy();
        let wl_surface = compositor.create_surface(q, ());
        let viewport = viewporter.get_viewport(&wl_surface, q, ());
        let layer = shell.get_layer_surface(
            &wl_surface,
            output.as_ref(),
            shell::Layer::Top,
            "cubicle-panel-backdrop".into(),
            q,
            (),
        );
        layer.set_size(0, 0);
        layer.set_anchor(layer::Anchor::all());
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(layer::KeyboardInteractivity::None);
        wl_surface.commit();
        Ok(Some(Surface {
            request,
            output,
            wl_surface,
            viewport,
            layer,
            buffer,
        }))
    }

    fn dismiss(&mut self) {
        self.dismissed = self.surface.as_ref().map(|surface| surface.request.window);
        self.dirty = true;
    }
}

async fn run(
    connection: Connection,
    mut requests: watch::Receiver<Option<Request>>,
    mut output: mpsc::Sender<Id>,
) -> RunResult {
    let mut queue = connection.new_event_queue();
    let q = queue.handle();
    let registry = connection.display().get_registry(&q, ());
    connection.display().sync(&q, ());
    let mut state = State::default();
    let mut dismissed = None;
    // Iced owns reads of the shared Wayland socket. This queue handles only
    // the backdrop and uses compositor events to wake up.
    loop {
        let requested = *requests.borrow_and_update();
        if let Some(window) = state.dismissed.take()
            && requested.is_some_and(|request| request.window == window)
        {
            dismissed = Some(window);
            state.sync(None, &registry, &q)?;
            if output.send(window).await.is_err() {
                break;
            }
        }
        if state.ready {
            state.sync(
                requested.filter(|request| Some(request.window) != dismissed),
                &registry,
                &q,
            )?;
        }
        match connection.flush() {
            Err(WaylandError::Io(error)) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
            Ok(()) => {}
        }
        state.dirty = false;
        tokio::select! {
            change = requests.changed() => {
                if change.is_err() { break; }
            }
            result = poll_fn(|cx| {
                match queue.poll_dispatch_pending(cx, &mut state) {
                    Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
                    _ if state.dirty => Poll::Ready(Ok(())),
                    _ => Poll::Pending,
                }
            }) => result?,
        }
    }
    drop(state);
    let _ = connection.flush();
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind(name, 1, q, ()));
                }
                "wl_shm" if state.shm.is_none() => state.shm = Some(registry.bind(name, 1, q, ())),
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind(name, 1, q, ()));
                }
                "zwlr_layer_shell_v1" if state.shell.is_none() => {
                    state.shell = Some(registry.bind(name, 1, q, ()));
                }
                "wl_output" => {
                    state.outputs.insert(name, version);
                }
                // v5 allows releasing the seat proxy after removal.
                "wl_seat" if version >= 5 && state.seats.len() < 8 => {
                    state.seats.insert(
                        name,
                        Seat {
                            proxy: registry.bind(name, 5, q, name),
                            capabilities: wl_seat::Capability::empty(),
                            pointer: None,
                            touch: None,
                            focused: false,
                        },
                    );
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.seats.remove(&name);
                state.outputs.remove(&name);
                if state
                    .surface
                    .as_ref()
                    .is_some_and(|surface| surface.request.output == Some(name))
                {
                    state.dismiss();
                }
            }
            _ => {}
        }
        state.dirty = true;
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.ready = true;
        state.dirty = true;
    }
}

impl Dispatch<layer::ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &layer::ZwlrLayerSurfaceV1,
        event: layer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(surface) = state
            .surface
            .as_ref()
            .filter(|surface| &surface.layer == proxy)
        else {
            return;
        };
        match event {
            layer::Event::Configure {
                serial,
                width,
                height,
            } => {
                proxy.ack_configure(serial);
                let width = width.clamp(1, i32::MAX as u32) as i32;
                let height = height.clamp(1, i32::MAX as u32) as i32;
                surface.viewport.set_destination(width, height);
                surface.wl_surface.attach(Some(&surface.buffer), 0, 0);
                surface.wl_surface.damage(0, 0, width, height);
                surface.wl_surface.commit();
                state.dirty = true;
            }
            layer::Event::Closed => state.dismiss(),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_seat::WlSeat,
        event: wl_seat::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && let Some(seat) = state.seats.get_mut(id)
        {
            seat.capabilities = capabilities;
            state.dirty = true;
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, u32> for State {
    fn event(
        state: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(seat) = state
            .seats
            .get_mut(id)
            .filter(|seat| seat.pointer.as_ref() == Some(pointer))
        else {
            return;
        };
        match event {
            wl_pointer::Event::Enter { surface, .. } => {
                seat.focused = state
                    .surface
                    .as_ref()
                    .is_some_and(|target| target.wl_surface == surface);
            }
            wl_pointer::Event::Leave { .. } => seat.focused = false,
            wl_pointer::Event::Button {
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } if seat.focused => state.dismiss(),
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, u32> for State {
    fn event(
        state: &mut Self,
        touch: &wl_touch::WlTouch,
        event: wl_touch::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_touch::Event::Down { surface, .. } = event
            && state
                .seats
                .get(id)
                .is_some_and(|seat| seat.touch.as_ref() == Some(touch))
            && state
                .surface
                .as_ref()
                .is_some_and(|target| target.wl_surface == surface)
        {
            state.dismiss();
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);
delegate_noop!(State: ignore shell::ZwlrLayerShellV1);
