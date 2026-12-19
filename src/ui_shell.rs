//! All terminal output, and nothing else: nothing here talks to the device.
//! Progress and messages go to stderr; results (status table, --help) go to stdout,
//! so `ak_hb1_tool > out.txt` captures only the table.

use crate::cli;
use crate::device_control::Change;
use crate::device_finder::DeviceInfo;
use crate::device_query::Status;
use crate::settings::*;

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
}

pub fn changed(change: &Change) {
    let (name, value) = describe(change);
    eprintln!("{name} set to {value}");
}

/// Name of the setting a change touches, for error messages.
pub fn setting_name(change: &Change) -> &'static str {
    describe(change).0
}

pub fn powered_off() {
    eprintln!("power off sent — the HB1 will drop the connection in a few seconds");
}

pub fn status_table(s: &Status) {
    let rows = [
        ("Model",           text(&s.model)),
        ("Firmware",        text(&s.firmware)),
        ("Codec",           text(&s.codec)),
        ("Signal",          show(s.rssi_dbm, |db| format!("{db} dBm"))),
        ("Input Priority",  show(s.priority, |p| priority_text(p).into())),
        ("USB Audio Class", show(s.usb_class, |u| uac_text(u).into())),
        ("Volume",          show(s.volume, volume_text)),
        ("Battery",         show(s.battery_pct, |p| format!("{p}%"))),
        ("",                show(s.battery_mv, |mv| format!("{mv} mV"))),
        ("Charging Mode",   show(s.charging, |c| on_off(c.0).into())),
        ("Car Mode",        show(s.car_mode, |c| on_off(c.0).into())),
        ("Auto Power Off",  show(s.auto_off, auto_off_text)),
        ("DAC Filter",      show(s.dac_filter, |f| filter_text(f).into())),
    ];

    let (head_l, head_v) = ("Property", "Value");
    let lw = rows.iter().map(|(l, _)| l.len()).chain([head_l.len()]).max().unwrap_or(0);
    let vw = rows.iter().map(|(_, v)| v.chars().count()).chain([head_v.len()]).max().unwrap_or(0);
    let rule = |l: &str, m: &str, r: &str| format!("{l}{}{m}{}{r}", "─".repeat(lw + 2), "─".repeat(vw + 2));

    eprintln!();
    println!("{}", rule("┌", "┬", "┐"));
    println!("│ {head_l:<lw$} │ {head_v:<vw$} │");
    println!("{}", rule("├", "┼", "┤"));
    for (label, value) in &rows {
        println!("│ {label:<lw$} │ {value:<vw$} │");
    }
    println!("{}", rule("└", "┴", "┘"));
}

fn describe(change: &Change) -> (&'static str, String) {
    match *change {
        Change::Volume(v) => ("Volume", volume_text(v)),
        Change::Charging(c) => ("Charging Mode", on_off(c.0).into()),
        Change::CarMode(c) => ("Car Mode", on_off(c.0).into()),
        Change::AutoOff(a) => ("Auto Power Off", auto_off_text(a)),
        Change::UsbClass(u) => ("USB Audio Class", uac_text(u).into()),
        Change::DacFilter(f) => ("DAC Filter", filter_text(f).into()),
        Change::Priority(p) => ("Input Priority", priority_text(p).into()),
    }
}

// Names and values follow the Android app's style: Title Case, no dashes.
// Units keep the app's casing: "minutes", "mV", "dBm".

fn volume_text(v: Volume) -> String {
    format!("{}/{VOLUME_MAX}", v.level())
}

fn on_off(on: bool) -> &'static str {
    if on { "On" } else { "Off" }
}

fn auto_off_text(a: AutoPowerOff) -> String {
    match a {
        AutoPowerOff::Off => "Off".into(),
        AutoPowerOff::Minutes(m) => format!("{m} minutes"),
    }
}

fn uac_text(u: UsbAudioClass) -> &'static str {
    match u {
        UsbAudioClass::Uac1 => "UAC 1.0",
        UsbAudioClass::Uac2 => "UAC 2.0",
    }
}

fn filter_text(f: DacFilter) -> &'static str {
    match f {
        DacFilter::LinearPhaseFast => "Linear Phase Fast Roll Off",
        DacFilter::MinimumPhaseSlow => "Minimum Phase Slow Roll Off",
        DacFilter::HybridFast => "Hybrid Fast Roll Off",
    }
}

fn priority_text(p: InputPriority) -> &'static str {
    match p {
        InputPriority::Bt1 => "BT1",
        InputPriority::Bt2 => "BT2",
        InputPriority::Usb => "USB",
    }
}

fn show<T>(value: Option<T>, fmt: impl Fn(T) -> String) -> String {
    value.map_or_else(|| "???".into(), fmt)
}

fn text(value: &Option<String>) -> String {
    value.clone().unwrap_or_else(|| "???".into())
}
