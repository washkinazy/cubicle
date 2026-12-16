use std::{env, future, os::unix::fs::FileTypeExt, path::PathBuf, process::Stdio, time::Duration};

use futures::StreamExt;
use tokio::{
    process::Command,
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};
use zbus::{Connection, OwnedFd, OwnedObjectPath, Proxy};

use crate::config::Idle;

const SERVICE: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const BUS_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(2);
const DELAY_MARGIN: Duration = Duration::from_millis(500);
const MAX_LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_TEMPLATE: &str = "cubicle-lock@.service";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone)]
pub(super) enum Locker {
    Cubicle,
    External(String),
}

impl Locker {
    pub(super) fn configured(idle: &Idle, built_in: bool) -> Option<Self> {
        idle.logind
            .as_ref()
            .map(|settings| Self::External(settings.lock_unit.clone()))
            .or(built_in.then_some(Self::Cubicle))
    }

    async fn unit(&self) -> Result<String> {
        match self {
            Self::External(unit) => Ok(unit.clone()),
            Self::Cubicle => cubicle_lock_unit().await,
        }
    }
}

async fn cubicle_lock_unit() -> Result<String> {
    if env::var_os("WAYLAND_SOCKET").is_some() {
        return Err(
            "Cubicle lock needs a named Wayland socket, not an inherited WAYLAND_SOCKET".into(),
        );
    }
    let display = env::var_os("WAYLAND_DISPLAY").ok_or("WAYLAND_DISPLAY is unset")?;
    if display.is_empty() {
        return Err("WAYLAND_DISPLAY is empty".into());
    }
    let display = PathBuf::from(display);
    let path = if display.is_absolute() {
        display
    } else {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Cubicle lock requires an absolute XDG_RUNTIME_DIR")?;
        runtime.join(display)
    };
    let path = path.canonicalize()?;
    if !path.metadata()?.file_type().is_socket() {
        return Err("WAYLAND_DISPLAY does not name a Wayland socket".into());
    }

    // Key the service by the actual socket so another compositor using the
    // same user manager cannot satisfy this session's readiness check.
    let output = Command::new("systemd-escape")
        .arg("--template")
        .arg(LOCK_TEMPLATE)
        .arg("--")
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        return Err("could not identify a systemd lock service for this Wayland socket".into());
    }
    let unit = std::str::from_utf8(output.stdout.trim_ascii())?;
    if !unit.starts_with("cubicle-lock@") || !unit.ends_with(".service") || unit.len() > 255 {
        return Err("invalid systemd lock service name for this Wayland socket".into());
    }
    Ok(unit.to_owned())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SleepState {
    pub asleep: bool,
    pub revision: u64,
}

fn set_sleep(updates: &watch::Sender<SleepState>, asleep: bool) {
    updates.send_if_modified(|state| {
        if state.asleep == asleep {
            return false;
        }
        state.asleep = asleep;
        state.revision = state.revision.wrapping_add(1);
        true
    });
}

pub(super) async fn inhibit() {
    // Cancelling this future closes the FD that owns Keep awake's separate idle lock.
    if let Ok(Ok(inhibitor)) = timeout(BUS_TIMEOUT, open_idle()).await {
        future::pending::<()>().await;
        drop(inhibitor);
    }
}

async fn open_idle() -> zbus::Result<OwnedFd> {
    let bus = Connection::system().await?;
    manager(&bus)
        .await?
        .call("Inhibit", &("idle", "Cubicle", "Keep awake", "block"))
        .await
}

async fn manager(bus: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(bus, SERVICE, MANAGER_PATH, MANAGER).await
}

async fn delay_sleep(manager: &Proxy<'_>) -> zbus::Result<OwnedFd> {
    manager
        .call(
            "Inhibit",
            &("sleep", "Cubicle", "Lock session before sleep", "delay"),
        )
        .await
}

pub(super) async fn watch_sleep(config: Locker, updates: watch::Sender<SleepState>) {
    let mut last_error = None;
    loop {
        let result = tokio::select! {
            result = monitor(&config, &updates) => result,
            _ = updates.closed() => return,
        };
        if let Err(error) = result {
            let error = error.to_string();
            if last_error.as_ref() != Some(&error) {
                eprintln!("cubicle: logind sleep protection unavailable: {error}");
                last_error = Some(error);
            }
        }
        // Restore timers if an observer disconnected between its sleep and wake signals.
        set_sleep(&updates, false);
        sleep(RETRY_DELAY).await;
    }
}

async fn monitor(config: &Locker, updates: &watch::Sender<SleepState>) -> Result<()> {
    let bus = timeout(
        BUS_TIMEOUT,
        zbus::connection::Builder::system()
            .method_timeout(BUS_TIMEOUT)
            .build(),
    )
    .await??;
    let manager = manager(&bus).await?;
    let mut owner_changes = manager.receive_owner_changed().await?;
    let session_path: OwnedObjectPath = manager.call("GetSession", &("auto",)).await?;
    let session = Proxy::new(&bus, SERVICE, session_path, SESSION).await?;
    let mut sleep_signals = manager.receive_signal("PrepareForSleep").await?;
    let mut lock_signals = session.receive_signal("Lock").await?;
    let delay = manager.get_property::<u64>("InhibitDelayMaxUSec").await?;
    let budget = Duration::from_micros(delay)
        .saturating_sub(DELAY_MARGIN)
        .min(MAX_LOCK_WAIT);
    if budget.is_zero() {
        return Err("logind did not provide a usable delay inhibitor time budget".into());
    }
    let mut inhibitor = Some(delay_sleep(&manager).await?);
    let mut locks = JoinSet::new();

    let preparing: bool = manager.get_property("PreparingForSleep").await?;
    if preparing {
        prepare_for_sleep(config, updates, &mut inhibitor, budget).await;
    }
    eprintln!("cubicle: logind lock and sleep protection ready");

    loop {
        tokio::select! {
            biased;
            _ = owner_changes.next() => {
                // The delay FD belongs to the previous logind process. Reconnect
                // to resolve the session and acquire a new lease from its owner.
                return Err("logind changed bus owners".into());
            }
            signal = sleep_signals.next() => {
                let signal = signal.ok_or("logind sleep signal stream ended")?;
                let (preparing,): (bool,) = signal.body().deserialize()?;
                if preparing {
                    prepare_for_sleep(config, updates, &mut inhibitor, budget).await;
                } else {
                    set_sleep(updates, false);
                    if inhibitor.is_none() {
                        inhibitor = Some(delay_sleep(&manager).await?);
                    }
                }
            }
            signal = lock_signals.next() => {
                signal.ok_or("logind lock signal stream ended")?;
                if locks.is_empty() {
                    let config = config.clone();
                    locks.spawn(async move {
                        if let Err(error) = lock(&config).await {
                            eprintln!("cubicle: could not fulfill logind lock request: {error}");
                        }
                    });
                }
            }
            _ = locks.join_next(), if !locks.is_empty() => {}
        }
    }
}

async fn prepare_for_sleep(
    config: &Locker,
    updates: &watch::Sender<SleepState>,
    inhibitor: &mut Option<OwnedFd>,
    budget: Duration,
) {
    set_sleep(updates, true);
    if let Some(inhibitor) = inhibitor.take() {
        if let Err(error) = timed_lock(config, budget).await {
            eprintln!("cubicle: could not confirm the lock before external sleep: {error}");
        }
        drop(inhibitor);
    }
}

pub(super) async fn lock(config: &Locker) -> Result<()> {
    timed_lock(config, MAX_LOCK_WAIT).await
}

async fn timed_lock(config: &Locker, budget: Duration) -> Result<()> {
    timeout(budget, async {
        let unit = config.unit().await?;
        confirm_lock(&unit).await
    })
    .await
    .map_err(|_| "locker did not confirm readiness before the deadline")?
}

async fn confirm_lock(unit: &str) -> Result<()> {
    let kind = systemctl(&["--user", "show", "--property=Type", "--value", "--", unit])
        .output()
        .await?;
    if !kind.status.success() || !kind.stdout.trim_ascii().eq(b"notify") {
        return Err(format!("locker {unit} must be a systemd Type=notify user service").into());
    }

    let status = systemctl(&["--user", "start", "--", unit]).status().await?;
    if !status.success() {
        return Err(format!(
            "start of locker {unit} failed ({status}). Check journalctl --user -u {unit}"
        )
        .into());
    }
    let status = systemctl(&["--user", "is-active", "--quiet", "--", unit])
        .status()
        .await?;
    if !status.success() {
        return Err(format!("locker {unit} is no longer active").into());
    }
    Ok(())
}

// Call only after a successful lock confirmation. Explicit and automatic actions
// have different cancellation rules, so their callers handle that check.
pub(super) async fn request_suspend() -> Result<()> {
    let status = timeout(MAX_LOCK_WAIT, systemctl(&["suspend"]).status()).await??;
    if !status.success() {
        return Err(format!("system suspend request failed ({status})").into());
    }
    Ok(())
}

fn systemctl(args: &[&str]) -> Command {
    let mut command = Command::new("systemctl");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // This owns the systemctl client, not the service or locker process.
        .kill_on_drop(true);
    command
}
