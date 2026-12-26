use std::{
    collections::BTreeMap,
    fs::File,
    io::Write,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

use windows_sys::{
    Win32::{
        Devices::Bluetooth::*,
        Foundation::{CloseHandle, HANDLE},
        UI::{Input::*, WindowsAndMessaging::*},
    },
    core::w,
};

use crate::bluetooth_id;

const TOTAL: Duration = Duration::from_secs(5 * 60);
const AFTER_FIRST_CONNECTION: Duration = Duration::from_secs(3 * 60);
const REPORT_FILE: &str = "anypad-windows-probe.txt";

struct Log {
    started: Instant,
    file: Option<File>,
}

impl Log {
    fn line(&mut self, text: &str) {
        let line = format!("{:7.1}s  {text}", self.started.elapsed().as_secs_f64());
        println!("{line}");
        if let Some(file) = &mut self.file {
            let _ = writeln!(file, "{line}");
        }
    }
}

struct Device {
    name: String,
    class: u32,
    connected: bool,
}

#[derive(Default)]
struct Reports {
    count: u64,
    last: Option<Instant>,
}

pub fn run() {
    let mut log = Log {
        started: Instant::now(),
        file: File::create(REPORT_FILE).ok(),
    };
    log.line("AnyPad Windows probe 1");
    if log.file.is_none() {
        log.line("Could not create the report file; copy this window instead.");
    }
    match radio() {
        Some(info) => log.line(&format!(
            "Bluetooth radio: manufacturer {}, subversion {:#06x}",
            info.manufacturer, info.lmpSubversion
        )),
        None => log.line("No Bluetooth radio found, or Bluetooth is off."),
    }
    if !listen_for_input() {
        log.line("Could not listen for input; only connections are recorded.");
    }
    log.line("Turn the controller on and keep pressing buttons for 3 minutes.");

    let mut known: BTreeMap<u64, Device> = BTreeMap::new();
    let mut connected_at: BTreeMap<u64, Instant> = BTreeMap::new();
    let mut reports: BTreeMap<String, Reports> = BTreeMap::new();
    let mut first_connection = None;
    let mut next_poll = Instant::now();
    while log.started.elapsed() < TOTAL
        && first_connection.is_none_or(|t: Instant| t.elapsed() < AFTER_FIRST_CONNECTION)
    {
        for id in pending_input() {
            let entry = reports.entry(id.clone()).or_default();
            if entry.count == 0 {
                log.line(&format!("First input from {id}"));
            }
            entry.count += 1;
            entry.last = Some(Instant::now());
        }
        if Instant::now() >= next_poll {
            next_poll = Instant::now() + Duration::from_millis(250);
            for (address, device) in paired_devices() {
                let before = known.get(&address).map(|d| d.connected);
                if before.is_none() {
                    log.line(&format!(
                        "Paired: {} (class {:#08x})",
                        device.name, device.class
                    ));
                }
                if device.connected && before != Some(true) {
                    log.line(&format!("CONNECTED {}", device.name));
                    connected_at.insert(address, Instant::now());
                    // Input devices such as headsets may already be connected at the start.
                    if before.is_some() {
                        first_connection.get_or_insert(Instant::now());
                    }
                } else if !device.connected && before == Some(true) {
                    let lasted = connected_at.remove(&address).map(|t| t.elapsed());
                    log.line(&format!(
                        "DISCONNECTED {} after {:.1}s",
                        device.name,
                        lasted.unwrap_or_default().as_secs_f64()
                    ));
                }
                known.insert(address, device);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }

    log.line("Summary");
    for (address, since) in &connected_at {
        log.line(&format!(
            "  still connected: {} for {:.1}s",
            known[address].name,
            since.elapsed().as_secs_f64()
        ));
    }
    if reports.is_empty() {
        log.line("  no input from any Bluetooth device");
    }
    for (id, r) in &reports {
        let idle = r.last.map_or(0.0, |t| t.elapsed().as_secs_f64());
        log.line(&format!("  {id}: {} reports, last {idle:.1}s ago", r.count));
    }
    println!("\nSaved to {REPORT_FILE}. Press Enter to close.");
    let _ = std::io::stdin().read_line(&mut String::new());
}

fn radio() -> Option<BLUETOOTH_RADIO_INFO> {
    let params = BLUETOOTH_FIND_RADIO_PARAMS {
        dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32,
    };
    let mut handle: HANDLE = null_mut();
    unsafe {
        let find = BluetoothFindFirstRadio(&params, &mut handle);
        if find.is_null() {
            return None;
        }
        let mut info = BLUETOOTH_RADIO_INFO {
            dwSize: size_of::<BLUETOOTH_RADIO_INFO>() as u32,
            ..zeroed()
        };
        let result = BluetoothGetRadioInfo(handle, &mut info);
        CloseHandle(handle);
        BluetoothFindRadioClose(find);
        (result == 0).then_some(info)
    }
}

fn paired_devices() -> Vec<(u64, Device)> {
    let mut found = Vec::new();
    unsafe {
        let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
            dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
            fReturnAuthenticated: 1,
            fReturnRemembered: 1,
            fReturnConnected: 1,
            ..zeroed()
        };
        let mut info = BLUETOOTH_DEVICE_INFO {
            dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..zeroed()
        };
        let find = BluetoothFindFirstDevice(&params, &mut info);
        if find.is_null() {
            return found;
        }
        loop {
            let end = info.szName.iter().position(|c| *c == 0);
            let device = Device {
                name: String::from_utf16_lossy(&info.szName[..end.unwrap_or(info.szName.len())]),
                class: info.ulClassofDevice,
                connected: info.fConnected != 0,
            };
            found.push((info.Address.Anonymous.ullLong, device));
            if BluetoothFindNextDevice(find, &mut info) == 0 {
                break;
            }
        }
        BluetoothFindDeviceClose(find);
    }
    found
}

/// Asks Windows for input from all kinds of devices a phone controller may claim to be.
fn listen_for_input() -> bool {
    unsafe {
        let window = CreateWindowExW(
            0,
            w!("STATIC"),
            w!("AnyPad probe"),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        );
        if window.is_null() {
            return false;
        }
        // (page, usage): mouse, joystick, gamepad, keyboard, multi-axis, media keys.
        let devices =
            [(1, 2), (1, 4), (1, 5), (1, 6), (1, 8), (12, 1)].map(|(page, usage)| RAWINPUTDEVICE {
                usUsagePage: page,
                usUsage: usage,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: window,
            });
        let size = size_of::<RAWINPUTDEVICE>() as u32;
        RegisterRawInputDevices(devices.as_ptr(), devices.len() as u32, size) != 0
    }
}

/// The Bluetooth devices that sent the waiting input messages. Reads headers only.
fn pending_input() -> Vec<String> {
    let mut senders = Vec::new();
    unsafe {
        let mut message: MSG = zeroed();
        while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
            if message.message == WM_INPUT {
                let mut header: RAWINPUTHEADER = zeroed();
                let mut size = size_of::<RAWINPUTHEADER>() as u32;
                let read = GetRawInputData(
                    message.lParam as HRAWINPUT,
                    RID_HEADER,
                    (&raw mut header).cast(),
                    &mut size,
                    size_of::<RAWINPUTHEADER>() as u32,
                );
                if read != u32::MAX && !header.hDevice.is_null() {
                    senders.extend(device_path(header.hDevice).and_then(|p| bluetooth_id(&p)));
                }
            }
            DispatchMessageW(&message);
        }
    }
    senders
}

fn device_path(device: HANDLE) -> Option<String> {
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    let copied = unsafe {
        GetRawInputDeviceInfoW(
            device,
            RIDI_DEVICENAME,
            buffer.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if copied == u32::MAX {
        return None;
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..end]))
}
