//! Command-line arguments.

use crate::device_control::Change;
use crate::device_finder;
use crate::settings::*;

pub const USAGE: &str = "\
usage: ak_hb1_tool [--mac ADDR] [SETTING...] [--power-off]

With no settings, finds the paired HB1 and prints its status.
Settings are applied in the order given, then the status is printed.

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
  --power-off         turn the HB1 off after any settings; no status is printed
  -h, --help          show this help";

#[derive(Default)]
pub struct Args {
    pub mac: Option<u64>,
    pub changes: Vec<Change>,
    pub power_off: bool,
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
        let mut value = || {
            inline.clone()
                .or_else(|| args.next())
                .map(|v| v.to_lowercase())
                .ok_or(format!("{flag} needs a value"))
        };
        let bad = |v: &str, expected: &str| format!("{flag}: expected {expected}, got {v}");

        match flag.as_str() {
            "-h" | "--help" => out.help = true,
            "--power-off" if has_inline => return Err("--power-off takes no value".into()),
            "--power-off" => out.power_off = true,
            "--mac" => {
                let v = value()?;
                out.mac = Some(device_finder::mac_to_u64(&v).ok_or_else(|| bad(&v, "AA:BB:CC:DD:EE:FF"))?);
            }
            "--volume" => {
                let v = value()?;
                let level = v.parse().ok().and_then(Volume::new);
                out.changes.push(Change::Volume(level.ok_or_else(|| bad(&v, "0-50"))?));
            }
            "--charging" => {
                let v = value()?;
                out.changes.push(Change::Charging(ChargingMode(on_off(&v).ok_or_else(|| bad(&v, "on or off"))?)));
            }
            "--car-mode" => {
                let v = value()?;
                out.changes.push(Change::CarMode(CarMode(on_off(&v).ok_or_else(|| bad(&v, "on or off"))?)));
            }
            "--auto-off" => {
                let v = value()?;
                let setting = match v.as_str() {
                    "off" => Some(AutoPowerOff::Off),
                    _ => v.parse::<u8>().ok()
                        .filter(|m| (10..=60).contains(m) && m % 10 == 0)
                        .map(AutoPowerOff::Minutes),
                };
                out.changes.push(Change::AutoOff(setting.ok_or_else(|| bad(&v, "off, 10, 20, 30, 40, 50 or 60"))?));
            }
            "--uac" => {
                let v = value()?;
                let setting = match v.as_str() {
                    "1" | "1.0" => Some(UsbAudioClass::Uac1),
                    "2" | "2.0" => Some(UsbAudioClass::Uac2),
                    _ => None,
                };
                out.changes.push(Change::UsbClass(setting.ok_or_else(|| bad(&v, "1 or 2"))?));
            }
            "--filter" => {
                let v = value()?;
                let setting = match v.as_str() {
                    "linear" => Some(DacFilter::LinearPhaseFast),
                    "minimum" => Some(DacFilter::MinimumPhaseSlow),
                    "hybrid" => Some(DacFilter::HybridFast),
                    _ => None,
                };
                out.changes.push(Change::DacFilter(setting.ok_or_else(|| bad(&v, "linear, minimum or hybrid"))?));
            }
            "--priority" => {
                let v = value()?;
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
    Ok(out)
}

fn on_off(v: &str) -> Option<bool> {
    match v {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}
