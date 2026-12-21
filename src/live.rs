//! --live: reads the status every INTERVAL and redraws it in place until q or Esc. Finished logs
//! go reading -> memory (time_left) -> disk (journal) as soon as they are cut.

use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::battery_calibration::Calibration;
use crate::battery_log::local_time;
use crate::device_query::{self, Status};
use crate::gaia::Link;
use crate::journal::{self, Setup};
use crate::time_left::{Reading, TimeLeft, INTERVAL};
use crate::ui_shell::{self, LiveScreen};

/// How often a sleeping loop checks for q.
const STOP_POLL: Duration = Duration::from_millis(100);

/// Setup values from the last poll that had them.
struct Known {
    codec: String,
    volume: u8,
    rssi: i8,
    charge_mode: bool,
}

impl Known {
    fn update(&mut self, s: &Status) {
        if let Some(codec) = &s.codec {
            self.codec.clone_from(codec);
        }
        if let Some(volume) = s.volume {
            self.volume = volume.level();
        }
        if let Some(rssi) = s.rssi_dbm {
            self.rssi = rssi;
        }
        if let Some(mode) = &s.charging {
            self.charge_mode = mode.0;
        }
    }
}

pub fn run(link: Link, bt_addr: u64, calibration: Option<&Calibration>, verbose: bool) -> Result<(), String> {
    let screen = LiveScreen::enter()?;
    let journal = journal::dir();
    let mut link = Some(link);
    let mut time_left = TimeLeft::new();
    let mut pooled: Option<Option<Setup>> = None;
    let mut known = Known { codec: "unknown".into(), volume: 0, rssi: 0, charge_mode: true };
    let mut last: Option<(Status, Option<f64>)> = None;
    let mut note = String::new();
    let mut filed: Vec<String> = Vec::new();

    while !screen.stop_requested() {
        let tick = Instant::now();
        if link.is_none() {
            match Link::connect(bt_addr) {
                Ok(l) => link = Some(l),
                Err(e) => note = format!("HB1 not answering ({e}), retrying"),
            }
        }
        if let Some(l) = link.as_mut() {
            let status = device_query::read_status(l);
            let read_at = Instant::now();
            if device_query::usb_changed(l) {
                time_left.usb_changed();
            }
            match status.battery_mv {
                Some(mv) => {
                    known.update(&status);
                    let battery = calibration.map(|c| return c.percent(mv));
                    if let Some(pct) = battery {
                        let reading = Reading {
                            mv,
                            pct,
                            codec: known.codec.clone(),
                            volume: known.volume,
                            rssi: known.rssi,
                            charge_mode: known.charge_mode,
                            clock: local_time(),
                        };
                        time_left.add(read_at, reading);
                    }
                    note.clear();
                    last = Some((status, battery));
                }
                None => {
                    link = None;
                    time_left.finish();
                    note = "HB1 not answering, retrying".into();
                }
            }
        }

        if let (Some(dir), Some(cal)) = (&journal, calibration) {
            let saved = file_closed(dir, &mut time_left);
            if !saved.is_empty() {
                pooled = None;
            }
            filed.extend(saved);
            let current = time_left.setup();
            let setup = current.as_ref().map(|(s, _)| return s.clone());
            if pooled.as_ref() != Some(&setup) {
                time_left.set_pool(current.as_ref().map_or((0.0, 0.0), |(s, rssi)| return journal::pool(dir, s, *rssi, cal)));
                pooled = Some(setup);
            }
        }

        let estimate = time_left.estimate();
        let table = last.as_ref().map(|(s, b)| return (s, *b, b.map(|_| return &estimate)));
        let shown = if note.is_empty() { filed.last().map_or("", |f| return f.as_str()) } else { note.as_str() };
        screen.draw(&local_time(), table, verbose, shown);

        while tick.elapsed() < INTERVAL && !screen.stop_requested() {
            sleep(STOP_POLL);
        }
    }

    drop(screen);
    if let Some((s, battery)) = &last {
        let estimate = time_left.estimate();
        ui_shell::status_table(s, *battery, battery.map(|_| return &estimate), verbose);
    }
    time_left.finish();
    if let Some(dir) = &journal {
        filed.extend(file_closed(dir, &mut time_left));
    }
    for msg in &filed {
        ui_shell::filed(msg);
    }
    return Ok(());
}

/// Saves the logs time_left has cut; a message for each.
fn file_closed(dir: &Path, time_left: &mut TimeLeft) -> Vec<String> {
    let mut filed = Vec::new();
    for c in time_left.take_closed() {
        match journal::file(dir, &c.setup, c.status, &c.stamp, c.rows, c.full) {
            Ok(Some(msg)) => filed.push(format!("saved {msg}")),
            Ok(None) => {}
            Err(e) => filed.push(format!("not saved: {e}")),
        }
    }
    return filed;
}
