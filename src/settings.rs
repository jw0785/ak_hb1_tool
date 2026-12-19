//! The HB1's settings: what each value means and how it looks on the wire.
//! A setting is read from READ_KEY and written to READ_KEY - 1, both as ASCII text.
//! Decoded from captures of the Android app changing each one.

pub trait Setting: Sized + Copy {
    const READ_KEY: u16;
    const WRITE_KEY: u16 = Self::READ_KEY - 1;
    fn decode(text: &str) -> Option<Self>;
    fn encode(self) -> String;
}

pub const VOLUME_MAX: u8 = 50;

/// 0..=50. Wire: three digits, "016".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume(u8);

impl Volume {
    pub fn new(level: u8) -> Option<Self> {
        (level <= VOLUME_MAX).then_some(Volume(level))
    }
    pub fn level(self) -> u8 {
        self.0
    }
}

impl Setting for Volume {
    const READ_KEY: u16 = 0x0054;
    fn decode(text: &str) -> Option<Self> {
        Volume::new(text.parse().ok()?)
    }
    fn encode(self) -> String {
        format!("{:03}", self.0)
    }
}

// On/off settings. Wire: "1" = off, "2" = on.
fn decode_on_off(text: &str) -> Option<bool> {
    match text {
        "1" => Some(false),
        "2" => Some(true),
        _ => None,
    }
}

fn encode_on_off(on: bool) -> String {
    if on { "2" } else { "1" }.into()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChargingMode(pub bool);

impl Setting for ChargingMode {
    const READ_KEY: u16 = 0x0048;
    fn decode(text: &str) -> Option<Self> {
        decode_on_off(text).map(Self)
    }
    fn encode(self) -> String {
        encode_on_off(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CarMode(pub bool);

impl Setting for CarMode {
    const READ_KEY: u16 = 0x0041;
    fn decode(text: &str) -> Option<Self> {
        decode_on_off(text).map(Self)
    }
    fn encode(self) -> String {
        encode_on_off(self.0)
    }
}

/// Wire: two digits of minutes, "10".."60"; "00" = off. The app offers 10-60 in steps of 10.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AutoPowerOff {
    Off,
    Minutes(u8),
}

impl Setting for AutoPowerOff {
    const READ_KEY: u16 = 0x0045;
    fn decode(text: &str) -> Option<Self> {
        match text.parse().ok()? {
            0 => Some(Self::Off),
            m => Some(Self::Minutes(m)),
        }
    }
    fn encode(self) -> String {
        match self {
            Self::Off => "00".into(),
            Self::Minutes(m) => format!("{m:02}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UsbAudioClass {
    Uac1,
    Uac2,
}

impl Setting for UsbAudioClass {
    const READ_KEY: u16 = 0x0043;
    fn decode(text: &str) -> Option<Self> {
        match text {
            "1" => Some(Self::Uac1),
            "2" => Some(Self::Uac2),
            _ => None,
        }
    }
    fn encode(self) -> String {
        match self {
            Self::Uac1 => "1",
            Self::Uac2 => "2",
        }
        .into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DacFilter {
    LinearPhaseFast,
    MinimumPhaseSlow,
    HybridFast,
}

impl Setting for DacFilter {
    const READ_KEY: u16 = 0x0036;
    fn decode(text: &str) -> Option<Self> {
        match text {
            "1" => Some(Self::LinearPhaseFast),
            "2" => Some(Self::MinimumPhaseSlow),
            "3" => Some(Self::HybridFast),
            _ => None,
        }
    }
    fn encode(self) -> String {
        match self {
            Self::LinearPhaseFast => "1",
            Self::MinimumPhaseSlow => "2",
            Self::HybridFast => "3",
        }
        .into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputPriority {
    Bt1,
    Bt2,
    Usb,
}

impl Setting for InputPriority {
    const READ_KEY: u16 = 0x0057;
    fn decode(text: &str) -> Option<Self> {
        match text {
            "1" => Some(Self::Bt1),
            "2" => Some(Self::Bt2),
            "3" => Some(Self::Usb),
            _ => None,
        }
    }
    fn encode(self) -> String {
        match self {
            Self::Bt1 => "1",
            Self::Bt2 => "2",
            Self::Usb => "3",
        }
        .into()
    }
}
