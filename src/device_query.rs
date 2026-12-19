//! Typed reads. Everything about the HB1's reply formats is decoded here;
//! callers only ever see numbers and strings.

use crate::gaia::{reply_value, Link};

// A&K's own keys: reply value is ASCII text.
const KEY_BATTERY: u16 = 0x0020; // "L100R100"
const KEY_FIRMWARE: u16 = 0x0025; // "01.00"
const KEY_MODEL: u16 = 0x0026; // "HB1"
const KEY_CODEC: u16 = 0x0046; // "LDAC"
const KEY_VOLUME: u16 = 0x0054; // "016"

// Stock Qualcomm GAIA status commands: reply value is binary.
const GET_CURRENT_RSSI: u16 = 0x0301; // signed byte, dBm
const GET_CURRENT_BATTERY_LEVEL: u16 = 0x0302; // big-endian u16, mV

/// Everything the status table shows. None = the HB1 didn't answer or the reply didn't parse.
#[derive(Default)]
pub struct Status {
    pub model: Option<String>,
    pub firmware: Option<String>,
    pub codec: Option<String>,
    pub volume: Option<u8>,
    pub battery_pct: Option<u8>,
    pub battery_mv: Option<u16>,
    pub rssi_dbm: Option<i8>,
}

impl Status {
    /// Names of the values that could not be read.
    pub fn missing(&self) -> Vec<&'static str> {
        [
            ("model", self.model.is_none()),
            ("firmware", self.firmware.is_none()),
            ("codec", self.codec.is_none()),
            ("volume", self.volume.is_none()),
            ("battery", self.battery_pct.is_none()),
            ("battery mV", self.battery_mv.is_none()),
            ("signal", self.rssi_dbm.is_none()),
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
        volume: read_text(link, KEY_VOLUME).and_then(|t| parse_volume(&t)),
        battery_pct: read_text(link, KEY_BATTERY).and_then(|t| parse_battery(&t)),
        battery_mv: read_bytes(link, GET_CURRENT_BATTERY_LEVEL)
            .and_then(|v| Some(u16::from_be_bytes([*v.first()?, *v.get(1)?]))),
        rssi_dbm: read_bytes(link, GET_CURRENT_RSSI).and_then(|v| v.first().map(|&b| b as i8)),
    }
}

fn read_bytes(link: &mut Link, cmd: u16) -> Option<Vec<u8>> {
    let frame = link.request(cmd, &[])?;
    reply_value(&frame).ok().map(<[u8]>::to_vec)
}

fn read_text(link: &mut Link, cmd: u16) -> Option<String> {
    String::from_utf8(read_bytes(link, cmd)?).ok()
}

/// "016" -> 16
pub fn parse_volume(text: &str) -> Option<u8> {
    text.parse().ok()
}

/// "L100R100" -> 100. The HB1 has one battery; A&K's earbud-style format reports it as L and R.
fn parse_battery(text: &str) -> Option<u8> {
    text.strip_prefix('L')?.split('R').next()?.parse().ok()
}
