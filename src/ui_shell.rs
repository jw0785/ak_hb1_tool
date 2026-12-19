//! All terminal output, and nothing else: nothing here talks to the device.
//! Progress and messages go to stderr; results (status table, --help) go to stdout,
//! so `ak_hb1_tool > out.txt` captures only the table.

use crate::cli;
use crate::device_control::VOLUME_MAX;
use crate::device_finder::DeviceInfo;
use crate::device_query::Status;

pub fn help() {
    println!("{}", cli::USAGE);
}

pub fn arg_error(msg: &str) {
    eprintln!("{msg}\n\n{}", cli::USAGE);
}

pub fn error(msg: &str) {
    eprintln!("{msg}");
}

pub fn banner() {
    eprintln!("┌──────────────────────────────┐");
    eprintln!("│        AK HB1 Tool           │");
    eprintln!("└──────────────────────────────┘");
    eprintln!();
}

pub fn scanning() {
    eprintln!("scanning paired devices...");
}

/// `confident` = the name contains "HB1"; otherwise only the CSR VID/PID matched.
pub fn found_device(dev: &DeviceInfo, confident: bool) {
    if confident {
        eprintln!("found HB1 device");
    } else {
        eprintln!("no 'HB1' in name, but CSR VID/PID matched");
    }
    eprintln!("  name: {}", dev.name);
    eprintln!("  MAC:  {}", dev.mac_string());
    eprintln!("  VID:  0x{:04X} ({})", dev.vid.unwrap_or(0), dev.vid.map_or("?".into(), |v| v.to_string()));
    eprintln!("  PID:  0x{:04X} ({})", dev.pid.unwrap_or(0), dev.pid.map_or("?".into(), |v| v.to_string()));
    eprintln!("  raw:  0x{:012X}", dev.addr);
    if !confident {
        eprintln!("trying anyway — pass --mac if this is wrong");
    }
}

pub fn connected() {
    eprintln!("connected");
    eprintln!();
}

pub fn volume_set(level: u8) {
    eprintln!("volume set to {}", volume_text(level));
    eprintln!();
}

pub fn status_table(s: &Status) {
    let rows: [(&str, String); 7] = [
        ("Model",   text(&s.model)),
        ("FW",      text(&s.firmware)),
        ("Codec",   text(&s.codec)),
        ("Volume",  show(s.volume, volume_text)),
        ("Battery", show(s.battery_pct, |p| format!("{p}%"))),
        ("",        show(s.battery_mv, |mv| format!("{mv} mV"))),
        ("Signal",  show(s.rssi_dbm, |db| format!("{db} dBm"))),
    ];

    println!("┌──────────┬────────────────────┐");
    println!("│ Property │ Value              │");
    println!("├──────────┼────────────────────┤");
    for (label, value) in rows {
        println!("│ {:<8} │ {:<18} │", label, value);
    }
    println!("└──────────┴────────────────────┘");
}

fn volume_text(level: u8) -> String {
    format!("{level}/{VOLUME_MAX}")
}

fn show<T>(value: Option<T>, fmt: impl Fn(T) -> String) -> String {
    value.map_or_else(|| "???".into(), fmt)
}

fn text(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "???".into())
}
