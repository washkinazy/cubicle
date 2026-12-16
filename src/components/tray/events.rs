use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::{Stream, StreamExt, channel::mpsc, stream::select_all};
use iced::futures::SinkExt;
use iced::stream;
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use zbus::{Connection, MatchRule, Message, MessageStream, message::Type, names::OwnedUniqueName};

use super::{ITEM, Item, ItemTarget, Tray, WATCHER, WATCHER_PATH};

const BUS: &str = "org.freedesktop.DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const SETUP_TIMEOUT: Duration = Duration::from_secs(4);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(12);
const INITIAL_ITEM_RETRY: Duration = Duration::from_millis(500);
const MAX_ITEM_RETRY: Duration = Duration::from_secs(30);
const COALESCE: Duration = Duration::from_millis(30);
const RETRY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub enum Update {
    Ready(Tray, Vec<Item>),
    Unavailable(String),
}

#[derive(Default, Debug)]
pub(super) struct Identities {
    pub watcher: Option<OwnedUniqueName>,
    pub registered: Vec<String>,
    pub items: Vec<ItemTarget>,
}

pub fn subscribe() -> impl Stream<Item = Update> {
    stream::channel(8, |mut output| async move {
        loop {
            let error = session(&mut output).await;
            if output
                .send(Update::Unavailable(error.to_string()))
                .await
                .is_err()
            {
                return;
            }
            sleep(RETRY).await;
        }
    })
}

async fn session(output: &mut mpsc::Sender<Update>) -> zbus::Error {
    let signals = match timeout(SETUP_TIMEOUT, subscribe_signals()).await {
        Ok(Ok(signals)) => signals,
        Ok(Err(err)) => return err,
        Err(_) => return zbus::Error::Failure("tray signal setup timed out".into()),
    };
    let index = Arc::new(Mutex::new(Identities::default()));
    let (dirty, changes) = watch::channel(());
    tokio::select! {
        error = drain(signals, &index, dirty) => error,
        error = refresh(output, index.clone(), changes) => error,
    }
}

async fn subscribe_signals() -> zbus::Result<Vec<MessageStream>> {
    let bus = Connection::session().await?;
    let rules = [
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS)?
            .interface(BUS)?
            .member("NameOwnerChanged")?
            .path("/org/freedesktop/DBus")?
            .build(),
        MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(WATCHER)?
            .path(WATCHER_PATH)?
            .build(),
        MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(ITEM)?
            .build(),
        MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(PROPERTIES)?
            .member("PropertiesChanged")?
            .arg(0, WATCHER)?
            .path(WATCHER_PATH)?
            .build(),
        MatchRule::builder()
            .msg_type(Type::Signal)
            .interface(PROPERTIES)?
            .member("PropertiesChanged")?
            .arg(0, ITEM)?
            .build(),
    ];
    let mut streams = Vec::new();
    for rule in rules {
        streams.push(MessageStream::for_match_rule(rule, &bus, Some(64)).await?);
    }
    Ok(streams)
}

async fn drain(
    signals: Vec<MessageStream>,
    index: &Mutex<Identities>,
    dirty: watch::Sender<()>,
) -> zbus::Error {
    let mut signals = select_all(signals);
    while let Some(signal) = signals.next().await {
        let signal = match signal {
            Ok(signal) => signal,
            Err(error) => return error,
        };
        if is_update(&signal, &index.lock().unwrap()) && dirty.send(()).is_err() {
            break;
        }
    }
    zbus::Error::Failure("tray signal stream closed".into())
}

fn is_update(message: &Message, index: &Identities) -> bool {
    let header = message.header();
    let (Some(sender), Some(path), Some(interface), Some(member)) = (
        header.sender(),
        header.path(),
        header.interface(),
        header.member(),
    ) else {
        return false;
    };
    if sender.as_str() == BUS && interface.as_str() == BUS && member.as_str() == "NameOwnerChanged"
    {
        let body = message.body();
        if body.len() > 2048 {
            return false;
        }
        let Ok((name, _, _)) = body.deserialize::<(&str, &str, &str)>() else {
            return false;
        };
        return name == WATCHER
            || index.registered.iter().any(|service| name == service)
            || index.items.iter().any(|item| name == item.owner.as_str());
    }

    if path.as_str() == WATCHER_PATH
        && index
            .watcher
            .as_ref()
            .is_some_and(|owner| owner.as_str() == sender.as_str())
    {
        return matches!(
            (interface.as_str(), member.as_str()),
            (
                WATCHER,
                "StatusNotifierItemRegistered" | "StatusNotifierItemUnregistered"
            ) | (PROPERTIES, "PropertiesChanged")
        );
    }
    let item_signal = matches!(
        (interface.as_str(), member.as_str()),
        (
            ITEM,
            "NewIcon" | "NewAttentionIcon" | "NewTitle" | "NewStatus" | "NewMenu"
        ) | (PROPERTIES, "PropertiesChanged")
    );
    item_signal
        && index.items.iter().any(|item| {
            item.owner.as_str() == sender.as_str() && item.path.as_str() == path.as_str()
        })
}

async fn refresh(
    output: &mut mpsc::Sender<Update>,
    index: Arc<Mutex<Identities>>,
    mut changes: watch::Receiver<()>,
) -> zbus::Error {
    let tray = match timeout(SETUP_TIMEOUT, Tray::connect(index)).await {
        Ok(Ok(tray)) => tray,
        Ok(Err(error)) => return error,
        Err(_) => return zbus::Error::Failure("tray connection timed out".into()),
    };
    let mut retry = INITIAL_ITEM_RETRY;
    loop {
        changes.mark_unchanged();
        // Do not restart an in-flight inventory on every icon change. Let it
        // finish, then coalesce any dirty updates for the next snapshot.
        let inventory = match timeout(REFRESH_TIMEOUT, tray.items()).await {
            Ok(Ok(inventory)) => inventory,
            Ok(Err(error)) => return error,
            Err(_) => return zbus::Error::Failure("tray inventory timed out".into()),
        };
        if output
            .send(Update::Ready(tray.clone(), inventory.items))
            .await
            .is_err()
        {
            return zbus::Error::Failure("tray consumer closed".into());
        }
        if inventory.degraded {
            tokio::select! {
                _ = sleep(retry) => {
                    retry = (retry * 2).min(MAX_ITEM_RETRY);
                    continue;
                }
                result = changes.changed() => {
                    if result.is_err() {
                        return zbus::Error::Failure("tray signal stream closed".into());
                    }
                }
            }
        } else {
            retry = INITIAL_ITEM_RETRY;
            if changes.changed().await.is_err() {
                return zbus::Error::Failure("tray signal stream closed".into());
            }
        }
        sleep(COALESCE).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon_signal(sender: &str, path: &str) -> Message {
        Message::signal(path, ITEM, "NewIcon")
            .unwrap()
            .sender(sender)
            .unwrap()
            .build(&())
            .unwrap()
    }

    #[test]
    fn icon_changes_require_current_sender_and_path() {
        let index = Identities {
            watcher: None,
            registered: Vec::new(),
            items: vec![ItemTarget {
                owner: OwnedUniqueName::try_from(":1.11").unwrap(),
                service: "org.example.Test".into(),
                path: zbus::zvariant::OwnedObjectPath::try_from("/Item").unwrap(),
            }],
        };
        assert!(is_update(&icon_signal(":1.11", "/Item"), &index));
        assert!(!is_update(&icon_signal(":1.11", "/Unrelated"), &index));
        assert!(!is_update(&icon_signal(":1.12", "/Item"), &index));
    }
}
