mod hyprland;
mod niri;
mod umbriel;

use std::{
    env, fs, io,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::SinkExt;
use iced::{futures::Stream, stream};
use rustix::net::{UCred, sockopt::socket_peercred};
use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    time::{sleep, timeout},
};

use crate::config::Backend;

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_DELAY: Duration = Duration::from_secs(2);
const MAX_FRAME: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub target: Target,
    pub label: String,
    pub order: u32,
    pub output: Option<String>,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Niri(u64),
    Hyprland(String),
    Umbriel { index: u32, output: Option<String> },
}

#[derive(Clone, Debug)]
pub struct Connection {
    backend: Backend,
    path: PathBuf,
    expected_peer: Option<UCred>,
    hyprland: Option<hyprland::Sockets>,
}

#[derive(Clone, Debug, Hash)]
pub struct Discovery {
    backend: Backend,
    display: Option<PathBuf>,
    niri: Option<PathBuf>,
    umbriel: Option<PathBuf>,
    hyprland: Option<hyprland::Location>,
}

impl Discovery {
    pub fn from_env(backend: Backend) -> Self {
        // Wayland can inherit an already connected descriptor instead of using a path.
        // Capture this before the Wayland library consumes WAYLAND_SOCKET.
        let display = if env::var_os("WAYLAND_SOCKET").is_none() {
            let name = env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into());
            let runtime_dir = env::var_os("XDG_RUNTIME_DIR");
            resolve_display_path(Path::new(&name), runtime_dir.as_deref().map(Path::new))
        } else {
            None
        };
        let ipc_path = |variable| {
            env::var_os(variable)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        };
        Self {
            backend,
            display,
            niri: ipc_path("NIRI_SOCKET"),
            umbriel: ipc_path("UMBRIEL_SOCKET"),
            hyprland: hyprland::Location::from_env(),
        }
    }

    pub fn detected_backend(&self) -> Option<Backend> {
        self.connection().map(|connection| connection.backend)
    }

    pub(crate) fn output_power_available(&self) -> bool {
        self.current_display_connection().is_ok()
    }

    pub(crate) fn requires_logout_confirmation(&self) -> bool {
        self.current_display_connection()
            .is_ok_and(|connection| connection.backend == Backend::Hyprland)
    }

    fn hyprland_connection(&self, display: &Path) -> Option<Connection> {
        let sockets = self.hyprland.as_ref()?.sockets(display)?;
        Some(Connection {
            backend: Backend::Hyprland,
            path: sockets.command.clone(),
            expected_peer: None,
            hyprland: Some(sockets),
        })
    }

    fn current_display_connection(&self) -> io::Result<Connection> {
        // Power and logout always target the current display, including when
        // workspace IPC was explicitly directed to a different socket.
        let connection = self
            .display
            .as_deref()
            .filter(|display| is_socket(display))
            .and_then(|display| match self.backend {
                Backend::Auto => niri::display_connection(display)
                    .or_else(|| umbriel_sibling(display))
                    .or_else(|| self.hyprland_connection(display)),
                Backend::Niri => niri::display_connection(display),
                Backend::Umbriel => umbriel_sibling(display),
                Backend::Hyprland => self.hyprland_connection(display),
                Backend::None => None,
            });
        connection.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "no compositor IPC for the current Wayland display",
            )
        })
    }

    pub(crate) async fn set_outputs_powered(&self, powered: bool) -> io::Result<()> {
        let connection = self.current_display_connection()?;
        if let Some(sockets) = &connection.hyprland {
            return sockets.set_outputs_powered(powered).await;
        }
        let request = match connection.backend {
            Backend::Niri => niri::set_outputs_powered(powered),
            Backend::Umbriel => umbriel::set_outputs_powered(powered),
            _ => return Err(io::Error::other("compositor output power is unavailable")),
        };
        connection
            .request_action(request, "output power change")
            .await
    }

    pub(crate) async fn logout(&self, confirmed: bool) -> io::Result<()> {
        let connection = self.current_display_connection()?;
        if let Some(sockets) = &connection.hyprland {
            if !confirmed {
                return Err(io::Error::other("Hyprland logout requires confirmation"));
            }
            return sockets.logout().await;
        }
        let request = match connection.backend {
            Backend::Niri => niri::logout(),
            Backend::Umbriel => umbriel::logout(),
            _ => return Err(io::Error::other("compositor logout is unavailable")),
        };
        connection.request_action(request, "logout request").await
    }

    fn connection(&self) -> Option<Connection> {
        match self.backend {
            Backend::Niri => {
                let current = self.current_display_connection().ok();
                let Some(path) = self.niri.as_deref() else {
                    return current;
                };
                if current
                    .as_ref()
                    .is_some_and(|connection| connection.path == path)
                {
                    return current;
                }
                if niri::peer_at(path).is_some() {
                    return Some(Connection::new(Backend::Niri, path.to_owned()));
                }
                current
            }
            Backend::Umbriel => match &self.umbriel {
                Some(path) => fs::metadata(path)
                    .is_ok_and(|entry| entry.file_type().is_socket())
                    .then(|| Connection::new(Backend::Umbriel, path.clone())),
                None => self.display.as_deref().and_then(umbriel_sibling),
            },
            Backend::Auto | Backend::Hyprland => self.current_display_connection().ok(),
            Backend::None => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Update {
    Snapshot(Connection, Vec<Workspace>),
    Unavailable,
}

impl Connection {
    fn new(backend: Backend, path: PathBuf) -> Self {
        Self {
            backend,
            path,
            expected_peer: None,
            hyprland: None,
        }
    }

    async fn open(&self, request: Value) -> io::Result<BufReader<UnixStream>> {
        let mut data = serde_json::to_vec(&request)?;
        data.push(b'\n');
        let mut socket = UnixStream::connect(&self.path).await?;
        if let Some(expected) = self.expected_peer {
            let peer = socket_peercred(&socket)?;
            if peer.pid != expected.pid || peer.uid != expected.uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "niri IPC and the Wayland display have different socket owners",
                ));
            }
        }
        socket.write_all(&data).await?;
        Ok(BufReader::new(socket))
    }

    async fn request_action(&self, request: Value, description: &str) -> io::Result<()> {
        timeout(IPC_TIMEOUT, async {
            let mut reader = self.open(request).await?;
            let response = read_frame(&mut reader).await?;
            validate_action_response(self.backend, &response, description)
        })
        .await?
    }

    pub async fn activate(self, target: Target) -> io::Result<()> {
        if let (Some(sockets), Target::Hyprland(selector)) = (&self.hyprland, &target) {
            return sockets.activate(selector).await;
        }
        let request = match target {
            Target::Niri(id) if self.backend == Backend::Niri => niri::activate(id),
            Target::Umbriel { index, output } if self.backend == Backend::Umbriel => {
                umbriel::activate(index, output)
            }
            _ => return Err(io::Error::other("workspace belongs to a different backend")),
        };
        self.request_action(request, "workspace activation").await
    }

    async fn receive(&self, sender: &mut futures::channel::mpsc::Sender<Update>) -> io::Result<()> {
        if let Some(sockets) = &self.hyprland {
            return sockets.receive(self, sender).await;
        }
        let request = match self.backend {
            Backend::Niri => niri::subscribe(),
            Backend::Umbriel => umbriel::subscribe(),
            _ => return Err(io::Error::other("no workspace backend")),
        };
        let mut state = Vec::new();
        let mut reader = timeout(IPC_TIMEOUT, self.open(request)).await??;
        let initial_frame = timeout(IPC_TIMEOUT, async {
            loop {
                let event = read_frame(&mut reader).await?;
                if self.decode(event, &mut state)? {
                    break Ok::<_, io::Error>(());
                }
            }
        });
        initial_frame.await??;
        loop {
            let mut snapshot = state.clone();
            snapshot.sort_by(|left, right| {
                left.output
                    .cmp(&right.output)
                    .then(left.order.cmp(&right.order))
            });
            if sender
                .send(Update::Snapshot(self.clone(), snapshot))
                .await
                .is_err()
            {
                return Ok(());
            }

            loop {
                let event = read_frame(&mut reader).await?;
                if self.decode(event, &mut state)? {
                    break;
                }
            }
        }
    }

    fn decode(&self, event: Value, state: &mut Vec<Workspace>) -> io::Result<bool> {
        if let Some(error) = event.get("err").or_else(|| event.get("Err")) {
            return Err(io::Error::other(format!(
                "workspace subscription rejected: {error}"
            )));
        }
        match self.backend {
            Backend::Niri => niri::apply(event, state).map_err(io::Error::other),
            Backend::Umbriel => umbriel::apply(event, state).map_err(io::Error::other),
            _ => Ok(false),
        }
    }
}

pub fn subscribe(discovery: &Discovery) -> impl Stream<Item = Update> + use<> {
    let discovery = discovery.clone();
    stream::channel(8, async move |mut sender| {
        let mut last_error = None;
        loop {
            if let Some(connection) = discovery.connection() {
                match connection.receive(&mut sender).await {
                    Ok(()) => break,
                    Err(err) => {
                        let message =
                            format!("workspace IPC ({}): {err}", connection.path.display());
                        if last_error.as_ref() != Some(&message) {
                            eprintln!("cubicle: {message}");
                            last_error = Some(message);
                        }
                        if sender.send(Update::Unavailable).await.is_err() {
                            break;
                        }
                    }
                }
            }
            sleep(RETRY_DELAY).await;
        }
    })
}

fn resolve_display_path(display: &Path, runtime_dir: Option<&Path>) -> Option<PathBuf> {
    if display.as_os_str().is_empty() {
        return None;
    }
    if display.is_absolute() {
        return Some(display.to_owned());
    }
    Some(runtime_dir.filter(|dir| dir.is_absolute())?.join(display))
}

fn is_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|entry| entry.file_type().is_socket())
}

fn umbriel_sibling(display: &Path) -> Option<Connection> {
    let name = display.file_name()?.to_str()?;
    let path = display.with_file_name(format!("umbriel-{name}.sock"));
    is_socket(&path).then(|| Connection::new(Backend::Umbriel, path))
}

fn validate_action_response(
    backend: Backend,
    response: &Value,
    description: &str,
) -> io::Result<()> {
    let accepted = match backend {
        Backend::Niri => response.get("Ok").and_then(Value::as_str) == Some("Handled"),
        // Native actions reply with {"ok": null}; some IPC handlers reply with true.
        Backend::Umbriel => matches!(response.get("ok"), Some(Value::Null | Value::Bool(true))),
        _ => false,
    };
    let rejected = match backend {
        Backend::Niri => response.get("Err").is_some(),
        Backend::Umbriel => {
            response.get("ok").and_then(Value::as_bool) == Some(false)
                || response.get("err").is_some()
        }
        _ => false,
    };
    if accepted && !rejected {
        return Ok(());
    }
    let kind = if rejected {
        io::ErrorKind::PermissionDenied
    } else {
        io::ErrorKind::InvalidData
    };
    Err(io::Error::new(
        kind,
        format!("compositor did not acknowledge {description}"),
    ))
}

async fn read_frame(reader: &mut BufReader<UnixStream>) -> io::Result<Value> {
    // A quiet subscription is normal. Only start the deadline once there
    // are bytes for a frame, so a stalled write cannot pin an old snapshot.
    if reader.fill_buf().await?.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "socket closed",
        ));
    }
    let mut frame = Vec::new();
    let mut limited = reader.take(MAX_FRAME);
    timeout(IPC_TIMEOUT, limited.read_until(b'\n', &mut frame)).await??;
    if frame.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete or oversized IPC frame",
        ));
    }
    serde_json::from_slice(&frame).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn session_actions_require_native_acknowledgments() {
        let accepted = |backend, response| {
            validate_action_response(backend, &response, "session action").is_ok()
        };

        assert_eq!(
            niri::set_outputs_powered(true),
            json!({"Action": {"PowerOnMonitors": {}}}),
        );
        assert_eq!(
            niri::set_outputs_powered(false),
            json!({"Action": {"PowerOffMonitors": {}}}),
        );
        assert_eq!(
            umbriel::set_outputs_powered(true),
            json!({"cmd": "action", "action": "dpms-on"}),
        );
        assert_eq!(
            umbriel::set_outputs_powered(false),
            json!({"cmd": "action", "action": "dpms-off"}),
        );
        assert_eq!(
            niri::logout(),
            json!({"Action": {"Quit": {"skip_confirmation": false}}}),
        );
        assert_eq!(
            umbriel::logout(),
            json!({"cmd": "action", "action": "session-quit", "skip_confirmation": false}),
        );
        assert!(accepted(Backend::Niri, json!({"Ok": "Handled"})));
        assert!(!accepted(Backend::Niri, json!({"Err": "denied"})));
        assert!(!accepted(Backend::Niri, json!({"Ok": null})));
        assert!(accepted(Backend::Umbriel, json!({"ok": null})));
        assert!(accepted(Backend::Umbriel, json!({"ok": true})));
        assert!(!accepted(Backend::Umbriel, json!({"ok": false})));
    }

    fn discovery(backend: Backend, display: Option<&Path>) -> Discovery {
        Discovery {
            backend,
            display: display.map(Path::to_owned),
            niri: None,
            umbriel: None,
            hyprland: None,
        }
    }

    #[test]
    fn niri_auto_finds_the_display_peer_with_missing_or_stale_environment() {
        use std::os::unix::net::UnixListener;

        let runtime = tempfile::tempdir().unwrap();
        let display = runtime.path().join("wayland-1");
        let _wayland = UnixListener::bind(&display).unwrap();
        let niri = runtime
            .path()
            .join(format!("niri.wayland-1.{}.sock", std::process::id()));
        let _niri = UnixListener::bind(&niri).unwrap();
        let other_display = runtime
            .path()
            .join(format!("niri.wayland-0.{}.sock", std::process::id()));
        let _other_niri = UnixListener::bind(&other_display).unwrap();

        let mut selection = discovery(Backend::Auto, Some(&display));
        assert_eq!(selection.connection().unwrap().path, niri);
        selection.niri = Some(other_display);
        assert_eq!(selection.connection().unwrap().path, niri);
        assert_eq!(selection.current_display_connection().unwrap().path, niri);

        selection.backend = Backend::Niri;
        selection.niri = Some(runtime.path().join("stale.sock"));
        assert_eq!(selection.connection().unwrap().path, niri);
    }

    #[test]
    fn auto_uses_the_display_directory_over_inherited_session_sockets() {
        use std::os::unix::net::UnixListener;

        let nested = tempfile::tempdir().unwrap();
        let outer = tempfile::tempdir().unwrap();
        let display = nested.path().join("wayland-0");
        let _wayland = UnixListener::bind(&display).unwrap();
        let sibling = nested.path().join("umbriel-wayland-0.sock");
        let _umbriel = UnixListener::bind(&sibling).unwrap();
        let inherited_niri = outer.path().join("niri.wayland-0.72.sock");
        let _outer_niri = UnixListener::bind(&inherited_niri).unwrap();
        let inherited_umbriel = outer.path().join("umbriel-wayland-0.sock");
        let _outer_umbriel = UnixListener::bind(&inherited_umbriel).unwrap();
        assert_eq!(
            resolve_display_path(&display, Some(outer.path())).unwrap(),
            display,
        );
        assert_eq!(
            resolve_display_path(Path::new("wayland-0"), Some(nested.path())).unwrap(),
            display,
        );

        let mut selection = discovery(Backend::Auto, Some(&display));
        selection.niri = Some(inherited_niri);
        selection.umbriel = Some(inherited_umbriel);
        let connection = selection.connection().unwrap();
        assert_eq!(connection.backend, Backend::Umbriel);
        assert_eq!(connection.path, sibling);
        fs::remove_file(sibling).unwrap();
        assert!(selection.connection().is_none());
    }

    #[test]
    fn niri_auto_rejects_wrong_pid_and_symbolic_socket_paths() {
        use std::os::unix::{fs::symlink, net::UnixListener};

        let runtime = tempfile::tempdir().unwrap();
        let display = runtime.path().join("wayland-1");
        let _wayland = UnixListener::bind(&display).unwrap();
        let wrong = runtime
            .path()
            .join(format!("niri.wayland-1.{}.sock", u32::MAX));
        let _ipc = UnixListener::bind(&wrong).unwrap();

        let mut selection = discovery(Backend::Auto, Some(&display));
        selection.niri = Some(wrong.clone());
        assert!(selection.connection().is_none());
        let expected = runtime
            .path()
            .join(format!("niri.wayland-1.{}.sock", std::process::id()));
        symlink(wrong, expected).unwrap();
        assert!(selection.connection().is_none());
    }

    #[test]
    fn custom_sockets_require_an_explicit_backend_and_only_drive_workspaces() {
        use std::os::unix::net::UnixListener;

        let runtime = tempfile::tempdir().unwrap();
        let custom = runtime.path().join("foreign.sock");
        let _ipc = UnixListener::bind(&custom).unwrap();
        // An inherited Wayland descriptor supplies no filesystem display path.
        let mut selection = discovery(Backend::Auto, None);
        selection.niri = Some(custom.clone());
        selection.umbriel = Some(custom.clone());
        assert!(selection.connection().is_none());
        for backend in [Backend::Niri, Backend::Umbriel] {
            selection.backend = backend;
            let connection = selection.connection().unwrap();
            assert_eq!(connection.backend, backend);
            assert_eq!(connection.path, custom);
            assert!(selection.current_display_connection().is_err());
        }
    }

    #[tokio::test]
    async fn workspace_activation_requires_native_wire_acknowledgment() {
        let runtime = tempfile::tempdir().unwrap();
        let path = runtime.path().join("workspace.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        for (backend, reply, expected_error) in [
            (Backend::Niri, json!({"Ok": "Handled"}), None),
            (
                Backend::Niri,
                json!({"Ok": null}),
                Some(io::ErrorKind::InvalidData),
            ),
            (
                Backend::Niri,
                json!({"Err": "denied"}),
                Some(io::ErrorKind::PermissionDenied),
            ),
            (Backend::Umbriel, json!({"ok": null}), None),
            (
                Backend::Umbriel,
                json!({"ok": false}),
                Some(io::ErrorKind::PermissionDenied),
            ),
        ] {
            let (target, request) = match backend {
                Backend::Niri => (Target::Niri(7), niri::activate(7)),
                Backend::Umbriel => (
                    Target::Umbriel {
                        index: 7,
                        output: None,
                    },
                    umbriel::activate(7, None),
                ),
                _ => unreachable!(),
            };
            let serve = async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                assert_eq!(read_frame(&mut reader).await.unwrap(), request);
                reader
                    .get_mut()
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            };
            let activate = Connection::new(backend, path.clone()).activate(target);
            let ((), result) = tokio::join!(serve, activate);
            assert_eq!(result.err().map(|error| error.kind()), expected_error);
        }
    }

    #[tokio::test]
    async fn niri_does_not_write_actions_to_a_replaced_ipc_peer() {
        let runtime = tempfile::tempdir().unwrap();
        let path = runtime.path().join("niri.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let mut expected = niri::peer_at(&path).unwrap();
        let (_, _) = listener.accept().await.unwrap();
        expected.pid =
            rustix::process::Pid::from_raw(if expected.pid.as_raw_pid() == 1 { 2 } else { 1 })
                .unwrap();
        let connection = Connection {
            backend: Backend::Niri,
            path,
            expected_peer: Some(expected),
            hyprland: None,
        };
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            assert_eq!(socket.read_to_end(&mut bytes).await.unwrap(), 0);
        };
        let ((), result) = tokio::join!(serve, connection.activate(Target::Niri(7)));
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    #[tokio::test]
    async fn niri_subscription_replaces_a_disconnected_inventory() {
        use futures::StreamExt;

        let runtime = tempfile::tempdir().unwrap();
        let display = runtime.path().join("wayland-1");
        let _display = std::os::unix::net::UnixListener::bind(&display).unwrap();
        let path = runtime
            .path()
            .join(format!("niri.wayland-1.{}.sock", std::process::id()));
        let listener = tokio::net::UnixListener::bind(path).unwrap();
        let selection = discovery(Backend::Auto, Some(&display));
        let mut updates = std::pin::pin!(subscribe(&selection));

        let serve = async {
            for id in [42, 43] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(socket);
                assert_eq!(read_frame(&mut reader).await.unwrap(), niri::subscribe());
                let inventory = json!({"WorkspacesChanged": {"workspaces": [
                    {"id": id, "idx": 1, "name": null, "output": "DP-1", "is_active": true}
                ]}});
                reader
                    .get_mut()
                    .write_all(format!("{inventory}\n").as_bytes())
                    .await
                    .unwrap();
            }
        };
        let observe = async {
            for id in [42, 43] {
                let Some(Update::Snapshot(_, workspaces)) = updates.next().await else {
                    panic!("expected workspace inventory");
                };
                assert_eq!(workspaces[0].target, Target::Niri(id));
                if id == 42 {
                    assert!(matches!(updates.next().await, Some(Update::Unavailable)));
                }
            }
        };
        timeout(RETRY_DELAY + IPC_TIMEOUT * 2, async {
            tokio::join!(serve, observe);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn partial_ipc_frame_times_out_after_idle_connection() {
        let (mut writer, reader) = UnixStream::pair().unwrap();
        let mut reader = BufReader::new(reader);
        let mut receive = Box::pin(read_frame(&mut reader));

        // No bytes yet, so a quiet connection is still alive.
        assert!(
            timeout(IPC_TIMEOUT + Duration::from_millis(100), &mut receive)
                .await
                .is_err()
        );
        writer.write_all(b"{\"unfinished\":").await.unwrap();
        assert_eq!(receive.await.unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn niri_activation_updates_only_the_target_output() {
        let mut state = Vec::new();
        assert!(
            niri::apply(
                json!({"WorkspacesChanged": {"workspaces": [
                    {"id": 42, "idx": 1, "name": "Web", "output": "DP-1", "is_active": true},
                    {"id": 43, "idx": 2, "name": null, "output": "DP-1", "is_active": false},
                    {"id": 44, "idx": 1, "name": null, "output": "DP-2", "is_active": true}
                ]}}),
                &mut state,
            )
            .unwrap()
        );
        assert_eq!(state[0].label, "Web");
        assert_eq!(state[1].label, "2");

        assert!(
            niri::apply(
                json!({"WorkspaceActivated": {"id": 43, "focused": true}}),
                &mut state,
            )
            .unwrap()
        );
        assert_eq!(
            state
                .iter()
                .filter(|ws| ws.active)
                .map(|ws| &ws.target)
                .collect::<Vec<_>>(),
            [&Target::Niri(43), &Target::Niri(44)]
        );
        let updated = state.clone();
        assert!(!niri::apply(json!({"WorkspaceActivated": {"id": 999}}), &mut state).unwrap());
        assert_eq!(state, updated);
        assert_eq!(niri::subscribe(), json!("EventStream"));
        assert_eq!(
            niri::activate(43),
            json!({"Action": {"FocusWorkspace": {"reference": {"Id": 43}}}})
        );
    }

    #[test]
    fn umbriel_snapshots_replace_inventory_and_activation_uses_output() {
        let mut state = Vec::new();
        assert!(
            umbriel::apply(
                json!({"event": "workspaces", "data": [
                    {"index": 2, "output": "DP-2", "active": true, "name": null},
                    {"index": 2, "output": "DP-1", "active": false, "name": "Media"}
                ]}),
                &mut state,
            )
            .unwrap()
        );
        assert_eq!(state[0].label, "2");
        assert_eq!(state[1].label, "Media");
        assert!(!umbriel::apply(json!({"event": "window"}), &mut state).unwrap());
        assert_eq!(state.len(), 2);

        assert!(
            umbriel::apply(
                json!({"event": "workspaces", "data": [
                    {"index": 2, "output": "DP-1", "active": true, "name": "Media"}
                ]}),
                &mut state,
            )
            .unwrap()
        );
        assert_eq!(state.len(), 1);
        assert!(state[0].active);
        assert_eq!(
            state[0].target,
            Target::Umbriel {
                index: 2,
                output: Some("DP-1".into())
            }
        );
        assert_eq!(
            umbriel::subscribe(),
            json!({"cmd": "subscribe", "events": ["workspaces"]})
        );
        assert_eq!(
            umbriel::activate(2, Some("DP-1".into())),
            json!({"cmd": "action", "action": "workspace-switch", "workspace": 2, "output": "DP-1"})
        );
        assert!(umbriel::activate(2, None).get("output").is_none());
    }
}
