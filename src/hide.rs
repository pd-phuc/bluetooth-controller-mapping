//! Hides the original controller with a temporary udev rule, so games only see the virtual Xbox pad.
//!
//! Changing permissions after the node appears is too late: Chrome opens it as soon as udev
//! announces it. The rule lives in /run, so a reboot also removes it.

use std::{ffi::OsString, fs, path::Path, process::Command};

use anyhow::{Context, Result, bail};

const RULES_DIR: &str = "/run/udev/rules.d";
/// After 60 (tags joysticks) and before 70 (grants user access based on that tag).
/// Removing the uaccess tag after step 70 has no effect: udev still grants access.
const RULE_FILE: &str = "/run/udev/rules.d/65-anypad.rules";

pub struct HiddenPad {
    addresses: Vec<String>,
}

impl HiddenPad {
    /// Best called while the controllers are disconnected. If one is hidden while connected,
    /// programs that already saw it ignore the removal event and keep a ghost controller.
    pub fn enable(addresses: &[&str]) -> Result<Self> {
        fs::create_dir_all(RULES_DIR)?;
        // Create the guard first so a failure halfway still gets cleaned up.
        let guard = Self {
            addresses: addresses.iter().map(|a| a.to_string()).collect(),
        };
        fs::write(RULE_FILE, rule(addresses)).context("could not write the udev rule")?;
        guard.apply()?;
        Ok(guard)
    }

    fn disable(&self) -> Result<()> {
        fs::remove_file(RULE_FILE)?;
        self.apply()
    }

    /// Makes udev use the changed rule, also for controllers that are connected now.
    fn apply(&self) -> Result<()> {
        reload()?;
        let nodes: Vec<_> = self
            .addresses
            .iter()
            .flat_map(|a| connected_nodes(a))
            .collect();
        if nodes.is_empty() {
            return Ok(());
        }
        // udev only goes back to the default permissions for "add", not for "change".
        let mut args: Vec<OsString> = ["trigger", "--settle", "--action=add"]
            .map(Into::into)
            .into();
        args.extend(nodes);
        udevadm(&args)
    }
}

impl Drop for HiddenPad {
    fn drop(&mut self) {
        if let Err(e) = self.disable() {
            eprintln!(
                "Warning: could not unhide the original controller ({e}). Delete {RULE_FILE}."
            );
        }
    }
}

fn rule(addresses: &[&str]) -> String {
    format!(
        "# Created by anypad, removed on exit\n\
         SUBSYSTEM==\"input\", ENV{{ID_INPUT_JOYSTICK}}==\"1\", ATTRS{{uniq}}==\"{}\", \
         ENV{{ID_INPUT_JOYSTICK}}=\"\", MODE:=\"0000\"\n",
        addresses.join("|").to_lowercase()
    )
}

fn reload() -> Result<()> {
    udevadm(&["control".into(), "--reload".into()])
}

/// Whether another AnyPad is running and hiding controllers.
pub fn active() -> bool {
    Path::new(RULE_FILE).exists()
}

/// Input nodes of the controller; empty once it is fully disconnected.
pub fn connected_nodes(address: &str) -> Vec<OsString> {
    let Ok(entries) = fs::read_dir("/sys/class/input") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| {
            let uniq = fs::read_to_string(e.path().join("device/uniq")).unwrap_or_default();
            uniq.trim().eq_ignore_ascii_case(address)
        })
        .map(|e| Path::new("/dev/input").join(e.file_name()).into_os_string())
        .collect()
}

fn udevadm(args: &[OsString]) -> Result<()> {
    let output = Command::new("udevadm")
        .args(args)
        .output()
        .context("could not run udevadm")?;
    if !output.status.success() {
        bail!(
            "udevadm failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udev_accepts_the_rule() {
        let file = std::env::temp_dir().join(format!("anypad-{}.rules", std::process::id()));
        let rule = rule(&["AA:BB:CC:DD:EE:FF", "11:22:33:44:55:66"]);
        fs::write(&file, &rule).unwrap();
        let result = udevadm(&["verify".into(), "--no-style".into(), file.clone().into()]);
        fs::remove_file(&file).unwrap();
        result.unwrap();
        assert!(rule.contains("\"aa:bb:cc:dd:ee:ff|11:22:33:44:55:66\""));
    }
}
