use std::{
    fmt,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::{SinkExt, channel::mpsc};
use tokio::{sync::oneshot, time::timeout};
use zbus::{Connection, ObjectPath, Proxy, message::Header, names::OwnedUniqueName};

use super::{Failure, Message, backend};

const AGENT_PATH: &str = "/io/github/washkinazy/cubicle/BluetoothAgent";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const PAIR_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Clone)]
pub(crate) enum Prompt {
    Compare(u32),
    Passkey,
    Pin,
    Display(String),
}

impl fmt::Debug for Prompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Compare(_) => "Compare",
            Self::Passkey => "Passkey",
            Self::Pin => "Pin",
            Self::Display(_) => "Display",
        })
    }
}

pub(super) enum Reply {
    Confirm,
    Code(String),
    Reject,
}

#[derive(Default)]
pub(super) struct Replies {
    revision: AtomicU64,
    waiting: Mutex<Option<(u64, oneshot::Sender<Reply>)>>,
}

impl Replies {
    pub(super) fn respond(&self, revision: u64, reply: Reply) -> bool {
        let mut waiting = self.waiting.lock().unwrap();
        if waiting
            .as_ref()
            .is_none_or(|(current, _)| *current != revision)
        {
            return false;
        }
        waiting
            .take()
            .is_some_and(|(_, send)| send.send(reply).is_ok())
    }

    fn cancel(&self) {
        self.waiting.lock().unwrap().take();
    }
}

struct Agent {
    owner: OwnedUniqueName,
    device: String,
    operation: u64,
    events: mpsc::Sender<Message>,
    replies: Arc<Replies>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    Rejected(String),
    Canceled(String),
}

type AgentResult<T> = Result<T, AgentError>;

impl Agent {
    fn check_owner(&self, header: &Header<'_>) -> AgentResult<()> {
        if header
            .sender()
            .is_some_and(|sender| sender.as_str() == self.owner.as_str())
        {
            Ok(())
        } else {
            Err(AgentError::Rejected(
                "Only the selected BlueZ service may use this agent".into(),
            ))
        }
    }

    fn check_device(&self, device: &ObjectPath<'_>, header: &Header<'_>) -> AgentResult<()> {
        self.check_owner(header)?;
        if self.device == device.as_str() {
            Ok(())
        } else {
            Err(AgentError::Rejected(
                "This device was not selected for pairing".into(),
            ))
        }
    }

    async fn message(&self, revision: u64, prompt: Option<Prompt>) -> AgentResult<()> {
        self.events
            .clone()
            .send(Message::Prompt {
                operation: self.operation,
                revision,
                prompt,
            })
            .await
            .map_err(|_| AgentError::Canceled("Bluetooth panel closed".into()))
    }

    async fn request(&self, prompt: Prompt) -> AgentResult<Reply> {
        let revision = self.replies.revision.fetch_add(1, Ordering::Relaxed) + 1;
        let (send, receive) = oneshot::channel();
        {
            let mut waiting = self.replies.waiting.lock().unwrap();
            if waiting.is_some() {
                return Err(AgentError::Rejected(
                    "Another pairing question is pending".into(),
                ));
            }
            *waiting = Some((revision, send));
        }
        let result = async {
            self.message(revision, Some(prompt)).await?;
            receive
                .await
                .map_err(|_| AgentError::Canceled("Bluetooth pairing canceled".into()))
        }
        .await;
        let mut waiting = self.replies.waiting.lock().unwrap();
        if waiting
            .as_ref()
            .is_some_and(|(current, _)| *current == revision)
        {
            waiting.take();
        }
        result
    }

    async fn display(&self, code: String) -> AgentResult<()> {
        if self.replies.waiting.lock().unwrap().is_some() {
            return Err(AgentError::Rejected(
                "Another pairing question is pending".into(),
            ));
        }
        let revision = self.replies.revision.fetch_add(1, Ordering::Relaxed) + 1;
        self.message(revision, Some(Prompt::Display(code))).await
    }

    async fn dismiss(&self, header: &Header<'_>) -> AgentResult<()> {
        self.check_owner(header)?;
        self.replies.cancel();
        let revision = self.replies.revision.fetch_add(1, Ordering::Relaxed) + 1;
        self.message(revision, None).await
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn release(&self, #[zbus(header)] header: Header<'_>) -> Result<(), AgentError> {
        self.dismiss(&header).await
    }

    async fn cancel(&self, #[zbus(header)] header: Header<'_>) -> Result<(), AgentError> {
        self.dismiss(&header).await
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check_device(&device, &header)?;
        if passkey < 1_000_000
            && matches!(
                self.request(Prompt::Compare(passkey)).await?,
                Reply::Confirm
            )
        {
            Ok(())
        } else {
            Err(AgentError::Rejected("Passkey was not confirmed".into()))
        }
    }

    async fn request_pin_code(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, AgentError> {
        self.check_device(&device, &header)?;
        match self.request(Prompt::Pin).await? {
            Reply::Code(pin) if valid_code(&Prompt::Pin, &pin) => Ok(pin),
            _ => Err(AgentError::Rejected("PIN was not supplied".into())),
        }
    }

    async fn request_passkey(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<u32, AgentError> {
        self.check_device(&device, &header)?;
        match self.request(Prompt::Passkey).await? {
            Reply::Code(key) if valid_code(&Prompt::Passkey, &key) => key
                .parse()
                .map_err(|_| AgentError::Rejected("Invalid passkey".into())),
            _ => Err(AgentError::Rejected("Passkey was not supplied".into())),
        }
    }

    async fn display_pin_code(
        &self,
        device: ObjectPath<'_>,
        pin: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check_device(&device, &header)?;
        if !valid_code(&Prompt::Passkey, pin) || pin.len() != 6 {
            return Err(AgentError::Rejected("Invalid display PIN".into()));
        }
        self.display(pin.to_owned()).await
    }

    async fn display_passkey(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        _entered: u16,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check_device(&device, &header)?;
        if passkey >= 1_000_000 {
            return Err(AgentError::Rejected("Invalid display passkey".into()));
        }
        self.display(format!("{passkey:06}")).await
    }

    fn request_authorization(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check_device(&device, &header)?;
        Err(AgentError::Rejected(
            "Incoming pairing is not enabled".into(),
        ))
    }

    fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        _uuid: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check_device(&device, &header)?;
        Err(AgentError::Rejected(
            "This agent does not authorize incoming services".into(),
        ))
    }
}

pub(super) fn valid_code(prompt: &Prompt, code: &str) -> bool {
    match prompt {
        Prompt::Passkey => {
            (1..=6).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_digit())
        }
        Prompt::Pin => {
            (1..=16).contains(&code.len()) && code.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }
        _ => false,
    }
}

pub(super) async fn pair(
    owner: OwnedUniqueName,
    device: String,
    operation: u64,
    events: mpsc::Sender<Message>,
    replies: Arc<Replies>,
    mut cancel: oneshot::Receiver<()>,
) -> Result<(), Failure> {
    let connection = backend::wait(CALL_TIMEOUT, Connection::system()).await?;
    let result = tokio::select! {
        biased;
        _ = &mut cancel => Err(Failure::Canceled),
        result = perform_pair(&connection, owner, device, operation, events, replies.clone()) => result,
    };
    replies.cancel();
    // BlueZ ties both the pairing attempt and the registration to the caller's
    // unique name. Disconnect only this pairing client so closing the panel
    // cannot cancel an operation owned by another process.
    let _ = timeout(CALL_TIMEOUT, connection.close()).await;
    result
}

async fn perform_pair(
    connection: &Connection,
    owner: OwnedUniqueName,
    device: String,
    operation: u64,
    events: mpsc::Sender<Message>,
    replies: Arc<Replies>,
) -> Result<(), Failure> {
    backend::owned(connection, &owner).await?;
    backend::wait(CALL_TIMEOUT, async {
        connection
            .object_server()
            .at(
                AGENT_PATH,
                Agent {
                    owner: owner.clone(),
                    device: device.clone(),
                    operation,
                    events,
                    replies,
                },
            )
            .await?;
        let manager = Proxy::new(
            connection,
            owner.as_str(),
            "/org/bluez",
            "org.bluez.AgentManager1",
        )
        .await?;
        let path = ObjectPath::try_from(AGENT_PATH)?;
        manager
            .call::<_, _, ()>("RegisterAgent", &(path, "KeyboardDisplay"))
            .await
    })
    .await?;
    backend::wait(PAIR_TIMEOUT, async {
        let proxy = Proxy::new(
            connection,
            owner.as_str(),
            device.as_str(),
            "org.bluez.Device1",
        )
        .await?;
        proxy.call::<_, _, ()>("Pair", &()).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures::StreamExt;
    use zbus::{OwnedObjectPath, connection::Builder};

    use super::*;

    const DEVICE: &str = "/org/bluez/hci0/dev_01_02_03_04_05_06";
    type Registration = Arc<Mutex<Option<(OwnedUniqueName, OwnedObjectPath)>>>;

    struct Manager(Registration);

    #[zbus::interface(name = "org.bluez.AgentManager1")]
    impl Manager {
        fn register_agent(
            &self,
            path: OwnedObjectPath,
            capability: &str,
            #[zbus(header)] header: Header<'_>,
        ) {
            assert_eq!(capability, "KeyboardDisplay");
            *self.0.lock().unwrap() = Some((header.sender().unwrap().to_owned().into(), path));
        }
    }

    struct Device(Registration);

    #[zbus::interface(name = "org.bluez.Device1")]
    impl Device {
        async fn pair(&self, #[zbus(connection)] connection: &Connection) -> zbus::fdo::Result<()> {
            let (owner, path) = self.0.lock().unwrap().clone().unwrap();
            let proxy = Proxy::new(
                connection,
                owner.as_str(),
                path.as_str(),
                "org.bluez.Agent1",
            )
            .await?;
            proxy
                .call::<_, _, ()>(
                    "RequestConfirmation",
                    &(ObjectPath::try_from(DEVICE).unwrap(), 127_638u32),
                )
                .await?;
            Ok(())
        }
    }

    #[tokio::test]
    #[ignore = "run on a private D-Bus session"]
    async fn bluetooth_pairing_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1")
        );
        let registration = Registration::default();
        let daemon = Builder::session()
            .serve_at("/org/bluez", Manager(registration.clone()))
            .serve_at(DEVICE, Device(registration.clone()))
            .name("org.bluez")
            .build()
            .await
            .unwrap();
        let client = Connection::session().await.unwrap();
        let (events, mut prompts) = mpsc::channel(2);
        let replies = Arc::new(Replies::default());
        let pair = tokio::spawn({
            let replies = replies.clone();
            let client = client.clone();
            let owner = daemon.unique_name().unwrap().to_owned();
            async move { perform_pair(&client, owner, DEVICE.into(), 1, events, replies).await }
        });
        let Some(Message::Prompt {
            operation: 1,
            revision,
            prompt: Some(Prompt::Compare(127_638)),
        }) = timeout(CALL_TIMEOUT, prompts.next()).await.unwrap()
        else {
            panic!("did not receive the expected pairing prompt");
        };
        let (agent, path) = registration.lock().unwrap().clone().unwrap();
        let attacker = Connection::session().await.unwrap();
        assert_rejected(&attacker, &agent, &path, DEVICE).await;
        assert_rejected(
            &daemon,
            &agent,
            &path,
            "/org/bluez/hci0/dev_01_02_03_04_05_07",
        )
        .await;
        assert!(!replies.respond(revision + 1, Reply::Confirm));
        assert!(!pair.is_finished());
        assert!(replies.respond(revision, Reply::Confirm));
        assert_eq!(timeout(CALL_TIMEOUT, pair).await.unwrap().unwrap(), Ok(()));
        assert!(!replies.respond(revision, Reply::Confirm));
    }

    async fn assert_rejected(
        sender: &Connection,
        owner: &OwnedUniqueName,
        path: &OwnedObjectPath,
        device: &str,
    ) {
        let proxy = Proxy::new(sender, owner.as_str(), path.as_str(), "org.bluez.Agent1")
            .await
            .unwrap();
        let request = (ObjectPath::try_from(device).unwrap(), 127_638u32);
        let call = proxy.call::<_, _, ()>("RequestConfirmation", &request);
        let error = timeout(CALL_TIMEOUT, call).await.unwrap().unwrap_err();
        assert!(
            matches!(error, zbus::Error::MethodError(name, _, _) if name.as_str() == "org.bluez.Error.Rejected")
        );
    }
}
