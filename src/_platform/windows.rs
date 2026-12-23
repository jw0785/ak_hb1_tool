//! Windows: Winsock RFCOMM, the paired list with VID/PID from the registry, the console, the
//! local clock and power requests.

use std::mem;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{BOOL, GUID, PCSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice, BLUETOOTH_DEVICE_INFO,
    BLUETOOTH_DEVICE_SEARCH_PARAMS, SOCKADDR_BTH,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Networking::WinSock::{
    closesocket, connect, recv, send, setsockopt, socket, WSACleanup, WSAGetLastError, WSAStartup, SEND_RECV_FLAGS,
    SOCKADDR, SOCKET, SOCK_STREAM, SOL_SOCKET, SO_RCVTIMEO, WSAETIMEDOUT,
};
use windows::Win32::System::Console::{
    FlushConsoleInputBuffer, GetConsoleMode, GetNumberOfConsoleInputEvents, GetStdHandle, ReadConsoleInputW,
    SetConsoleCtrlHandler, SetConsoleMode, CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT,
    ENABLE_PROCESSED_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExA, RegQueryValueExA, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::device_finder::DeviceInfo;

const AF_BTH: i32 = 32;
const BTHPROTO_RFCOMM: i32 = 3;
/// Serial Port service class. The HB1's GAIA service is published under it, on an RFCOMM
/// channel that changes at runtime, so Windows looks the channel up on every connect.
const SERIAL_PORT_UUID: GUID = GUID::from_u128(0x00001101_0000_1000_8000_00805f9b34fb);
/// How long one recv() blocks before the caller re-checks its deadline.
const RECV_SLICE_MS: u32 = 200;

/// The RFCOMM connection to the HB1's GAIA service. Dropping it closes the connection.
pub struct Rfcomm {
    sock: SOCKET,
    open: bool,
}

impl Rfcomm {
    pub fn connect(bt_addr: u64) -> Result<Rfcomm, String> {
        unsafe {
            let mut wsa = mem::zeroed();
            let _ = WSAStartup(0x0202, &mut wsa);
            let sock = match socket(AF_BTH, SOCK_STREAM, BTHPROTO_RFCOMM) {
                Ok(s) => s,
                Err(e) => {
                    WSACleanup();
                    return Err(format!("socket failed: {e}"));
                }
            };
            // From here on, Drop closes the socket and balances WSAStartup.
            let link = Rfcomm { sock, open: true };

            let mut addr: SOCKADDR_BTH = mem::zeroed();
            addr.addressFamily = AF_BTH as u16;
            addr.btAddr = bt_addr;
            addr.serviceClassId = SERIAL_PORT_UUID;
            addr.port = 0;
            let sa = &addr as *const SOCKADDR_BTH as *const SOCKADDR;
            if connect(sock, sa, mem::size_of::<SOCKADDR_BTH>() as i32) != 0 {
                let err = WSAGetLastError().0;
                return Err(format!("connect failed: {err}"));
            }
            let _ = setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, Some(&RECV_SLICE_MS.to_le_bytes()));
            return Ok(link);
        }
    }

    pub fn send(&self, bytes: &[u8]) {
        unsafe {
            send(self.sock, bytes, SEND_RECV_FLAGS(0));
        }
    }

    /// Waits up to RECV_SLICE_MS and appends what arrived to `buf`. False once the connection is gone.
    pub fn recv(&mut self, buf: &mut Vec<u8>) -> bool {
        if !self.open {
            return false;
        }
        let mut chunk = [0u8; 256];
        let n = unsafe { recv(self.sock, &mut chunk, SEND_RECV_FLAGS(0)) };
        if n > 0 {
            buf.extend_from_slice(&chunk[..n as usize]);
        } else if n == 0 || unsafe { WSAGetLastError() } != WSAETIMEDOUT {
            self.open = false;
        }
        return self.open;
    }
}

impl Drop for Rfcomm {
    fn drop(&mut self) {
        unsafe {
            closesocket(self.sock);
            WSACleanup();
        }
    }
}

/// Every remembered, authenticated or connected device, with the VID/PID Windows stored from
/// its Device ID record.
pub fn paired_devices() -> Vec<DeviceInfo> {
    let mut found = Vec::new();
    unsafe {
        let mut params: BLUETOOTH_DEVICE_SEARCH_PARAMS = mem::zeroed();
        params.dwSize = mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
        params.fReturnAuthenticated = true.into();
        params.fReturnConnected = true.into();
        params.fReturnRemembered = true.into();

        let mut info: BLUETOOTH_DEVICE_INFO = mem::zeroed();
        info.dwSize = mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;

        let handle = match BluetoothFindFirstDevice(&params, &mut info) {
            Ok(h) => h,
            Err(_) => return found,
        };
        loop {
            let addr = info.Address.Anonymous.ullLong;
            // Up to the first NUL: the buffer is reused, so a longer previous name leaves a tail.
            let len = info.szName.iter().position(|&c| return c == 0).unwrap_or(info.szName.len());
            let name = String::from_utf16_lossy(&info.szName[..len]);
            let (vid, pid) = read_vid_pid(addr);
            found.push(DeviceInfo { addr, name, vid, pid });
            if BluetoothFindNextDevice(handle, &mut info).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(handle);
    }
    return found;
}

fn read_vid_pid(bt_addr: u64) -> (Option<u32>, Option<u32>) {
    let reg_path = format!("SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices\\{bt_addr:012x}\0");
    let mut key = HKEY::default();
    let status = unsafe { RegOpenKeyExA(HKEY_LOCAL_MACHINE, PCSTR::from_raw(reg_path.as_ptr()), Some(0), KEY_READ, &mut key) };
    if status.is_err() {
        return (None, None);
    }
    let vid = read_reg_dword(key, "VID");
    let pid = read_reg_dword(key, "PID");
    unsafe {
        let _ = RegCloseKey(key);
    }
    return (vid, pid);
}

fn read_reg_dword(key: HKEY, name: &str) -> Option<u32> {
    let name = format!("{name}\0");
    let mut value: u32 = 0;
    let mut size: u32 = mem::size_of::<u32>() as u32;
    let mut kind = REG_VALUE_TYPE::default();
    let status = unsafe {
        RegQueryValueExA(
            key,
            PCSTR::from_raw(name.as_ptr()),
            Some(std::ptr::null_mut()),
            Some(&mut kind),
            Some(&mut value as *mut u32 as *mut u8),
            Some(&mut size),
        )
    };
    return status.is_ok().then_some(value);
}

static STOP: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(_event: u32) -> BOOL {
    STOP.store(true, Ordering::SeqCst);
    return BOOL::from(true);
}

/// The console in live mode: escape sequences on, keys one at a time and unechoed. Dropping it
/// restores the console.
pub struct Console {
    out: HANDLE,
    mode: CONSOLE_MODE,
    /// Keyboard and its mode before live mode; None when input is redirected.
    input: Option<(HANDLE, CONSOLE_MODE)>,
}

impl Console {
    pub fn enter() -> Result<Console, String> {
        let not_terminal = |_: windows::core::Error| return "--live needs a terminal, not redirected output".to_string();
        let (out, mode) = unsafe {
            let out = GetStdHandle(STD_OUTPUT_HANDLE).map_err(not_terminal)?;
            let mut mode = CONSOLE_MODE(0);
            GetConsoleMode(out, &mut mode).map_err(not_terminal)?;
            SetConsoleMode(out, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING).map_err(|e| return format!("console: {e}"))?;
            SetConsoleCtrlHandler(Some(on_ctrl), true).map_err(|e| return format!("console: {e}"))?;
            (out, mode)
        };
        // Ctrl+C becomes a key instead of a signal, so a batch file running this doesn't ask
        // "Terminate batch job (Y/N)?".
        let input = unsafe {
            GetStdHandle(STD_INPUT_HANDLE).ok().and_then(|h| {
                let mut m = CONSOLE_MODE(0);
                GetConsoleMode(h, &mut m).ok()?;
                SetConsoleMode(h, m & !(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT)).ok()?;
                return Some((h, m));
            })
        };
        STOP.store(false, Ordering::SeqCst);
        return Ok(Console { out, mode, input });
    }

    /// q, Esc or Ctrl+C was pressed, or Ctrl+Break, or the window is closing.
    pub fn stop_requested(&self) -> bool {
        if self.input.is_some_and(|(h, _)| return quit_pressed(h)) {
            STOP.store(true, Ordering::SeqCst);
        }
        return STOP.load(Ordering::SeqCst);
    }
}

impl Drop for Console {
    fn drop(&mut self) {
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

/// [year, month, day, hour, minute, second], local time.
pub fn local_clock() -> [u16; 6] {
    let t = unsafe { GetLocalTime() };
    return [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond];
}

/// Keeps Windows from sleeping while --log runs. The screen may still turn off.
pub struct KeepAwake;

impl KeepAwake {
    pub fn start() -> KeepAwake {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        return KeepAwake;
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

/// %APPDATA%\ak_hb1_tool
pub fn data_dir() -> Option<PathBuf> {
    return std::env::var_os("APPDATA").map(|d| return PathBuf::from(d).join("ak_hb1_tool"));
}

/// The journal folder, as --help names it.
pub const JOURNAL_SHOWN: &str = "%APPDATA%\\ak_hb1_tool\\log";
/// The --log folder that is imported at start, as --help names it.
pub const LOGS_SHOWN: &str = ".\\logs";
