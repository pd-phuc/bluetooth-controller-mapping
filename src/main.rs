mod bluez;
mod connect;
mod control;
mod hci;
mod hide;
mod latency;
mod layout;
mod mapping;
mod pad;
mod profile;
mod run;
mod service;
mod session;
mod setup;

use std::sync::atomic::Ordering;

use anyhow::{Context, Result, bail};

use bluez::Controller;
use profile::{Control, PadType, Profile};
use run::Options;

const HELP: &str = "\
anypad: use phone-oriented Bluetooth controllers as a standard pad

Usage:
  sudo anypad install          Run in the background from now on, also after a restart
  sudo anypad uninstall        Remove the background service
  sudo anypad [options]        Run in this terminal instead
  anypad list                  Show paired controllers and their settings
  anypad map [control...]      Assign buttons by pressing them (all, or only the given ones)
  anypad calibrate             Measure stick center, stick range and triggers
  anypad type <type>           Virtual pad to show to games: xbox, playstation or switch
  anypad anti-disconnect <on|off|auto>
                               Avoid a drop after 30 seconds (auto: turn on when it happens)
  anypad reset                 Forget the settings of a controller
  anypad connect               Look for controllers right now (the service waits up to 30 seconds)

Options:
  --mac <address>   Only use this controller
  --players <n>     Number of controllers to use at once (default 1)
  --no-hide         Do not hide the original controllers from games
  --verbose         Also show Bluetooth details and added latency
  -h, --help        Show this help";

extern "C" fn on_signal(_: libc::c_int) {
    run::STOP.store(true, Ordering::Relaxed);
}

/// Splits the command line into words and options. `None` if help was requested.
fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<(Vec<String>, Options)>> {
    let mut words = Vec::new();
    let mut options = Options {
        mac: None,
        hide: true,
        players: 1,
        verbose: false,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--mac" => options.mac = Some(args.next().context("--mac needs an address")?),
            "--players" => {
                let number = args.next().and_then(|n| n.parse().ok());
                options.players = number
                    .filter(|n| (1..=8).contains(n))
                    .context("--players needs a number from 1 to 8")?;
            }
            "--user" => profile::set_owner(&args.next().context("--user needs a name")?)?,
            "--no-hide" => options.hide = false,
            "--verbose" => options.verbose = true,
            _ if arg.starts_with('-') => bail!("unknown option {arg:?}, see --help"),
            _ => words.push(arg),
        }
    }
    Ok(Some((words, options)))
}

fn main() -> Result<()> {
    let Some((words, options)) = parse(std::env::args().skip(1))? else {
        println!("{HELP}");
        return Ok(());
    };
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, handler) };
    }

    let mac = options.mac.as_deref();
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let system = matches!(
        words.first(),
        None | Some(&"install" | &"uninstall" | &"service")
    );
    if !system && profile::sudo_user().is_some() {
        bail!("run this command without sudo, so the settings belong to you");
    }
    match words.as_slice() {
        [] => run::run(&options),
        ["service"] => run::service(&options),
        ["install"] => service::install(options.players),
        ["uninstall"] => service::uninstall(),
        ["connect"] => {
            if !control::notify("call") {
                bail!("AnyPad is not running in the background; see anypad --help");
            }
            println!("Looking for controllers now.");
            Ok(())
        }
        ["list"] => list(mac),
        ["map", controls @ ..] => {
            let controls: Vec<Control> =
                controls.iter().map(|c| c.parse()).collect::<Result<_>>()?;
            setup::map(mac, &controls)
        }
        ["calibrate"] => setup::calibrate(mac),
        ["type", pad] => {
            let pad: PadType = pad.parse()?;
            change(mac, |profile| profile.pad = pad)
        }
        ["anti-disconnect", mode] => {
            let mode = match *mode {
                "on" => Some(true),
                "off" => Some(false),
                "auto" => None,
                _ => bail!("use on, off or auto"),
            };
            change(mac, |profile| profile.anti_disconnect = mode)
        }
        ["reset"] => {
            let controller = select(mac)?;
            save(&controller, &Profile::default())?;
            println!("{} is back to the default settings.", controller.name);
            Ok(())
        }
        _ => bail!("unknown command {:?}, see --help", words.join(" ")),
    }
}

fn list(mac: Option<&str>) -> Result<()> {
    // End quietly when the output is cut off, e.g. by `anypad list | head -1`.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    for controller in Controller::paired(mac)? {
        let state = if controller.connected() {
            "connected"
        } else {
            "not connected"
        };
        println!("{} {} ({state})", controller.address, controller.name);
        let profile = Profile::load(&controller.address)?;
        let anti_disconnect = match profile.anti_disconnect {
            Some(true) => "on",
            Some(false) => "off",
            None => "auto",
        };
        println!(
            "  type: {:?}, anti-disconnect: {anti_disconnect}, changed inputs: {}, calibrated axes: {}",
            profile.pad,
            profile.map.len(),
            profile.calibration.len()
        );
    }
    Ok(())
}

/// The only paired controller, or the one given with --mac.
fn select(mac: Option<&str>) -> Result<Controller> {
    let mut found = Controller::paired(mac)?;
    if found.len() > 1 {
        let list: Vec<_> = found
            .iter()
            .map(|c| format!("  {} {}", c.address, c.name))
            .collect();
        bail!(
            "several devices are paired, pick one with --mac:\n{}",
            list.join("\n")
        );
    }
    Ok(found.remove(0))
}

fn change(mac: Option<&str>, edit: impl FnOnce(&mut Profile)) -> Result<()> {
    let controller = select(mac)?;
    let mut profile = Profile::load(&controller.address)?;
    edit(&mut profile);
    save(&controller, &profile)?;
    println!("Saved for {}.", controller.name);
    Ok(())
}

/// Saves and lets a running AnyPad use the new settings right away.
fn save(controller: &Controller, profile: &Profile) -> Result<()> {
    profile.save(&controller.address)?;
    control::notify(&format!("restart {}", controller.address));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn args(line: &str) -> impl Iterator<Item = String> {
        line.split_whitespace().map(str::to_owned)
    }

    #[test]
    fn commands_and_options_mix() {
        let (words, options) = parse(args("map a --mac AA b")).unwrap().unwrap();
        assert_eq!(words, ["map", "a", "b"]);
        assert_eq!(options.mac.as_deref(), Some("AA"));
        assert_eq!(options.players, 1);
    }

    #[test]
    fn bad_options_are_rejected() {
        for line in ["--players 0", "--players", "--mac", "--wat"] {
            assert!(parse(args(line)).is_err(), "{line}");
        }
        assert!(parse(args("--help")).unwrap().is_none());
    }
}
