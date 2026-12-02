//! Making the library's Bluetooth receiver work on Bluetooth 4 chips, such as
//! the test laptop's (found 2026-11-29 with the owner's phone).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use tracing::{debug, info};
use zbus::names::OwnedInterfaceName;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

/// The longest advertisement a Bluetooth 4 chip can send
const LEGACY_ADVERT_MAX: u32 = 31;
/// How long a phone may hold an idle link open (no Bluetooth session on it,
/// nothing being transferred) before we close it
const LINGERING_LINK: Duration = Duration::from_secs(15);
/// The same, for a link with a Bluetooth session still open on it but no
/// transfer: a phone left one open for twenty minutes after sharing, and this
/// computer stayed off the air, so no phone could see it.
const LINGERING_SESSION: Duration = Duration::from_secs(45);

/// BlueZ's object tree: object path -> interface -> property -> value
type BluezObjects = HashMap<OwnedObjectPath, HashMap<OwnedInterfaceName, HashMap<String, OwnedValue>>>;

#[zbus::proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait BluezDevice {
    fn disconnect(&self) -> zbus::Result<()>;
}

/// Picks the Bluetooth receiver's advertising layout, which rqs_lib reads
/// from `PACKET_BLE_ADVERT` when it starts. Its default puts the full 62-byte
/// sharing advertisement on the air as a Bluetooth 5 extended
/// advertisement, plus a short header that says so. A Bluetooth 4 chip sends
/// at most 31 bytes: the full one never registers, yet the header still tells
/// phones it's on the air, so a phone never reads our details and lists the
/// computer greyed out as "Screen off". On such a chip (or when we can't tell),
/// advertise the header alone: phones then connect and read the details over
/// Bluetooth, which works on every chip.
///
/// Returns whether it chose the header alone. Must run while this is the only
/// thread, because changing the environment is only sound then.
pub fn use_short_adverts() -> bool {
    if std::env::var_os("PACKET_BLE_ADVERT").is_some() {
        return false; // chosen by hand
    }
    // Prints e.g. `a{sv} 2 "MaxAdvLen" y 31 "MaxScnRspLen" y 31`
    let max_len = std::process::Command::new("busctl")
        .args([
            "get-property",
            "org.bluez",
            "/org/bluez/hci0",
            "org.bluez.LEAdvertisingManager1",
            "SupportedCapabilities",
        ])
        .output()
        .ok()
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            let words: Vec<&str> = text.split_whitespace().collect();
            let at = words.iter().position(|word| *word == "\"MaxAdvLen\"")?;
            words.get(at + 2)?.parse::<u32>().ok()
        });
    if max_len.is_some_and(|len| len > LEGACY_ADVERT_MAX) {
        return false;
    }
    // SAFETY: called first thing in main, before any other thread exists
    unsafe { std::env::set_var("PACKET_BLE_ADVERT", "header") };
    true
}

/// A phone that connects to read our details over Bluetooth can keep the link
/// open afterwards, and a Bluetooth 4 chip can't advertise while a phone is
/// connected to it: we'd vanish from every phone, that one too, until it let
/// go (the library's own re-advertising waits for that). So while nothing is
/// being transferred, close links that unpaired phones opened to us once
/// they've been idle a few seconds; a phone reconnects by itself when someone
/// taps this computer. Paired devices (headphones, keyboards) and links this
/// computer opened are left alone.
///
/// This used to wait until nothing at all was advertised, but the search for
/// devices to send to is an advertisement too: while it ran, a lingering link kept
/// our receiver advertisement off the air and phones couldn't find us. And
/// "idle" means no Bluetooth session open on any link (the library counts
/// them): a phone reuses the link it read our details on when someone taps
/// this computer, and closing it by age alone cut a transfer off mid-handshake.
#[derive(Default)]
pub struct LinkKeeper {
    /// Links seen blocking advertising, and since when
    lingering: HashMap<OwnedObjectPath, Instant>,
}

impl LinkKeeper {
    /// `transferring`: something is being asked about or moving.
    /// `sessions_open`: a Bluetooth session is open on some link; a phone
    /// reuses it when someone taps this computer, so it gets longer.
    pub async fn check(&mut self, system: &zbus::Connection, transferring: bool, sessions_open: bool) {
        if let Err(err) = self.try_check(system, transferring, sessions_open).await {
            debug!("couldn't check Bluetooth links: {err}");
        }
    }

    async fn try_check(
        &mut self,
        system: &zbus::Connection,
        transferring: bool,
        sessions_open: bool,
    ) -> zbus::Result<()> {
        if transferring {
            self.lingering.clear();
            return Ok(());
        }
        let objects: BluezObjects = zbus::fdo::ObjectManagerProxy::builder(system)
            .destination("org.bluez")?
            .path("/")?
            .build()
            .await?
            .get_managed_objects()
            .await?;

        let now = Instant::now();
        let mut still_connected = HashSet::new();
        for (path, interfaces) in &objects {
            let Some(device) = properties(interfaces, "org.bluez.Device1") else {
                continue;
            };
            let flag = |props: &HashMap<String, OwnedValue>, name: &str| {
                props.get(name).and_then(|value| value.downcast_ref::<bool>().ok()).unwrap_or(false)
            };
            let stranger = !flag(device, "Paired") && !flag(device, "Bonded") && !flag(device, "Trusted");
            let phone_connected_to_us = match properties(interfaces, "org.bluez.Bearer.LE1") {
                // Role is the other side's: "central" means it connected to us
                Some(link) => {
                    flag(link, "Connected")
                        && link.get("Role").and_then(|role| role.downcast_ref::<&str>().ok()) == Some("central")
                        && stranger
                }
                // Debian 13's BlueZ has no Bearer interfaces: an unpaired
                // device on a random (LE) address is a phone that came to
                // read our details. The transferring check above keeps links a
                // transfer is using.
                None => {
                    flag(device, "Connected")
                        && stranger
                        && device.get("AddressType").and_then(|kind| kind.downcast_ref::<&str>().ok()) == Some("random")
                }
            };
            if !phone_connected_to_us {
                continue;
            }
            still_connected.insert(path.clone());
            let since = *self.lingering.entry(path.clone()).or_insert(now);
            let limit = if sessions_open { LINGERING_SESSION } else { LINGERING_LINK };
            if now.duration_since(since) >= limit {
                info!("a phone kept an idle Bluetooth link open, which stops this computer advertising; closing it");
                BluezDeviceProxy::builder(system).path(path.clone())?.build().await?.disconnect().await?;
                still_connected.remove(path);
            }
        }
        self.lingering.retain(|path, _| still_connected.contains(path));
        Ok(())
    }
}

/// One interface's properties from BlueZ's object tree
fn properties<'a>(
    interfaces: &'a HashMap<OwnedInterfaceName, HashMap<String, OwnedValue>>,
    interface: &str,
) -> Option<&'a HashMap<String, OwnedValue>> {
    interfaces.iter().find(|(name, _)| name.as_str() == interface).map(|(_, props)| props)
}
