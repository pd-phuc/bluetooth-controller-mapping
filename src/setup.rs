//! Guided button mapping and calibration. Works without root.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, IsTerminal},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use evdev::{EventType, InputEvent};

use crate::{
    bluez::Controller,
    connect::Caller,
    control::RemotePad,
    hide,
    mapping::{Capabilities, default_map, is_hat},
    pad::{Input, PhysicalPad},
    profile::{Calibration, Control, Profile, Source},
    run::{STOP, stopping},
    session::TICK,
};

/// A connected controller that is waited for again when the connection drops. Comes from the
/// running AnyPad if there is one, otherwise directly from Linux.
struct Live {
    pad: Box<dyn Input>,
    address: String,
}

impl Live {
    fn connect(mac: Option<&str>) -> Result<Self> {
        if !io::stdin().is_terminal() {
            bail!("this needs a terminal");
        }
        println!("Waiting for a controller, turn it on...");
        let (pad, address, name) = open(mac)?;
        println!("Using {name}.");
        Ok(Self { pad, address })
    }

    fn read(&mut self) -> Result<Vec<InputEvent>> {
        if stopping() {
            bail!("stopped, nothing was saved");
        }
        if let Ok(events) = self.pad.read(Duration::from_millis(50)) {
            return Ok(events);
        }
        println!("  Connection lost, waiting for the controller...");
        self.pad = open(Some(&self.address))?.0;
        println!("  Connected again, go on.");
        Ok(Vec::new())
    }

    /// Axis positions are only known after the first report.
    fn wait_for_press(&mut self) -> Result<()> {
        println!("Press any button on the controller to begin.");
        loop {
            let events = self.read()?;
            if events.iter().any(|e| e.event_type() == EventType::KEY) {
                return Ok(());
            }
        }
    }

    fn axes(&self) -> Result<BTreeMap<u16, i32>> {
        let state = self.pad.state()?;
        Ok(state
            .iter()
            .filter(|e| e.event_type() == EventType::ABSOLUTE)
            .map(|e| (e.code(), e.value()))
            .collect())
    }

    /// Lets the controller settle for this long.
    fn wait(&mut self, duration: Duration) -> Result<()> {
        let until = Instant::now() + duration;
        while Instant::now() < until {
            self.read()?;
        }
        Ok(())
    }
}

/// Input, address and name of the first controller that connects.
fn open(mac: Option<&str>) -> Result<(Box<dyn Input>, String, String)> {
    if let Some(pad) = RemotePad::borrow(mac, &STOP)? {
        let (address, name) = (pad.address.clone(), pad.name.clone());
        return Ok((Box::new(pad), address, name));
    }
    if hide::active() {
        bail!("the last AnyPad did not exit cleanly; start it once more, then try again");
    }
    let controllers = Controller::paired(mac)?;
    let mut caller = Caller::new(false);
    while !stopping() {
        let mut offline = Vec::new();
        for (index, controller) in controllers.iter().enumerate() {
            if !controller.connected() {
                offline.push(index);
            } else if let Some(pad) = PhysicalPad::open(&controller.address)? {
                let (address, name) = (controller.address.clone(), controller.name.clone());
                return Ok((Box::new(pad), address, name));
            }
        }
        caller.collect();
        if let Some(index) = caller.next(&offline) {
            caller.call(index, &controllers[index]);
        }
        thread::sleep(TICK);
    }
    bail!("stopped, nothing was saved")
}

fn enter_pressed() -> bool {
    let mut poll = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let ready = unsafe { libc::poll(&mut poll, 1, 0) } > 0;
    ready && io::stdin().read_line(&mut String::new()).is_ok()
}

/// An input the user moved. `reversed` means its raw value went down.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Candidate {
    source: Source,
    reversed: bool,
}

/// Recognizes which inputs are being pressed or pushed away from rest.
struct Detector {
    ranges: BTreeMap<u16, (i32, i32)>,
    rest: BTreeMap<u16, i32>,
    held: BTreeSet<Source>,
}

impl Detector {
    fn new(device: &Capabilities, rest: BTreeMap<u16, i32>) -> Self {
        Self {
            ranges: device.axes.clone(),
            rest,
            held: BTreeSet::new(),
        }
    }

    fn feed(&mut self, event: &InputEvent) -> Option<Candidate> {
        let (code, value) = (event.code(), event.value());
        match event.event_type() {
            EventType::KEY => self.set(Source::Key(code), value != 0, false),
            EventType::ABSOLUTE if is_hat(code) => {
                let negative = self.set(Source::HatNegative(code), value < 0, false);
                let positive = self.set(Source::HatPositive(code), value > 0, false);
                negative.or(positive)
            }
            EventType::ABSOLUTE => {
                let (min, max) = *self.ranges.get(&code)?;
                let moved = i64::from(value) - i64::from(*self.rest.get(&code)?);
                let range = i64::from(max) - i64::from(min);
                let far = moved.abs() * 10 > range * 4;
                self.set(Source::Axis(code), far, moved < 0)
            }
            _ => None,
        }
    }

    fn set(&mut self, source: Source, active: bool, reversed: bool) -> Option<Candidate> {
        if active {
            let new = self.held.insert(source);
            new.then_some(Candidate { source, reversed })
        } else {
            self.held.remove(&source);
            None
        }
    }
}

/// One press can move several inputs, e.g. a trigger with both a button and an axis.
fn choose(control: Control, candidates: &[Candidate]) -> Option<Candidate> {
    let rank = |c: &&Candidate| match (c.source, control) {
        (Source::Axis(_), c) if c.is_stick() || c.is_trigger() => 0,
        (Source::Key(_), _) => 1,
        (Source::HatNegative(_) | Source::HatPositive(_), _) => 2,
        (Source::Axis(_), _) => 3,
    };
    candidates
        .iter()
        .filter(|c| !control.is_stick() || matches!(c.source, Source::Axis(_)))
        .min_by_key(rank)
        .copied()
}

/// Makes `candidate` the only input for `control`.
fn assign(profile: &mut Profile, device: &Capabilities, control: Control, candidate: Candidate) {
    let defaults = default_map(device);
    let mut current = defaults.clone();
    current.extend(&profile.map);
    for (source, target) in current {
        if target == control {
            profile.map.insert(source, Control::None);
        }
    }
    profile.map.insert(candidate.source, control);
    // Only store what differs from the default.
    profile
        .map
        .retain(|source, target| match defaults.get(source) {
            Some(default) => default != target,
            None => *target != Control::None,
        });

    let Source::Axis(axis) = candidate.source else {
        return;
    };
    let saved = profile.calibration.get(&candidate.source).copied();
    if saved.is_some_and(|c| (c.min > c.max) == candidate.reversed)
        || (saved.is_none() && !candidate.reversed)
    {
        return;
    }
    let (min, max) = device.axes.get(&axis).copied().unwrap_or((0, 255));
    let base = saved.unwrap_or(Calibration::uncalibrated(min, max));
    let flipped = Calibration {
        min: base.max,
        max: base.min,
        ..base
    };
    profile.calibration.insert(candidate.source, flipped);
}

fn prompt(control: Control) -> String {
    match control {
        Control::A => "Press A (bottom button)".into(),
        Control::B => "Press B (right button)".into(),
        Control::X => "Press X (left button)".into(),
        Control::Y => "Press Y (top button)".into(),
        Control::L3 => "Press the left stick in".into(),
        Control::R3 => "Press the right stick in".into(),
        Control::Up | Control::Down | Control::Left | Control::Right => {
            format!("Press D-pad {}", name(control))
        }
        Control::LeftX => "Push the left stick to the RIGHT".into(),
        Control::LeftY => "Pull the left stick DOWN".into(),
        Control::RightX => "Push the right stick to the RIGHT".into(),
        Control::RightY => "Pull the right stick DOWN".into(),
        _ => format!("Press {}", name(control).to_uppercase()),
    }
}

fn name(control: Control) -> &'static str {
    let found = Control::ALL.iter().find(|(c, _)| *c == control);
    found.map_or("none", |(_, name)| name)
}

/// Asks for each control in turn; all of them if `controls` is empty.
pub fn map(mac: Option<&str>, controls: &[Control]) -> Result<()> {
    let all: Vec<_> = Control::ALL.iter().map(|(c, _)| *c).collect();
    let controls = if controls.is_empty() { &all } else { controls };

    let mut live = Live::connect(mac)?;
    let address = live.address.clone();
    let mut profile = Profile::load(&address)?;
    live.wait_for_press()?;
    println!("Let go of everything...");
    live.wait(Duration::from_secs(1))?;
    let device = live.pad.capabilities().clone();
    let mut detector = Detector::new(&device, live.axes()?);

    println!("To skip a control, press Enter on the keyboard.");
    for control in controls {
        println!("{}", prompt(*control));
        match ask(&mut live, &mut detector, *control)? {
            Some(candidate) => {
                println!("  {}", candidate.source);
                assign(&mut profile, &device, *control, candidate);
            }
            None => println!("  skipped"),
        }
    }
    let path = profile.save(&address)?;
    println!("Saved to {}.", path.display());
    Ok(())
}

fn ask(live: &mut Live, detector: &mut Detector, control: Control) -> Result<Option<Candidate>> {
    let mut candidates = Vec::new();
    let mut decide_at: Option<Instant> = None;
    let chosen = loop {
        for event in live.read()? {
            candidates.extend(detector.feed(&event));
        }
        if let Some(chosen) = choose(control, &candidates) {
            // Give the other inputs of the same press time to arrive.
            let at = *decide_at.get_or_insert(Instant::now() + Duration::from_millis(300));
            if Instant::now() >= at {
                break Some(chosen);
            }
        } else if enter_pressed() {
            break None;
        }
    };
    let give_up = Instant::now() + Duration::from_secs(3);
    while !detector.held.is_empty() && Instant::now() < give_up {
        for event in live.read()? {
            detector.feed(&event);
        }
    }
    detector.held.clear();
    Ok(chosen)
}

/// Lowest and highest value seen.
type Span = (i32, i32);

fn extend(spans: &mut BTreeMap<u16, Span>, axis: u16, value: i32) {
    let span = spans.entry(axis).or_insert((value, value));
    *span = (span.0.min(value), span.1.max(value));
}

/// Calibration for one axis, or `None` if it was not moved far enough to tell.
fn measure(
    control: Control,
    range: Span,
    rest: Span,
    moved: Span,
    reversed: bool,
) -> Option<Calibration> {
    let full = f64::from(range.1) - f64::from(range.0);
    let center = rest.0 + (rest.1 - rest.0) / 2;
    let noise = f64::from(rest.1 - rest.0) / 2.0;
    let below = f64::from(center - moved.0);
    let above = f64::from(moved.1 - center);
    if control.is_stick() {
        if below < full * 0.25 || above < full * 0.25 {
            return None;
        }
        let (min, max) = if reversed { (moved.1, moved.0) } else { moved };
        return Some(Calibration {
            min,
            center,
            max,
            deadzone: (2.0 * noise / below.min(above)).clamp(0.03, 0.25),
        });
    }
    let travel = below.max(above);
    if travel < full * 0.25 {
        return None;
    }
    Some(Calibration {
        min: center,
        center,
        max: if above >= below { moved.1 } else { moved.0 },
        deadzone: (2.0 * noise / travel).clamp(0.03, 0.25),
    })
}

pub fn calibrate(mac: Option<&str>) -> Result<()> {
    let mut live = Live::connect(mac)?;
    let address = live.address.clone();
    let mut profile = Profile::load(&address)?;
    live.wait_for_press()?;

    println!("Let go of both sticks and triggers for 3 seconds...");
    live.wait(Duration::from_secs(1))?;
    let mut rest = BTreeMap::new();
    for (axis, value) in live.axes()? {
        extend(&mut rest, axis, value);
    }
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        record(&live.read()?, &mut rest);
    }

    println!("Circle both sticks along the edge a few times and press both triggers all the way.");
    println!("Then press Enter on the keyboard.");
    let mut moved = rest.clone();
    while !enter_pressed() {
        record(&live.read()?, &mut moved);
    }

    let mut map = default_map(live.pad.capabilities());
    map.extend(&profile.map);
    for (source, control) in map {
        let Source::Axis(axis) = source else { continue };
        if !control.is_stick() && !control.is_trigger() {
            continue;
        }
        let (Some(range), Some(rest), Some(moved)) = (
            live.pad.capabilities().axes.get(&axis),
            rest.get(&axis),
            moved.get(&axis),
        ) else {
            continue;
        };
        let reversed = profile
            .calibration
            .get(&source)
            .is_some_and(|c| c.min > c.max);
        match measure(control, *range, *rest, *moved, reversed) {
            Some(calibration) => {
                println!(
                    "  {}: rest {}, range {} to {}",
                    name(control),
                    calibration.center,
                    moved.0,
                    moved.1
                );
                profile.calibration.insert(source, calibration);
            }
            None => println!("  {}: not moved far enough, unchanged", name(control)),
        }
    }
    let path = profile.save(&address)?;
    println!("Saved to {}.", path.display());
    Ok(())
}

fn record(events: &[InputEvent], spans: &mut BTreeMap<u16, Span>) {
    for event in events {
        if event.event_type() == EventType::ABSOLUTE {
            extend(spans, event.code(), event.value());
        }
    }
}

#[cfg(test)]
mod tests {
    use evdev::AbsoluteAxisCode as Abs;

    use super::*;
    use crate::mapping::{Translator, tests::android_pad};

    fn detector() -> Detector {
        let rest = [(Abs::ABS_X.0, 128), (Abs::ABS_BRAKE.0, 0)].into();
        Detector::new(&android_pad(), rest)
    }

    fn event(kind: EventType, code: u16, value: i32) -> InputEvent {
        InputEvent::new(kind.0, code, value)
    }

    fn plain(source: Source) -> Candidate {
        Candidate {
            source,
            reversed: false,
        }
    }

    #[test]
    fn small_stick_movements_are_ignored() {
        let mut d = detector();
        assert_eq!(d.feed(&event(EventType::ABSOLUTE, 0, 150)), None);
        let found = d.feed(&event(EventType::ABSOLUTE, 0, 250));
        assert_eq!(found, Some(plain(Source::Axis(0))));
        d.feed(&event(EventType::ABSOLUTE, 0, 130));
        assert!(d.held.is_empty());
    }

    #[test]
    fn hat_directions_are_told_apart() {
        let hat = Abs::ABS_HAT0Y.0;
        let found = detector().feed(&event(EventType::ABSOLUTE, hat, -1));
        assert_eq!(found, Some(plain(Source::HatNegative(hat))));
    }

    #[test]
    fn analog_triggers_win_over_their_button() {
        let key = plain(Source::Key(0x138));
        let axis = plain(Source::Axis(Abs::ABS_BRAKE.0));
        assert_eq!(choose(Control::L2, &[key, axis]), Some(axis));
        assert_eq!(choose(Control::A, &[axis, key]), Some(key));
        assert_eq!(choose(Control::LeftX, &[key]), None);
    }

    #[test]
    fn swapping_two_buttons_stores_only_the_swap() {
        let device = android_pad();
        let mut profile = Profile::default();
        assign(&mut profile, &device, Control::A, plain(Source::Key(0x131)));
        assign(&mut profile, &device, Control::B, plain(Source::Key(0x130)));
        let expected = [
            (Source::Key(0x130), Control::B),
            (Source::Key(0x131), Control::A),
        ];
        assert_eq!(profile.map, expected.into());
    }

    #[test]
    fn confirming_the_default_layout_stores_nothing() {
        let device = android_pad();
        let mut profile = Profile::default();
        for (source, control) in default_map(&device) {
            assign(&mut profile, &device, control, plain(source));
        }
        assert_eq!(profile, Profile::default());
    }

    #[test]
    fn a_reversed_stick_is_corrected() {
        let device = android_pad();
        let mut profile = Profile::default();
        let candidate = Candidate {
            source: Source::Axis(0),
            reversed: true,
        };
        assign(&mut profile, &device, Control::LeftX, candidate);
        let mut out = Vec::new();
        Translator::new(&profile, &device).translate(event(EventType::ABSOLUTE, 0, 0), &mut out);
        assert_eq!(out[0].value(), 32767);
        // Doing it again must not flip it back.
        let before = profile.clone();
        assign(&mut profile, &device, Control::LeftX, candidate);
        assert_eq!(profile, before);
    }

    #[test]
    fn calibration_fixes_an_off_center_stick() {
        let c = measure(Control::LeftX, (0, 255), (150, 154), (20, 250), false).unwrap();
        assert_eq!((c.min, c.center, c.max), (20, 152, 250));
        assert_eq!(c.stick(150), 0.0);
        assert_eq!(c.stick(20), -1.0);
        assert_eq!(c.stick(250), 1.0);
    }

    #[test]
    fn triggers_calibrate_from_rest_to_full() {
        let c = measure(Control::L2, (0, 255), (4, 4), (4, 230), false).unwrap();
        assert_eq!(c.trigger(4), 0.0);
        assert_eq!(c.trigger(230), 1.0);
    }

    #[test]
    fn untouched_axes_are_not_calibrated() {
        assert!(measure(Control::LeftX, (0, 255), (128, 128), (120, 255), false).is_none());
        assert!(measure(Control::L2, (0, 255), (0, 0), (0, 10), false).is_none());
    }
}
