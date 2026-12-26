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

  --mac <address>   Only use this controller (default: any paired one)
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

    let controllers = Controller::candidates(options.mac.as_deref())?;
    for controller in &controllers {
        let in_use = controller.connected() && PhysicalPad::open(&controller.address)?.is_some();
        if in_use && !wait_for_power_off(controller) {
            println!("Stopped.");
            return Ok(());
        }
    }
    // Hide the originals before creating the virtual pad, so the virtual one is all games see.
    let addresses: Vec<_> = controllers.iter().map(|c| c.address.as_str()).collect();
    let _hidden = options
        .hide
        .then(|| HiddenPad::enable(&addresses))
        .transpose()?;
    let mut xbox = XboxPad::create()?;
    println!("Virtual Xbox pad created. Press Ctrl+C to quit.");

    let mut adapters: Vec<_> = controllers.iter().map(|c| c.adapter).collect();
    adapters.sort_unstable();
    adapters.dedup();
    let mut last_used = 0;
    let mut silent_retries = 0;
    while !stopping() {
        let compat = adapters
            .iter()
            .map(|id| CompatMode::enable(*id))
            .collect::<Result<Vec<_>>>()?;
        println!("Waiting for a controller, turn it on...");
        let Some((index, mut physical)) = wait_for_controller(&controllers, last_used)? else {
            break;
        };
        if index != last_used {
            silent_retries = 0;
        }
        last_used = index;
        let controller = &controllers[index];
        println!(
            "Connected to {}. Press any button to check.",
            controller.name
        );

        let check_silence = silent_retries < MAX_SILENT_RETRIES;
        let end = forward(&mut physical, &mut xbox, Some(compat), check_silence);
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

/// The settings only apply to a new connection. Disconnecting from this side is unreliable: the
/// controller stays powered and may then ignore calls, so the user has to restart it.
/// `false` if the user quits.
fn wait_for_power_off(controller: &Controller) -> bool {
    println!(
        "{} is already connected. Turn it off to continue.",
        controller.name
    );
    // Its input nodes must be gone too, or programs keep a ghost controller after hiding.
    while controller.connected() || !hide::connected_nodes(&controller.address).is_empty() {
        if stopping() {
            return false;
        }
        thread::sleep(TICK);
    }
    true
}

/// Waits until one of the devices is connected and turns out to be a controller. Calls them in
/// turn, starting with `first`, while also accepting connections they start themselves.
/// `None` if the user quits.
fn wait_for_controller(
    controllers: &[Controller],
    first: usize,
) -> Result<Option<(usize, PhysicalPad)>> {
    let mut attempt: Option<thread::JoinHandle<()>> = None;
    let mut next_attempt = Instant::now();
    let mut next_index = first;
    let mut hinted = false;
    let (errors_tx, errors_rx) = std::sync::mpsc::channel();
    while !stopping() {
        let mut offline = Vec::new();
        for (index, controller) in controllers.iter().enumerate() {
            if !controller.connected() {
                offline.push(index);
            } else if let Some(pad) = PhysicalPad::open(&controller.address)? {
                return Ok(Some((index, pad)));
            }
        }
        for error in errors_rx.try_iter() {
            if !hinted {
                println!("  No answer yet ({error}). Still trying.");
                println!("  If the controller is already on, turn it off and on again.");
                hinted = true;
            }
        }
        if attempt.as_ref().is_some_and(|a| a.is_finished()) {
            attempt = None;
            next_attempt = Instant::now() + Duration::from_secs(2);
        }
        if attempt.is_none() && Instant::now() >= next_attempt {
            let target = offline
                .iter()
                .find(|i| **i >= next_index)
                .or(offline.first());
            if let Some(&index) = target {
                next_index = index + 1;
                // Connect can block for several seconds; a separate thread keeps Ctrl+C responsive.
                let (connect, errors) = (controllers[index].connector(), errors_tx.clone());
                attempt = Some(thread::spawn(move || {
                    if let Err(e) = connect() {
                        let _ = errors.send(e.to_string());
                    }
                }));
            }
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
    mut compat: Option<Vec<CompatMode>>,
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
