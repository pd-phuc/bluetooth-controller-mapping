//! The physical controller (evdev) and the virtual Xbox pad (uinput).

use std::{
    fs, io,
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result};
use evdev::{
    AbsInfo, AttributeSet, BusType, Device, InputEvent, InputId, KeyCode, UinputAbsSetup,
    uinput::VirtualDevice,
};

use crate::mapping::{self, BUTTONS, HATS, Ranges, STICKS, TRIGGERS};

pub struct PhysicalPad {
    device: Device,
    pub ranges: Ranges,
}

impl PhysicalPad {
    /// Finds the gamepad node for this Bluetooth address. `None` if the kernel has not created it yet.
    pub fn open(address: &str) -> Result<Option<Self>> {
        for entry in fs::read_dir("/sys/class/input")?.flatten() {
            let name = entry.file_name();
            if !name.as_bytes().starts_with(b"event") {
                continue;
            }
            let sysfs = entry.path().join("device");
            let uniq = fs::read_to_string(sysfs.join("uniq")).unwrap_or_default();
            if !uniq.trim().eq_ignore_ascii_case(address) {
                continue;
            }
            let node = Path::new("/dev/input").join(&name);
            // udev may still be setting up the node; the next call retries.
            let Ok(device) = Device::open(&node) else {
                continue;
            };
            // The T1s also creates mouse and media key nodes.
            if !device
                .supported_keys()
                .is_some_and(|k| k.contains(KeyCode::BTN_SOUTH))
            {
                continue;
            }
            let ranges = device.get_absinfo()?.collect();
            grab(&device).context("another program has grabbed the controller")?;
            return Ok(Some(Self { device, ranges }));
        }
        Ok(None)
    }

    /// Waits for input; an empty list means timeout. An error means the controller is gone.
    pub fn read(&mut self, timeout: Duration) -> io::Result<Vec<InputEvent>> {
        let mut poll = libc::pollfd {
            fd: self.device.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        match unsafe { libc::poll(&mut poll, 1, timeout.as_millis() as libc::c_int) } {
            0 => Ok(Vec::new()),
            n if n < 0 => {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    Ok(Vec::new())
                } else {
                    Err(err)
                }
            }
            _ => Ok(self.device.fetch_events()?.collect()),
        }
    }
}

/// Grabs the controller; the kernel releases it when the file closes. `Device::grab` is avoided
/// because it prints a warning whenever the controller disconnects.
fn grab(device: &Device) -> io::Result<()> {
    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;
    match unsafe { libc::ioctl(device.as_raw_fd(), EVIOCGRAB, 1 as libc::c_int) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

pub struct XboxPad(VirtualDevice);

impl XboxPad {
    pub fn create() -> Result<Self> {
        let keys: AttributeSet<KeyCode> = BUTTONS.iter().copied().collect();
        // Xbox 360 name and IDs, so games and browsers apply their built-in layout.
        let mut builder = VirtualDevice::builder()
            .context("could not open /dev/uinput")?
            .name("Microsoft X-Box 360 pad")
            .input_id(InputId::new(BusType::BUS_USB, 0x045e, 0x028e, 0x0110))
            .with_keys(&keys)?;
        let axes = STICKS
            .map(|a| (a, AbsInfo::new(0, -32768, 32767, 16, 128, 0)))
            .into_iter()
            .chain(TRIGGERS.map(|a| (a, AbsInfo::new(0, 0, 255, 0, 0, 0))))
            .chain(HATS.map(|a| (a, AbsInfo::new(0, -1, 1, 0, 0, 0))));
        for (axis, info) in axes {
            builder = builder.with_absolute_axis(&UinputAbsSetup::new(axis, info))?;
        }
        Ok(Self(
            builder
                .build()
                .context("could not create the virtual pad")?,
        ))
    }

    pub fn send(&mut self, events: &[InputEvent]) -> io::Result<()> {
        self.0.emit(events)
    }

    /// Releases everything, so a character does not keep running when the controller drops.
    pub fn release_all(&mut self) -> io::Result<()> {
        self.send(&mapping::neutral())
    }
}
