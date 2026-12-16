use std::time::Duration;

use futures::StreamExt;
use tokio::time::timeout;
use zbus::{Connection, OwnedObjectPath, Proxy, connection, names::UniqueName, proxy};

use crate::config::SolarCoordinates;

const SERVICE: &str = "org.freedesktop.GeoClue2";
const MANAGER: &str = "org.freedesktop.GeoClue2.Manager";
const MANAGER_PATH: &str = "/org/freedesktop/GeoClue2/Manager";
const CLIENT: &str = "org.freedesktop.GeoClue2.Client";
const LOCATION: &str = "org.freedesktop.GeoClue2.Location";
const DESKTOP_ID: &str = "io.github.washkinazy.cubicle";
const CITY_ACCURACY: u32 = 4;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) async fn locate() -> Option<SolarCoordinates> {
    timeout(LOOKUP_TIMEOUT, async {
        // GeoClue releases the client when this dedicated connection closes.
        // Bound zbus signal-match cleanup too, since it may outlive cancellation.
        let bus = connection::Builder::system()
            .method_timeout(LOOKUP_TIMEOUT)
            .build()
            .await
            .ok()?;
        let coordinates = locate_on(&bus).await;
        let _ = bus.close().await;
        coordinates
    })
    .await
    .ok()
    .flatten()
}

pub(super) async fn locate_on(bus: &Connection) -> Option<SolarCoordinates> {
    let manager = Proxy::new(bus, SERVICE, MANAGER_PATH, MANAGER).await.ok()?;
    let reply = manager.call_method("GetClient", &()).await.ok()?;
    let path: OwnedObjectPath = reply.body().deserialize().ok()?;
    // The call activates GeoClue if needed. Pin its reply sender so a new
    // service instance cannot be mistaken for the owner of these object paths.
    let owner = reply.header().sender()?.to_owned();
    let client: Proxy<'_> = proxy::Builder::new(bus)
        .destination(owner.clone())
        .path(path)
        .interface(CLIENT)
        .cache_properties(proxy::CacheProperties::No)
        .build()
        .await
        .ok()?;
    client.set_property("DesktopId", DESKTOP_ID).await.ok()?;
    client
        .set_property("RequestedAccuracyLevel", CITY_ACCURACY)
        .await
        .ok()?;

    // Start may produce the first fix before replying, so install the match first.
    let mut updates = client.receive_signal("LocationUpdated").await.ok()?;
    client.call::<_, _, ()>("Start", &()).await.ok()?;
    if let Ok(path) = client.get_property::<OwnedObjectPath>("Location").await
        && let Some(coordinates) = read_location(bus, &owner, path).await
    {
        return Some(coordinates);
    }

    while let Some(update) = updates.next().await {
        if let Ok((_, path)) = update
            .body()
            .deserialize::<(OwnedObjectPath, OwnedObjectPath)>()
            && let Some(coordinates) = read_location(bus, &owner, path).await
        {
            return Some(coordinates);
        }
    }
    None
}

async fn read_location(
    bus: &Connection,
    owner: &UniqueName<'_>,
    path: OwnedObjectPath,
) -> Option<SolarCoordinates> {
    if path.as_str() == "/" {
        return None;
    }
    let location: Proxy<'_> = proxy::Builder::new(bus)
        .destination(owner.clone())
        .path(path)
        .interface(LOCATION)
        .cache_properties(proxy::CacheProperties::No)
        .build()
        .await
        .ok()?;
    let (latitude, longitude) = tokio::try_join!(
        location.get_property::<f64>("Latitude"),
        location.get_property::<f64>("Longitude")
    )
    .ok()?;
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return None;
    }
    Some(SolarCoordinates {
        latitude,
        longitude,
    })
}

#[cfg(test)]
mod tests {
    use zbus::{fdo, object_server::SignalEmitter};

    use super::*;

    const CLIENT_PATH: &str = "/org/freedesktop/GeoClue2/Client/1";
    const INVALID_FIX: &str = "/org/freedesktop/GeoClue2/Location/1";
    const CITY_FIX: &str = "/org/freedesktop/GeoClue2/Location/2";
    const CITY: SolarCoordinates = SolarCoordinates {
        latitude: 45.0,
        longitude: -90.0,
    };

    struct ManagerFixture;

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Manager")]
    impl ManagerFixture {
        fn get_client(&self) -> OwnedObjectPath {
            CLIENT_PATH.try_into().unwrap()
        }
    }

    #[derive(Clone, Copy)]
    enum StartReply {
        Signal,
        CurrentProperty,
        Denied,
    }

    struct ClientFixture {
        desktop_id: String,
        requested_accuracy_level: u32,
        start_reply: StartReply,
    }

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Client")]
    impl ClientFixture {
        #[zbus(property)]
        fn desktop_id(&self) -> &str {
            &self.desktop_id
        }

        #[zbus(property)]
        fn set_desktop_id(&mut self, value: String) {
            self.desktop_id = value;
        }

        #[zbus(property)]
        fn requested_accuracy_level(&self) -> u32 {
            self.requested_accuracy_level
        }

        #[zbus(property)]
        fn set_requested_accuracy_level(&mut self, value: u32) {
            self.requested_accuracy_level = value;
        }

        #[zbus(property)]
        fn location(&self) -> OwnedObjectPath {
            match self.start_reply {
                StartReply::CurrentProperty => CITY_FIX,
                _ => "/",
            }
            .try_into()
            .unwrap()
        }

        #[zbus(signal)]
        async fn location_updated(
            emitter: &SignalEmitter<'_>,
            old: OwnedObjectPath,
            new: OwnedObjectPath,
        ) -> zbus::Result<()>;

        async fn start(
            &self,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        ) -> fdo::Result<()> {
            if self.desktop_id != "io.github.washkinazy.cubicle"
                || self.requested_accuracy_level != 4
            {
                return Err(fdo::Error::InvalidArgs(
                    "expected the Cubicle desktop ID and city accuracy".into(),
                ));
            }

            match self.start_reply {
                StartReply::Signal => {
                    // Send both fixes before answering Start. The property stays
                    // unset, so only a preinstalled signal match can find them.
                    Self::location_updated(
                        &emitter,
                        "/".try_into().unwrap(),
                        INVALID_FIX.try_into().unwrap(),
                    )
                    .await?;
                    Self::location_updated(
                        &emitter,
                        INVALID_FIX.try_into().unwrap(),
                        CITY_FIX.try_into().unwrap(),
                    )
                    .await?;
                    Ok(())
                }
                StartReply::CurrentProperty => Ok(()),
                StartReply::Denied => Err(fdo::Error::AccessDenied("fixture denial".into())),
            }
        }
    }

    struct LocationFixture(SolarCoordinates);

    #[zbus::interface(name = "org.freedesktop.GeoClue2.Location")]
    impl LocationFixture {
        #[zbus(property)]
        fn latitude(&self) -> f64 {
            self.0.latitude
        }

        #[zbus(property)]
        fn longitude(&self) -> f64 {
            self.0.longitude
        }
    }

    #[tokio::test]
    #[ignore = "run on a private D-Bus session"]
    async fn geoclue_location_round_trip() {
        assert_eq!(
            std::env::var("CUBICLE_TEST_PRIVATE_BUS").as_deref(),
            Ok("1")
        );
        let provider = connection::Builder::session()
            .name(SERVICE)
            .serve_at(MANAGER_PATH, ManagerFixture)
            .serve_at(
                CLIENT_PATH,
                ClientFixture {
                    desktop_id: String::new(),
                    requested_accuracy_level: 0,
                    start_reply: StartReply::Signal,
                },
            )
            .serve_at(
                INVALID_FIX,
                LocationFixture(SolarCoordinates {
                    latitude: f64::NAN,
                    longitude: 0.0,
                }),
            )
            .serve_at(CITY_FIX, LocationFixture(CITY))
            .build()
            .await
            .unwrap();
        let fixture = provider
            .object_server()
            .interface::<_, ClientFixture>(CLIENT_PATH)
            .await
            .unwrap();

        for (start_reply, expected) in [
            (StartReply::Signal, Some(CITY)),
            (StartReply::CurrentProperty, Some(CITY)),
            (StartReply::Denied, None),
        ] {
            {
                let mut client = fixture.get_mut().await;
                client.start_reply = start_reply;
                client.desktop_id.clear();
                client.requested_accuracy_level = 0;
            }
            let caller = Connection::session().await.unwrap();
            assert_eq!(
                timeout(Duration::from_secs(5), locate_on(&caller))
                    .await
                    .expect("GeoClue lookup must finish"),
                expected
            );
            caller.close().await.unwrap();
        }
    }
}
