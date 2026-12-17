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
    Umbriel { index: u32, output: Option<String> },
}

#[derive(Clone, Debug)]
pub struct Connection {
    backend: Backend,
    path: PathBuf,
}

#[derive(Clone, Debug, Hash)]
pub struct Discovery {
    backend: Backend,
    display: Option<PathBuf>,
    niri: Option<PathBuf>,
    umbriel: Option<PathBuf>,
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
        }
    }

    pub fn detected_backend(&self) -> Option<Backend> {
        self.connection().map(|connection| connection.backend)
    }

    pub(crate) fn output_power_available(&self) -> bool {
        self.current_display_connection().is_ok()
    }

    fn current_display_connection(&self) -> io::Result<Connection> {
        select_display_socket(
            self.backend,
            self.display.as_deref(),
            self.niri.as_deref(),
            |path| fs::symlink_metadata(path).is_ok_and(|entry| entry.file_type().is_socket()),
        )
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "no compositor IPC for the current Wayland display",
            )
        })
    }

    pub(crate) async fn set_outputs_powered(&self, powered: bool) -> io::Result<()> {
        let connection = self.current_display_connection()?;
        let request = match connection.backend {
            Backend::Niri => niri::set_outputs_powered(powered),
            Backend::Umbriel => umbriel::set_outputs_powered(powered),
            _ => return Err(io::Error::other("compositor output power is unavailable")),
        };
        connection
            .request_action(request, "output power change")
            .await
    }

    pub(crate) async fn logout(&self) -> io::Result<()> {
        let connection = self.current_display_connection()?;
        let request = match connection.backend {
            Backend::Niri => niri::logout(),
            Backend::Umbriel => umbriel::logout(),
            _ => return Err(io::Error::other("compositor logout is unavailable")),
        };
        connection.request_action(request, "logout request").await
    }

    fn connection(&self) -> Option<Connection> {
        select_socket(
            self.backend,
            self.display.as_deref(),
            self.niri.as_deref(),
            self.umbriel.as_deref(),
            |path| {
                let metadata = if self.backend == Backend::Auto {
                    fs::symlink_metadata(path)
                } else {
                    fs::metadata(path)
                };
                metadata.is_ok_and(|entry| entry.file_type().is_socket())
            },
        )
    }
}

#[derive(Clone, Debug)]
pub enum Update {
    Snapshot(Connection, Vec<Workspace>),
    Unavailable,
}

impl Connection {
    async fn request_action(&self, request: Value, description: &str) -> io::Result<()> {
        timeout(IPC_TIMEOUT, async {
            let mut reader = open(&self.path, request).await?;
            let response = read_frame(&mut reader).await?;
            validate_action_response(self.backend, &response, description)
        })
        .await?
    }

    pub async fn activate(self, target: Target) -> io::Result<()> {
        let request = match target {
            Target::Niri(id) if self.backend == Backend::Niri => niri::activate(id),
            Target::Umbriel { index, output } if self.backend == Backend::Umbriel => {
                umbriel::activate(index, output)
            }
            _ => return Err(io::Error::other("workspace belongs to a different backend")),
        };
        timeout(IPC_TIMEOUT, async {
            let mut reader = open(&self.path, request).await?;
            let response = read_frame(&mut reader).await?;
            let success_key = if self.backend == Backend::Niri {
                "Ok"
            } else {
                "ok"
            };
            if response.get(success_key).is_some() {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "workspace activation rejected: {response}"
                )))
            }
        })
        .await?
    }

    async fn receive(&self, sender: &mut futures::channel::mpsc::Sender<Update>) -> io::Result<()> {
        let request = match self.backend {
            Backend::Niri => niri::subscribe(),
            Backend::Umbriel => umbriel::subscribe(),
            _ => return Err(io::Error::other("no workspace backend")),
        };
        let mut state = Vec::new();
        let mut reader = timeout(IPC_TIMEOUT, open(&self.path, request)).await??;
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

fn select_socket(
    backend: Backend,
    display: Option<&Path>,
    niri: Option<&Path>,
    umbriel: Option<&Path>,
    is_socket: impl Fn(&Path) -> bool,
) -> Option<Connection> {
    let umbriel_sibling = display.and_then(umbriel_socket_for_display);

    match backend {
        Backend::Auto => select_display_socket(backend, display, niri, is_socket),
        Backend::Niri => connect_socket(backend, niri?, &is_socket),
        Backend::Umbriel => {
            connect_socket(backend, umbriel.or(umbriel_sibling.as_deref())?, &is_socket)
        }
        Backend::None => None,
    }
}

// Session actions must target the current Wayland display even if the user
// selected a workspace adapter or inherited an IPC socket from a parent session.
fn select_display_socket(
    backend: Backend,
    display: Option<&Path>,
    niri: Option<&Path>,
    is_socket: impl Fn(&Path) -> bool,
) -> Option<Connection> {
    let display = display.filter(|display| is_socket(display))?;
    if matches!(backend, Backend::Auto | Backend::Niri)
        && let Some(path) = niri.filter(|path| matches_niri_socket(display, path))
        && let Some(connection) = connect_socket(Backend::Niri, path, &is_socket)
    {
        return Some(connection);
    }
    if matches!(backend, Backend::Auto | Backend::Umbriel) {
        let path = umbriel_socket_for_display(display)?;
        return connect_socket(Backend::Umbriel, &path, &is_socket);
    }
    None
}

fn umbriel_socket_for_display(display: &Path) -> Option<PathBuf> {
    let name = display.file_name()?.to_str()?;
    Some(display.with_file_name(format!("umbriel-{name}.sock")))
}

fn connect_socket(
    backend: Backend,
    path: &Path,
    is_socket: &impl Fn(&Path) -> bool,
) -> Option<Connection> {
    is_socket(path).then(|| Connection {
        backend,
        path: path.to_owned(),
    })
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
    if accepted {
        return Ok(());
    }
    let rejected = match backend {
        Backend::Niri => response.get("Err").is_some(),
        Backend::Umbriel => {
            response.get("ok").and_then(Value::as_bool) == Some(false)
                || response.get("err").is_some()
        }
        _ => false,
    };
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

fn matches_niri_socket(display: &Path, socket: &Path) -> bool {
    if socket.parent() != display.parent() {
        return false;
    }
    let (Some(display), Some(socket)) = (
        display.file_name().and_then(|name| name.to_str()),
        socket.file_name().and_then(|name| name.to_str()),
    ) else {
        return false;
    };
    socket
        .strip_prefix("niri.")
        .and_then(|name| name.strip_prefix(display))
        .and_then(|name| name.strip_prefix('.'))
        .and_then(|name| name.strip_suffix(".sock"))
        .filter(|pid| pid.bytes().all(|digit| digit.is_ascii_digit()))
        .and_then(|pid| pid.parse::<u32>().ok())
        .is_some_and(|pid| pid > 0)
}

async fn open(path: &Path, request: Value) -> io::Result<BufReader<UnixStream>> {
    let mut socket = UnixStream::connect(path).await?;
    let mut data = serde_json::to_vec(&request)?;
    data.push(b'\n');
    socket.write_all(&data).await?;
    Ok(BufReader::new(socket))
}

async fn read_frame(reader: &mut BufReader<UnixStream>) -> io::Result<Value> {
    let mut frame = Vec::new();
    if reader.take(MAX_FRAME).read_until(b'\n', &mut frame).await? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "socket closed",
        ));
    }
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

    #[test]
    fn explicit_power_adapters_also_require_the_current_display_socket() {
        let display = Path::new("/nested/wayland-1");
        let niri = Path::new("/nested/niri.wayland-1.173.sock");
        let foreign_niri = Path::new("/outer/niri.wayland-1.173.sock");
        let umbriel = Path::new("/nested/umbriel-wayland-1.sock");
        let is_socket = |path: &Path| [display, niri, foreign_niri, umbriel].contains(&path);
        assert!(
            select_display_socket(Backend::Niri, Some(display), Some(foreign_niri), is_socket)
                .is_none()
        );
        assert!(select_display_socket(Backend::Niri, None, Some(niri), is_socket).is_none());
        assert_eq!(
            select_display_socket(Backend::Niri, Some(display), Some(niri), is_socket)
                .unwrap()
                .path,
            niri,
        );
        assert_eq!(
            select_display_socket(Backend::Umbriel, Some(display), Some(niri), is_socket)
                .unwrap()
                .path,
            umbriel,
        );
    }

    #[test]
    fn auto_uses_the_display_directory_over_inherited_session_sockets() {
        let display =
            resolve_display_path(Path::new("/nested/wayland-0"), Some(Path::new("/outer")))
                .unwrap();
        assert_eq!(display, Path::new("/nested/wayland-0"));
        assert_eq!(
            resolve_display_path(Path::new("wayland-0"), Some(Path::new("/outer"))).unwrap(),
            Path::new("/outer/wayland-0"),
        );

        let sibling = Path::new("/nested/umbriel-wayland-0.sock");
        let inherited_niri = Path::new("/outer/niri.wayland-0.72.sock");
        let inherited_umbriel = Path::new("/outer/umbriel-wayland-0.sock");
        let connection = select_socket(
            Backend::Auto,
            Some(&display),
            Some(inherited_niri),
            Some(inherited_umbriel),
            |path| {
                [
                    display.as_path(),
                    sibling,
                    inherited_niri,
                    inherited_umbriel,
                ]
                .contains(&path)
            },
        )
        .unwrap();
        assert_eq!(connection.backend, Backend::Umbriel);
        assert_eq!(connection.path, sibling);
        assert!(
            select_socket(
                Backend::Auto,
                Some(&display),
                Some(inherited_niri),
                Some(inherited_umbriel),
                |path| [display.as_path(), inherited_niri, inherited_umbriel].contains(&path),
            )
            .is_none()
        );
    }

    #[test]
    fn auto_checks_the_niri_display_pid_and_socket_type() {
        let display = Path::new("/nested/wayland-1");
        let matching = Path::new("/nested/niri.wayland-1.173.sock");
        let other_display = Path::new("/nested/niri.wayland-0.173.sock");
        let custom = Path::new("/nested/niri.wayland-1.custom.sock");
        for niri in [other_display, custom] {
            assert!(
                select_socket(Backend::Auto, Some(display), Some(niri), None, |path| {
                    [display, niri].contains(&path)
                })
                .is_none()
            );
        }
        assert!(
            select_socket(
                Backend::Auto,
                Some(display),
                Some(matching),
                None,
                |path| path == display
            )
            .is_none()
        );
        let connection =
            select_socket(Backend::Auto, Some(display), Some(matching), None, |path| {
                [display, matching].contains(&path)
            })
            .unwrap();
        assert_eq!(connection.backend, Backend::Niri);
        assert_eq!(connection.path, matching);
    }

    #[test]
    fn custom_sockets_require_an_explicit_backend() {
        let custom = Path::new("/services/compositor.sock");
        // An inherited Wayland descriptor supplies no filesystem display path.
        assert!(select_socket(Backend::Auto, None, Some(custom), Some(custom), |_| true).is_none());
        for backend in [Backend::Niri, Backend::Umbriel] {
            let connection = select_socket(backend, None, Some(custom), Some(custom), |path| {
                path == custom
            })
            .unwrap();
            assert_eq!(connection.backend, backend);
            assert_eq!(connection.path, custom);
        }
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
