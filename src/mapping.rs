//! Translates input from the physical controller to the virtual pad.

use std::collections::BTreeMap;

use evdev::{AbsoluteAxisCode as Abs, EventType, InputEvent, KeyCode as Key};

use crate::{
    layout::{Layout, STICKS, TRIGGERS},
    profile::{Calibration, Control, Profile, Source},
};

/// Pads with a digital L2/R2 report a press from this trigger position on.
const TRIGGER_PRESSED: f64 = 0.1;

/// What the physical controller offers.
#[derive(Clone, Default)]
pub struct Capabilities {
    pub keys: Vec<u16>,
    /// Lowest and highest raw value of each axis.
    pub axes: BTreeMap<u16, (i32, i32)>,
}

pub fn is_hat(axis: u16) -> bool {
    (Abs::ABS_HAT0X.0..=Abs::ABS_HAT3Y.0).contains(&axis)
}

/// The usual Android layout, adjusted to the axes the controller has.
pub fn default_map(device: &Capabilities) -> BTreeMap<Source, Control> {
    let has = |axis: Abs| device.axes.contains_key(&axis.0);
    let mut map: BTreeMap<_, _> = [
        (Key::BTN_SOUTH, Control::A),
        (Key::BTN_EAST, Control::B),
        // Android controllers use the letter codes BTN_X and BTN_Y, aliased to these.
        (Key::BTN_NORTH, Control::X),
        (Key::BTN_WEST, Control::Y),
        (Key::BTN_TL, Control::L1),
        (Key::BTN_TR, Control::R1),
        (Key::BTN_TL2, Control::L2),
        (Key::BTN_TR2, Control::R2),
        (Key::BTN_SELECT, Control::Select),
        (Key::BTN_START, Control::Start),
        (Key::BTN_MODE, Control::Home),
        (Key::BTN_THUMBL, Control::L3),
        (Key::BTN_THUMBR, Control::R3),
    ]
    .into_iter()
    .filter(|(key, _)| device.keys.contains(&key.code()))
    .map(|(key, control)| (Source::Key(key.code()), control))
    .collect();

    let rx_is_stick = has(Abs::ABS_RX) && has(Abs::ABS_RY);
    let mut axes = vec![(Abs::ABS_X, Control::LeftX), (Abs::ABS_Y, Control::LeftY)];
    if rx_is_stick {
        axes.extend([
            (Abs::ABS_RX, Control::RightX),
            (Abs::ABS_RY, Control::RightY),
        ]);
    } else {
        axes.extend([
            (Abs::ABS_Z, Control::RightX),
            (Abs::ABS_RZ, Control::RightY),
        ]);
    }
    if has(Abs::ABS_BRAKE) || has(Abs::ABS_GAS) {
        axes.extend([(Abs::ABS_BRAKE, Control::L2), (Abs::ABS_GAS, Control::R2)]);
    } else if rx_is_stick {
        axes.extend([(Abs::ABS_Z, Control::L2), (Abs::ABS_RZ, Control::R2)]);
    }
    for (axis, control) in axes {
        if !has(axis) {
            continue;
        }
        if control.is_trigger() {
            // The digital button would jump straight to fully pressed.
            map.retain(|_, c| *c != control);
        }
        map.insert(Source::Axis(axis.0), control);
    }
    if has(Abs::ABS_HAT0X) {
        map.insert(Source::HatNegative(Abs::ABS_HAT0X.0), Control::Left);
        map.insert(Source::HatPositive(Abs::ABS_HAT0X.0), Control::Right);
    }
    if has(Abs::ABS_HAT0Y) {
        map.insert(Source::HatNegative(Abs::ABS_HAT0Y.0), Control::Up);
        map.insert(Source::HatPositive(Abs::ABS_HAT0Y.0), Control::Down);
    }
    map
}

struct Input {
    source: Source,
    control: Control,
    calibration: Calibration,
    value: f64,
}

pub struct Translator {
    layout: &'static Layout,
    inputs: Vec<Input>,
    /// Last value sent for each output, to skip repeats.
    sent: BTreeMap<(u16, u16), i32>,
}

impl Translator {
    pub fn new(profile: &Profile, device: &Capabilities) -> Self {
        let mut map = default_map(device);
        map.extend(&profile.map);
        let inputs = map
            .into_iter()
            .filter(|(_, control)| *control != Control::None)
            .map(|(source, control)| {
                let (min, max) = match source {
                    Source::Axis(axis) => device.axes.get(&axis).copied().unwrap_or((0, 255)),
                    _ => (0, 1),
                };
                Input {
                    source,
                    control,
                    calibration: profile
                        .calibration
                        .get(&source)
                        .copied()
                        .unwrap_or(Calibration::uncalibrated(min, max)),
                    value: 0.0,
                }
            })
            .collect();
        Self {
            layout: profile.pad.layout(),
            inputs,
            sent: BTreeMap::new(),
        }
    }

    /// Adds what has to be sent to the virtual pad for this event to `out`.
    pub fn translate(&mut self, event: InputEvent, out: &mut Vec<InputEvent>) {
        let (code, raw) = (event.code(), event.value());
        for i in 0..self.inputs.len() {
            let input = &mut self.inputs[i];
            let value = match (event.event_type(), input.source) {
                (EventType::KEY, Source::Key(key)) if key == code => f64::from(raw != 0),
                (EventType::ABSOLUTE, Source::Axis(axis)) if axis == code => {
                    if input.control.is_stick() {
                        input.calibration.stick(raw)
                    } else {
                        input.calibration.trigger(raw)
                    }
                }
                (EventType::ABSOLUTE, Source::HatNegative(axis)) if axis == code => {
                    f64::from(raw < 0)
                }
                (EventType::ABSOLUTE, Source::HatPositive(axis)) if axis == code => {
                    f64::from(raw > 0)
                }
                _ => continue,
            };
            input.value = value;
            let control = input.control;
            self.update(control, out);
        }
    }

    /// When several inputs drive the same control, the one pushed furthest wins.
    fn value(&self, control: Control) -> f64 {
        self.inputs
            .iter()
            .filter(|i| i.control == control)
            .map(|i| i.value)
            .fold(0.0, |a: f64, b| if b.abs() > a.abs() { b } else { a })
    }

    fn update(&mut self, control: Control, out: &mut Vec<InputEvent>) {
        let value = self.value(control);
        let hat = |neg, pos| i32::from(self.value(pos) > 0.5) - i32::from(self.value(neg) > 0.5);
        let axis = match control {
            Control::Left | Control::Right => {
                Some((Abs::ABS_HAT0X, hat(Control::Left, Control::Right)))
            }
            Control::Up | Control::Down => Some((Abs::ABS_HAT0Y, hat(Control::Up, Control::Down))),
            _ if control.is_stick() => STICKS
                .iter()
                .find(|(c, _)| *c == control)
                .map(|(_, axis)| (*axis, self.layout.stick(value))),
            _ if self.layout.analog_triggers => TRIGGERS
                .iter()
                .find(|(c, _)| *c == control)
                .map(|(_, axis)| (*axis, (value * 255.0).round() as i32)),
            _ => None,
        };
        if let Some((axis, raw)) = axis {
            self.send(EventType::ABSOLUTE, axis.0, raw, out);
        }
        if let Some((_, key)) = self.layout.buttons.iter().find(|(c, _)| *c == control) {
            let limit = if control.is_trigger() {
                TRIGGER_PRESSED
            } else {
                0.5
            };
            self.send(EventType::KEY, key.code(), i32::from(value > limit), out);
        }
    }

    fn send(&mut self, kind: EventType, code: u16, value: i32, out: &mut Vec<InputEvent>) {
        if self.sent.insert((kind.0, code), value) != Some(value) {
            out.push(InputEvent::new(kind.0, code, value));
        }
    }
}

/// All buttons released, all axes at rest.
pub fn neutral(layout: &Layout) -> Vec<InputEvent> {
    let keys = layout
        .buttons
        .iter()
        .map(|(_, key)| InputEvent::new(EventType::KEY.0, key.code(), 0));
    let axis = |axis: Abs, value| InputEvent::new(EventType::ABSOLUTE.0, axis.0, value);
    let sticks = STICKS.map(|(_, a)| axis(a, layout.stick(0.0)));
    let triggers = TRIGGERS
        .iter()
        .filter(|_| layout.analog_triggers)
        .map(|(_, a)| axis(*a, 0));
    let hats = [Abs::ABS_HAT0X, Abs::ABS_HAT0Y].map(|a| axis(a, 0));
    keys.chain(sticks).chain(triggers).chain(hats).collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::profile::PadType;

    /// The inputs a real Android-mode controller offered, recorded from its Linux device.
    pub fn android_pad() -> Capabilities {
        let analog = [
            Abs::ABS_X,
            Abs::ABS_Y,
            Abs::ABS_Z,
            Abs::ABS_RZ,
            Abs::ABS_GAS,
            Abs::ABS_BRAKE,
        ];
        Capabilities {
            keys: (0x130..=0x13f).collect(),
            axes: analog
                .iter()
                .map(|a| (a.0, (0, 255)))
                .chain([(Abs::ABS_HAT0X.0, (-1, 1)), (Abs::ABS_HAT0Y.0, (-1, 1))])
                .collect(),
        }
    }

    /// Sends (type, code, value) triples and returns what comes out.
    fn run(translator: &mut Translator, events: &[(EventType, u16, i32)]) -> Vec<(u16, u16, i32)> {
        let mut out = Vec::new();
        for (kind, code, value) in events {
            translator.translate(InputEvent::new(kind.0, *code, *value), &mut out);
        }
        out.iter()
            .map(|e| (e.event_type().0, e.code(), e.value()))
            .collect()
    }

    fn key(key: Key, value: i32) -> (u16, u16, i32) {
        (EventType::KEY.0, key.code(), value)
    }

    fn abs(axis: Abs, value: i32) -> (u16, u16, i32) {
        (EventType::ABSOLUTE.0, axis.0, value)
    }

    const KEY: EventType = EventType::KEY;
    const ABS: EventType = EventType::ABSOLUTE;

    #[test]
    fn face_buttons_keep_their_identity_on_xbox() {
        let mut t = Translator::new(&Profile::default(), &android_pad());
        for code in [0x130, 0x131, 0x133, 0x134] {
            assert_eq!(run(&mut t, &[(KEY, code, 1)]), [(KEY.0, code, 1)]);
        }
    }

    #[test]
    fn face_buttons_keep_their_position_on_playstation() {
        let profile = Profile {
            pad: PadType::PlayStation,
            ..Default::default()
        };
        let mut t = Translator::new(&profile, &android_pad());
        // X on the left becomes square, Y on top becomes triangle.
        assert_eq!(run(&mut t, &[(KEY, 0x133, 1)]), [key(Key::BTN_WEST, 1)]);
        assert_eq!(run(&mut t, &[(KEY, 0x134, 1)]), [key(Key::BTN_NORTH, 1)]);
    }

    #[test]
    fn android_only_buttons_and_digital_triggers_are_dropped() {
        let mut t = Translator::new(&Profile::default(), &android_pad());
        for code in [0x132, 0x135, 0x138, 0x139, 0x13f] {
            assert_eq!(run(&mut t, &[(KEY, code, 1)]), []);
        }
    }

    #[test]
    fn android_axes_go_to_the_right_places() {
        let mut t = Translator::new(&Profile::default(), &android_pad());
        let events = [
            (ABS, Abs::ABS_X.0, 0),
            (ABS, Abs::ABS_Z.0, 255),
            (ABS, Abs::ABS_RZ.0, 128),
            (ABS, Abs::ABS_BRAKE.0, 200),
            (ABS, Abs::ABS_GAS.0, 255),
        ];
        let expected = [
            abs(Abs::ABS_X, -32768),
            abs(Abs::ABS_RX, 32767),
            abs(Abs::ABS_RY, 0),
            abs(Abs::ABS_Z, 200),
            abs(Abs::ABS_RZ, 255),
        ];
        assert_eq!(run(&mut t, &events), expected);
    }

    #[test]
    fn controllers_with_xbox_style_axes_work_too() {
        let axes = [
            Abs::ABS_X,
            Abs::ABS_Y,
            Abs::ABS_RX,
            Abs::ABS_RY,
            Abs::ABS_Z,
            Abs::ABS_RZ,
        ];
        let device = Capabilities {
            keys: vec![0x130],
            axes: axes.iter().map(|a| (a.0, (0, 1023))).collect(),
        };
        let mut t = Translator::new(&Profile::default(), &device);
        let events = [(ABS, Abs::ABS_RX.0, 1023), (ABS, Abs::ABS_Z.0, 1023)];
        assert_eq!(
            run(&mut t, &events),
            [abs(Abs::ABS_RX, 32767), abs(Abs::ABS_Z, 255)]
        );
    }

    #[test]
    fn digital_triggers_work_when_there_is_no_analog_one() {
        let device = Capabilities {
            keys: vec![0x130, 0x138],
            ..Default::default()
        };
        let mut t = Translator::new(&Profile::default(), &device);
        assert_eq!(run(&mut t, &[(KEY, 0x138, 1)]), [abs(Abs::ABS_Z, 255)]);
    }

    #[test]
    fn switch_triggers_are_buttons() {
        let profile = Profile {
            pad: PadType::Switch,
            ..Default::default()
        };
        let mut t = Translator::new(&profile, &android_pad());
        let events = [(ABS, Abs::ABS_BRAKE.0, 5), (ABS, Abs::ABS_BRAKE.0, 200)];
        assert_eq!(
            run(&mut t, &events),
            [key(Key::BTN_TL2, 0), key(Key::BTN_TL2, 1)]
        );
    }

    #[test]
    fn dpad_directions_can_be_remapped_one_by_one() {
        let profile = Profile {
            map: [
                (Source::HatNegative(Abs::ABS_HAT0Y.0), Control::A),
                (Source::Key(0x130), Control::Up),
            ]
            .into(),
            ..Default::default()
        };
        let mut t = Translator::new(&profile, &android_pad());
        let events = [(ABS, Abs::ABS_HAT0Y.0, -1), (KEY, 0x130, 1)];
        assert_eq!(
            run(&mut t, &events),
            [
                key(Key::BTN_SOUTH, 1),
                abs(Abs::ABS_HAT0Y, 0),
                abs(Abs::ABS_HAT0Y, -1)
            ]
        );
    }

    #[test]
    fn two_inputs_on_one_control_do_not_release_each_other() {
        let profile = Profile {
            map: [(Source::Key(0x132), Control::A)].into(),
            ..Default::default()
        };
        let mut t = Translator::new(&profile, &android_pad());
        let events = [(KEY, 0x130, 1), (KEY, 0x132, 1), (KEY, 0x130, 0)];
        assert_eq!(run(&mut t, &events), [key(Key::BTN_SOUTH, 1)]);
        assert_eq!(run(&mut t, &[(KEY, 0x132, 0)]), [key(Key::BTN_SOUTH, 0)]);
    }

    #[test]
    fn key_repeat_is_not_forwarded() {
        let mut t = Translator::new(&Profile::default(), &android_pad());
        let events = [(KEY, 0x130, 1), (KEY, 0x130, 2)];
        assert_eq!(run(&mut t, &events).len(), 1);
    }
}
