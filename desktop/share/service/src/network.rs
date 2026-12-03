//! What kind of network this computer is on, from NetworkManager.

use tracing::debug;
use zbus::zvariant::OwnedObjectPath;

const NM: &str = "org.freedesktop.NetworkManager";
/// The access point needs a password (WEP or better)
const AP_FLAGS_PRIVACY: u32 = 0x1;

/// Whether any active Wi-Fi connection has no password: anyone nearby can
/// read plain traffic on it. False when it can't tell (no NetworkManager).
pub async fn on_open_wifi(system: &zbus::Connection) -> bool {
    match open_wifi(system).await {
        Ok(open) => open,
        Err(err) => {
            debug!("couldn't ask NetworkManager about the Wi-Fi: {err}");
            false
        }
    }
}

async fn open_wifi(system: &zbus::Connection) -> zbus::Result<bool> {
    let manager = zbus::Proxy::new(system, NM, "/org/freedesktop/NetworkManager", NM).await?;
    let active: Vec<OwnedObjectPath> = manager.get_property("ActiveConnections").await?;
    for connection in active {
        let connection =
            zbus::Proxy::new(system, NM, connection, "org.freedesktop.NetworkManager.Connection.Active").await?;
        let kind: String = connection.get_property("Type").await?;
        if kind != "802-11-wireless" {
            continue;
        }
        let access_point: OwnedObjectPath = connection.get_property("SpecificObject").await?;
        if access_point.as_str() == "/" {
            continue;
        }
        let access_point =
            zbus::Proxy::new(system, NM, access_point, "org.freedesktop.NetworkManager.AccessPoint").await?;
        let flags: u32 = access_point.get_property("Flags").await?;
        let wpa: u32 = access_point.get_property("WpaFlags").await?;
        let rsn: u32 = access_point.get_property("RsnFlags").await?;
        if is_open(flags, wpa, rsn) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// No privacy flag and no WPA or RSN key management: a Wi-Fi without a
/// password. (An "Enhanced Open" network has RSN flags, so it isn't.)
fn is_open(flags: u32, wpa: u32, rsn: u32) -> bool {
    flags & AP_FLAGS_PRIVACY == 0 && wpa == 0 && rsn == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_networks_are_told_apart() {
        assert!(is_open(0, 0, 0));
        // WPA2 personal: privacy, and RSN pairwise CCMP + PSK
        assert!(!is_open(1, 0, 0x188));
        // WEP: privacy only
        assert!(!is_open(1, 0, 0));
        // Enhanced Open: RSN with OWE key management, no privacy flag
        assert!(!is_open(0, 0, 0x800));
    }
}
