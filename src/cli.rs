//! Command-line arguments.

use std::path::PathBuf;
use std::time::Duration;

use crate::_platform;
use crate::device_control::Change;
use crate::device_finder;
use crate::settings::*;

/// {journal} and {logs} are filled in by usage().
const USAGE: &str = "\
usage: ak_hb1_tool [--mac ADDR] [SETTING...] [-v] [--live | --power-off | --log FILE [--interval SEC]]

With no settings, finds the paired HB1 and prints its status.
Settings are applied in the order given, then the status is printed.

Battery Percentage comes from the newest complete discharge (full charge until the HB1
shuts off) saved in {journal}, not the HB1's own lerp from 3.3 V to 4.2 V.
Complete --log runs in {logs} are copied there at start. Re-log as the cell ages.
Battery Time comes from saved logs of the same codec, volume and signal (see --live).

  --mac ADDR          use this address (AA:BB:CC:DD:EE:FF) instead of searching
  --volume N          0-50
  --charging on|off   Charging Mode
  --car-mode on|off   Car Mode
  --auto-off MIN      Auto Power Off: off, 10, 20, 30, 40, 50 or 60
  --uac 1|2           USB Audio Class 1.0 or 2.0
  --filter NAME       DAC Filter: linear  (Linear Phase Fast Roll Off)
                                  minimum (Minimum Phase Slow Roll Off)
                                  hybrid  (Hybrid Fast Roll Off)
  --priority SRC      Input Priority: usb, bt1 or bt2
  --live              redraw the status every 10 s until q or Esc; Battery Time shows
                      Empty in or Full in once the battery reading has changed 4 times
                      (Empty in at once from saved logs of the same codec, volume and
                      signal), N/A on USB with Charging Mode Off. Each stretch of 4 or
                      more changes is saved to {journal}
  --power-off         turn the HB1 off after any settings; no status is printed
  --log FILE          after any settings, read the battery repeatedly and append each
                      reading to FILE (CSV) until the HB1 stops answering for 5 minutes;
                      keeps the computer from sleeping. For calibration: start full,
                      unplug, keep music playing; a complete run is saved to
                      {journal}
  --interval SEC      seconds between --log readings, 5-3600 (default 30)
  -v, --verbose       also show the HB1's own Reported Percentage
  -h, --help          show this help";

/// The help text, with this platform's folders.
pub fn usage() -> String {
    return USAGE.replace("{journal}", _platform::JOURNAL_SHOWN).replace("{logs}", _platform::LOGS_SHOWN);
}

#[derive(Default)]
pub struct Args {
    pub mac: Option<u64>,
    pub changes: Vec<Change>,
    pub power_off: bool,
    pub log: Option<PathBuf>,
    pub interval: Option<Duration>,
    pub verbose: bool,
    pub live: bool,
    pub help: bool,
}

/// Parses `--flag value` and `--flag=value`. Values are case-insensitive.
pub fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (arg, None),
        };
        let has_inline = inline.is_some();
        // lower = true for setting values; file paths keep their case.
        let mut value = |lower: bool| {
            inline.clone()
                .or_else(|| args.next())
                .map(|v| if lower { v.to_lowercase() } else { v })
                .ok_or(format!("{flag} needs a value"))
        };
        let bad = |v: &str, expected: &str| format!("{flag}: expected {expected}, got {v}");

        match flag.as_str() {
            "-h" | "--help" => out.help = true,
            "-v" | "--verbose" => out.verbose = true,
            "--live" if has_inline => return Err("--live takes no value".into()),
            "--live" => out.live = true,
            "--power-off" if has_inline => return Err("--power-off takes no value".into()),
            "--power-off" => out.power_off = true,
            "--log" => out.log = Some(PathBuf::from(value(false)?)),
            "--interval" => {
                let v = value(true)?;
                let secs = v.parse::<u64>().ok().filter(|s| (5..=3600).contains(s));
                out.interval = Some(Duration::from_secs(secs.ok_or_else(|| bad(&v, "5-3600 seconds"))?));
            }
            "--mac" => {
                let v = value(true)?;
                out.mac = Some(device_finder::mac_to_u64(&v).ok_or_else(|| bad(&v, "AA:BB:CC:DD:EE:FF"))?);
            }
            "--volume" => {
                let v = value(true)?;
                let level = v.parse().ok().and_then(Volume::new);
                out.changes.push(Change::Volume(level.ok_or_else(|| bad(&v, "0-50"))?));
            }
            "--charging" => {
                let v = value(true)?;
                out.changes.push(Change::Charging(ChargingMode(on_off(&v).ok_or_else(|| bad(&v, "on or off"))?)));
            }
            "--car-mode" => {
                let v = value(true)?;
                out.changes.push(Change::CarMode(CarMode(on_off(&v).ok_or_else(|| bad(&v, "on or off"))?)));
            }
            "--auto-off" => {
                let v = value(true)?;
                let setting = match v.as_str() {
                    "off" => Some(AutoPowerOff::Off),
                    _ => v.parse::<u8>().ok()
                        .filter(|m| (10..=60).contains(m) && m % 10 == 0)
                        .map(AutoPowerOff::Minutes),
                };
                out.changes.push(Change::AutoOff(setting.ok_or_else(|| bad(&v, "off, 10, 20, 30, 40, 50 or 60"))?));
            }
            "--uac" => {
                let v = value(true)?;
                let setting = match v.as_str() {
                    "1" | "1.0" => Some(UsbAudioClass::Uac1),
                    "2" | "2.0" => Some(UsbAudioClass::Uac2),
                    _ => None,
                };
                out.changes.push(Change::UsbClass(setting.ok_or_else(|| bad(&v, "1 or 2"))?));
            }
            "--filter" => {
                let v = value(true)?;
                let setting = match v.as_str() {
                    "linear" => Some(DacFilter::LinearPhaseFast),
                    "minimum" => Some(DacFilter::MinimumPhaseSlow),
                    "hybrid" => Some(DacFilter::HybridFast),
                    _ => None,
                };
                out.changes.push(Change::DacFilter(setting.ok_or_else(|| bad(&v, "linear, minimum or hybrid"))?));
            }
            "--priority" => {
                let v = value(true)?;
                let setting = match v.as_str() {
                    "usb" => Some(InputPriority::Usb),
                    "bt1" => Some(InputPriority::Bt1),
                    "bt2" => Some(InputPriority::Bt2),
                    _ => None,
                };
                out.changes.push(Change::Priority(setting.ok_or_else(|| bad(&v, "usb, bt1 or bt2"))?));
            }
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }
    if out.interval.is_some() && out.log.is_none() {
        return Err("--interval only works with --log".into());
    }
    if [out.power_off, out.log.is_some(), out.live].iter().filter(|&&on| on).count() > 1 {
        return Err("--power-off, --log and --live can't be used together".into());
    }
    Ok(out)
}

fn on_off(v: &str) -> Option<bool> {
    match v {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}
