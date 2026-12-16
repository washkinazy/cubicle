use std::{
    sync::mpsc::{SyncSender, sync_channel},
    thread,
    time::Duration,
};

use image::RgbaImage;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, channel,
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shm::{
        Shm, ShmHandler,
        slot::{Buffer, SlotPool},
    },
};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{
        wl_keyboard::WlKeyboard,
        wl_output::{self, WlOutput},
        wl_seat::WlSeat,
        wl_shm,
        wl_surface::WlSurface,
    },
};

use super::{
    auth::Password,
    notify_locked,
    view::{ClockLabels, Prompt, Renderer, Size},
};
use crate::{
    config::{Clock, Config, Result},
    local_time,
};

// A short deadline keeps the clock current after resume even when seconds
// are hidden. The renderer only repaints when the formatted label changes.
const CLOCK_TICK: Duration = Duration::from_secs(1);

pub(super) fn run(
    config: &Config,
    wallpaper: Option<RgbaImage>,
    mut verify: impl FnMut(Password) -> bool + Send + 'static,
) -> Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let mut event_loop = EventLoop::<Locker>::try_new()?;
    let session_lock = SessionLockState::new(&globals, &qh);
    let (auth_tx, passwords) = sync_channel(1);
    let (results, auth_rx) = channel::channel();
    thread::Builder::new()
        .name("cubicle-lock-auth".into())
        .spawn(move || {
            while let Ok(password) = passwords.recv() {
                if results.send(verify(password)).is_err() {
                    break;
                }
            }
        })?;

    let mut locker = Locker {
        registry: RegistryState::new(&globals),
        compositor: CompositorState::bind(&globals, &qh)?,
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh)?,
        lock: None,
        locked: false,
        outcome: None,
        screens: Vec::new(),
        keyboards: Vec::new(),
        entry_keyboard: None,
        renderer: Renderer::new(config, wallpaper),
        password: Password::default(),
        auth_tx,
        prompt: Prompt::Password,
        clock: config.bar.clock.clone(),
        clock_labels: ClockLabels::default(),
    };

    // Collect initial seat capabilities before requesting a secure lock. An
    // output or keyboard that reconnects later can still join the lock.
    queue.roundtrip(&mut locker)?;
    if locker.keyboards.is_empty() {
        return Err("the Wayland compositor has no keyboard available for unlocking".into());
    }
    let outputs: Vec<_> = locker.outputs.outputs().collect();
    if outputs.is_empty() {
        return Err("the Wayland compositor has no output available for unlocking".into());
    }

    locker.update_clock();
    event_loop
        .handle()
        .insert_source(auth_rx, |event, _, locker| match event {
            channel::Event::Msg(true)
                if locker.locked
                    && locker.prompt == Prompt::Verifying
                    && locker.outcome.is_none() =>
            {
                locker.outcome = Some(Outcome::Authenticated);
            }
            channel::Event::Msg(false) if locker.prompt == Prompt::Verifying => {
                locker.set_prompt(Prompt::Rejected);
            }
            channel::Event::Closed => {
                locker.set_prompt(Prompt::Unavailable);
            }
            _ => {}
        })
        .map_err(|error| error.error)?;
    event_loop
        .handle()
        .insert_source(Timer::from_duration(CLOCK_TICK), |_, _, locker| {
            locker.update_clock();
            TimeoutAction::ToDuration(CLOCK_TICK)
        })
        .map_err(|error| error.error)?;

    locker.lock = Some(session_lock.lock(&qh).map_err(|error| {
        format!("Wayland session lock (ext-session-lock-v1) is unavailable: {error}")
    })?);
    for output in outputs {
        locker.add_screen(&qh, output);
    }
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|error| error.error)?;

    loop {
        event_loop.dispatch(None, &mut locker)?;
        match locker.outcome {
            Some(Outcome::Authenticated) => {
                // Only the private PAM-result channel can reach this branch.
                locker
                    .lock
                    .take()
                    .ok_or("session lock handle was lost")?
                    .unlock();
                // The compositor must process the unlock before the process exits.
                conn.roundtrip()?;
                return Ok(());
            }
            Some(Outcome::Finished) => {
                return Err(if locker.locked {
                    "the compositor ended Cubicle's session lock"
                } else {
                    "the compositor refused Cubicle's session lock"
                }
                .into());
            }
            None => locker.paint(),
        }
    }
}

enum Outcome {
    Authenticated,
    Finished,
}

struct Locker {
    registry: RegistryState,
    compositor: CompositorState,
    outputs: OutputState,
    seats: SeatState,
    shm: Shm,
    lock: Option<SessionLock>,
    locked: bool,
    outcome: Option<Outcome>,
    screens: Vec<Screen>,
    keyboards: Vec<Keyboard>,
    entry_keyboard: Option<WlKeyboard>,
    renderer: Renderer,
    password: Password,
    auth_tx: SyncSender<Password>,
    prompt: Prompt,
    clock: Clock,
    clock_labels: ClockLabels,
}

impl Locker {
    fn add_screen(&mut self, qh: &QueueHandle<Self>, output: WlOutput) {
        if let Some(lock) = self.lock.as_ref()
            && !self.screens.iter().any(|screen| screen.output == output)
        {
            let surface = self.compositor.create_surface(qh);
            let surface = lock.create_lock_surface(surface, &output, qh);
            self.screens.push(Screen {
                output,
                surface,
                logical_size: (0, 0),
                scale: 1,
                configured: false,
                rebuild: false,
                redraw: false,
                frame: None,
            });
        }
    }

    fn update_clock(&mut self) {
        let clock_labels = local_time::now().map_or_else(ClockLabels::default, |now| ClockLabels {
            time: local_time::format_clock(
                &self.clock,
                now.tm_hour as u32,
                now.tm_min as u32,
                now.tm_sec as u32,
            ),
            date: local_time::format_date(&now).unwrap_or_default(),
        });
        if clock_labels != self.clock_labels {
            self.clock_labels = clock_labels;
            self.redraw();
        }
    }

    fn redraw(&mut self) {
        for screen in &mut self.screens {
            screen.redraw = true;
        }
    }

    fn set_prompt(&mut self, prompt: Prompt) {
        self.prompt = prompt;
        self.redraw();
    }

    fn paint(&mut self) {
        for screen in &mut self.screens {
            if !screen.configured {
                continue;
            }
            if screen.rebuild {
                screen.rebuild = false;
                let frame = Size::new(screen.logical_size, screen.scale)
                    .ok_or_else(|| "the configured lock surface exceeds the pixel limit".into())
                    .and_then(|size| Frame::new(size, &self.shm, &self.renderer));
                match frame {
                    Ok(frame) => screen.frame = Some(frame),
                    Err(error) => {
                        screen.frame = None;
                        eprintln!("cubicle: cannot render a lock screen output: {error}");
                    }
                }
            }
            if screen.redraw
                && let Some(frame) = screen.frame.as_mut()
            {
                match frame.paint(
                    screen.surface.wl_surface(),
                    &mut self.renderer,
                    &self.clock_labels,
                    self.prompt,
                    self.password.len(),
                ) {
                    Ok(painted) => screen.redraw = !painted,
                    Err(error) => {
                        screen.redraw = false;
                        eprintln!("cubicle: cannot draw a lock screen output: {error}");
                    }
                }
            }
        }
    }
}

struct Screen {
    output: WlOutput,
    surface: SessionLockSurface,
    logical_size: (u32, u32),
    scale: i32,
    configured: bool,
    rebuild: bool,
    redraw: bool,
    frame: Option<Frame>,
}

struct Frame {
    size: Size,
    background: Vec<u8>,
    pool: SlotPool,
    buffers: [Buffer; 2],
}

impl Frame {
    fn new(size: Size, shm: &Shm, renderer: &Renderer) -> Result<Self> {
        let mut pool = SlotPool::new(2 * size.bytes() + 128, shm)?;
        let mut make_buffer = || {
            pool.create_buffer(
                size.width,
                size.height,
                size.width * 4,
                wl_shm::Format::Xrgb8888,
            )
            .map(|(buffer, _)| buffer)
        };
        let buffers = [make_buffer()?, make_buffer()?];
        let background = renderer.background(size);
        Ok(Self {
            size,
            background,
            pool,
            buffers,
        })
    }

    fn paint(
        &mut self,
        surface: &WlSurface,
        renderer: &mut Renderer,
        clock: &ClockLabels,
        prompt: Prompt,
        password_len: usize,
    ) -> Result<bool> {
        for buffer in &self.buffers {
            if let Some(canvas) = self.pool.canvas(buffer) {
                let canvas = &mut canvas[..self.background.len()];
                canvas.copy_from_slice(&self.background);
                renderer.foreground(canvas, self.size, clock, prompt, password_len);
                buffer.attach_to(surface)?;
                surface.set_buffer_scale(self.size.scale);
                surface.damage(
                    0,
                    0,
                    self.size.width / self.size.scale,
                    self.size.height / self.size.scale,
                );
                surface.commit();
                return Ok(true);
            }
        }
        // Wait for the compositor to release one of the existing slots.
        Ok(false)
    }
}

impl SessionLockHandler for Locker {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.locked = true;
        if let Err(error) = notify_locked() {
            eprintln!("cubicle: cannot report the lock to systemd: {error}");
        }
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.outcome = Some(Outcome::Finished);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        if let Some(screen) = self
            .screens
            .iter_mut()
            .find(|screen| screen.surface.wl_surface() == surface.wl_surface())
        {
            screen.rebuild |= !screen.configured || screen.logical_size != configure.new_size;
            screen.logical_size = configure.new_size;
            screen.configured = true;
            screen.redraw = true;
        }
    }
}

impl CompositorHandler for Locker {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &WlSurface,
        scale: i32,
    ) {
        if let Some(screen) = self
            .screens
            .iter_mut()
            .find(|screen| screen.surface.wl_surface() == surface)
            && screen.scale != scale
        {
            screen.scale = scale;
            screen.rebuild = true;
            screen.redraw = true;
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl OutputHandler for Locker {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: WlOutput) {
        self.add_screen(qh, output);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.screens.retain(|screen| screen.output != output);
    }
}

struct Keyboard {
    seat: WlSeat,
    proxy: WlKeyboard,
    focused: bool,
    modifiers: Modifiers,
}

impl SeatHandler for Locker {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Ok(proxy) = self.seats.get_keyboard(qh, &seat, None)
        {
            self.keyboards.push(Keyboard {
                seat,
                proxy,
                focused: false,
                modifiers: Modifiers::default(),
            });
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            self.remove_keyboard(&seat);
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        self.remove_keyboard(&seat);
    }
}

impl Locker {
    fn remove_keyboard(&mut self, seat: &WlSeat) {
        if let Some(index) = self
            .keyboards
            .iter()
            .position(|keyboard| &keyboard.seat == seat)
        {
            let keyboard = self.keyboards.swap_remove(index).proxy;
            self.clear_entry(&keyboard);
            if wayland_client::Proxy::version(&keyboard) >= 3 {
                keyboard.release();
            }
        }
    }

    fn clear_entry(&mut self, keyboard: &WlKeyboard) {
        if self.entry_keyboard.as_ref() == Some(keyboard) {
            self.entry_keyboard = None;
            self.password.clear();
            self.redraw();
        }
    }

    fn handle_key(&mut self, keyboard: &WlKeyboard, event: &KeyEvent) {
        if !self.locked || matches!(self.prompt, Prompt::Verifying | Prompt::Unavailable) {
            return;
        }
        let Some(keyboard) = self
            .keyboards
            .iter()
            .find(|device| device.focused && &device.proxy == keyboard)
        else {
            return;
        };
        let unmodified = !keyboard.modifiers.ctrl && !keyboard.modifiers.logo;
        if self.entry_keyboard.as_ref() != Some(&keyboard.proxy) {
            self.password.clear();
            self.entry_keyboard = Some(keyboard.proxy.clone());
        }
        match event.keysym {
            Keysym::Return | Keysym::KP_Enter if unmodified && !self.password.is_empty() => {
                let password = std::mem::take(&mut self.password);
                let prompt = if self.auth_tx.try_send(password).is_ok() {
                    Prompt::Verifying
                } else {
                    Prompt::Unavailable
                };
                self.set_prompt(prompt);
            }
            Keysym::BackSpace => {
                self.password.pop();
                self.set_prompt(Prompt::Password);
            }
            Keysym::Escape => {
                self.password.clear();
                self.set_prompt(Prompt::Password);
            }
            Keysym::u if keyboard.modifiers.ctrl => {
                self.password.clear();
                self.set_prompt(Prompt::Password);
            }
            _ if unmodified => {
                if let Some(text) = event
                    .utf8
                    .as_ref()
                    .filter(|text| !text.chars().any(char::is_control))
                {
                    for character in text.chars() {
                        self.password.push(character);
                    }
                    self.set_prompt(Prompt::Password);
                }
            }
            _ => {}
        }
    }
}

impl KeyboardHandler for Locker {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        if let Some(device) = self
            .keyboards
            .iter_mut()
            .find(|device| &device.proxy == keyboard)
        {
            device.focused = self
                .screens
                .iter()
                .any(|screen| screen.surface.wl_surface() == surface);
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: &WlSurface,
        _: u32,
    ) {
        if let Some(device) = self
            .keyboards
            .iter_mut()
            .find(|device| &device.proxy == keyboard)
        {
            device.focused = false;
        }
        self.clear_entry(keyboard);
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.handle_key(keyboard, &event);
        erase_text(event.utf8);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        if event.keysym == Keysym::BackSpace {
            self.handle_key(keyboard, &event);
        }
        erase_text(event.utf8);
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        if let Some(device) = self
            .keyboards
            .iter_mut()
            .find(|device| &device.proxy == keyboard)
        {
            device.modifiers = modifiers;
        }
    }
}

fn erase_text(text: Option<String>) {
    if let Some(text) = text {
        let mut bytes = text.into_bytes();
        for byte in &mut bytes {
            // SAFETY: byte points to a live, uniquely borrowed UTF-8 allocation
            // that has been converted to bytes and will be freed after wiping.
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

impl ProvidesRegistryState for Locker {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

impl ShmHandler for Locker {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

smithay_client_toolkit::delegate_registry!(Locker);
smithay_client_toolkit::delegate_dispatch2!(Locker);

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        os::unix::fs::FileTypeExt,
        path::{Path, PathBuf},
    };

    use super::*;

    #[test]
    #[ignore = "requires a disposable nested Wayland compositor and test keyboard input"]
    fn lock_screen_wayland_fixture() {
        assert!(
            env::var_os("WAYLAND_SOCKET").is_none(),
            "unset the inherited Wayland socket"
        );
        let runtime = PathBuf::from(
            env::var_os("XDG_RUNTIME_DIR").expect("use a temporary runtime directory"),
        );
        let runtime = runtime
            .canonicalize()
            .expect("open the temporary runtime directory");
        let test_dir = runtime
            .strip_prefix("/tmp")
            .expect("use a temporary fixture directory in /tmp");
        assert!(test_dir.components().next().is_some_and(|part| {
            part.as_os_str()
                .to_string_lossy()
                .starts_with("cubicle-lock-test")
        }));
        let socket = env::var_os("WAYLAND_DISPLAY").expect("set the nested Wayland display");
        let socket = runtime
            .join(Path::new(&socket))
            .canonicalize()
            .expect("open the nested Wayland socket");
        assert!(
            socket.starts_with(&runtime) && fs::metadata(socket).unwrap().file_type().is_socket()
        );

        let config = Config::default();
        let wallpaper = RgbaImage::from_pixel(20, 20, image::Rgba([112, 159, 174, 255]));
        run(&config, Some(wallpaper), |password| {
            let verified = password.fixture_matches(b"cubicle");
            if verified {
                eprintln!("fixture accepted");
            } else {
                eprintln!("fixture rejected");
            }
            verified
        })
        .unwrap();
    }
}
