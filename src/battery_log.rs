//! --log: reads the battery at a fixed interval and appends each reading to a CSV file,
//! until the HB1 stops answering. One full discharge gives the data to compare the HB1's
//! own percentage with how much run time was actually left.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::battery_calibration;
use crate::device_query::{self, BatterySample};
use crate::gaia::Link;
use crate::journal;
use crate::ui_shell;

pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(30);
/// With no reading for this long, the HB1 is taken to be off and the log ends.
pub const GIVE_UP: Duration = Duration::from_secs(5 * 60);

const HEADER: &str = "time,elapsed_s,reported_pct,mv,volume,codec,rssi_dbm";

pub fn run(link: Link, bt_addr: u64, path: &Path, interval: Duration) -> Result<(), String> {
    let mut file = open_csv(path)?;
    let _awake = KeepAwake::start();
    ui_shell::log_started(path, interval);

    let start = Instant::now();
    let mut link = Some(link);
    let mut last_ok = start;
    let mut last: Option<(String, BatterySample)> = None;
    let mut rows = 0u32;

    loop {
        let tick = Instant::now();
        match take_sample(&mut link, bt_addr) {
            Ok(sample) => {
                let time = local_time();
                writeln!(file, "{}", csv_row(&time, start.elapsed(), &sample))
                    .and_then(|()| file.flush())
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                ui_shell::log_sample(&time, &sample);
                last_ok = Instant::now();
                rows += 1;
                last = Some((time, sample));
            }
            Err(why) => {
                if last_ok.elapsed() >= GIVE_UP {
                    break;
                }
                ui_shell::log_missed(&local_time(), &why);
            }
        }
        if let Some(rest) = interval.checked_sub(tick.elapsed()) {
            sleep(rest);
        }
    }

    ui_shell::log_ended(path, rows, last.as_ref().map(|(t, s)| (t.as_str(), s)));
    if let (Some(dir), Ok(text)) = (journal::dir(), fs::read_to_string(path)) {
        match journal::import(&dir, &text) {
            Some(Ok(Some(msg))) => ui_shell::filed(&msg),
            Some(Err(why)) => ui_shell::filed(&format!("full run not filed: {why}")),
            _ => {}
        }
    }
    Ok(())
}

/// One row of a --log file.
pub struct RawRow {
    pub clock: String,
    /// Seconds, from `clock`.
    pub time: i64,
    pub mv: u16,
    pub volume: Option<u8>,
    pub codec: Option<String>,
    pub rssi: Option<i8>,
}

/// Rows of a --log file, columns found by header name. Rows without a time or mV are skipped.
pub fn parse(text: &str) -> Vec<RawRow> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().unwrap_or("").split(',').map(str::trim).collect();
    let col = |name: &str| return header.iter().position(|h| return *h == name);
    let (Some(time_col), Some(mv_col)) = (col("time"), col("mv")) else {
        return Vec::new();
    };
    let (volume_col, codec_col, rssi_col) = (col("volume"), col("codec"), col("rssi_dbm"));
    return lines
        .filter_map(|line| {
            let f: Vec<&str> = line.split(',').map(str::trim).collect();
            let get = |c: Option<usize>| return c.and_then(|c| return f.get(c).copied()).filter(|x| return !x.is_empty());
            let clock = f.get(time_col)?.to_string();
            return Some(RawRow {
                time: battery_calibration::parse_time(&clock)?,
                mv: f.get(mv_col)?.parse().ok()?,
                volume: get(volume_col).and_then(|x| return x.parse().ok()),
                codec: get(codec_col).map(str::to_string),
                rssi: get(rssi_col).and_then(|x| return x.parse().ok()),
                clock,
            });
        })
        .collect();
}

/// Reads one sample, connecting again first if the previous reading lost the connection.
/// The connection is kept only while the HB1 keeps answering.
fn take_sample(link: &mut Option<Link>, bt_addr: u64) -> Result<BatterySample, String> {
    let mut current = match link.take() {
        Some(l) => l,
        None => {
            let l = Link::connect(bt_addr)?;
            ui_shell::log_reconnected(&local_time());
            l
        }
    };
    let sample = device_query::read_battery_sample(&mut current).ok_or("no reply from HB1")?;
    *link = Some(current);
    Ok(sample)
}

/// Appends to an existing log, so a restarted run continues the same file.
fn open_csv(path: &Path) -> Result<File, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(err)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path).map_err(err)?;
    if file.metadata().map_err(err)?.len() == 0 {
        writeln!(file, "{HEADER}").map_err(err)?;
    }
    Ok(file)
}

fn csv_row(time: &str, elapsed: Duration, s: &BatterySample) -> String {
    fn cell<T: Display>(v: Option<T>) -> String {
        v.map_or_else(String::new, |v| v.to_string())
    }
    format!(
        "{time},{},{},{},{},{},{}",
        elapsed.as_secs(),
        cell(s.battery_pct),
        s.battery_mv,
        cell(s.volume.map(|v| v.level())),
        s.codec.as_deref().unwrap_or(""),
        cell(s.rssi_dbm),
    )
}

/// "2026-12-20 14:03:05", local time.
pub fn local_time() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Keeps Windows from sleeping while the log runs. The screen may still turn off.
struct KeepAwake;

impl KeepAwake {
    fn start() -> KeepAwake {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        KeepAwake
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}
