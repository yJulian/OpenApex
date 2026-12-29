//! Burn-in protection: records how long every pixel was lit and moves the picture to where the
//! display is worn the least.
//!
//! The cost is kept low by counting only when the picture changes, and by searching for a better
//! position only once per [`SHIFT_INTERVAL`].

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::framebuffer::{FrameBuffer, HEIGHT, WIDTH};
use crate::profile::Store;

const PIXELS: usize = WIDTH * HEIGHT;
/// How often the picture may move.
pub const SHIFT_INTERVAL: Duration = Duration::from_secs(60);
/// How often the record is written to disk. At most this much is lost in a crash.
const SAVE_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Longer gaps between two steps mean that the computer was asleep.
const MAX_STEP: Duration = Duration::from_secs(2);
/// Pixels of a GIF that may leave the display, because most GIFs leave no room to move.
const OVERSCAN: i32 = 2;

/// Milliseconds each pixel of one display was lit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WearFile")]
pub struct WearMap {
    /// Time the display showed something.
    total_ms: u64,
    /// Row by row.
    pixels_ms: Vec<u64>,
}

#[derive(Deserialize)]
struct WearFile {
    total_ms: u64,
    pixels_ms: Vec<u64>,
}

impl TryFrom<WearFile> for WearMap {
    type Error = String;

    fn try_from(file: WearFile) -> Result<Self, String> {
        if file.pixels_ms.len() != PIXELS {
            return Err(format!("expected {PIXELS} pixels"));
        }
        Ok(Self {
            total_ms: file.total_ms,
            pixels_ms: file.pixels_ms,
        })
    }
}

impl Default for WearMap {
    fn default() -> Self {
        Self {
            total_ms: 0,
            pixels_ms: vec![0; PIXELS],
        }
    }
}

impl WearMap {
    fn add(&mut self, frame: &FrameBuffer, ms: u32) {
        self.total_ms = self.total_ms.saturating_add(ms.into());
        frame.for_each_lit(|i| {
            self.pixels_ms[i] = self.pixels_ms[i].saturating_add(ms.into());
        });
    }

    fn max(&self) -> u64 {
        self.pixels_ms.iter().copied().max().unwrap_or(0)
    }

    pub fn summary(&self) -> WearSummary {
        let max = self.max();
        let sum: u128 = self.pixels_ms.iter().map(|&ms| u128::from(ms)).sum();
        let level = |ms: u64| {
            (u128::from(ms) * u128::from(WearSummary::LEVELS)).div_ceil(u128::from(max.max(1)))
                as u8
        };
        let mut runs: Vec<WearRun> = Vec::new();
        for (y, row) in self.pixels_ms.chunks(WIDTH).enumerate() {
            let mut x = 0;
            for same in row.chunk_by(|&a, &b| level(a) == level(b)) {
                let level = level(same[0]);
                if level > 0 {
                    runs.push(WearRun {
                        x,
                        y,
                        length: same.len(),
                        level,
                    });
                }
                x += same.len();
            }
        }
        WearSummary {
            total: Duration::from_millis(self.total_ms),
            max: Duration::from_millis(max),
            average: Duration::from_millis((sum / PIXELS as u128) as u64),
            runs,
        }
    }
}

/// Neighboring pixels with about the same wear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WearRun {
    pub x: usize,
    pub y: usize,
    pub length: usize,
    /// 1 to [`WearSummary::LEVELS`], relative to the most used pixel.
    pub level: u8,
}

/// The record in a form that is cheap to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WearSummary {
    pub total: Duration,
    /// Of the most used pixel.
    pub max: Duration,
    pub average: Duration,
    /// Pixels that were never lit are left out.
    pub runs: Vec<WearRun>,
}

impl WearSummary {
    pub const LEVELS: u8 = 8;
}

/// The display of the connected keyboard.
#[derive(Clone, Debug)]
pub struct Panel {
    /// Where to keep the record, by PID. `None` forgets it, for the simulated keyboard.
    pub storage: Option<(Store, u16)>,
}

/// How a picture may be moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// Not at all.
    Fixed,
    /// As long as nothing is cut off.
    Inside,
    /// A few pixels may be cut off.
    Overscan,
}

impl Placement {
    fn overscan(self) -> i32 {
        if self == Self::Overscan { OVERSCAN } else { 0 }
    }
}

/// What is on the display right now.
struct Lit {
    shown: FrameBuffer,
    /// The same picture before it was moved. `None` if it is not part of the regular content.
    source: Option<FrameBuffer>,
    /// Not yet recorded.
    time: Duration,
}

/// Keeps the record of the connected display and decides where the picture goes.
pub struct Protection {
    enabled: bool,
    panel: Option<Panel>,
    dark: bool,
    wear: WearMap,
    lit: Option<Lit>,
    /// Milliseconds each pixel of the unmoved content was lit since the last decision.
    usage: Vec<u32>,
    /// Every pixel the content has used so far.
    extent: FrameBuffer,
    placement: Placement,
    offset: (i32, i32),
    since_shift: Duration,
    since_save: Duration,
}

impl Default for Protection {
    fn default() -> Self {
        Self {
            enabled: true,
            panel: None,
            dark: false,
            wear: WearMap::default(),
            lit: None,
            usage: vec![0; PIXELS],
            extent: FrameBuffer::new(),
            placement: Placement::Fixed,
            offset: (0, 0),
            since_shift: Duration::ZERO,
            since_save: Duration::ZERO,
        }
    }
}

impl Protection {
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turns moving on or off. The wear is always recorded.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.offset = (0, 0);
        }
    }

    /// Changes to the display of another keyboard, or to none.
    pub fn set_panel(&mut self, panel: Option<Panel>) {
        self.hide();
        self.save();
        self.wear = panel
            .as_ref()
            .and_then(|panel| panel.storage.as_ref())
            .and_then(|(store, pid)| {
                store
                    .load_wear(*pid)
                    .inspect_err(|error| log::warn!("{error:#}"))
                    .ok()
                    .flatten()
            })
            .unwrap_or_default();
        self.panel = panel;
    }

    /// While dark, the keyboard shows nothing whatever is sent.
    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
        if dark {
            self.hide();
        }
    }

    /// Something else is going to be shown: forget how much room the content needs.
    pub fn content_changed(&mut self) {
        self.record();
        self.usage.fill(0);
        self.extent = FrameBuffer::new();
    }

    /// Moves a picture to the current position.
    pub fn place(&mut self, frame: &FrameBuffer, placement: Placement) -> FrameBuffer {
        if placement == Placement::Fixed {
            return frame.clone();
        }
        // Content that grows must not be cut off until the next decision.
        if self.extent.merge(frame) || placement != self.placement {
            self.placement = placement;
            if let Some((x, y)) = self.range() {
                self.offset.0 = self.offset.0.clamp(x.0, x.1);
                self.offset.1 = self.offset.1.clamp(y.0, y.1);
            }
        }
        frame.shifted(self.offset.0, self.offset.1)
    }

    /// Tells what the keyboard shows from now on.
    pub fn show(&mut self, shown: &FrameBuffer, source: Option<&FrameBuffer>) {
        if self.panel.is_none() || self.dark {
            return;
        }
        if let Some(lit) = &self.lit
            && lit.shown == *shown
            && lit.source.as_ref() == source
        {
            return;
        }
        self.record();
        self.lit = Some(Lit {
            shown: shown.clone(),
            source: source.cloned(),
            time: Duration::ZERO,
        });
    }

    /// The keyboard no longer shows our picture.
    pub fn hide(&mut self) {
        self.record();
        self.lit = None;
    }

    /// Lets time pass. Returns the state of the display whenever it was evaluated.
    pub fn advance(&mut self, delta: Duration) -> Option<Arc<WearSummary>> {
        let delta = delta.min(MAX_STEP);
        let lit = self.lit.as_mut()?;
        lit.time += delta;
        self.since_shift += delta;
        self.since_save += delta;
        if self.since_shift < SHIFT_INTERVAL {
            return None;
        }
        self.since_shift = Duration::ZERO;
        self.record();
        if self.enabled {
            self.shift();
        }
        if self.since_save >= SAVE_INTERVAL {
            self.save();
        }
        Some(self.summary())
    }

    pub fn summary(&self) -> Arc<WearSummary> {
        Arc::new(self.wear.summary())
    }

    /// Writes the record to disk.
    pub fn save(&mut self) {
        self.record();
        self.since_save = Duration::ZERO;
        if self.wear.total_ms > 0
            && let Some(Panel {
                storage: Some((store, pid)),
            }) = &self.panel
            && let Err(error) = store.save_wear(*pid, &self.wear)
        {
            log::warn!("{error:#}");
        }
    }

    /// Adds the time the current picture has been visible.
    fn record(&mut self) {
        let Some(lit) = &mut self.lit else {
            return;
        };
        let ms = lit.time.as_millis() as u32;
        if ms == 0 {
            return;
        }
        // Keep the fraction, or fast GIFs would be counted too low.
        lit.time -= Duration::from_millis(ms.into());
        self.wear.add(&lit.shown, ms);
        if let Some(source) = &lit.source {
            source.for_each_lit(|i| self.usage[i] = self.usage[i].saturating_add(ms));
        }
    }

    /// Smallest and largest shift in both directions, or `None` without any content.
    fn range(&self) -> Option<((i32, i32), (i32, i32))> {
        let (left, top, right, bottom) = self.extent.bounds()?;
        let overscan = self.placement.overscan();
        let range = |first: usize, last: usize, size: usize| {
            (
                -(first as i32) - overscan,
                (size - 1 - last) as i32 + overscan,
            )
        };
        Some((range(left, right, WIDTH), range(top, bottom, HEIGHT)))
    }

    /// Moves the content to where it adds the least to the worn pixels.
    ///
    /// Minimizing the sum of `wear * usage` minimizes the growth of the sum of squares of the
    /// wear, which is the smallest when all pixels are worn alike.
    fn shift(&mut self) {
        let Some((columns, rows)) = self.range() else {
            return;
        };
        let used: Vec<(i32, i32, u128)> = self
            .usage
            .iter()
            .enumerate()
            .filter(|&(_, &ms)| ms > 0)
            .map(|(i, &ms)| ((i % WIDTH) as i32, (i / WIDTH) as i32, ms.into()))
            .collect();
        if used.is_empty() {
            return;
        }
        self.usage.fill(0);
        // Cutting something off must not look like an advantage.
        let outside = u128::from(self.wear.max());
        let cost = |(dx, dy): (i32, i32)| -> u128 {
            used.iter()
                .map(|&(x, y, ms)| {
                    let (x, y) = (x + dx, y + dy);
                    let inside = (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y);
                    let wear = if inside {
                        self.wear.pixels_ms[y as usize * WIDTH + x as usize].into()
                    } else {
                        outside
                    };
                    wear * ms
                })
                .sum()
        };
        let best = (rows.0..=rows.1)
            .flat_map(|dy| (columns.0..=columns.1).map(move |dx| (dx, dy)))
            // Of equally good places, take the one closest to the middle.
            .min_by_key(|&offset| (cost(offset), offset.0.pow(2) + offset.1.pow(2)));
        if let Some(best) = best {
            self.offset = best;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(x: usize, y: usize, width: usize, height: usize) -> FrameBuffer {
        let mut frame = FrameBuffer::new();
        for y in y..y + height {
            for x in x..x + width {
                frame.set(x, y, true);
            }
        }
        frame
    }

    fn protection() -> Protection {
        let mut protection = Protection::default();
        protection.set_panel(Some(Panel { storage: None }));
        protection
    }

    /// Shows one picture for some time, in steps of a second.
    fn run(
        protection: &mut Protection,
        frame: &FrameBuffer,
        placement: Placement,
        seconds: u32,
    ) -> FrameBuffer {
        let mut shown = FrameBuffer::new();
        for _ in 0..seconds {
            shown = protection.place(frame, placement);
            protection.show(&shown, Some(frame));
            protection.advance(Duration::from_secs(1));
        }
        protection.record();
        shown
    }

    #[test]
    fn only_lit_pixels_wear() {
        let mut protection = protection();
        run(&mut protection, &block(3, 2, 1, 1), Placement::Inside, 10);
        let wear = &protection.wear;
        assert_eq!(wear.total_ms, 10_000);
        assert_eq!(wear.pixels_ms[2 * WIDTH + 3], 10_000);
        assert_eq!(wear.pixels_ms.iter().sum::<u64>(), 10_000);
    }

    #[test]
    fn short_frames_are_counted_completely() {
        let mut protection = protection();
        let frames = [block(0, 0, 1, 1), block(1, 0, 1, 1)];
        for i in 0..1000 {
            protection.show(&frames[i % 2], None);
            protection.advance(Duration::from_millis(33));
        }
        protection.record();
        assert_eq!(protection.wear.pixels_ms[..2], [16_500; 2]);
    }

    #[test]
    fn nothing_is_counted_while_dark_hidden_disconnected_or_asleep() {
        let mut protection = protection();
        let frame = block(0, 0, 1, 1);
        protection.set_dark(true);
        run(&mut protection, &frame, Placement::Inside, 5);
        protection.set_dark(false);
        protection.hide();
        protection.advance(Duration::from_secs(1));
        assert_eq!(protection.wear.total_ms, 0);
        protection.show(&frame, None);
        protection.advance(Duration::from_secs(8 * 3600));
        protection.record();
        assert_eq!(protection.wear.total_ms, MAX_STEP.as_millis() as u64);
        protection.set_panel(None);
        run(&mut protection, &frame, Placement::Inside, 5);
        assert_eq!(protection.wear.total_ms, 0);
    }

    #[test]
    fn small_content_spreads_over_the_display() {
        let mut protection = protection();
        let frame = block(54, 15, 20, 10);
        for _ in 0..240 {
            let shown = run(&mut protection, &frame, Placement::Inside, 60);
            assert_eq!(shown.lit_pixels(), frame.lit_pixels(), "cut off");
        }
        let summary = protection.wear.summary();
        assert!(
            summary.max < summary.total / 8,
            "{:?} of {:?}",
            summary.max,
            summary.total
        );
    }

    #[test]
    fn worn_places_are_avoided() {
        let mut protection = protection();
        protection.wear.add(&block(0, 0, 64, HEIGHT), 1_000_000_000);
        let frame = block(40, 10, 20, 10);
        run(&mut protection, &frame, Placement::Inside, 60);
        let shown = protection.place(&frame, Placement::Inside);
        assert!(shown.bounds().unwrap().0 >= 64);
    }

    #[test]
    fn full_pictures_move_only_a_little_and_only_if_it_helps() {
        let mut protection = protection();
        let full = block(0, 0, WIDTH, HEIGHT);
        run(&mut protection, &full, Placement::Overscan, 600);
        assert_eq!(protection.offset, (0, 0));

        let mut frame = FrameBuffer::new();
        for x in (0..WIDTH).step_by(4) {
            for y in 0..HEIGHT {
                frame.set(x, y, true);
            }
        }
        frame.set(WIDTH - 1, 0, true);
        protection.content_changed();
        let mut offsets = std::collections::BTreeSet::new();
        for _ in 0..20 {
            run(&mut protection, &frame, Placement::Overscan, 60);
            offsets.insert(protection.offset.0);
            assert!(protection.offset.0.abs() <= OVERSCAN && protection.offset.1.abs() <= OVERSCAN);
        }
        assert!(offsets.len() >= 3, "{offsets:?}");
    }

    #[test]
    fn growing_content_is_not_cut_off() {
        let mut protection = protection();
        protection.offset = (100, 30);
        let small = block(0, 0, 10, 5);
        let shown = protection.place(&small, Placement::Inside);
        assert_eq!(shown.lit_pixels(), 50);
        let large = block(0, 0, 100, 20);
        let shown = protection.place(&large, Placement::Inside);
        assert_eq!(shown.lit_pixels(), 2000);
    }

    #[test]
    fn switched_off_records_but_does_not_move() {
        let mut protection = protection();
        protection.offset = (5, 5);
        protection.set_enabled(false);
        let frame = block(50, 10, 10, 10);
        let shown = run(&mut protection, &frame, Placement::Inside, 300);
        assert_eq!(shown, frame);
        assert_eq!(protection.wear.max(), 300_000);
    }

    #[test]
    fn record_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("openapex-wear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(dir.clone());
        let panel = |pid| {
            Some(Panel {
                storage: Some((store.clone(), pid)),
            })
        };
        let mut protection = Protection::default();
        protection.set_panel(panel(0x1610));
        run(&mut protection, &block(0, 0, 2, 1), Placement::Inside, 5);
        let wear = protection.wear.clone();
        // Another keyboard has its own record.
        protection.set_panel(panel(0x1614));
        assert_eq!(protection.wear, WearMap::default());
        protection.set_panel(panel(0x1610));
        assert_eq!(protection.wear, wear);

        std::fs::write(
            dir.join("oled-wear-1610.json"),
            r#"{"total_ms":1,"pixels_ms":[1]}"#,
        )
        .unwrap();
        assert!(store.load_wear(0x1610).is_err());
        assert!(store.load_wear(0x1610).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn summary_groups_pixels_by_wear() {
        let mut wear = WearMap::default();
        wear.add(&block(0, 0, 4, 1), 100);
        wear.add(&block(2, 0, 2, 1), 700);
        let summary = wear.summary();
        let run = |x, level| WearRun {
            x,
            y: 0,
            length: 2,
            level,
        };
        assert_eq!(summary.runs, [run(0, 1), run(2, WearSummary::LEVELS)]);
        assert_eq!(summary.max, Duration::from_millis(800));
    }
}
