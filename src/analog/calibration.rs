//! Self-calibrating conversion of raw sensor counts to key depth.

use std::sync::Arc;

use super::KeyDepth;
use crate::protocol::actuation::{ActuationTable, MAX_MM};
use crate::protocol::analog::{MAX_COUNT, SensorSample};
use crate::protocol::keys::{SENSOR_COUNT, SENSOR_KEYS};

/// Frames averaged to find the rest position.
const REST_FRAMES: u32 = 16;
/// Counts around the rest position that are treated as sensor noise.
const NOISE_BAND: f32 = 40.0;

/// Learns rest position and range of every key.
///
/// The rest position is averaged over the first frames, so no key should be held while
/// calibration runs. If one was, its rest position is corrected on release. The range starts at
/// a per-family default and grows whenever a deeper press is seen.
pub struct Calibrator {
    table: &'static ActuationTable,
    default_span: f32,
    /// Slots reading below this at rest have no key.
    absent_ceiling: f32,
    frames: u32,
    sums: [f32; SENSOR_COUNT],
    rest: [f32; SENSOR_COUNT],
    span: [f32; SENSOR_COUNT],
}

impl Calibrator {
    pub fn new(table: &'static ActuationTable, default_span: f32, absent_ceiling: f32) -> Self {
        Self {
            table,
            default_span,
            absent_ceiling,
            frames: 0,
            sums: [0.0; SENSOR_COUNT],
            rest: [0.0; SENSOR_COUNT],
            span: [default_span; SENSOR_COUNT],
        }
    }

    /// Forgets everything and measures the rest position again.
    pub fn reset(&mut self) {
        *self = Self::new(self.table, self.default_span, self.absent_ceiling);
    }

    /// Whether the rest position is known.
    pub fn is_ready(&self) -> bool {
        self.frames >= REST_FRAMES
    }

    /// Whether the board has an analog key with this usage code. `false` until ready.
    pub fn has_key(&self, hid: u8) -> bool {
        hid != 0
            && self.is_ready()
            && SENSOR_KEYS
                .iter()
                .zip(&self.rest)
                .any(|(&key, &rest)| key == hid && rest > self.absent_ceiling)
    }

    /// Feeds one full sample. Returns `None` while the rest position is still being measured.
    pub fn update(&mut self, samples: &[SensorSample]) -> Option<Arc<[KeyDepth]>> {
        if !self.is_ready() {
            for sample in samples {
                self.sums[sample.slot] += f32::from(sample.raw);
            }
            self.frames += 1;
            if self.is_ready() {
                for ((rest, span), sum) in self.rest.iter_mut().zip(&mut self.span).zip(&self.sums)
                {
                    *rest = sum / REST_FRAMES as f32;
                    // The ADC saturates before some keys bottom out.
                    *span = span.min(f32::from(MAX_COUNT) - *rest);
                }
            }
            return None;
        }

        let keys = samples
            .iter()
            .filter(|s| SENSOR_KEYS[s.slot] != 0 && self.rest[s.slot] > self.absent_ceiling)
            .map(|s| (s.slot, s.raw))
            .collect::<Vec<_>>();
        Some(
            keys.into_iter()
                .map(|(slot, raw)| KeyDepth {
                    hid: SENSOR_KEYS[slot],
                    raw,
                    depth: self.depth(slot, f32::from(raw)),
                })
                .collect(),
        )
    }

    fn depth(&mut self, slot: usize, raw: f32) -> f32 {
        let travel = raw - self.rest[slot];
        if travel < -NOISE_BAND {
            // Pressing raises the count, so the key was held during calibration.
            self.rest[slot] = raw;
            return 0.0;
        }
        if travel <= NOISE_BAND {
            return 0.0;
        }
        self.span[slot] = self.span[slot].max(travel);
        let signal = (travel - NOISE_BAND) / (self.span[slot] - NOISE_BAND);
        self.table.travel_mm(signal) / MAX_MM
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::actuation::TABLE_GEN1;

    const W: usize = 16;

    fn board(w: u16) -> Vec<SensorSample> {
        (0..SENSOR_COUNT)
            .map(|slot| SensorSample {
                slot,
                raw: match slot {
                    W => w,
                    43 => 154, // absent ISO key, as read on a real board
                    _ => 900,
                },
            })
            .collect()
    }

    fn ready(w: u16) -> Calibrator {
        let mut calibrator = Calibrator::new(&TABLE_GEN1, 2900.0, 500.0);
        for _ in 0..REST_FRAMES {
            assert!(calibrator.update(&board(w)).is_none());
        }
        calibrator
    }

    fn depth(calibrator: &mut Calibrator, w: u16) -> f32 {
        let keys = calibrator.update(&board(w)).unwrap();
        keys.iter().find(|key| key.hid == 0x1A).unwrap().depth
    }

    #[test]
    fn noise_is_zero_and_full_press_is_one() {
        let mut calibrator = ready(900);
        assert_eq!(depth(&mut calibrator, 930), 0.0);
        assert_eq!(depth(&mut calibrator, 870), 0.0);
        let half = depth(&mut calibrator, 2000);
        assert!(half > 0.3 && half < 0.95, "{half}");
        assert_eq!(depth(&mut calibrator, 3800), 1.0);
    }

    #[test]
    fn range_grows_with_deeper_presses() {
        let mut calibrator = ready(900);
        assert_eq!(depth(&mut calibrator, 4000), 1.0);
        assert!(depth(&mut calibrator, 3500) < 1.0);
    }

    #[test]
    fn key_held_during_calibration_recovers() {
        let mut calibrator = ready(3000);
        assert_eq!(depth(&mut calibrator, 900), 0.0);
        assert!(depth(&mut calibrator, 2500) > 0.5);
    }

    #[test]
    fn absent_keys_are_not_reported() {
        let mut calibrator = ready(900);
        assert!(!calibrator.has_key(0x64));
        assert!(calibrator.has_key(0x1A));
        let keys = calibrator.update(&board(900)).unwrap();
        assert!(keys.iter().all(|key| key.hid != 0x64 && key.hid != 0));
    }
}
