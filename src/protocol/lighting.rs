//! Per-key colors.
//!
//! All families share one frame: `<command> <count> (<hid> <r> <g> <b>) x count`, sent as a
//! feature report. Only the command byte differs. The firmware ignores keys the board does not
//! have, keeps showing the last frame, and never stores it in flash.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::HidReport;

/// An RGB color, serialized as `#RRGGBB`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses `RRGGBB`, optionally with a leading `#`.
    pub fn from_hex(text: &str) -> Option<Self> {
        let digits = text.trim();
        let digits = digits.strip_prefix('#').unwrap_or(digits);
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let [_, r, g, b] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
        Some(Self { r, g, b })
    }

    pub fn to_hex(self) -> String {
        format!("{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Converts hue, saturation and value, each `0.0..=1.0`.
    pub fn from_hsv([hue, saturation, value]: [f32; 3]) -> Self {
        let channel = |offset: f32| {
            let k = (offset + hue * 6.0) % 6.0;
            let level = value - value * saturation * k.min(4.0 - k).clamp(0.0, 1.0);
            (level * 255.0).round() as u8
        };
        Self::new(channel(5.0), channel(3.0), channel(1.0))
    }

    /// Hue, saturation and value, each `0.0..=1.0`. The hue of grays is 0.
    pub fn to_hsv(self) -> [f32; 3] {
        let [r, g, b] = [self.r, self.g, self.b].map(|c| f32::from(c) / 255.0);
        let max = r.max(g).max(b);
        let range = max - r.min(g).min(b);
        if range == 0.0 {
            return [0.0, 0.0, max];
        }
        let sector = if max == r {
            ((g - b) / range).rem_euclid(6.0)
        } else if max == g {
            (b - r) / range + 2.0
        } else {
            (r - g) / range + 4.0
        };
        [sector / 6.0, range / max, max]
    }
}

impl From<Color> for String {
    fn from(color: Color) -> Self {
        format!("#{}", color.to_hex())
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        Self::from_hex(&text).ok_or_else(|| format!("invalid color {text:?}"))
    }
}

/// Colors of the whole board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingConfig {
    /// Color of every key without an own entry.
    pub base: Color,
    #[serde(rename = "keys", with = "crate::profile::hid_keys")]
    pub per_key: BTreeMap<u8, Color>,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self {
            base: Color::new(255, 255, 255),
            per_key: BTreeMap::new(),
        }
    }
}

impl LightingConfig {
    pub fn key(&self, hid: u8) -> Color {
        self.per_key.get(&hid).copied().unwrap_or(self.base)
    }
}

/// Command bytes of one firmware family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightingCommands {
    /// Feature report with the colors.
    pub show: u8,
    /// Output report that returns to the lighting stored on the keyboard.
    pub release: u8,
}

impl LightingCommands {
    pub fn encode(self, config: &LightingConfig) -> HidReport {
        let keys: Vec<u8> = led_keys().collect();
        let mut payload = vec![self.show, keys.len() as u8];
        for hid in keys {
            let Color { r, g, b } = config.key(hid);
            payload.extend([hid, r, g, b]);
        }
        HidReport::feature(&payload)
    }

    pub fn encode_release(self) -> HidReport {
        HidReport::output(&[self.release])
    }
}

/// Every key any supported board can light, as HID usage codes.
fn led_keys() -> impl Iterator<Item = u8> {
    (0x04..=0x64)
        .chain(0x87..=0x8B)
        .chain(0xE0..=0xE7)
        // Fn and the media key.
        .chain([0xF0, 0xFB])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ReportKind;
    use crate::protocol::keys::full_rows;

    #[test]
    fn frame_layout() {
        let mut config = LightingConfig {
            base: Color::new(1, 2, 3),
            ..Default::default()
        };
        config.per_key.insert(0x05, Color::new(255, 0, 16));
        let commands = LightingCommands {
            show: 0x3A,
            release: 0x3B,
        };
        let report = commands.encode(&config);
        assert_eq!(report.kind, ReportKind::Feature);
        let count = led_keys().count();
        assert_eq!(report.bytes[..3], [0x00, 0x3A, count as u8]);
        assert_eq!(report.bytes[3..11], [0x04, 1, 2, 3, 0x05, 255, 0, 16]);
        assert_eq!(report.bytes.len(), 3 + 4 * count);
        // Smallest feature report of the supported boards, including the ID.
        assert!(report.bytes.len() <= 642);
        assert_eq!(commands.encode_release(), HidReport::output(&[0x3B]));
    }

    #[test]
    fn every_drawn_key_is_sent() {
        for iso in [false, true] {
            for cap in full_rows(iso, true).iter().flatten() {
                assert!(cap.hid == 0 || led_keys().any(|hid| hid == cap.hid));
            }
        }
    }

    #[test]
    fn hex_round_trip() {
        let color = Color::new(0x12, 0xAB, 0xF0);
        assert_eq!(Color::from_hex("#12abF0"), Some(color));
        assert_eq!(Color::from_hex(&color.to_hex()), Some(color));
        for bad in ["", "12ABF", "12ABF00", "+12ABF", "zzzzzz"] {
            assert_eq!(Color::from_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn hsv_round_trip() {
        assert_eq!(Color::from_hsv([0.0, 1.0, 1.0]), Color::new(255, 0, 0));
        assert_eq!(
            Color::from_hsv([1.0 / 3.0, 1.0, 1.0]),
            Color::new(0, 255, 0)
        );
        assert_eq!(
            Color::from_hsv([2.0 / 3.0, 1.0, 1.0]),
            Color::new(0, 0, 255)
        );
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(15) {
                for b in (0..=255).step_by(15) {
                    let color = Color::new(r, g, b);
                    assert_eq!(Color::from_hsv(color.to_hsv()), color);
                }
            }
        }
    }
}
