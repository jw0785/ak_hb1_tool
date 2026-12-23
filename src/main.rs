mod _platform;
mod battery_calibration;
mod battery_log;
mod cli;
mod device_control;
mod device_finder;
mod device_query;
mod gaia;
mod journal;
mod live;
mod settings;
mod time_left;
mod ui_shell;

use std::path::Path;
use std::process::ExitCode;

use device_finder::FindResult;

fn main() -> ExitCode {
    let args = match cli::parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            ui_shell::arg_error(&e);
            return ExitCode::from(2);
        }
    };
    if args.help {
        ui_shell::help();
        return ExitCode::SUCCESS;
    }
    return match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            ui_shell::error(&e);
            ExitCode::FAILURE
        }
    };
}

/// Find -> connect -> apply changes -> (power off | battery log | live | read status -> show it).
fn run(args: &cli::Args) -> Result<(), String> {
    ui_shell::banner();

    let bt_addr = match args.mac {
        Some(addr) => addr,
        None => {
            ui_shell::scanning();
            match device_finder::find_device() {
                FindResult::Confident(dev) => {
                    ui_shell::found_device(&dev, true);
                    dev.addr
                }
                FindResult::Uncertain(dev) => {
                    ui_shell::found_device(&dev, false);
                    dev.addr
                }
                FindResult::NotFound => {
                    return Err("no paired HB1 found — pass --mac AA:BB:CC:DD:EE:FF".into());
                }
            }
        }
    };

    let mut link = gaia::Link::connect(bt_addr)?;
    ui_shell::connected();

    for &change in &args.changes {
        let confirmed = device_control::apply(&mut link, change)
            .map_err(|e| format!("{} not set: {e}", ui_shell::setting_name(&change)))?;
        ui_shell::changed(&confirmed);
    }

    if args.power_off {
        device_control::power_off(&mut link).map_err(|e| format!("power off failed: {e}"))?;
        ui_shell::powered_off();
        return Ok(());
    }

    if let Some(path) = &args.log {
        let interval = args.interval.unwrap_or(battery_log::DEFAULT_INTERVAL);
        return battery_log::run(link, bt_addr, path, interval);
    }

    let calibration = load_calibration();

    if args.live {
        return live::run(link, bt_addr, &calibration, args.verbose);
    }

    let status = device_query::read_status(&mut link);
    let battery = status.battery_mv.map(|mv| return calibration.percent(mv));
    let time = saved_estimate(&status, &calibration);
    ui_shell::status_table(&status, battery, time.as_ref(), args.verbose);

    let missing = status.missing();
    if !missing.is_empty() {
        return Err(format!("could not read: {}", missing.join(", ")));
    }
    return Ok(());
}

/// Battery Time from the saved logs of the current codec, volume and signal.
fn saved_estimate(s: &device_query::Status, cal: &battery_calibration::Calibration) -> Option<time_left::Estimate> {
    let (Some(mv), Some(codec), Some(volume), Some(rssi)) = (s.battery_mv, s.codec.as_ref(), s.volume, s.rssi_dbm) else {
        return None;
    };
    let setup = journal::Setup::new(codec, volume.level(), f64::from(rssi));
    let pool = journal::pool(&journal::dir()?, &setup, f64::from(rssi), cal);
    let reading = time_left::Reading {
        mv,
        pct: cal.percent(mv),
        codec: codec.clone(),
        volume: volume.level(),
        rssi,
        charge_mode: s.charging.as_ref().is_none_or(|m| return m.0),
        clock: battery_log::local_time(),
    };
    return time_left::TimeLeft::once(reading, pool);
}

/// Copies complete runs in .\logs to the journal, then takes the newest full run there; without
/// one, the newest complete run in .\logs; without that, the built-in reference discharge.
fn load_calibration() -> battery_calibration::Calibration {
    let logs = Path::new(battery_calibration::LOG_DIR);
    let own = match journal::dir() {
        Some(dir) => {
            for msg in journal::import_dir(&dir, logs) {
                ui_shell::filed(&msg);
            }
            journal::newest_full_run(&dir).and_then(|rows| return battery_calibration::from_normalized(&rows))
        }
        None => None,
    };
    return own
        .or_else(|| return battery_calibration::load(logs))
        .unwrap_or_else(battery_calibration::reference);
}
