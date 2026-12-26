//! Translates an Android-style controller to the Xbox 360 layout.

use evdev::{AbsInfo, AbsoluteAxisCode as Abs, EventType, InputEvent, KeyCode as Key};

/// Buttons an Xbox pad has. C, Z and digital L2/R2 are dropped because they shift the order.
pub const BUTTONS: [Key; 11] = [
    Key::BTN_SOUTH,
    Key::BTN_EAST,
    Key::BTN_NORTH,
    Key::BTN_WEST,
    Key::BTN_TL,
    Key::BTN_TR,
    Key::BTN_SELECT,
    Key::BTN_START,
    Key::BTN_MODE,
    Key::BTN_THUMBL,
    Key::BTN_THUMBR,
];

pub const STICKS: [Abs; 4] = [Abs::ABS_X, Abs::ABS_Y, Abs::ABS_RX, Abs::ABS_RY];
pub const TRIGGERS: [Abs; 2] = [Abs::ABS_Z, Abs::ABS_RZ];
pub const HATS: [Abs; 2] = [Abs::ABS_HAT0X, Abs::ABS_HAT0Y];

/// Value range of each axis on the original controller.
pub type Ranges = Vec<(Abs, AbsInfo)>;

pub fn map(event: InputEvent, ranges: &Ranges) -> Option<InputEvent> {
    match event.event_type() {
        EventType::KEY => {
            let known = BUTTONS.contains(&Key::new(event.code()));
            // Value 2 is key repeat, which Xbox pads do not send.
            (known && event.value() != 2).then_some(event)
        }
        EventType::ABSOLUTE => {
            let source = Abs(event.code());
            let info = ranges
                .iter()
                .find(|(code, _)| *code == source)
                .map(|(_, info)| info)?;
            let (target, low, high) = match source {
                Abs::ABS_X => (Abs::ABS_X, -32768, 32767),
                Abs::ABS_Y => (Abs::ABS_Y, -32768, 32767),
                Abs::ABS_Z => (Abs::ABS_RX, -32768, 32767),
                Abs::ABS_RZ => (Abs::ABS_RY, -32768, 32767),
                Abs::ABS_BRAKE => (Abs::ABS_Z, 0, 255),
                Abs::ABS_GAS => (Abs::ABS_RZ, 0, 255),
                Abs::ABS_HAT0X | Abs::ABS_HAT0Y => (source, -1, 1),
                _ => return None,
            };
            let value = scale(event.value(), info.minimum(), info.maximum(), low, high);
            Some(InputEvent::new(EventType::ABSOLUTE.0, target.0, value))
        }
        _ => None,
    }
}

fn scale(value: i32, min: i32, max: i32, low: i32, high: i32) -> i32 {
    if max <= min {
        return value.clamp(low, high);
    }
    let position = i64::from(value.clamp(min, max) - min);
    let span = i64::from(high - low);
    (i64::from(low) + position * span / i64::from(max - min)) as i32
}

/// All buttons released, all axes centered.
pub fn neutral() -> Vec<InputEvent> {
    let keys = BUTTONS
        .iter()
        .map(|k| InputEvent::new(EventType::KEY.0, k.code(), 0));
    let axes = STICKS
        .iter()
        .chain(&TRIGGERS)
        .chain(&HATS)
        .map(|a| InputEvent::new(EventType::ABSOLUTE.0, a.0, 0));
    keys.chain(axes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges() -> Ranges {
        let byte = AbsInfo::new(0, 0, 255, 0, 0, 0);
        let hat = AbsInfo::new(0, -1, 1, 0, 0, 0);
        [
            Abs::ABS_X,
            Abs::ABS_Y,
            Abs::ABS_Z,
            Abs::ABS_RZ,
            Abs::ABS_GAS,
            Abs::ABS_BRAKE,
        ]
        .map(|a| (a, byte))
        .into_iter()
        .chain([(Abs::ABS_HAT0X, hat), (Abs::ABS_HAT0Y, hat)])
        .collect()
    }

    fn axis(code: Abs, value: i32) -> Option<(Abs, i32)> {
        map(
            InputEvent::new(EventType::ABSOLUTE.0, code.0, value),
            &ranges(),
        )
        .map(|e| (Abs(e.code()), e.value()))
    }

    fn button(code: u16) -> Option<u16> {
        map(InputEvent::new(EventType::KEY.0, code, 1), &ranges()).map(|e| e.code())
    }

    #[test]
    fn face_buttons_keep_their_identity() {
        // Codes recorded while pressing A, B, X, Y on a T1s.
        for code in [0x130, 0x131, 0x133, 0x134] {
            assert_eq!(button(code), Some(code));
        }
    }

    #[test]
    fn android_only_buttons_are_dropped() {
        for code in [0x132, 0x135, 0x138, 0x139, 0x13f] {
            assert_eq!(button(code), None);
        }
    }

    #[test]
    fn sticks_cover_full_range_and_rest_near_center() {
        assert_eq!(axis(Abs::ABS_X, 0), Some((Abs::ABS_X, -32768)));
        assert_eq!(axis(Abs::ABS_X, 255), Some((Abs::ABS_X, 32767)));
        assert_eq!(axis(Abs::ABS_Z, 0x80), Some((Abs::ABS_RX, 128)));
        assert_eq!(axis(Abs::ABS_RZ, 0x80), Some((Abs::ABS_RY, 128)));
    }

    #[test]
    fn triggers_are_analog_and_on_the_right_side() {
        assert_eq!(axis(Abs::ABS_BRAKE, 200), Some((Abs::ABS_Z, 200)));
        assert_eq!(axis(Abs::ABS_GAS, 255), Some((Abs::ABS_RZ, 255)));
    }

    #[test]
    fn dpad_passes_through() {
        assert_eq!(axis(Abs::ABS_HAT0X, -1), Some((Abs::ABS_HAT0X, -1)));
        assert_eq!(axis(Abs::ABS_HAT0Y, 1), Some((Abs::ABS_HAT0Y, 1)));
        assert_eq!(axis(Abs::ABS_HAT0Y, 0), Some((Abs::ABS_HAT0Y, 0)));
    }
}
