//! Temporarily changes the Bluetooth controller's connection settings through kernel ioctls.
//!
//! Some gamepads ignore a link manager (LMP) request sent right after encryption, so the link
//! is dropped exactly 30 seconds later (HCI 0x22). Limiting it to basic single-slot packets,
//! staying central and disabling link policy avoids this. Which of these settings is
//! sufficient is not known yet.

use std::{io, mem::size_of};

use anyhow::{Context, Result};

const BTPROTO_HCI: libc::c_int = 1;

// _IOR/_IOW('H', nr, int) trong include/net/bluetooth/hci_sock.h
const HCIGETDEVINFO: libc::Ioctl = 0x8004_48d3_u32 as libc::Ioctl;
const HCISETPTYPE: libc::Ioctl = 0x4004_48e0;
const HCISETLINKPOL: libc::Ioctl = 0x4004_48e1;
const HCISETLINKMODE: libc::Ioctl = 0x4004_48e2;

const LM_CENTRAL: u32 = 0x0001;
const SCO_PACKETS: u32 = 0x00e0;
/// DM1 | DH1, plus the "may not be used" bits of every EDR packet type.
const BASIC_ONE_SLOT: u32 = 0x0008 | 0x0010 | 0x3306;

#[repr(C)]
struct DevReq {
    dev_id: u16,
    dev_opt: u32,
}

#[repr(C)]
#[derive(Default)]
struct DevInfo {
    dev_id: u16,
    name: [u8; 8],
    bdaddr: [u8; 6],
    flags: u32,
    kind: u8,
    features: [u8; 8],
    pkt_type: u32,
    link_policy: u32,
    link_mode: u32,
    mtu: [u16; 4],
    stats: [u32; 10],
}

const _: () = assert!(size_of::<DevReq>() == 8 && size_of::<DevInfo>() == 92);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Settings {
    pkt_type: u32,
    link_policy: u32,
    link_mode: u32,
}

impl Settings {
    fn compatible(self) -> Self {
        Self {
            pkt_type: (self.pkt_type & SCO_PACKETS) | BASIC_ONE_SLOT,
            link_policy: 0,
            link_mode: self.link_mode | LM_CENTRAL,
        }
    }
}

/// Holds the compatible settings; restores the previous ones on drop.
pub struct CompatMode {
    fd: libc::c_int,
    dev_id: u16,
    original: Settings,
}

impl CompatMode {
    pub fn enable(dev_id: u16) -> Result<Self> {
        let fd = unsafe {
            libc::socket(
                libc::AF_BLUETOOTH,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                BTPROTO_HCI,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("could not open the HCI socket");
        }
        let mut info = DevInfo {
            dev_id,
            ..Default::default()
        };
        if unsafe { libc::ioctl(fd, HCIGETDEVINFO, &mut info) } < 0 {
            let err = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(err).with_context(|| format!("could not read the settings of hci{dev_id}"));
        }
        let original = Settings {
            pkt_type: info.pkt_type,
            link_policy: info.link_policy,
            link_mode: info.link_mode,
        };
        // Create the guard before writing, so a failure halfway still restores the settings.
        let guard = Self {
            fd,
            dev_id,
            original,
        };
        guard
            .write(original.compatible())
            .context("could not change the Bluetooth settings")?;
        Ok(guard)
    }

    fn write(&self, s: Settings) -> io::Result<()> {
        for (request, dev_opt) in [
            (HCISETLINKMODE, s.link_mode),
            (HCISETLINKPOL, s.link_policy),
            (HCISETPTYPE, s.pkt_type),
        ] {
            let req = DevReq {
                dev_id: self.dev_id,
                dev_opt,
            };
            if unsafe { libc::ioctl(self.fd, request, &req) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

impl Drop for CompatMode {
    fn drop(&mut self) {
        if let Err(e) = self.write(self.original) {
            eprintln!(
                "Warning: could not restore the Bluetooth settings ({e}). Turn Bluetooth off and on again."
            );
        }
        unsafe { libc::close(self.fd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatible_matches_captured_create_connection() {
        let normal = Settings {
            pkt_type: 0xccf8,
            link_policy: 0xf,
            link_mode: 0x8000,
        };
        let s = normal.compatible();
        // 0x331e is what btmon showed for the connection that did not drop.
        assert_eq!(s.pkt_type & !SCO_PACKETS, 0x331e);
        assert_eq!(s.pkt_type & SCO_PACKETS, SCO_PACKETS);
        assert_eq!(s.link_policy, 0);
        assert_eq!(s.link_mode, 0x8001);
    }
}
