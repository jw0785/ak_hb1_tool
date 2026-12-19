use std::mem;
use windows::Win32::Devices::Bluetooth::*;

const CSR_VID: u32 = 0x000A;
const CSR_PID: u32 = 0xFFFF;

/// "AA:BB:CC:DD:EE:FF" -> 0xAABBCCDDEEFF, or None if it isn't six hex pairs.
pub fn mac_to_u64(mac: &str) -> Option<u64> {
    let parts: Vec<&str> = mac.split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    parts.iter().try_fold(0u64, |acc, p| {
        u8::from_str_radix(p, 16).ok().map(|b| (acc << 8) | u64::from(b))
    })
}

pub struct DeviceInfo {
    pub addr: u64,
    pub name: String,
    pub vid: Option<u32>,
    pub pid: Option<u32>,
}

impl DeviceInfo {
    pub fn mac_string(&self) -> String {
        let b = self.addr.to_be_bytes();
        format!("{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
            b[2], b[3], b[4], b[5], b[6], b[7])
    }
}

pub enum FindResult {
    Confident(DeviceInfo),
    Uncertain(DeviceInfo),
    NotFound,
}

pub fn find_device() -> FindResult {
    let devices = match list_paired() {
        Some(d) => d,
        None => return FindResult::NotFound,
    };

    // tier 1: VID/PID match + name contains "hb1"
    for dev in &devices {
        if dev.name.to_lowercase().contains("hb1") {
            return FindResult::Confident(DeviceInfo {
                addr: dev.addr, name: dev.name.clone(),
                vid: dev.vid, pid: dev.pid,
            });
        }
    }

    // tier 2: VID/PID matched but no name match — could still be it
    if let Some(dev) = devices.first() {
        return FindResult::Uncertain(DeviceInfo {
            addr: dev.addr, name: dev.name.clone(),
            vid: dev.vid, pid: dev.pid,
        });
    }

    // tier 3: nothing matched
    FindResult::NotFound
}

fn list_paired() -> Option<Vec<DeviceInfo>> {
    let mut results = Vec::new();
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
            Err(_) => return None,
        };

        loop {
            let bt_addr = info.Address.Anonymous.ullLong;
            let name = String::from_utf16_lossy(&info.szName)
                .trim_end_matches('\0')
                .to_string();
            let (vid, pid) = read_vid_pid(bt_addr);

            if vid == Some(CSR_VID) && pid == Some(CSR_PID) {
                results.push(DeviceInfo { addr: bt_addr, name, vid, pid });
            }

            if BluetoothFindNextDevice(handle, &mut info).is_err() {
                break;
            }
        }
        let _ = BluetoothFindDeviceClose(handle);
    }

    if results.is_empty() { None } else { Some(results) }
}

fn read_vid_pid(bt_addr: u64) -> (Option<u32>, Option<u32>) {
    let addr_hex = format!("{:012x}", bt_addr);
    let reg_path = format!(
        "SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices\\{}",
        addr_hex
    );

    let hkey = windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let mut key_handle = windows::Win32::System::Registry::HKEY::default();

    let status = unsafe {
        windows::Win32::System::Registry::RegOpenKeyExA(
            hkey,
            windows::core::PCSTR::from_raw(format!("{reg_path}\0").as_ptr()),
            Some(0),
            windows::Win32::System::Registry::KEY_READ,
            &mut key_handle,
        )
    };

    if status.is_err() {
        return (None, None);
    }

    let vid = read_reg_dword(key_handle, "VID");
    let pid = read_reg_dword(key_handle, "PID");
    unsafe {
        let _ = windows::Win32::System::Registry::RegCloseKey(key_handle);
    }

    (vid, pid)
}

fn read_reg_dword(key: windows::Win32::System::Registry::HKEY, name: &str) -> Option<u32> {
    let mut value: u32 = 0;
    let mut size: u32 = mem::size_of::<u32>() as u32;
    let mut kind = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
    let status = unsafe {
        windows::Win32::System::Registry::RegQueryValueExA(
            key,
            windows::core::PCSTR::from_raw(format!("{name}\0").as_ptr()),
            Some(std::ptr::null_mut()),
            Some(&mut kind),
            Some(&mut value as *mut u32 as *mut u8),
            Some(&mut size),
        )
    };
    if status.is_ok() { Some(value) } else { None }
}
