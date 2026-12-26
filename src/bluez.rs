//! Finds and controls the paired controller through BlueZ.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, bail};
use zbus::{Connection, OwnedObjectPath, OwnedVariant, block_on, message::Message};

const DEVICE: &str = "org.bluez.Device1";

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

pub struct Controller {
    bus: Connection,
    path: OwnedObjectPath,
    pub name: String,
    pub address: String,
    pub adapter: u16,
}

impl Controller {
    /// Looks up by MAC address, or by a name containing "gamesir" when none is given.
    pub fn find(mac: Option<&str>) -> Result<Self> {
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
                None => name.to_lowercase().contains("gamesir"),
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
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => {
                bail!("no paired controller found; pair it in the Bluetooth settings first")
            }
            _ => {
                let list: Vec<_> = found
                    .iter()
                    .map(|c| format!("  {} {}", c.address, c.name))
                    .collect();
                bail!(
                    "several controllers found, select one with --mac:\n{}",
                    list.join("\n")
                )
            }
        }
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

    /// Read-only. Run with `cargo test -- --ignored` with a GameSir controller paired.
    #[test]
    #[ignore = "needs a real controller"]
    fn finds_real_controller() {
        let c = Controller::find(None).unwrap();
        println!("{} hci{} connected={}", c.name, c.adapter, c.connected());
    }
}
