//! Decoders for the Hall-effect sensor read-out and the firmware version reply.
//!
//! Both sensor dialects are plain request/reply exchanges on the command collection; the
//! keyboard does not stream depth on its own. All requests here are read-only.

use super::keys::{SENSOR_KEYS, SENSORS_PER_GROUP};
use super::{HidReport, ProtocolError};

/// Firmware version query (all families).
pub const CMD_FIRMWARE: u8 = 0x90;
/// Gen 1 (firmware 4.x) group read.
const CMD_GROUP_READ: u8 = 0xD7;
/// Wired 1.x firmware: "read" namespace and ADC sub-command.
const CMD_WIRED_READ: [u8; 2] = [0xF3, 0x50];

/// Payload length of input reports on the command collection.
pub const REPLY_LEN: usize = 64;
/// Samples come from a 12-bit ADC.
pub const MAX_COUNT: u16 = 4095;

/// One raw sensor reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SensorSample {
    /// Index into [`SENSOR_KEYS`].
    pub slot: usize,
    /// 12-bit ADC count.
    pub raw: u16,
}

fn malformed<T>(message: impl Into<String>) -> Result<T, ProtocolError> {
    Err(ProtocolError::Malformed(message.into()))
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

/// Extracts the version from a firmware reply. Gen 1 answers with bare ASCII; wired 1.x
/// firmware puts the command echo and a zero status byte in front.
pub fn parse_firmware(reply: &[u8]) -> Option<String> {
    let text = reply.strip_prefix(&[CMD_FIRMWARE, 0]).unwrap_or(reply);
    let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
    let text = std::str::from_utf8(&text[..end]).ok()?;
    let valid = text.len() >= 3
        && text.contains('.')
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    valid.then(|| text.to_owned())
}

/// Gen 1: `D7 <group 1..=5>`.
pub fn gen1_request(group: usize) -> HidReport {
    HidReport::output(&[CMD_GROUP_READ, group as u8 + 1])
}

/// Gen 1 reply: 14 raw `u16le` samples, 14 firmware-filtered copies, 8 zero bytes.
///
/// The reply carries no command echo, so the structure is checked strictly to avoid treating
/// an unrelated report as sensor data.
pub fn gen1_decode(group: usize, reply: &[u8]) -> Result<Vec<SensorSample>, ProtocolError> {
    if reply.len() != REPLY_LEN {
        return malformed(format!("expected {REPLY_LEN} bytes, got {}", reply.len()));
    }
    let samples_end = SENSORS_PER_GROUP * 4;
    if reply[samples_end..].iter().any(|&b| b != 0) {
        return malformed("sensor reply padding is not zero");
    }
    if (0..SENSORS_PER_GROUP * 2).any(|i| u16_at(reply, i * 2) > MAX_COUNT) {
        return malformed("sample exceeds the 12-bit range");
    }
    if reply.iter().all(|&b| b == 0) {
        return malformed("sensor reply is empty");
    }
    Ok((0..SENSORS_PER_GROUP)
        .map(|i| SensorSample {
            slot: group * SENSORS_PER_GROUP + i,
            raw: u16_at(reply, i * 2),
        })
        .collect())
}

fn wired_keys(group: usize) -> &'static [u8] {
    let keys = &SENSOR_KEYS[group * SENSORS_PER_GROUP..][..SENSORS_PER_GROUP];
    let used = keys.iter().position(|&k| k == 0).unwrap_or(keys.len());
    &keys[..used]
}

/// Wired 1.x: `F3 50 <n> (<hid> 00 00) x n`.
pub fn wired_request(group: usize) -> HidReport {
    let keys = wired_keys(group);
    let mut payload = vec![CMD_WIRED_READ[0], CMD_WIRED_READ[1], keys.len() as u8];
    for &key in keys {
        payload.extend([key, 0, 0]);
    }
    HidReport::output(&payload)
}

/// Wired 1.x reply: `F3 <status 00> 50 <n> (<hid> <u16le>) x n`.
pub fn wired_decode(group: usize, reply: &[u8]) -> Result<Vec<SensorSample>, ProtocolError> {
    let keys = wired_keys(group);
    if reply.len() != REPLY_LEN {
        return malformed(format!("expected {REPLY_LEN} bytes, got {}", reply.len()));
    }
    if reply[..4] != [CMD_WIRED_READ[0], 0, CMD_WIRED_READ[1], keys.len() as u8] {
        return malformed("unexpected sensor reply header");
    }
    keys.iter()
        .enumerate()
        .map(|(i, &key)| {
            let offset = 4 + i * 3;
            let raw = u16_at(reply, offset + 1);
            if reply[offset] != key {
                return malformed("key code does not match the request");
            }
            if raw > MAX_COUNT {
                return malformed("sample exceeds the 12-bit range");
            }
            Ok(SensorSample {
                slot: group * SENSORS_PER_GROUP + i,
                raw,
            })
        })
        .collect()
}

/// Builds the Gen 1 reply for a set of raw samples. Used by the mock device and by tests.
pub fn gen1_reply(samples: &[u16; SENSORS_PER_GROUP]) -> [u8; REPLY_LEN] {
    let mut reply = [0u8; REPLY_LEN];
    for (i, sample) in samples.iter().enumerate() {
        let bytes = sample.to_le_bytes();
        reply[i * 2..][..2].copy_from_slice(&bytes);
        reply[(SENSORS_PER_GROUP + i) * 2..][..2].copy_from_slice(&bytes);
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    fn padded(bytes: &[u8]) -> Vec<u8> {
        let mut reply = bytes.to_vec();
        reply.resize(REPLY_LEN, 0);
        reply
    }

    #[test]
    fn firmware_formats() {
        assert_eq!(parse_firmware(&padded(b"4.9.1")).unwrap(), "4.9.1");
        assert_eq!(
            parse_firmware(&padded(b"\x90\x001.19.7")).unwrap(),
            "1.19.7"
        );
        assert_eq!(parse_firmware(&padded(&[0xFF, 1, 2])), None);
        assert_eq!(parse_firmware(&[]), None);
    }

    #[test]
    fn gen1_round_trip() {
        let mut samples = [900u16; SENSORS_PER_GROUP];
        samples[2] = 4095;
        let decoded = gen1_decode(1, &gen1_reply(&samples)).unwrap();
        assert_eq!(decoded.len(), SENSORS_PER_GROUP);
        assert_eq!(
            decoded[2],
            SensorSample {
                slot: 16,
                raw: 4095
            }
        );
        assert_eq!(SENSOR_KEYS[decoded[2].slot], 0x1A); // W
    }

    #[test]
    fn gen1_rejects_foreign_replies() {
        assert!(gen1_decode(0, &padded(b"4.9.1")).is_err());
        assert!(gen1_decode(0, &padded(&[])).is_err());
        assert!(gen1_decode(0, &[0; 10]).is_err());
        let mut reply = gen1_reply(&[900; SENSORS_PER_GROUP]);
        reply[60] = 1;
        assert!(gen1_decode(0, &reply).is_err());
    }

    #[test]
    fn wired_request_and_reply() {
        let request = wired_request(4);
        assert_eq!(request.bytes[..5], [0x00, 0xF3, 0x50, 12, 0xE0]);

        let mut reply = vec![0xF3, 0x00, 0x50, 12];
        for (i, &key) in wired_keys(4).iter().enumerate() {
            reply.push(key);
            reply.extend((300 + i as u16).to_le_bytes());
        }
        let decoded = wired_decode(4, &padded(&reply)).unwrap();
        assert_eq!(decoded.len(), 12);
        assert_eq!(decoded[1], SensorSample { slot: 57, raw: 301 });

        reply[1] = 0xFF; // error status
        assert!(wired_decode(4, &padded(&reply)).is_err());
    }
}
