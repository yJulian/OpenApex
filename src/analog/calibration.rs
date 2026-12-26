//! Self-calibrating conversion of raw sensor counts to key depth.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::KeyDepth;
use crate::protocol::actuation::{ActuationTable, MAX_MM};
use crate::protocol::analog::{MAX_COUNT, SensorSample};
use crate::protocol::keys::{SENSOR_COUNT, SENSOR_KEYS};

/// Frames averaged to find the rest position.
const REST_FRAMES: u32 = 16;
/// Counts around the rest position that are treated as sensor noise.
const NOISE_BAND: f32 = 40.0;
/// Share of the known range that already counts as fully pressed, because a key does not reach
/// exactly the same count every time.
const FULL_AT: f32 = 0.97;
/// Counts a key has to travel to be accepted in a guided calibration.
const MIN_CALIBRATED_TRAVEL: f32 = 1000.0;
/// Keys that must be measured before the others are estimated from them.
const MIN_KEYS_FOR_ESTIMATE: usize = 5;

/// Measured range per key (HID usage code) in sensor counts.
pub type Spans = BTreeMap<u8, u16>;

/// Learns rest position and range of every key.
///
/// The rest position is averaged over the first frames, so no key should be held while
/// calibration runs. If one was, its rest position is corrected on release. The range starts at
/// a per-family default and grows whenever a deeper press is seen. It cannot shrink on its own,
/// so keys with a shorter range only reach 100 % after a guided calibration, which measures
/// every key while the user presses it.
pub struct Calibrator {
    table: &'static ActuationTable,
    default_span: f32,
    /// Slots reading below this at rest have no key.
    absent_ceiling: f32,
    frames: u32,
    sums: [f32; SENSOR_COUNT],
    rest: [f32; SENSOR_COUNT],
    span: [f32; SENSOR_COUNT],
    saved: Spans,
    /// Highest raw count per slot while a guided calibration runs.
    peaks: Option<[f32; SENSOR_COUNT]>,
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
            saved: Spans::new(),
            peaks: None,
        }
    }

    /// Measures the rest position again. Calibrated ranges are kept.
    pub fn reset(&mut self) {
        let saved = std::mem::take(&mut self.saved);
        *self = Self::new(self.table, self.default_span, self.absent_ceiling);
        self.saved = saved;
    }

    /// Uses ranges from an earlier guided calibration; an empty map restores the default.
    pub fn set_spans(&mut self, spans: Spans) {
        self.saved = spans;
        if self.is_ready() {
            self.apply_spans();
        }
    }

    fn apply_spans(&mut self) {
        for (slot, hid) in SENSOR_KEYS.iter().enumerate() {
            let span = self.saved.get(hid).map(|&span| f32::from(span));
            // The ADC saturates before some keys bottom out.
            self.span[slot] = span
                .filter(|&span| span >= MIN_CALIBRATED_TRAVEL)
                .unwrap_or(self.default_span)
                .min(f32::from(MAX_COUNT) - self.rest[slot])
                .max(NOISE_BAND * 2.0);
        }
    }

    /// Starts to record how far every key travels.
    pub fn start_calibration(&mut self) {
        self.peaks = Some([0.0; SENSOR_COUNT]);
    }

    pub fn cancel_calibration(&mut self) {
        self.peaks = None;
    }

    pub fn is_calibrating(&self) -> bool {
        self.peaks.is_some()
    }

    /// Ranges recorded so far, only of keys that were pressed far enough.
    pub fn measured(&self) -> Spans {
        let Some(peaks) = &self.peaks else {
            return Spans::new();
        };
        (0..SENSOR_COUNT)
            .filter(|&slot| SENSOR_KEYS[slot] != 0 && self.rest[slot] > self.absent_ceiling)
            .filter_map(|slot| {
                let travel = peaks[slot] - self.rest[slot];
                (travel >= MIN_CALIBRATED_TRAVEL).then_some((SENSOR_KEYS[slot], travel as u16))
            })
            .collect()
    }

    /// Ends the recording and uses the result. Keys that were not pressed keep their earlier
    /// calibration, or get the median of the measured keys.
    pub fn finish_calibration(&mut self) -> Spans {
        let mut spans = self.measured();
        self.peaks = None;
        let mut sorted: Vec<u16> = spans.values().copied().collect();
        sorted.sort_unstable();
        for hid in SENSOR_KEYS.into_iter().filter(|&hid| self.has_key(hid)) {
            if spans.contains_key(&hid) {
                continue;
            }
            if let Some(&span) = self.saved.get(&hid) {
                spans.insert(hid, span);
            } else if sorted.len() >= MIN_KEYS_FOR_ESTIMATE {
                spans.insert(hid, sorted[sorted.len() / 2]);
            }
        }
        self.set_spans(spans.clone());
        spans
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
                for (rest, sum) in self.rest.iter_mut().zip(&self.sums) {
                    *rest = sum / REST_FRAMES as f32;
                }
                self.apply_spans();
            }
            return None;
        }
        if let Some(peaks) = &mut self.peaks {
            for sample in samples {
                peaks[sample.slot] = peaks[sample.slot].max(f32::from(sample.raw));
            }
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
        let signal = (travel - NOISE_BAND) / (self.span[slot] * FULL_AT - NOISE_BAND);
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
    fn short_keys_reach_full_depth_after_calibration() {
        let mut calibrator = ready(900);
        let before = depth(&mut calibrator, 3200);
        assert!(before < 0.95, "{before}");
        calibrator.start_calibration();
        for w in [2000, 3200, 900] {
            calibrator.update(&board(w));
        }
        assert_eq!(calibrator.measured(), Spans::from([(0x1A, 2300)]));
        let spans = calibrator.finish_calibration();
        assert_eq!(depth(&mut calibrator, 3200), 1.0);
        // Slightly less deep is still a full press.
        assert_eq!(depth(&mut calibrator, 3150), 1.0);
        assert!(depth(&mut calibrator, 2000) < 0.95);

        // The result can be stored and is kept when the rest position is measured again.
        let mut restored = Calibrator::new(&TABLE_GEN1, 2900.0, 500.0);
        restored.set_spans(spans);
        restored.reset();
        for _ in 0..REST_FRAMES {
            restored.update(&board(900));
        }
        assert_eq!(depth(&mut restored, 3200), 1.0);
    }

    #[test]
    fn unpressed_keys_are_estimated_from_enough_others() {
        let mut calibrator = ready(900);
        calibrator.start_calibration();
        let mut pressed = board(900);
        for slot in [16, 29, 30, 31, 32] {
            pressed[slot].raw = 3300;
        }
        calibrator.update(&pressed);
        let spans = calibrator.finish_calibration();
        assert_eq!(spans[&0x13], 2400); // P was not pressed
        assert!(!spans.contains_key(&0x64));
    }

    #[test]
    fn light_touches_do_not_count_as_calibrated() {
        let mut calibrator = ready(900);
        calibrator.start_calibration();
        calibrator.update(&board(1500));
        assert!(calibrator.measured().is_empty());
        assert!(calibrator.finish_calibration().is_empty());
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
