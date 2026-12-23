//! Everything that differs between Windows and macOS. Both files export the same names:
//! - `Rfcomm`: the byte stream to the HB1's GAIA service
//! - `paired_devices()`: every paired Bluetooth device, VID/PID where readable
//! - `Console`: raw keys and stop requests for --live
//! - `local_clock()`: [year, month, day, hour, minute, second], local time
//! - `KeepAwake`: keeps the computer from idle-sleeping, for --log only
//! - `data_dir()`, `JOURNAL_SHOWN`, `LOGS_SHOWN`: where files go, and how --help names them
//!
//! `cargo check --target aarch64-apple-darwin` on Windows catches a name one side lacks.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use self::macos::*;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("ak_hb1_tool runs on Windows and macOS only");
