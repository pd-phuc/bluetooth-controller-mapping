//! How each virtual pad type looks to Linux. Matches the kernel drivers of the real controllers,
//! which games, SDL and browsers have built-in layouts for.

use evdev::{AbsoluteAxisCode as Abs, KeyCode as Key};

use crate::profile::{Control, PadType};

pub struct Layout {
    pub name: &'static str,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
    pub buttons: &'static [(Control, Key)],
    /// Buttons the real controller has but AnyPad never presses. They keep the numbering right.
    pub unused: &'static [Key],
    pub stick_range: (i32, i32),
    pub analog_triggers: bool,
}

pub const STICKS: [(Control, Abs); 4] = [
    (Control::LeftX, Abs::ABS_X),
    (Control::LeftY, Abs::ABS_Y),
    (Control::RightX, Abs::ABS_RX),
    (Control::RightY, Abs::ABS_RY),
];
pub const TRIGGERS: [(Control, Abs); 2] = [(Control::L2, Abs::ABS_Z), (Control::R2, Abs::ABS_RZ)];

const XBOX: Layout = Layout {
    name: "Microsoft X-Box 360 pad",
    vendor: 0x045e,
    product: 0x028e,
    version: 0x0110,
    buttons: &[
        (Control::A, Key::BTN_SOUTH),
        (Control::B, Key::BTN_EAST),
        // The Xbox driver uses the letter codes BTN_X and BTN_Y, which Linux aliases to these.
        (Control::X, Key::BTN_NORTH),
        (Control::Y, Key::BTN_WEST),
        (Control::L1, Key::BTN_TL),
        (Control::R1, Key::BTN_TR),
        (Control::Select, Key::BTN_SELECT),
        (Control::Start, Key::BTN_START),
        (Control::Home, Key::BTN_MODE),
        (Control::L3, Key::BTN_THUMBL),
        (Control::R3, Key::BTN_THUMBR),
    ],
    unused: &[],
    stick_range: (-32768, 32767),
    analog_triggers: true,
};

const POSITIONAL: &[(Control, Key)] = &[
    (Control::A, Key::BTN_SOUTH),
    (Control::B, Key::BTN_EAST),
    (Control::X, Key::BTN_WEST),
    (Control::Y, Key::BTN_NORTH),
    (Control::L1, Key::BTN_TL),
    (Control::R1, Key::BTN_TR),
    (Control::L2, Key::BTN_TL2),
    (Control::R2, Key::BTN_TR2),
    (Control::Select, Key::BTN_SELECT),
    (Control::Start, Key::BTN_START),
    (Control::Home, Key::BTN_MODE),
    (Control::L3, Key::BTN_THUMBL),
    (Control::R3, Key::BTN_THUMBR),
];

const PLAYSTATION: Layout = Layout {
    name: "Sony Interactive Entertainment Wireless Controller",
    vendor: 0x054c,
    product: 0x09cc,
    version: 0x8111,
    buttons: POSITIONAL,
    unused: &[],
    stick_range: (0, 255),
    analog_triggers: true,
};

const SWITCH: Layout = Layout {
    name: "Nintendo Co., Ltd. Pro Controller",
    vendor: 0x057e,
    product: 0x2009,
    version: 0x8111,
    buttons: POSITIONAL,
    // The capture button.
    unused: &[Key::BTN_Z],
    stick_range: (-32767, 32767),
    analog_triggers: false,
};

impl PadType {
    pub fn layout(self) -> &'static Layout {
        match self {
            Self::Xbox => &XBOX,
            Self::PlayStation => &PLAYSTATION,
            Self::Switch => &SWITCH,
        }
    }
}

impl Layout {
    /// Raw value for a stick position from -1 to 1.
    pub fn stick(&self, value: f64) -> i32 {
        let (min, max) = self.stick_range;
        let center = min + (max - min + 1) / 2;
        let travel = f64::from(if value < 0.0 {
            center - min
        } else {
            max - center
        });
        center + (value * travel).round() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Button numbers as SDL and browsers count them: supported keys in code order.
    fn number(pad: PadType, control: Control) -> usize {
        let layout = pad.layout();
        let mut keys: Vec<_> = layout.buttons.iter().map(|(_, k)| k.code()).collect();
        keys.extend(layout.unused.iter().map(|k| k.code()));
        keys.sort_unstable();
        let key = layout.buttons.iter().find(|(c, _)| *c == control).unwrap();
        keys.iter().position(|k| *k == key.1.code()).unwrap()
    }

    #[test]
    fn button_numbers_match_sdl() {
        use Control::*;
        // From the built-in SDL mappings for these vendor, product and version numbers.
        let expected = [
            (
                PadType::Xbox,
                vec![(A, 0), (B, 1), (X, 2), (Y, 3), (L1, 4), (R1, 5)],
            ),
            (
                PadType::Xbox,
                vec![(Select, 6), (Start, 7), (Home, 8), (L3, 9), (R3, 10)],
            ),
            (
                PadType::PlayStation,
                vec![(A, 0), (B, 1), (X, 3), (Y, 2), (L1, 4), (R1, 5)],
            ),
            (
                PadType::PlayStation,
                vec![(Select, 8), (Start, 9), (Home, 10), (L3, 11), (R3, 12)],
            ),
            (
                PadType::Switch,
                vec![(A, 0), (B, 1), (X, 3), (Y, 2), (L1, 5), (R1, 6), (L2, 7)],
            ),
            (
                PadType::Switch,
                vec![
                    (R2, 8),
                    (Select, 9),
                    (Start, 10),
                    (Home, 11),
                    (L3, 12),
                    (R3, 13),
                ],
            ),
        ];
        for (pad, controls) in expected {
            for (control, index) in controls {
                assert_eq!(number(pad, control), index, "{pad:?} {control:?}");
            }
        }
    }

    #[test]
    fn sticks_reach_both_ends_and_rest_in_the_center() {
        let values = |pad: PadType| [-1.0, 0.0, 1.0].map(|v| pad.layout().stick(v));
        assert_eq!(values(PadType::Xbox), [-32768, 0, 32767]);
        assert_eq!(values(PadType::PlayStation), [0, 128, 255]);
        assert_eq!(values(PadType::Switch), [-32767, 0, 32767]);
    }
}
