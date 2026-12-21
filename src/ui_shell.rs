//! All terminal output, and nothing else: nothing here talks to the device.
//! Progress and messages go to stderr; results (status table, --help) go to stdout,
//! so `ak_hb1_tool > out.txt` captures only the table.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::core::BOOL;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    FlushConsoleInputBuffer, GetConsoleMode, GetNumberOfConsoleInputEvents, GetStdHandle, ReadConsoleInputW,
    SetConsoleCtrlHandler, SetConsoleMode, CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
    ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE,
};

use crate::battery_log;
use crate::cli;
use crate::device_control::Change;
use crate::device_finder::DeviceInfo;
use crate::device_query::{BatterySample, Status};
use crate::settings::*;
use crate::time_left::{self, Estimate};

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
    return describe(change).0;
}

pub fn powered_off() {
    eprintln!("power off sent — the HB1 will drop the connection in a few seconds");
}

pub fn log_started(path: &Path, interval: Duration) {
    eprintln!("logging the battery to {} every {} s, until the HB1 stops answering (Ctrl+C to stop)", path.display(), interval.as_secs());
    eprintln!();
}

pub fn log_sample(time: &str, s: &BatterySample) {
    eprintln!(
        "{time}  {:>4}  {} mV  Volume {}  {}  {}",
        show(s.battery_pct, |p| format!("{p}%")),
        s.battery_mv,
        show(s.volume, volume_text),
        text(&s.codec),
        show(s.rssi_dbm, |db| format!("{db} dBm")),
    );
}

pub fn log_missed(time: &str, why: &str) {
    eprintln!("{time}  no reading: {why}");
}

pub fn log_reconnected(time: &str) {
    eprintln!("{time}  reconnected");
}

pub fn log_ended(path: &Path, rows: u32, last: Option<(&str, &BatterySample)>) {
    eprintln!();
    eprintln!("no reading for {} minutes, so the HB1 is taken to be off", battery_log::GIVE_UP.as_secs() / 60);
    if let Some((time, s)) = last {
        eprintln!("last reading {time}: {} at {} mV", show(s.battery_pct, |p| format!("{p}%")), s.battery_mv);
    }
    eprintln!("{rows} readings in {}", path.display());
}

/// A log saved to the journal, or why one wasn't.
pub fn filed(msg: &str) {
    eprintln!("{msg}");
}

/// `battery`: calibrated percentage, None = no calibration, show the HB1's own figure.
/// `time_left`: live mode only.
/// `verbose`: also show the HB1's own figure next to the calibrated one.
pub fn status_table(s: &Status, battery: Option<f64>, time_left: Option<&Estimate>, verbose: bool) {
    eprintln!();
    print!("{}", table_text(s, battery, time_left, verbose));
}

/// Live mode's screen: the alternate screen buffer, redrawn in place.
/// Dropping it switches back, so the shell looks as it did before.
pub struct LiveScreen {
    out: HANDLE,
    mode: CONSOLE_MODE,
    /// Keyboard and its mode before live mode; None when input is redirected.
    input: Option<(HANDLE, CONSOLE_MODE)>,
}

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(_event: u32) -> BOOL {
    STOP.store(true, Ordering::SeqCst);
    return BOOL::from(true);
}

impl LiveScreen {
    pub fn enter() -> Result<LiveScreen, String> {
        let not_terminal = |_: windows::core::Error| "--live needs a terminal, not redirected output".to_string();
        let (out, mode) = unsafe {
            let out = GetStdHandle(STD_OUTPUT_HANDLE).map_err(not_terminal)?;
            let mut mode = CONSOLE_MODE(0);
            GetConsoleMode(out, &mut mode).map_err(not_terminal)?;
            SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING).map_err(|e| format!("console: {e}"))?;
            SetConsoleCtrlHandler(Some(on_ctrl), true).map_err(|e| format!("console: {e}"))?;
            (out, mode)
        };
        // Keys one at a time, unechoed. Ctrl+C becomes a key instead of a signal, so a batch file
        // running this doesn't ask "Terminate batch job (Y/N)?".
        let input = unsafe {
            GetStdHandle(STD_INPUT_HANDLE).ok().and_then(|h| {
                let mut m = CONSOLE_MODE(0);
                GetConsoleMode(h, &mut m).ok()?;
                SetConsoleMode(h, m & !(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT)).ok()?;
                return Some((h, m));
            })
        };
        STOP.store(false, Ordering::SeqCst);
        emit("\x1b[?1049h\x1b[?25l");
        return Ok(LiveScreen { out, mode, input });
    }

    /// q, Esc or Ctrl+C was pressed, or Ctrl+Break, or the window is closing.
    pub fn stop_requested(&self) -> bool {
        if self.input.is_some_and(|(h, _)| quit_pressed(h)) {
            STOP.store(true, Ordering::SeqCst);
        }
        return STOP.load(Ordering::SeqCst);
    }

    /// `table`: None until the first reading.
    pub fn draw(&self, time: &str, table: Option<(&Status, Option<f64>, Option<&Estimate>)>, verbose: bool, note: &str) {
        let mut frame = format!(
            "AK HB1 Tool  ·  live, every {} s  ·  {time}  ·  q or Esc to quit\n\n",
            time_left::INTERVAL.as_secs()
        );
        if let Some((s, battery, estimate)) = table {
            frame += &table_text(s, battery, estimate, verbose);
        }
        frame += &format!("\n{note}\n");
        // Clear each line's leftovers from the previous frame, then everything below.
        emit(&format!("\x1b[H{}\x1b[J", frame.replace('\n', "\x1b[K\n")));
    }
}

impl Drop for LiveScreen {
    fn drop(&mut self) {
        emit("\x1b[?25h\x1b[?1049l");
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(on_ctrl), false);
            let _ = SetConsoleMode(self.out, self.mode);
            if let Some((h, m)) = self.input {
                let _ = FlushConsoleInputBuffer(h);
                let _ = SetConsoleMode(h, m);
            }
        }
    }
}

/// Reads every pending key; true if q, Q, Esc or Ctrl+C is among them. Never waits.
fn quit_pressed(input: HANDLE) -> bool {
    let mut quit = false;
    loop {
        let mut pending = 0u32;
        if unsafe { GetNumberOfConsoleInputEvents(input, &mut pending) }.is_err() || pending == 0 {
            return quit;
        }
        let mut records = [INPUT_RECORD::default(); 16];
        let mut read = 0u32;
        if unsafe { ReadConsoleInputW(input, &mut records, &mut read) }.is_err() {
            return quit;
        }
        for r in &records[..read as usize] {
            if u32::from(r.EventType) != KEY_EVENT {
                continue;
            }
            let key = unsafe { r.Event.KeyEvent };
            let ch = unsafe { key.uChar.UnicodeChar };
            quit |= key.bKeyDown.as_bool() && matches!(ch, 0x71 | 0x51 | 0x1B | 0x03);
        }
    }
}

fn emit(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

fn table_text(s: &Status, battery: Option<f64>, time_left: Option<&Estimate>, verbose: bool) -> String {
    let voltage = show(s.battery_mv, |mv| format!("{mv} mV"));
    let battery_rows: Vec<(&str, String)> = match battery {
        Some(pct) => {
            let actual = pct.round() as u8;
            let mut b = vec![("Percentage", format!("{actual}%")), ("Voltage", voltage)];
            if let Some(estimate) = time_left {
                b.push(("Time", time_text(estimate)));
            }
            if verbose {
                b.push(("Reported Percentage", show(s.battery_pct, |p| reported_text(p, actual))));
            }
            b
        }
        None => vec![
            ("Percentage", show(s.battery_pct, |p| format!("{p}% (uncalibrated)"))),
            ("Voltage",    voltage),
        ],
    };
    let last = battery_rows.len() - 1;
    let mut battery_node = vec![("Battery".to_string(), String::new())];
    battery_node.extend(battery_rows.into_iter().enumerate().map(|(i, (label, value))| {
        let branch = if i == last { "└─" } else { "├─" };
        return (format!("{branch} {label}"), value);
    }));

    // One node per setting, the battery tree as one; a dashed rule between nodes.
    let single = |label: &str, value: String| return vec![(label.to_string(), value)];
    let nodes: Vec<Vec<(String, String)>> = vec![
        single("Model",           text(&s.model)),
        single("Firmware",        text(&s.firmware)),
        single("Codec",           text(&s.codec)),
        single("Signal",          show(s.rssi_dbm, |db| format!("{db} dBm"))),
        single("Input Priority",  show(s.priority, |p| priority_text(p).into())),
        single("USB Audio Class", show(s.usb_class, |u| uac_text(u).into())),
        single("Volume",          show(s.volume, volume_text)),
        battery_node,
        single("Charging Mode",   show(s.charging, |c| on_off(c.0).into())),
        single("Car Mode",        show(s.car_mode, |c| on_off(c.0).into())),
        single("Auto Power Off",  show(s.auto_off, auto_off_text)),
        single("DAC Filter",      show(s.dac_filter, |f| filter_text(f).into())),
    ];

    let (head_l, head_v) = ("Property", "Value");
    let rows = || return nodes.iter().flatten();
    let lw = rows().map(|(l, _)| return l.chars().count()).chain([head_l.len()]).max().unwrap_or(0);
    let vw = rows().map(|(_, v)| return v.chars().count()).chain([head_v.len()]).max().unwrap_or(0);
    let rule = |l: &str, m: &str, r: &str, line: &str| return format!("{l}{}{m}{}{r}", line.repeat(lw + 2), line.repeat(vw + 2));

    let mut out = String::new();
    let _ = writeln!(out, "{}", rule("┌", "┬", "┐", "─"));
    let _ = writeln!(out, "│ {head_l:<lw$} │ {head_v:<vw$} │");
    for (i, node) in nodes.iter().enumerate() {
        let _ = writeln!(out, "{}", rule("├", "┼", "┤", if i == 0 { "─" } else { "╌" }));
        for (label, value) in node {
            let _ = writeln!(out, "│ {label:<lw$} │ {value:<vw$} │");
        }
    }
    let _ = writeln!(out, "{}", rule("└", "┴", "┘", "─"));
    return out;
}

fn describe(change: &Change) -> (&'static str, String) {
    return match *change {
        Change::Volume(v) => ("Volume", volume_text(v)),
        Change::Charging(c) => ("Charging Mode", on_off(c.0).into()),
        Change::CarMode(c) => ("Car Mode", on_off(c.0).into()),
        Change::AutoOff(a) => ("Auto Power Off", auto_off_text(a)),
        Change::UsbClass(u) => ("USB Audio Class", uac_text(u).into()),
        Change::DacFilter(f) => ("DAC Filter", filter_text(f).into()),
        Change::Priority(p) => ("Input Priority", priority_text(p).into()),
    };
}

// Names and values follow the Android app's style: Title Case, no dashes.
// Units keep the app's casing: "minutes", "mV", "dBm".

fn volume_text(v: Volume) -> String {
    return format!("{}/{VOLUME_MAX}", v.level());
}

/// Android wording: says what happens, not "time left". "Empty in 1 hr, 20 min".
fn time_text(estimate: &Estimate) -> String {
    return match estimate {
        Estimate::Measuring { have, need } => format!("Measuring ({have}/{need})"),
        Estimate::Empty(d) => format!("Empty in {}", duration_text(*d)),
        Estimate::EmptySaved { left, have, need } => format!("Empty in {} (measuring {have}/{need})", duration_text(*left)),
        Estimate::Stale => "N/A".into(),
        Estimate::Charging => "Charging".into(),
        Estimate::Full(d) => format!("Full in {}", duration_text(*d)),
        Estimate::AlmostFull => "Almost Full".into(),
    };
}

/// "26% (20 above actual from lerp)"
fn reported_text(reported: u8, actual: u8) -> String {
    let off = i16::from(reported) - i16::from(actual);
    return match off {
        1.. => format!("{reported}% ({off} above actual from lerp)"),
        ..0 => format!("{reported}% ({} below actual from lerp)", -off),
        0 => format!("{reported}% (matches actual)"),
    };
}

/// "1 hr, 20 min", "2 hr", "20 min"; rounded to the minute.
fn duration_text(d: Duration) -> String {
    let minutes = (d.as_secs() + 30) / 60;
    return match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} hr"),
        (h, m) => format!("{h} hr, {m} min"),
    };
}

fn on_off(on: bool) -> &'static str {
    return if on { "On" } else { "Off" };
}

fn auto_off_text(a: AutoPowerOff) -> String {
    return match a {
        AutoPowerOff::Off => "Off".into(),
        AutoPowerOff::Minutes(m) => format!("{m} minutes"),
    };
}

fn uac_text(u: UsbAudioClass) -> &'static str {
    return match u {
        UsbAudioClass::Uac1 => "UAC 1.0",
        UsbAudioClass::Uac2 => "UAC 2.0",
    };
}

fn filter_text(f: DacFilter) -> &'static str {
    return match f {
        DacFilter::LinearPhaseFast => "Linear Phase Fast Roll Off",
        DacFilter::MinimumPhaseSlow => "Minimum Phase Slow Roll Off",
        DacFilter::HybridFast => "Hybrid Fast Roll Off",
    };
}

fn priority_text(p: InputPriority) -> &'static str {
    return match p {
        InputPriority::Bt1 => "BT1",
        InputPriority::Bt2 => "BT2",
        InputPriority::Usb => "USB",
    };
}

fn show<T>(value: Option<T>, fmt: impl Fn(T) -> String) -> String {
    return value.map_or_else(|| "???".into(), fmt);
}

fn text(value: &Option<String>) -> String {
    return value.clone().unwrap_or_else(|| "???".into());
}
