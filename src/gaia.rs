//! GAIA transport: the RFCOMM connection to the HB1 and frame encoding/decoding.
//! Knows nothing about what any command means.
//!
//! Frame: ff 01 | flags | len | 00 0a (CSR vendor id) | cmd hi | cmd lo | payload[len] | [checksum if flags & 1]
//! A reply to cmd C is C | 0x8000, and its payload starts with a status byte (00 = ok).

use std::mem;
use std::time::{Duration, Instant};
use windows::core::GUID;
use windows::Win32::Devices::Bluetooth::SOCKADDR_BTH;
use windows::Win32::Networking::WinSock::*;

const AF_BTH: i32 = 32;
const BTHPROTO_RFCOMM: i32 = 3;
/// Serial Port service class. The HB1's GAIA service is published under it, on an RFCOMM
/// channel that changes at runtime, so Windows looks the channel up on every connect.
const SERIAL_PORT_UUID: GUID = GUID::from_u128(0x00001101_0000_1000_8000_00805f9b34fb);

const SOF: u8 = 0xff;
const VERSION: u8 = 0x01;
const VENDOR: [u8; 2] = [0x00, 0x0a];
const ACK: u16 = 0x8000;
/// Sent by the HB1 when a client connects; the Android app answers it with 0x9005 [01].
const HELLO: u16 = 0x1005;
/// Event notification, pushed unprompted; the payload starts with the event id.
const EVENT: u16 = 0x4003;

/// How long one recv() blocks before we re-check the deadline.
const RECV_SLICE_MS: u32 = 200;
/// The HB1 answers in batches roughly 0.5 s apart, so allow well over that.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

pub struct Frame {
    pub cmd: u16,
    pub payload: Vec<u8>,
}

/// An open GAIA session. Dropping it closes the connection.
pub struct Link {
    sock: SOCKET,
    buf: Vec<u8>,
    open: bool,
    /// EVENT payloads seen while waiting for replies.
    events: Vec<Vec<u8>>,
}

impl Link {
    pub fn connect(bt_addr: u64) -> Result<Link, String> {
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
            let link = Link { sock, buf: Vec::new(), open: true, events: Vec::new() };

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
            Ok(link)
        }
    }

    /// Sends `cmd` and waits for its reply (`cmd | 0x8000`). Events are kept for `take_events`;
    /// anything else the HB1 sends meanwhile, such as volume reports from the knob, is skipped.
    pub fn request(&mut self, cmd: u16, payload: &[u8]) -> Option<Frame> {
        self.send(cmd, payload);
        let deadline = Instant::now() + REPLY_TIMEOUT;
        loop {
            while let Some(frame) = self.next_frame() {
                if frame.cmd == HELLO {
                    self.send(HELLO | ACK, &[0x01]);
                } else if frame.cmd == EVENT {
                    self.events.push(frame.payload);
                } else if frame.cmd == cmd | ACK {
                    return Some(frame);
                }
            }
            if Instant::now() >= deadline || !self.fill() {
                return None;
            }
        }
    }

    /// EVENT payloads received since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<Vec<u8>> {
        return mem::take(&mut self.events);
    }

    fn send(&self, cmd: u16, payload: &[u8]) {
        let [hi, lo] = cmd.to_be_bytes();
        let mut frame = vec![SOF, VERSION, 0x00, payload.len() as u8, VENDOR[0], VENDOR[1], hi, lo];
        frame.extend_from_slice(payload);
        unsafe {
            send(self.sock, &frame, SEND_RECV_FLAGS(0));
        }
    }

    /// One recv() into the buffer. False once the connection is gone.
    fn fill(&mut self) -> bool {
        if !self.open {
            return false;
        }
        let mut chunk = [0u8; 256];
        let n = unsafe { recv(self.sock, &mut chunk, SEND_RECV_FLAGS(0)) };
        if n > 0 {
            self.buf.extend_from_slice(&chunk[..n as usize]);
        } else if n == 0 || unsafe { WSAGetLastError() } != WSAETIMEDOUT {
            self.open = false;
        }
        self.open
    }

    /// Takes the next complete frame out of the buffer, dropping any bytes before a frame start.
    fn next_frame(&mut self) -> Option<Frame> {
        match self.buf.windows(2).position(|w| w == [SOF, VERSION]) {
            Some(start) => {
                self.buf.drain(..start);
            }
            None => {
                let keep = usize::from(self.buf.last() == Some(&SOF));
                self.buf.drain(..self.buf.len() - keep);
                return None;
            }
        }
        if self.buf.len() < 8 {
            return None;
        }
        let len = self.buf[3] as usize;
        let total = 8 + len + usize::from(self.buf[2] & 1);
        if self.buf.len() < total {
            return None;
        }
        let raw: Vec<u8> = self.buf.drain(..total).collect();
        Some(Frame {
            cmd: u16::from_be_bytes([raw[6], raw[7]]),
            payload: raw[8..8 + len].to_vec(),
        })
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        unsafe {
            closesocket(self.sock);
            WSACleanup();
        }
    }
}

/// Splits a reply payload into its value bytes, or the error status the HB1 returned.
pub fn reply_value(frame: &Frame) -> Result<&[u8], u8> {
    match frame.payload.split_first() {
        Some((0, value)) => Ok(value),
        Some((&status, _)) => Err(status),
        None => Err(0xff),
    }
}
