//! Typed writes. On the HB1 a setting is written to (its read key - 1) with the value as ASCII text.
//! future: EQ presets, ANC toggle, etc.

use crate::device_query::parse_volume;
use crate::gaia::{reply_value, Link};

pub const VOLUME_MAX: u8 = 50;
/// Volume write key; the level is read back from 0x54.
const VOLUME_WRITE: u16 = 0x0053;

/// Sets the HB1's own volume (0..=50) and returns the level it confirmed.
pub fn set_volume(link: &mut Link, level: u8) -> Result<u8, String> {
    if level > VOLUME_MAX {
        return Err(format!("volume must be 0-{VOLUME_MAX}"));
    }
    let reply = link
        .request(VOLUME_WRITE, format!("{level:03}").as_bytes())
        .ok_or("no reply from HB1")?;
    let echo = reply_value(&reply).map_err(|status| format!("HB1 rejected it (status {status})"))?;
    std::str::from_utf8(echo)
        .ok()
        .and_then(parse_volume)
        .ok_or_else(|| format!("unexpected reply: {echo:02x?}"))
}
