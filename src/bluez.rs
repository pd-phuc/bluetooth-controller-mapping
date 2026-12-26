//! Finds and controls the paired controller through BlueZ.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, bail};
use zbus::{Connection, OwnedObjectPath, OwnedVariant, block_on, message::Message};

const DEVICE: &str = "org.bluez.Device1";
/// Bluetooth Classic HID and HID over GATT (Low Energy).
const HID_SERVICES: [&str; 2] = [
    "00001124-0000-1000-8000-00805f9b34fb",
    "00001812-0000-1000-8000-00805f9b34fb",
];

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

pub struct Controller {
    bus: Connection,
    path: OwnedObjectPath,
    pub name: String,
    pub address: String,
    pub adapter: u16,
}

impl Controller {
    /// All paired input devices, or only the one with the given MAC address.
    ///
    /// Phone controllers may claim to be a keyboard, so Bluetooth alone cannot tell which of these
    /// are controllers. `PhysicalPad::open` decides that once a device is connected.
    pub fn candidates(mac: Option<&str>) -> Result<Vec<Self>> {
        let bus = block_on(Connection::system()).context("could not connect to D-Bus")?;
        let objects: Objects = call(
            &bus,
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            &(),
        )
        .context("BlueZ is not responding, is the Bluetooth service running?")?
        .body()
        .deserialize()?;

        let mut found = Vec::new();
        for (path, interfaces) in objects {
            let Some(props) = interfaces.get(DEVICE) else {
                continue;
            };
            let text = |key: &str| {
                props
                    .get(key)
                    .and_then(|v| v.downcast_ref::<&str>().ok())
                    .unwrap_or_default()
                    .to_owned()
            };
            let paired = props
                .get("Paired")
                .and_then(|v| v.downcast_ref::<bool>().ok())
                == Some(true);
            let (name, address) = (text("Alias"), text("Address"));
            let wanted = match mac {
                Some(mac) => address.eq_ignore_ascii_case(mac),
                None => props
                    .get("UUIDs")
                    .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
                    .is_some_and(|uuids| uuids.iter().any(|u| HID_SERVICES.contains(&u.as_str()))),
            };
            if paired && wanted {
                let adapter = adapter_index(path.as_str())
                    .ok_or_else(|| anyhow!("unexpected BlueZ path: {}", path.as_str()))?;
                found.push(Self {
                    bus: bus.clone(),
                    path,
                    name,
                    address,
                    adapter,
                });
            }
        }
        if found.is_empty() {
            bail!("no paired controller found; pair it in the Bluetooth settings first");
        }
        Ok(found)
    }

    pub fn connected(&self) -> bool {
        call(
            &self.bus,
            self.path.as_str(),
            "org.freedesktop.DBus.Properties",
            "Get",
            &(DEVICE, "Connected"),
        )
        .and_then(|reply| reply.body().deserialize::<OwnedVariant>())
        .is_ok_and(|v| v.downcast_ref::<bool>().unwrap_or(false))
    }

    /// The connect job, meant for another thread. It opens its own D-Bus connection because
    /// zbus ties each connection to the thread that created it.
    pub fn connector(&self) -> impl FnOnce() -> zbus::Result<()> + Send + 'static {
        let path = self.path.as_str().to_owned();
        move || {
            let bus = block_on(Connection::system())?;
            call(&bus, &path, DEVICE, "Connect", &()).map(drop)
        }
    }

    pub fn disconnect(&self) -> zbus::Result<()> {
        call(&self.bus, self.path.as_str(), DEVICE, "Disconnect", &()).map(drop)
    }
}

fn call<B>(
    bus: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> zbus::Result<Message>
where
    B: serde::ser::Serialize + zbus::DynamicType,
{
    block_on(bus.call_method(Some("org.bluez"), path, Some(interface), method, body))
}

fn adapter_index(path: &str) -> Option<u16> {
    path.strip_prefix("/org/bluez/hci")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::{Controller, adapter_index};

    #[test]
    fn reads_adapter_from_path() {
        assert_eq!(adapter_index("/org/bluez/hci0/dev_AA_BB"), Some(0));
        assert_eq!(adapter_index("/org/bluez/hci12/dev_AA_BB"), Some(12));
        assert_eq!(adapter_index("/org/other"), None);
    }

    /// Read-only. Run with `cargo test -- --ignored` with a controller paired.
    #[test]
    #[ignore = "needs a real controller"]
    fn finds_real_controller() {
        for c in Controller::candidates(None).unwrap() {
            println!("{} hci{} connected={}", c.name, c.adapter, c.connected());
        }
    }
}
