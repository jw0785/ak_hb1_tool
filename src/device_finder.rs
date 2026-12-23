use crate::_platform;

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

/// A paired device. `vid`/`pid`: None when the system has no Device ID record for it.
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

    fn csr(&self) -> bool {
        return self.vid == Some(CSR_VID) && self.pid == Some(CSR_PID);
    }

    fn named_hb1(&self) -> bool {
        return self.name.to_lowercase().contains("hb1");
    }
}

pub enum FindResult {
    Confident(DeviceInfo),
    Uncertain(DeviceInfo),
    NotFound,
}

/// Confident: CSR VID/PID and "hb1" in the name. Uncertain: CSR VID/PID only, or "hb1" in
/// the name when the VID/PID can't be read.
pub fn find_device() -> FindResult {
    let mut devices = _platform::paired_devices();
    let mut take = |pick: &dyn Fn(&DeviceInfo) -> bool| {
        return devices.iter().position(pick).map(|i| return devices.swap_remove(i));
    };
    if let Some(dev) = take(&|d| return d.csr() && d.named_hb1()) {
        return FindResult::Confident(dev);
    }
    if let Some(dev) = take(&|d| return d.csr()) {
        return FindResult::Uncertain(dev);
    }
    if let Some(dev) = take(&|d| return d.vid.is_none() && d.named_hb1()) {
        return FindResult::Uncertain(dev);
    }
    return FindResult::NotFound;
}
