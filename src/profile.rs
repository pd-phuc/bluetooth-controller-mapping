//! Per-controller settings: layout, virtual pad type, calibration and connection quirks.

use std::{
    collections::BTreeMap, ffi::CStr, fmt, fs, io, path::PathBuf, str::FromStr, sync::OnceLock,
};

use anyhow::{Context, Result, anyhow, bail};
use evdev::{AbsoluteAxisCode, KeyCode};
use serde::{Deserialize, Serialize};

/// What games see.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PadType {
    #[default]
    Xbox,
    PlayStation,
    Switch,
}

impl FromStr for PadType {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "xbox" => Ok(Self::Xbox),
            "playstation" | "ps" => Ok(Self::PlayStation),
            "switch" => Ok(Self::Switch),
            _ => bail!("unknown pad type {s:?}; use xbox, playstation or switch"),
        }
    }
}

/// A control on the virtual pad. Face buttons use Xbox names and are positional: `a` is the bottom
/// button, `b` right, `x` left, `y` top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    Select,
    Start,
    Home,
    L3,
    R3,
    Up,
    Down,
    Left,
    Right,
    LeftX,
    LeftY,
    RightX,
    RightY,
    /// Ignore this input.
    None,
}

impl Control {
    pub const ALL: [(Control, &'static str); 21] = [
        (Control::A, "a"),
        (Control::B, "b"),
        (Control::X, "x"),
        (Control::Y, "y"),
        (Control::L1, "l1"),
        (Control::R1, "r1"),
        (Control::L2, "l2"),
        (Control::R2, "r2"),
        (Control::Select, "select"),
        (Control::Start, "start"),
        (Control::Home, "home"),
        (Control::L3, "l3"),
        (Control::R3, "r3"),
        (Control::Up, "up"),
        (Control::Down, "down"),
        (Control::Left, "left"),
        (Control::Right, "right"),
        (Control::LeftX, "left_x"),
        (Control::LeftY, "left_y"),
        (Control::RightX, "right_x"),
        (Control::RightY, "right_y"),
    ];

    pub fn is_stick(self) -> bool {
        matches!(
            self,
            Self::LeftX | Self::LeftY | Self::RightX | Self::RightY
        )
    }

    pub fn is_trigger(self) -> bool {
        matches!(self, Self::L2 | Self::R2)
    }
}

impl FromStr for Control {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::ALL
            .iter()
            .find(|(_, name)| *name == s)
            .map(|(control, _)| *control)
            .ok_or_else(|| {
                let names: Vec<_> = Self::ALL.iter().map(|(_, name)| *name).collect();
                anyhow!("unknown control {s:?}; use one of: {}", names.join(", "))
            })
    }
}

/// An input on the physical controller. Hat axes count as two separate inputs.
/// Written with the Linux names, e.g. `BTN_SOUTH`, `ABS_X`, `ABS_HAT0X-`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Source {
    Key(u16),
    Axis(u16),
    HatNegative(u16),
    HatPositive(u16),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let axis = |code: u16| {
            let name = format!("{:?}", AbsoluteAxisCode(code));
            match AbsoluteAxisCode::from_str(&name) {
                Ok(_) => name,
                Err(_) => format!("axis:{code}"),
            }
        };
        match *self {
            Self::Key(code) => {
                let name = format!("{:?}", KeyCode::new(code));
                match KeyCode::from_str(&name) {
                    Ok(_) => f.write_str(&name),
                    Err(_) => write!(f, "key:{code}"),
                }
            }
            Self::Axis(code) => f.write_str(&axis(code)),
            Self::HatNegative(code) => write!(f, "{}-", axis(code)),
            Self::HatPositive(code) => write!(f, "{}+", axis(code)),
        }
    }
}

impl From<Source> for String {
    fn from(source: Source) -> Self {
        source.to_string()
    }
}

impl TryFrom<String> for Source {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let unknown = || format!("unknown input {s:?}");
        let axis = |name: &str| match name.strip_prefix("axis:") {
            Some(number) => number.parse().map_err(|_| unknown()),
            None => AbsoluteAxisCode::from_str(name)
                .map(|a| a.0)
                .map_err(|_| unknown()),
        };
        if let Some(number) = s.strip_prefix("key:") {
            number.parse().map(Self::Key).map_err(|_| unknown())
        } else if let Some(name) = s.strip_suffix('-') {
            axis(name).map(Self::HatNegative)
        } else if let Some(name) = s.strip_suffix('+') {
            axis(name).map(Self::HatPositive)
        } else if s.starts_with("ABS_") || s.starts_with("axis:") {
            axis(&s).map(Self::Axis)
        } else {
            KeyCode::from_str(&s)
                .map(|k| Self::Key(k.code()))
                .map_err(|_| unknown())
        }
    }
}

/// Raw values of one axis. `min` may be larger than `max` for a reversed axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Calibration {
    pub min: i32,
    pub center: i32,
    pub max: i32,
    /// Share of the travel around the resting position that counts as no movement, 0 to 0.9.
    #[serde(default)]
    pub deadzone: f64,
}

impl Calibration {
    pub fn uncalibrated(min: i32, max: i32) -> Self {
        Self {
            min,
            // 0..255 rests at 128, not 127.
            center: min + (max - min + 1) / 2,
            max,
            deadzone: 0.0,
        }
    }

    /// Stick position from -1 to 1.
    pub fn stick(&self, raw: i32) -> f64 {
        let offset = f64::from(raw) - f64::from(self.center);
        let up = f64::from(self.max) - f64::from(self.center);
        let down = f64::from(self.center) - f64::from(self.min);
        let travel = if (offset < 0.0) == (up < 0.0) {
            up
        } else {
            down
        };
        self.apply_deadzone(offset / travel)
    }

    /// Trigger position from 0 to 1.
    pub fn trigger(&self, raw: i32) -> f64 {
        let travel = f64::from(self.max) - f64::from(self.min);
        self.apply_deadzone((f64::from(raw) - f64::from(self.min)) / travel)
            .max(0.0)
    }

    fn apply_deadzone(&self, value: f64) -> f64 {
        if !value.is_finite() {
            return 0.0;
        }
        let deadzone = self.deadzone.clamp(0.0, 0.9);
        let size = ((value.abs().min(1.0) - deadzone) / (1.0 - deadzone)).max(0.0);
        size.copysign(value)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub pad: PadType,
    /// Use basic Bluetooth packets while connecting. Unset until a drop shows it is needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anti_disconnect: Option<bool>,
    /// Changes to the default layout.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub map: BTreeMap<Source, Control>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub calibration: BTreeMap<Source, Calibration>,
}

impl Profile {
    /// The saved profile, or the defaults if there is none.
    pub fn load(address: &str) -> Result<Self> {
        let path = path(address)?;
        match fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("invalid profile {}", path.display()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("could not read {}", path.display())),
        }
    }

    pub fn save(&self, address: &str) -> Result<PathBuf> {
        let path = path(address)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // Rename so an interrupted write never leaves half a profile.
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, toml::to_string(self)?)
            .and_then(|()| fs::rename(&temporary, &path))
            .with_context(|| format!("could not write {}", path.display()))?;
        Ok(path)
    }
}

fn path(address: &str) -> Result<PathBuf> {
    let file = format!("{}.toml", address.to_lowercase().replace(':', "-"));
    Ok(config_dir()?.join("anypad/controllers").join(file))
}

/// The directory of the user AnyPad works for, also when it runs as root.
pub fn config_dir() -> Result<PathBuf> {
    if let Some((uid, _)) = owner() {
        let entry = unsafe { libc::getpwuid(uid) };
        if entry.is_null() {
            bail!("could not find the home directory of user {uid}");
        }
        let home = unsafe { CStr::from_ptr((*entry).pw_dir) };
        return Ok(PathBuf::from(home.to_str()?).join(".config"));
    }
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    set("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(set("HOME")?).join(".config")))
        .context("HOME is not set")
}

static OWNER: OnceLock<(u32, u32)> = OnceLock::new();

/// Use the settings of this user, for running as a service.
pub fn set_owner(name: &str) -> Result<()> {
    let c_name = std::ffi::CString::new(name)?;
    let entry = unsafe { libc::getpwnam(c_name.as_ptr()) };
    if entry.is_null() {
        bail!("no user called {name:?}");
    }
    let ids = unsafe { ((*entry).pw_uid, (*entry).pw_gid) };
    let _ = OWNER.set(ids);
    Ok(())
}

/// The user a root process works for: the one given with --user, or the one that called sudo.
pub fn owner() -> Option<(u32, u32)> {
    OWNER.get().copied().or_else(sudo_user)
}

/// User and group that called sudo, if any.
pub fn sudo_user() -> Option<(u32, u32)> {
    if unsafe { libc::geteuid() } != 0 {
        return None;
    }
    let id = |name| std::env::var(name).ok()?.parse().ok();
    Some((id("SUDO_UID")?, id("SUDO_GID")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_survives_a_round_trip() {
        let profile = Profile {
            pad: PadType::PlayStation,
            anti_disconnect: Some(true),
            map: [
                (Source::Key(0x130), Control::B),
                (Source::Key(0x13f), Control::None),
                (Source::HatNegative(16), Control::Left),
                (Source::Axis(0), Control::RightX),
            ]
            .into(),
            calibration: [(
                Source::Axis(0),
                Calibration {
                    min: 3,
                    center: 120,
                    max: 250,
                    deadzone: 0.05,
                },
            )]
            .into(),
        };
        let text = toml::to_string(&profile).unwrap();
        assert!(text.contains("BTN_SOUTH = \"b\""), "{text}");
        assert!(text.contains("ABS_HAT0X- = \"left\""), "{text}");
        assert_eq!(toml::from_str::<Profile>(&text).unwrap(), profile);
    }

    #[test]
    fn typos_are_reported() {
        assert!(toml::from_str::<Profile>("[map]\nBTN_SUOTH = \"a\"").is_err());
        assert!(toml::from_str::<Profile>("pda = \"xbox\"").is_err());
    }

    #[test]
    fn calibration_recenters_a_drifting_stick() {
        let drifting = Calibration {
            min: 10,
            center: 150,
            max: 240,
            deadzone: 0.0,
        };
        assert_eq!(drifting.stick(150), 0.0);
        assert_eq!(drifting.stick(10), -1.0);
        assert_eq!(drifting.stick(240), 1.0);
        assert_eq!(drifting.stick(0), -1.0);
    }

    #[test]
    fn deadzone_hides_noise_but_keeps_the_full_range() {
        let c = Calibration {
            deadzone: 0.1,
            ..Calibration::uncalibrated(0, 255)
        };
        assert_eq!(c.stick(135), 0.0);
        assert_eq!(c.stick(255), 1.0);
        assert!(c.stick(145) > 0.0 && c.stick(145) < 0.05);
    }

    #[test]
    fn reversed_axes_work() {
        let c = Calibration {
            min: 255,
            center: 128,
            max: 0,
            deadzone: 0.0,
        };
        assert_eq!(c.stick(0), 1.0);
        assert_eq!(c.stick(255), -1.0);
        assert_eq!(c.trigger(255), 0.0);
        assert_eq!(c.trigger(0), 1.0);
    }

    #[test]
    fn broken_calibration_does_not_produce_garbage() {
        let c = Calibration {
            min: 5,
            center: 5,
            max: 5,
            deadzone: 2.0,
        };
        assert_eq!(c.trigger(5), 0.0);
        assert!(c.stick(9).abs() <= 1.0);
    }
}
