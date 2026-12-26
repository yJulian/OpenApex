//! Actuation point and rapid-trigger settings.
//!
//! The firmware does not take millimetres. It compares the sensor against two 8-bit thresholds
//! per key: `h` (press registers above it) and `l` (release registers below it). The tables
//! below map 0.1 mm steps to the `(l, h)` pairs that SteelSeries' own software uses.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::keys::{actuation_keys, is_layout_specific};
use super::{HidReport, ProtocolError};

/// Shallowest configurable actuation point.
pub const MIN_MM: f32 = 0.1;
/// Deepest configurable actuation point; also the full key travel.
pub const MAX_MM: f32 = 4.0;

/// Gen 1 actuation frame. The meaning of the second byte is unknown.
const CMD_GEN1: [u8; 2] = [0x31, 0x47];
/// `(l, h)` that the vendor software sends for keys the board does not have.
const GEN1_ABSENT: (u8, u8) = (0x1F, 0x23);
/// Live-settings namespace on wired 1.x firmware (RAM only).
const CMD_WIRED: u8 = 0x38;
const SUB_THRESHOLDS: u8 = 0x61;
const SUB_RELEASE_MODE: u8 = 0x62;
const SUB_SENSITIVITY: u8 = 0x65;
const RELEASE_NORMAL: u8 = 0;
const RELEASE_RAPID: u8 = 2;

/// Settings of a single key.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyActuation {
    pub actuation_mm: f32,
    pub rapid_trigger: bool,
    /// Travel that toggles the key again while rapid trigger is active.
    pub sensitivity_mm: f32,
}

impl Default for KeyActuation {
    fn default() -> Self {
        Self {
            actuation_mm: 1.8,
            rapid_trigger: false,
            sensitivity_mm: 0.2,
        }
    }
}

/// Global settings plus per-key overrides, keyed by HID usage code.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActuationConfig {
    pub global: KeyActuation,
    #[serde(rename = "keys", with = "crate::profile::hid_keys")]
    pub per_key: BTreeMap<u8, KeyActuation>,
}

impl ActuationConfig {
    /// Effective settings of a key.
    pub fn key(&self, hid: u8) -> KeyActuation {
        self.per_key.get(&hid).copied().unwrap_or(self.global)
    }

    pub fn uses_rapid_trigger(&self) -> bool {
        self.global.rapid_trigger || self.per_key.values().any(|key| key.rapid_trigger)
    }
}

/// `(l, h)` thresholds for 0.1 mm ..= 4.0 mm.
pub struct ActuationTable {
    pairs: [(u8, u8); 40],
    /// Levels (1-based, 0.1 mm each) that must not be sent on this family.
    blocked: &'static [usize],
}

impl ActuationTable {
    /// Nearest level (1..=40) that is safe to send.
    fn level(&self, mm: f32) -> usize {
        let wanted = (mm.clamp(MIN_MM, MAX_MM) * 10.0).round() as usize;
        (1..=self.pairs.len())
            .filter(|level| !self.blocked.contains(level))
            .min_by_key(|level| level.abs_diff(wanted))
            .unwrap_or(wanted)
    }

    /// The actuation point that is actually applied when `mm` is requested.
    pub fn snap(&self, mm: f32) -> f32 {
        self.level(mm) as f32 / 10.0
    }

    /// `(l, h)` for a requested actuation point.
    pub fn thresholds(&self, mm: f32) -> (u8, u8) {
        self.pairs[self.level(mm) - 1]
    }

    /// Estimates key travel from a normalized sensor reading (0 = rest, 1 = bottomed out).
    ///
    /// Hall sensors respond non-linearly: most of the signal change happens near the bottom.
    /// The threshold table is the best public description of that curve, so it is inverted
    /// here by piecewise-linear interpolation. The result is an estimate, not a measurement.
    pub fn travel_mm(&self, signal: f32) -> f32 {
        let full = self.pairs[39].1 as f32;
        let level = signal.clamp(0.0, 1.0) * full;
        let (mut prev_mm, mut prev_h) = (0.0f32, 0.0f32);
        for (i, &(_, h)) in self.pairs.iter().enumerate() {
            let (mm, h) = ((i + 1) as f32 / 10.0, h as f32);
            let last = i == 39;
            // Skip plateaus and dips so that the curve is strictly increasing.
            if h <= prev_h || (h >= full && !last) {
                continue;
            }
            if level <= h {
                return prev_mm + (mm - prev_mm) * (level - prev_h) / (h - prev_h);
            }
            (prev_mm, prev_h) = (mm, h);
        }
        MAX_MM
    }

    /// Inverse of [`Self::travel_mm`]. Used by the mock device.
    pub fn signal_for(&self, mm: f32) -> f32 {
        let mm = mm.clamp(0.0, MAX_MM);
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if self.travel_mm(mid) < mm {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    }
}

/// Gen 1 (`0x1610`, `0x1614`), captured on firmware 4.16.8.
///
/// The published value for level 23 has an implausible press threshold (204), level 32 made keys
/// repeat uncontrollably on real hardware, and levels 37 to 39 were never
/// seen in a capture, so these snap to a neighbour; their entries only shape the travel curve.
pub static TABLE_GEN1: ActuationTable = ActuationTable {
    pairs: [
        (6, 6),
        (5, 6),
        (6, 8),
        (8, 10),
        (10, 11),
        (11, 13),
        (13, 15),
        (15, 18),
        (18, 20),
        (20, 23),
        (23, 25),
        (25, 28),
        (28, 31),
        (31, 35),
        (35, 38),
        (38, 42),
        (42, 46),
        (46, 50),
        (50, 55),
        (55, 59),
        (59, 64),
        (64, 70),
        (70, 76),
        (76, 82),
        (82, 89),
        (89, 96),
        (96, 104),
        (104, 113),
        (113, 123),
        (123, 133),
        (133, 144),
        (145, 157),
        (156, 170),
        (170, 184),
        (184, 192),
        (192, 200),
        (201, 209),
        (209, 218),
        (211, 218),
        (212, 217),
    ],
    blocked: &[23, 32, 37, 38, 39],
};

/// Wired TKL 2023 (`0x1628`).
pub static TABLE_2023: ActuationTable = ActuationTable {
    pairs: [
        (5, 5),
        (4, 5),
        (5, 6),
        (6, 8),
        (8, 10),
        (10, 12),
        (12, 14),
        (14, 16),
        (16, 18),
        (18, 21),
        (21, 24),
        (24, 27),
        (27, 30),
        (29, 33),
        (33, 36),
        (36, 39),
        (40, 43),
        (42, 47),
        (47, 52),
        (52, 57),
        (57, 62),
        (62, 68),
        (68, 74),
        (74, 81),
        (81, 88),
        (87, 95),
        (95, 104),
        (104, 114),
        (114, 124),
        (123, 134),
        (134, 147),
        (147, 161),
        (161, 175),
        (174, 189),
        (189, 197),
        (197, 206),
        (206, 215),
        (215, 224),
        (217, 224),
        (219, 224),
    ],
    blocked: &[],
};

/// Wired Gen 3 (`0x1640`, `0x1642`).
pub static TABLE_GEN3: ActuationTable = ActuationTable {
    pairs: [
        (4, 4),
        (3, 4),
        (4, 5),
        (5, 7),
        (7, 8),
        (8, 10),
        (10, 11),
        (11, 13),
        (13, 15),
        (15, 17),
        (17, 19),
        (19, 22),
        (22, 24),
        (24, 27),
        (27, 30),
        (30, 34),
        (34, 37),
        (37, 40),
        (40, 44),
        (44, 49),
        (49, 54),
        (54, 59),
        (59, 65),
        (65, 72),
        (72, 79),
        (79, 86),
        (86, 94),
        (94, 103),
        (103, 113),
        (113, 124),
        (124, 136),
        (136, 148),
        (148, 164),
        (164, 180),
        (180, 189),
        (189, 199),
        (199, 209),
        (209, 219),
        (211, 219),
        (213, 219),
    ],
    blocked: &[],
};

/// Gen 1: `31 47 (<hid> <h> <l>) x 68`. Always carries the full table.
pub fn encode_gen1(
    config: &ActuationConfig,
    has_key: &dyn Fn(u8) -> bool,
) -> Result<Vec<HidReport>, ProtocolError> {
    if config.uses_rapid_trigger() {
        return Err(ProtocolError::Unsupported(
            "no rapid-trigger command is known for Gen 1 firmware",
        ));
    }
    let mut payload = CMD_GEN1.to_vec();
    for key in actuation_keys() {
        let (l, h) = if is_layout_specific(key) && !has_key(key) {
            GEN1_ABSENT
        } else {
            TABLE_GEN1.thresholds(config.key(key).actuation_mm)
        };
        payload.extend([key, h, l]);
    }
    Ok(vec![HidReport::feature(&payload)])
}

/// Wired 1.x: `38 61` thresholds, `38 62` release mode, `38 65` rapid-trigger sensitivity.
///
/// All three only change RAM; the stored profile is untouched.
pub fn encode_wired(config: &ActuationConfig, table: &ActuationTable) -> Vec<HidReport> {
    let count = actuation_keys().count() as u8;
    let mut thresholds = vec![CMD_WIRED, SUB_THRESHOLDS, count, 0];
    let mut modes = vec![CMD_WIRED, SUB_RELEASE_MODE, count];
    let mut sensitivity = vec![CMD_WIRED, SUB_SENSITIVITY, count];
    for hid in actuation_keys() {
        let key = config.key(hid);
        let (l, h) = table.thresholds(key.actuation_mm);
        thresholds.extend([hid, h, l]);
        modes.extend([
            hid,
            if key.rapid_trigger {
                RELEASE_RAPID
            } else {
                RELEASE_NORMAL
            },
        ]);
        let steps = (key.sensitivity_mm.clamp(MIN_MM, MAX_MM) * 10.0).round() as u8;
        sensitivity.extend([hid, steps]);
    }
    [thresholds, sensitivity, modes]
        .iter()
        .map(|payload| HidReport::feature(payload))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uniform(mm: f32) -> ActuationConfig {
        ActuationConfig {
            global: KeyActuation {
                actuation_mm: mm,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Raw `u16le` values published from USB captures of the vendor software.
    #[test]
    fn gen1_table_matches_captured_values() {
        for (mm, raw) in [
            (0.1, 1542u16),
            (0.2, 1286),
            (0.3, 1544),
            (0.4, 2058),
            (0.5, 2571),
            (0.6, 2829),
            (0.7, 3343),
            (0.8, 3858),
            (0.9, 4628),
            (1.0, 5143),
            (1.1, 5913),
            (1.2, 6428),
            (1.3, 7199),
            (1.4, 7971),
            (1.5, 8998),
            (1.6, 9770),
            (1.7, 10798),
            (1.8, 11826),
            (1.9, 12855),
            (2.0, 14139),
            (2.1, 15168),
            (2.2, 16454),
            (2.4, 19538),
            (2.5, 21081),
            (2.6, 22880),
            (2.7, 24680),
            (2.8, 26737),
            (2.9, 29051),
            (3.0, 31621),
            (3.1, 34192),
            (3.3, 40106),
            (3.4, 43704),
            (3.5, 47296),
            (3.6, 49352),
            (4.0, 54489),
        ] {
            let (l, h) = TABLE_GEN1.thresholds(mm);
            assert_eq!(u16::from_le_bytes([h, l]), raw, "{mm} mm");
        }
    }

    #[test]
    fn unsafe_gen1_levels_snap_to_a_neighbour() {
        assert_eq!(TABLE_GEN1.snap(2.3), 2.2);
        assert_eq!(TABLE_GEN1.snap(3.2), 3.1);
        assert_eq!(TABLE_GEN1.snap(3.7), 3.6);
        assert_eq!(TABLE_GEN1.snap(3.9), 4.0);
        assert_eq!(TABLE_GEN1.snap(99.0), 4.0);
        assert_eq!(TABLE_GEN1.snap(0.0), 0.1);
        assert_eq!(TABLE_2023.snap(3.2), 3.2);
    }

    #[test]
    fn gen1_frame_layout() {
        let mut config = uniform(2.0);
        config.per_key.insert(
            0x16,
            KeyActuation {
                actuation_mm: 0.1,
                ..Default::default()
            },
        );
        let reports = encode_gen1(&config, &|key| key != 0x64).unwrap();
        let bytes = &reports[0].bytes;
        assert_eq!(bytes.len(), 1 + 2 + 68 * 3);
        assert_eq!(bytes[..6], [0x00, 0x31, 0x47, 0x04, 0x3B, 0x37]);
        let triplet = |key: u8| {
            let index = actuation_keys().position(|k| k == key).unwrap();
            &bytes[3 + index * 3..][..3]
        };
        assert_eq!(triplet(0x16), [0x16, 0x06, 0x06]);
        assert_eq!(triplet(0x64), [0x64, 0x23, 0x1F]); // absent ISO key
        assert_eq!(triplet(0x32), [0x32, 0x3B, 0x37]); // present ISO key
    }

    #[test]
    fn gen1_refuses_rapid_trigger() {
        let mut config = uniform(1.0);
        config.global.rapid_trigger = true;
        assert!(encode_gen1(&config, &|_| true).is_err());
    }

    #[test]
    fn wired_reports() {
        let mut config = uniform(2.0);
        config.global.rapid_trigger = true;
        config.global.sensitivity_mm = 0.5;
        let reports = encode_wired(&config, &TABLE_2023);
        assert_eq!(reports.len(), 3);
        assert_eq!(
            reports[0].bytes[..8],
            [0, 0x38, 0x61, 0x44, 0, 0x04, 57, 52]
        );
        assert_eq!(reports[1].bytes[..6], [0, 0x38, 0x65, 0x44, 0x04, 5]);
        assert_eq!(reports[2].bytes[..6], [0, 0x38, 0x62, 0x44, 0x04, 2]);
    }

    #[test]
    fn travel_curve_is_monotonic_and_invertible() {
        for table in [&TABLE_GEN1, &TABLE_2023, &TABLE_GEN3] {
            assert_eq!(table.travel_mm(0.0), 0.0);
            assert_eq!(table.travel_mm(1.0), MAX_MM);
            let mut previous = 0.0;
            for i in 0..=1000 {
                let mm = table.travel_mm(i as f32 / 1000.0);
                assert!(mm >= previous && mm <= MAX_MM);
                previous = mm;
            }
            for mm in [0.5, 1.0, 2.0, 3.0, 3.5] {
                assert!((table.travel_mm(table.signal_for(mm)) - mm).abs() < 0.02);
            }
        }
    }
}
