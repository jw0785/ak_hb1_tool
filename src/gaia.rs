//! GAIA framing over the RFCOMM connection (_platform::Rfcomm).
//! Knows nothing about what any command means.
//!
//! Frame: ff 01 | flags | len | 00 0a (CSR vendor id) | cmd hi | cmd lo | payload[len] | [checksum if flags & 1]
//! A reply to cmd C is C | 0x8000, and its payload starts with a status byte (00 = ok).

use std::mem;
use std::time::{Duration, Instant};

use crate::_platform::Rfcomm;

const SOF: u8 = 0xff;
const VERSION: u8 = 0x01;
const VENDOR: [u8; 2] = [0x00, 0x0a];
const ACK: u16 = 0x8000;
/// Sent by the HB1 when a client connects; the Android app answers it with 0x9005 [01].
const HELLO: u16 = 0x1005;
/// Event notification, pushed unprompted; the payload starts with the event id.
const EVENT: u16 = 0x4003;

/// The HB1 answers in batches roughly 0.5 s apart, so allow well over that.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

pub struct Frame {
    pub cmd: u16,
    pub payload: Vec<u8>,
}

/// An open GAIA session. Dropping it closes the connection.
pub struct Link {
    io: Rfcomm,
    buf: Vec<u8>,
    /// EVENT payloads seen while waiting for replies.
    events: Vec<Vec<u8>>,
}

impl Link {
    pub fn connect(bt_addr: u64) -> Result<Link, String> {
        return Ok(Link { io: Rfcomm::connect(bt_addr)?, buf: Vec::new(), events: Vec::new() });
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
            if Instant::now() >= deadline || !self.io.recv(&mut self.buf) {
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
        self.io.send(&frame);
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

/// Splits a reply payload into its value bytes, or the error status the HB1 returned.
pub fn reply_value(frame: &Frame) -> Result<&[u8], u8> {
    match frame.payload.split_first() {
        Some((0, value)) => Ok(value),
        Some((&status, _)) => Err(status),
        None => Err(0xff),
    }
}
