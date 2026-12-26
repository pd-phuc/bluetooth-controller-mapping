//! Connects controllers and gives each its own virtual pad.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    os::unix::{net::UnixStream, process::CommandExt},
    process,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::{
    bluez::Controller,
    connect::{self, Caller},
    control::{self, Request, Server},
    hci::CompatMode,
    hide::{self, HiddenPad},
    latency::Latency,
    mapping::Translator,
    pad::{Input, Output, PhysicalPad, VirtualPad},
    profile::{Profile, owner},
    session::{Command, End, Session, TICK},
};

/// Keep the compatible settings past the 30-second mark before restoring them.
const COMPAT_HOLD: Duration = Duration::from_secs(35);
/// With no input for this long after connecting, treat the controller as mute.
const SILENCE_LIMIT: Duration = Duration::from_secs(15);
const MAX_SILENT_RETRIES: u32 = 3;
/// How often the service looks for newly paired controllers.
const RESCAN: Duration = Duration::from_secs(5);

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
    Playing(JoinHandle<Finished>, Sender<Command>),
}

struct Slot {
    controller: usize,
    state: State,
}

/// Runs in the terminal until the user quits.
pub fn run(options: &Options) -> Result<()> {
    require_root()?;
    let server = Server::start(owner())?;
    let controllers = Controller::paired(options.mac.as_deref())?;
    for controller in &controllers {
        let in_use = controller.connected() && PhysicalPad::open(&controller.address)?.is_some();
        if in_use && !wait_for_power_off(controller) {
            return Ok(());
        }
    }
    println!("Waiting for a controller, turn it on. Press Ctrl+C to quit.");
    Runner::new(options, &server, controllers, false).run()
}

/// Runs in the background: keeps going without controllers or Bluetooth and notices new ones.
pub fn service(options: &Options) -> Result<()> {
    require_root()?;
    let server = Server::start(owner())?;
    let mut last_problem = String::new();
    while !stopping() {
        let problem = match Controller::scan(options.mac.as_deref()) {
            Ok(scan) if !scan.controllers.is_empty() => {
                last_problem.clear();
                let names: Vec<_> = scan.controllers.iter().map(|c| c.name.as_str()).collect();
                println!("Ready for: {}", names.join(", "));
                Runner::new(options, &server, scan.controllers, true).run()?;
                continue;
            }
            Ok(_) => "No controller is paired yet.".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        if problem != last_problem {
            println!("{problem}");
            last_problem = problem;
        }
        let until = Instant::now() + RESCAN;
        while !stopping() && Instant::now() < until {
            // Nobody to lend or restart; dropping the request tells the client.
            drop(server.poll());
            thread::sleep(TICK);
        }
    }
    Ok(())
}

fn require_root() -> Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        return Ok(());
    }
    if control::running() {
        bail!("AnyPad is already running in the background. Turn a controller on to play.");
    }
    bail!("run with sudo: changing Bluetooth settings and creating the virtual pad need root")
}

struct Runner<'a> {
    options: &'a Options,
    server: &'a Server,
    background: bool,
    controllers: Vec<Controller>,
    /// Whether each controller needs the compatible settings; `None` if not known yet.
    needs_compat: Vec<Option<bool>>,
    caller: Caller,
    slots: Vec<Slot>,
    compat: BTreeMap<u16, CompatMode>,
    compat_until: BTreeMap<u16, Instant>,
    /// Adapters whose settings could not be changed, already reported.
    compat_failed: BTreeSet<u16>,
    silent_retries: HashMap<usize, u32>,
    /// Controllers already reported as connected but not used.
    ignored: HashSet<usize>,
    /// Controllers whose session continues after a restart.
    resumed: HashSet<usize>,
    /// A setup command waiting for a controller, optionally with a certain address.
    borrower: Option<(Option<String>, UnixStream)>,
    /// When somebody last played or asked for a controller.
    active: Instant,
    others_connected: bool,
    next_scan: Instant,
}

impl<'a> Runner<'a> {
    fn new(
        options: &'a Options,
        server: &'a Server,
        controllers: Vec<Controller>,
        background: bool,
    ) -> Self {
        let mut caller = Caller::new(options.verbose);
        caller.hints = !background;
        Self {
            options,
            server,
            background,
            needs_compat: controllers
                .iter()
                .map(|c| load_profile(c).anti_disconnect)
                .collect(),
            controllers,
            caller,
            slots: Vec::new(),
            compat: BTreeMap::new(),
            compat_until: BTreeMap::new(),
            compat_failed: BTreeSet::new(),
            silent_retries: HashMap::new(),
            ignored: HashSet::new(),
            resumed: HashSet::new(),
            borrower: None,
            active: Instant::now(),
            others_connected: false,
            next_scan: Instant::now(),
        }
    }

    /// Returns when stopped, or in the background also when the paired controllers changed.
    fn run(mut self) -> Result<()> {
        let addresses: Vec<_> = self.controllers.iter().map(|c| c.address.clone()).collect();
        let addresses: Vec<_> = addresses.iter().map(String::as_str).collect();
        let _hidden = self
            .options
            .hide
            .then(|| HiddenPad::enable(&addresses))
            .transpose()?;
        let result = self.main_loop();
        if result.is_err() {
            // End the remaining sessions as well.
            STOP.store(true, Ordering::Relaxed);
        }
        self.collect_finished(true)?;
        result
    }

    fn main_loop(&mut self) -> Result<()> {
        while !stopping() {
            self.collect_finished(false)?;
            if self.controllers_changed() {
                return Ok(());
            }
            while let Some(request) = self.server.poll() {
                self.handle(request);
            }

            let mut offline = Vec::new();
            for index in 0..self.controllers.len() {
                if self.is_playing(index) {
                    continue;
                }
                if !self.controllers[index].connected() {
                    self.ignored.remove(&index);
                    self.resumed.remove(&index);
                    offline.push(index);
                } else if !self.ignored.contains(&index) {
                    self.try_start(index)?;
                }
            }

            if let Some(answered) = self.caller.collect() {
                self.hold_compat(answered);
            }
            self.caller.pause = connect::pause(
                self.background,
                self.others_connected,
                self.active.elapsed(),
            );
            // Calling others disturbs the radio, so stop once everybody is here.
            let to_call = (self.playing() < self.options.players)
                .then(|| self.caller.next(&offline))
                .flatten();
            self.update_compat(to_call);
            if let Some(index) = to_call {
                self.caller.call(index, &self.controllers[index]);
            }
            thread::sleep(TICK);
        }
        Ok(())
    }

    /// Looks for newly paired or removed controllers while nobody plays.
    fn controllers_changed(&mut self) -> bool {
        if !self.background
            || self.playing() > 0
            || self.caller.calling().is_some()
            || Instant::now() < self.next_scan
        {
            return false;
        }
        self.next_scan = Instant::now() + RESCAN;
        let Ok(scan) = Controller::scan(self.options.mac.as_deref()) else {
            return true;
        };
        self.others_connected = scan.others_connected;
        let ids = |list: &[Controller]| -> Vec<_> {
            list.iter()
                .map(|c| (c.address.clone(), c.adapter))
                .collect()
        };
        ids(&scan.controllers) != ids(&self.controllers)
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Call => {
                self.active = Instant::now();
                self.caller.hurry();
            }
            Request::Restart(address) => {
                for index in 0..self.controllers.len() {
                    let controller = &self.controllers[index];
                    if !controller.address.eq_ignore_ascii_case(&address) {
                        continue;
                    }
                    self.needs_compat[index] = load_profile(controller).anti_disconnect;
                    self.command(index, Command::Restart);
                }
            }
            Request::Lend(address, client) => {
                self.active = Instant::now();
                self.caller.hurry();
                self.borrower = Some((address, client));
                for index in 0..self.controllers.len() {
                    if self.is_playing(index)
                        && let Some(command) = self.lend(index)
                    {
                        self.command(index, command);
                    }
                }
            }
        }
    }

    /// The command for lending this controller, if somebody is waiting for it.
    fn lend(&mut self, index: usize) -> Option<Command> {
        let controller = &self.controllers[index];
        let (_, client) = self.borrower.take_if(|(address, _)| {
            let wanted = address.as_deref();
            wanted.is_none_or(|a| a.eq_ignore_ascii_case(&controller.address))
        })?;
        control::introduce(&client, &controller.address, &controller.name).ok()?;
        Some(Command::Lend(client))
    }

    fn command(&self, index: usize, command: Command) {
        for slot in &self.slots {
            if slot.controller == index
                && let State::Playing(_, commands) = &slot.state
            {
                // Fails if the session just ended, which restarts it anyway.
                let _ = commands.send(command);
                return;
            }
        }
    }

    fn is_playing(&self, index: usize) -> bool {
        self.slots
            .iter()
            .any(|s| s.controller == index && matches!(s.state, State::Playing(..)))
    }

    fn playing(&self) -> usize {
        let playing = |s: &&Slot| matches!(s.state, State::Playing(..));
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
            .map(|s| (s.controller, matches!(s.state, State::Playing(..))))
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
        let mut translator = Translator::new(&profile, physical.capabilities());
        let resumed = self.resumed.remove(&index);
        if !resumed {
            println!(
                "Connected to {}. Press any button to check.",
                controller.name
            );
        }
        let name = controller.name.clone();
        let retries = self.silent_retries.get(&index).copied().unwrap_or(0);
        // A resumed controller has already shown that it works.
        let silence_limit = (!resumed && retries < MAX_SILENT_RETRIES).then_some(SILENCE_LIMIT);
        if !resumed {
            self.hold_compat(index);
        }
        let (sender, commands) = channel();
        if let Some(command) = self.lend(index) {
            let _ = sender.send(command);
        }
        let session = thread::spawn(move || {
            let started = Instant::now();
            let mut latency = Latency::default();
            let session = Session {
                name: &name,
                stop: &STOP,
                silence_limit,
                commands,
            };
            let end = session.forward(&mut physical, &mut pad, &mut translator, &mut latency);
            let lasted = started.elapsed();
            let released = pad.release();
            Finished {
                pad,
                end: end.and_then(|end| Ok(released.map(|()| end)?)),
                lasted,
                latency,
            }
        });
        let slot = Slot {
            controller: index,
            state: State::Playing(session, sender),
        };
        self.slots.insert(seat.min(self.slots.len()), slot);
        Ok(())
    }

    /// Handles sessions that ended. With `wait`, waits for all of them.
    fn collect_finished(&mut self, wait: bool) -> Result<()> {
        for seat in 0..self.slots.len() {
            let done = match &self.slots[seat].state {
                State::Playing(session, _) => wait || session.is_finished(),
                State::Idle(_) => false,
            };
            if !done {
                continue;
            }
            let Slot { controller, state } = self.slots.remove(seat);
            let State::Playing(session, _) = state else {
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
        self.active = Instant::now();
        let controller = &self.controllers[index];
        match end {
            End::Stopped => {}
            End::Restart => {
                self.resumed.insert(index);
                println!("{}: settings applied.", controller.name);
            }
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

    fn hold_compat(&mut self, index: usize) {
        if self.needs_compat[index] == Some(true) {
            let adapter = self.controllers[index].adapter;
            self.compat_until
                .insert(adapter, Instant::now() + COMPAT_HOLD);
        }
    }

    /// The settings affect every new connection of the adapter, so they are only changed while
    /// calling a controller that needs them and for a while after it connected.
    fn update_compat(&mut self, about_to_call: Option<usize>) {
        let mut wanted: BTreeSet<u16> = self
            .compat_until
            .iter()
            .filter(|(_, until)| Instant::now() < **until)
            .map(|(adapter, _)| *adapter)
            .collect();
        for index in [about_to_call, self.caller.calling()].into_iter().flatten() {
            if self.needs_compat[index] == Some(true) {
                wanted.insert(self.controllers[index].adapter);
            }
        }
        for adapter in &wanted {
            if self.compat.contains_key(adapter) {
                continue;
            }
            match CompatMode::enable(*adapter) {
                Ok(mode) => {
                    self.compat.insert(*adapter, mode);
                    self.compat_failed.remove(adapter);
                    if self.options.verbose {
                        println!("hci{adapter}: anti-disconnect settings on");
                    }
                }
                // Playing without them is better than not playing.
                Err(e) if self.compat_failed.insert(*adapter) => {
                    eprintln!("Could not turn on the anti-disconnect mode: {e:#}");
                }
                Err(_) => {}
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
    let mut command = process::Command::new(std::env::current_exe()?);
    command.args(["anti-disconnect", "on", "--mac", &controller.address]);
    if let Some((uid, gid)) = owner() {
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
