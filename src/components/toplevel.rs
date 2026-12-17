use std::{
    collections::HashMap,
    future::poll_fn,
    hash::{Hash, Hasher},
    io,
    sync::Arc,
    task::Poll,
};

use futures::{Stream, stream};

use tokio::sync::watch;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::WaylandError,
    event_created_child,
    protocol::{wl_callback, wl_registry},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1 as handle, zwlr_foreign_toplevel_manager_v1 as manager,
};

const MAX_TOPLEVELS: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ToplevelActivity {
    pub fullscreen: bool,
    pub game: bool,
    pub ready: bool,
}

#[derive(Clone)]
pub(crate) struct Service(Arc<Setup>);

struct Setup {
    connection: Connection,
    game_app_ids: Vec<String>,
    activity: watch::Sender<ToplevelActivity>,
}

impl Hash for Service {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

impl Service {
    pub(crate) fn new(connection: Connection, game_app_ids: Vec<String>) -> Self {
        Self(Arc::new(Setup {
            connection,
            game_app_ids,
            activity: watch::channel(ToplevelActivity::default()).0,
        }))
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<ToplevelActivity> {
        self.0.activity.subscribe()
    }

    pub(crate) fn stream(&self) -> impl Stream<Item = ()> + use<> {
        let setup = self.0.clone();
        stream::once(async move {
            watch(
                setup.connection.clone(),
                setup.game_app_ids.clone(),
                setup.activity.clone(),
            )
            .await;
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WindowState {
    fullscreen: bool,
    activated: bool,
    minimized: bool,
    game: bool,
}

impl WindowState {
    fn update_states(&mut self, states: &[u8]) {
        // This array carries a complete set of u32 enum values in native byte order.
        let mut fullscreen = false;
        let mut activated = false;
        let mut minimized = false;
        for &state in states.as_chunks::<4>().0 {
            match handle::State::try_from(u32::from_ne_bytes(state)) {
                Ok(handle::State::Fullscreen) => fullscreen = true,
                Ok(handle::State::Activated) => activated = true,
                Ok(handle::State::Minimized) => minimized = true,
                _ => {}
            }
        }
        self.fullscreen = fullscreen;
        self.activated = activated;
        self.minimized = minimized;
    }
}

#[derive(Default)]
struct Window {
    pending: WindowState,
    committed: WindowState,
}

struct Tracker {
    manager: Option<(u32, manager::ZwlrForeignToplevelManagerV1)>,
    windows: HashMap<handle::ZwlrForeignToplevelHandleV1, Window>,
    game_ids: Vec<String>,
    ready: bool,
    dirty: bool,
}

impl Tracker {
    fn activity(&self) -> ToplevelActivity {
        let mut activity = ToplevelActivity {
            ready: self.ready,
            ..ToplevelActivity::default()
        };
        for window in self.windows.values() {
            let state = window.committed;
            activity.fullscreen |= state.fullscreen && state.activated && !state.minimized;
            activity.game |= state.game;
            if activity.fullscreen && activity.game {
                break;
            }
        }
        activity
    }

    fn clear_windows(&mut self) {
        for (window, _) in self.windows.drain() {
            window.destroy();
        }
        self.dirty = true;
    }

    fn stop(&mut self) {
        if let Some((_, manager)) = self.manager.take() {
            manager.stop();
        }
        self.clear_windows();
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn watch(
    connection: Connection,
    game_app_ids: Vec<String>,
    activity: watch::Sender<ToplevelActivity>,
) {
    let mut queue = connection.new_event_queue();
    let _registry = connection.display().get_registry(&queue.handle(), ());
    connection
        .display()
        .sync(&queue.handle(), Barrier::Registry);
    let mut tracker = Tracker {
        manager: None,
        windows: HashMap::new(),
        game_ids: game_app_ids,
        ready: false,
        dirty: false,
    };
    loop {
        if tracker.dirty {
            tracker.dirty = false;
            let state = tracker.activity();
            activity.send_if_modified(|current| {
                let changed = *current != state;
                *current = state;
                changed
            });
        }
        if let Err(error) = connection.flush()
            && !matches!(&error, WaylandError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
        {
            eprintln!("cubicle: could not track fullscreen windows: {error}");
            break;
        }

        let dispatched = tokio::select! {
            biased;
            _ = activity.closed() => break,
            // Iced reads the Wayland socket for this shared connection.
            result = poll_fn(|cx| {
                if let Poll::Ready(Err(error)) = queue.poll_dispatch_pending(cx, &mut tracker) {
                    return Poll::Ready(Err(error));
                }
                if tracker.dirty { Poll::Ready(Ok(())) } else { Poll::Pending }
            }) => result,
        };
        if let Err(error) = dispatched {
            eprintln!("cubicle: could not track fullscreen windows: {error}");
            break;
        }
    }
    drop(tracker);
    let _ = connection.flush();
    let unavailable = ToplevelActivity {
        ready: true,
        ..ToplevelActivity::default()
    };
    activity.send_if_modified(|state| {
        let changed = *state != unavailable;
        *state = unavailable;
        changed
    });
}

impl Dispatch<wl_registry::WlRegistry, ()> for Tracker {
    fn event(
        tracker: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        connection: &Connection,
        q: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == manager::ZwlrForeignToplevelManagerV1::interface().name
                && tracker.manager.is_none() =>
            {
                tracker.manager = Some((name, registry.bind(name, version.min(3), q, ())));
                tracker.ready = false;
                tracker.dirty = true;
                // Initial toplevel events caused by binding the manager precede
                // this reply. Wait for their Done batches before arming timers.
                connection.display().sync(q, Barrier::Inventory(name));
            }
            wl_registry::Event::GlobalRemove { name }
                if tracker.manager.as_ref().is_some_and(|(id, _)| *id == name) =>
            {
                tracker.stop();
                tracker.ready = true;
            }
            _ => {}
        }
    }
}

enum Barrier {
    Registry,
    Inventory(u32),
}

impl Dispatch<wl_callback::WlCallback, Barrier> for Tracker {
    fn event(
        tracker: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        barrier: &Barrier,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let manager = tracker.manager.as_ref().map(|(name, _)| *name);
        let ready = match barrier {
            Barrier::Registry => manager.is_none(),
            Barrier::Inventory(name) => manager == Some(*name),
        };
        if ready {
            tracker.ready = true;
            tracker.dirty = true;
        }
    }
}

impl Dispatch<manager::ZwlrForeignToplevelManagerV1, ()> for Tracker {
    event_created_child!(Tracker, manager::ZwlrForeignToplevelManagerV1, [
        manager::EVT_TOPLEVEL_OPCODE => (handle::ZwlrForeignToplevelHandleV1, ())
    ]);

    fn event(
        tracker: &mut Self,
        manager: &manager::ZwlrForeignToplevelManagerV1,
        event: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let current = tracker
            .manager
            .as_ref()
            .is_some_and(|(_, current)| current == manager);
        match event {
            manager::Event::Toplevel { toplevel } => {
                if current && tracker.windows.len() < MAX_TOPLEVELS {
                    tracker.windows.insert(toplevel, Window::default());
                } else {
                    toplevel.destroy();
                    tracker.dirty = true;
                }
            }
            manager::Event::Finished if current => {
                // Finished is a destructor event, so no further request goes to this manager.
                tracker.manager = None;
                tracker.ready = true;
                tracker.clear_windows();
            }
            _ => {}
        }
    }
}

impl Dispatch<handle::ZwlrForeignToplevelHandleV1, ()> for Tracker {
    fn event(
        tracker: &mut Self,
        handle: &handle::ZwlrForeignToplevelHandleV1,
        event: handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(window) = tracker.windows.get_mut(handle) else {
            return;
        };
        match event {
            handle::Event::AppId { app_id } => {
                window.pending.game = tracker.game_ids.contains(&app_id);
            }
            handle::Event::State { state } => window.pending.update_states(&state),
            handle::Event::Done if window.committed != window.pending => {
                window.committed = window.pending;
                tracker.dirty = true;
            }
            handle::Event::Closed => {
                tracker.windows.remove(handle);
                handle.destroy();
                tracker.dirty = true;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_bytes(states: &[handle::State]) -> Vec<u8> {
        states
            .iter()
            .flat_map(|state| (*state as u32).to_ne_bytes())
            .collect()
    }

    #[test]
    fn a_state_update_replaces_fullscreen_activation_and_minimized_flags() {
        let mut window = WindowState {
            game: true,
            ..WindowState::default()
        };
        window.update_states(&state_bytes(&[
            handle::State::Fullscreen,
            handle::State::Activated,
        ]));
        assert!(window.fullscreen && window.activated && !window.minimized);
        window.update_states(&state_bytes(&[handle::State::Minimized]));
        assert!(!window.fullscreen && !window.activated && window.minimized && window.game);
    }
}
