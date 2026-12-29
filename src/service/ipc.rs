//! Private transport between Cubicle processes in a named Wayland session.

use std::{
    env, fmt,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

use futures::{Stream, StreamExt, pin_mut, stream};
use rustix::{fs::FlockOperation, process::geteuid};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{sleep, timeout},
};

const MAX_REQUEST: usize = 16 * 1024;
const MAX_RESPONSE: usize = 256 * 1024;
const MAX_CLIENTS: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_MIN: Duration = Duration::from_millis(100);
const RETRY_MAX: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug)]
pub(crate) enum Role {
    Ui,
    Session,
    Display,
    Notifications,
    Clipboard,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Endpoint(PathBuf);

impl Endpoint {
    pub(crate) fn for_session(role: Role) -> io::Result<Self> {
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| invalid("Cubicle services need an absolute XDG_RUNTIME_DIR"))?;
        check_directory(&runtime)?;
        let display = env::var_os("WAYLAND_DISPLAY")
            .filter(|display| !display.is_empty())
            .ok_or_else(|| invalid("Cubicle services need a named WAYLAND_DISPLAY"))?;
        let display = fs::metadata(runtime.join(display))?;
        if !display.file_type().is_socket() {
            return Err(invalid("WAYLAND_DISPLAY does not name a socket"));
        }
        let name = match role {
            Role::Ui => "ui",
            Role::Session => "session",
            Role::Display => "display",
            Role::Notifications => "notifications",
            Role::Clipboard => "clipboard",
        };
        Ok(Self(
            runtime
                .join("cubicle")
                .join(format!("{:x}-{:x}", display.dev(), display.ino()))
                .join(format!("{name}.sock")),
        ))
    }

    #[cfg(test)]
    pub(crate) fn for_test(runtime: &Path, role: Role) -> Self {
        Self(runtime.join("cubicle/fixture").join(match role {
            Role::Ui => "ui.sock",
            Role::Session => "session.sock",
            Role::Display => "display.sock",
            Role::Notifications => "notifications.sock",
            Role::Clipboard => "clipboard.sock",
        }))
    }

    fn directories(&self) -> io::Result<(&Path, &Path)> {
        let session = self.0.parent().ok_or_else(|| invalid("invalid endpoint"))?;
        let base = session
            .parent()
            .ok_or_else(|| invalid("invalid endpoint"))?;
        Ok((base, session))
    }

    async fn connect(&self) -> io::Result<UnixStream> {
        let (base, session) = self.directories()?;
        check_directory(base)?;
        check_directory(session)?;
        check_socket(&self.0)?;
        let stream = UnixStream::connect(&self.0).await?;
        check_peer(&stream)?;
        Ok(stream)
    }
}

pub(crate) type Generation = String;

#[derive(Clone)]
pub(crate) enum Update<S> {
    Snapshot { generation: Generation, value: S },
    Disconnected,
}

impl<S> fmt::Debug for Update<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Snapshot { .. } => "ServiceSnapshot",
            Self::Disconnected => "ServiceDisconnected",
        })
    }
}

pub(crate) struct Request<Q, R> {
    pub(crate) payload: Q,
    pub(crate) reply: oneshot::Sender<R>,
}

#[derive(Deserialize, Serialize)]
enum ClientFrame<Q> {
    Watch,
    Request { generation: Generation, payload: Q },
}

#[derive(Deserialize, Serialize)]
enum ServerFrame<V> {
    Snapshot { generation: Generation, value: V },
    Reply(V),
    Stale,
    Busy,
    Unavailable,
}

struct Listener {
    listener: UnixListener,
    path: PathBuf,
    // Keep the lock through unlink in Drop. A crash leaves a socket the next
    // holder can recover, and a second worker cannot displace a live listener.
    _lock: File,
}

impl Listener {
    fn bind(endpoint: Endpoint) -> io::Result<Self> {
        let (base, session) = endpoint.directories()?;
        for directory in [base, session] {
            match DirBuilder::new().mode(0o700).create(directory) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            check_directory(directory)?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(endpoint.0.with_extension("lock"))?;
        let metadata = lock.metadata()?;
        if !metadata.is_file() || !owner_only(&metadata) {
            return Err(denied("Cubicle service lock is not private"));
        }
        rustix::fs::flock(&lock, FlockOperation::NonBlockingLockExclusive)?;
        match check_socket(&endpoint.0) {
            Ok(()) => fs::remove_file(&endpoint.0)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&endpoint.0)?;
        let bound = Self {
            listener,
            path: endpoint.0,
            _lock: lock,
        };
        fs::set_permissions(&bound.path, fs::Permissions::from_mode(0o600))?;
        Ok(bound)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.file_type().is_socket() && metadata.uid() == geteuid().as_raw()
        }) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn owner_only(metadata: &fs::Metadata) -> bool {
    metadata.uid() == geteuid().as_raw() && metadata.mode() & 0o077 == 0
}

fn check_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || !owner_only(&metadata) {
        return Err(denied("Cubicle service directory is not private"));
    }
    Ok(())
}

fn check_socket(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    // Accept our stale socket even if a crash preceded its chmod. Both peers
    // check the containing directory and the live connection credentials.
    if !metadata.file_type().is_socket() || metadata.uid() != geteuid().as_raw() {
        return Err(denied("Cubicle service endpoint is not an owned socket"));
    }
    Ok(())
}

fn check_peer(socket: &UnixStream) -> io::Result<()> {
    if socket.peer_cred()?.uid() != geteuid().as_raw() {
        return Err(denied("Cubicle service peer belongs to another user"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn new_generation() -> Generation {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{pid:x}-{now:x}-{sequence:x}")
}

struct FrameBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for FrameBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(invalid("Cubicle service frame exceeds size limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode(frame: &impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    let mut buffer = FrameBuffer {
        bytes: vec![0; 4],
        limit: limit + 4,
    };
    serde_json::to_writer(&mut buffer, frame)
        .map_err(|_| invalid("invalid or oversized Cubicle service frame"))?;
    let len = (buffer.bytes.len() - 4) as u32;
    buffer.bytes[..4].copy_from_slice(&len.to_be_bytes());
    Ok(buffer.bytes)
}

async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), frame: &[u8]) -> io::Result<()> {
    timeout(IO_TIMEOUT, writer.write_all(frame)).await?
}

async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<T> {
    let mut size = [0; 4];
    // A Watch may be completely quiet. Time out only an incomplete frame.
    reader.read_exact(&mut size[..1]).await?;
    timeout(IO_TIMEOUT, async {
        reader.read_exact(&mut size[1..]).await?;
        let size = u32::from_be_bytes(size) as usize;
        if size == 0 || size > limit {
            return Err(invalid("invalid Cubicle service frame size"));
        }
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).await?;
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid Cubicle service frame"))
    })
    .await?
}

pub(crate) async fn serve<S, Q, R>(
    endpoint: Endpoint,
    snapshots: watch::Receiver<S>,
    requests: mpsc::Sender<Request<Q, R>>,
) -> io::Result<()>
where
    S: Serialize + Send + Sync + 'static,
    Q: DeserializeOwned + Send + 'static,
    R: Serialize + Send + 'static,
{
    let bound = Listener::bind(endpoint)?;
    let generation = new_generation();
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = clients.join_next(), if !clients.is_empty() => {}
            client = bound.listener.accept() => {
                let (client, _) = client?;
                if clients.len() < MAX_CLIENTS && check_peer(&client).is_ok() {
                    clients.spawn(handle_client(
                        client,
                        generation.clone(),
                        snapshots.clone(),
                        requests.clone(),
                    ));
                }
            }
        }
    }
}

async fn handle_client<S: Serialize, Q: DeserializeOwned, R: Serialize>(
    mut socket: UnixStream,
    generation: Generation,
    mut snapshots: watch::Receiver<S>,
    requests: mpsc::Sender<Request<Q, R>>,
) -> io::Result<()> {
    match timeout(
        IO_TIMEOUT,
        read_frame::<ClientFrame<Q>>(&mut socket, MAX_REQUEST),
    )
    .await??
    {
        ClientFrame::Watch => loop {
            let frame = encode(
                &ServerFrame::Snapshot {
                    generation: generation.clone(),
                    value: &*snapshots.borrow_and_update(),
                },
                MAX_RESPONSE,
            )?;
            write_frame(&mut socket, &frame).await?;
            tokio::select! {
                _ = socket.read_u8() => return Ok(()),
                changed = snapshots.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
            }
        },
        ClientFrame::Request {
            generation: requested,
            payload,
        } => {
            let response = if requested != generation {
                ServerFrame::Stale
            } else {
                let (reply, result) = oneshot::channel();
                match requests.try_send(Request { payload, reply }) {
                    Ok(()) => tokio::select! {
                        _ = socket.read_u8() => return Ok(()),
                        result = timeout(COMMAND_TIMEOUT, result) => match result {
                            Ok(Ok(value)) => ServerFrame::Reply(value),
                            _ => ServerFrame::Unavailable,
                        }
                    },
                    Err(mpsc::error::TrySendError::Full(_)) => ServerFrame::Busy,
                    Err(mpsc::error::TrySendError::Closed(_)) => ServerFrame::Unavailable,
                }
            };
            let frame = encode(&response, MAX_RESPONSE)?;
            write_frame(&mut socket, &frame).await
        }
    }
}

pub(crate) fn watch<S: DeserializeOwned + Send + 'static>(
    endpoint: Endpoint,
) -> impl Stream<Item = Update<S>> + use<S> {
    stream::unfold(
        (endpoint, None, RETRY_MIN, false),
        |(endpoint, mut socket, mut retry, offline)| async move {
            loop {
                let next = match &mut socket {
                    Some(socket) => read_frame(socket, MAX_RESPONSE).await,
                    None => {
                        if offline {
                            sleep(retry).await;
                        }
                        timeout(IO_TIMEOUT, async {
                            let mut connected = endpoint.connect().await?;
                            let frame = encode(&ClientFrame::<()>::Watch, MAX_REQUEST)?;
                            write_frame(&mut connected, &frame).await?;
                            let update = read_frame(&mut connected, MAX_RESPONSE).await?;
                            socket = Some(connected);
                            Ok(update)
                        })
                        .await
                        .unwrap_or_else(|error| Err(error.into()))
                    }
                };
                if let Ok(ServerFrame::Snapshot { generation, value }) = next {
                    return Some((
                        Update::Snapshot { generation, value },
                        (endpoint, socket, RETRY_MIN, false),
                    ));
                }
                socket = None;
                if !offline {
                    return Some((Update::Disconnected, (endpoint, None, RETRY_MIN, true)));
                }
                retry = (retry * 2).min(RETRY_MAX);
            }
        },
    )
}

/// Discover a service read-only before attempting a command. An inherited
/// display descriptor can refer to a different display than the named socket.
pub(crate) async fn request_current<S, Q, R>(
    role: Role,
    payload: Q,
    deadline: Duration,
) -> Option<io::Result<R>>
where
    S: DeserializeOwned + Send + 'static,
    Q: Serialize,
    R: DeserializeOwned,
{
    if env::var_os("WAYLAND_SOCKET").is_some() {
        return None;
    }
    let endpoint = Endpoint::for_session(role).ok()?;
    let generation = {
        let updates = watch::<S>(endpoint.clone());
        pin_mut!(updates);
        match timeout(deadline, updates.next()).await.ok()?? {
            Update::Snapshot { generation, .. } => generation,
            Update::Disconnected => return None,
        }
    };
    // Once a command is attempted, callers must return its result. The server
    // may have acted even if the connection closed before the reply arrived.
    Some(request(&endpoint, &generation, payload, deadline).await)
}

pub(crate) async fn request<Q: Serialize, R: DeserializeOwned>(
    endpoint: &Endpoint,
    generation: &str,
    payload: Q,
    deadline: Duration,
) -> io::Result<R> {
    timeout(deadline, async {
        let mut socket = endpoint.connect().await?;
        let frame = encode(
            &ClientFrame::Request {
                generation: generation.to_owned(),
                payload,
            },
            MAX_REQUEST,
        )?;
        write_frame(&mut socket, &frame).await?;
        match read_frame(&mut socket, MAX_RESPONSE).await? {
            ServerFrame::Reply(value) => Ok(value),
            ServerFrame::Stale => Err(invalid("Cubicle service restarted")),
            ServerFrame::Busy => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Cubicle service is busy",
            )),
            ServerFrame::Unavailable => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Cubicle service is unavailable",
            )),
            ServerFrame::Snapshot { .. } => Err(invalid("unexpected Cubicle service reply")),
        }
    })
    .await?
}

#[cfg(test)]
mod tests {
    use futures::StreamExt;

    use super::*;

    fn endpoint(root: &Path) -> Endpoint {
        Endpoint(root.join("cubicle/fixture/worker.sock"))
    }

    async fn next<S>(updates: &mut (impl Stream<Item = Update<S>> + Unpin)) -> Update<S> {
        timeout(IO_TIMEOUT, updates.next()).await.unwrap().unwrap()
    }

    #[tokio::test]
    async fn watch_reconnects_and_requests_keep_their_original_generation() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = endpoint(root.path());
        let mut updates = Box::pin(watch::<u32>(endpoint.clone()));
        assert!(matches!(next(&mut updates).await, Update::Disconnected));

        let (status, snapshots) = watch::channel(1u32);
        let (requests, mut received) = mpsc::channel::<Request<u32, u32>>(1);
        let first = tokio::spawn(serve(endpoint.clone(), snapshots, requests));
        let Update::Snapshot {
            generation: original,
            value: 1,
        } = next(&mut updates).await
        else {
            panic!("expected the initial worker state");
        };
        status.send_replace(2);
        assert!(matches!(
            next(&mut updates).await,
            Update::Snapshot { generation, value: 2 } if generation == original
        ));
        let reply = tokio::spawn(async move {
            let action = received.recv().await.unwrap();
            action.reply.send(action.payload + 1).unwrap();
        });
        assert_eq!(
            request::<_, u32>(&endpoint, &original, 8u32, IO_TIMEOUT)
                .await
                .unwrap(),
            9
        );
        reply.await.unwrap();

        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        assert!(matches!(next(&mut updates).await, Update::Disconnected));
        let (_status, snapshots) = watch::channel(3u32);
        let (requests, mut received) = mpsc::channel::<Request<u32, u32>>(1);
        let second = tokio::spawn(serve(endpoint.clone(), snapshots, requests));
        assert!(matches!(
            next(&mut updates).await,
            Update::Snapshot { generation, value: 3 } if generation != original
        ));
        let stale = request::<_, u32>(&endpoint, &original, 8u32, IO_TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(stale.kind(), io::ErrorKind::InvalidData);
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        second.abort();
    }

    #[tokio::test]
    async fn competing_listeners_cannot_displace_a_live_worker() {
        let root = tempfile::tempdir().unwrap();
        let endpoint = endpoint(root.path());
        let bound = Listener::bind(endpoint.clone()).unwrap();
        assert!(Listener::bind(endpoint.clone()).is_err());
        assert!(endpoint.connect().await.is_ok());
        drop(bound);
        assert!(!endpoint.0.exists());

        let stale = UnixListener::bind(&endpoint.0).unwrap();
        drop(stale);
        assert!(Listener::bind(endpoint.clone()).is_ok());

        fs::write(&endpoint.0, "occupied").unwrap();
        assert!(Listener::bind(endpoint.clone()).is_err());
        assert_eq!(fs::read_to_string(&endpoint.0).unwrap(), "occupied");
    }

    #[tokio::test]
    async fn frame_length_is_checked_on_both_sides() {
        assert!(encode(&"oversized", 4).is_err());

        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_u32((MAX_REQUEST + 1) as u32).await.unwrap();
        let Err(error) = read_frame::<ClientFrame<u8>>(&mut reader, MAX_REQUEST).await else {
            panic!("expected an invalid frame length");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
