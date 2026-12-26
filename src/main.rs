mod bluez;
mod hci;
mod hide;
mod latency;
mod mapping;
mod pad;

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use evdev::EventType;

use bluez::Controller;
use hci::CompatMode;
use hide::HiddenPad;
use latency::Latency;
use pad::{PhysicalPad, XboxPad};

const HELP: &str = "\
anypad: use a phone-only Bluetooth controller as an Xbox pad

Usage: sudo anypad [options]

  --mac <address>   Select a controller when several are paired
  --no-hide         Do not hide the original controller from games
  -h, --help        Show this help";

/// Keep the compatible settings past the 30-second mark before restoring them.
const COMPAT_HOLD: Duration = Duration::from_secs(35);
/// With no input for this long after connecting, treat the controller as mute.
const SILENCE_LIMIT: Duration = Duration::from_secs(15);
const MAX_SILENT_RETRIES: u32 = 3;
const TICK: Duration = Duration::from_millis(200);

static STOP: AtomicBool = AtomicBool::new(false);

fn stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

struct Options {
    mac: Option<String>,
    hide: bool,
}

fn parse_args() -> Result<Option<Options>> {
    let mut options = Options {
        mac: None,
        hide: true,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mac" => match args.next() {
                Some(mac) => options.mac = Some(mac),
                None => bail!("--mac needs an address"),
            },
            "--no-hide" => options.hide = false,
            "-h" | "--help" => return Ok(None),
            other => bail!("unknown option {other:?}, see --help"),
        }
    }
    Ok(Some(options))
}

fn main() -> Result<()> {
    let Some(options) = parse_args()? else {
        println!("{HELP}");
        return Ok(());
    };
    if unsafe { libc::geteuid() } != 0 {
        bail!("run with sudo: changing Bluetooth settings and creating the virtual pad need root");
    }
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, handler) };
    }

    let controller = Controller::find(options.mac.as_deref())?;
    if controller.connected() {
        println!(
            "Reconnecting {} to apply the anti-disconnect settings...",
            controller.name
        );
        controller.disconnect()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !hide::connected_nodes(&controller.address).is_empty() && Instant::now() < deadline {
            thread::sleep(TICK);
        }
    }
    // Hide the original before creating the virtual pad, so the virtual one is all games see.
    let _hidden = options
        .hide
        .then(|| HiddenPad::enable(&controller.address))
        .transpose()?;
    let mut xbox = XboxPad::create()?;
    println!(
        "Virtual Xbox pad created for {}. Press Ctrl+C to quit.",
        controller.name
    );

    let mut silent_retries = 0;
    while !stopping() {
        let compat = Some(CompatMode::enable(controller.adapter)?);
        println!("Waiting for {}, turn the controller on...", controller.name);
        if !wait_for_connection(&controller) {
            break;
        }
        let Some(mut physical) = wait_for_pad(&controller)? else {
            continue;
        };
        println!("Connected. Press any button to check.");

        let check_silence = silent_retries < MAX_SILENT_RETRIES;
        let end = forward(&mut physical, &mut xbox, compat, check_silence);
        drop(physical);
        xbox.release_all()?;
        match end? {
            End::Stopped => break,
            End::Lost => {
                silent_retries = 0;
                println!("Controller disconnected.");
            }
            End::Silent => {
                silent_retries += 1;
                println!(
                    "No input received, reconnecting ({silent_retries}/{MAX_SILENT_RETRIES})..."
                );
                if let Err(e) = controller.disconnect() {
                    eprintln!("Could not disconnect: {e}");
                }
                pause(Duration::from_secs(1));
            }
        }
    }
    println!("Stopped.");
    Ok(())
}

/// Calls the controller while also accepting a connection it starts itself. `false` if the user quits.
fn wait_for_connection(controller: &Controller) -> bool {
    let mut attempt: Option<thread::JoinHandle<()>> = None;
    let mut next_attempt = Instant::now();
    let mut last_error = String::new();
    let (errors_tx, errors_rx) = std::sync::mpsc::channel();
    while !stopping() {
        if controller.connected() {
            return true;
        }
        for error in errors_rx.try_iter() {
            if error != last_error {
                println!("  could not connect yet: {error}");
                last_error = error;
            }
        }
        if attempt.as_ref().is_some_and(|a| a.is_finished()) {
            attempt = None;
            next_attempt = Instant::now() + Duration::from_secs(2);
        }
        if attempt.is_none() && Instant::now() >= next_attempt {
            // Connect can block for several seconds; a separate thread keeps Ctrl+C responsive.
            let (connect, errors) = (controller.connector(), errors_tx.clone());
            attempt = Some(thread::spawn(move || {
                if let Err(e) = connect() {
                    let _ = errors.send(e.to_string());
                }
            }));
        }
        thread::sleep(TICK);
    }
    false
}

/// Waits for the kernel to create the input device after Bluetooth connects.
fn wait_for_pad(controller: &Controller) -> Result<Option<PhysicalPad>> {
    while !stopping() && controller.connected() {
        if let Some(pad) = PhysicalPad::open(&controller.address)? {
            return Ok(Some(pad));
        }
        thread::sleep(TICK);
    }
    Ok(None)
}

enum End {
    Stopped,
    Lost,
    Silent,
}

fn forward(
    physical: &mut PhysicalPad,
    xbox: &mut XboxPad,
    mut compat: Option<CompatMode>,
    check_silence: bool,
) -> Result<End> {
    let started = Instant::now();
    let mut received = false;
    let mut latency = Latency::default();
    let mut batch = Vec::with_capacity(16);
    let end = loop {
        if stopping() {
            break End::Stopped;
        }
        if compat.is_some() && started.elapsed() >= COMPAT_HOLD {
            compat = None;
            println!("Past the 30-second mark, previous Bluetooth settings restored.");
        }
        if check_silence && !received && started.elapsed() >= SILENCE_LIMIT {
            break End::Silent;
        }
        let Ok(events) = physical.read(TICK) else {
            break End::Lost;
        };
        for event in events {
            if event.event_type() == EventType::SYNCHRONIZATION {
                if !batch.is_empty() {
                    xbox.send(&batch)?;
                    batch.clear();
                    latency.record(event.timestamp());
                }
            } else {
                if !received {
                    received = true;
                    println!("Receiving input, ready to play.");
                }
                batch.extend(mapping::map(event, &physical.ranges));
            }
        }
    };
    println!(
        "This session lasted {} seconds.",
        started.elapsed().as_secs()
    );
    if let Some(summary) = latency.summary() {
        println!("{summary}");
    }
    Ok(end)
}

fn pause(duration: Duration) {
    let until = Instant::now() + duration;
    while !stopping() && Instant::now() < until {
        thread::sleep(TICK);
    }
}
