//! Typed reads. Everything about the HB1's reply formats is decoded here or in settings.rs;
//! callers only ever see typed values.

use crate::gaia::{reply_value, Link};
use crate::settings::*;

// A&K's read-only keys: reply value is ASCII text.
const KEY_BATTERY: u16 = 0x0020; // "L100R100"
const KEY_FIRMWARE: u16 = 0x0025; // "01.00"
const KEY_MODEL: u16 = 0x0026; // "HB1"
const KEY_CODEC: u16 = 0x0046; // "LDAC"

// Stock Qualcomm GAIA status commands: reply value is binary.
const GET_CURRENT_RSSI: u16 = 0x0301; // signed byte, dBm
const GET_CURRENT_BATTERY_LEVEL: u16 = 0x0302; // big-endian u16, mV

/// Everything the status table shows. None = the HB1 didn't answer or the reply didn't parse.
pub struct Status {
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub codec: Option<String>,
    pub rssi_dbm: Option<i8>,
    pub priority: Option<InputPriority>,
    pub usb_class: Option<UsbAudioClass>,
    pub volume: Option<Volume>,
    pub battery_pct: Option<u8>,
    pub battery_mv: Option<u16>,
    pub charging: Option<ChargingMode>,
    pub car_mode: Option<CarMode>,
    pub auto_off: Option<AutoPowerOff>,
    pub dac_filter: Option<DacFilter>,
}

impl Status {
    /// Names of the values that could not be read.
    pub fn missing(&self) -> Vec<&'static str> {
        [
            ("Model", self.model.is_none()),
            ("Firmware", self.firmware.is_none()),
            ("Codec", self.codec.is_none()),
            ("Signal", self.rssi_dbm.is_none()),
            ("Input Priority", self.priority.is_none()),
            ("USB Audio Class", self.usb_class.is_none()),
            ("Volume", self.volume.is_none()),
            ("Battery", self.battery_pct.is_none()),
            ("Battery mV", self.battery_mv.is_none()),
            ("Charging Mode", self.charging.is_none()),
            ("Car Mode", self.car_mode.is_none()),
            ("Auto Power Off", self.auto_off.is_none()),
            ("DAC Filter", self.dac_filter.is_none()),
        ]
        .into_iter()
        .filter_map(|(name, missing)| missing.then_some(name))
        .collect()
    }
}

/// Reads every status value, one request at a time.
pub fn read_status(link: &mut Link) -> Status {
    Status {
        model: read_text(link, KEY_MODEL),
        firmware: read_text(link, KEY_FIRMWARE),
        codec: read_text(link, KEY_CODEC),
        rssi_dbm: read_rssi(link),
        priority: read_setting(link),
        usb_class: read_setting(link),
        volume: read_setting(link),
        battery_pct: read_battery_pct(link),
        battery_mv: read_battery_mv(link),
        charging: read_setting(link),
        car_mode: read_setting(link),
        auto_off: read_setting(link),
        dac_filter: read_setting(link),
    }
}

/// One battery-log reading: the battery plus what affects how fast it discharges.
pub struct BatterySample {
    pub battery_mv: u16,
    pub battery_pct: Option<u8>,
    pub volume: Option<Volume>,
    pub codec: Option<String>,
    pub rssi_dbm: Option<i8>,
}

/// None if the HB1 didn't answer the voltage request, which is read first so a dead
/// connection costs one timeout rather than five.
pub fn read_battery_sample(link: &mut Link) -> Option<BatterySample> {
    Some(BatterySample {
        battery_mv: read_battery_mv(link)?,
        battery_pct: read_battery_pct(link),
        volume: read_setting(link),
        codec: read_text(link, KEY_CODEC),
        rssi_dbm: read_rssi(link),
    })
}

/// HB1 event 06 (CSR "PIO changed"): pushed on every USB plug and unplug, without saying which.
const EVENT_USB: u8 = 0x06;

/// Whether USB was plugged in or out since the last call.
pub fn usb_changed(link: &mut Link) -> bool {
    return link.take_events().iter().any(|e| e.first() == Some(&EVENT_USB));
}

pub fn read_setting<S: Setting>(link: &mut Link) -> Option<S> {
    S::decode(&read_text(link, S::READ_KEY)?)
}

fn read_bytes(link: &mut Link, cmd: u16) -> Option<Vec<u8>> {
    let frame = link.request(cmd, &[])?;
    reply_value(&frame).ok().map(<[u8]>::to_vec)
}

fn read_text(link: &mut Link, cmd: u16) -> Option<String> {
    String::from_utf8(read_bytes(link, cmd)?).ok()
}

fn read_rssi(link: &mut Link) -> Option<i8> {
    read_bytes(link, GET_CURRENT_RSSI).and_then(|v| v.first().map(|&b| b as i8))
}

fn read_battery_mv(link: &mut Link) -> Option<u16> {
    read_bytes(link, GET_CURRENT_BATTERY_LEVEL).and_then(|v| Some(u16::from_be_bytes([*v.first()?, *v.get(1)?])))
}

fn read_battery_pct(link: &mut Link) -> Option<u8> {
    read_text(link, KEY_BATTERY).and_then(|t| parse_battery(&t))
}

/// "L100R100" -> 100. The HB1 has one battery; A&K's earbud-style format reports it as L and R.
fn parse_battery(text: &str) -> Option<u8> {
    text.strip_prefix('L')?.split('R').next()?.parse().ok()
}
