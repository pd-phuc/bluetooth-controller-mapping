//! Installs AnyPad as a systemd service that starts with the computer.

use std::{
    ffi::CStr,
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    process::Command,
};

use anyhow::{Context, Result, bail};

use crate::profile::{config_dir, sudo_user};

/// Where `install` puts the program, unless it came from a package.
const PROGRAM: &str = "/usr/local/bin/anypad";
const PACKAGED: &str = "/usr/bin/anypad";
const UNIT: &str = "/etc/systemd/system/anypad.service";

fn unit(program: &str, user: &str, settings: &str, players: usize) -> String {
    format!(
        "# Created by `anypad install`, removed by `anypad uninstall`.
[Unit]
Description=AnyPad, use phone-oriented Bluetooth controllers as a standard pad
After=bluetooth.service

[Service]
ExecStart={program} service --user {user} --players {players}
Restart=on-failure
RestartSec=5
RuntimeDirectory=anypad
# Give up everything the service does not need.
CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW CAP_DAC_OVERRIDE CAP_CHOWN CAP_SETUID CAP_SETGID
NoNewPrivileges=true
DevicePolicy=closed
DeviceAllow=/dev/uinput rw
DeviceAllow=char-input rw
PrivateTmp=true
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths=/run/udev \"{settings}\"
ProtectKernelModules=true
ProtectKernelLogs=true
ProtectControlGroups=true
RestrictAddressFamilies=AF_UNIX AF_BLUETOOTH AF_NETLINK
RestrictNamespaces=true
LockPersonality=true

[Install]
WantedBy=multi-user.target
"
    )
}

pub fn install(players: usize) -> Result<()> {
    require_root("install")?;
    let Some((uid, gid)) = sudo_user() else {
        bail!("run this with sudo from your own account, so the service uses your settings");
    };
    let entry = unsafe { libc::getpwuid(uid) };
    if entry.is_null() {
        bail!("could not find user {uid}");
    }
    let user = unsafe { CStr::from_ptr((*entry).pw_name) }.to_str()?;

    // Has to exist before the service starts, and belong to the user.
    let settings = config_dir()?.join("anypad");
    let settings = settings.to_str().context("unusual home directory")?;
    let made = Command::new("mkdir")
        .args(["-p", settings])
        .uid(uid)
        .gid(gid)
        .status()?;
    if !made.success() {
        bail!("could not create {settings}");
    }

    let source = std::env::current_exe()?;
    let program = if source == Path::new(PACKAGED) {
        PACKAGED
    } else {
        PROGRAM
    };
    if source != Path::new(program) {
        // Rename, because a running program cannot be overwritten.
        let temporary = format!("{PROGRAM}.new");
        fs::copy(&source, &temporary).context("could not install the program")?;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o755))?;
        fs::rename(&temporary, PROGRAM)?;
    }
    fs::write(UNIT, unit(program, user, settings, players))
        .context("could not write the service file")?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "anypad.service"])?;
    systemctl(&["restart", "anypad.service"])?;
    println!("Installed. AnyPad now runs in the background and starts with the computer.");
    println!("Turn a paired controller on to play. Messages: journalctl -u anypad");
    Ok(())
}

pub fn uninstall() -> Result<()> {
    require_root("uninstall")?;
    if Path::new(UNIT).exists() {
        systemctl(&["disable", "--now", "anypad.service"])?;
        fs::remove_file(UNIT)?;
        systemctl(&["daemon-reload"])?;
    }
    if Path::new(PROGRAM).exists() {
        fs::remove_file(PROGRAM)?;
    }
    println!("Removed. Your controller settings in ~/.config/anypad are kept.");
    Ok(())
}

fn require_root(command: &str) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("this changes the system, run: sudo anypad {command}");
    }
    Ok(())
}

fn systemctl(args: &[&str]) -> Result<()> {
    let output = Command::new("systemctl")
        .args(args)
        .output()
        .context("could not run systemctl")?;
    if !output.status.success() {
        bail!(
            "systemctl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}
