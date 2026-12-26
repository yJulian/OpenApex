//! Measures how deep keys are pressed and suggests actuation points.
//!
//! Only the number of presses per key and depth is kept, never their order, so the typed text
//! cannot be recovered.

use std::collections::BTreeMap;

use super::AnalogFrame;
use crate::protocol::actuation::{MAX_MM, MIN_MM};

/// Presses needed for a suggestion for all keys.
pub const MIN_PRESSES: u32 = 50;
/// Presses a key needs for a suggestion of its own.
pub const MIN_KEY_PRESSES: u32 = 10;

/// Travel above the last low point that starts a press.
const PRESS_START_MM: f32 = 0.3;
/// A press is over once the key is back at this share of its deepest point.
const RELEASED_AT: f32 = 0.5;
/// Presses below this share of the usual depth are taken for accidental touches.
const TOUCH_SHARE: f32 = 0.3;
/// Distance kept above accidental touches.
const TOUCH_MARGIN_MM: f32 = 0.2;
/// Distance kept below the lightest intended presses.
const PRESS_MARGIN_MM: f32 = 0.3;
/// Typing: share of the lightest intended presses at which a key should register.
const TYPING_SHARE: f32 = 0.6;
/// Gaming: actuation point if no accidental touch was seen.
const GAMING_MM: f32 = 0.4;

/// What the suggested actuation points are for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    /// Deep enough to forgive touches, shallow enough to catch light presses.
    #[default]
    Typing,
    /// As early as possible without reacting to touches.
    Gaming,
}

const BINS: usize = 41;

/// Number of presses per depth, in steps of 0.1 mm.
#[derive(Clone, Copy)]
struct Histogram([u32; BINS]);

impl Histogram {
    const EMPTY: Self = Self([0; BINS]);

    fn add(&mut self, mm: f32) {
        self.0[((mm.clamp(0.0, MAX_MM) * 10.0) as usize).min(BINS - 1)] += 1;
    }

    fn count(&self) -> u32 {
        self.0.iter().sum()
    }

    /// Depth that `share` of the presses do not exceed.
    fn percentile(&self, share: f32) -> Option<f32> {
        let wanted = ((self.count() as f32 * share).ceil() as u32).max(1);
        let mut seen = 0;
        let bin = self.0.iter().position(|&count| {
            seen += count;
            seen >= wanted
        })?;
        Some(bin as f32 / 10.0)
    }

    /// Presses below `mm`, and the others.
    fn split(&self, mm: f32) -> (Self, Self) {
        let (mut below, mut others) = (Self::EMPTY, Self::EMPTY);
        for (bin, &count) in self.0.iter().enumerate() {
            let side = if (bin as f32) < mm * 10.0 {
                &mut below
            } else {
                &mut others
            };
            side.0[bin] = count;
        }
        (below, others)
    }

    fn suggest(&self, touch_below: f32, purpose: Purpose) -> Option<f32> {
        let (touches, presses) = self.split(touch_below);
        let lightest = presses.percentile(0.05)?;
        let above_touches = touches
            .percentile(0.95)
            .map_or(0.0, |mm| mm + TOUCH_MARGIN_MM);
        let wanted = match purpose {
            Purpose::Typing => lightest * TYPING_SHARE,
            Purpose::Gaming => GAMING_MM,
        };
        let mm = wanted.max(above_touches).min(lightest - PRESS_MARGIN_MM);
        Some(((mm * 10.0).round() / 10.0).clamp(MIN_MM, MAX_MM))
    }
}

struct KeyState {
    /// Lowest point since the last press.
    low: f32,
    /// Deepest point of the current press.
    peak: Option<f32>,
    presses: Histogram,
}

impl KeyState {
    fn observe(&mut self, mm: f32) {
        match self.peak {
            Some(peak) if mm < peak * RELEASED_AT => {
                self.presses.add(peak);
                self.peak = None;
                self.low = mm;
            }
            Some(peak) => self.peak = Some(peak.max(mm)),
            None => {
                self.low = self.low.min(mm);
                if mm > self.low + PRESS_START_MM {
                    self.peak = Some(mm);
                }
            }
        }
    }
}

/// Collects the depth of every key press.
#[derive(Default)]
pub struct TypingRecorder {
    keys: BTreeMap<u8, KeyState>,
}

impl TypingRecorder {
    pub fn record(&mut self, frame: &AnalogFrame) {
        for key in frame.keys.iter() {
            self.observe(key.hid, key.millimetres());
        }
    }

    /// Feeds the current travel of one key.
    pub fn observe(&mut self, hid: u8, mm: f32) {
        self.keys
            .entry(hid)
            .or_insert(KeyState {
                low: f32::INFINITY,
                peak: None,
                presses: Histogram::EMPTY,
            })
            .observe(mm);
    }

    /// Forgets presses that are not finished, because the data stops here.
    pub fn interrupt(&mut self) {
        for key in self.keys.values_mut() {
            key.low = f32::INFINITY;
            key.peak = None;
        }
    }

    fn all(&self) -> Histogram {
        let mut all = Histogram::EMPTY;
        for key in self.keys.values() {
            for (sum, count) in all.0.iter_mut().zip(key.presses.0) {
                *sum += count;
            }
        }
        all
    }

    /// Number of finished presses.
    pub fn presses(&self) -> u32 {
        self.all().count()
    }

    /// Usual depth of a press in millimetres.
    pub fn typical_mm(&self) -> Option<f32> {
        self.all().percentile(0.5)
    }

    /// Suggested actuation point for all keys, once there are enough presses.
    pub fn suggestion(&self, purpose: Purpose) -> Option<f32> {
        let all = self.all();
        if all.count() < MIN_PRESSES {
            return None;
        }
        all.suggest(all.percentile(0.5)? * TOUCH_SHARE, purpose)
    }

    /// Suggestions for single keys that were pressed often enough.
    pub fn key_suggestions(&self, purpose: Purpose) -> BTreeMap<u8, f32> {
        let all = self.all();
        let Some(typical) = all.percentile(0.5).filter(|_| all.count() >= MIN_PRESSES) else {
            return BTreeMap::new();
        };
        self.keys
            .iter()
            .filter(|(_, key)| key.presses.count() >= MIN_KEY_PRESSES)
            .filter_map(|(&hid, key)| {
                Some((hid, key.presses.suggest(typical * TOUCH_SHARE, purpose)?))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u8 = 0x1A;
    const A: u8 = 0x04;

    fn press(recorder: &mut TypingRecorder, hid: u8, peak: f32, times: u32) {
        for _ in 0..times {
            for mm in [0.0, peak / 2.0, peak, 0.0] {
                recorder.observe(hid, mm);
            }
        }
    }

    #[test]
    fn a_press_counts_once_with_its_deepest_point() {
        let mut recorder = TypingRecorder::default();
        // Wobbles at the bottom and sensor noise are not presses.
        for mm in [0.0, 1.0, 3.05, 2.5, 3.0, 0.0, 0.2, 0.0] {
            recorder.observe(W, mm);
        }
        assert_eq!(recorder.presses(), 1);
        assert_eq!(recorder.typical_mm(), Some(3.0));
    }

    #[test]
    fn keys_held_at_the_start_and_unfinished_presses_are_ignored() {
        let mut recorder = TypingRecorder::default();
        recorder.observe(W, 3.0);
        recorder.observe(W, 0.0);
        recorder.observe(W, 3.0);
        recorder.interrupt();
        recorder.observe(W, 0.0);
        assert_eq!(recorder.presses(), 0);
    }

    #[test]
    fn suggestions_need_enough_presses() {
        let mut recorder = TypingRecorder::default();
        press(&mut recorder, W, 3.05, MIN_PRESSES - 1);
        assert_eq!(recorder.suggestion(Purpose::Typing), None);
        assert!(recorder.key_suggestions(Purpose::Typing).is_empty());
        press(&mut recorder, A, 3.05, 1);
        assert_eq!(recorder.suggestion(Purpose::Typing), Some(1.8));
        assert_eq!(recorder.suggestion(Purpose::Gaming), Some(0.4));
        // A was pressed too rarely for a value of its own.
        let keys = recorder.key_suggestions(Purpose::Typing);
        assert_eq!(keys, BTreeMap::from([(W, 1.8)]));
    }

    #[test]
    fn lightly_pressed_keys_get_a_shallower_point() {
        let mut recorder = TypingRecorder::default();
        press(&mut recorder, W, 3.55, 60);
        press(&mut recorder, A, 1.55, 20);
        let keys = recorder.key_suggestions(Purpose::Typing);
        assert_eq!(keys, BTreeMap::from([(A, 0.9), (W, 2.1)]));
    }

    #[test]
    fn suggestions_stay_above_accidental_touches() {
        let mut recorder = TypingRecorder::default();
        press(&mut recorder, W, 3.55, 60);
        press(&mut recorder, W, 0.75, 10);
        assert_eq!(recorder.suggestion(Purpose::Gaming), Some(0.9));
        assert_eq!(recorder.suggestion(Purpose::Typing), Some(2.1));
    }
}
