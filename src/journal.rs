//! Per-setup logs of discharging and charging, kept in the log folder under the app's data
//! folder (_platform::data_dir).
//!
//! One file per setup and status, `{codec}_{volume}_{signal}_{status}.csv`, with the columns
//! `log,time_s,mv,percent`:
//! - discharging: `original` (the first full run), `full` (the newest full run after it), then
//!   up to 10 fragments, oldest first, first in first out;
//! - charging: up to 10 fragments, first in first out, never used for time left.
//!
//! Every write replaces the whole file at once: a log is filed completely or not at all.

use std::fs;
use std::path::{Path, PathBuf};

use crate::_platform;
use crate::battery_calibration::{self, Calibration};
use crate::battery_log;

/// Fragments kept per file.
pub const FRAGMENTS: usize = 10;
/// Signal is filed in steps of this many dB.
pub const SIGNAL_STEP: f64 = 6.0;
const HEADER: &str = "log,time_s,mv,percent";
const ORIGINAL: &str = "original ";
const FULL: &str = "full ";

/// What the HB1 was doing, as far as the load goes.
#[derive(Clone, PartialEq, Debug)]
pub struct Setup {
    pub codec: String,
    pub volume: u8,
    /// dBm, bottom of its SIGNAL_STEP: -48 holds -48..-43, where the 2026-12-20 run mostly sat.
    pub signal: i32,
}

impl Setup {
    pub fn new(codec: &str, volume: u8, rssi: f64) -> Setup {
        let signal = ((rssi / SIGNAL_STEP).floor() * SIGNAL_STEP) as i32;
        return Setup { codec: codec.to_string(), volume, signal };
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Discharging,
    Charging,
}

/// One log: (time from its start in s, mV, percent) per reading.
pub struct Log {
    pub id: String,
    pub rows: Vec<(f64, u16, f64)>,
}

/// The log folder under the app's data folder.
pub fn dir() -> Option<PathBuf> {
    return _platform::data_dir().map(|d| return d.join("log"));
}

fn path(dir: &Path, setup: &Setup, status: Status) -> PathBuf {
    let codec: String = setup.codec.chars().map(|c| return if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let status = match status {
        Status::Discharging => "discharging",
        Status::Charging => "charging",
    };
    return dir.join(format!("{codec}_{}_{}_{status}.csv", setup.volume, setup.signal));
}

fn name(path: &Path) -> String {
    return path.file_name().map_or_else(String::new, |n| return n.to_string_lossy().into_owned());
}

/// 0 original, 1 full, 2 fragment.
fn rank(id: &str) -> u8 {
    return if id.starts_with(ORIGINAL) {
        0
    } else if id.starts_with(FULL) {
        1
    } else {
        2
    };
}

/// The start time a log id carries.
fn stamp_of(id: &str) -> &str {
    return id.strip_prefix(ORIGINAL).or_else(|| return id.strip_prefix(FULL)).unwrap_or(id);
}

fn read(path: &Path) -> Vec<Log> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut logs: Vec<Log> = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let (Some(&id), Some(t), Some(mv), Some(pct)) = (
            f.first(),
            f.get(1).and_then(|x| return x.parse::<f64>().ok()),
            f.get(2).and_then(|x| return x.parse::<u16>().ok()),
            f.get(3).and_then(|x| return x.parse::<f64>().ok()),
        ) else {
            continue;
        };
        match logs.last_mut() {
            Some(log) if log.id == id => log.rows.push((t, mv, pct)),
            _ => logs.push(Log { id: id.to_string(), rows: vec![(t, mv, pct)] }),
        }
    }
    return logs;
}

/// Writes next to the file, then swaps it in.
fn write(path: &Path, logs: &[Log]) -> Result<(), String> {
    let err = |e: std::io::Error| return format!("{}: {e}", path.display());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(err)?;
    }
    let mut text = format!("{HEADER}\n");
    for log in logs {
        for (t, mv, pct) in &log.rows {
            text += &format!("{},{t:.1},{mv},{pct:.2}\n", log.id);
        }
    }
    let temp = path.with_extension("tmp");
    fs::write(&temp, text).map_err(err)?;
    return fs::rename(&temp, path).map_err(err);
}

/// Files a log. A full discharging run becomes `original` if there is none yet, else replaces
/// `full`; anything else is a fragment, and the oldest fragment past FRAGMENTS is dropped.
/// None if a log with this start time is already there.
pub fn file(dir: &Path, setup: &Setup, status: Status, stamp: &str, rows: Vec<(f64, u16, f64)>, full: bool) -> Result<Option<String>, String> {
    let path = path(dir, setup, status);
    let mut logs = read(&path);
    if logs.iter().any(|l| return stamp_of(&l.id) == stamp) {
        return Ok(None);
    }
    let has_original = logs.iter().any(|l| return rank(&l.id) == 0);
    let (id, slot) = match (full && status == Status::Discharging, has_original) {
        (false, _) => (stamp.to_string(), "fragment"),
        (true, false) => (format!("{ORIGINAL}{stamp}"), "original"),
        (true, true) => (format!("{FULL}{stamp}"), "full"),
    };
    if slot == "full" {
        logs.retain(|l| return rank(&l.id) != 1);
    }
    logs.push(Log { id, rows });
    logs.sort_by(|a, b| return (rank(&a.id), stamp_of(&a.id)).cmp(&(rank(&b.id), stamp_of(&b.id))));
    let mut extra = logs.iter().filter(|l| return rank(&l.id) == 2).count().saturating_sub(FRAGMENTS);
    logs.retain(|l| {
        if rank(&l.id) == 2 && extra > 0 {
            extra -= 1;
            return false;
        }
        return true;
    });
    write(&path, &logs)?;
    return Ok(Some(format!("{} ({slot})", name(&path))));
}

/// $\sum \Delta\%$ and $\sum \Delta t$ over a setup's discharging logs.
///
/// $$
/// \begin{align*}
/// (\theta_{l,k}, v_{l,k}) & {: \text{row } k \text{ of log } l\text{: s, mV}}\\
/// p & {: \text{calibrated \%}}\\
/// & \text{-----------------}\\
/// b_l & = \max\{k : v_{l,k} \ne v_{l,k-1}\} \quad \text{(last reading change)}\\
/// \Sigma_p & = \textstyle\sum_l p(v_{l,1}) - p(v_{l,b_l})\\
/// \Sigma_t & = \textstyle\sum_l \theta_{l,b_l} - \theta_{l,1}
/// \end{align*}
/// $$
pub fn sums(dir: &Path, setup: &Setup, cal: &Calibration) -> (f64, f64) {
    let mut sums = (0.0, 0.0);
    for log in read(&path(dir, setup, Status::Discharging)) {
        let Some(last) = log.rows.windows(2).rposition(|w| return w[1].1 != w[0].1) else {
            continue;
        };
        let ((t0, v0, _), (t1, v1, _)) = (log.rows[0], log.rows[last + 1]);
        sums.0 += cal.percent(v0) - cal.percent(v1);
        sums.1 += t1 - t0;
    }
    return sums;
}

/// Saved logs of a setup, or if it has none, of the neighbouring signal step nearer to `rssi`: one
/// signal reading wanders about 4 dB (-40..-48 on 2026-12-20, median -44).
///
/// $$
/// \begin{align*}
/// r & {: \text{signal, dBm}}\\
/// S(r) & {: \text{signal step holding } r}\\
/// & \text{-----------------}\\
/// r' & = \begin{cases} r - 3 & S(r - 3) \ne S(r)\\ r + 3 & \text{otherwise} \end{cases}\\
/// (\Sigma_p, \Sigma_t) & = \begin{cases} \operatorname{sums}(S(r)) & \Sigma_t(S(r)) > 0\\ \operatorname{sums}(S(r')) & \text{otherwise} \end{cases}
/// \end{align*}
/// $$
pub fn pool(dir: &Path, setup: &Setup, rssi: f64, cal: &Calibration) -> (f64, f64) {
    let own = sums(dir, setup, cal);
    if own.1 > 0.0 {
        return own;
    }
    let half = SIGNAL_STEP / 2.0;
    let below = Setup::new(&setup.codec, setup.volume, rssi - half);
    let near = if below.signal != setup.signal { below } else { Setup::new(&setup.codec, setup.volume, rssi + half) };
    return sums(dir, &near, cal);
}

/// The newest full run (`original` or `full`) in any discharging file, by start time.
pub fn newest_full_run(dir: &Path) -> Option<Vec<(f64, u16)>> {
    let mut newest: Option<(String, Vec<(f64, u16)>)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if !name(&path).ends_with("_discharging.csv") {
            continue;
        }
        for log in read(&path) {
            let stamp = stamp_of(&log.id).to_string();
            if rank(&log.id) < 2 && newest.as_ref().is_none_or(|(s, _)| return stamp > *s) {
                newest = Some((stamp, log.rows.iter().map(|&(t, mv, _)| return (t, mv)).collect()));
            }
        }
    }
    return newest.map(|(_, rows)| return rows);
}

/// Time from 0 and percent by time, for a full run read every few seconds without gaps.
///
/// $$
/// \begin{align*}
/// t_k & {: \text{reading time, s, } k = 1..n}\\
/// & \text{-----------------}\\
/// s & = \operatorname{median}(t_{k+1} - t_k)\\
/// \theta_k & = t_k - t_1\\
/// T & = \theta_n + s\\
/// \text{percent}_k & = 100 \cdot \frac{T - \theta_k - s/2}{T}
/// \end{align*}
/// $$
pub fn normalize_full(times: &[f64], mvs: &[u16]) -> Vec<(f64, u16, f64)> {
    let mut gaps: Vec<f64> = times.windows(2).map(|w| return w[1] - w[0]).collect();
    gaps.sort_by(f64::total_cmp);
    let s = gaps.get(gaps.len() / 2).copied().unwrap_or(0.0);
    let total = times.last().map_or(0.0, |&t| return t - times[0] + s);
    return times
        .iter()
        .zip(mvs)
        .map(|(&t, &mv)| return (t - times[0], mv, 100.0 * (total - (t - times[0]) - s / 2.0) / total))
        .collect();
}

/// Files the full discharge in a --log file, if it has one (None if not). The run must keep
/// one codec and one volume.
///
/// $$
/// \begin{align*}
/// e_k, T, s & {: \text{time on battery, run length, logging step, s (battery\_calibration::find\_run)}}\\
/// & \text{-----------------}\\
/// \theta_k & = e_k - s / 2\\
/// \text{percent}_k & = 100 \cdot \frac{T - e_k}{T}
/// \end{align*}
/// $$
pub fn import(dir: &Path, text: &str) -> Option<Result<Option<String>, String>> {
    let rows = battery_log::parse(text);
    let times: Vec<i64> = rows.iter().map(|r| return r.time).collect();
    let mvs: Vec<u16> = rows.iter().map(|r| return r.mv).collect();
    let run = battery_calibration::find_run(&times, &mvs)?;
    let rows = &rows[run.start..];

    let codecs: Vec<&String> = rows.iter().filter_map(|r| return r.codec.as_ref()).collect();
    let volumes: Vec<u8> = rows.iter().filter_map(|r| return r.volume).collect();
    let mut signals: Vec<i8> = rows.iter().filter_map(|r| return r.rssi).collect();
    signals.sort_unstable();
    let (Some(codec), Some(&volume), Some(&signal)) = (codecs.first(), volumes.first(), signals.get(signals.len() / 2)) else {
        return Some(Err("the log has no codec, volume or signal".into()));
    };
    if codecs.iter().any(|c| return c != codec) || volumes.iter().any(|&v| return v != volume) {
        return Some(Err("codec or volume changed during the run".into()));
    }

    let setup = Setup::new(codec, volume, f64::from(signal));
    let s = 2.0 * run.elapsed[0];
    let normalized = run
        .elapsed
        .iter()
        .zip(rows)
        .map(|(&e, r)| return (e - s / 2.0, r.mv, 100.0 * (run.total - e) / run.total))
        .collect();
    return Some(file(dir, &setup, Status::Discharging, &rows[0].clock, normalized, true));
}

/// Imports the full runs of every .csv file in `logs`; the messages of those newly filed.
pub fn import_dir(dir: &Path, logs: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(logs) else {
        return Vec::new();
    };
    let mut filed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|x| return x.eq_ignore_ascii_case("csv")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        match import(dir, &text) {
            Some(Ok(Some(msg))) => filed.push(format!("{} -> {msg}", name(&path))),
            Some(Err(why)) => filed.push(format!("{} not filed: {why}", name(&path))),
            _ => {}
        }
    }
    return filed;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ak_hb1_tool_test_{test}"));
        let _ = fs::remove_dir_all(&dir);
        return dir;
    }

    fn setup() -> Setup {
        return Setup::new("LDAC", 16, -44.0);
    }

    fn rows(n: usize) -> Vec<(f64, u16, f64)> {
        return (0..n).map(|i| return (10.0 * i as f64, 4000 - i as u16, 90.0 - i as f64)).collect();
    }

    #[test]
    fn signal_is_filed_in_six_db_steps() {
        assert_eq!(Setup::new("LDAC", 16, -43.0).signal, -48);
        assert_eq!(Setup::new("LDAC", 16, -48.0).signal, -48);
        assert_eq!(Setup::new("LDAC", 16, -42.0).signal, -42);
    }

    #[test]
    fn first_full_run_is_original_then_full_is_replaced() {
        let dir = temp_dir("slots");
        let s = setup();
        assert!(file(&dir, &s, Status::Discharging, "2026-12-20 14:08:28", rows(5), true).unwrap().unwrap().ends_with("(original)"));
        assert!(file(&dir, &s, Status::Discharging, "2026-12-22 10:00:00", rows(5), true).unwrap().unwrap().ends_with("(full)"));
        assert!(file(&dir, &s, Status::Discharging, "2026-12-24 10:00:00", rows(5), true).unwrap().unwrap().ends_with("(full)"));
        let ids: Vec<String> = read(&path(&dir, &s, Status::Discharging)).into_iter().map(|l| return l.id).collect();
        assert_eq!(ids, ["original 2026-12-20 14:08:28", "full 2026-12-24 10:00:00"]);
    }

    #[test]
    fn fragments_are_first_in_first_out() {
        let dir = temp_dir("fifo");
        let s = setup();
        file(&dir, &s, Status::Discharging, "2026-12-20 14:08:28", rows(5), true).unwrap();
        for day in 1..=12 {
            file(&dir, &s, Status::Discharging, &format!("2027-01-{day:02} 10:00:00"), rows(5), false).unwrap();
        }
        let ids: Vec<String> = read(&path(&dir, &s, Status::Discharging)).into_iter().map(|l| return l.id).collect();
        assert_eq!(ids.len(), 1 + FRAGMENTS);
        assert_eq!(ids[0], "original 2026-12-20 14:08:28");
        assert_eq!(ids[1], "2027-01-03 10:00:00");
        assert_eq!(ids[10], "2027-01-12 10:00:00");
    }

    #[test]
    fn same_start_time_is_filed_once() {
        let dir = temp_dir("once");
        let s = setup();
        assert!(file(&dir, &s, Status::Charging, "2027-01-01 10:00:00", rows(5), false).unwrap().is_some());
        assert!(file(&dir, &s, Status::Charging, "2027-01-01 10:00:00", rows(5), false).unwrap().is_none());
    }

    #[test]
    fn pool_falls_back_to_the_nearer_signal_step() {
        let dir = temp_dir("pool");
        file(&dir, &Setup::new("LDAC", 16, -44.0), Status::Discharging, "2027-01-01 10:00:00", rows(5), false).unwrap();
        let log = battery_calibration::from_normalized(&(0..100).map(|i| return (30.0 * i as f64, 4100 - 8 * i as u16)).collect::<Vec<_>>()).unwrap();
        // -42 is in the -42 step, 1 dB from the -48 step; -38 is nearer the -36 step.
        assert!(pool(&dir, &Setup::new("LDAC", 16, -42.0), -42.0, &log).1 > 0.0);
        assert_eq!(pool(&dir, &Setup::new("LDAC", 16, -38.0), -38.0, &log).1, 0.0);
        assert_eq!(pool(&dir, &Setup::new("LDAC", 20, -44.0), -44.0, &log).1, 0.0);
    }

    #[test]
    fn sums_run_from_the_first_row_to_the_last_change() {
        let dir = temp_dir("sums");
        let s = setup();
        // 4000 -> 3996 over 40 s, then held for 20 s.
        let mut r = rows(5);
        r.push((50.0, 3996, 86.0));
        r.push((60.0, 3996, 86.0));
        file(&dir, &s, Status::Discharging, "2027-01-01 10:00:00", r, false).unwrap();
        let log = battery_calibration::from_normalized(&(0..100).map(|i| return (30.0 * i as f64, 4100 - 8 * i as u16)).collect::<Vec<_>>()).unwrap();
        let (dp, dt) = sums(&dir, &s, &log);
        assert_eq!(dt, 40.0);
        assert!((dp - (log.percent(4000) - log.percent(3996))).abs() < 1e-9);
    }
}
