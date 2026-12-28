use std::{
    collections::BTreeMap,
    future::{pending, poll_fn},
    io::{self, Seek, Write},
    os::fd::AsFd,
    task::Poll,
};

use futures::{SinkExt, channel::mpsc};
use tokio::{
    sync::watch,
    time::{Instant, sleep_until},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::WaylandError,
    delegate_noop,
    protocol::{wl_callback, wl_output, wl_registry},
};
use wayland_protocols_wlr::gamma_control::v1::client::{
    zwlr_gamma_control_manager_v1 as manager, zwlr_gamma_control_v1 as gamma,
};

use crate::{
    components::{media, toplevel},
    config::{NightLight, NightLightSolar},
};

use super::{
    Location, LocationStatus, Mode, NEUTRAL_KELVIN, PauseReason, Status, fade::Fade, pause_reason,
};

const MAX_RAMP_SIZE: u32 = 1 << 16;
type Result = std::result::Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct Control {
    gamma: gamma::ZwlrGammaControlV1,
    size: Option<u32>,
    applied: Option<u16>,
}

impl Drop for Control {
    fn drop(&mut self) {
        self.gamma.destroy();
    }
}

struct State {
    connection: Connection,
    manager: Option<(u32, manager::ZwlrGammaControlManagerV1)>,
    outputs: BTreeMap<u32, wl_output::WlOutput>,
    controls: BTreeMap<u32, Option<Control>>,
    discovered: bool,
    dirty: bool,
}

impl State {
    fn reconcile(&mut self, temperature: Option<u16>, queue: &QueueHandle<Self>) {
        let Some(temperature) = temperature.filter(|&value| value < NEUTRAL_KELVIN) else {
            self.controls.clear();
            return;
        };
        let Some((_, manager)) = &self.manager else {
            return;
        };
        for (&name, output) in &self.outputs {
            let entry = self.controls.entry(name).or_insert_with(|| {
                let gamma = manager.get_gamma_control(output, queue, name);
                Some(Control {
                    gamma,
                    size: None,
                    applied: None,
                })
            });
            let Some(control) = entry else {
                continue;
            };
            let Some(size) = control.size else {
                continue;
            };
            if control.applied == Some(temperature) {
                continue;
            }
            match set_gamma(&control.gamma, size, temperature) {
                Ok(()) => control.applied = Some(temperature),
                Err(error) => {
                    *entry = None;
                    eprintln!("cubicle: Night Light could not set an output's gamma: {error}");
                }
            }
        }
    }

    fn status(
        &self,
        mode: Mode,
        warm: bool,
        location: Option<LocationStatus>,
        paused_for: Option<PauseReason>,
    ) -> Status {
        Status {
            mode,
            warm,
            discovered: self.discovered,
            available: self.manager.is_some(),
            outputs: self.outputs.len(),
            applied: self
                .controls
                .values()
                .flatten()
                .filter(|control| control.applied.is_some())
                .count(),
            location,
            paused_for,
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.controls.clear();
        for output in self.outputs.values() {
            release_output(output);
        }
        if let Some((_, manager)) = self.manager.take() {
            manager.destroy();
        }
        let _ = self.connection.flush();
    }
}

fn release_output(output: &wl_output::WlOutput) {
    if output.version() >= 3 {
        output.release();
    }
}

delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore manager::ZwlrGammaControlManagerV1);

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
            } if interface == wl_output::WlOutput::interface().name => {
                // Retain the same proxy across all warmth cycles. Older
                // wl_output versions have no release request.
                state
                    .outputs
                    .entry(name)
                    .or_insert_with(|| registry.bind(name, version.min(3), queue, ()));
            }
            wl_registry::Event::Global {
                name, interface, ..
            } if interface == manager::ZwlrGammaControlManagerV1::interface().name => {
                if state.manager.is_none() {
                    state.manager = Some((name, registry.bind(name, 1, queue, ())));
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state.outputs.remove(&name) {
                    state.controls.remove(&name);
                    release_output(&output);
                }
                if state.manager.as_ref().is_some_and(|(id, _)| *id == name) {
                    state.controls.clear();
                    if let Some((_, manager)) = state.manager.take() {
                        manager.destroy();
                    }
                }
            }
            _ => return,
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
        state.discovered = true;
        state.dirty = true;
    }
}

impl Dispatch<gamma::ZwlrGammaControlV1, u32> for State {
    fn event(
        state: &mut Self,
        gamma: &gamma::ZwlrGammaControlV1,
        event: gamma::Event,
        output: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.controls.get_mut(output) else {
            return;
        };
        let Some(control) = entry.as_mut().filter(|control| &control.gamma == gamma) else {
            return;
        };
        match event {
            gamma::Event::GammaSize { size } => control.size = Some(size),
            gamma::Event::Failed => {
                // Keep a failed entry until the next Off → On transition or
                // hotplug. The protocol may already be owned by another app.
                *entry = None;
                eprintln!("cubicle: Night Light gamma control unavailable on an output");
            }
            _ => return,
        }
        state.dirty = true;
    }
}

fn table(size: u32, kelvin: u16) -> io::Result<Vec<u8>> {
    if !(2..=MAX_RAMP_SIZE).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid gamma ramp size",
        ));
    }

    // Keep red at full strength. Attenuate green and blue progressively at
    // lower temperatures, with all channels neutral at 6500 K.
    let warmth = f64::from(NEUTRAL_KELVIN - kelvin.clamp(2000, NEUTRAL_KELVIN)) / 4500.;
    let factors = [
        1.,
        1. - 0.44 * warmth.powf(1.2),
        1. - 0.84 * warmth.powf(1.15),
    ];
    let mut bytes = Vec::with_capacity(size as usize * 6);
    for factor in factors {
        for index in 0..size {
            let level = f64::from(index) / f64::from(size - 1);
            let value = (level * factor * f64::from(u16::MAX)).round() as u16;
            bytes.extend_from_slice(&value.to_ne_bytes());
        }
    }
    Ok(bytes)
}

fn set_gamma(gamma: &gamma::ZwlrGammaControlV1, size: u32, kelvin: u16) -> io::Result<()> {
    let bytes = table(size, kelvin)?;
    let mut file = tempfile::tempfile()?;
    file.write_all(&bytes)?;
    file.rewind()?;
    // The client backend duplicates the descriptor while queuing set_gamma.
    gamma.set_gamma(file.as_fd());
    Ok(())
}

pub(super) async fn run(
    connection: Connection,
    config: &NightLight,
    mut requests: watch::Receiver<Mode>,
    mut updates: mpsc::Sender<Status>,
    (mut locations, track_location): (watch::Receiver<Location>, watch::Sender<bool>),
    mut wakeups: watch::Receiver<()>,
    (mut media, mut toplevel): (
        watch::Receiver<media::Activity>,
        watch::Receiver<toplevel::ToplevelActivity>,
    ),
) -> Result {
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    let display = connection.display();
    display.get_registry(&handle, ());
    display.sync(&handle, ());
    let mut state = State {
        connection,
        manager: None,
        outputs: BTreeMap::new(),
        controls: BTreeMap::new(),
        discovered: false,
        dirty: false,
    };

    let mut previous = Status::default();
    let mut fade = Fade::default();
    let mut resumed = false;
    loop {
        let mode = *requests.borrow_and_update();
        let needs_location = mode == Mode::Automatic
            && config.enabled
            && config.temperature < NEUTRAL_KELVIN
            && config.solar == Some(NightLightSolar::GeoClue)
            && state.discovered
            && state.manager.is_some()
            && !state.outputs.is_empty();
        track_location
            .send_if_modified(|active| std::mem::replace(active, needs_location) != needs_location);
        let location = *locations.borrow_and_update();
        let (temperature, next_check) = mode.evaluate(config, location);
        let paused = pause_reason(
            mode,
            config,
            temperature,
            *media.borrow_and_update(),
            *toplevel.borrow_and_update(),
        );
        let effective = temperature.filter(|_| paused.is_none());
        let animate = mode != previous.mode
            || paused.is_some() != previous.paused_for.is_some()
            // GeoClue can return the schedule target after switching back to Automatic.
            || (needs_location && previous.location.is_some() && location.coordinates().is_some());
        let now = Instant::now();
        if resumed {
            fade = Fade::default();
            for control in state.controls.values_mut().flatten() {
                control.applied = None;
            }
        }
        let displayed = if state.manager.is_some() && !state.outputs.is_empty() {
            fade.sample(now, effective, animate && !resumed)
        } else {
            fade = Fade::default();
            None
        };
        state.reconcile(displayed, &handle);

        if let Err(error) = state.connection.flush()
            && !matches!(&error, WaylandError::Io(error) if error.kind() == io::ErrorKind::WouldBlock)
        {
            return Err(error.into());
        }
        let status = state.status(
            mode,
            effective.is_some(),
            needs_location.then(|| location.status()).flatten(),
            paused,
        );
        if status != previous {
            previous = status;
            if updates.send(status).await.is_err() {
                return Ok(());
            }
        }

        let deadline = next_check
            .map(|delay| now + delay)
            .into_iter()
            .chain(fade.deadline())
            .min();
        state.dirty = false;
        resumed = false;
        tokio::select! {
            request = requests.changed() => {
                if request.is_err() {
                    return Ok(());
                }
            }
            location = locations.changed() => {
                if location.is_err() {
                    return Ok(());
                }
            }
            wake = wakeups.changed() => {
                if wake.is_err() {
                    return Ok(());
                }
                resumed = true;
            }
            _ = media.changed() => {}
            _ = toplevel.changed() => {}
            event = poll_fn(|context| {
                if let Poll::Ready(Err(error)) = queue.poll_dispatch_pending(context, &mut state) {
                    return Poll::Ready(Err(error));
                }
                if state.dirty { Poll::Ready(Ok(())) } else { Poll::Pending }
            }) => event?,
            _ = async {
                if let Some(deadline) = deadline {
                    sleep_until(deadline).await;
                } else {
                    pending::<()>().await;
                }
            } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamma_values_are_native_endian_and_monotonic() {
        let bytes = table(32, 3500).unwrap();
        assert_eq!(bytes.len(), 32 * 6);
        let values: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_ne_bytes(*pair))
            .collect();
        let (ramps, []) = values.as_chunks::<32>() else {
            panic!("expected exactly three complete channel ramps");
        };
        for ramp in ramps {
            assert_eq!(ramp[0], 0);
            assert!(ramp.windows(2).all(|pair| pair[0] <= pair[1]));
        }
        assert_eq!(ramps[0][31], u16::MAX);
        assert!(ramps[0][31] > ramps[1][31] && ramps[1][31] > ramps[2][31]);

        let neutral = table(32, 6500).unwrap();
        assert_eq!(&neutral[..64], &neutral[64..128]);
        assert_eq!(&neutral[..64], &neutral[128..]);
    }

    #[test]
    fn gamma_rejects_invalid_ramp_sizes_before_allocating() {
        assert!(table(0, 4500).is_err());
        assert!(table(1, 4500).is_err());
        assert!(table(MAX_RAMP_SIZE + 1, 4500).is_err());
    }
}
