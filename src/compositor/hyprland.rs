use std::{
    env,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::{SinkExt, channel::mpsc};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{Instant, timeout, timeout_at},
};

use super::{Connection, IPC_TIMEOUT, MAX_FRAME, Target, Update, Workspace, is_socket};

const EVENT_LIMIT: u64 = 16 * 1024;
const LOCK_LIMIT: u64 = 512;
const COALESCE: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, Hash)]
pub(super) struct Location {
    runtime: PathBuf,
    signature: OsString,
}

impl Location {
    pub(super) fn from_env() -> Option<Self> {
        Some(Self {
            runtime: env::var_os("XDG_RUNTIME_DIR")?.into(),
            signature: env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?,
        })
    }

    pub(super) fn sockets(&self, display: &Path) -> Option<Sockets> {
        let signature = self.signature.to_str()?;
        if !self.runtime.is_absolute()
            || display.parent()? != self.runtime
            || signature.is_empty()
            || signature.len() > 128
            || !signature
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || !is_socket(display)
        {
            return None;
        }

        let root = self.runtime.join("hypr");
        let directory = root.join(signature);
        for path in [&root, &directory] {
            if !fs::symlink_metadata(path).ok()?.is_dir() {
                return None;
            }
        }
        // Hyprland records its PID and Wayland socket name in the instance lock.
        // Don't follow symlinks or block if a stale instance has an irregular entry.
        let lock = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(directory.join("hyprland.lock"))
            .ok()?;
        if !lock.metadata().ok()?.is_file() {
            return None;
        }
        let mut metadata = String::new();
        lock.take(LOCK_LIMIT + 1)
            .read_to_string(&mut metadata)
            .ok()?;
        if metadata.len() as u64 > LOCK_LIMIT {
            return None;
        }
        let mut lines = metadata.lines();
        let pid: u32 = lines.next()?.parse().ok()?;
        let name = Path::new(lines.next()?);
        if pid == 0 || (name != display && Some(name.as_os_str()) != display.file_name()) {
            return None;
        }

        let command = directory.join(".socket.sock");
        let events = directory.join(".socket2.sock");
        (is_socket(&command) && is_socket(&events)).then(|| Sockets {
            display: display.to_owned(),
            command,
            events,
            pid,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct Sockets {
    display: PathBuf,
    pub(super) command: PathBuf,
    events: PathBuf,
    pid: u32,
}

#[derive(Deserialize)]
struct WorkspaceIdentity {
    id: Option<i32>,
    address: Option<String>,
}

#[derive(Deserialize)]
struct NativeWorkspace {
    #[serde(flatten)]
    identity: WorkspaceIdentity,
    name: String,
    monitor: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    name: String,
    active_workspace: WorkspaceIdentity,
}

impl WorkspaceIdentity {
    fn matches(&self, other: &Self) -> bool {
        match (&self.address, &other.address) {
            (Some(left), Some(right)) => left == right,
            _ => self.id.is_some() && self.id == other.id,
        }
    }
}

fn workspaces(inventory: &[u8], monitors: &[u8]) -> io::Result<Vec<Workspace>> {
    let inventory: Vec<NativeWorkspace> = serde_json::from_slice(inventory)?;
    let monitors: Vec<Monitor> = serde_json::from_slice(monitors)?;
    let mut workspaces: Vec<_> = inventory
        .into_iter()
        .filter_map(|workspace| {
            if workspace.kind.as_deref() == Some("special")
                || (workspace.kind.is_none()
                    && workspace.identity.id.is_some_and(|id| id < 0)
                    && (workspace.name == "special" || workspace.name.starts_with("special:")))
            {
                return None;
            }
            let number = workspace.identity.id.filter(|&id| id > 0);
            let selector = if let Some(id) = number {
                id.to_string()
            } else {
                // Use the stable address where available and force the named
                // selector form, even if the name looks like a relative jump.
                let name = workspace
                    .identity
                    .address
                    .as_deref()
                    .unwrap_or(&workspace.name);
                if name.is_empty() {
                    return None;
                }
                format!("name:{name}")
            };
            if !valid_selector(&selector) {
                return None;
            }

            let active = monitors.iter().any(|monitor| {
                workspace.monitor.as_deref() == Some(monitor.name.as_str())
                    && workspace.identity.matches(&monitor.active_workspace)
            });
            Some(Workspace {
                order: number.map_or(u32::MAX, |id| id as u32),
                target: Target::Hyprland(selector),
                label: workspace.name,
                output: workspace.monitor,
                active,
            })
        })
        .collect();
    workspaces.sort_by(|left, right| {
        left.output
            .cmp(&right.output)
            .then(left.order.cmp(&right.order))
            .then(left.label.cmp(&right.label))
    });
    Ok(workspaces)
}

fn valid_selector(selector: &str) -> bool {
    !selector.is_empty()
        && selector.len() <= 256
        && selector == selector.trim()
        && !selector.chars().any(char::is_control)
}

fn lua_string(text: &str) -> String {
    let mut literal = String::from("\"");
    for symbol in text.chars() {
        if matches!(symbol, '"' | '\\') {
            literal.push('\\');
        }
        literal.push(symbol);
    }
    literal.push('"');
    literal
}

impl Sockets {
    async fn connect(&self, path: &Path) -> io::Result<UnixStream> {
        if !is_socket(path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Hyprland socket is unavailable",
            ));
        }
        let socket = UnixStream::connect(path).await?;
        let peer = socket.peer_cred()?;
        if peer.pid().and_then(|pid| u32::try_from(pid).ok()) != Some(self.pid)
            || peer.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Hyprland socket does not belong to the current compositor",
            ));
        }
        Ok(socket)
    }

    async fn verify_display(&self) -> io::Result<()> {
        timeout(IPC_TIMEOUT, self.connect(&self.display)).await??;
        Ok(())
    }

    async fn request(&self, request: &str) -> io::Result<Vec<u8>> {
        timeout(IPC_TIMEOUT, async {
            let mut socket = self.connect(&self.command).await?;
            socket.write_all(request.as_bytes()).await?;
            let mut response = Vec::new();
            socket
                .take(MAX_FRAME + 1)
                .read_to_end(&mut response)
                .await?;
            if response.len() as u64 > MAX_FRAME || response.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid Hyprland response length",
                ));
            }
            Ok(response)
        })
        .await?
    }

    async fn dispatch(&self, lua_action: &str, legacy_action: &str) -> io::Result<()> {
        self.verify_display().await?;
        let response = self.request(&format!("/dispatch {lua_action}")).await?;
        // Older Hyprland interprets the Lua dispatcher name as an unknown
        // legacy dispatcher. Only retry when it explicitly did not execute it.
        let response = if response.trim_ascii() == b"Invalid dispatcher" {
            self.request(&format!("/dispatch {legacy_action}")).await?
        } else {
            response
        };
        if response.trim_ascii() == b"ok" {
            Ok(())
        } else {
            Err(io::Error::other("Hyprland did not acknowledge the action"))
        }
    }

    pub(super) async fn activate(&self, selector: &str) -> io::Result<()> {
        if !valid_selector(selector) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Hyprland workspace selector",
            ));
        }
        self.dispatch(
            &format!("hl.dsp.focus({{ workspace = {} }})", lua_string(selector)),
            &format!("workspace {selector}"),
        )
        .await
    }

    pub(super) async fn set_outputs_powered(&self, powered: bool) -> io::Result<()> {
        let (lua, legacy) = if powered {
            ("enable", "on")
        } else {
            ("disable", "off")
        };
        self.dispatch(
            &format!("hl.dsp.dpms({{ action = \"{lua}\" }})"),
            &format!("dpms {legacy}"),
        )
        .await
    }

    pub(super) async fn logout(&self) -> io::Result<()> {
        self.verify_display().await?;
        if self.stop_managed_session().await? {
            return Ok(());
        }
        self.dispatch("hl.dsp.exit()", "exit").await
    }

    async fn stop_managed_session(&self) -> io::Result<bool> {
        timeout(IPC_TIMEOUT, async {
            let Ok(bus) = zbus::Connection::session().await else {
                // Standalone Hyprland can run without a session bus.
                return Ok(false);
            };
            let address = "org.freedesktop.systemd1";
            let manager = zbus::Proxy::new(
                &bus,
                address,
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
            )
            .await
            .map_err(io::Error::other)?;
            let path: zbus::OwnedObjectPath = match manager.call("GetUnitByPID", &(self.pid,)).await
            {
                Ok(path) => path,
                Err(zbus::Error::MethodError(name, ..))
                    if matches!(
                        name.as_str(),
                        "org.freedesktop.systemd1.NoUnitForPID"
                            | "org.freedesktop.DBus.Error.ServiceUnknown"
                            | "org.freedesktop.DBus.Error.NameHasNoOwner"
                    ) =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(io::Error::other(error)),
            };
            let unit = zbus::Proxy::new(&bus, address, path, "org.freedesktop.systemd1.Unit")
                .await
                .map_err(io::Error::other)?;
            let id: String = unit.get_property("Id").await.map_err(io::Error::other)?;
            if !id.starts_with("wayland-wm@") || !id.ends_with(".service") {
                return Ok(false);
            }
            // UWSM watches this exact unit and shuts down its graphical session in order.
            self.verify_display().await?;
            let _: zbus::OwnedObjectPath = manager
                .call("StopUnit", &(id, "replace"))
                .await
                .map_err(io::Error::other)?;
            Ok(true)
        })
        .await?
    }

    pub(super) async fn receive(
        &self,
        connection: &Connection,
        sender: &mut mpsc::Sender<Update>,
    ) -> io::Result<()> {
        self.verify_display().await?;
        // Subscribe before reading the first snapshot so a concurrent change
        // cannot fall between the initial queries and the event connection.
        let stream = timeout(IPC_TIMEOUT, self.connect(&self.events)).await??;
        let mut events = BufReader::new(stream);
        let mut previous = None;
        loop {
            // Hyprland command requests are synchronous on some versions. Keep
            // each connection short-lived and avoid parallel outstanding commands.
            let inventory = self.request("j/workspaces").await?;
            let monitors = self.request("j/monitors").await?;
            let snapshot = workspaces(&inventory, &monitors)?;
            if previous.as_ref() != Some(&snapshot) {
                if sender
                    .send(Update::Snapshot(connection.clone(), snapshot.clone()))
                    .await
                    .is_err()
                {
                    return Ok(());
                }
                previous = Some(snapshot);
            }

            while !read_event(&mut events).await? {}
            let deadline = Instant::now() + COALESCE;
            // Only cancel waiting for new bytes, never an in-progress frame.
            while Instant::now() < deadline && timeout_at(deadline, events.fill_buf()).await.is_ok()
            {
                read_event(&mut events).await?;
            }
        }
    }
}

async fn read_event(reader: &mut BufReader<UnixStream>) -> io::Result<bool> {
    if reader.fill_buf().await?.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Hyprland event socket closed",
        ));
    }
    let mut event = Vec::new();
    timeout(
        IPC_TIMEOUT,
        reader.take(EVENT_LIMIT).read_until(b'\n', &mut event),
    )
    .await??;
    if event.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete or oversized Hyprland event",
        ));
    }
    let Some(delimiter) = event.windows(2).position(|pair| pair == b">>") else {
        return Ok(false);
    };
    Ok(matches!(
        &event[..delimiter],
        b"workspace"
            | b"workspacev2"
            | b"focusedmon"
            | b"focusedmonv2"
            | b"monitoradded"
            | b"monitoraddedv2"
            | b"monitorremoved"
            | b"monitorremovedv2"
            | b"createworkspace"
            | b"createworkspacev2"
            | b"destroyworkspace"
            | b"destroyworkspacev2"
            | b"moveworkspace"
            | b"moveworkspacev2"
            | b"renameworkspace"
            | b"configreloaded"
    ))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use futures::{StreamExt, channel::mpsc};
    use tokio::net::UnixListener;

    use super::*;
    use crate::config::Backend;

    struct Fixture {
        _runtime: tempfile::TempDir,
        location: Location,
        display: PathBuf,
        event: UnixListener,
        command: UnixListener,
        _display: UnixListener,
    }

    impl Fixture {
        fn new() -> Self {
            let runtime = tempfile::tempdir().unwrap();
            let display_socket = runtime.path().join("wayland-4");
            let display = UnixListener::bind(&display_socket).unwrap();
            let signature = "a01_456_789";
            let directory = runtime.path().join("hypr").join(signature);
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("hyprland.lock"),
                format!("{}\nwayland-4\n", std::process::id()),
            )
            .unwrap();
            let event = UnixListener::bind(directory.join(".socket2.sock")).unwrap();
            let command = UnixListener::bind(directory.join(".socket.sock")).unwrap();
            Self {
                location: Location {
                    runtime: runtime.path().to_owned(),
                    signature: signature.into(),
                },
                display: display_socket,
                event,
                command,
                _display: display,
                _runtime: runtime,
            }
        }

        fn sockets(&self) -> Sockets {
            self.location.sockets(&self.display).unwrap()
        }

        async fn reply(&self, request: &str, response: &[u8]) {
            let (mut peer, _) = self.command.accept().await.unwrap();
            let mut data = vec![0; request.len()];
            peer.read_exact(&mut data).await.unwrap();
            assert_eq!(data, request.as_bytes());
            peer.write_all(response).await.unwrap();
        }
    }

    #[tokio::test]
    async fn discovery_ties_the_lock_and_peers_to_the_display() {
        let fixture = Fixture::new();
        let matching = fixture.sockets();
        matching.verify_display().await.unwrap();

        let foreign = fixture.display.with_file_name("wayland-5");
        let _foreign = UnixListener::bind(&foreign).unwrap();
        assert!(fixture.location.sockets(&foreign).is_none());

        let lock = matching.command.with_file_name("hyprland.lock");
        fs::write(&lock, "999999\nwayland-4\n").unwrap();
        assert!(fixture.sockets().verify_display().await.is_err());

        let redirected = lock.with_file_name("foreign.lock");
        fs::rename(&lock, &redirected).unwrap();
        symlink(redirected, lock).unwrap();
        assert!(fixture.location.sockets(&fixture.display).is_none());

        let traversal = Location {
            signature: "../a01_456_789".into(),
            ..fixture.location.clone()
        };
        assert!(traversal.sockets(&fixture.display).is_none());
    }

    #[test]
    fn workspace_inventory_joins_outputs_by_stable_ids_and_addresses() {
        let old = br#"[
            {"id":2,"name":"work","monitor":"DP-1"},
            {"id":12,"name":"12","monitor":"DP-1"},
            {"id":-1337,"name":"some task","monitor":"DP-2"},
            {"id":-99,"name":"special:scratch","monitor":"DP-2"}
        ]"#;
        let old_monitors = br#"[
            {"name":"DP-1","activeWorkspace":{"id":12}},
            {"name":"DP-2","activeWorkspace":{"id":-1337}}
        ]"#;
        let snapshot = workspaces(old, old_monitors).unwrap();
        assert_eq!(snapshot.len(), 3);
        assert_eq!(snapshot[0].target, Target::Hyprland("2".into()));
        assert!(!snapshot[0].active);
        assert!(snapshot[1].active);
        assert!(snapshot[2].active);
        assert_eq!(
            snapshot[2].target,
            Target::Hyprland("name:some task".into())
        );

        let current = br#"[
            {"id":2,"address":"2","type":"normal","name":"work","monitor":"DP-1"},
            {"address":"Case Studio","type":"normal","name":"Case Studio","monitor":"DP-2"},
            {"address":"+1","type":"normal","name":"Renamed","monitor":"DP-2"},
            {"address":"special:scratch","type":"special","name":"Scratch","monitor":"DP-2"}
        ]"#;
        let current_monitors = br#"[
            {"name":"DP-1","activeWorkspace":{"id":2,"address":"2"}},
            {"name":"DP-2","activeWorkspace":{"address":"Case Studio"}}
        ]"#;
        let snapshot = workspaces(current, current_monitors).unwrap();
        assert_eq!(snapshot.len(), 3);
        assert_eq!(snapshot[0].target, Target::Hyprland("2".into()));
        assert!(snapshot[0].active);
        assert!(snapshot[1].active);
        assert_eq!(
            snapshot[1].target,
            Target::Hyprland("name:Case Studio".into())
        );
        assert_eq!(snapshot[2].label, "Renamed");
        assert!(!snapshot[2].active);
        assert_eq!(snapshot[2].target, Target::Hyprland("name:+1".into()));
    }

    #[tokio::test]
    async fn actions_support_both_dialects_and_only_retry_a_rejected_dispatcher() {
        let fixture = Fixture::new();
        let sockets = fixture.sockets();
        let server = async {
            fixture
                .reply(
                    r#"/dispatch hl.dsp.focus({ workspace = "note\"s\\path" })"#,
                    b"ok",
                )
                .await;
            fixture
                .reply(
                    r#"/dispatch hl.dsp.dpms({ action = "disable" })"#,
                    b"Invalid dispatcher",
                )
                .await;
            fixture.reply("/dispatch dpms off", b"ok\n").await;
            fixture
                .reply(r#"/dispatch hl.dsp.dpms({ action = "enable" })"#, b"denied")
                .await;
        };
        let client = async {
            sockets.activate("note\"s\\path").await.unwrap();
            sockets.set_outputs_powered(false).await.unwrap();
            assert!(sockets.set_outputs_powered(true).await.is_err());
            assert!(sockets.activate("invalid\nselector").await.is_err());
        };
        timeout(IPC_TIMEOUT, async {
            tokio::join!(server, client);
        })
        .await
        .unwrap();
        assert!(
            timeout(Duration::from_millis(50), fixture.command.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn event_burst_refreshes_once_then_reports_disconnect() {
        let fixture = Fixture::new();
        let sockets = fixture.sockets();
        let connection = Connection {
            backend: Backend::Hyprland,
            path: sockets.command.clone(),
            expected_peer: None,
            hyprland: Some(sockets.clone()),
        };
        let (mut sender, mut receiver) = mpsc::channel(4);
        let (drop_event, close_event) = tokio::sync::oneshot::channel::<()>();
        let server = async {
            let (mut events, _) = fixture.event.accept().await.unwrap();
            let workspaces = br#"[
                {"id":1,"name":"1","monitor":"DP-1"},
                {"id":2,"name":"2","monitor":"DP-1"}
            ]"#;
            fixture.reply("j/workspaces", workspaces).await;
            fixture
                .reply(
                    "j/monitors",
                    br#"[{"name":"DP-1","activeWorkspace":{"id":1}}]"#,
                )
                .await;
            events
                .write_all(b"windowtitle>>ignored\nworkspacev2>>2,2\nfocusedmon>>DP-1,2\n")
                .await
                .unwrap();
            fixture.reply("j/workspaces", workspaces).await;
            fixture
                .reply(
                    "j/monitors",
                    br#"[{"name":"DP-1","activeWorkspace":{"id":2}}]"#,
                )
                .await;
            close_event.await.unwrap();
        };
        let consumer = async {
            for expected in [0, 1] {
                let Some(Update::Snapshot(_, snapshot)) = receiver.next().await else {
                    panic!("expected Hyprland snapshot");
                };
                assert!(snapshot[expected].active);
                assert!(!snapshot[1 - expected].active);
            }
            drop_event.send(()).unwrap();
        };
        timeout(IPC_TIMEOUT, async {
            let (result, (), ()) =
                tokio::join!(sockets.receive(&connection, &mut sender), server, consumer);
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        })
        .await
        .unwrap();
    }
}
