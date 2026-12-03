//! Whether this computer's network is safe for the QR page, from NetworkManager.
//!
//! The QR page is plain web traffic protected by the key in its address. On a
//! Wi-Fi without a password anyone nearby can read both, so the page runs only
//! on wired networks and Wi-Fi with a password, and stays off when that can't
//! be told.

use std::collections::HashMap;
use std::time::Duration;

use tracing::debug;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const SAVED: &str = "org.freedesktop.NetworkManager.Settings.Connection";
/// The access point needs a password (WEP or better)
const AP_FLAGS_PRIVACY: u32 = 0x1;
/// Connections come and go while the network changes: ask again once
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(500);
/// A NetworkManager that doesn't answer within this long counts as no answer
const ANSWER_WITHIN: Duration = Duration::from_secs(2);

type Settings = HashMap<String, HashMap<String, OwnedValue>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    /// Wired, Wi-Fi with a password, or no network at all
    Safe,
    /// A Wi-Fi without a password is active
    OpenWifi,
    /// NetworkManager couldn't be asked
    Unknown,
}

pub async fn check(system: Option<&zbus::Connection>) -> Network {
    let Some(system) = system else { return Network::Unknown };
    let ask = || async {
        match tokio::time::timeout(ANSWER_WITHIN, open_wifi(system)).await {
            Ok(answer) => answer,
            Err(_) => Err(zbus::Error::Failure("no answer".into())),
        }
    };
    let mut answer = ask().await;
    if answer.is_err() {
        tokio::time::sleep(ASK_AGAIN_AFTER).await;
        answer = ask().await;
    }
    match answer {
        Ok(true) => Network::OpenWifi,
        Ok(false) => Network::Safe,
        Err(err) => {
            debug!("couldn't ask NetworkManager about the network: {err}");
            Network::Unknown
        }
    }
}

async fn proxy<'a>(
    system: &zbus::Connection,
    path: impl Into<ObjectPath<'a>>,
    interface: &'a str,
) -> zbus::Result<zbus::Proxy<'a>> {
    zbus::proxy::Builder::new(system)
        .destination(NM)?
        .path(path.into())?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

async fn open_wifi(system: &zbus::Connection) -> zbus::Result<bool> {
    let manager = proxy(system, ObjectPath::from_static_str_unchecked(NM_PATH), NM).await?;
    let active: Vec<OwnedObjectPath> = manager.get_property("ActiveConnections").await?;
    for path in active {
        let connection = proxy(system, path, ACTIVE).await?;
        let kind: String = connection.get_property("Type").await?;
        if kind != "802-11-wireless" {
            continue;
        }
        // How the connection is set up (this also covers the computer's own hotspot)
        let saved: OwnedObjectPath = connection.get_property("Connection").await?;
        let settings: Settings = proxy(system, saved, SAVED).await?.call("GetSettings", &()).await?;
        if !has_password(&settings) {
            return Ok(true);
        }
        // What the access point says about itself
        let access_point: OwnedObjectPath = connection.get_property("SpecificObject").await?;
        if access_point.as_str() == "/" {
            continue;
        }
        let access_point = proxy(system, access_point, ACCESS_POINT).await?;
        let flags: u32 = access_point.get_property("Flags").await?;
        let wpa: u32 = access_point.get_property("WpaFlags").await?;
        let rsn: u32 = access_point.get_property("RsnFlags").await?;
        if is_open(flags, wpa, rsn) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A saved Wi-Fi with a key management other than "none". No security
/// section means no password; "none" is also old WEP, which is no better.
/// "owe" (Enhanced Open) encrypts, so it counts.
fn has_password(settings: &Settings) -> bool {
    let key_mgmt = settings.get("802-11-wireless-security").and_then(|security| security.get("key-mgmt"));
    match key_mgmt.map(|value| &**value) {
        Some(Value::Str(key_mgmt)) => !key_mgmt.is_empty() && key_mgmt.as_str() != "none",
        _ => false,
    }
}

/// No privacy flag and no WPA or RSN key management: an access point without
/// a password. (An Enhanced Open one has RSN flags, so it isn't.)
fn is_open(flags: u32, wpa: u32, rsn: u32) -> bool {
    flags & AP_FLAGS_PRIVACY == 0 && wpa == 0 && rsn == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_access_points_are_told_apart() {
        assert!(is_open(0, 0, 0));
        // WPA2 personal: privacy, and RSN pairwise CCMP + PSK
        assert!(!is_open(1, 0, 0x188));
        // WEP: privacy only
        assert!(!is_open(1, 0, 0));
        // Enhanced Open: RSN with OWE key management, no privacy flag
        assert!(!is_open(0, 0, 0x800));
    }

    // ---- A stand-in NetworkManager, served to us over a socket pair ----

    struct Manager {
        active: Vec<OwnedObjectPath>,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager")]
    impl Manager {
        #[zbus(property, name = "ActiveConnections")]
        fn active_connections(&self) -> Vec<OwnedObjectPath> {
            self.active.clone()
        }
    }

    struct Active {
        kind: &'static str,
        saved: &'static str,
        access_point: &'static str,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
    impl Active {
        #[zbus(property, name = "Type")]
        fn kind(&self) -> String {
            self.kind.to_owned()
        }

        #[zbus(property, name = "Connection")]
        fn connection(&self) -> OwnedObjectPath {
            ObjectPath::from_static_str_unchecked(self.saved).into()
        }

        #[zbus(property, name = "SpecificObject")]
        fn specific_object(&self) -> OwnedObjectPath {
            ObjectPath::from_static_str_unchecked(self.access_point).into()
        }
    }

    struct Saved {
        key_mgmt: Option<&'static str>,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
    impl Saved {
        fn get_settings(&self) -> Settings {
            let mut settings = Settings::new();
            let mut wifi = HashMap::new();
            wifi.insert("mode".to_owned(), OwnedValue::try_from(Value::from("infrastructure")).unwrap());
            settings.insert("802-11-wireless".to_owned(), wifi);
            if let Some(key_mgmt) = self.key_mgmt {
                let mut security = HashMap::new();
                security.insert("key-mgmt".to_owned(), OwnedValue::try_from(Value::from(key_mgmt)).unwrap());
                settings.insert("802-11-wireless-security".to_owned(), security);
            }
            settings
        }
    }

    struct AccessPoint {
        flags: u32,
        wpa: u32,
        rsn: u32,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
    impl AccessPoint {
        #[zbus(property, name = "Flags")]
        fn flags(&self) -> u32 {
            self.flags
        }

        #[zbus(property, name = "WpaFlags")]
        fn wpa_flags(&self) -> u32 {
            self.wpa
        }

        #[zbus(property, name = "RsnFlags")]
        fn rsn_flags(&self) -> u32 {
            self.rsn
        }
    }

    /// One active connection of `kind`, saved with `key_mgmt`, on an access
    /// point with these flags. Returns (stand-in, our side).
    async fn network(
        kind: &'static str,
        key_mgmt: Option<&'static str>,
        (flags, wpa, rsn): (u32, u32, u32),
    ) -> (zbus::Connection, zbus::Connection) {
        let active = "/org/freedesktop/NetworkManager/ActiveConnection/1";
        let saved = "/org/freedesktop/NetworkManager/Settings/1";
        let access_point = if kind == "802-11-wireless" { "/org/freedesktop/NetworkManager/AccessPoint/1" } else { "/" };
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let stand_in = zbus::connection::Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at(NM_PATH, Manager { active: vec![ObjectPath::from_static_str_unchecked(active).into()] })
            .unwrap()
            .serve_at(active, Active { kind, saved, access_point })
            .unwrap()
            .serve_at(saved, Saved { key_mgmt })
            .unwrap()
            .serve_at("/org/freedesktop/NetworkManager/AccessPoint/1", AccessPoint { flags, wpa, rsn })
            .unwrap()
            .build();
        let us = zbus::connection::Builder::unix_stream(ours).p2p().build();
        let (stand_in, us) = tokio::try_join!(stand_in, us).unwrap();
        (stand_in, us)
    }

    #[tokio::test]
    async fn wired_is_safe() {
        let (_nm, us) = network("802-3-ethernet", None, (0, 0, 0)).await;
        assert_eq!(check(Some(&us)).await, Network::Safe);
    }

    #[tokio::test]
    async fn wifi_with_a_password_is_safe() {
        let (_nm, us) = network("802-11-wireless", Some("wpa-psk"), (1, 0, 0x188)).await;
        assert_eq!(check(Some(&us)).await, Network::Safe);
        let (_nm, us) = network("802-11-wireless", Some("sae"), (1, 0, 0x400)).await;
        assert_eq!(check(Some(&us)).await, Network::Safe);
    }

    #[tokio::test]
    async fn enhanced_open_is_safe() {
        let (_nm, us) = network("802-11-wireless", Some("owe"), (0, 0, 0x800)).await;
        assert_eq!(check(Some(&us)).await, Network::Safe);
    }

    #[tokio::test]
    async fn wifi_without_a_password_is_open() {
        let (_nm, us) = network("802-11-wireless", None, (0, 0, 0)).await;
        assert_eq!(check(Some(&us)).await, Network::OpenWifi);
        let (_nm, us) = network("802-11-wireless", Some("none"), (0, 0, 0)).await;
        assert_eq!(check(Some(&us)).await, Network::OpenWifi);
    }

    #[tokio::test]
    async fn either_side_saying_open_is_enough() {
        // Saved without a password, whatever the access point says
        let (_nm, us) = network("802-11-wireless", None, (1, 0, 0x188)).await;
        assert_eq!(check(Some(&us)).await, Network::OpenWifi);
        // Saved with one, but the access point now has none
        let (_nm, us) = network("802-11-wireless", Some("wpa-psk"), (0, 0, 0)).await;
        assert_eq!(check(Some(&us)).await, Network::OpenWifi);
        // Old WEP
        let (_nm, us) = network("802-11-wireless", Some("none"), (1, 0, 0)).await;
        assert_eq!(check(Some(&us)).await, Network::OpenWifi);
    }

    /// Our side of a connection to something that isn't NetworkManager: it
    /// answers "no such object" when `answers`, and nothing at all otherwise
    async fn not_network_manager(answers: bool) -> (zbus::Connection, zbus::Connection) {
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let mut other = zbus::connection::Builder::unix_stream(theirs).server(zbus::Guid::generate()).unwrap().p2p();
        if answers {
            other = other.serve_at("/somewhere/else", AccessPoint { flags: 0, wpa: 0, rsn: 0 }).unwrap();
        }
        let us = zbus::connection::Builder::unix_stream(ours).p2p().build();
        tokio::try_join!(other.build(), us).unwrap()
    }

    #[tokio::test]
    async fn no_network_manager_is_unknown() {
        assert_eq!(check(None).await, Network::Unknown);
        let (_other, us) = not_network_manager(true).await;
        assert_eq!(check(Some(&us)).await, Network::Unknown);
    }

    #[tokio::test]
    async fn a_silent_network_manager_is_unknown() {
        let (_other, us) = not_network_manager(false).await;
        let started = std::time::Instant::now();
        assert_eq!(check(Some(&us)).await, Network::Unknown);
        assert!(started.elapsed() < ANSWER_WITHIN * 2 + ASK_AGAIN_AFTER + Duration::from_secs(1));
    }
}
