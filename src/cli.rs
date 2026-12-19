//! Command-line arguments.

use crate::device_control::VOLUME_MAX;
use crate::device_finder;

pub const USAGE: &str = "\
usage: ak_hb1_tool [--mac AA:BB:CC:DD:EE:FF] [--volume 0-50]

  (no flags)    find the paired HB1 and print its status
  --mac ADDR    use this Bluetooth address instead of searching
  --volume N    set the HB1's volume (0-50), then print its status
  -h, --help    show this help";

#[derive(Default)]
pub struct Args {
    pub mac: Option<u64>,
    pub volume: Option<u8>,
    pub help: bool,
}

/// Parses `--flag value` and `--flag=value`.
pub fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut out = Args::default();
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f.to_string(), Some(v.to_string())),
            None => (arg, None),
        };
        let mut value = || inline.clone().or_else(|| args.next()).ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "-h" | "--help" => out.help = true,
            "--mac" => {
                let v = value()?;
                out.mac = Some(device_finder::mac_to_u64(&v).ok_or(format!("bad MAC address: {v}"))?);
            }
            "--volume" => {
                let v = value()?;
                let level = v.parse().ok().filter(|n| *n <= VOLUME_MAX);
                out.volume = Some(level.ok_or(format!("volume must be 0-{VOLUME_MAX}, got {v}"))?);
            }
            _ => return Err(format!("unknown argument: {flag}")),
        }
    }
    Ok(out)
}
