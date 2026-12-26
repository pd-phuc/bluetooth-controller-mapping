//! Records how Windows handles a Bluetooth controller: whether it stays connected and whether
//! its input arrives. Read-only, needs no administrator rights. Input is only counted; which keys
//! or buttons were pressed is never read.

#[cfg(windows)]
mod probe;

fn main() {
    #[cfg(windows)]
    probe::run();
    #[cfg(not(windows))]
    eprintln!("This tool only works on Windows.");
}

/// Shortens a raw input device path to its Bluetooth IDs. `None` if it is not a Bluetooth device.
#[cfg_attr(not(windows), allow(dead_code))]
fn bluetooth_id(path: &str) -> Option<String> {
    // \\?\HID#{service}_VID&0002054c_PID&05c4&Col01#...
    let id = path.split('#').nth(1)?.to_lowercase();
    let services = [
        "{00001124-0000-1000-8000-00805f9b34fb}",
        "{00001812-0000-1000-8000-00805f9b34fb}",
    ];
    services
        .iter()
        .find_map(|s| id.strip_prefix(s))
        .map(|rest| rest.trim_start_matches('_').to_owned())
}

#[cfg(test)]
mod tests {
    use super::bluetooth_id;

    #[test]
    fn only_bluetooth_devices_are_recognized() {
        let pad =
            r"\\?\HID#{00001124-0000-1000-8000-00805F9B34FB}_VID&0001FFFF_PID&0450&Col03#8&1#{x}";
        assert_eq!(bluetooth_id(pad).unwrap(), "vid&0001ffff_pid&0450&col03");
        assert_eq!(
            bluetooth_id(r"\\?\HID#VID_046D&PID_C52B&MI_00#7&2#{x}"),
            None
        );
        assert_eq!(bluetooth_id(""), None);
    }
}
