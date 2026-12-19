//! Typed writes. Value formats live in settings.rs.

use crate::gaia::{reply_value, Link};
use crate::settings::*;

/// Write-only command; the app sends "2".
const POWER_OFF: u16 = 0x0039;

/// A requested setting change. `apply` hands it back holding the value the HB1 confirmed.
#[derive(Clone, Copy, Debug)]
pub enum Change {
    Volume(Volume),
    Charging(ChargingMode),
    CarMode(CarMode),
    AutoOff(AutoPowerOff),
    UsbClass(UsbAudioClass),
    DacFilter(DacFilter),
    Priority(InputPriority),
}

pub fn apply(link: &mut Link, change: Change) -> Result<Change, String> {
    Ok(match change {
        Change::Volume(v) => Change::Volume(write_setting(link, v)?),
        Change::Charging(v) => Change::Charging(write_setting(link, v)?),
        Change::CarMode(v) => Change::CarMode(write_setting(link, v)?),
        Change::AutoOff(v) => Change::AutoOff(write_setting(link, v)?),
        Change::UsbClass(v) => Change::UsbClass(write_setting(link, v)?),
        Change::DacFilter(v) => Change::DacFilter(write_setting(link, v)?),
        Change::Priority(v) => Change::Priority(write_setting(link, v)?),
    })
}

/// Turns the HB1 off. It confirms, then drops the connection a few seconds later.
pub fn power_off(link: &mut Link) -> Result<(), String> {
    let reply = link.request(POWER_OFF, b"2").ok_or("no reply from HB1")?;
    reply_value(&reply)
        .map(|_| ())
        .map_err(|status| format!("HB1 rejected it (status {status})"))
}

/// Writes `value` and returns the value the HB1 echoed back.
fn write_setting<S: Setting>(link: &mut Link, value: S) -> Result<S, String> {
    let reply = link
        .request(S::WRITE_KEY, value.encode().as_bytes())
        .ok_or("no reply from HB1")?;
    let echo = reply_value(&reply).map_err(|status| format!("HB1 rejected it (status {status})"))?;
    std::str::from_utf8(echo)
        .ok()
        .and_then(S::decode)
        .ok_or_else(|| format!("unexpected reply: {echo:02x?}"))
}
