//! Connects controllers and gives each its own virtual pad.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    os::unix::process::CommandExt,
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::{
    bluez::Controller,
    connect::Caller,
    hci::CompatMode,
    hide::{self, HiddenPad},
    latency::Latency,
    mapping::Translator,
    pad::{PhysicalPad, VirtualPad, release_all},
    profile::{Profile, sudo_user},
    session::{End, Session, TICK},
};

/// Keep the compatible settings past the 30-second mark before restoring them.
const COMPAT_HOLD: Duration = Duration::from_secs(35);
/// With no input for this long after connecting, treat the controller as mute.
const SILENCE_LIMIT: Duration = Duration::from_secs(15);
const MAX_SILENT_RETRIES: u32 = 3;

pub static STOP: AtomicBool = AtomicBool::new(false);

pub fn stopping() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub struct Options {
    pub mac: Option<String>,
    pub hide: bool,
    pub players: usize,
    pub verbose: bool,
}

struct Finished {
    pad: VirtualPad,
    end: Result<End>,
    lasted: Duration,
    latency: Latency,
}

enum State {
    Idle(VirtualPad),
    Playing(JoinHandle<Finished>),
}

struct Slot {
    controller: usize,
    state: State,
}

pub fn run(options: &Options) -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("run with sudo: changing Bluetooth settings and creating the virtual pad need root");
    }
    if hide::active() {
        println!("Note: another AnyPad may be running, or the last one did not exit cleanly.");
    }
    let controllers = Controller::candidates(options.mac.as_deref())?;
    for controller in &controllers {
        let in_use = controller.connected() && PhysicalPad::open(&controller.address)?.is_some();
        if in_use && !wait_for_power_off(controller) {
            return Ok(());
        }
    }
    let addresses: Vec<_> = controllers.iter().map(|c| c.address.as_str()).collect();
    let _hidden = options
        .hide
        .then(|| HiddenPad::enable(&addresses))
        .transpose()?;

    let mut runner = Runner {
        options,
        needs_compat: controllers
            .iter()
            .map(|c| load_profile(c).anti_disconnect)
            .collect(),
        caller: Caller::new(options.verbose),
        controllers,
        slots: Vec::new(),
        compat: BTreeMap::new(),
        compat_until: BTreeMap::new(),
        silent_retries: HashMap::new(),
        ignored: HashSet::new(),
    };
    println!("Waiting for a controller, turn it on. Press Ctrl+C to quit.");
    let result = runner.main_loop();
    // Also ends the remaining sessions when the loop failed.
    STOP.store(true, Ordering::Relaxed);
    runner.collect_finished(true)?;
    result
}

struct Runner<'a> {
    options: &'a Options,
    controllers: Vec<Controller>,
    /// Whether each controller needs the compatible settings; `None` if not known yet.
    needs_compat: Vec<Option<bool>>,
    caller: Caller,
    slots: Vec<Slot>,
    compat: BTreeMap<u16, CompatMode>,
    compat_until: BTreeMap<u16, Instant>,
    silent_retries: HashMap<usize, u32>,
    /// Controllers already reported as connected but not used.
    ignored: HashSet<usize>,
}

impl Runner<'_> {
    fn main_loop(&mut self) -> Result<()> {
        while !stopping() {
            self.collect_finished(false)?;
            self.update_compat()?;

            let mut offline = Vec::new();
            for index in 0..self.controllers.len() {
                if self.is_playing(index) {
                    continue;
                }
                if !self.controllers[index].connected() {
                    self.ignored.remove(&index);
                    offline.push(index);
                } else if !self.ignored.contains(&index) {
                    self.try_start(index)?;
                }
            }
            // Calling others disturbs the radio, so stop once everybody is here.
            if self.playing() < self.options.players {
                self.caller.poll(&self.controllers, &offline);
            }
            thread::sleep(TICK);
        }
        Ok(())
    }

    fn is_playing(&self, index: usize) -> bool {
        self.slots
            .iter()
            .any(|s| s.controller == index && matches!(s.state, State::Playing(_)))
    }

    fn playing(&self) -> usize {
        let playing = |s: &&Slot| matches!(s.state, State::Playing(_));
        self.slots.iter().filter(playing).count()
    }

    fn try_start(&mut self, index: usize) -> Result<()> {
        let controller = &self.controllers[index];
        let mut physical = match PhysicalPad::open(&controller.address) {
            Ok(Some(physical)) => physical,
            // Not a controller, or Linux has not created its input device yet.
            Ok(None) => return Ok(()),
            Err(e) => {
                eprintln!("{}: {e:#}", controller.name);
                self.ignored.insert(index);
                return Ok(());
            }
        };
        let taken: Vec<_> = self
            .slots
            .iter()
            .map(|s| (s.controller, matches!(s.state, State::Playing(_))))
            .collect();
        let Some(seat) = pick_seat(&taken, self.options.players, index) else {
            println!(
                "{} is connected but not used. Start with --players {} to play together.",
                controller.name,
                self.options.players + 1
            );
            self.ignored.insert(index);
            return Ok(());
        };

        let profile = load_profile(controller);
        if profile.anti_disconnect.is_some() {
            self.needs_compat[index] = profile.anti_disconnect;
        }
        let old = (seat < self.slots.len()).then(|| self.slots.remove(seat));
        let mut pad = match old.map(|slot| slot.state) {
            Some(State::Idle(pad)) if pad.pad_type == profile.pad => pad,
            _ => VirtualPad::create(profile.pad)?,
        };
        let mut translator = Translator::new(&profile, &physical.capabilities);
        println!(
            "Connected to {}. Press any button to check.",
            controller.name
        );
        if self.needs_compat[index] == Some(true) {
            self.compat_until
                .insert(controller.adapter, Instant::now() + COMPAT_HOLD);
        }

        let name = controller.name.clone();
        let retries = self.silent_retries.get(&index).copied().unwrap_or(0);
        let silence_limit = (retries < MAX_SILENT_RETRIES).then_some(SILENCE_LIMIT);
        let session = thread::spawn(move || {
            let started = Instant::now();
            let mut latency = Latency::default();
            let session = Session {
                name: &name,
                stop: &STOP,
                silence_limit,
            };
            let end = session.forward(&mut physical, &mut pad, &mut translator, &mut latency);
            let lasted = started.elapsed();
            let pad_type = pad.pad_type;
            let released = release_all(&mut pad, pad_type);
            Finished {
                pad,
                end: end.and_then(|end| Ok(released.map(|()| end)?)),
                lasted,
                latency,
            }
        });
        let slot = Slot {
            controller: index,
            state: State::Playing(session),
        };
        self.slots.insert(seat.min(self.slots.len()), slot);
        Ok(())
    }

    /// Handles sessions that ended. With `wait`, waits for all of them.
    fn collect_finished(&mut self, wait: bool) -> Result<()> {
        for seat in 0..self.slots.len() {
            let done = match &self.slots[seat].state {
                State::Playing(session) => wait || session.is_finished(),
                State::Idle(_) => false,
            };
            if !done {
                continue;
            }
            let Slot { controller, state } = self.slots.remove(seat);
            let State::Playing(session) = state else {
                unreachable!("checked above");
            };
            let Ok(mut finished) = session.join() else {
                bail!("a session crashed");
            };
            let slot = Slot {
                controller,
                state: State::Idle(finished.pad),
            };
            self.slots.insert(seat, slot);
            if self.options.verbose {
                let name = &self.controllers[controller].name;
                println!("{name}: session lasted {} s", finished.lasted.as_secs());
                if let Some(summary) = finished.latency.summary() {
                    println!("{name}: {summary}");
                }
            }
            self.after_session(controller, finished.end?, finished.lasted);
        }
        Ok(())
    }

    fn after_session(&mut self, index: usize, end: End, lasted: Duration) {
        let controller = &self.controllers[index];
        match end {
            End::Stopped => {}
            End::Lost => {
                self.silent_retries.remove(&index);
                println!("{} disconnected. Waiting for it...", controller.name);
                if self.needs_compat[index].is_none() && looks_like_timeout(lasted) {
                    println!(
                        "  It dropped after about 30 seconds, so the anti-disconnect mode is now on for it."
                    );
                    self.needs_compat[index] = Some(true);
                    if let Err(e) = remember_anti_disconnect(controller) {
                        eprintln!("  Could not save this for next time: {e:#}");
                    }
                }
                self.caller.prefer(index, Duration::ZERO);
            }
            End::Silent => {
                let retries = self.silent_retries.entry(index).or_default();
                *retries += 1;
                println!(
                    "{} sends no input, reconnecting ({retries}/{MAX_SILENT_RETRIES})...",
                    controller.name
                );
                if let Err(e) = controller.disconnect() {
                    eprintln!("  Could not disconnect: {e}");
                }
                self.caller.prefer(index, Duration::from_secs(1));
            }
        }
    }

    /// The settings affect every new connection of the adapter, so only change them while a
    /// controller that needs them is expected or has just connected.
    fn update_compat(&mut self) -> Result<()> {
        let mut wanted: BTreeSet<u16> = self
            .compat_until
            .iter()
            .filter(|(_, until)| Instant::now() < **until)
            .map(|(adapter, _)| *adapter)
            .collect();
        if self.playing() < self.options.players {
            for (index, controller) in self.controllers.iter().enumerate() {
                if self.needs_compat[index] == Some(true) && !self.is_playing(index) {
                    wanted.insert(controller.adapter);
                }
            }
        }
        for adapter in &wanted {
            if !self.compat.contains_key(adapter) {
                self.compat.insert(*adapter, CompatMode::enable(*adapter)?);
                if self.options.verbose {
                    println!("hci{adapter}: anti-disconnect settings on");
                }
            }
        }
        let verbose = self.options.verbose;
        self.compat.retain(|adapter, _| {
            let keep = wanted.contains(adapter);
            if !keep && verbose {
                println!("hci{adapter}: previous Bluetooth settings restored");
            }
            keep
        });
        Ok(())
    }
}

/// Index of the seat for a controller: its previous one, then a new one, then one whose controller
/// is gone. `None` if everybody is playing. Each entry is (controller, playing).
fn pick_seat(taken: &[(usize, bool)], players: usize, controller: usize) -> Option<usize> {
    let free = |wanted: Option<usize>| {
        taken
            .iter()
            .position(|(c, playing)| !playing && wanted.is_none_or(|w| w == *c))
    };
    free(Some(controller))
        .or((taken.len() < players).then_some(taken.len()))
        .or_else(|| free(None))
}

/// A controller that ignores a link request is dropped 30 seconds after connecting.
fn looks_like_timeout(lasted: Duration) -> bool {
    (27..=33).contains(&lasted.as_secs())
}

fn load_profile(controller: &Controller) -> Profile {
    Profile::load(&controller.address).unwrap_or_else(|e| {
        eprintln!("{}: {e:#}. Using the default profile.", controller.name);
        Profile::default()
    })
}

/// Runs as the user that called sudo, so the file belongs to them.
fn remember_anti_disconnect(controller: &Controller) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["anti-disconnect", "on", "--mac", &controller.address]);
    if let Some((uid, gid)) = sudo_user() {
        let home = crate::profile::config_dir()?;
        command.uid(uid).gid(gid).env("XDG_CONFIG_HOME", home);
    }
    let output = command.output().context("could not start anypad")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_player_can_switch_controllers() {
        assert_eq!(pick_seat(&[], 1, 5), Some(0));
        assert_eq!(pick_seat(&[(5, true)], 1, 6), None);
        assert_eq!(pick_seat(&[(5, false)], 1, 6), Some(0));
    }

    #[test]
    fn several_players_keep_their_seats() {
        let taken = [(5, true), (6, false)];
        assert_eq!(pick_seat(&taken, 3, 6), Some(1), "returns to its seat");
        assert_eq!(pick_seat(&taken, 3, 7), Some(2), "gets a new seat");
        assert_eq!(pick_seat(&taken, 2, 7), Some(1), "takes over a free seat");
    }

    #[test]
    fn only_drops_near_30_seconds_count_as_timeout() {
        let looks = |s| looks_like_timeout(Duration::from_secs(s));
        assert!(looks(30));
        assert!(!looks(17) && !looks(60));
    }
}
