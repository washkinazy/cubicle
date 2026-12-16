use std::{
    collections::BTreeMap,
    future::{pending, poll_fn},
    io,
    os::fd::AsFd,
    task::Poll,
};

use futures::{SinkExt, channel::mpsc::Sender};
use tokio::{sync::watch, task::JoinSet, time::sleep_until};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::WaylandError,
    delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_region, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::{
    ext::idle_notify::v1::client::{
        ext_idle_notification_v1 as notification, ext_idle_notifier_v1 as notifier,
    },
    wp::idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1 as inhibit_manager, zwp_idle_inhibitor_v1 as inhibitor,
    },
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1 as layer_shell, zwlr_layer_surface_v1 as layer,
};

use crate::{
    compositor::Discovery,
    config::{Idle, IdleAction, IdleInhibitor},
};

use super::{Awake, Phase, Status, actions, logind, media, timers, toplevel};

const INHIBITOR_NAMESPACE: &str = "cubicle-idle-inhibit";

type Global<T> = (u32, T);
type Result = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct InhibitSurface {
    wl_surface: wl_surface::WlSurface,
    layer: layer::ZwlrLayerSurfaceV1,
    buffer: wl_buffer::WlBuffer,
    inhibitor: Option<inhibitor::ZwpIdleInhibitorV1>,
}

impl InhibitSurface {
    fn new(
        compositor: &wl_compositor::WlCompositor,
        shm: &wl_shm::WlShm,
        shell: &layer_shell::ZwlrLayerShellV1,
        q: &QueueHandle<State>,
    ) -> io::Result<Self> {
        let pixel = tempfile::tempfile()?;
        pixel.set_len(4)?;
        let pool = shm.create_pool(pixel.as_fd(), 4, q, ());
        let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, q, ());
        pool.destroy();

        let wl_surface = compositor.create_surface(q, ());
        let region = compositor.create_region(q, ());
        wl_surface.set_input_region(Some(&region));
        region.destroy();

        let layer = shell.get_layer_surface(
            &wl_surface,
            None,
            layer_shell::Layer::Overlay,
            INHIBITOR_NAMESPACE.into(),
            q,
            (),
        );
        layer.set_size(1, 1);
        layer.set_anchor(layer::Anchor::Bottom | layer::Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(layer::KeyboardInteractivity::None);
        wl_surface.commit();

        Ok(Self {
            wl_surface,
            layer,
            buffer,
            inhibitor: None,
        })
    }

    fn destroy(self) {
        if let Some(inhibitor) = self.inhibitor {
            inhibitor.destroy();
        }
        self.layer.destroy();
        self.wl_surface.destroy();
        self.buffer.destroy();
    }
}

#[derive(Clone, Copy)]
struct Activity {
    media: media::Activity,
    toplevel: toplevel::ToplevelActivity,
}

impl Activity {
    fn blocks(self, sources: &[IdleInhibitor]) -> bool {
        self.media.blocks(sources)
            || sources.iter().any(|source| match source {
                IdleInhibitor::Fullscreen => !self.toplevel.ready || self.toplevel.fullscreen,
                IdleInhibitor::Game => !self.toplevel.ready || self.toplevel.game,
                _ => false,
            })
    }
}

#[derive(Default)]
pub(super) struct State {
    compositor: Option<Global<wl_compositor::WlCompositor>>,
    shm: Option<Global<wl_shm::WlShm>>,
    shell: Option<Global<layer_shell::ZwlrLayerShellV1>>,
    manager: Option<Global<inhibit_manager::ZwpIdleInhibitManagerV1>>,
    notifier: Option<Global<notifier::ExtIdleNotifierV1>>,
    seats: BTreeMap<u32, u32>,
    seat: Option<Global<wl_seat::WlSeat>>,
    timers: Vec<Option<notification::ExtIdleNotificationV1>>,
    actions: Vec<watch::Sender<actions::Desired>>,
    schedule: Option<timers::Schedule>,
    idle: bool,
    dirty: bool,
    surface: Option<InhibitSurface>,
    inhibit_failed: bool,
    awaiting_inhibit_release: Option<wl_callback::WlCallback>,
}

impl State {
    fn can_inhibit(&self) -> bool {
        self.compositor.is_some()
            && self.shm.is_some()
            && self.shell.is_some()
            && self.manager.is_some()
    }

    fn can_track(&self) -> bool {
        self.notifier.is_some() && self.seat.is_some()
    }

    fn status(&self, awake: Awake, activity_paused: bool) -> Status {
        let phase = if !self.can_track() && !self.can_inhibit() {
            Phase::Unavailable
        } else if awake != Awake::Off {
            Phase::Awake {
                timed: matches!(awake, Awake::Timed(_)),
            }
        } else if self.idle {
            Phase::Idle
        } else {
            Phase::Active
        };
        Status {
            phase,
            activity_paused,
            external: self
                .surface
                .as_ref()
                .is_some_and(|surface| surface.inhibitor.is_some()),
        }
    }

    fn bind_seat(&mut self, registry: &wl_registry::WlRegistry, q: &QueueHandle<Self>) {
        if self.seat.is_none()
            && let Some((&name, &version)) = self.seats.first_key_value()
        {
            self.seat = Some((name, registry.bind(name, version.min(5), q, ())));
        }
    }

    fn reconcile(
        &mut self,
        awake: Awake,
        config: &Idle,
        activity: Activity,
        blanked: Option<u64>,
        connection: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if awake == Awake::Off {
            if self.surface.is_some() {
                self.release_surface();
                // Let the compositor retire the mapped inhibitor surface before
                // creating the fresh inactivity notifications.
                self.awaiting_inhibit_release = Some(connection.display().sync(q, ()));
            }
            self.inhibit_failed = false;
            if self.awaiting_inhibit_release.is_none() {
                self.sync_timers(config, activity, blanked, q);
            }
        } else {
            self.disarm();
            if self.surface.is_none()
                && !self.inhibit_failed
                && let (Some((_, compositor)), Some((_, shm)), Some((_, shell)), Some(_)) =
                    (&self.compositor, &self.shm, &self.shell, &self.manager)
            {
                match InhibitSurface::new(compositor, shm, shell, q) {
                    Ok(surface) => self.surface = Some(surface),
                    Err(error) => {
                        self.inhibit_failed = true;
                        eprintln!("cubicle: could not create the idle inhibitor surface: {error}");
                    }
                }
            }
        }
    }

    fn sync_timers(
        &mut self,
        config: &Idle,
        activity: Activity,
        blanked: Option<u64>,
        q: &QueueHandle<Self>,
    ) {
        let (Some((_, notifier)), Some((_, seat))) = (&self.notifier, &self.seat) else {
            return;
        };
        if self.timers[0].is_none() {
            self.timers[0] =
                Some(notifier.get_idle_notification(config.status_seconds * 1000, seat, q, 0));
        }
        for (index, rule) in config.rules.iter().enumerate() {
            let slot = index + 1;
            if activity.blocks(&rule.inhibit_when) {
                if let Some(timer) = self.timers[slot].take() {
                    timer.destroy();
                }
                actions::set_idle(&self.actions[index], false);
            } else if self.timers[slot].is_none() {
                self.timers[slot] =
                    Some(notifier.get_idle_notification(rule.seconds * 1000, seat, q, slot));
            }
        }
        if let (Some(schedule), Some(config)) = (&mut self.schedule, &config.timers) {
            if activity.blocks(&config.inhibit_when) {
                schedule.reset(false);
            } else {
                schedule.sync(notifier, seat, q, blanked);
            }
        }
    }

    fn discard_timers(&mut self) {
        for slot in &mut self.timers {
            if let Some(timer) = slot.take() {
                timer.destroy();
            }
        }
        self.idle = false;
    }

    fn disarm(&mut self) {
        self.discard_timers();
        if let Some(schedule) = &mut self.schedule {
            schedule.disarm();
        }
        for action in &self.actions {
            actions::set_idle(action, false);
        }
    }

    fn release_surface(&mut self) {
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
    }

    fn remove_global(&mut self, name: u32) {
        self.seats.remove(&name);
        if self.seat.as_ref().is_some_and(|(id, _)| *id == name) {
            self.disarm();
            if let Some((_, seat)) = self.seat.take()
                && seat.version() >= 5
            {
                seat.release();
            }
        }
        if self.notifier.as_ref().is_some_and(|(id, _)| *id == name) {
            self.disarm();
            if let Some((_, notifier)) = self.notifier.take() {
                notifier.destroy();
            }
        }
        if self.manager.as_ref().is_some_and(|(id, _)| *id == name) {
            self.release_surface();
            if let Some((_, manager)) = self.manager.take() {
                manager.destroy();
            }
        }
        if self.shell.as_ref().is_some_and(|(id, _)| *id == name) {
            self.release_surface();
            self.shell = None;
        }
        if self.shm.as_ref().is_some_and(|(id, _)| *id == name) {
            self.release_surface();
            self.shm = None;
        }
        if self.compositor.as_ref().is_some_and(|(id, _)| *id == name) {
            self.release_surface();
            self.compositor = None;
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.disarm();
        self.release_surface();
        if let Some((_, manager)) = self.manager.take() {
            manager.destroy();
        }
        if let Some((_, notifier)) = self.notifier.take() {
            notifier.destroy();
        }
        if let Some((_, seat)) = self.seat.take()
            && seat.version() >= 5
        {
            seat.release();
        }
    }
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
                "wl_seat" => {
                    state.seats.insert(name, version);
                }
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some((name, registry.bind(name, 1, q, ())));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some((name, registry.bind(name, 1, q, ())));
                }
                "zwlr_layer_shell_v1" if state.shell.is_none() => {
                    state.shell = Some((name, registry.bind(name, 1, q, ())));
                }
                "ext_idle_notifier_v1" if state.notifier.is_none() => {
                    state.notifier = Some((name, registry.bind(name, 1, q, ())));
                }
                "zwp_idle_inhibit_manager_v1" if state.manager.is_none() => {
                    state.manager = Some((name, registry.bind(name, 1, q, ())));
                }
                _ => return,
            },
            wl_registry::Event::GlobalRemove { name } => state.remove_global(name),
            _ => return,
        }
        state.bind_seat(registry, q);
        state.dirty = true;
    }
}

impl Dispatch<notification::ExtIdleNotificationV1, usize> for State {
    fn event(
        state: &mut Self,
        notification: &notification::ExtIdleNotificationV1,
        event: notification::Event,
        slot: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.timers.get(*slot).and_then(Option::as_ref) != Some(notification) {
            return;
        }
        let idle = match event {
            notification::Event::Idled => true,
            notification::Event::Resumed => false,
            _ => return,
        };
        if *slot == 0 {
            state.idle = idle;
            state.dirty = true;
        } else {
            actions::set_idle(&state.actions[*slot - 1], idle);
        }
    }
}

impl Dispatch<notification::ExtIdleNotificationV1, timers::Stage> for State {
    fn event(
        state: &mut Self,
        notification: &notification::ExtIdleNotificationV1,
        event: notification::Event,
        stage: &timers::Stage,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idle = match event {
            notification::Event::Idled => true,
            notification::Event::Resumed => false,
            _ => return,
        };
        if let Some(schedule) = &mut state.schedule
            && schedule.event(*stage, notification, idle)
        {
            state.dirty = true;
        }
    }
}

impl Dispatch<layer::ZwlrLayerSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &layer::ZwlrLayerSurfaceV1,
        event: layer::Event,
        _: &(),
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        let Some(surface) = state
            .surface
            .as_mut()
            .filter(|surface| surface.layer == *proxy)
        else {
            return;
        };
        match event {
            layer::Event::Configure { serial, .. } => {
                proxy.ack_configure(serial);
                surface.wl_surface.attach(Some(&surface.buffer), 0, 0);
                surface.wl_surface.damage(0, 0, 1, 1);
                surface.wl_surface.commit();
                if surface.inhibitor.is_none()
                    && let Some((_, manager)) = &state.manager
                {
                    surface.inhibitor = Some(manager.create_inhibitor(&surface.wl_surface, q, ()));
                }
            }
            layer::Event::Closed => {
                state.release_surface();
                state.inhibit_failed = true;
            }
            _ => return,
        }
        state.dirty = true;
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        callback: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if state.awaiting_inhibit_release.as_ref() == Some(callback) {
            state.awaiting_inhibit_release = None;
            state.dirty = true;
        }
    }
}

delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore layer_shell::ZwlrLayerShellV1);
delegate_noop!(State: ignore notifier::ExtIdleNotifierV1);
delegate_noop!(State: ignore inhibit_manager::ZwpIdleInhibitManagerV1);
delegate_noop!(State: ignore inhibitor::ZwpIdleInhibitorV1);

pub(super) async fn run(
    connection: Connection,
    config: Idle,
    locker: Option<logind::Locker>,
    discovery: Discovery,
    mut requests: watch::Receiver<Awake>,
    mut statuses: Sender<Status>,
) -> Result {
    let mut queue = connection.new_event_queue::<State>();
    let q = queue.handle();
    connection.display().get_registry(&q, ());
    let mut commands = JoinSet::new();
    let mut state = State::default();
    state.timers.resize(config.rules.len() + 1, None);
    state.actions.extend(config.rules.iter().map(|rule| {
        let (sender, signal) = watch::channel(actions::Desired::default());
        commands.spawn(actions::run(rule.clone(), locker.clone(), signal));
        sender
    }));
    let mut keep_awake_tasks = JoinSet::new();
    let mut observers = JoinSet::new();
    let (activity_updates, mut activity) = watch::channel(media::Activity::default());
    let (toplevel_updates, mut toplevel_activity) =
        watch::channel(toplevel::ToplevelActivity::default());
    let inhibitors: Vec<_> = config.inhibitors().collect();
    if inhibitors.iter().any(|source| {
        matches!(
            source,
            IdleInhibitor::Playback | IdleInhibitor::Recording | IdleInhibitor::Media
        )
    }) {
        observers.spawn(media::observe(inhibitors.clone(), activity_updates.clone()));
    }
    if inhibitors
        .iter()
        .any(|source| matches!(source, IdleInhibitor::Fullscreen | IdleInhibitor::Game))
    {
        observers.spawn(toplevel::watch(
            connection.clone(),
            config.activity.game_app_ids.clone(),
            toplevel_updates.clone(),
        ));
    }
    let (blanked_updates, mut blanked) = watch::channel(None);
    let schedule_worker = config.timers.clone().map(|timers_config| {
        let (sender, signal) = watch::channel(timers::Desired::default());
        state.schedule = Some(timers::Schedule::new(timers_config.clone(), sender));
        // Unlike custom observers, this worker must finish an in-flight display
        // action and restore any blanked outputs when the subscription drops.
        tokio::spawn(timers::run(
            timers_config,
            discovery,
            locker.clone(),
            signal,
            blanked_updates.clone(),
        ))
    });
    let (sleep_updates, mut sleep_state) = watch::channel(logind::SleepState::default());
    if let Some(locker) = locker {
        observers.spawn(logind::watch_sleep(locker, sleep_updates.clone()));
    }
    let mut sleep_revision = 0;
    let mut was_awake = false;
    let mut previous_status = Status::default();

    let outcome = loop {
        let awake = requests.borrow_and_update().current();
        let awake_requested = awake != Awake::Off;
        if awake_requested != was_awake {
            was_awake = awake_requested;
            if awake_requested {
                keep_awake_tasks.spawn(logind::inhibit());
            } else {
                keep_awake_tasks.abort_all();
            }
            while keep_awake_tasks.try_join_next().is_some() {}
        }

        let sleep = *sleep_state.borrow_and_update();
        if sleep.revision != sleep_revision {
            sleep_revision = sleep.revision;
            if sleep.asleep {
                // Keep the display resume hooks pending until the machine wakes.
                state.discard_timers();
                if let Some(schedule) = &mut state.schedule {
                    schedule.reset(true);
                }
                for (rule, action) in config.rules.iter().zip(&state.actions) {
                    if rule.action == Some(IdleAction::Suspend) {
                        actions::set_idle(action, false);
                    }
                }
            } else {
                if let Some(schedule) = &mut state.schedule {
                    schedule.reset(false);
                }
                state.disarm();
            }
        }

        let activity_snapshot = Activity {
            media: *activity.borrow_and_update(),
            toplevel: *toplevel_activity.borrow_and_update(),
        };
        let blanked_this_cycle = *blanked.borrow_and_update();
        if !sleep.asleep {
            state.reconcile(
                awake,
                &config,
                activity_snapshot,
                blanked_this_cycle,
                &connection,
                &q,
            );
        }
        if let Err(error) = connection.flush()
            && !matches!(&error, WaylandError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
        {
            break Err(error.into());
        }
        let activity_paused = config
            .rules
            .iter()
            .any(|rule| activity_snapshot.blocks(&rule.inhibit_when))
            || config.timers.as_ref().is_some_and(|timers| {
                (timers.blank_seconds.is_some() || timers.suspend_seconds.is_some())
                    && activity_snapshot.blocks(&timers.inhibit_when)
            });
        let status = state.status(awake, activity_paused);
        if status != previous_status {
            previous_status = status;
            if statuses.send(status).await.is_err() {
                break Ok(());
            }
        }
        state.dirty = false;

        // Iced owns socket reads on the shared connection. Our queue is woken
        // when those reads deliver events to the idle protocol objects.
        tokio::select! {
            biased;
            changed = requests.changed() => {
                if changed.is_err() {
                    break Ok(());
                }
            }
            _ = sleep_state.changed() => {}
            _ = activity.changed() => {}
            _ = toplevel_activity.changed() => {}
            _ = blanked.changed() => {}
            result = poll_fn(|cx| {
                if let Poll::Ready(Err(error)) = queue.poll_dispatch_pending(cx, &mut state) {
                    return Poll::Ready(Err(error));
                }
                if state.dirty { Poll::Ready(Ok(())) } else { Poll::Pending }
            }) => {
                if let Err(error) = result {
                    break Err(error.into());
                }
            }
            _ = async {
                if let Awake::Timed(deadline) = awake {
                    sleep_until(deadline).await;
                } else {
                    pending::<()>().await;
                }
            } => {}
        }
    };

    drop(state);
    let _ = connection.flush();
    if let Some(worker) = schedule_worker {
        let _ = worker.await;
    }
    outcome
}
