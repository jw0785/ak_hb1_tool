//! macOS: IOBluetooth RFCOMM, the paired list with VID/PID from each device's Device ID record,
//! termios, the local clock and power assertions.
//!
//! IOBluetooth delivers data and replies through the run loop, so every wait here runs it.
//! Bluetooth access comes from the terminal app (Privacy & Security › Bluetooth); without it
//! macOS kills the process.

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, Message};
use objc2_foundation::NSString;
use objc2_io_bluetooth::{
    BluetoothDeviceAddress, IOBluetoothDevice, IOBluetoothRFCOMMChannel, IOBluetoothRFCOMMChannelDelegate,
    IOBluetoothSDPServiceRecord, IOBluetoothSDPUUID,
};

use crate::device_finder::DeviceInfo;

/// Serial Port service class. The HB1 publishes GAIA under it, on an RFCOMM channel that moves
/// each time a session ends. Windows looks the channel up by this UUID on every connect; macOS
/// can't (its SDP query answers from the record read when the link came up, and the IOBluetooth
/// L2CAP a query of our own would need closes as it opens), so connect searches for it.
const SERIAL_PORT_UUID: u16 = 0x1101;
/// Device ID service class; its record holds the VID and PID.
const DEVICE_ID_UUID: u16 = 0x1200;
const VENDOR_ID_ATTR: u16 = 0x0201;
const PRODUCT_ID_ATTR: u16 = 0x0202;
/// How long one recv() runs the run loop before the caller re-checks its deadline.
const RECV_SLICE: Duration = Duration::from_millis(200);
const SDP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the HB1 gets to bring its link up when it is down.
const LINK_WAIT: Duration = Duration::from_secs(10);
/// How long a channel gets to open on a link that is up. Opens take about 0.1 s, and a channel
/// the HB1 refuses is never reported, so this is also what each wrong channel costs.
const OPEN_WAIT: Duration = Duration::from_secs(1);
/// How long an open channel gets to greet before it is taken for GAIA anyway. GAIA greets at once.
const HELLO_WAIT: Duration = Duration::from_millis(500);
/// What every GAIA frame starts with (gaia.rs).
const GAIA_START: [u8; 2] = [0xff, 0x01];
const RFCOMM_CHANNELS: std::ops::RangeInclusive<u8> = 1..=30;
/// How many of the GAIA channels that opened are remembered, for the next search.
const CHANNELS_KEPT: usize = 8;
/// How long a closing channel gets to finish before the process moves on.
const CLOSE_WAIT: Duration = Duration::from_secs(2);
const IO_RETURN_SUCCESS: c_int = 0;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source_handled: u8) -> i32;
}

/// CFRunLoopRunInMode's answer when the run loop has nothing to wait on.
const RUN_LOOP_FINISHED: i32 = 1;

/// Runs the run loop until one callback is handled or `limit` passes. The pool frees what
/// IOBluetooth autoreleases in its callbacks, which would otherwise pile up over a long --log.
fn run_loop(limit: Duration) {
    let result = autoreleasepool(|_| return unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, limit.as_secs_f64(), 1) });
    if result == RUN_LOOP_FINISHED {
        std::thread::sleep(limit);
    }
}

fn io_error(status: c_int) -> String {
    return format!("IOReturn {:#010x}", status as u32);
}

/// What the callbacks hand over. Only touched on this thread, between run-loop runs.
#[derive(Default)]
struct Inbox {
    bytes: RefCell<Vec<u8>>,
    closed: Cell<bool>,
    /// Status of the last SDP query; None while it runs.
    sdp: Cell<Option<c_int>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Delegate doesn't implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Inbox]
    struct Delegate;

    impl Delegate {
        #[unsafe(method(sdpQueryComplete:status:))]
        fn sdp_query_complete(&self, _device: Option<&IOBluetoothDevice>, status: c_int) {
            self.ivars().sdp.set(Some(status));
        }
    }

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl IOBluetoothRFCOMMChannelDelegate for Delegate {
        #[unsafe(method(rfcommChannelData:data:length:))]
        fn rfcomm_channel_data(&self, _channel: Option<&IOBluetoothRFCOMMChannel>, data: *mut c_void, length: usize) {
            if data.is_null() {
                return;
            }
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) };
            self.ivars().bytes.borrow_mut().extend_from_slice(bytes);
        }

        #[unsafe(method(rfcommChannelClosed:))]
        fn rfcomm_channel_closed(&self, _channel: Option<&IOBluetoothRFCOMMChannel>) {
            self.ivars().closed.set(true);
        }
    }
);

impl Delegate {
    fn new() -> Retained<Delegate> {
        let this = Delegate::alloc().set_ivars(Inbox::default());
        return unsafe { msg_send![super(this), init] };
    }
}

/// The RFCOMM channel to the HB1's GAIA service. Dropping it closes the channel and waits for
/// the close to finish; the Bluetooth connection itself is left to macOS, since audio may be
/// using it.
pub struct Rfcomm {
    channel: Retained<IOBluetoothRFCOMMChannel>,
    delegate: Retained<Delegate>,
}

impl Rfcomm {
    pub fn connect(bt_addr: u64) -> Result<Rfcomm, String> {
        let b = bt_addr.to_be_bytes();
        let address = BluetoothDeviceAddress { data: [b[2], b[3], b[4], b[5], b[6], b[7]] };
        let device = unsafe { IOBluetoothDevice::deviceWithAddress(&address) }.ok_or("connect failed: no such device")?;
        link_up(&device)?;
        let (cached, others) = cached_channels(&device)?;
        let mut used = used_channels(bt_addr);
        let order = search_order(cached, &others, &used);
        for &channel_id in &order {
            if let Some(rfcomm) = Rfcomm::open(&device, channel_id) {
                used.retain(|&c| return c != channel_id);
                used.insert(0, channel_id);
                used.truncate(CHANNELS_KEPT);
                save_used_channels(bt_addr, &used);
                return Ok(rfcomm);
            }
        }
        return Err(format!(
            "connect failed: GAIA answered on none of RFCOMM channels {order:?} (macOS's record names {cached}) — disconnect and reconnect the HB1"
        ));
    }

    /// The GAIA session on `channel_id`, or None if the channel doesn't open within OPEN_WAIT or
    /// is another service's. Each attempt has its own delegate, so nothing an abandoned channel
    /// reports late can reach the session.
    fn open(device: &IOBluetoothDevice, channel_id: u8) -> Option<Rfcomm> {
        let delegate = Delegate::new();
        let target: &AnyObject = &delegate;
        let mut channel = None;
        let status = unsafe { device.openRFCOMMChannelAsync_withChannelID_delegate(Some(&mut channel), channel_id, Some(target)) };
        let channel = channel?;
        if status != IO_RETURN_SUCCESS || !opens_within(&channel, &delegate, OPEN_WAIT) {
            // Never opened, so no close will be reported to wait for.
            unsafe {
                let _ = channel.closeChannel();
                let _ = channel.setDelegate(None);
            }
            return None;
        }
        if !greets_as_gaia(&delegate) {
            close_and_wait(&channel, &delegate);
            return None;
        }
        return Some(Rfcomm { channel, delegate });
    }

    pub fn send(&self, bytes: &[u8]) {
        let mut data = bytes.to_vec();
        unsafe {
            let _ = self.channel.writeSync_length(data.as_mut_ptr().cast(), data.len() as u16);
        }
    }

    /// Runs the run loop for up to RECV_SLICE and appends what arrived to `buf`. False once the
    /// channel is closed and nothing is left.
    pub fn recv(&mut self, buf: &mut Vec<u8>) -> bool {
        let inbox = self.delegate.ivars();
        if inbox.bytes.borrow().is_empty() && !inbox.closed.get() {
            run_loop(RECV_SLICE);
        }
        let mut bytes = inbox.bytes.borrow_mut();
        let got = !bytes.is_empty();
        buf.append(&mut bytes);
        return got || !inbox.closed.get();
    }
}

impl Drop for Rfcomm {
    fn drop(&mut self) {
        close_and_wait(&self.channel, &self.delegate);
    }
}

/// Whether `channel` is open by `limit`, running the run loop meanwhile.
fn opens_within(channel: &IOBluetoothRFCOMMChannel, delegate: &Delegate, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !unsafe { channel.isOpen() } {
        if Instant::now() >= deadline || delegate.ivars().closed.get() {
            return false;
        }
        run_loop(RECV_SLICE);
    }
    return true;
}

/// Closes `channel` and runs the run loop until it reports closed or CLOSE_WAIT passes. The
/// close finishes after closeChannel returns: exiting sooner may leave the channel held, and
/// opening again sooner may let the late close shut the new channel.
fn close_and_wait(channel: &IOBluetoothRFCOMMChannel, delegate: &Delegate) {
    let deadline = Instant::now() + CLOSE_WAIT;
    unsafe {
        let _ = channel.closeChannel();
    }
    while !delegate.ivars().closed.get() && Instant::now() < deadline {
        run_loop(RECV_SLICE);
    }
    unsafe {
        let _ = channel.setDelegate(None);
    }
}

/// Brings the HB1's link up if it is down, as an RFCOMM open would: the search can't wait out a
/// link coming up on each channel it tries.
fn link_up(device: &IOBluetoothDevice) -> Result<(), String> {
    if unsafe { device.isConnected() } {
        return Ok(());
    }
    let status = unsafe { device.openConnection() };
    let deadline = Instant::now() + LINK_WAIT;
    while !unsafe { device.isConnected() } {
        if status != IO_RETURN_SUCCESS {
            return Err(format!("connect failed: the HB1 doesn't answer ({})", io_error(status)));
        }
        if Instant::now() >= deadline {
            return Err("connect failed: the HB1 doesn't answer".into());
        }
        run_loop(RECV_SLICE);
    }
    return Ok(());
}

/// Whether the first bytes a new channel sends start a GAIA frame: the HB1 greets a new client at
/// once. Silence for HELLO_WAIT counts as GAIA too. The bytes stay in the inbox for the session.
fn greets_as_gaia(delegate: &Delegate) -> bool {
    let inbox = delegate.ivars();
    let deadline = Instant::now() + HELLO_WAIT;
    while inbox.bytes.borrow().len() < GAIA_START.len() && !inbox.closed.get() && Instant::now() < deadline {
        run_loop(RECV_SLICE);
    }
    let bytes = inbox.bytes.borrow();
    return !inbox.closed.get() && (bytes.len() < GAIA_START.len() || bytes.starts_with(&GAIA_START));
}

/// The channels to try, in order: the one macOS's record names (right until a session on it
/// ends), the others GAIA used before, the rest, and last the one GAIA used last, which the end
/// of that session moved it off unless the HB1 restarted since. `others` belong to other services.
fn search_order(cached: u8, others: &[u8], used: &[u8]) -> Vec<u8> {
    let last = used.first().copied();
    let earlier = used.iter().skip(1).copied();
    let rest = RFCOMM_CHANNELS.filter(|&c| return Some(c) != last);
    let mut order: Vec<u8> = Vec::new();
    for c in std::iter::once(cached).chain(earlier).chain(rest).chain(last) {
        if !order.contains(&c) && !others.contains(&c) {
            order.push(c);
        }
    }
    return order;
}

/// Where the GAIA channels that opened on device `bt_addr` are remembered.
fn used_channels_file(bt_addr: u64) -> Option<PathBuf> {
    return data_dir().map(|d| return d.join(format!("gaia_channels_{bt_addr:012x}")));
}

/// The GAIA channels that opened on device `bt_addr`, most recent first.
fn used_channels(bt_addr: u64) -> Vec<u8> {
    let text = used_channels_file(bt_addr).and_then(|p| return std::fs::read_to_string(p).ok()).unwrap_or_default();
    return text.split_whitespace().filter_map(|w| return w.parse().ok()).filter(|c| return RFCOMM_CHANNELS.contains(c)).collect();
}

/// Best effort: a channel not remembered only makes the next search longer.
fn save_used_channels(bt_addr: u64, channels: &[u8]) {
    let Some(path) = used_channels_file(bt_addr) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let words: Vec<String> = channels.iter().map(|c| return c.to_string()).collect();
    let _ = std::fs::write(path, words.join(" ") + "\n");
}

/// What macOS's records for the HB1 say: the RFCOMM channel of its Serial Port service, and the
/// channels of its other services, which GAIA can't be on. The query only fetches what bluetoothd
/// read when the link came up.
fn cached_channels(device: &IOBluetoothDevice) -> Result<(u8, Vec<u8>), String> {
    let delegate = Delegate::new();
    let target: &AnyObject = &delegate;
    let started = unsafe { device.performSDPQuery(Some(target)) };
    if started != IO_RETURN_SUCCESS {
        return Err(format!("connect failed: SDP query {}", io_error(started)));
    }
    let deadline = Instant::now() + SDP_TIMEOUT;
    while delegate.ivars().sdp.get().is_none() {
        if Instant::now() >= deadline {
            // The query may still answer later, so the delegate has to outlive this connect.
            std::mem::forget(delegate.retain());
            return Err("connect failed: no answer to the SDP query".into());
        }
        run_loop(RECV_SLICE);
    }
    if let Some(status) = delegate.ivars().sdp.get().filter(|&s| return s != IO_RETURN_SUCCESS) {
        return Err(format!("connect failed: SDP query {}", io_error(status)));
    }
    let uuid = unsafe { IOBluetoothSDPUUID::uuid16(SERIAL_PORT_UUID) }.ok_or("connect failed: no SDP UUID")?;
    let record = unsafe { device.getServiceRecordForUUID(Some(&uuid)) }.ok_or("connect failed: no Serial Port service")?;
    let mut gaia: u8 = 0;
    if unsafe { record.getRFCOMMChannelID(&mut gaia) } != IO_RETURN_SUCCESS {
        return Err("connect failed: the Serial Port service has no RFCOMM channel".into());
    }
    let mut others = Vec::new();
    for object in unsafe { device.services() }.iter().flat_map(|records| return records.iter()) {
        let Some(record) = object.downcast_ref::<IOBluetoothSDPServiceRecord>() else {
            continue;
        };
        let mut id: u8 = 0;
        if unsafe { record.getRFCOMMChannelID(&mut id) } == IO_RETURN_SUCCESS && id != gaia {
            others.push(id);
        }
    }
    return Ok((gaia, others));
}

/// Every paired device, with the VID/PID from the Device ID record macOS cached, if any.
pub fn paired_devices() -> Vec<DeviceInfo> {
    let Some(devices) = (unsafe { IOBluetoothDevice::pairedDevices() }) else {
        return Vec::new();
    };
    let device_id = unsafe { IOBluetoothSDPUUID::uuid16(DEVICE_ID_UUID) };
    let mut found = Vec::new();
    for object in devices.iter() {
        let Some(device) = object.downcast_ref::<IOBluetoothDevice>() else {
            continue;
        };
        let addr = unsafe { device.getAddress().as_ref() }
            .map_or(0, |a| return a.data.iter().fold(0u64, |acc, &b| return (acc << 8) | u64::from(b)));
        let name = unsafe { device.nameOrAddress() }.map_or_else(String::new, |n| return n.to_string());
        let record = device_id.as_ref().and_then(|uuid| return unsafe { device.getServiceRecordForUUID(Some(uuid)) });
        let number = |attr: u16| {
            return record
                .as_ref()
                .and_then(|r| return unsafe { r.getAttributeDataElement(attr) })
                .and_then(|e| return unsafe { e.getNumberValue() })
                .map(|n| return n.unsignedIntValue());
        };
        found.push(DeviceInfo { addr, name, vid: number(VENDOR_ID_ATTR), pid: number(PRODUCT_ID_ATTR) });
    }
    return found;
}

static STOP: AtomicBool = AtomicBool::new(false);
/// Ctrl+C from elsewhere, kill, and the terminal window closing.
const STOP_SIGNALS: [c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

extern "C" fn on_signal(_signal: c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// The terminal in live mode: keys one at a time and unechoed, with Ctrl+C as a key like on
/// Windows. Dropping it restores the terminal.
pub struct Console {
    /// The keyboard's mode before live mode; None when input is not a terminal.
    input: Option<libc::termios>,
}

impl Console {
    pub fn enter() -> Result<Console, String> {
        if unsafe { libc::isatty(libc::STDOUT_FILENO) } != 1 {
            return Err("--live needs a terminal, not redirected output".into());
        }
        let input = unsafe {
            let mut saved: libc::termios = std::mem::zeroed();
            if libc::isatty(libc::STDIN_FILENO) == 1 && libc::tcgetattr(libc::STDIN_FILENO, &mut saved) == 0 {
                let mut raw = saved;
                raw.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
                // read() returns at once, with whatever is there.
                raw.c_cc[libc::VMIN] = 0;
                raw.c_cc[libc::VTIME] = 0;
                (libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw) == 0).then_some(saved)
            } else {
                None
            }
        };
        STOP.store(false, Ordering::SeqCst);
        let handler = on_signal as extern "C" fn(c_int) as libc::sighandler_t;
        for s in STOP_SIGNALS {
            unsafe {
                libc::signal(s, handler);
            }
        }
        return Ok(Console { input });
    }

    /// q, Esc or Ctrl+C was pressed, or a stop signal arrived.
    pub fn stop_requested(&self) -> bool {
        if self.input.is_some() && quit_pressed() {
            STOP.store(true, Ordering::SeqCst);
        }
        return STOP.load(Ordering::SeqCst);
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        unsafe {
            for s in STOP_SIGNALS {
                libc::signal(s, libc::SIG_DFL);
            }
            if let Some(saved) = &self.input {
                libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, saved);
            }
        }
    }
}

/// Reads every pending key; true if q, Q, Esc or Ctrl+C is among them. Never waits.
/// An Esc that starts an arrow-key sequence doesn't count.
fn quit_pressed() -> bool {
    let mut quit = false;
    loop {
        let mut chunk = [0u8; 64];
        let n = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            return quit;
        }
        let keys = &chunk[..n as usize];
        for (i, &k) in keys.iter().enumerate() {
            let lone_esc = k == 0x1B && !matches!(keys.get(i + 1), Some(b'[' | b'O'));
            quit |= matches!(k, b'q' | b'Q' | 0x03) || lone_esc;
        }
    }
}

/// [year, month, day, hour, minute, second], local time.
pub fn local_clock() -> [u16; 6] {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        return [t.tm_year + 1900, t.tm_mon + 1, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec].map(|v| return v as u16);
    }
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(kind: *const c_void, level: u32, name: *const c_void, id: *mut u32) -> c_int;
    fn IOPMAssertionRelease(id: u32) -> c_int;
}

const ASSERTION_LEVEL_ON: u32 = 255;

/// Keeps macOS from idle-sleeping while --log runs. The screen may still turn off.
pub struct KeepAwake(Option<u32>);

impl KeepAwake {
    pub fn start() -> KeepAwake {
        // NSString and CFString are the same object.
        let kind = NSString::from_str("PreventUserIdleSystemSleep");
        let name = NSString::from_str("ak_hb1_tool --log");
        let mut id = 0u32;
        let status = unsafe {
            IOPMAssertionCreateWithName(Retained::as_ptr(&kind).cast(), ASSERTION_LEVEL_ON, Retained::as_ptr(&name).cast(), &mut id)
        };
        return KeepAwake((status == IO_RETURN_SUCCESS).then_some(id));
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(id) = self.0 {
            unsafe {
                IOPMAssertionRelease(id);
            }
        }
    }
}

/// ~/Library/Application Support/ak_hb1_tool
pub fn data_dir() -> Option<PathBuf> {
    return std::env::var_os("HOME").map(|h| return PathBuf::from(h).join("Library/Application Support/ak_hb1_tool"));
}

/// The journal folder, as --help names it.
pub const JOURNAL_SHOWN: &str = "~/Library/Application Support/ak_hb1_tool/log";
/// The --log folder that is imported at start, as --help names it.
pub const LOGS_SHOWN: &str = "./logs";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_search_tries_the_cached_channel_then_counts_up() {
        assert_eq!(search_order(5, &[], &[])[..4], [5, 1, 2, 3]);
        assert_eq!(search_order(5, &[], &[]).len(), 30);
    }

    #[test]
    fn channels_used_before_come_next_and_the_last_one_comes_last() {
        // A session on 1 just ended: macOS still names 1, and GAIA was on 14 before.
        let order = search_order(1, &[], &[1, 14]);
        assert_eq!(order[..3], [1, 14, 2]);
        assert_eq!(order.len(), 30);
        // A session on 14 ended and the link came back up naming 1.
        let order = search_order(1, &[], &[14, 1]);
        assert_eq!(order[..2], [1, 2]);
        assert_eq!(order.last(), Some(&14));
    }

    #[test]
    fn other_services_channels_are_never_tried() {
        let order = search_order(1, &[2, 3], &[1, 14, 2]);
        assert_eq!(order[..3], [1, 14, 4]);
        assert!(!order.contains(&2) && !order.contains(&3));
        assert_eq!(order.len(), 28);
    }
}
