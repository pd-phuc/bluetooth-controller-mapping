//! The physical controller (evdev) and the virtual Xbox pad (uinput).

use std::{
    fs, io,
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result};
use evdev::{
    AbsInfo, AbsoluteAxisCode as Abs, AttributeSet, BusType, Device, EventType, InputEvent,
    InputId, KeyCode, UinputAbsSetup, uinput::VirtualDevice,
};

use crate::{
    layout::{Layout, STICKS, TRIGGERS},
    mapping::{self, Capabilities},
    profile::PadType,
};

/// Where input comes from: a real controller, or a simulated one in tests.
pub trait Input {
    /// Waits for input; an empty list means timeout. An error means the controller is gone.
    fn read(&mut self, timeout: Duration) -> io::Result<Vec<InputEvent>>;
    /// Pressed keys and the current position of every axis. Only meaningful once the controller
    /// has sent something.
    fn state(&self) -> io::Result<Vec<InputEvent>>;
    fn capabilities(&self) -> &Capabilities;
}

/// Where translated input goes.
pub trait Output {
    fn send(&mut self, events: &[InputEvent]) -> io::Result<()>;
    /// Releases everything, so a character does not keep running when the controller drops.
    fn release(&mut self) -> io::Result<()>;
}

pub struct PhysicalPad {
    device: Device,
    capabilities: Capabilities,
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
            if let Some(pad) = Self::from_device(device)? {
                return Ok(Some(pad));
            }
        }
        Ok(None)
    }

    /// `None` if the device is not a gamepad: controllers may also create keyboard, mouse and
    /// media key nodes.
    fn from_device(device: Device) -> Result<Option<Self>> {
        let is_pad = |k: KeyCode| k == KeyCode::BTN_SOUTH || k == KeyCode::BTN_TRIGGER;
        let keys = device.supported_keys();
        if !keys.is_some_and(|keys| keys.iter().any(is_pad)) {
            return Ok(None);
        }
        let capabilities = Capabilities {
            keys: keys.into_iter().flatten().map(|k| k.code()).collect(),
            axes: device
                .get_absinfo()?
                .map(|(axis, info)| (axis.0, (info.minimum(), info.maximum())))
                .collect(),
        };
        grab(&device).context("another program has grabbed the controller")?;
        Ok(Some(Self {
            device,
            capabilities,
        }))
    }
}

impl Input for PhysicalPad {
    fn read(&mut self, timeout: Duration) -> io::Result<Vec<InputEvent>> {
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

    fn state(&self) -> io::Result<Vec<InputEvent>> {
        let keys = self.device.get_key_state()?;
        let keys = keys
            .iter()
            .map(|k| InputEvent::new(EventType::KEY.0, k.code(), 1));
        let values = self.device.get_abs_state()?;
        let axes = self.capabilities.axes.keys().map(|axis| {
            InputEvent::new(
                EventType::ABSOLUTE.0,
                *axis,
                values[usize::from(*axis)].value,
            )
        });
        Ok(keys.chain(axes).collect())
    }

    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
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

pub struct VirtualPad {
    device: VirtualDevice,
    pub pad_type: PadType,
}

impl VirtualPad {
    pub fn create(pad_type: PadType) -> Result<Self> {
        let layout: &Layout = pad_type.layout();
        let keys: AttributeSet<KeyCode> = layout
            .buttons
            .iter()
            .map(|(_, key)| *key)
            .chain(layout.unused.iter().copied())
            .collect();
        // Name and IDs of the real controller, so games apply their built-in layout.
        let id = InputId::new(
            BusType::BUS_USB,
            layout.vendor,
            layout.product,
            layout.version,
        );
        let mut builder = VirtualDevice::builder()
            .context("could not open /dev/uinput")?
            .name(layout.name)
            .input_id(id)
            .with_keys(&keys)?;
        let (min, max) = layout.stick_range;
        // Noise filter and dead zone hints, scaled to the range like the kernel drivers do.
        let (fuzz, flat) = if max > 255 { (16, 128) } else { (0, 0) };
        let mut axes: Vec<_> = STICKS
            .iter()
            .map(|(_, a)| (*a, AbsInfo::new(layout.stick(0.0), min, max, fuzz, flat, 0)))
            .collect();
        if layout.analog_triggers {
            axes.extend(TRIGGERS.map(|(_, a)| (a, AbsInfo::new(0, 0, 255, 0, 0, 0))));
        }
        axes.extend([Abs::ABS_HAT0X, Abs::ABS_HAT0Y].map(|a| (a, AbsInfo::new(0, -1, 1, 0, 0, 0))));
        for (axis, info) in axes {
            builder = builder.with_absolute_axis(&UinputAbsSetup::new(axis, info))?;
        }
        let device = builder
            .build()
            .context("could not create the virtual pad")?;
        Ok(Self { device, pad_type })
    }
}

impl Output for VirtualPad {
    fn send(&mut self, events: &[InputEvent]) -> io::Result<()> {
        self.device.emit(events)
    }

    fn release(&mut self) -> io::Result<()> {
        self.send(&mapping::neutral(self.pad_type.layout()))
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicBool, thread};

    use super::*;
    use crate::{
        latency::Latency,
        mapping::{Translator, tests::android_pad},
        profile::Profile,
        session::{End, Session},
    };

    /// Opens the Linux device behind a virtual one, once udev has created it.
    fn open(device: &mut VirtualDevice) -> Device {
        let path = device.enumerate_dev_nodes_blocking().unwrap().next();
        let path = path.unwrap().unwrap();
        for _ in 0..50 {
            if let Ok(device) = Device::open(&path) {
                return device;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("could not open {}", path.display());
    }

    /// Runs a simulated controller through real Linux input devices, for every pad type.
    #[test]
    #[ignore = "needs access to /dev/uinput"]
    fn simulated_controller_reaches_the_virtual_pad() {
        for pad_type in [PadType::Xbox, PadType::PlayStation, PadType::Switch] {
            let model = android_pad();
            let keys: AttributeSet<KeyCode> = model.keys.iter().map(|k| KeyCode::new(*k)).collect();
            let mut builder = VirtualDevice::builder()
                .unwrap()
                .name("AnyPad simulated controller")
                .with_keys(&keys)
                .unwrap();
            for (axis, (min, max)) in &model.axes {
                let rest = if *max == 255 && *axis < Abs::ABS_GAS.0 {
                    128
                } else {
                    0
                };
                let info = AbsInfo::new(rest, *min, *max, 0, 0, 0);
                builder = builder
                    .with_absolute_axis(&UinputAbsSetup::new(Abs(*axis), info))
                    .unwrap();
            }
            let mut controller = builder.build().unwrap();
            let mut physical = PhysicalPad::from_device(open(&mut controller))
                .unwrap()
                .expect("recognized as a gamepad");

            let mut pad = VirtualPad::create(pad_type).unwrap();
            let mut game = open(&mut pad.device);
            let layout = pad_type.layout();
            assert_eq!(game.name(), Some(layout.name));
            assert_eq!(game.input_id().product(), layout.product);

            let profile = Profile {
                pad: pad_type,
                ..Default::default()
            };
            let mut translator = Translator::new(&profile, physical.capabilities());
            let session = thread::spawn(move || {
                let session = Session {
                    name: "simulated",
                    stop: &AtomicBool::new(false),
                    silence_limit: None,
                    commands: std::sync::mpsc::channel().1,
                };
                let mut latency = Latency::default();
                let end = session.forward(&mut physical, &mut pad, &mut translator, &mut latency);
                pad.release().unwrap();
                (end.unwrap(), pad)
            });
            let press = InputEvent::new(EventType::KEY.0, KeyCode::BTN_SOUTH.code(), 1);
            let push = InputEvent::new(EventType::ABSOLUTE.0, Abs::ABS_X.0, 255);
            controller.emit(&[press, push]).unwrap();

            let mut seen = Vec::new();
            while !seen.contains(&(EventType::ABSOLUTE.0, Abs::ABS_X.0, layout.stick_range.1)) {
                let events = game.fetch_events().unwrap();
                seen.extend(events.map(|e| (e.event_type().0, e.code(), e.value())));
            }
            assert!(seen.contains(&(EventType::KEY.0, KeyCode::BTN_SOUTH.code(), 1)));

            // Removing the controller must end the session and release everything.
            drop(controller);
            let (end, _pad) = session.join().unwrap();
            assert_eq!(end, End::Lost);
            assert!(game.get_key_state().unwrap().iter().next().is_none());
            let x = game.get_abs_state().unwrap()[usize::from(Abs::ABS_X.0)].value;
            assert_eq!(x, layout.stick(0.0));
        }
    }
}
