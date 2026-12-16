use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};

use futures::{StreamExt, stream};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use zbus::{
    Connection, MatchRule, Message, MessageStream,
    connection::Builder,
    fdo::DBusProxy,
    message::Type,
    names::{BusName, OwnedUniqueName},
    zvariant::OwnedValue,
};

use super::{Activity, QUERY_TIMEOUT, report_health};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PLAYER_NAME: &str = "org.mpris.MediaPlayer2";
const PLAYER_PREFIX: &str = "org.mpris.MediaPlayer2.";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const MAX_PLAYERS: usize = 32;
const MAX_SIGNAL_BYTES: usize = 64 * 1024;
const MAX_NAMES_BYTES: usize = 128 * 1024;
const RETRY: Duration = Duration::from_secs(2);
const COALESCE: Duration = Duration::from_millis(30);

pub(super) async fn observe(updates: &watch::Sender<Activity>) {
    let mut health = None;
    loop {
        tokio::select! {
            _ = updates.closed() => return,
            _ = session(updates, &mut health) => {}
        }
        publish(updates, &mut health, None);
        tokio::select! {
            _ = updates.closed() => return,
            _ = sleep(RETRY) => {}
        }
    }
}

async fn session(updates: &watch::Sender<Activity>, health: &mut Option<bool>) -> zbus::Result<()> {
    let (rpc, signals) = timeout(QUERY_TIMEOUT, connect())
        .await
        .map_err(|_| zbus::Error::Failure("MPRIS bus connection timed out".into()))??;
    let (changed, mut changes) = watch::channel(());
    let players = Mutex::new(HashSet::new());
    tokio::select! {
        _ = drain(signals, &players, changed) => Ok(()),
        _ = refresh(&rpc, &players, &mut changes, updates, health) => Ok(()),
    }
}

async fn connect() -> zbus::Result<(Connection, [MessageStream; 2])> {
    let signal_bus = Connection::session().await?;
    let owners = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(BUS)?
        .path(BUS_PATH)?
        .interface(BUS)?
        .member("NameOwnerChanged")?
        .arg0ns(PLAYER_NAME)?
        .build();
    let properties = MatchRule::builder()
        .msg_type(Type::Signal)
        .path(PLAYER_PATH)?
        .interface(PROPERTIES)?
        .member("PropertiesChanged")?
        .arg(0, PLAYER)?
        .build();
    let owners = MessageStream::for_match_rule(owners, &signal_bus, Some(64)).await?;
    let properties = MessageStream::for_match_rule(properties, &signal_bus, Some(64)).await?;
    let rpc = Builder::session()?
        .method_timeout(QUERY_TIMEOUT)
        .build()
        .await?;
    Ok((rpc, [owners, properties]))
}

async fn drain(
    [mut owners, mut properties]: [MessageStream; 2],
    players: &Mutex<HashSet<OwnedUniqueName>>,
    changes: watch::Sender<()>,
) {
    loop {
        let changed = tokio::select! {
            biased;
            pair = owners.next() => match pair {
                Some(Ok(message)) => {
                    if let Ok((_, previous, _)) = message.body().deserialize::<(&str, &str, &str)>()
                        && !previous.is_empty()
                    {
                        players.lock().unwrap().retain(|owner| owner.as_str() != previous);
                    }
                    true
                },
                _ => return,
            },
            pair = properties.next() => match pair {
                Some(Ok(message)) => {
                    let header = message.header();
                    header.sender().is_some_and(|sender| {
                        players.lock().unwrap().iter().any(|owner| owner.as_str() == sender.as_str())
                    }) && playback_changed(&message)
                },
                _ => return,
            },
        };
        if changed && changes.send(()).is_err() {
            return;
        }
    }
}

fn playback_changed(message: &Message) -> bool {
    let body = message.body();
    if body.len() > MAX_SIGNAL_BYTES {
        // It could include PlaybackStatus. Use the bounded Get call instead.
        return true;
    }
    body.deserialize::<(&str, HashMap<&str, OwnedValue>, Vec<&str>)>()
        .map(|(interface, changed, invalidated)| {
            interface == PLAYER
                && (changed.contains_key("PlaybackStatus")
                    || invalidated.contains(&"PlaybackStatus"))
        })
        .unwrap_or(true)
}

async fn refresh(
    rpc: &Connection,
    players: &Mutex<HashSet<OwnedUniqueName>>,
    changes: &mut watch::Receiver<()>,
    updates: &watch::Sender<Activity>,
    health: &mut Option<bool>,
) {
    loop {
        // The drainer coalesces property and name changes. A superseded
        // refresh must never publish the result from an older generation.
        changes.mark_unchanged();
        let current = tokio::select! {
            biased;
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                set_media(updates, None);
                sleep(COALESCE).await;
                continue;
            }
            current = timeout(QUERY_TIMEOUT, snapshot(rpc, players)) => current.ok().flatten(),
        };
        if changes.has_changed().unwrap_or(true) {
            set_media(updates, None);
            sleep(COALESCE).await;
            continue;
        }
        publish(updates, health, current);
        if current.is_none() {
            tokio::select! {
                _ = sleep(RETRY) => {}
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        } else {
            if changes.changed().await.is_err() {
                return;
            }
            // Until the new state is confirmed the dependent idle rules must
            // stay paused. This is a normal transition, not observer failure.
            set_media(updates, None);
        }
    }
}

fn publish(updates: &watch::Sender<Activity>, health: &mut Option<bool>, current: Option<bool>) {
    report_health("MPRIS", health, current.is_some());
    set_media(updates, current);
}

fn set_media(updates: &watch::Sender<Activity>, current: Option<bool>) {
    updates.send_if_modified(|activity| {
        let changed = activity.media != current;
        activity.media = current;
        changed
    });
}

async fn snapshot(bus: &Connection, players: &Mutex<HashSet<OwnedUniqueName>>) -> Option<bool> {
    let dbus = DBusProxy::new(bus).await.ok()?;
    let reply = bus
        .call_method(Some(BUS), BUS_PATH, Some(BUS), "ListNames", &())
        .await
        .ok()?;
    let body = reply.body();
    if body.len() > MAX_NAMES_BYTES {
        return None;
    }
    let names: Vec<String> = body.deserialize().ok()?;
    let names: Vec<_> = names
        .into_iter()
        .filter(|name| name.starts_with(PLAYER_PREFIX))
        .take(MAX_PLAYERS + 1)
        .collect();
    if names.len() > MAX_PLAYERS {
        return None;
    }

    let name_count = names.len();
    let owners: Vec<_> = stream::iter(names)
        .map(|name| {
            let dbus = &dbus;
            async move {
                dbus.get_name_owner(BusName::try_from(name.as_str()).ok()?)
                    .await
                    .ok()
            }
        })
        .buffer_unordered(8)
        .filter_map(|owner| async { owner })
        .collect()
        .await;
    // Authenticate incoming signals as soon as the owners are known. Status
    // is fetched afterward, covering signals received before this install.
    // The name stream was already subscribed, so it invalidates a snapshot
    // if any owner changes while these two phases are in flight.
    *players.lock().unwrap() = owners.iter().cloned().collect();
    let mut all_known = owners.len() == name_count;
    let mut results = stream::iter(owners)
        .map(|owner| async move { playback_status(bus, owner.as_str()).await })
        .buffer_unordered(8);
    while let Some(result) = results.next().await {
        match result {
            Some(true) => return Some(true),
            Some(false) => {}
            None => all_known = false,
        }
    }
    all_known.then_some(false)
}

async fn playback_status(bus: &Connection, owner: &str) -> Option<bool> {
    let response = bus
        .call_method(
            Some(owner),
            PLAYER_PATH,
            Some(PROPERTIES),
            "Get",
            &(PLAYER, "PlaybackStatus"),
        )
        .await
        .ok()?;
    let body = response.body();
    if body.len() > 1024 {
        return None;
    }
    let value: OwnedValue = body.deserialize().ok()?;
    match String::try_from(value).ok()?.as_str() {
        "Playing" => Some(true),
        "Paused" | "Stopped" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;
    use zbus::zvariant::Value;

    fn status_signal(changed: HashMap<&str, Value<'_>>, invalidated: Vec<&str>) -> Message {
        Message::signal(PLAYER_PATH, PROPERTIES, "PropertiesChanged")
            .unwrap()
            .build(&(PLAYER, changed, invalidated))
            .unwrap()
    }

    #[test]
    fn only_playback_status_changes_require_an_inventory() {
        assert!(playback_changed(&status_signal(
            HashMap::from([("PlaybackStatus", Value::from("Playing"))]),
            vec![],
        )));
        assert!(playback_changed(&status_signal(
            HashMap::new(),
            vec!["PlaybackStatus"]
        )));
        assert!(!playback_changed(&status_signal(
            HashMap::from([("Position", Value::from(42_i64))]),
            vec![],
        )));
    }

    struct TestPlayer(Arc<AtomicUsize>);

    #[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
    impl TestPlayer {
        #[zbus(property)]
        fn playback_status(&self) -> &str {
            match self.0.load(Ordering::Relaxed) {
                0 => "Stopped",
                1 => "Paused",
                2 => "Playing",
                _ => "Unrecognized status",
            }
        }
    }

    async fn test_player(name: &str, status: Arc<AtomicUsize>) -> Connection {
        Builder::session()
            .unwrap()
            .serve_at(PLAYER_PATH, TestPlayer(status))
            .unwrap()
            .name(name)
            .unwrap()
            .build()
            .await
            .unwrap()
    }

    async fn wait_media(activity: &mut watch::Receiver<Activity>, expected: Option<bool>) {
        let _ = timeout(
            Duration::from_secs(8),
            activity.wait_for(|activity| activity.media == expected),
        )
        .await
        .expect("timed out waiting for MPRIS activity")
        .expect("MPRIS observer stopped");
    }

    async fn signal_playback(
        player: &Connection,
        changed: HashMap<&str, Value<'_>>,
        invalidated: Vec<&str>,
    ) {
        player
            .emit_signal(
                None::<&str>,
                PLAYER_PATH,
                PROPERTIES,
                "PropertiesChanged",
                &(PLAYER, changed, invalidated),
            )
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "run on a private D-Bus session"]
    async fn mpris_signal_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1")
        );
        let primary_status = Arc::new(AtomicUsize::new(2));
        let primary = test_player(
            "org.mpris.MediaPlayer2.CubiclePrimary",
            primary_status.clone(),
        )
        .await;
        let (activity_tx, mut activity) = watch::channel(Activity::default());
        let observer = tokio::spawn(async move { observe(&activity_tx).await });

        // The initial inventory finds an owner present before signal subscription.
        wait_media(&mut activity, Some(true)).await;
        primary_status.store(1, Ordering::Relaxed);
        signal_playback(
            &primary,
            HashMap::from([("PlaybackStatus", Value::from("Paused"))]),
            vec![],
        )
        .await;
        wait_media(&mut activity, Some(false)).await;

        // A peer without an MPRIS name cannot invalidate a known state.
        let forger = Connection::session().await.unwrap();
        primary_status.store(2, Ordering::Relaxed);
        signal_playback(&forger, HashMap::new(), vec!["PlaybackStatus"]).await;
        assert!(
            timeout(Duration::from_millis(200), activity.changed())
                .await
                .is_err(),
            "unowned sender invalidated the MPRIS state",
        );
        assert_eq!(activity.borrow().media, Some(false));
        primary_status.store(1, Ordering::Relaxed);
        forger.close().await.unwrap();

        // A newly owned player becomes visible without polling a healthy bus.
        let second_status = Arc::new(AtomicUsize::new(2));
        let second = test_player(
            "org.mpris.MediaPlayer2.CubicleSecond",
            second_status.clone(),
        )
        .await;
        wait_media(&mut activity, Some(true)).await;
        second.close().await.unwrap();
        wait_media(&mut activity, Some(false)).await;

        // Invalidation causes another bounded Get, including unknown-state recovery.
        primary_status.store(3, Ordering::Relaxed);
        signal_playback(&primary, HashMap::new(), vec!["PlaybackStatus"]).await;
        wait_media(&mut activity, None).await;
        primary_status.store(0, Ordering::Relaxed);
        signal_playback(&primary, HashMap::new(), vec!["PlaybackStatus"]).await;
        wait_media(&mut activity, Some(false)).await;
        primary.close().await.unwrap();
        observer.abort();
    }
}
