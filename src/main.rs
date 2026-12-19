mod cli;
mod device_control;
mod device_finder;
mod device_query;
mod gaia;
mod ui_shell;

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
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            ui_shell::error(&e);
            ExitCode::FAILURE
        }
    }
}

/// Find -> connect -> apply changes -> read status -> show it.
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

    if let Some(level) = args.volume {
        let level = device_control::set_volume(&mut link, level)
            .map_err(|e| format!("volume not set: {e}"))?;
        ui_shell::volume_set(level);
    }

    let status = device_query::read_status(&mut link);
    ui_shell::status_table(&status);

    let missing = status.missing();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("could not read: {}", missing.join(", ")))
    }
}
